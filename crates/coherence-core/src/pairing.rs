use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use coherence_protocol::DEFAULT_PORT;
use qrcode::{Color, EcLevel, QrCode};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, watch};

use crate::discovery::collect_local_ipv4_addresses;
use crate::security::{constant_time_eq, csprng_hex, hmac_sha256_hex};
use crate::CoreError;

pub const PAIRING_PORT: u16 = 47472;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PairRequest {
    pub ip: String,
    pub port: u16,
    pub pin: Option<String>,
    pub device_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairingSessionInfo {
    pub hosts: Vec<String>,
    pub port: u16,
    pub token: String,
    pub payload_uri: String,
    pub qr_svg: String,
}

#[derive(Debug, Deserialize)]
struct IncomingPairPayload {
    token: String,
    #[serde(default)]
    ip: String,
    #[serde(default)]
    port: u16,
    #[serde(default)]
    pin: Option<String>,
    #[serde(default)]
    device_name: String,
}

pub struct PairingHandle {
    stop_tx: watch::Sender<bool>,
}

impl PairingHandle {
    pub fn stop(&self) {
        let _ = self.stop_tx.send(true);
    }
}

impl Drop for PairingHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

fn generate_pairing_token() -> String {
    // 256-bit CSPRNG pairing secret (64 lowercase hex characters).
    csprng_hex(32).expect("OS CSPRNG unavailable for pairing token")
}

fn render_qr_svg(payload: &str) -> Result<String, CoreError> {
    let code = QrCode::with_error_correction_level(payload.as_bytes(), EcLevel::M).map_err(|e| {
        CoreError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("QR encode failed: {e}"),
        ))
    })?;
    let width = code.width();
    let quiet = 2usize;
    let total = width + quiet * 2;
    let colors = code.to_colors();

    let mut path = String::with_capacity(width * width * 6);
    for y in 0..width {
        for x in 0..width {
            if colors[y * width + x] == Color::Dark {
                use std::fmt::Write;
                let _ = write!(path, "M{},{}h1v1h-1z", x + quiet, y + quiet);
            }
        }
    }

    Ok(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {total} {total}" shape-rendering="crispEdges"><rect width="{total}" height="{total}" fill="#F1D3D3"/><path d="{path}" fill="#0B0D0C"/></svg>"##
    ))
}

async fn handle_pair_connection(
    mut stream: TcpStream,
    peer_addr: SocketAddr,
    expected_token: &str,
) -> Option<PairRequest> {
    let _ = stream.set_nodelay(true);
    let (reader_half, mut writer_half) = stream.split();
    let mut reader = BufReader::new(reader_half);
    let mut line = String::new();

    let read_res = tokio::time::timeout(Duration::from_secs(3), reader.read_line(&mut line)).await;
    let bytes_read = match read_res {
        Ok(Ok(n)) if n > 0 && n <= 2048 => n,
        _ => return None,
    };
    let _ = bytes_read;

    let Ok(parsed) = serde_json::from_str::<IncomingPairPayload>(line.trim()) else {
        let _ = writer_half
            .write_all(br#"{"ok":false,"error":"malformed payload"}\n"#)
            .await;
        let _ = writer_half.shutdown().await;
        return None;
    };

    let resolved_port = if parsed.port == 0 {
        DEFAULT_PORT
    } else {
        parsed.port
    };

    // Verify HMAC-SHA256 proof bound to this pairing token & target stream port;
    // the raw QR token never crosses the wire in IncomingPairPayload.
    let expected_proof = hmac_sha256_hex(
        expected_token.as_bytes(),
        format!("CHRC_PAIR_V1:{resolved_port}").as_bytes(),
    );
    let provided_proof = parsed.token.trim().to_ascii_lowercase();
    if !constant_time_eq(provided_proof.as_bytes(), expected_proof.as_bytes()) {
        let _ = writer_half
            .write_all(br#"{"ok":false,"error":"invalid token"}\n"#)
            .await;
        let _ = writer_half.shutdown().await;
        return None;
    }

    // Ignore any payload-claimed IP and always bind strictly to the verified TCP peer IP
    // to prevent SSRF / arbitrary LAN/external redirect attacks.
    let _ = &parsed.ip;
    let resolved_ip = peer_addr.ip().to_string();

    let pin = parsed
        .pin
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| Some(expected_token.to_string()));
    let device_name = if parsed.device_name.trim().is_empty() {
        "Android Device".to_string()
    } else {
        parsed.device_name.trim().to_string()
    };

    let _ = writer_half.write_all(b"{\"ok\":true}\n").await;
    let _ = writer_half.shutdown().await;

    Some(PairRequest {
        ip: resolved_ip,
        port: resolved_port,
        pin,
        device_name,
    })
}

async fn bind_pairing_listener(preferred_port: u16) -> Result<TcpListener, CoreError> {
    match TcpListener::bind((Ipv4Addr::UNSPECIFIED, preferred_port)).await {
        Ok(listener) => Ok(listener),
        Err(_) => TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).await.map_err(|e| {
            CoreError::Io(std::io::Error::new(
                e.kind(),
                format!("Unable to bind pairing port: {e}"),
            ))
        }),
    }
}

