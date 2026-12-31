use std::collections::VecDeque;
use std::sync::atomic::{fence, AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use coherence_protocol::AudioConfig;
use serde::{Deserialize, Serialize};

pub const AUDIO_SHM_NAME: &str = "Local\\CoherenceVcamAudioV1";
pub const AUDIO_SAMPLE_RATE: u32 = 48_000;
pub const AUDIO_RING_SAMPLES: usize = 48_000;
const AUDIO_SHM_MAGIC: u32 = 0x4348_4131; // "CHA1"
const AUDIO_SHM_VERSION: u32 = 1;
const MAX_QUEUED_SAMPLES: usize = 4_800; // 100 ms max queue cap

/// Applies gain plus a smooth soft-knee saturation curve above ~0.72 full scale.
pub fn apply_gain_and_soft_limiter(input: &[i16], gain: f32, out: &mut Vec<i16>) {
    out.clear();
    out.reserve(input.len());
    let g = gain.clamp(0.0, 2.5);
    const KNEE: f32 = 0.72;
    const HEADROOM: f32 = 1.0 - KNEE;
    for &sample in input {
        let x = (sample as f32 / 32768.0) * g;
        let abs_x = x.abs();
        let shaped = if abs_x <= KNEE {
            x
        } else {
            let excess = (abs_x - KNEE) / HEADROOM;
            // Smooth rational soft-clipper: monotonic, C1 continuous at KNEE, bounded < 1.0.
            let compressed = KNEE + HEADROOM * (excess / (1.0 + excess));
            if x >= 0.0 {
                compressed
            } else {
                -compressed
            }
        };
        let s = (shaped * 32767.0).clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        out.push(s);
    }
}

/// Resamples slightly above 1:1 when the jitter queue backs up, keeping A/V latency tight without pops.
pub fn resample_drift_i16(input: &[i16], step: f64, out: &mut Vec<i16>) {
    out.clear();
    if input.is_empty() {
        return;
    }
    if (step - 1.0).abs() < 0.0005 || input.len() < 8 {
        out.extend_from_slice(input);
        return;
    }
    let out_len = ((input.len() as f64) / step).round().max(1.0) as usize;
    out.reserve(out_len);
    let max_idx = input.len() - 1;
    let mut pos = 0.0;
    for _ in 0..out_len {
        let idx0 = (pos as usize).min(max_idx);
        let idx1 = (idx0 + 1).min(max_idx);
        let frac = pos - (idx0 as f64);
        let v = (input[idx0] as f64) * (1.0 - frac) + (input[idx1] as f64) * frac;
        out.push(v.round().clamp(i16::MIN as f64, i16::MAX as f64) as i16);
        pos += step;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AudioOutputDevice {
    pub id: String,
    pub name: String,
    pub is_virtual: bool,
    pub is_default: bool,
}

pub trait AudioSink: Send + Sync {
    fn on_config(&self, cfg: &AudioConfig);
    fn on_pcm16(&self, timestamp_us: u64, pcm16: &[i16]);
    fn on_disconnected(&self);
    fn current_level(&self) -> f32 {
        0.0
    }
}

#[repr(C)]
struct CoherenceAudioShm {
    magic: u32,
    version: u32,
    active: AtomicU32,
    sample_rate: u32,
    channels: u16,
    bits_per_sample: u16,
    write_cursor: AtomicU64,
    ring: [i16; AUDIO_RING_SAMPLES],
}

#[cfg(windows)]
mod win_shm {
    use super::*;
    use std::ffi::c_void;
    use std::ptr;

    const PAGE_READWRITE: u32 = 0x04;
    const FILE_MAP_ALL_ACCESS: u32 = 0x000F_001F;
    const SDDL_REVISION_1: u32 = 1;

    #[repr(C)]
    struct SecurityAttributes {
        n_length: u32,
        lp_security_descriptor: *mut c_void,
        b_inherit_handle: i32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateFileMappingW(
            h_file: *mut c_void,
            lp_file_mapping_attributes: *const SecurityAttributes,
            fl_protect: u32,
            dw_maximum_size_high: u32,
            dw_maximum_size_low: u32,
            lp_name: *const u16,
        ) -> *mut c_void;
        fn MapViewOfFile(
            h_file_mapping_object: *mut c_void,
            dw_desired_access: u32,
            dw_file_offset_high: u32,
            dw_file_offset_low: u32,
            dw_number_of_bytes_to_map: usize,
        ) -> *mut c_void;
        fn UnmapViewOfFile(lp_base_address: *const c_void) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            string_security_descriptor: *const u16,
            string_sd_revision: u32,
            security_descriptor: *mut *mut c_void,
            security_descriptor_size: *mut u32,
        ) -> i32;
    }

    pub struct AudioShmWriter {
        mapping: *mut c_void,
        ptr: *mut CoherenceAudioShm,
    }

    unsafe impl Send for AudioShmWriter {}

    impl AudioShmWriter {
        pub fn open_or_create() -> Option<Self> {
            let wide: Vec<u16> = AUDIO_SHM_NAME
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let sddl_wide: Vec<u16> =
                "D:(A;;GA;;;OW)(A;;GA;;;BA)(A;;GA;;;SY)(A;;GR;;;WD)(A;;GR;;;AC)\0"
                    .encode_utf16()
                    .collect();
            let mut sd: *mut c_void = ptr::null_mut();
            let sd_ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl_wide.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    ptr::null_mut(),
                )
            };
            let sa = SecurityAttributes {
                n_length: std::mem::size_of::<SecurityAttributes>() as u32,
                lp_security_descriptor: sd,
                b_inherit_handle: 0,
            };
            let sa_ptr = if sd_ok != 0 && !sd.is_null() {
                &sa as *const SecurityAttributes
            } else {
                ptr::null()
            };
            let size = std::mem::size_of::<CoherenceAudioShm>();
            let mapping = unsafe {
                CreateFileMappingW(
                    (-1isize) as *mut c_void,
                    sa_ptr,
                    PAGE_READWRITE,
                    (size >> 32) as u32,
                    size as u32,
                    wide.as_ptr(),
                )
            };
            if !sd.is_null() {
                unsafe {
                    LocalFree(sd);
                }
            }
            if mapping.is_null() {
                return None;
            }
            let view = unsafe { MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, size) };
            if view.is_null() {
                unsafe { CloseHandle(mapping) };
                return None;
            }
            let shm = view as *mut CoherenceAudioShm;
            unsafe {
                if (*shm).magic != AUDIO_SHM_MAGIC || (*shm).version != AUDIO_SHM_VERSION {
                    (*shm).magic = AUDIO_SHM_MAGIC;
                    (*shm).version = AUDIO_SHM_VERSION;
                    (*shm).active.store(0, Ordering::Release);
                    (*shm).sample_rate = AUDIO_SAMPLE_RATE;
                    (*shm).channels = 1;
                    (*shm).bits_per_sample = 16;
                    (*shm).write_cursor.store(0, Ordering::Release);
                }
            }
            Some(Self { mapping, ptr: shm })
        }

        pub fn push_samples(&mut self, samples: &[i16], gain: f32) {
            if samples.is_empty() {
                return;
            }
            unsafe {
                let shm = &*self.ptr;
                let base = shm.write_cursor.load(Ordering::Relaxed);
                let ring_ptr = shm.ring.as_ptr() as *mut i16;
                let g = gain.clamp(0.0, 3.0);
                for (i, &s) in samples.iter().enumerate() {
                    let scaled = (s as f32 * g).clamp(i16::MIN as f32, i16::MAX as f32) as i16;
                    let idx = ((base + i as u64) as usize) % AUDIO_RING_SAMPLES;
                    *ring_ptr.add(idx) = scaled;
                }
                fence(Ordering::Release);
                shm.write_cursor
                    .store(base + samples.len() as u64, Ordering::Release);
                shm.active.store(1, Ordering::Release);
            }
        }

        pub fn set_inactive(&mut self) {
            unsafe {
                (*self.ptr).active.store(0, Ordering::Release);
            }
        }
    }

    impl Drop for AudioShmWriter {
        fn drop(&mut self) {
            self.set_inactive();
            unsafe {
                UnmapViewOfFile(self.ptr as *const c_void);
                CloseHandle(self.mapping);
            }
        }
    }
}

