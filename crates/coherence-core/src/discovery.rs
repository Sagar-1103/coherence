use std::collections::{BTreeMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::{Duration, Instant};

use coherence_protocol::{DiscoveryAnnouncement, DISCOVERY_MAGIC, DISCOVERY_PORT, DISCOVERY_PROBE};
use serde::{Deserialize, Serialize};
use tokio::net::UdpSocket;
use tokio::process::Command;

use crate::CoreError;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoveredDevice {
    pub id: String,
    pub device_name: String,
    pub ip: String,
    pub port: u16,
    pub active_lens: Option<String>,
    pub battery_percent: Option<u8>,
    pub charging: Option<bool>,
    pub streaming: bool,
    pub connected: bool,
    pub auth_required: bool,
    pub rtt_ms: u32,
}

fn is_valid_subnet_mask(mask: Ipv4Addr) -> bool {
    let bits = u32::from(mask);
    bits != 0 && bits != u32::MAX && (!bits).wrapping_add(1).is_power_of_two() && (bits & 0x8000_0000) != 0
}

fn compute_broadcast(ip: Ipv4Addr, mask: Ipv4Addr) -> Ipv4Addr {
    Ipv4Addr::from(u32::from(ip) | !u32::from(mask))
}

fn is_usable_lan_ipv4(ip: Ipv4Addr) -> bool {
    !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified() && !ip.is_multicast()
}

#[cfg(windows)]
async fn collect_windows_interfaces() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = Command::new("ipconfig");
    cmd.creation_flags(CREATE_NO_WINDOW);
    let Ok(output) = cmd.output().await else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    parse_ipconfig_ipv4_masks(&String::from_utf8_lossy(&output.stdout))
}

#[cfg(not(windows))]
async fn collect_windows_interfaces() -> Vec<(Ipv4Addr, Ipv4Addr)> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(output) = tokio::process::Command::new("ip")
            .args(["-o", "-4", "addr", "show", "up", "scope", "global"])
            .output()
            .await
        {
            if output.status.success() {
                let text = String::from_utf8_lossy(&output.stdout);
                let mut found = Vec::new();
                for line in text.lines() {
                    for token in line.split_whitespace() {
                        if let Some((ip_s, prefix_s)) = token.split_once('/') {
                            if let (Ok(ip), Ok(prefix)) =
                                (ip_s.parse::<Ipv4Addr>(), prefix_s.parse::<u32>())
                            {
                                if is_usable_lan_ipv4(ip) && (1..=30).contains(&prefix) {
                                    let mask_bits = !0u32 << (32 - prefix);
                                    let mask = Ipv4Addr::from(mask_bits);
                                    found.push((ip, compute_broadcast(ip, mask)));
                                }
                            }
                        }
                    }
                }
                if !found.is_empty() {
                    return found;
                }
            }
        }
    }
    Vec::new()
}

fn parse_ipconfig_ipv4_masks(stdout: &str) -> Vec<(Ipv4Addr, Ipv4Addr)> {
    let mut pairs = Vec::new();
    let mut last_ip: Option<Ipv4Addr> = None;

    for line in stdout.lines() {
        let Some(token) = line.split_whitespace().last() else {
            continue;
        };
        let cleaned = token.trim_matches(|c: char| !c.is_ascii_digit() && c != '.');
        let Ok(addr) = cleaned.parse::<Ipv4Addr>() else {
            continue;
        };

        if is_valid_subnet_mask(addr) {
            if let Some(ip) = last_ip.take() {
                if is_usable_lan_ipv4(ip) {
                    pairs.push((ip, compute_broadcast(ip, addr)));
                }
            }
        } else if is_usable_lan_ipv4(addr) {
            last_ip = Some(addr);
        }
    }

    pairs
}

