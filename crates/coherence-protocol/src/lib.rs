use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Magic 4-byte prefix identifying every Coherence wire packet ("CHRC").
pub const MAGIC: [u8; 4] = *b"CHRC";

/// Current wire protocol version.
pub const PROTOCOL_VERSION: u16 = 1;

/// Default TCP port listened on by the mobile streamer.
pub const DEFAULT_PORT: u16 = 47470;

/// UDP port listened on by mobile devices for LAN Wi-Fi radar discovery.
pub const DISCOVERY_PORT: u16 = 47471;

/// Magic bytes sent by desktop in UDP broadcast discovery probes.
pub const DISCOVERY_PROBE: &[u8] = b"CHRC_DISCOVER_V1";

/// Expected `magic` field in mobile UDP discovery replies.
pub const DISCOVERY_MAGIC: &str = "CHRC_HERE";

/// Fixed binary header size in bytes:
/// Magic (4) + Type (1) + Flags (1) + Timestamp_us (8) + Payload Len (4).
pub const HEADER_SIZE: usize = 18;

/// Upper bound on a single frame payload to guard against corrupt headers (16 MiB).
pub const MAX_PAYLOAD_LEN: usize = 16 * 1024 * 1024;

/// Video frame flag indicating an H.264 IDR keyframe.
pub const FLAG_KEYFRAME: u8 = 0x01;

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("invalid magic header")]
    InvalidMagic,
    #[error("unknown message type: 0x{0:02x}")]
    UnknownMessageType(u8),
    #[error("payload length {0} exceeds maximum {MAX_PAYLOAD_LEN}")]
    PayloadTooLarge(usize),
    #[error("json serialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MessageType {
    Hello = 0x01,
    VideoConfig = 0x02,
    VideoFrame = 0x03,
    ControlCmd = 0x04,
    Telemetry = 0x05,
    Ping = 0x06,
    Pong = 0x07,
    AudioConfig = 0x08,
    AudioFrame = 0x09,
}

impl TryFrom<u8> for MessageType {
    type Error = ProtocolError;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            0x01 => Ok(Self::Hello),
            0x02 => Ok(Self::VideoConfig),
            0x03 => Ok(Self::VideoFrame),
            0x04 => Ok(Self::ControlCmd),
            0x05 => Ok(Self::Telemetry),
            0x06 => Ok(Self::Ping),
            0x07 => Ok(Self::Pong),
            0x08 => Ok(Self::AudioConfig),
            0x09 => Ok(Self::AudioFrame),
            other => Err(ProtocolError::UnknownMessageType(other)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub msg_type: MessageType,
    pub flags: u8,
    pub timestamp_us: u64,
    pub payload_len: u32,
}

impl FrameHeader {
    /// Encodes the 18-byte big-endian frame header.
    pub fn encode(&self) -> [u8; HEADER_SIZE] {
        let mut buf = [0u8; HEADER_SIZE];
        buf[0..4].copy_from_slice(&MAGIC);
        buf[4] = self.msg_type as u8;
        buf[5] = self.flags;
        buf[6..14].copy_from_slice(&self.timestamp_us.to_be_bytes());
        buf[14..18].copy_from_slice(&self.payload_len.to_be_bytes());
        buf
    }

    /// Decodes and validates an 18-byte big-endian frame header.
    pub fn decode(buf: &[u8; HEADER_SIZE]) -> Result<Self, ProtocolError> {
        if buf[0..4] != MAGIC {
            return Err(ProtocolError::InvalidMagic);
        }
        let msg_type = MessageType::try_from(buf[4])?;
        let flags = buf[5];
        let timestamp_us = u64::from_be_bytes(buf[6..14].try_into().expect("8 bytes"));
        let payload_len = u32::from_be_bytes(buf[14..18].try_into().expect("4 bytes"));
        if payload_len as usize > MAX_PAYLOAD_LEN {
            return Err(ProtocolError::PayloadTooLarge(payload_len as usize));
        }
        Ok(Self {
            msg_type,
            flags,
            timestamp_us,
            payload_len,
        })
    }

    pub fn is_keyframe(&self) -> bool {
        (self.flags & FLAG_KEYFRAME) != 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub header: FrameHeader,
    pub payload: Vec<u8>,
}

impl Packet {
    pub fn new(msg_type: MessageType, flags: u8, timestamp_us: u64, payload: Vec<u8>) -> Result<Self, ProtocolError> {
        if payload.len() > MAX_PAYLOAD_LEN {
            return Err(ProtocolError::PayloadTooLarge(payload.len()));
        }
        Ok(Self {
            header: FrameHeader {
                msg_type,
                flags,
                timestamp_us,
                payload_len: payload.len() as u32,
            },
            payload,
        })
    }

