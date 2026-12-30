use std::sync::Arc;
use openh264::decoder::Decoder;
use openh264::formats::YUVSource;

use crate::{CoreError, DecodedFrame};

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

/// Stateful H.264 Annex-B decoder producing tight-packed planar I420 frames.
pub struct H264Decoder {
    inner: Decoder,
}

impl H264Decoder {
    pub fn new() -> Result<Self, CoreError> {
        let inner = Decoder::new().map_err(|e| CoreError::Decoder(format!("{e:?}")))?;
        Ok(Self { inner })
    }

    /// Decodes an H.264 Annex-B access unit / NAL packet into planar I420 (`Y + U + V`).
    /// Returns `Ok(None)` for parameter sets (SPS/PPS) or frames buffered by the codec.
    pub fn decode_annex_b(
        &mut self,
        annex_b: &[u8],
        timestamp_us: u64,
        rotation: u16,
    ) -> Result<Option<DecodedFrame>, CoreError> {
        let Some(yuv) = self
            .inner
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
}