#[cfg(not(windows))]
mod win_shm {
    #[cfg(target_os = "linux")]
    pub struct AudioShmWriter {
        inner: crate::audio_linux::LinuxAudioPipe,
    }
    #[cfg(target_os = "linux")]
    impl AudioShmWriter {
        pub fn open_or_create() -> Option<Self> {
            crate::audio_linux::LinuxAudioPipe::open_or_create().map(|inner| Self { inner })
        }
        pub fn push_samples(&mut self, samples: &[i16], _gain: f32) {
            self.inner.push_samples(samples);
        }
        pub fn set_inactive(&mut self) {
            self.inner.set_inactive();
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub struct AudioShmWriter;
    #[cfg(not(target_os = "linux"))]
    impl AudioShmWriter {
        pub fn open_or_create() -> Option<Self> {
            None
        }
        pub fn push_samples(&mut self, _samples: &[i16], _gain: f32) {}
        pub fn set_inactive(&mut self) {}
    }
}

#[cfg(windows)]
mod win_wasapi {
    use super::AudioOutputDevice;
    use std::ffi::{c_char, c_void, CStr, CString};
    use std::ptr;

    #[repr(C)]
    struct CoherenceAudioDeviceC {
        id: [c_char; 256],
        name: [c_char; 256],
        is_virtual: u8,
        is_default: u8,
    }

