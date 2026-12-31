use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::io::AsRawFd;
use std::path::PathBuf;
use std::process::Command;

// x86_64/aarch64 Linux V4L2 ioctl ABI constants & struct for VIDIOC_S_FMT (`v4l2_format`).
const VIDIOC_S_FMT: u64 = 0xC0D0_5604;
const V4L2_BUF_TYPE_VIDEO_OUTPUT: u32 = 2;
const V4L2_FIELD_NONE: u32 = 1;
const V4L2_COLORSPACE_REC709: u32 = 3;
const V4L2_PIX_FMT_YUV420: u32 = u32::from_le_bytes(*b"YU12");

#[repr(C)]
struct V4l2PixFormat {
    width: u32,
    height: u32,
    pixelformat: u32,
    field: u32,
    bytesperline: u32,
    sizeimage: u32,
    colorspace: u32,
    priv_field: u32,
    flags: u32,
    ycbcr_enc: u32,
    quantization: u32,
    xfer_func: u32,
}

#[repr(C)]
union V4l2FmtUnion {
    pix: std::mem::ManuallyDrop<V4l2PixFormat>,
    raw_data: [u8; 200],
}

#[repr(C)]
struct V4l2Format {
    fmt_type: u32,
    fmt: V4l2FmtUnion,
}

unsafe extern "C" {
    fn ioctl(fd: i32, request: u64, ...) -> i32;
}

fn find_loopback_device() -> Option<(PathBuf, String)> {
    let entries = fs::read_dir("/sys/class/video4linux").ok()?;
    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("video") {
            continue;
        }
        let dev_path = PathBuf::from(format!("/dev/{name}"));
        if !dev_path.exists() {
            continue;
        }
        let card_name = fs::read_to_string(entry.path().join("name"))
            .unwrap_or_default()
            .trim()
            .to_string();
        let lower = card_name.to_lowercase();
        let is_coherence = lower.contains("coherence");
        let is_loopback = lower.contains("dummy")
            || lower.contains("loopback")
            || lower.contains("v4l2")
            || entry.path().join("format").exists();
        if is_coherence {
            return Some((dev_path, card_name));
        }
        if is_loopback {
            candidates.push((dev_path, card_name));
        }
    }
    candidates.into_iter().next()
}

pub fn linux_vcam_status_summary() -> (bool, Option<String>, String) {
    match find_loopback_device() {
        Some((path, label)) => (
            true,
            Some(path.to_string_lossy().into_owned()),
            format!("Coherence Camera ready via v4l2loopback ({label} at {}).", path.display()),
        ),
        None => (
            false,
            None,
            "Load v4l2loopback (e.g. Enable Virtual Camera or modprobe v4l2loopback) for Chrome, Firefox, Zoom & OBS.".to_string(),
        ),
    }
}

pub fn setup_linux_vcam() -> Result<(), String> {
    if find_loopback_device().is_some() {
        return Ok(());
    }
    let output = Command::new("pkexec")
        .args([
            "modprobe",
            "v4l2loopback",
            "devices=1",
            "card_label=Coherence Camera",
            "exclusive_caps=1",
        ])
        .output()
        .map_err(|e| format!("Failed to invoke pkexec modprobe: {e}"))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            "v4l2loopback setup cancelled or module unavailable (install v4l2loopback-dkms).".to_string()
        } else {
            format!("v4l2loopback setup failed: {stderr}")
        });
    }
    Ok(())
}

pub struct LinuxVcamWriter {
    file: Option<File>,
    cur_w: u32,
    cur_h: u32,
}

impl LinuxVcamWriter {
    pub fn open_or_create() -> Option<Self> {
        let (path, _) = find_loopback_device()?;
        let _ = CString::new(path.to_string_lossy().as_ref());
        let file = OpenOptions::new().write(true).open(path).ok()?;
        Some(Self {
            file: Some(file),
            cur_w: 0,
            cur_h: 0,
        })
    }

    fn ensure_format(&mut self, w: u32, h: u32) -> bool {
        let Some(file) = self.file.as_ref() else {
            return false;
        };
        if self.cur_w == w && self.cur_h == h {
            return true;
        }
        let size_image = (w * h * 3) / 2;
        let mut fmt = V4l2Format {
            fmt_type: V4L2_BUF_TYPE_VIDEO_OUTPUT,
            fmt: V4l2FmtUnion { raw_data: [0; 200] },
        };
        fmt.fmt.pix = std::mem::ManuallyDrop::new(V4l2PixFormat {
            width: w,
            height: h,
            pixelformat: V4L2_PIX_FMT_YUV420,
            field: V4L2_FIELD_NONE,
            bytesperline: w,
            sizeimage: size_image,
            colorspace: V4L2_COLORSPACE_REC709,
            priv_field: 0,
            flags: 0,
            ycbcr_enc: 0,
            quantization: 0,
            xfer_func: 0,
        });
        let rc = unsafe { ioctl(file.as_raw_fd(), VIDIOC_S_FMT, &mut fmt as *mut V4l2Format) };
        if rc == 0 {
            self.cur_w = w;
            self.cur_h = h;
            true
        } else {
            false
        }
    }

    pub fn write_frame(&mut self, width: u32, height: u32, _ts_us: u64, i420: &[u8]) {
        if self.file.is_none() {
            *self = match Self::open_or_create() {
                Some(w) => w,
                None => return,
            };
        }
        if !self.ensure_format(width, height) {
            self.file = None;
            return;
        }
        if let Some(f) = self.file.as_mut() {
            if f.write_all(i420).is_err() {
                self.file = None;
            }
        }
    }

    pub fn clear(&mut self) {
        if self.cur_w >= 16 && self.cur_h >= 16 {
            let y_len = (self.cur_w * self.cur_h) as usize;
            let uv_len = y_len / 2;
            let mut blank = vec![16u8; y_len + uv_len];
            blank[y_len..].fill(128);
            if let Some(f) = self.file.as_mut() {
                let _ = f.write_all(&blank);
            }
        }
    }
}
