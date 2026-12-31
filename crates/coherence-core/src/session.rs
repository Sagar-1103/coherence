use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use coherence_protocol::{
    read_packet, write_packet, ControlCommand, HelloMessage, MessageType, Packet,
    TelemetryMessage, VideoConfig, PROTOCOL_VERSION,
};
use socket2::{SockRef, TcpKeepalive};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};

use crate::decoder::H264Decoder;
use crate::{ConnectionStatus, CoreError, StreamStats, TransportMode, VideoSink};

pub struct SessionHandle {
    cmd_tx: mpsc::Sender<ControlCommand>,
    stop_tx: watch::Sender<bool>,
    pub stats_rx: watch::Receiver<StreamStats>,
    pub status_rx: watch::Receiver<ConnectionStatus>,
}

impl SessionHandle {
    pub async fn send_command(&self, cmd: ControlCommand) -> Result<(), CoreError> {
        self.cmd_tx.send(cmd).await.map_err(|_| CoreError::Closed)
    }

    pub fn stop(&self) {
        let _ = self.stop_tx.send(true);
    }
}

fn now_us() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

async fn open_configured_tcp(addr: &str) -> Result<TcpStream, CoreError> {
    let stream = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(addr))
        .await
        .map_err(|_| {
            CoreError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "connect timeout",
            ))
        })??;
    stream.set_nodelay(true)?;
    let keepalive = TcpKeepalive::new()
        .with_time(Duration::from_secs(5))
        .with_interval(Duration::from_secs(2));
    let sock_ref = SockRef::from(&stream);
    let _ = sock_ref.set_tcp_keepalive(&keepalive);
    let _ = sock_ref.set_recv_buffer_size(65_536);
    Ok(stream)
}

#[derive(Debug, Clone, Copy)]
struct ActiveStreamCfg {
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
}

enum SessionOutcome {
    Stopped,
    Rejected(String),
    Lost(String),
}

struct RawVideoJob {
    payload: Vec<u8>,
    timestamp_us: u64,
    rotation: u16,
}