    pub fn json<T: Serialize>(msg_type: MessageType, timestamp_us: u64, value: &T) -> Result<Self, ProtocolError> {
        let payload = serde_json::to_vec(value)?;
        Self::new(msg_type, 0, timestamp_us, payload)
    }

    pub fn parse_json<T: for<'de> Deserialize<'de>>(&self) -> Result<T, ProtocolError> {
        Ok(serde_json::from_slice(&self.payload)?)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HelloMessage {
    pub version: u16,
    pub device_name: String,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub nonce: Option<String>,
    #[serde(default)]
    pub supported_resolutions: Vec<ResolutionOption>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ResolutionOption {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

fn default_color_space() -> String {
    "bt601".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VideoConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub codec: String,
    #[serde(default)]
    pub rotation: u16,
    #[serde(default = "default_color_space")]
    pub color_space: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AudioConfig {
    pub sample_rate: u32,
    pub channels: u16,
    pub codec: String,
    pub frame_samples: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum ControlCommand {
    SwitchCamera {
        facing: Option<String>,
    },
    SetTorch {
        enabled: bool,
    },
    SetMirror {
        enabled: bool,
    },
    SetZoom {
        ratio: f32,
    },
    SetExposure {
        ev: i32,
    },
    TriggerFocus,
    SetRotation {
        degrees: u16,
    },
    SetOrientationLock {
        mode: String,
    },
    SetQuality {
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
    },
    SetAudio {
        enabled: bool,
    },
    SetAudioSource {
        source: String,
    },
    SetCodec {
        codec: String,
    },
    StartStream {
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
    },
    StopStream,
    SetPaused {
        paused: bool,
    },
    Disconnect,
    RequestIdr,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct TelemetryMessage {
    pub battery_percent: Option<u8>,
    pub charging: Option<bool>,
    #[serde(default)]
    pub thermal_warning: bool,
    pub active_lens: Option<String>,
    pub actual_fps: Option<f32>,
    #[serde(default)]
    pub streaming: Option<bool>,
    #[serde(default)]
    pub paused: Option<bool>,
    #[serde(default)]
    pub torch_enabled: Option<bool>,
    #[serde(default)]
    pub disconnected: bool,
    #[serde(default)]
    pub target_width: Option<u32>,
    #[serde(default)]
    pub target_height: Option<u32>,
    #[serde(default)]
    pub target_fps: Option<u32>,
    #[serde(default)]
    pub target_bitrate_bps: Option<u32>,
    #[serde(default)]
    pub mirror: Option<bool>,
    #[serde(default)]
    pub rotation_offset: Option<u16>,
    #[serde(default)]
    pub zoom_ratio: Option<f32>,
    #[serde(default)]
    pub max_zoom: Option<f32>,
    #[serde(default)]
    pub exposure_ev: Option<i32>,
    #[serde(default)]
    pub exposure_min: Option<i32>,
    #[serde(default)]
    pub exposure_max: Option<i32>,
    #[serde(default)]
    pub orientation_lock: Option<String>,
    #[serde(default)]
    pub audio_enabled: Option<bool>,
    #[serde(default)]
    pub audio_source: Option<String>,
    #[serde(default)]
    pub codec: Option<String>,
    #[serde(default)]
    pub wifi_ip: Option<String>,
    #[serde(default)]
    pub wifi_port: Option<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoveryAnnouncement {
    pub magic: String,
    pub version: u16,
    pub device_name: String,
    #[serde(default)]
    pub ip: Option<String>,
    pub port: u16,
    #[serde(default)]
    pub active_lens: Option<String>,
    #[serde(default)]
    pub battery_percent: Option<u8>,
    #[serde(default)]
    pub charging: Option<bool>,
    #[serde(default)]
    pub streaming: bool,
    #[serde(default)]
    pub connected: bool,
    #[serde(default)]
    pub auth_required: bool,
}

#[cfg(feature = "tokio")]
pub async fn read_packet<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<Packet, ProtocolError> {
    use tokio::io::AsyncReadExt;

    let mut hdr_buf = [0u8; HEADER_SIZE];
    reader.read_exact(&mut hdr_buf).await?;
    let header = FrameHeader::decode(&hdr_buf)?;
    let mut payload = vec![0u8; header.payload_len as usize];
    if !payload.is_empty() {
        reader.read_exact(&mut payload).await?;
    }
    Ok(Packet { header, payload })
}

#[cfg(feature = "tokio")]
pub async fn write_packet<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    packet: &Packet,
) -> Result<(), ProtocolError> {
    use tokio::io::AsyncWriteExt;

    if packet.payload.len() != packet.header.payload_len as usize {
        return Err(ProtocolError::PayloadTooLarge(packet.payload.len()));
    }
    let hdr = packet.header.encode();
    writer.write_all(&hdr).await?;
    if !packet.payload.is_empty() {
        writer.write_all(&packet.payload).await?;
    }
    writer.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_roundtrip() {
        let header = FrameHeader {
            msg_type: MessageType::VideoFrame,
            flags: FLAG_KEYFRAME,
            timestamp_us: 1_725_000_123_456,
            payload_len: 4096,
        };
        let encoded = header.encode();
        assert_eq!(&encoded[0..4], b"CHRC");
        let decoded = FrameHeader::decode(&encoded).unwrap();
        assert_eq!(decoded, header);
        assert!(decoded.is_keyframe());
    }

    #[test]
    fn rejects_invalid_magic_and_unknown_type() {
        let mut bad = FrameHeader {
            msg_type: MessageType::Ping,
            flags: 0,
            timestamp_us: 0,
            payload_len: 0,
        }
        .encode();
        bad[0] = b'X';
        assert!(matches!(FrameHeader::decode(&bad), Err(ProtocolError::InvalidMagic)));

        let mut bad_type = FrameHeader {
            msg_type: MessageType::Ping,
            flags: 0,
            timestamp_us: 0,
            payload_len: 0,
        }
        .encode();
        bad_type[4] = 0xFE;
        assert!(matches!(
            FrameHeader::decode(&bad_type),
            Err(ProtocolError::UnknownMessageType(0xFE))
        ));
    }

    #[tokio::test]
    async fn async_packet_roundtrip() {
        let hello = HelloMessage {
            version: PROTOCOL_VERSION,
            device_name: "Pixel 8".into(),
            token: Some("ABC123".into()),
            nonce: None,
            supported_resolutions: vec![ResolutionOption {
                width: 1280,
                height: 720,
                fps: 30,
            }],
        };
        let pkt = Packet::json(MessageType::Hello, 42, &hello).unwrap();

        let (mut tx, mut rx) = tokio::io::duplex(4096);
        write_packet(&mut tx, &pkt).await.unwrap();
        drop(tx);

        let received = read_packet(&mut rx).await.unwrap();
        assert_eq!(received.header.msg_type, MessageType::Hello);
        assert_eq!(received.parse_json::<HelloMessage>().unwrap(), hello);
    }

    #[tokio::test]
    async fn roundtrips_audio_config_and_set_audio() {
        let cfg = AudioConfig {
            sample_rate: 48_000,
            channels: 1,
            codec: "pcm_s16le".into(),
            frame_samples: 960,
        };
        let cfg_pkt = Packet::json(MessageType::AudioConfig, 100, &cfg).unwrap();
        let cmd_pkt = Packet::json(
            MessageType::ControlCmd,
            200,
            &ControlCommand::SetAudio { enabled: true },
        )
        .unwrap();
        let codec_pkt = Packet::json(
            MessageType::ControlCmd,
            250,
            &ControlCommand::SetCodec {
                codec: "hevc".into(),
            },
        )
        .unwrap();
        let src_pkt = Packet::json(
            MessageType::ControlCmd,
            260,
            &ControlCommand::SetAudioSource {
                source: "camcorder".into(),
            },
        )
        .unwrap();

        let (mut tx, mut rx) = tokio::io::duplex(4096);
        write_packet(&mut tx, &cfg_pkt).await.unwrap();
        write_packet(&mut tx, &cmd_pkt).await.unwrap();
        write_packet(&mut tx, &codec_pkt).await.unwrap();
        write_packet(&mut tx, &src_pkt).await.unwrap();
        drop(tx);

        let rx_cfg = read_packet(&mut rx).await.unwrap();
        assert_eq!(rx_cfg.header.msg_type, MessageType::AudioConfig);
        assert_eq!(rx_cfg.parse_json::<AudioConfig>().unwrap(), cfg);

        let rx_cmd = read_packet(&mut rx).await.unwrap();
        assert_eq!(rx_cmd.header.msg_type, MessageType::ControlCmd);
        assert_eq!(
            rx_cmd.parse_json::<ControlCommand>().unwrap(),
            ControlCommand::SetAudio { enabled: true }
        );
        let rx_codec = read_packet(&mut rx).await.unwrap();
        assert_eq!(
            rx_codec.parse_json::<ControlCommand>().unwrap(),
            ControlCommand::SetCodec {
                codec: "hevc".into()
            }
        );
        let rx_src = read_packet(&mut rx).await.unwrap();
        assert_eq!(
            rx_src.parse_json::<ControlCommand>().unwrap(),
            ControlCommand::SetAudioSource {
                source: "camcorder".into()
            }
        );
    }
}
