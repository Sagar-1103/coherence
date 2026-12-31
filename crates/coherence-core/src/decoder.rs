use std::sync::Arc;
use openh264::decoder::Decoder;
use openh264::formats::YUVSource;
use serde::{Deserialize, Serialize};

use crate::{CoreError, DecodedFrame};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecoderPreference {
    #[default]
    Auto,
    Hardware,
    Software,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoCodec {
    #[default]
    H264,
    Hevc,
}

impl VideoCodec {
    pub fn from_wire(s: &str) -> Self {
        if s.eq_ignore_ascii_case("hevc") || s.eq_ignore_ascii_case("h265") {
            Self::Hevc
        } else {
            Self::H264
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
        }
    }
}

pub fn supports_hevc_decode() -> bool {
    #[cfg(windows)]
    {
        win_mf::MfDecoder::new(true, VideoCodec::Hevc).is_some()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn copy_plane(src: &[u8], stride: usize, width: usize, height: usize, dst: &mut Vec<u8>) {
    if stride == width {
        dst.extend_from_slice(&src[..width * height]);
    } else {
        for row in 0..height {
            let start = row * stride;
            dst.extend_from_slice(&src[start..start + width]);
        }
    }
}

#[cfg(windows)]
mod win_mf {
    use super::DecodedFrame;
    use std::ffi::c_void;
    use std::sync::Arc;

    // Allocate up to 4K I420 (3840x2176 with 16px row alignment = ~12.5 MiB).
    const MAX_OUT_BYTES: usize = (3840 * 2176 * 3) / 2;

    #[repr(C)]
    pub struct CoherenceMfDecoder {
        _private: [u8; 0],
    }

    unsafe extern "C" {
        fn coherence_mf_dec_create(
            prefer_hardware: i32,
            codec_id: i32,
            out_is_hardware: *mut i32,
        ) -> *mut CoherenceMfDecoder;
        fn coherence_mf_dec_decode(
            dec: *mut CoherenceMfDecoder,
            annex_b: *const u8,
            len: usize,
            timestamp_us: u64,
            out_i420: *mut u8,
            out_capacity: usize,
            out_w: *mut u32,
            out_h: *mut u32,
            out_bytes: *mut usize,
        ) -> i32;
        fn coherence_mf_dec_destroy(dec: *mut CoherenceMfDecoder);
    }

    pub struct MfDecoder {
        ptr: *mut CoherenceMfDecoder,
        codec: super::VideoCodec,
        is_hardware: bool,
        scratch: Vec<u8>,
    }

    // MfDecoder instances are owned exclusively by a single decode task.
    unsafe impl Send for MfDecoder {}

    impl MfDecoder {
        pub fn new(prefer_hardware: bool, codec: super::VideoCodec) -> Option<Self> {
            let mut hw = 0i32;
            let codec_id = match codec {
                super::VideoCodec::H264 => 0,
                super::VideoCodec::Hevc => 1,
            };
            let ptr = unsafe {
                coherence_mf_dec_create(if prefer_hardware { 1 } else { 0 }, codec_id, &mut hw)
            };
            if ptr.is_null() {
                return None;
            }
            if prefer_hardware && codec == super::VideoCodec::H264 && hw == 0 {
                // Only keep H.264 MFT over OpenH264 when a real D3D11/DXVA hardware decoder is active.
                unsafe { coherence_mf_dec_destroy(ptr) };
                return None;
            }
            let _ = std::ptr::null::<c_void>();
            Some(Self {
                ptr,
                codec,
                is_hardware: hw != 0,
                scratch: vec![0u8; MAX_OUT_BYTES],
            })
        }

        pub fn label(&self) -> &'static str {
            match (self.codec, self.is_hardware) {
                (super::VideoCodec::Hevc, true) => "HEVC (GPU)",
                (super::VideoCodec::Hevc, false) => "HEVC (MF)",
                (super::VideoCodec::H264, true) => "Media Foundation (GPU)",
                (super::VideoCodec::H264, false) => "Media Foundation (CPU)",
            }
        }

        pub fn decode_annex_b(
            &mut self,
            annex_b: &[u8],
            timestamp_us: u64,
            rotation: u16,
        ) -> Result<Option<DecodedFrame>, ()> {
            let mut w = 0u32;
            let mut h = 0u32;
            let mut out_bytes = 0usize;
            let rc = unsafe {
                coherence_mf_dec_decode(
                    self.ptr,
                    annex_b.as_ptr(),
                    annex_b.len(),
                    timestamp_us,
                    self.scratch.as_mut_ptr(),
                    self.scratch.len(),
                    &mut w,
                    &mut h,
                    &mut out_bytes,
                )
            };
            match rc {
                1 if w > 0 && h > 0 && out_bytes > 0 && out_bytes <= self.scratch.len() => {
                    let i420 = self.scratch[..out_bytes].to_vec();
                    Ok(Some(DecodedFrame {
                        width: w,
                        height: h,
                        i420: Arc::new(i420),
                        timestamp_us,
                        rotation,
                    }))
                }
                0 => Ok(None),
                _ => Err(()),
            }
        }
    }

    impl Drop for MfDecoder {
        fn drop(&mut self) {
            unsafe {
                coherence_mf_dec_destroy(self.ptr);
            }
        }
    }
}

enum Backend {
    Software(Decoder),
    #[cfg(windows)]
    Hardware(win_mf::MfDecoder),
}

/// Stateful H.264 Annex-B decoder producing tight-packed planar I420 frames.
/// On Windows, prefers Media Foundation D3D11VA hardware decoding with automatic OpenH264 fallback.
pub struct H264Decoder {
    pref: DecoderPreference,
    codec: VideoCodec,
    backend: Backend,
    allow_fallback: bool,
    consecutive_hw_errors: u32,
}

impl H264Decoder {
    pub fn new() -> Result<Self, CoreError> {
        Self::with_preference(DecoderPreference::Auto)
    }

    pub fn with_preference(pref: DecoderPreference) -> Result<Self, CoreError> {
        Self::with_codec(pref, VideoCodec::H264)
    }

    pub fn with_codec(pref: DecoderPreference, codec: VideoCodec) -> Result<Self, CoreError> {
        #[cfg(windows)]
        if codec == VideoCodec::Hevc {
            let prefer_hw = pref != DecoderPreference::Software;
            if let Some(mf) = win_mf::MfDecoder::new(prefer_hw, VideoCodec::Hevc)
                .or_else(|| win_mf::MfDecoder::new(false, VideoCodec::Hevc))
            {
                return Ok(Self {
                    pref,
                    codec,
                    backend: Backend::Hardware(mf),
                    allow_fallback: false,
                    consecutive_hw_errors: 0,
                });
            }
            return Err(CoreError::Decoder(
                "Windows HEVC decoder MFT not found on this system.".into(),
            ));
        }

        #[cfg(not(windows))]
        if codec == VideoCodec::Hevc {
            return Err(CoreError::Decoder(
                "HEVC decode is currently supported on Windows only.".into(),
            ));
        }

        #[cfg(windows)]
        if pref != DecoderPreference::Software {
            if let Some(mf) = win_mf::MfDecoder::new(true, VideoCodec::H264) {
                return Ok(Self {
                    pref,
                    codec,
                    backend: Backend::Hardware(mf),
                    allow_fallback: pref == DecoderPreference::Auto,
                    consecutive_hw_errors: 0,
                });
            }
        }

        let sw = Decoder::new().map_err(|e| CoreError::Decoder(format!("{e:?}")))?;
        Ok(Self {
            pref,
            codec: VideoCodec::H264,
            backend: Backend::Software(sw),
            allow_fallback: false,
            consecutive_hw_errors: 0,
        })
    }

    pub fn ensure_codec(&mut self, codec: VideoCodec) -> Result<(), CoreError> {
        if self.codec == codec {
            return Ok(());
        }
        *self = Self::with_codec(self.pref, codec)?;
        Ok(())
    }

    pub fn backend_label(&self) -> &'static str {
        match &self.backend {
            Backend::Software(_) => "OpenH264 (CPU)",
            #[cfg(windows)]
            Backend::Hardware(mf) => mf.label(),
        }
    }

    fn decode_software(
        sw: &mut Decoder,
        annex_b: &[u8],
        timestamp_us: u64,
        rotation: u16,
    ) -> Result<Option<DecodedFrame>, CoreError> {
        let Some(yuv) = sw
            .decode(annex_b)
            .map_err(|e| CoreError::Decoder(format!("{e:?}")))?
        else {
            return Ok(None);
        };

        let (width, height) = yuv.dimensions();
        let (sy, su, sv) = yuv.strides();
        let cw = width / 2;
        let ch = height / 2;
        let total = width * height + 2 * cw * ch;

        let mut i420 = Vec::with_capacity(total);
        copy_plane(yuv.y(), sy, width, height, &mut i420);
        copy_plane(yuv.u(), su, cw, ch, &mut i420);
        copy_plane(yuv.v(), sv, cw, ch, &mut i420);

        Ok(Some(DecodedFrame {
            width: width as u32,
            height: height as u32,
            i420: Arc::new(i420),
            timestamp_us,
            rotation,
        }))
    }

    /// Decodes an H.264 Annex-B access unit / NAL packet into planar I420 (`Y + U + V`).
    /// Returns `Ok(None)` for parameter sets (SPS/PPS) or frames buffered by the codec.
    pub fn decode_annex_b(
        &mut self,
        annex_b: &[u8],
        timestamp_us: u64,
        rotation: u16,
    ) -> Result<Option<DecodedFrame>, CoreError> {
        #[cfg(windows)]
        if let Backend::Hardware(ref mut mf) = self.backend {
            match mf.decode_annex_b(annex_b, timestamp_us, rotation) {
                Ok(frame_opt) => {
                    self.consecutive_hw_errors = 0;
                    return Ok(frame_opt);
                }
                Err(()) => {
                    self.consecutive_hw_errors += 1;
                    if self.allow_fallback && self.consecutive_hw_errors >= 3 {
                        log::warn!("Media Foundation H.264 hardware decoder failed; falling back to OpenH264");
                        let mut sw = Decoder::new().map_err(|e| CoreError::Decoder(format!("{e:?}")))?;
                        let res = Self::decode_software(&mut sw, annex_b, timestamp_us, rotation);
                        self.backend = Backend::Software(sw);
                        self.allow_fallback = false;
                        return res;
                    }
                    return Err(CoreError::Decoder("Media Foundation decode error".into()));
                }
            }
        }

        match &mut self.backend {
            Backend::Software(sw) => Self::decode_software(sw, annex_b, timestamp_us, rotation),
            #[cfg(windows)]
            Backend::Hardware(_) => unreachable!(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openh264::encoder::Encoder;
    use openh264::formats::YUVBuffer;

    #[test]
    fn decodes_synthetic_annex_b_across_backends() {
        let mut enc = Encoder::new().unwrap();
        let raw_yuv = vec![128u8; 128 * 128 * 3 / 2];
        let src = YUVBuffer::from_vec(raw_yuv, 128, 128);
        let bitstream = enc.encode(&src).unwrap().to_vec();

        let mut sw_dec = H264Decoder::with_preference(DecoderPreference::Software).unwrap();
        assert_eq!(sw_dec.backend_label(), "OpenH264 (CPU)");
        let sw_frame = sw_dec.decode_annex_b(&bitstream, 1000, 90).unwrap().unwrap();
        assert_eq!(sw_frame.width, 128);
        assert_eq!(sw_frame.height, 128);
        assert_eq!(sw_frame.rotation, 90);

        let mut auto_dec = H264Decoder::with_preference(DecoderPreference::Auto).unwrap();
        // Auto selects Hardware GPU when available or gracefully runs OpenH264.
        assert!(!auto_dec.backend_label().is_empty());
        // Decode up to 2 frames cleanly (some hardware MFTs emit on 2nd frame or 1st frame).
        let f1 = auto_dec.decode_annex_b(&bitstream, 2000, 0).unwrap();
        let f2 = if f1.is_none() {
            auto_dec.decode_annex_b(&bitstream, 3000, 0).unwrap()
        } else {
            f1
        };
        let frame = f2.expect("expected decoded frame from auto backend");
        assert_eq!(frame.width, 128);
        assert_eq!(frame.height, 128);
    }
}