#[allow(clippy::too_many_arguments)]
async fn run_tcp_connection(
    stream: TcpStream,
    token: &Option<String>,
    cmd_rx: &mut mpsc::Receiver<ControlCommand>,
    stop_rx: &mut watch::Receiver<bool>,
    stats_tx: &watch::Sender<StreamStats>,
    status_tx: &watch::Sender<ConnectionStatus>,
    decode_tx: &mpsc::Sender<RawVideoJob>,
    sinks: &[Arc<dyn VideoSink>],
    resume_stream: Option<ActiveStreamCfg>,
) -> (SessionOutcome, Option<ActiveStreamCfg>) {
    let (mut reader, mut writer) = stream.into_split();
    let mut desired_stream = resume_stream;

    let hello = HelloMessage {
        version: PROTOCOL_VERSION,
        device_name: "Coherence Desktop".into(),
        token: token.clone(),
        supported_resolutions: vec![],
    };
    if let Ok(pkt) = Packet::json(MessageType::Hello, now_us(), &hello) {
        if let Err(e) = write_packet(&mut writer, &pkt).await {
            return (SessionOutcome::Lost(e.to_string()), desired_stream);
        }
    }

    let _ = status_tx.send(ConnectionStatus::Connected);

    if let Some(cfg) = resume_stream {
        let cmd = ControlCommand::StartStream {
            width: cfg.width,
            height: cfg.height,
            fps: cfg.fps,
            bitrate_bps: cfg.bitrate_bps,
        };
        if let Ok(pkt) = Packet::json(MessageType::ControlCmd, now_us(), &cmd) {
            let _ = write_packet(&mut writer, &pkt).await;
        }
    }

    let mut ping_interval = tokio::time::interval(Duration::from_secs(2));
    ping_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let mut rotation: u16 = 0;
    let mut bytes_in_window: u64 = 0;
    let mut bitrate_window_start = Instant::now();
    let mut last_ping_sent: Option<Instant> = None;
    let mut last_rx = Instant::now();
    let mut awaiting_idr = resume_stream.is_some();

    loop {
        tokio::select! {
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    return (SessionOutcome::Stopped, desired_stream);
                }
            }
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else {
                    return (SessionOutcome::Stopped, desired_stream);
                };
                match &cmd {
                    ControlCommand::StartStream { width, height, fps, bitrate_bps }
                    | ControlCommand::SetQuality { width, height, fps, bitrate_bps } => {
                        desired_stream = Some(ActiveStreamCfg {
                            width: *width,
                            height: *height,
                            fps: *fps,
                            bitrate_bps: *bitrate_bps,
                        });
                    }
                    ControlCommand::StopStream => {
                        desired_stream = None;
                    }
                    _ => {}
                }
                if let Ok(pkt) = Packet::json(MessageType::ControlCmd, now_us(), &cmd) {
                    if let Err(e) = write_packet(&mut writer, &pkt).await {
                        return (SessionOutcome::Lost(e.to_string()), desired_stream);
                    }
                }
            }
            _ = ping_interval.tick() => {
                if last_rx.elapsed() > Duration::from_secs(14) {
                    return (SessionOutcome::Lost("Connection timed out".into()), desired_stream);
                }
                if let Ok(ping_pkt) = Packet::new(MessageType::Ping, 0, now_us(), Vec::new()) {
                    last_ping_sent = Some(Instant::now());
                    if write_packet(&mut writer, &ping_pkt).await.is_err() {
                        return (SessionOutcome::Lost("Connection lost".into()), desired_stream);
                    }
                }
            }
            res = read_packet(&mut reader) => {
                match res {
                    Ok(pkt) => {
                        last_rx = Instant::now();
                        match pkt.header.msg_type {
                            MessageType::Hello => {
                                if let Ok(remote_hello) = pkt.parse_json::<HelloMessage>() {
                                    if remote_hello.token.as_deref() == Some("REJECTED") {
                                        return (
                                            SessionOutcome::Rejected("Incorrect Wi-Fi PIN on mobile device".into()),
                                            None,
                                        );
                                    }
                                    stats_tx.send_modify(|s| {
                                        s.device_name = Some(remote_hello.device_name);
                                    });
                                }
                            }
                            MessageType::VideoConfig => {
                                if let Ok(cfg) = pkt.parse_json::<VideoConfig>() {
                                    rotation = cfg.rotation;
                                    let cs = cfg.color_space;
                                    stats_tx.send_modify(|s| {
                                        s.width = cfg.width;
                                        s.height = cfg.height;
                                        s.color_space = cs;
                                    });
                                }
                            }
                            MessageType::VideoFrame => {
                                bytes_in_window += pkt.payload.len() as u64;
                                let elapsed = bitrate_window_start.elapsed();
                                if elapsed >= Duration::from_secs(1) {
                                    let kbps = ((bytes_in_window as f64 * 8.0) / elapsed.as_secs_f64() / 1000.0) as u32;
                                    stats_tx.send_modify(|s| s.bitrate_kbps = kbps);
                                    bytes_in_window = 0;
                                    bitrate_window_start = Instant::now();
                                }

                                let is_idr = pkt.header.is_keyframe();
                                if awaiting_idr && !is_idr {
                                    continue;
                                }
                                if is_idr {
                                    awaiting_idr = false;
                                }

                                let job = RawVideoJob {
                                    payload: pkt.payload,
                                    timestamp_us: pkt.header.timestamp_us,
                                    rotation,
                                };
                                if let Err(mpsc::error::TrySendError::Full(dropped)) = decode_tx.try_send(job) {
                                    if is_idr {
                                        let _ = decode_tx.send(dropped).await;
                                    } else if !awaiting_idr {
                                        awaiting_idr = true;
                                        if let Ok(idr_pkt) = Packet::json(
                                            MessageType::ControlCmd,
                                            now_us(),
                                            &ControlCommand::RequestIdr,
                                        ) {
                                            let _ = write_packet(&mut writer, &idr_pkt).await;
                                        }
                                    }
                                }
                            }
                            MessageType::Telemetry => {
                                if let Ok(tel) = pkt.parse_json::<TelemetryMessage>() {
                                    let stopped = tel.streaming == Some(false) && stats_tx.borrow().streaming;
                                    stats_tx.send_modify(|s| {
                                        s.battery_percent = tel.battery_percent;
                                        s.charging = tel.charging;
                                        s.thermal_warning = tel.thermal_warning;
                                        s.active_lens = tel.active_lens;
                                        if let Some(mirrored) = tel.mirror {
                                            s.mirror = mirrored;
                                        }
                                        if let Some(deg) = tel.rotation_offset {
                                            s.rotation_offset = deg % 360;
                                        }
                                        if let Some(z) = tel.zoom_ratio {
                                            s.zoom_ratio = z;
                                        }
                                        if let Some(mz) = tel.max_zoom {
                                            s.max_zoom = mz;
                                        }
                                        if let Some(ev) = tel.exposure_ev {
                                            s.exposure_ev = ev;
                                        }
                                        if let Some(emin) = tel.exposure_min {
                                            s.exposure_min = emin;
                                        }
                                        if let Some(emax) = tel.exposure_max {
                                            s.exposure_max = emax;
                                        }
                                        if let Some(lock) = tel.orientation_lock {
                                            s.orientation_lock = lock;
                                        }
                                        if let Some(is_streaming) = tel.streaming {
                                            s.streaming = is_streaming;
                                            if !is_streaming {
                                                s.fps = 0.0;
                                                s.bitrate_kbps = 0;
                                            }
                                        }
                                    });
                                    if stopped {
                                        desired_stream = None;
                                        for sink in sinks {
                                            sink.on_disconnected();
                                        }
                                    }
                                }
                            }
                            MessageType::Pong => {
                                if let Some(sent) = last_ping_sent.take() {
                                    let rtt = sent.elapsed().as_millis() as u32;
                                    stats_tx.send_modify(|s| s.rtt_ms = Some(rtt));
                                }
                            }
                            MessageType::Ping => {
                                if let Ok(pong) = Packet::new(MessageType::Pong, 0, pkt.header.timestamp_us, Vec::new()) {
                                    let _ = write_packet(&mut writer, &pong).await;
                                }
                            }
                            MessageType::ControlCmd => {}
                        }
                    }
                    Err(e) => {
                        return (SessionOutcome::Lost(e.to_string()), desired_stream);
                    }
                }
            }
        }
    }
}

