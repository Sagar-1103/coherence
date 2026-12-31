use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::DecodedFrame;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AspectRatioPreset {
    #[default]
    Original,
    #[serde(rename = "16:9")]
    Wide16x9,
    #[serde(rename = "4:3")]
    Classic4x3,
    #[serde(rename = "1:1")]
    Square1x1,
    #[serde(rename = "9:16")]
    Portrait9x16,
}

impl AspectRatioPreset {
    pub fn ratio(self) -> Option<(usize, usize)> {
        match self {
            Self::Original => None,
            Self::Wide16x9 => Some((16, 9)),
            Self::Classic4x3 => Some((4, 3)),
            Self::Square1x1 => Some((1, 1)),
            Self::Portrait9x16 => Some((9, 16)),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FramingMode {
    #[default]
    Fit,
    Fill,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct VideoAdjustments {
    pub aspect_ratio: AspectRatioPreset,
    #[serde(default)]
    pub framing_mode: FramingMode,
    pub brightness: f32,
    pub contrast: f32,
    pub warmth: f32,
    pub paused: bool,
}

impl Default for VideoAdjustments {
    fn default() -> Self {
        Self {
            aspect_ratio: AspectRatioPreset::Original,
            framing_mode: FramingMode::Fit,
            brightness: 0.0,
            contrast: 1.0,
            warmth: 0.0,
            paused: false,
        }
    }
}

impl VideoAdjustments {
    pub fn is_identity_pixels(&self) -> bool {
        self.aspect_ratio == AspectRatioPreset::Original
            && self.brightness.abs() < 0.005
            && (self.contrast - 1.0).abs() < 0.005
            && self.warmth.abs() < 0.005
    }

    pub fn has_color_grading(&self) -> bool {
        self.brightness.abs() >= 0.005
            || (self.contrast - 1.0).abs() >= 0.005
            || self.warmth.abs() >= 0.005
    }
}

pub struct FrameFxCache {
    last_brightness: f32,
    last_contrast: f32,
    last_warmth: f32,
    y_lut: [u8; 256],
    u_lut: [u8; 256],
    v_lut: [u8; 256],
    scratch: Vec<u8>,
}

impl Default for FrameFxCache {
    fn default() -> Self {
        let mut cache = Self {
            last_brightness: 999.0,
            last_contrast: 999.0,
            last_warmth: 999.0,
            y_lut: [0; 256],
            u_lut: [0; 256],
            v_lut: [0; 256],
            scratch: Vec::new(),
        };
        cache.ensure_luts(0.0, 1.0, 0.0);
        cache
    }
}

impl FrameFxCache {
    fn ensure_luts(&mut self, brightness: f32, contrast: f32, warmth: f32) {
        if (self.last_brightness - brightness).abs() < 0.001
            && (self.last_contrast - contrast).abs() < 0.001
            && (self.last_warmth - warmth).abs() < 0.001
        {
            return;
        }
        self.last_brightness = brightness;
        self.last_contrast = contrast;
        self.last_warmth = warmth;

        let b_shift = brightness.clamp(-0.5, 0.5) * 219.0;
        let c = contrast.clamp(0.5, 1.5);
        let w_shift = warmth.clamp(-0.5, 0.5) * 32.0;

        for i in 0..256 {
            let y_val = ((i as f32 - 128.0) * c + 128.0 + b_shift).round();
            self.y_lut[i] = y_val.clamp(16.0, 235.0) as u8;

            // Warmth shifts toward amber (+Cr / V, -Cb / U).
            let u_val = ((i as f32 - 128.0) * (1.0 + (c - 1.0) * 0.4) + 128.0 - w_shift).round();
            let v_val = ((i as f32 - 128.0) * (1.0 + (c - 1.0) * 0.4) + 128.0 + w_shift).round();
            self.u_lut[i] = u_val.clamp(16.0, 240.0) as u8;
            self.v_lut[i] = v_val.clamp(16.0, 240.0) as u8;
        }
    }

    /// Applies aspect-ratio center cropping (accounting for display rotation) and color LUTs.
    pub fn apply(&mut self, frame: &DecodedFrame, adj: &VideoAdjustments) -> DecodedFrame {
        if adj.is_identity_pixels() {
            return frame.clone();
        }

        let w = frame.width as usize;
        let h = frame.height as usize;
        if w < 16 || h < 16 || (w & 1) != 0 || (h & 1) != 0 {
            return frame.clone();
        }
        let y_len = w * h;
        let uv_len = y_len / 4;
        if frame.i420.len() < y_len + uv_len * 2 {
            return frame.clone();
        }

        let rot_swapped = (frame.rotation % 180) == 90;
        let (disp_w, disp_h) = if rot_swapped { (h, w) } else { (w, h) };

        let (crop_disp_w, crop_disp_h) = if let Some((rw, rh)) = adj.aspect_ratio.ratio() {
            if disp_w * rh > disp_h * rw {
                let target_w = ((disp_h * rw) / rh) & !1;
                (target_w.max(16).min(disp_w), disp_h)
            } else {
                let target_h = ((disp_w * rh) / rw) & !1;
                (disp_w, target_h.max(16).min(disp_h))
            }
        } else {
            (disp_w, disp_h)
        };

        let (dst_w, dst_h) = if rot_swapped {
            (crop_disp_h, crop_disp_w)
        } else {
            (crop_disp_w, crop_disp_h)
        };
        let off_x = ((w - dst_w) / 2) & !1;
        let off_y = ((h - dst_h) / 2) & !1;

        let grade = adj.has_color_grading();
        if grade {
            self.ensure_luts(adj.brightness, adj.contrast, adj.warmth);
        }

        let out_y_len = dst_w * dst_h;
        let out_uv_len = out_y_len / 4;
        let total = out_y_len + out_uv_len * 2;
        self.scratch.resize(total, 0);

        let src_y = &frame.i420[..y_len];
        let src_u = &frame.i420[y_len..y_len + uv_len];
        let src_v = &frame.i420[y_len + uv_len..y_len + uv_len * 2];

        let (dst_y, dst_uv) = self.scratch.split_at_mut(out_y_len);
        let (dst_u, dst_v) = dst_uv.split_at_mut(out_uv_len);

        if grade {
            let y_lut = &self.y_lut;
            for y in 0..dst_h {
                let srow = &src_y[(off_y + y) * w + off_x..(off_y + y) * w + off_x + dst_w];
                let drow = &mut dst_y[y * dst_w..(y + 1) * dst_w];
                for x in 0..dst_w {
                    drow[x] = y_lut[srow[x] as usize];
                }
            }
            let sw_uv = w / 2;
            let dw_uv = dst_w / 2;
            let ox_uv = off_x / 2;
            let oy_uv = off_y / 2;
            let u_lut = &self.u_lut;
            let v_lut = &self.v_lut;
            for y in 0..(dst_h / 2) {
                let s_off = (oy_uv + y) * sw_uv + ox_uv;
                let d_off = y * dw_uv;
                for x in 0..dw_uv {
                    dst_u[d_off + x] = u_lut[src_u[s_off + x] as usize];
                    dst_v[d_off + x] = v_lut[src_v[s_off + x] as usize];
                }
            }
        } else {
            for y in 0..dst_h {
                let s_off = (off_y + y) * w + off_x;
                dst_y[y * dst_w..(y + 1) * dst_w].copy_from_slice(&src_y[s_off..s_off + dst_w]);
            }
            let sw_uv = w / 2;
            let dw_uv = dst_w / 2;
            let ox_uv = off_x / 2;
            let oy_uv = off_y / 2;
            for y in 0..(dst_h / 2) {
                let s_off = (oy_uv + y) * sw_uv + ox_uv;
                let d_off = y * dw_uv;
                dst_u[d_off..d_off + dw_uv].copy_from_slice(&src_u[s_off..s_off + dw_uv]);
                dst_v[d_off..d_off + dw_uv].copy_from_slice(&src_v[s_off..s_off + dw_uv]);
            }
        }

        DecodedFrame {
            width: dst_w as u32,
            height: dst_h as u32,
            i420: Arc::new(self.scratch.clone()),
            timestamp_us: frame.timestamp_us,
            rotation: frame.rotation,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aspect_crop_respects_portrait_rotation_and_applies_color() {
        let raw = DecodedFrame {
            width: 1280,
            height: 720,
            i420: Arc::new(vec![128u8; 1280 * 720 * 3 / 2]),
            timestamp_us: 1,
            rotation: 90, // display is 720x1280 portrait
        };
        let mut fx = FrameFxCache::default();
        let out = fx.apply(
            &raw,
            &VideoAdjustments {
                aspect_ratio: AspectRatioPreset::Square1x1,
                framing_mode: FramingMode::Fit,
                brightness: 0.2,
                contrast: 1.1,
                warmth: 0.1,
                paused: false,
            },
        );
        assert_eq!(out.width, 720);
        assert_eq!(out.height, 720);
        assert_eq!(out.rotation, 90);
        assert!(out.i420[0] > 128);
    }
}