pub async fn start_pairing_session() -> Result<
    (PairingSessionInfo, PairingHandle, mpsc::Receiver<PairRequest>),
    CoreError,
> {
    let hosts: Vec<String> = collect_local_ipv4_addresses()
        .await
        .into_iter()
        .take(4)
        .map(|ip| ip.to_string())
        .collect();
    if hosts.is_empty() {
        return Err(CoreError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "No local Wi-Fi or LAN IPv4 address found on this PC.",
        )));
    }

    start_pairing_session_with_hosts(hosts, PAIRING_PORT).await
}

pub async fn start_pairing_session_with_hosts(
    hosts: Vec<String>,
    preferred_port: u16,
) -> Result<(PairingSessionInfo, PairingHandle, mpsc::Receiver<PairRequest>), CoreError> {
    let listener = bind_pairing_listener(preferred_port).await?;
    let port = listener.local_addr()?.port();
    let token = generate_pairing_token();
    let hosts_param = hosts.join(",");
    let payload_uri = format!("coherence://pair?hosts={hosts_param}&port={port}&token={token}");
    let qr_svg = render_qr_svg(&payload_uri)?;

    let (stop_tx, mut stop_rx) = watch::channel(false);
    let (pair_tx, pair_rx) = mpsc::channel::<PairRequest>(4);
    let expected_token = token.clone();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        break;
                    }
                }
                accept_res = listener.accept() => {
                    let Ok((stream, peer_addr)) = accept_res else {
                        break;
                    };
                    if let Some(req) = handle_pair_connection(stream, peer_addr, &expected_token).await {
                        let _ = pair_tx.send(req).await;
                        break;
                    }
                }
            }
        }
    });

    Ok((
        PairingSessionInfo {
            hosts,
            port,
            token,
            payload_uri,
            qr_svg,
        },
        PairingHandle { stop_tx },
        pair_rx,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn pairs_over_tcp_and_rejects_wrong_token() {
        let (info, _guard, mut rx) =
            start_pairing_session_with_hosts(vec!["127.0.0.1".to_string()], 0)
                .await
                .unwrap();

        assert_eq!(info.token.len(), 64);
        assert!(info.payload_uri.starts_with("coherence://pair?hosts=127.0.0.1&port="));
        assert!(info.qr_svg.contains("<svg"));

        // Wrong or raw token (without HMAC proof) should fail cleanly and leave listener open.
        let mut bad_sock = TcpStream::connect(("127.0.0.1", info.port)).await.unwrap();
        bad_sock
            .write_all(format!("{{\"token\":\"{}\",\"ip\":\"192.168.1.90\",\"port\":47470}}\n", info.token).as_bytes())
            .await
            .unwrap();
        let mut ack = String::new();
        BufReader::new(&mut bad_sock).read_line(&mut ack).await.unwrap();
        assert!(ack.contains("\"ok\":false"));

        // Valid HMAC proof with spoofed IP must still resolve strictly to peer_addr IP.
        let mut good_sock = TcpStream::connect(("127.0.0.1", info.port)).await.unwrap();
        let proof = hmac_sha256_hex(info.token.as_bytes(), b"CHRC_PAIR_V1:47470");
        let payload = format!(
            "{{\"token\":\"{proof}\",\"ip\":\"198.51.100.42\",\"port\":47470,\"device_name\":\"Pixel 9\"}}\n"
        );
        good_sock.write_all(payload.as_bytes()).await.unwrap();
        let mut good_ack = String::new();
        BufReader::new(&mut good_sock).read_line(&mut good_ack).await.unwrap();
        assert!(good_ack.contains("\"ok\":true"));

        let req = rx.recv().await.unwrap();
        assert_eq!(req.ip, "127.0.0.1");
        assert_eq!(req.port, 47470);
        assert_eq!(req.pin.as_deref(), Some(info.token.as_str()));
        assert_eq!(req.device_name, "Pixel 9");
    }
}