async fn collect_probe_interfaces() -> Vec<(Option<Ipv4Addr>, Vec<Ipv4Addr>)> {
    let mut seen_locals = HashSet::new();
    let mut result = Vec::new();

    for (local_ip, bcast) in collect_windows_interfaces().await {
        if seen_locals.insert(local_ip) {
            let slash24 = compute_broadcast(local_ip, Ipv4Addr::new(255, 255, 255, 0));
            let mut targets = vec![bcast];
            if slash24 != bcast {
                targets.push(slash24);
            }
            targets.push(Ipv4Addr::BROADCAST);
            result.push((Some(local_ip), targets));
        }
    }

    if let Ok(probe_sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
        if probe_sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(SocketAddr::V4(v4)) = probe_sock.local_addr() {
                let ip = *v4.ip();
                if is_usable_lan_ipv4(ip) && seen_locals.insert(ip) {
                    let slash24 = compute_broadcast(ip, Ipv4Addr::new(255, 255, 255, 0));
                    result.push((Some(ip), vec![slash24, Ipv4Addr::BROADCAST]));
                }
            }
        }
    }

    // Fallback unbound socket for general broadcast when adapter enumeration misses an interface.
    result.push((None, vec![Ipv4Addr::BROADCAST]));
    result
}

/// Returns reachable local LAN IPv4 addresses sorted with common Wi-Fi/LAN subnets first.
pub async fn collect_local_ipv4_addresses() -> Vec<Ipv4Addr> {
    let mut ips: Vec<Ipv4Addr> = collect_probe_interfaces()
        .await
        .into_iter()
        .filter_map(|(ip, _)| ip)
        .filter(|ip| is_usable_lan_ipv4(*ip))
        .collect();

    ips.sort_by_key(|ip| {
        let o = ip.octets();
        if o[0] == 192 && o[1] == 168 {
            0
        } else if o[0] == 10 {
            1
        } else if o[0] == 172 && (16..=31).contains(&o[1]) {
            2
        } else {
            3
        }
    });
    ips.dedup();
    ips
}

/// Scans the local Wi-Fi/LAN subnet for listening Coherence Mobile instances via UDP broadcast probes.
pub async fn discover_wifi_devices(timeout: Duration) -> Result<Vec<DiscoveredDevice>, CoreError> {
    discover_wifi_devices_internal(DISCOVERY_PORT, timeout, None).await
}