    unsafe extern "C" {
        fn coherence_audio_list_outputs(
            out_buf: *mut CoherenceAudioDeviceC,
            max_count: i32,
        ) -> i32;
        fn coherence_audio_wasapi_open(device_id_utf8: *const c_char) -> *mut c_void;
        fn coherence_audio_wasapi_write(
            handle: *mut c_void,
            mono_48k: *const i16,
            frame_count: u32,
            gain: f32,
        ) -> i32;
        fn coherence_audio_wasapi_close(handle: *mut c_void);
    }

    pub fn list_outputs() -> Vec<AudioOutputDevice> {
        let mut raw: Vec<CoherenceAudioDeviceC> = Vec::with_capacity(32);
        for _ in 0..32 {
            raw.push(CoherenceAudioDeviceC {
                id: [0; 256],
                name: [0; 256],
                is_virtual: 0,
                is_default: 0,
            });
        }
        let count = unsafe { coherence_audio_list_outputs(raw.as_mut_ptr(), 32) };
        if count <= 0 {
            return Vec::new();
        }
        let mut list = Vec::with_capacity(count as usize);
        for item in &raw[..(count as usize).min(32)] {
            let id = unsafe { CStr::from_ptr(item.id.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            let name = unsafe { CStr::from_ptr(item.name.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            if !id.is_empty() {
                list.push(AudioOutputDevice {
                    id,
                    name,
                    is_virtual: item.is_virtual != 0,
                    is_default: item.is_default != 0,
                });
            }
        }
        // Put virtual audio cables first so users spot them immediately.
        list.sort_by_key(|d| (!d.is_virtual, !d.is_default));
        list
    }

    pub struct WasapiOut {
        handle: *mut c_void,
    }

    unsafe impl Send for WasapiOut {}

    impl WasapiOut {
        pub fn open(device_id: Option<&str>) -> Option<Self> {
            let cstr_opt = device_id.and_then(|s| CString::new(s).ok());
            let ptr_arg = cstr_opt.as_ref().map_or(ptr::null(), |c| c.as_ptr());
            let handle = unsafe { coherence_audio_wasapi_open(ptr_arg) };
            if handle.is_null() {
                None
            } else {
                Some(Self { handle })
            }
        }

        pub fn write(&mut self, samples: &[i16], gain: f32) -> bool {
            if samples.is_empty() {
                return true;
            }
            let rc = unsafe {
                coherence_audio_wasapi_write(
                    self.handle,
                    samples.as_ptr(),
                    samples.len() as u32,
                    gain,
                )
            };
            rc >= 0
        }
    }

    impl Drop for WasapiOut {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe { coherence_audio_wasapi_close(self.handle) };
                self.handle = ptr::null_mut();
            }
        }
    }
}

#[cfg(not(windows))]
mod win_wasapi {
    use super::AudioOutputDevice;
    pub fn list_outputs() -> Vec<AudioOutputDevice> {
        #[cfg(target_os = "linux")]
        {
            crate::audio_linux::list_linux_audio_outputs()
        }
        #[cfg(not(target_os = "linux"))]
        {
            Vec::new()
        }
    }
    pub struct WasapiOut;
    impl WasapiOut {
        pub fn open(_device_id: Option<&str>) -> Option<Self> {
            None
        }
        pub fn write(&mut self, _samples: &[i16], _gain: f32) -> bool {
            true
        }
    }
}

pub fn list_audio_outputs() -> Vec<AudioOutputDevice> {
    win_wasapi::list_outputs()
}

#[derive(Default)]
struct AudioMailbox {
    queue: VecDeque<i16>,
    reopen_requested: bool,
    clear_requested: bool,
    stop: bool,
}

/// Routes incoming phone mic PCM16 frames concurrently to:
/// 1) Windows DirectShow `"Coherence Audio"` (`Local\CoherenceVcamAudioV1`, e.g. for OBS)
/// 2) Selected WASAPI render endpoint (auto-preferring Virtual Audio Cable if present)
pub struct AudioRouter {
    mailbox: Arc<(Mutex<AudioMailbox>, Condvar)>,
    target: Arc<Mutex<Option<String>>>,
    muted: Arc<AtomicBool>,
    gain_bits: Arc<AtomicU32>,
    level_bits: Arc<AtomicU32>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl AudioRouter {
    pub fn new() -> Self {
        let mailbox = Arc::new((Mutex::new(AudioMailbox::default()), Condvar::new()));
        let target: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let muted = Arc::new(AtomicBool::new(false));
        let gain_bits = Arc::new(AtomicU32::new(1.0f32.to_bits()));
        let level_bits = Arc::new(AtomicU32::new(0.0f32.to_bits()));

        let m_worker = Arc::clone(&mailbox);
        let t_worker = Arc::clone(&target);
        let muted_worker = Arc::clone(&muted);
        let gain_worker = Arc::clone(&gain_bits);
        let level_worker = Arc::clone(&level_bits);

        let handle = thread::Builder::new()
            .name("coherence-audio-router".into())
            .spawn(move || {
                let mut shm = win_shm::AudioShmWriter::open_or_create();
                let mut wasapi: Option<win_wasapi::WasapiOut> = None;
                let mut wasapi_opened = false;
                let mut batch = Vec::<i16>::with_capacity(1920);
                let mut resampled = Vec::<i16>::with_capacity(1920);
                let mut limited = Vec::<i16>::with_capacity(1920);
                let (lock, cv) = &*m_worker;

                loop {
                    let (reopen, clear, backlog_after) = {
                        let mut guard = match lock.lock() {
                            Ok(g) => g,
                            Err(_) => break,
                        };
                        while !guard.stop
                            && !guard.reopen_requested
                            && !guard.clear_requested
                            && guard.queue.is_empty()
                        {
                            guard = match cv.wait(guard) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        if guard.stop {
                            break;
                        }
                        let reopen = std::mem::take(&mut guard.reopen_requested);
                        let clear = std::mem::take(&mut guard.clear_requested);
                        batch.clear();
                        let backlog_after = if !clear {
                            let take_n = guard.queue.len().min(1920);
                            batch.extend(guard.queue.drain(..take_n));
                            guard.queue.len()
                        } else {
                            guard.queue.clear();
                            0
                        };
                        (reopen, clear, backlog_after)
                    };

                    if clear {
                        if let Some(writer) = shm.as_mut() {
                            writer.set_inactive();
                        }
                        wasapi = None;
                        wasapi_opened = false;
                        level_worker.store(0.0f32.to_bits(), Ordering::Relaxed);
                        continue;
                    }

                    if reopen {
                        wasapi = None;
                        wasapi_opened = false;
                    }

                    if batch.is_empty() {
                        continue;
                    }

                    let gain = if muted_worker.load(Ordering::Relaxed) {
                        0.0
                    } else {
                        f32::from_bits(gain_worker.load(Ordering::Relaxed))
                    };
                    let drift_step = if backlog_after > 2880 { 1.008 } else { 1.0 };
                    resample_drift_i16(&batch, drift_step, &mut resampled);
                    apply_gain_and_soft_limiter(&resampled, gain, &mut limited);

                    if shm.is_none() {
                        shm = win_shm::AudioShmWriter::open_or_create();
                    }
                    if let Some(writer) = shm.as_mut() {
                        writer.push_samples(&limited, 1.0);
                    }

                    let cur_target = t_worker.lock().ok().and_then(|g| g.clone());
                    let disabled = matches!(cur_target.as_deref(), Some("off" | "directshow_only"));
                    if disabled {
                        wasapi = None;
                        wasapi_opened = false;
                    } else {
                        if !wasapi_opened {
                            wasapi = win_wasapi::WasapiOut::open(cur_target.as_deref());
                            wasapi_opened = true;
                        }
                        if let Some(out) = wasapi.as_mut() {
                            if !out.write(&limited, 1.0) {
                                wasapi = None;
                                wasapi_opened = false;
                            }
                        }
                    }
                }
            })
            .ok();

        Self {
            mailbox,
            target,
            muted,
            gain_bits,
            level_bits,
            worker: Mutex::new(handle),
        }
    }

    pub fn set_output_target(&self, device_id: Option<String>) {
        let normalized = device_id.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        if let Ok(mut guard) = self.target.lock() {
            *guard = normalized;
        }
        let (lock, cv) = &*self.mailbox;
        if let Ok(mut guard) = lock.lock() {
            guard.reopen_requested = true;
            cv.notify_one();
        }
    }

    pub fn set_gain(&self, gain: f32) {
        self.gain_bits
            .store(gain.clamp(0.0, 2.0).to_bits(), Ordering::Relaxed);
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    pub fn current_level(&self) -> f32 {
        f32::from_bits(self.level_bits.load(Ordering::Relaxed))
    }
}

impl Default for AudioRouter {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioSink for AudioRouter {
    fn on_config(&self, _cfg: &AudioConfig) {
        let (lock, cv) = &*self.mailbox;
        if let Ok(mut guard) = lock.lock() {
            guard.reopen_requested = true;
            cv.notify_one();
        }
    }

    fn on_pcm16(&self, _timestamp_us: u64, pcm16: &[i16]) {
        if pcm16.is_empty() {
            return;
        }
        let gain = if self.muted.load(Ordering::Relaxed) {
            0.0
        } else {
            f32::from_bits(self.gain_bits.load(Ordering::Relaxed))
        };
        let sum_sq: f64 = pcm16
            .iter()
            .map(|&s| {
                let f = (s as f64 / 32768.0) * gain as f64;
                f * f
            })
            .sum();
        let rms = ((sum_sq / pcm16.len() as f64).sqrt() * 2.4).clamp(0.0, 1.0) as f32;
        let prev = f32::from_bits(self.level_bits.load(Ordering::Relaxed));
        let smoothed = if rms >= prev {
            rms
        } else {
            prev * 0.72 + rms * 0.28
        };
        self.level_bits.store(smoothed.to_bits(), Ordering::Relaxed);

        let (lock, cv) = &*self.mailbox;
        if let Ok(mut guard) = lock.lock() {
            guard.clear_requested = false;
            guard.queue.extend(pcm16.iter().copied());
            if guard.queue.len() > MAX_QUEUED_SAMPLES {
                let drop_n = guard.queue.len() - MAX_QUEUED_SAMPLES;
                guard.queue.drain(..drop_n);
            }
            cv.notify_one();
        }
    }

    fn on_disconnected(&self) {
        self.level_bits.store(0.0f32.to_bits(), Ordering::Relaxed);
        let (lock, cv) = &*self.mailbox;
        if let Ok(mut guard) = lock.lock() {
            guard.queue.clear();
            guard.clear_requested = true;
            cv.notify_one();
        }
    }

    fn current_level(&self) -> f32 {
        AudioRouter::current_level(self)
    }
}

impl Drop for AudioRouter {
    fn drop(&mut self) {
        let (lock, cv) = &*self.mailbox;
        if let Ok(mut guard) = lock.lock() {
            guard.stop = true;
            guard.queue.clear();
            cv.notify_one();
        }
        if let Ok(mut handle_opt) = self.worker.lock() {
            if let Some(handle) = handle_opt.take() {
                let _ = handle.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_shm_layout_matches_cpp() {
        assert_eq!(std::mem::offset_of!(CoherenceAudioShm, magic), 0);
        assert_eq!(std::mem::offset_of!(CoherenceAudioShm, version), 4);
        assert_eq!(std::mem::offset_of!(CoherenceAudioShm, active), 8);
        assert_eq!(std::mem::offset_of!(CoherenceAudioShm, sample_rate), 12);
        assert_eq!(std::mem::offset_of!(CoherenceAudioShm, channels), 16);
        assert_eq!(std::mem::offset_of!(CoherenceAudioShm, bits_per_sample), 18);
        assert_eq!(std::mem::offset_of!(CoherenceAudioShm, write_cursor), 24);
        assert_eq!(std::mem::offset_of!(CoherenceAudioShm, ring), 32);
    }

    #[test]
    fn soft_limiter_prevents_hard_clipping() {
        let loud = vec![30000i16, -30000i16, 12000i16];
        let mut out = Vec::new();
        apply_gain_and_soft_limiter(&loud, 2.0, &mut out);
        assert!(out[0] > 25000 && out[0] <= i16::MAX);
        assert!(out[1] < -25000 && out[1] >= i16::MIN);
        assert!(out[2] > 22000);
    }
}