/// Connects to the mobile Coherence TCP server at `addr` and spawns the async streaming loop.
pub async fn connect_stream(
    addr: String,
    transport: TransportMode,
    token: Option<String>,
    sinks: Vec<Arc<dyn VideoSink>>,
) -> Result<SessionHandle, CoreError> {
    let initial_stream = open_configured_tcp(&addr).await?;

    let (cmd_tx, mut cmd_rx) = mpsc::channel::<ControlCommand>(32);
    let (stop_tx, mut stop_rx) = watch::channel(false);
    let (stats_tx, stats_rx) = watch::channel(StreamStats {
        transport: Some(transport),
        ..Default::default()
    });
    let (status_tx, status_rx) = watch::channel(ConnectionStatus::Connecting);

    // Tight decode queue (~4 frames max) bounds latency while preserving H.264 reference chains.
    let (decode_tx, mut decode_rx) = mpsc::channel::<RawVideoJob>(4);

    let decode_sinks = sinks.clone();
    let decode_stats_tx = stats_tx.clone();
    tokio::task::spawn_blocking(move || {
        let mut decoder = match H264Decoder::new() {
            Ok(d) => d,
            Err(e) => {
                log::error!("Failed to initialize H.264 decoder: {e}");
                return;
            }
        };
        let mut fps_window_start = Instant::now();
        let mut fps_frames = 0u32;

        while let Some(job) = decode_rx.blocking_recv() {
            match decoder.decode_annex_b(&job.payload, job.timestamp_us, job.rotation) {
                Ok(Some(frame)) => {
                    fps_frames += 1;
                    let elapsed = fps_window_start.elapsed();
                    if elapsed >= Duration::from_secs(1) {
                        let fps = fps_frames as f32 / elapsed.as_secs_f32();
                        let w = frame.width;
                        let h = frame.height;
                        decode_stats_tx.send_modify(|s| {
                            s.width = w;
                            s.height = h;
                            s.fps = (fps * 10.0).round() / 10.0;
                        });
                        fps_frames = 0;
                        fps_window_start = Instant::now();
                    } else {
                        let w = frame.width;
                        let h = frame.height;
                        decode_stats_tx.send_modify(|s| {
                            if s.width == 0 {
                                s.width = w;
                                s.height = h;
                            }
                        });
                    }
                    for sink in &decode_sinks {
                        sink.on_frame(&frame);
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    log::debug!("Decoder frame error (awaiting next IDR): {e}");
                }
            }
        }
        for sink in &decode_sinks {
            sink.on_disconnected();
        }
    });

    tokio::spawn(async move {
        let mut current_stream = Some(initial_stream);
        let mut resume_stream: Option<ActiveStreamCfg> = None;

        loop {
            let stream = match current_stream.take() {
                Some(s) => s,
                None => {
                    let backoffs = [
                        Duration::from_millis(800),
                        Duration::from_millis(1500),
                        Duration::from_millis(2500),
                        Duration::from_millis(4000),
                    ];
                    let mut reconnected = None;
                    let mut last_err = "Connection lost".to_string();
                    for delay in backoffs {
                        tokio::select! {
                            _ = stop_rx.changed() => {
                                if *stop_rx.borrow() {
                                    let _ = status_tx.send(ConnectionStatus::Idle);
                                    return;
                                }
                            }
                            _ = tokio::time::sleep(delay) => {}
                        }
                        if *stop_rx.borrow() {
                            let _ = status_tx.send(ConnectionStatus::Idle);
                            return;
                        }
                        match open_configured_tcp(&addr).await {
                            Ok(s) => {
                                reconnected = Some(s);
                                break;
                            }
                            Err(e) => {
                                last_err = e.to_string();
                            }
                        }
                    }
                    match reconnected {
                        Some(s) => s,
                        None => {
                            let _ = status_tx.send(ConnectionStatus::Error(last_err));
                            return;
                        }
                    }
                }
            };

            let (outcome, desired) = run_tcp_connection(
                stream,
                &token,
                &mut cmd_rx,
                &mut stop_rx,
                &stats_tx,
                &status_tx,
                &decode_tx,
                &sinks,
                resume_stream,
            )
            .await;

            match outcome {
                SessionOutcome::Stopped => {
                    let _ = status_tx.send(ConnectionStatus::Idle);
                    return;
                }
                SessionOutcome::Rejected(msg) => {
                    for sink in &sinks {
                        sink.on_disconnected();
                    }
                    let _ = status_tx.send(ConnectionStatus::Error(msg));
                    return;
                }
                SessionOutcome::Lost(err) => {
                    if *stop_rx.borrow() {
                        let _ = status_tx.send(ConnectionStatus::Idle);
                        return;
                    }
                    let _ = &err;
                    resume_stream = desired;
                    stats_tx.send_modify(|s| {
                        s.streaming = false;
                        s.fps = 0.0;
                        s.bitrate_kbps = 0;
                    });
                    for sink in &sinks {
                        sink.on_disconnected();
                    }
                    let _ = status_tx.send(ConnectionStatus::Reconnecting);
                }
            }
        }
    });

    Ok(SessionHandle {
        cmd_tx,
        stop_tx,
        stats_rx,
        status_rx,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DecodedFrame;
    use tokio::net::TcpListener;

    struct DummySink;
    impl VideoSink for DummySink {
        fn on_frame(&self, _frame: &DecodedFrame) {}
    }

    #[tokio::test]
    async fn session_handshake_command_and_telemetry() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();

        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let hello = read_packet(&mut socket).await.unwrap();
            assert_eq!(hello.header.msg_type, MessageType::Hello);

            let srv_hello = HelloMessage {
                version: PROTOCOL_VERSION,
                device_name: "Pixel Test".into(),
                token: None,
                supported_resolutions: vec![],
            };
            write_packet(
                &mut socket,
                &Packet::json(MessageType::Hello, 1, &srv_hello).unwrap(),
            )
            .await
            .unwrap();
            let tel = TelemetryMessage {
                battery_percent: Some(88),
                charging: Some(true),
                thermal_warning: false,
                active_lens: Some("back".into()),
                actual_fps: Some(30.0),
                streaming: Some(false),
                mirror: Some(false),
                rotation_offset: Some(0),
                ..Default::default()
            };
            write_packet(
                &mut socket,
                &Packet::json(MessageType::Telemetry, 2, &tel).unwrap(),
            )
            .await
            .unwrap();

            let cmd = read_packet(&mut socket).await.unwrap();
            assert_eq!(cmd.header.msg_type, MessageType::ControlCmd);
            assert_eq!(
                cmd.parse_json::<ControlCommand>().unwrap(),
                ControlCommand::SetTorch { enabled: true }
            );
            socket
        });

        let handle = connect_stream(addr, TransportMode::Usb, None, vec![Arc::new(DummySink)])
            .await
            .unwrap();
        handle
            .send_command(ControlCommand::SetTorch { enabled: true })
            .await
            .unwrap();

        let _server_socket = tokio::time::timeout(Duration::from_secs(2), server)
            .await
            .unwrap()
            .unwrap();

        let mut stats_rx = handle.stats_rx.clone();
        let stats = tokio::time::timeout(
            Duration::from_secs(2),
            stats_rx.wait_for(|s| s.battery_percent == Some(88)),
        )
        .await
        .unwrap()
        .unwrap()
        .clone();
        assert_eq!(stats.device_name.as_deref(), Some("Pixel Test"));
        assert_eq!(stats.battery_percent, Some(88));
        assert_eq!(stats.active_lens.as_deref(), Some("back"));
        handle.stop();
    }

    #[tokio::test]
    async fn session_rejects_bad_pin_without_reconnecting() {
        use tokio::io::AsyncWriteExt;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();

        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _hello = read_packet(&mut socket).await.unwrap();
            let rej = HelloMessage {
                version: PROTOCOL_VERSION,
                device_name: "Pixel Auth".into(),
                token: Some("REJECTED".into()),
                supported_resolutions: vec![],
            };
            let _ = write_packet(&mut socket, &Packet::json(MessageType::Hello, 1, &rej).unwrap()).await;
            let _ = socket.shutdown().await;
            let _ = read_packet(&mut socket).await;
        });

        let handle = connect_stream(addr, TransportMode::Wifi, Some("0000".into()), vec![Arc::new(DummySink)])
            .await
            .unwrap();
        let mut status_rx = handle.status_rx.clone();
        let status = tokio::time::timeout(
            Duration::from_secs(2),
            status_rx.wait_for(|s| matches!(s, ConnectionStatus::Error(_))),
        )
        .await
        .unwrap()
        .unwrap()
        .clone();
        assert!(matches!(status, ConnectionStatus::Error(ref msg) if msg.contains("PIN")));
    }
}