async fn discover_wifi_devices_internal(
    discovery_port: u16,
    timeout: Duration,
    explicit_targets: Option<Vec<SocketAddr>>,
) -> Result<Vec<DiscoveredDevice>, CoreError> {
    struct ProbeSocket {
        socket: UdpSocket,
        targets: Vec<SocketAddr>,
    }

    let mut probes = Vec::new();

    if let Some(targets) = explicit_targets {
        let sock = UdpSocket::bind("127.0.0.1:0").await?;
        probes.push(ProbeSocket {
            socket: sock,
            targets,
        });
    } else {
        for (local_ip_opt, bcasts) in collect_probe_interfaces().await {
            let bind_addr = SocketAddr::V4(SocketAddrV4::new(
                local_ip_opt.unwrap_or(Ipv4Addr::UNSPECIFIED),
                0,
            ));
            let Ok(sock) = UdpSocket::bind(bind_addr).await else {
                continue;
            };
            if sock.set_broadcast(true).is_err() {
                continue;
            }
            let targets = bcasts
                .into_iter()
                .map(|ip| SocketAddr::V4(SocketAddrV4::new(ip, discovery_port)))
                .collect();
            probes.push(ProbeSocket {
                socket: sock,
                targets,
            });
        }
    }

    if probes.is_empty() {
        return Ok(Vec::new());
    }

    let start = Instant::now();
    for probe in &probes {
        for target in &probe.targets {
            let _ = probe.socket.send_to(DISCOVERY_PROBE, target).await;
        }
    }

    let (tx, mut rx) = tokio::sync::mpsc::channel::<(Vec<u8>, SocketAddr, u32)>(32);

    let mut reader_handles = Vec::new();
    for probe in probes {
        let tx = tx.clone();
        let targets = probe.targets;
        let sock = probe.socket;
        let handle = tokio::spawn(async move {
            let mut reburst_timer = tokio::time::interval(Duration::from_millis(175));
            // Skip immediate first tick since we already transmitted at t=0.
            reburst_timer.tick().await;
            let mut rebursts_left = 3usize;
            let mut buf = [0u8; 2048];
            loop {
                tokio::select! {
                    _ = reburst_timer.tick(), if rebursts_left > 0 => {
                        rebursts_left -= 1;
                        for target in &targets {
                            let _ = sock.send_to(DISCOVERY_PROBE, target).await;
                        }
                    }
                    res = sock.recv_from(&mut buf) => {
                        let Ok((n, peer)) = res else { break; };
                        let rtt = start.elapsed().as_millis().min(u32::MAX as u128) as u32;
                        if tx.send((buf[..n].to_vec(), peer, rtt)).await.is_err() {
                            break;
                        }
                    }
                }
            }
        });
        reader_handles.push(handle);
    }
    drop(tx);

    let mut found: BTreeMap<(String, u16), DiscoveredDevice> = BTreeMap::new();
    let deadline = tokio::time::Instant::now() + timeout;

    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            break;
        }
        let remaining = deadline - now;
        match tokio::time::timeout(remaining, rx.recv()).await {
            Ok(Some((payload, peer, rtt_ms))) => {
                let Ok(ann) = serde_json::from_slice::<DiscoveryAnnouncement>(&payload) else {
                    continue;
                };
                if ann.magic != DISCOVERY_MAGIC {
                    continue;
                }
                let ip = match peer.ip() {
                    IpAddr::V4(v4) if !v4.is_unspecified() => v4.to_string(),
                    IpAddr::V6(v6) => v6.to_string(),
                    _ => match ann.ip {
                        Some(ref s) if !s.is_empty() => s.clone(),
                        _ => continue,
                    },
                };
                let port = ann.port;
                let id = format!("{ip}:{port}");
                let device_name = if ann.device_name.trim().is_empty() {
                    ip.clone()
                } else {
                    ann.device_name
                };
                found.entry((ip.clone(), port)).or_insert(DiscoveredDevice {
                    id,
                    device_name,
                    ip,
                    port,
                    active_lens: ann.active_lens,
                    battery_percent: ann.battery_percent,
                    charging: ann.charging,
                    streaming: ann.streaming,
                    connected: ann.connected,
                    auth_required: ann.auth_required,
                    rtt_ms,
                });
            }
            Ok(None) | Err(_) => break,
        }
    }

    for handle in reader_handles {
        handle.abort();
    }

    let mut devices: Vec<DiscoveredDevice> = found.into_values().collect();
    devices.sort_by(|a, b| {
        b.streaming
            .cmp(&a.streaming)
            .then_with(|| a.device_name.cmp(&b.device_name))
            .then_with(|| a.ip.cmp(&b.ip))
    });
    Ok(devices)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ipconfig_ipv4_and_mask() {
        let sample = r"
Ethernet adapter vEthernet (WSL):
   IPv4 Address. . . . . . . . . . . : 172.24.80.1
   Subnet Mask . . . . . . . . . . . : 255.255.240.0
Wireless LAN adapter Wi-Fi:
   IPv4 Address. . . . . . . . . . . : 192.168.1.50
   Subnet Mask . . . . . . . . . . . : 255.255.255.0
   Default Gateway . . . . . . . . . : 192.168.1.1
";
        let pairs = parse_ipconfig_ipv4_masks(sample);
        assert_eq!(
            pairs,
            vec![
                (Ipv4Addr::new(172, 24, 80, 1), Ipv4Addr::new(172, 24, 95, 255)),
                (Ipv4Addr::new(192, 168, 1, 50), Ipv4Addr::new(192, 168, 1, 255)),
            ]
        );
    }

    #[tokio::test]
    async fn discovers_mock_udp_responder() {
        let responder = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let port = responder.local_addr().unwrap().port();

        let task = tokio::spawn(async move {
            let mut buf = [0u8; 128];
            let (n, peer) = responder.recv_from(&mut buf).await.unwrap();
            assert_eq!(&buf[..n], DISCOVERY_PROBE);

            let reply = DiscoveryAnnouncement {
                magic: DISCOVERY_MAGIC.into(),
                version: 1,
                device_name: "Pixel 8 Pro".into(),
                ip: Some("127.0.0.1".into()),
                port: 47470,
                active_lens: Some("back".into()),
                battery_percent: Some(92),
                charging: Some(false),
                streaming: false,
                connected: false,
                auth_required: false,
            };
            let bytes = serde_json::to_vec(&reply).unwrap();
            responder.send_to(&bytes, peer).await.unwrap();
        });

        let target = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
        let devices = discover_wifi_devices_internal(port, Duration::from_millis(400), Some(vec![target]))
            .await
            .unwrap();

        task.await.unwrap();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].device_name, "Pixel 8 Pro");
        assert_eq!(devices[0].ip, "127.0.0.1");
        assert_eq!(devices[0].port, 47470);
        assert_eq!(devices[0].battery_percent, Some(92));
    }
}
