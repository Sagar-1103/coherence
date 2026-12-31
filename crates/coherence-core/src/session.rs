use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use coherence_protocol::{
    read_packet, write_packet, ControlCommand, HelloMessage, MessageType, Packet,
    TelemetryMessage, VideoConfig, PROTOCOL_VERSION,
};
use socket2::{SockRef, TcpKeepalive};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};

use crate::audio::AudioSink;
use crate::decoder::{DecoderPreference, H264Decoder, VideoCodec};
use crate::frame_fx::{FrameFxCache, VideoAdjustments};
use crate::quality::{QualityController, QualityEvalInput, QualityPolicy, QualityTarget};
use crate::vcam::VcamSink;
use crate::{ConnectionStatus, CoreError, StreamStats, TransportMode, VideoSink};

#[derive(Clone, Default)]
pub struct SessionOptions {
    pub decoder_pref: DecoderPreference,
    pub audio_sink: Option<Arc<dyn AudioSink>>,
    pub adjustments: Option<Arc<RwLock<VideoAdjustments>>>,
    pub quality_policy: Option<Arc<RwLock<QualityPolicy>>>,
    pub vcam_sink: Option<Arc<VcamSink>>,
}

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

    /// Politely asks the remote peer to tear down its active client state before closing.
    pub async fn stop_gracefully(&self) {
        let _ = tokio::time::timeout(
            Duration::from_millis(200),
            self.cmd_tx.send(ControlCommand::Disconnect),
        )
        .await;
        tokio::time::sleep(Duration::from_millis(40)).await;
        self.stop();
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
        .with_time(Duration::from_secs(10))
        .with_interval(Duration::from_secs(3));
    let sock_ref = SockRef::from(&stream);
    let _ = sock_ref.set_tcp_keepalive(&keepalive);
    let _ = sock_ref.set_recv_buffer_size(524_288);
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
    codec: VideoCodec,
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
    audio_sink: Option<&Arc<dyn AudioSink>>,
    quality_policy: Option<&Arc<RwLock<QualityPolicy>>>,
    adjustments: Option<&Arc<RwLock<VideoAdjustments>>>,
    vcam_sink: Option<&Arc<VcamSink>>,
    resume_stream: Option<ActiveStreamCfg>,
) -> (SessionOutcome, Option<ActiveStreamCfg>) {
    let (mut reader, mut writer) = stream.into_split();
    let mut desired_stream = resume_stream;
    let mut pcm_scratch = Vec::<i16>::with_capacity(960);
    let mut audio_pkt_count = 0u32;

    let initial_policy = quality_policy
        .and_then(|p| p.read().ok().map(|g| *g))
        .unwrap_or_default();
    let mut quality_ctrl = QualityController::new(initial_policy);
    let mut supported_resolutions: Vec<coherence_protocol::ResolutionOption>;
    let mut queue_drops_in_tick: u32 = 0;

    // 1. Await server challenge HelloMessage (nonce + capabilities) before responding.
    let challenge_pkt = match tokio::time::timeout(Duration::from_secs(5), read_packet(&mut reader)).await {
        Ok(Ok(pkt)) if pkt.header.msg_type == MessageType::Hello => pkt,
        Ok(Ok(_)) => {
            return (
                SessionOutcome::Lost("Unexpected initial handshake packet".into()),
                desired_stream,
            );
        }
        Ok(Err(e)) => return (SessionOutcome::Lost(e.to_string()), desired_stream),
        Err(_) => {
            return (
                SessionOutcome::Lost("Timed out waiting for mobile handshake challenge".into()),
                desired_stream,
            );
        }
    };
    let challenge = match challenge_pkt.parse_json::<HelloMessage>() {
        Ok(h) => h,
        Err(e) => return (SessionOutcome::Lost(e.to_string()), desired_stream),
    };
    if challenge.token.as_deref() == Some("REJECTED") {
        return (
            SessionOutcome::Rejected("Incorrect Wi-Fi PIN on mobile device".into()),
            None,
        );
    }
    supported_resolutions = challenge.supported_resolutions.clone();
    let initial_res_list = challenge.supported_resolutions;
    let initial_device_name = challenge.device_name;
    stats_tx.send_modify(|s| {
        s.device_name = Some(initial_device_name);
        s.supported_resolutions = initial_res_list;
    });

    // 2. Compute HMAC-SHA256 challenge-response proof when a shared secret and nonce exist
    // so plaintext PINs or QR secrets never travel over the Wi-Fi link.
    let outbound_token = match (token.as_ref(), challenge.nonce.as_deref()) {
        (Some(secret), Some(nonce)) => Some(crate::security::hmac_sha256_hex(
            secret.as_bytes(),
            format!("CHRC_AUTH_V1:{nonce}").as_bytes(),
        )),
        (Some(secret), None) => Some(secret.clone()),
        (None, _) => None,
    };

    let hello = HelloMessage {
        version: PROTOCOL_VERSION,
        device_name: "Coherence Desktop".into(),
        token: outbound_token,
        nonce: None,
        supported_resolutions: vec![],
    };
    if let Ok(pkt) = Packet::json(MessageType::Hello, now_us(), &hello) {
        if let Err(e) = write_packet(&mut writer, &pkt).await {
            return (SessionOutcome::Lost(e.to_string()), desired_stream);
        }
    }

    // 3. Await auth verdict HelloMessage from mobile before marking Connected.
    let verdict_pkt = match tokio::time::timeout(Duration::from_secs(5), read_packet(&mut reader)).await {
        Ok(Ok(pkt)) if pkt.header.msg_type == MessageType::Hello => pkt,
        Ok(Ok(_)) => {
            return (
                SessionOutcome::Lost("Unexpected auth verdict packet".into()),
                desired_stream,
            );
        }
        Ok(Err(e)) => return (SessionOutcome::Lost(e.to_string()), desired_stream),
        Err(_) => {
            return (
                SessionOutcome::Lost("Timed out waiting for auth confirmation".into()),
                desired_stream,
            );
        }
    };
    if let Ok(verdict) = verdict_pkt.parse_json::<HelloMessage>() {
        if verdict.token.as_deref() == Some("REJECTED") {
            return (
                SessionOutcome::Rejected("Incorrect Wi-Fi PIN on mobile device".into()),
                None,
            );
        }
        if !verdict.supported_resolutions.is_empty() {
            supported_resolutions = verdict.supported_resolutions.clone();
            let res_list = verdict.supported_resolutions;
            let dev_name = verdict.device_name;
            stats_tx.send_modify(|s| {
                s.device_name = Some(dev_name);
                s.supported_resolutions = res_list;
            });
        }
    }

    let _ = status_tx.send(ConnectionStatus::Connected);

    if let Some(cfg) = resume_stream {
        quality_ctrl.reset_applied(Some(QualityTarget {
            width: cfg.width,
            height: cfg.height,
            fps: cfg.fps,
            bitrate_bps: cfg.bitrate_bps,
        }));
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
    let mut eval_interval = tokio::time::interval(Duration::from_secs(1));
    eval_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let mut rotation: u16 = 0;
    let mut current_codec = VideoCodec::H264;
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
                        let target = QualityTarget {
                            width: *width,
                            height: *height,
                            fps: *fps,
                            bitrate_bps: *bitrate_bps,
                        };
                        desired_stream = Some(ActiveStreamCfg {
                            width: *width,
                            height: *height,
                            fps: *fps,
                            bitrate_bps: *bitrate_bps,
                        });
                        quality_ctrl.reset_applied(Some(target));
                    }
                    ControlCommand::StopStream => {
                        desired_stream = None;
                        quality_ctrl.reset_applied(None);
                    }
                    ControlCommand::Disconnect => {
                        if let Ok(pkt) = Packet::json(MessageType::ControlCmd, now_us(), &cmd) {
                            let _ = write_packet(&mut writer, &pkt).await;
                        }
                        return (SessionOutcome::Stopped, None);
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
            _ = eval_interval.tick() => {
                if let Some(p_lock) = quality_policy {
                    if let Ok(guard) = p_lock.read() {
                        quality_ctrl.update_policy(*guard);
                    }
                }
                let vcam_req = vcam_sink.and_then(|v| v.demand_info().1);
                let cur_stats = stats_tx.borrow().clone();
                let drops = std::mem::take(&mut queue_drops_in_tick);
                let decision = quality_ctrl.evaluate(QualityEvalInput {
                    now: Instant::now(),
                    streaming: cur_stats.streaming,
                    rtt_ms: cur_stats.rtt_ms,
                    queue_drops: drops,
                    actual_fps: cur_stats.fps,
                    thermal_warning: cur_stats.thermal_warning,
                    vcam_requested: vcam_req,
                    supported_resolutions: &supported_resolutions,
                });
                let (req_w, req_h, req_fps) = match vcam_req {
                    Some((w, h, fps)) => (Some(w), Some(h), Some(fps)),
                    None => (None, None, None),
                };
                stats_tx.send_modify(|s| {
                    s.auto_quality_active = decision.abr_active;
                    s.thermal_throttled = decision.thermal_throttled;
                    s.vcam_requested_width = req_w;
                    s.vcam_requested_height = req_h;
                    s.vcam_requested_fps = req_fps;
                });
                if decision.changed && cur_stats.streaming {
                    let eff = decision.effective;
                    desired_stream = Some(ActiveStreamCfg {
                        width: eff.width,
                        height: eff.height,
                        fps: eff.fps,
                        bitrate_bps: eff.bitrate_bps,
                    });
                    let cmd = ControlCommand::SetQuality {
                        width: eff.width,
                        height: eff.height,
                        fps: eff.fps,
                        bitrate_bps: eff.bitrate_bps,
                    };
                    if let Ok(pkt) = Packet::json(MessageType::ControlCmd, now_us(), &cmd) {
                        if let Err(e) = write_packet(&mut writer, &pkt).await {
                            return (SessionOutcome::Lost(e.to_string()), desired_stream);
                        }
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
                                    supported_resolutions = remote_hello.supported_resolutions.clone();
                                    let res_list = remote_hello.supported_resolutions;
                                    stats_tx.send_modify(|s| {
                                        s.device_name = Some(remote_hello.device_name);
                                        s.supported_resolutions = res_list;
                                    });
                                }
                            }
                            MessageType::VideoConfig => {
                                if let Ok(cfg) = pkt.parse_json::<VideoConfig>() {
                                    rotation = cfg.rotation;
                                    current_codec = VideoCodec::from_wire(&cfg.codec);
                                    let cs = cfg.color_space;
                                    let codec_str = current_codec.as_str().to_string();
                                    stats_tx.send_modify(|s| {
                                        s.width = cfg.width;
                                        s.height = cfg.height;
                                        s.color_space = cs;
                                        s.codec = codec_str;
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
                                    codec: current_codec,
                                };
                                if let Err(mpsc::error::TrySendError::Full(dropped)) = decode_tx.try_send(job) {
                                    queue_drops_in_tick = queue_drops_in_tick.saturating_add(1);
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
                                    if tel.disconnected {
                                        for sink in sinks {
                                            sink.on_disconnected();
                                        }
                                        if let Some(sink) = audio_sink {
                                            sink.on_disconnected();
                                        }
                                        return (SessionOutcome::Stopped, None);
                                    }
                                    let stopped = tel.streaming == Some(false) && stats_tx.borrow().streaming;
                                    let audio_disabled = tel.audio_enabled == Some(false) && stats_tx.borrow().audio_enabled;
                                    let paused_changed = tel.paused.and_then(|p| {
                                        if stats_tx.borrow().paused != p {
                                            Some(p)
                                        } else {
                                            None
                                        }
                                    });
                                    stats_tx.send_modify(|s| {
                                        s.battery_percent = tel.battery_percent;
                                        s.charging = tel.charging;
                                        s.thermal_warning = tel.thermal_warning;
                                        s.active_lens = tel.active_lens;
                                        if let Some(mirrored) = tel.mirror {
                                            s.mirror = mirrored;
                                        }
                                        if let Some(torch) = tel.torch_enabled {
                                            s.torch_enabled = torch;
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
                                                s.paused = false;
                                                s.torch_enabled = false;
                                            }
                                        }
                                        if let Some(p) = tel.paused {
                                            s.paused = p;
                                            if p {
                                                s.fps = 0.0;
                                            }
                                        }
                                        if let Some(tw) = tel.target_width {
                                            s.target_width = Some(tw);
                                        }
                                        if let Some(th) = tel.target_height {
                                            s.target_height = Some(th);
                                        }
                                        if let Some(tf) = tel.target_fps {
                                            s.target_fps = Some(tf);
                                        }
                                        if let Some(tb) = tel.target_bitrate_bps {
                                            s.target_bitrate_bps = Some(tb);
                                        }
                                        if let Some(audio_on) = tel.audio_enabled {
                                            s.audio_enabled = audio_on;
                                            if !audio_on {
                                                s.audio_level = 0.0;
                                            }
                                        }
                                        if let Some(src) = tel.audio_source {
                                            s.audio_source = src;
                                        }
                                        if let Some(codec) = tel.codec {
                                            s.codec = codec;
                                        }
                                        if tel.wifi_ip.is_some() {
                                            s.wifi_ip = tel.wifi_ip;
                                        }
                                        if tel.wifi_port.is_some() {
                                            s.wifi_port = tel.wifi_port;
                                        }
                                    });
                                    if let (Some(tw), Some(th), Some(tf), Some(tb)) = (
                                        tel.target_width,
                                        tel.target_height,
                                        tel.target_fps,
                                        tel.target_bitrate_bps,
                                    ) {
                                        if desired_stream.is_some() {
                                            desired_stream = Some(ActiveStreamCfg {
                                                width: tw,
                                                height: th,
                                                fps: tf,
                                                bitrate_bps: tb,
                                            });
                                        }
                                    }
                                    if let Some(paused_now) = paused_changed {
                                        if let Some(adj_lock) = adjustments {
                                            if let Ok(mut guard) = adj_lock.write() {
                                                guard.paused = paused_now;
                                            }
                                        }
                                        if paused_now {
                                            for sink in sinks {
                                                sink.on_disconnected();
                                            }
                                        }
                                    }
                                    if stopped {
                                        desired_stream = None;
                                        if let Some(adj_lock) = adjustments {
                                            if let Ok(mut guard) = adj_lock.write() {
                                                guard.paused = false;
                                            }
                                        }
                                        for sink in sinks {
                                            sink.on_disconnected();
                                        }
                                    }
                                    if audio_disabled {
                                        if let Some(sink) = audio_sink {
                                            sink.on_disconnected();
                                        }
                                    }
                                }
                            }
                            MessageType::AudioConfig => {
                                if let Ok(cfg) = pkt.parse_json::<coherence_protocol::AudioConfig>() {
                                    if let Some(sink) = audio_sink {
                                        sink.on_config(&cfg);
                                    }
                                    stats_tx.send_modify(|s| {
                                        s.audio_enabled = true;
                                    });
                                }
                            }
                            MessageType::AudioFrame => {
                                if pkt.payload.len() >= 2 && (pkt.payload.len() & 1) == 0 {
                                    pcm_scratch.clear();
                                    pcm_scratch.extend(
                                        pkt.payload
                                            .chunks_exact(2)
                                            .map(|c| i16::from_le_bytes([c[0], c[1]])),
                                    );
                                    if let Some(sink) = audio_sink {
                                        sink.on_pcm16(pkt.header.timestamp_us, &pcm_scratch);
                                        audio_pkt_count = audio_pkt_count.wrapping_add(1);
                                        if audio_pkt_count.is_multiple_of(5) {
                                            let lvl = sink.current_level();
                                            stats_tx.send_modify(|s| {
                                                s.audio_enabled = true;
                                                s.audio_level = lvl;
                                            });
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
    connect_stream_with_options(addr, transport, token, sinks, SessionOptions::default()).await
}

pub async fn connect_stream_with_options(
    addr: String,
    transport: TransportMode,
    token: Option<String>,
    sinks: Vec<Arc<dyn VideoSink>>,
    options: SessionOptions,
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
    let decoder_pref = options.decoder_pref;
    let adjustments_lock = options
        .adjustments
        .unwrap_or_else(|| Arc::new(RwLock::new(VideoAdjustments::default())));
    let decode_adjustments = Arc::clone(&adjustments_lock);
    tokio::task::spawn_blocking(move || {
        let mut decoder = match H264Decoder::with_preference(decoder_pref) {
            Ok(d) => d,
            Err(e) => {
                log::error!("Failed to initialize H.264 decoder: {e}");
                return;
            }
        };
        let initial_backend = decoder.backend_label().to_string();
        decode_stats_tx.send_modify(|s| {
            s.active_decoder = Some(initial_backend);
        });
        let mut fps_window_start = Instant::now();
        let mut fps_frames = 0u32;
        let mut fx_cache = FrameFxCache::default();
        let mut pause_cleared = false;

        while let Some(job) = decode_rx.blocking_recv() {
            let adj = decode_adjustments
                .read()
                .map(|g| *g)
                .unwrap_or_default();
            if adj.paused {
                if !pause_cleared {
                    pause_cleared = true;
                    decode_stats_tx.send_modify(|s| {
                        s.paused = true;
                        s.fps = 0.0;
                    });
                    for sink in &decode_sinks {
                        sink.on_disconnected();
                    }
                }
                continue;
            }
            if pause_cleared {
                pause_cleared = false;
                decode_stats_tx.send_modify(|s| {
                    s.paused = false;
                });
            }

            if let Err(e) = decoder.ensure_codec(job.codec) {
                log::warn!("Failed to switch video decoder to {:?}: {e}", job.codec);
                continue;
            }
            match decoder.decode_annex_b(&job.payload, job.timestamp_us, job.rotation) {
                Ok(Some(raw_frame)) => {
                    let frame = fx_cache.apply(&raw_frame, &adj);
                    let backend_now = decoder.backend_label();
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
                            if s.active_decoder.as_deref() != Some(backend_now) {
                                s.active_decoder = Some(backend_now.to_string());
                            }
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
                            if s.active_decoder.as_deref() != Some(backend_now) {
                                s.active_decoder = Some(backend_now.to_string());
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

    let audio_sink = options.audio_sink;
    let quality_policy = options.quality_policy;
    let adjustments = Some(adjustments_lock);
    let vcam_sink = options.vcam_sink;
    tokio::spawn(async move {
        let mut current_stream = Some(initial_stream);
        let mut resume_stream: Option<ActiveStreamCfg> = None;
        let mut reconnect_started: Option<Instant> = None;
        let mut video_cleared_for_reconnect = false;
        const RECONNECT_HOLD_GRACE: Duration = Duration::from_millis(2_500);

        loop {
            let stream = match current_stream.take() {
                Some(s) => s,
                None => {
                    let backoffs = [
                        Duration::from_millis(150),
                        Duration::from_millis(350),
                        Duration::from_millis(700),
                        Duration::from_millis(1400),
                        Duration::from_millis(2500),
                    ];
                    let mut reconnected = None;
                    let mut last_err = "Connection lost".to_string();
                    for delay in backoffs {
                        if !video_cleared_for_reconnect
                            && reconnect_started
                                .map(|t| t.elapsed() >= RECONNECT_HOLD_GRACE)
                                .unwrap_or(false)
                        {
                            video_cleared_for_reconnect = true;
                            for sink in &sinks {
                                sink.on_disconnected();
                            }
                        }
                        tokio::select! {
                            _ = stop_rx.changed() => {
                                if *stop_rx.borrow() {
                                    for sink in &sinks {
                                        sink.on_disconnected();
                                    }
                                    let _ = status_tx.send(ConnectionStatus::Idle);
                                    return;
                                }
                            }
                            _ = tokio::time::sleep(delay) => {}
                        }
                        if *stop_rx.borrow() {
                            for sink in &sinks {
                                sink.on_disconnected();
                            }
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
                        Some(s) => {
                            reconnect_started = None;
                            video_cleared_for_reconnect = false;
                            s
                        }
                        None => {
                            for sink in &sinks {
                                sink.on_disconnected();
                            }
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
                audio_sink.as_ref(),
                quality_policy.as_ref(),
                adjustments.as_ref(),
                vcam_sink.as_ref(),
                resume_stream,
            )
            .await;

            match outcome {
                SessionOutcome::Stopped => {
                    if let Some(sink) = audio_sink.as_ref() {
                        sink.on_disconnected();
                    }
                    let _ = status_tx.send(ConnectionStatus::Idle);
                    return;
                }
                SessionOutcome::Rejected(msg) => {
                    for sink in &sinks {
                        sink.on_disconnected();
                    }
                    if let Some(sink) = audio_sink.as_ref() {
                        sink.on_disconnected();
                    }
                    let _ = status_tx.send(ConnectionStatus::Error(msg));
                    return;
                }
                SessionOutcome::Lost(err) => {
                    if *stop_rx.borrow() {
                        for sink in &sinks {
                            sink.on_disconnected();
                        }
                        if let Some(sink) = audio_sink.as_ref() {
                            sink.on_disconnected();
                        }
                        let _ = status_tx.send(ConnectionStatus::Idle);
                        return;
                    }
                    let _ = &err;
                    resume_stream = desired;
                    // Hold the last decoded video frame cleanly during brief Wi-Fi drops
                    // instead of flashing the standby placeholder immediately.
                    if reconnect_started.is_none() {
                        reconnect_started = Some(Instant::now());
                        video_cleared_for_reconnect = false;
                    }
                    stats_tx.send_modify(|s| {
                        s.streaming = false;
                        s.fps = 0.0;
                        s.bitrate_kbps = 0;
                        s.audio_level = 0.0;
                    });
                    if let Some(sink) = audio_sink.as_ref() {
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
            let challenge = HelloMessage {
                version: PROTOCOL_VERSION,
                device_name: "Pixel Test".into(),
                token: None,
                nonce: Some("nonce-usb-1".into()),
                supported_resolutions: vec![],
            };
            write_packet(
                &mut socket,
                &Packet::json(MessageType::Hello, 1, &challenge).unwrap(),
            )
            .await
            .unwrap();

            let hello = read_packet(&mut socket).await.unwrap();
            assert_eq!(hello.header.msg_type, MessageType::Hello);

            let srv_ack = HelloMessage {
                version: PROTOCOL_VERSION,
                device_name: "Pixel Test".into(),
                token: Some("ACCEPTED".into()),
                nonce: None,
                supported_resolutions: vec![],
            };
            write_packet(
                &mut socket,
                &Packet::json(MessageType::Hello, 2, &srv_ack).unwrap(),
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
            let challenge = HelloMessage {
                version: PROTOCOL_VERSION,
                device_name: "Pixel Auth".into(),
                token: None,
                nonce: Some("auth-nonce-abc".into()),
                supported_resolutions: vec![],
            };
            let _ = write_packet(
                &mut socket,
                &Packet::json(MessageType::Hello, 1, &challenge).unwrap(),
            )
            .await;

            let client_hello = read_packet(&mut socket).await.unwrap();
            let parsed = client_hello.parse_json::<HelloMessage>().unwrap();
            // Client must send HMAC-SHA256 proof, never the raw PIN "0000".
            let expected_hmac = crate::security::hmac_sha256_hex(b"0000", b"CHRC_AUTH_V1:auth-nonce-abc");
            assert_eq!(parsed.token.as_deref(), Some(expected_hmac.as_str()));

            let rej = HelloMessage {
                version: PROTOCOL_VERSION,
                device_name: "Pixel Auth".into(),
                token: Some("REJECTED".into()),
                nonce: None,
                supported_resolutions: vec![],
            };
            let _ = write_packet(&mut socket, &Packet::json(MessageType::Hello, 2, &rej).unwrap()).await;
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

    #[tokio::test]
    async fn session_stops_cleanly_on_remote_disconnect_without_reconnecting() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let accept_count = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let accept_counter = Arc::clone(&accept_count);

        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                accept_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let challenge = HelloMessage {
                    version: PROTOCOL_VERSION,
                    device_name: "Pixel Bye".into(),
                    token: None,
                    nonce: Some("bye-nonce".into()),
                    supported_resolutions: vec![],
                };
                write_packet(
                    &mut socket,
                    &Packet::json(MessageType::Hello, 1, &challenge).unwrap(),
                )
                .await
                .unwrap();
                let _hello = read_packet(&mut socket).await.unwrap();
                let ack = HelloMessage {
                    version: PROTOCOL_VERSION,
                    device_name: "Pixel Bye".into(),
                    token: Some("ACCEPTED".into()),
                    nonce: None,
                    supported_resolutions: vec![],
                };
                write_packet(&mut socket, &Packet::json(MessageType::Hello, 2, &ack).unwrap())
                    .await
                    .unwrap();

                let bye_tel = TelemetryMessage {
                    disconnected: true,
                    ..Default::default()
                };
                write_packet(
                    &mut socket,
                    &Packet::json(MessageType::Telemetry, 3, &bye_tel).unwrap(),
                )
                .await
                .unwrap();
                break;
            }
        });

        let handle = connect_stream(addr, TransportMode::Wifi, None, vec![Arc::new(DummySink)])
            .await
            .unwrap();
        let mut status_rx = handle.status_rx.clone();
        let status = tokio::time::timeout(
            Duration::from_secs(2),
            status_rx.wait_for(|s| matches!(s, ConnectionStatus::Idle)),
        )
        .await
        .unwrap()
        .unwrap()
        .clone();
        assert_eq!(status, ConnectionStatus::Idle);
        assert_eq!(accept_count.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}
