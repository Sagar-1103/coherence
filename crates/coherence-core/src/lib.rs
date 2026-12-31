pub mod adb;
pub mod decoder;
pub mod discovery;
pub mod session;
pub mod vcam;

pub use discovery::{discover_wifi_devices, DiscoveredDevice};

use std::sync::Arc;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("protocol error: {0}")]
    Protocol(#[from] coherence_protocol::ProtocolError),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("adb error: {0}")]
    Adb(String),
    #[error("decoder error: {0}")]
    Decoder(String),
    #[error("connection closed")]
    Closed,
}

/// Decoded planar I420 (YUV420p) video frame: tight-packed Y (w*h), U ((w/2)*(h/2)), V ((w/2)*(h/2)).
#[derive(Debug, Clone)]
pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    pub i420: Arc<Vec<u8>>,
    pub timestamp_us: u64,
    pub rotation: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransportMode {
    Usb,
    Wifi,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionStatus {
    Idle,
    Connecting,
    Connected,
    Error(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct StreamStats {
    pub device_name: Option<String>,
    pub transport: Option<TransportMode>,
    pub streaming: bool,
    pub width: u32,
    pub height: u32,
    pub fps: f32,
    pub bitrate_kbps: u32,
    pub rtt_ms: Option<u32>,
    pub battery_percent: Option<u8>,
    pub charging: Option<bool>,
    pub active_lens: Option<String>,
    pub mirror: bool,
    pub rotation_offset: u16,
}

/// Trait implemented by output consumers (desktop preview, Windows virtual camera, etc.).
pub trait VideoSink: Send + Sync {
    fn on_frame(&self, frame: &DecodedFrame);
    fn on_disconnected(&self) {}
}
