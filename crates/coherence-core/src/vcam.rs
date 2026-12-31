use crate::{DecodedFrame, VideoSink};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

pub const VCAM_SHM_NAME: &str = "Local\\CoherenceVcamFrameV3";
pub const VCAM_DEMAND_SHM_NAME: &str = "Local\\CoherenceVcamDemandV2";
const SHM_MAGIC: u32 = 0x43485633; // "CHV3"
const SHM_VERSION: u32 = 3;
const DEMAND_MAGIC: u32 = 0x43484432; // "CHD2"
const DEMAND_VERSION: u32 = 2;
const SHM_FORMAT_I420: u32 = 1;
pub const SHM_FLAG_FILL: u32 = 1 << 0;
const MAX_SHM_DIM: usize = 3840;
pub const MAX_SHM_DATA_BYTES: usize = (3840 * 2160 * 3) / 2;

#[repr(C)]
struct CoherenceVcamSlot {
    seq: AtomicU64,
    width: u32,
    height: u32,
    format: u32,
    flags: u32,
    timestamp_us: u64,
    data: [u8; MAX_SHM_DATA_BYTES],
}

#[repr(C)]
struct CoherenceVcamShm {
    magic: u32,
    version: u32,
    active: AtomicU32,
    front_idx: AtomicU32,
    global_seq: AtomicU64,
    slots: [CoherenceVcamSlot; 2],
}

#[repr(C)]
struct CoherenceVcamDemandShm {
    magic: u32,
    version: u32,
    consumer_count: AtomicU32,
    requested_width: AtomicU32,
    requested_height: AtomicU32,
    requested_fps: AtomicU32,
}

fn normalize_rotation(rot: u16) -> u16 {
    let r = rot % 360;
    match r {
        0 | 90 | 180 | 270 => r,
        _ => ((r / 90) % 4) * 90,
    }
}

fn transform_plane(
    src: &[u8],
    sw: usize,
    sh: usize,
    dst: &mut [u8],
    rot: u16,
    mirror: bool,
) {
    match (rot, mirror) {
        (0, false) => {
            dst[..sw * sh].copy_from_slice(&src[..sw * sh]);
        }
        (0, true) => {
            for y in 0..sh {
                let srow = &src[y * sw..(y + 1) * sw];
                let drow = &mut dst[y * sw..(y + 1) * sw];
                for x in 0..sw {
                    drow[x] = srow[sw - 1 - x];
                }
            }
        }
        (90, false) => {
            // Cache-blocked 16x16 transpose to keep L1 reads/writes sequential on 1080p planes.
            const TILE: usize = 16;
            for y0 in (0..sw).step_by(TILE) {
                let y1 = (y0 + TILE).min(sw);
                for x0 in (0..sh).step_by(TILE) {
                    let x1 = (x0 + TILE).min(sh);
                    for y in y0..y1 {
                        let drow = &mut dst[y * sh..(y + 1) * sh];
                        for x in x0..x1 {
                            drow[x] = src[(sh - 1 - x) * sw + y];
                        }
                    }
                }
            }
        }
        (90, true) => {
            const TILE: usize = 16;
            for y0 in (0..sw).step_by(TILE) {
                let y1 = (y0 + TILE).min(sw);
                for x0 in (0..sh).step_by(TILE) {
                    let x1 = (x0 + TILE).min(sh);
                    for y in y0..y1 {
                        let drow = &mut dst[y * sh..(y + 1) * sh];
                        for x in x0..x1 {
                            drow[x] = src[x * sw + y];
                        }
                    }
                }
            }
        }
        (180, false) => {
            for y in 0..sh {
                let srow = &src[(sh - 1 - y) * sw..(sh - y) * sw];
                let drow = &mut dst[y * sw..(y + 1) * sw];
                for x in 0..sw {
                    drow[x] = srow[sw - 1 - x];
                }
            }
        }
        (180, true) => {
            for y in 0..sh {
                let srow = &src[(sh - 1 - y) * sw..(sh - y) * sw];
                let drow = &mut dst[y * sw..(y + 1) * sw];
                drow.copy_from_slice(srow);
            }
        }
        (270, false) => {
            const TILE: usize = 16;
            let sx = sw - 1;
            for y0 in (0..sw).step_by(TILE) {
                let y1 = (y0 + TILE).min(sw);
                for x0 in (0..sh).step_by(TILE) {
                    let x1 = (x0 + TILE).min(sh);
                    for y in y0..y1 {
                        let drow = &mut dst[y * sh..(y + 1) * sh];
                        let col = sx - y;
                        for x in x0..x1 {
                            drow[x] = src[x * sw + col];
                        }
                    }
                }
            }
        }
        (270, true) => {
            const TILE: usize = 16;
            let sx = sw - 1;
            for y0 in (0..sw).step_by(TILE) {
                let y1 = (y0 + TILE).min(sw);
                for x0 in (0..sh).step_by(TILE) {
                    let x1 = (x0 + TILE).min(sh);
                    for y in y0..y1 {
                        let drow = &mut dst[y * sh..(y + 1) * sh];
                        let col = sx - y;
                        for x in x0..x1 {
                            drow[x] = src[(sh - 1 - x) * sw + col];
                        }
                    }
                }
            }
        }
        _ => unreachable!(),
    }
}

/// Rotates (`0 | 90 | 180 | 270` clockwise) and optionally horizontally mirrors an I420 frame.
pub fn transform_i420(
    src: &[u8],
    width: usize,
    height: usize,
    rotation: u16,
    mirror: bool,
    out: &mut Vec<u8>,
) -> Option<(usize, usize)> {
    if width < 16 || height < 16 || (width & 1) != 0 || (height & 1) != 0 {
        return None;
    }
    let y_len = width * height;
    let uv_len = y_len / 4;
    let total = y_len + uv_len * 2;
    if src.len() < total || total > MAX_SHM_DATA_BYTES {
        return None;
    }

    let rot = normalize_rotation(rotation);
    let (dst_w, dst_h) = if rot == 90 || rot == 270 {
        (height, width)
    } else {
        (width, height)
    };
    if dst_w > MAX_SHM_DIM || dst_h > MAX_SHM_DIM {
        return None;
    }

    out.resize(total, 0);
    let src_y = &src[..y_len];
    let src_u = &src[y_len..y_len + uv_len];
    let src_v = &src[y_len + uv_len..total];

    let (dst_y, dst_uv) = out.split_at_mut(y_len);
    let (dst_u, dst_v) = dst_uv.split_at_mut(uv_len);

    transform_plane(src_y, width, height, dst_y, rot, mirror);
    transform_plane(src_u, width / 2, height / 2, dst_u, rot, mirror);
    transform_plane(src_v, width / 2, height / 2, dst_v, rot, mirror);

    Some((dst_w, dst_h))
}

#[cfg(windows)]
mod shm {
    use super::{
        CoherenceVcamDemandShm, CoherenceVcamShm, DEMAND_MAGIC, DEMAND_VERSION, MAX_SHM_DATA_BYTES,
        SHM_FLAG_FILL, SHM_FORMAT_I420, SHM_MAGIC, SHM_VERSION, VCAM_DEMAND_SHM_NAME, VCAM_SHM_NAME,
    };
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::{fence, AtomicU32, AtomicU64, Ordering};

    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;
    const PAGE_READWRITE: u32 = 0x04;
    const FILE_MAP_ALL_ACCESS: u32 = 0xF001F;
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

    pub struct ShmWriter {
        mapping: *mut c_void,
        view: *mut CoherenceVcamShm,
        legacy_v2: Option<ShmWriterV2>,
    }

    const VCAM_SHM_V2_NAME: &str = "Local\\CoherenceVcamFrameV2";
    const SHM_V2_MAGIC: u32 = 0x43485632;
    const SHM_V2_VERSION: u32 = 2;
    const MAX_V2_DATA_BYTES: usize = (1920 * 1080 * 3) / 2;

    #[repr(C)]
    struct CoherenceVcamSlotV2 {
        seq: AtomicU64,
        width: u32,
        height: u32,
        format: u32,
        reserved: u32,
        timestamp_us: u64,
        data: [u8; MAX_V2_DATA_BYTES],
    }

    #[repr(C)]
    struct CoherenceVcamShmV2 {
        magic: u32,
        version: u32,
        active: AtomicU32,
        front_idx: AtomicU32,
        global_seq: AtomicU64,
        slots: [CoherenceVcamSlotV2; 2],
    }

    struct ShmWriterV2 {
        mapping: *mut c_void,
        view: *mut CoherenceVcamShmV2,
    }

    impl ShmWriterV2 {
        fn legacy_dll_locked() -> bool {
            let program_data =
                std::env::var("ProgramData").unwrap_or_else(|_| "C:\\ProgramData".to_string());
            let dir = std::path::PathBuf::from(program_data).join("Coherence");
            dir.join("coherence_vcam.dll.old").exists()
                || dir.join("coherence_vcam_mf.dll.old").exists()
        }

        fn open_if_needed() -> Option<Self> {
            if !Self::legacy_dll_locked() {
                return None;
            }
            let name_wide: Vec<u16> =
                VCAM_SHM_V2_NAME.encode_utf16().chain(std::iter::once(0)).collect();
            let sddl_wide: Vec<u16> =
                "D:(A;;GA;;;OW)(A;;GA;;;BA)(A;;GA;;;SY)(A;;GR;;;LS)(A;;GR;;;AC)\0"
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
            let total_size = std::mem::size_of::<CoherenceVcamShmV2>() as u32;
            let mapping = unsafe {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    sa_ptr,
                    PAGE_READWRITE,
                    0,
                    total_size,
                    name_wide.as_ptr(),
                )
            };
            if !sd.is_null() {
                unsafe { LocalFree(sd) };
            }
            if mapping.is_null() {
                return None;
            }
            let view_raw = unsafe {
                MapViewOfFile(
                    mapping,
                    FILE_MAP_ALL_ACCESS,
                    0,
                    0,
                    std::mem::size_of::<CoherenceVcamShmV2>(),
                )
            };
            if view_raw.is_null() {
                unsafe { CloseHandle(mapping) };
                return None;
            }
            let view = view_raw as *mut CoherenceVcamShmV2;
            unsafe {
                let shm = &mut *view;
                shm.magic = SHM_V2_MAGIC;
                shm.version = SHM_V2_VERSION;
                shm.active.store(0, Ordering::Release);
                shm.front_idx.store(0, Ordering::Release);
                shm.global_seq.store(0, Ordering::Release);
                shm.slots[0].seq.store(0, Ordering::Release);
                shm.slots[1].seq.store(0, Ordering::Release);
            }
            Some(Self { mapping, view })
        }

        fn write_frame(&mut self, width: u32, height: u32, timestamp_us: u64, i420: &[u8]) {
            if width > 1920 || height > 1920 || i420.len() > MAX_V2_DATA_BYTES {
                return;
            }
            unsafe {
                let shm = &mut *self.view;
                let cur_front = (shm.front_idx.load(Ordering::Relaxed) & 1) as usize;
                let back_idx = 1 - cur_front;
                let slot = &mut shm.slots[back_idx];
                let prev = slot.seq.load(Ordering::Relaxed);
                let odd = if prev == 0 { 1 } else if (prev & 1) == 0 { prev + 1 } else { prev + 2 };
                slot.seq.store(odd, Ordering::Release);
                fence(Ordering::Release);
                slot.width = width;
                slot.height = height;
                slot.format = SHM_FORMAT_I420;
                slot.reserved = 0;
                slot.timestamp_us = timestamp_us;
                slot.data[..i420.len()].copy_from_slice(i420);
                fence(Ordering::Release);
                slot.seq.store(odd + 1, Ordering::Release);
                shm.magic = SHM_V2_MAGIC;
                shm.version = SHM_V2_VERSION;
                shm.front_idx.store(back_idx as u32, Ordering::Release);
                shm.global_seq.fetch_add(1, Ordering::Release);
                shm.active.store(1, Ordering::Release);
            }
        }

        fn clear(&mut self) {
            unsafe {
                let shm = &mut *self.view;
                shm.active.store(0, Ordering::Release);
                shm.global_seq.fetch_add(1, Ordering::Release);
            }
        }
    }

    impl Drop for ShmWriterV2 {
        fn drop(&mut self) {
            self.clear();
            unsafe {
                UnmapViewOfFile(self.view as *const c_void);
                CloseHandle(self.mapping);
            }
        }
    }

    unsafe impl Send for ShmWriter {}

    impl ShmWriter {
        pub fn open_or_create() -> Option<Self> {
            let name_wide: Vec<u16> = VCAM_SHM_NAME.encode_utf16().chain(std::iter::once(0)).collect();
            let sddl_wide: Vec<u16> = "D:(A;;GA;;;OW)(A;;GA;;;BA)(A;;GA;;;SY)(A;;GR;;;LS)(A;;GR;;;AC)\0"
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

            let total_size = std::mem::size_of::<CoherenceVcamShm>() as u32;
            let mapping = unsafe {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    sa_ptr,
                    PAGE_READWRITE,
                    0,
                    total_size,
                    name_wide.as_ptr(),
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

            let view_raw = unsafe {
                MapViewOfFile(
                    mapping,
                    FILE_MAP_ALL_ACCESS,
                    0,
                    0,
                    std::mem::size_of::<CoherenceVcamShm>(),
                )
            };
            if view_raw.is_null() {
                unsafe {
                    CloseHandle(mapping);
                }
                return None;
            }

            let view = view_raw as *mut CoherenceVcamShm;
            unsafe {
                let shm = &mut *view;
                shm.magic = SHM_MAGIC;
                shm.version = SHM_VERSION;
                shm.active.store(0, Ordering::Release);
                shm.front_idx.store(0, Ordering::Release);
                shm.global_seq.store(0, Ordering::Release);
                shm.slots[0].seq.store(0, Ordering::Release);
                shm.slots[1].seq.store(0, Ordering::Release);
            }

            Some(Self {
                mapping,
                view,
                legacy_v2: ShmWriterV2::open_if_needed(),
            })
        }

        pub fn write_frame(
            &mut self,
            width: u32,
            height: u32,
            timestamp_us: u64,
            fill_framing: bool,
            i420: &[u8],
        ) {
            if i420.len() > MAX_SHM_DATA_BYTES {
                return;
            }
            unsafe {
                let shm = &mut *self.view;
                let cur_front = (shm.front_idx.load(Ordering::Relaxed) & 1) as usize;
                let back_idx = 1 - cur_front;
                let slot = &mut shm.slots[back_idx];

                let prev = slot.seq.load(Ordering::Relaxed);
                let odd = if prev == 0 {
                    1
                } else if (prev & 1) == 0 {
                    prev + 1
                } else {
                    prev + 2
                };
                slot.seq.store(odd, Ordering::Release);
                fence(Ordering::Release);

                slot.width = width;
                slot.height = height;
                slot.format = SHM_FORMAT_I420;
                slot.flags = if fill_framing { SHM_FLAG_FILL } else { 0 };
                slot.timestamp_us = timestamp_us;
                slot.data[..i420.len()].copy_from_slice(i420);

                fence(Ordering::Release);
                slot.seq.store(odd + 1, Ordering::Release);

                shm.magic = SHM_MAGIC;
                shm.version = SHM_VERSION;
                shm.front_idx.store(back_idx as u32, Ordering::Release);
                shm.global_seq.fetch_add(1, Ordering::Release);
                shm.active.store(1, Ordering::Release);
            }
            if self.legacy_v2.is_none() && ShmWriterV2::legacy_dll_locked() {
                self.legacy_v2 = ShmWriterV2::open_if_needed();
            }
            if let Some(v2) = self.legacy_v2.as_mut() {
                v2.write_frame(width, height, timestamp_us, i420);
            }
        }

        pub fn clear(&mut self) {
            unsafe {
                let shm = &mut *self.view;
                shm.active.store(0, Ordering::Release);
                shm.global_seq.fetch_add(1, Ordering::Release);
            }
            if let Some(v2) = self.legacy_v2.as_mut() {
                v2.clear();
            }
        }
    }

    impl Drop for ShmWriter {
        fn drop(&mut self) {
            self.clear();
            unsafe {
                UnmapViewOfFile(self.view as *const c_void);
                CloseHandle(self.mapping);
            }
        }
    }

    pub struct DemandReader {
        mapping: *mut c_void,
        view: *const CoherenceVcamDemandShm,
    }

    unsafe impl Send for DemandReader {}
    unsafe impl Sync for DemandReader {}

    impl DemandReader {
        pub fn open_or_create() -> Option<Self> {
            let name_wide: Vec<u16> = VCAM_DEMAND_SHM_NAME
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let sddl_wide: Vec<u16> =
                "D:(A;;GA;;;OW)(A;;GA;;;BA)(A;;GA;;;SY)(A;;GRGW;;;LS)(A;;GRGW;;;AC)\0"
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

            let size = std::mem::size_of::<CoherenceVcamDemandShm>() as u32;
            let mapping = unsafe {
                CreateFileMappingW(
                    INVALID_HANDLE_VALUE,
                    sa_ptr,
                    PAGE_READWRITE,
                    0,
                    size,
                    name_wide.as_ptr(),
                )
            };
            if !sd.is_null() {
                unsafe { LocalFree(sd) };
            }
            if mapping.is_null() {
                return None;
            }
            let view_raw = unsafe { MapViewOfFile(mapping, FILE_MAP_ALL_ACCESS, 0, 0, size as usize) };
            if view_raw.is_null() {
                unsafe { CloseHandle(mapping) };
                return None;
            }
            let view = view_raw as *mut CoherenceVcamDemandShm;
            unsafe {
                if (*view).magic != DEMAND_MAGIC || (*view).version != DEMAND_VERSION {
                    (*view).magic = DEMAND_MAGIC;
                    (*view).version = DEMAND_VERSION;
                    (*view).consumer_count.store(0, Ordering::Release);
                    (*view).requested_width.store(0, Ordering::Release);
                    (*view).requested_height.store(0, Ordering::Release);
                    (*view).requested_fps.store(0, Ordering::Release);
                }
            }
            Some(Self { mapping, view })
        }

        pub fn consumer_count(&self) -> u32 {
            unsafe { (*self.view).consumer_count.load(Ordering::Acquire) }
        }

        pub fn requested_size(&self) -> Option<(u32, u32, u32)> {
            unsafe {
                let count = (*self.view).consumer_count.load(Ordering::Acquire);
                if count == 0 {
                    return None;
                }
                let w = (*self.view).requested_width.load(Ordering::Acquire);
                let h = (*self.view).requested_height.load(Ordering::Acquire);
                let fps = (*self.view).requested_fps.load(Ordering::Acquire);
                if w > 0 && h > 0 {
                    Some((w, h, fps))
                } else {
                    None
                }
            }
        }
    }

    impl Drop for DemandReader {
        fn drop(&mut self) {
            unsafe {
                UnmapViewOfFile(self.view as *const c_void);
                CloseHandle(self.mapping);
            }
        }
    }
}

#[cfg(not(windows))]
mod shm {
    #[cfg(target_os = "linux")]
    pub type ShmWriter = crate::vcam_linux::LinuxVcamWriter;

    #[cfg(not(target_os = "linux"))]
    pub struct ShmWriter;

    #[cfg(not(target_os = "linux"))]
    impl ShmWriter {
        pub fn open_or_create() -> Option<Self> {
            None
        }

        pub fn write_frame(
            &mut self,
            _width: u32,
            _height: u32,
            _timestamp_us: u64,
            _fill_framing: bool,
            _i420: &[u8],
        ) {
        }

        pub fn clear(&mut self) {}
    }

    pub struct DemandReader;

    impl DemandReader {
        pub fn open_or_create() -> Option<Self> {
            None
        }

        pub fn consumer_count(&self) -> u32 {
            0
        }

        pub fn requested_size(&self) -> Option<(u32, u32, u32)> {
            None
        }
    }
}

#[derive(Default)]
struct VcamMailbox {
    pending_frame: Option<DecodedFrame>,
    pending_clear: bool,
    stop: bool,
}

fn publish_to_shm(
    writer: &mut shm::ShmWriter,
    scratch: &mut Vec<u8>,
    frame: &DecodedFrame,
    mirror: bool,
    fill_framing: bool,
) {
    let w = frame.width as usize;
    let h = frame.height as usize;
    if w < 16 || h < 16 || (w & 1) != 0 || (h & 1) != 0 {
        return;
    }
    let needed = (w * h * 3) / 2;
    if frame.i420.len() < needed || needed > MAX_SHM_DATA_BYTES {
        return;
    }

    let rot = normalize_rotation(frame.rotation);
    if rot == 0 && !mirror {
        if w <= MAX_SHM_DIM && h <= MAX_SHM_DIM {
            writer.write_frame(
                w as u32,
                h as u32,
                frame.timestamp_us,
                fill_framing,
                &frame.i420[..needed],
            );
        }
    } else if let Some((out_w, out_h)) =
        transform_i420(&frame.i420, w, h, rot, mirror, scratch)
    {
        writer.write_frame(
            out_w as u32,
            out_h as u32,
            frame.timestamp_us,
            fill_framing,
            scratch,
        );
    }
}

/// Publishes decoded upright/mirrored I420 frames into Windows shared memory
/// for the `Coherence Camera` DirectShow virtual camera source filter.
/// Uses a 1-slot background worker so the H.264 decoder thread never stalls on rotation/SHM writes.
pub struct VcamSink {
    mailbox: Arc<(Mutex<VcamMailbox>, Condvar)>,
    demand: Option<Arc<shm::DemandReader>>,
    framing_fill: Arc<AtomicBool>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl VcamSink {
    pub fn new(mirror: Arc<AtomicBool>) -> Self {
        Self::with_framing(mirror, Arc::new(AtomicBool::new(false)))
    }

    pub fn with_framing(mirror: Arc<AtomicBool>, framing_fill: Arc<AtomicBool>) -> Self {
        let mailbox = Arc::new((Mutex::new(VcamMailbox::default()), Condvar::new()));
        let demand = shm::DemandReader::open_or_create().map(Arc::new);
        let worker_box = Arc::clone(&mailbox);
        let fill_flag = Arc::clone(&framing_fill);
        let handle = thread::Builder::new()
            .name("coherence-vcam-writer".into())
            .spawn(move || {
                let mut shm = shm::ShmWriter::open_or_create();
                let mut scratch = Vec::new();
                let (lock, cv) = &*worker_box;

                loop {
                    let (frame_opt, should_clear) = {
                        let Ok(mut guard) = lock.lock() else {
                            break;
                        };
                        while !guard.stop && guard.pending_frame.is_none() && !guard.pending_clear {
                            guard = match cv.wait(guard) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        if guard.stop {
                            break;
                        }
                        let clear = guard.pending_clear;
                        guard.pending_clear = false;
                        let frame = guard.pending_frame.take();
                        (frame, clear)
                    };

                    if should_clear {
                        if let Some(writer) = shm.as_mut() {
                            writer.clear();
                        }
                    }

                    if let Some(frame) = frame_opt {
                        if shm.is_none() {
                            shm = shm::ShmWriter::open_or_create();
                        }
                        if let Some(writer) = shm.as_mut() {
                            publish_to_shm(
                                writer,
                                &mut scratch,
                                &frame,
                                mirror.load(Ordering::Relaxed),
                                fill_flag.load(Ordering::Relaxed),
                            );
                        }
                    }
                }
            })
            .ok();

        Self {
            mailbox,
            demand,
            framing_fill,
            worker: Mutex::new(handle),
        }
    }

    pub fn set_framing_fill(&self, fill: bool) {
        self.framing_fill.store(fill, Ordering::Relaxed);
    }

    /// Returns `(consumer_count, requested_size)` from shared memory demand feedback.
    pub fn demand_info(&self) -> (u32, Option<(u32, u32, u32)>) {
        let Some(ref d) = self.demand else {
            return (0, None);
        };
        (d.consumer_count(), d.requested_size())
    }

    /// Number of currently streaming DirectShow or Media Foundation virtual camera consumers.
    pub fn consumer_count(&self) -> u32 {
        self.demand
            .as_ref()
            .map(|d| d.consumer_count())
            .unwrap_or(0)
    }
}

impl VideoSink for VcamSink {
    fn on_frame(&self, frame: &DecodedFrame) {
        let (lock, cv) = &*self.mailbox;
        if let Ok(mut guard) = lock.lock() {
            guard.pending_clear = false;
            guard.pending_frame = Some(frame.clone());
            cv.notify_one();
        }
    }

    fn on_disconnected(&self) {
        let (lock, cv) = &*self.mailbox;
        if let Ok(mut guard) = lock.lock() {
            guard.pending_frame = None;
            guard.pending_clear = true;
            cv.notify_one();
        }
    }
}

impl Drop for VcamSink {
    fn drop(&mut self) {
        let (lock, cv) = &*self.mailbox;
        if let Ok(mut guard) = lock.lock() {
            guard.stop = true;
            guard.pending_frame = None;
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
    fn shm_struct_layout_matches_cpp() {
        assert_eq!(std::mem::size_of::<CoherenceVcamSlot>(), 32 + MAX_SHM_DATA_BYTES);
        assert_eq!(std::mem::offset_of!(CoherenceVcamSlot, seq), 0);
        assert_eq!(std::mem::offset_of!(CoherenceVcamSlot, width), 8);
        assert_eq!(std::mem::offset_of!(CoherenceVcamSlot, height), 12);
        assert_eq!(std::mem::offset_of!(CoherenceVcamSlot, format), 16);
        assert_eq!(std::mem::offset_of!(CoherenceVcamSlot, flags), 20);
        assert_eq!(std::mem::offset_of!(CoherenceVcamSlot, timestamp_us), 24);
        assert_eq!(std::mem::offset_of!(CoherenceVcamSlot, data), 32);

        assert_eq!(
            std::mem::size_of::<CoherenceVcamShm>(),
            24 + 2 * std::mem::size_of::<CoherenceVcamSlot>()
        );
        assert_eq!(std::mem::offset_of!(CoherenceVcamShm, magic), 0);
        assert_eq!(std::mem::offset_of!(CoherenceVcamShm, version), 4);
        assert_eq!(std::mem::offset_of!(CoherenceVcamShm, active), 8);
        assert_eq!(std::mem::offset_of!(CoherenceVcamShm, front_idx), 12);
        assert_eq!(std::mem::offset_of!(CoherenceVcamShm, global_seq), 16);
        assert_eq!(std::mem::offset_of!(CoherenceVcamShm, slots), 24);
    }

    #[test]
    fn transform_plane_rotations_and_mirror() {
        // 4x2 source:
        // [1, 2, 3, 4]
        // [5, 6, 7, 8]
        let src = vec![1u8, 2, 3, 4, 5, 6, 7, 8];
        let mut dst = vec![0u8; 8];

        transform_plane(&src, 4, 2, &mut dst, 0, true);
        assert_eq!(dst, vec![4, 3, 2, 1, 8, 7, 6, 5]);

        // 90 deg CW -> 2x4:
        // [5, 1]
        // [6, 2]
        // [7, 3]
        // [8, 4]
        transform_plane(&src, 4, 2, &mut dst, 90, false);
        assert_eq!(dst, vec![5, 1, 6, 2, 7, 3, 8, 4]);

        // 90 deg CW + mirror:
        // [1, 5]
        // [2, 6]
        // [3, 7]
        // [4, 8]
        transform_plane(&src, 4, 2, &mut dst, 90, true);
        assert_eq!(dst, vec![1, 5, 2, 6, 3, 7, 4, 8]);

        // 180 deg:
        // [8, 7, 6, 5]
        // [4, 3, 2, 1]
        transform_plane(&src, 4, 2, &mut dst, 180, false);
        assert_eq!(dst, vec![8, 7, 6, 5, 4, 3, 2, 1]);

        // 270 deg CW -> 2x4:
        // [4, 8]
        // [3, 7]
        // [2, 6]
        // [1, 5]
        transform_plane(&src, 4, 2, &mut dst, 270, false);
        assert_eq!(dst, vec![4, 8, 3, 7, 2, 6, 1, 5]);
    }

    #[test]
    fn transform_i420_portrait_1080p_and_4k_fit_shm() {
        let mut i420 = vec![0u8; 1920 * 1080 * 3 / 2];
        i420[0] = 0xAA;
        let mut out = Vec::new();
        let dims = transform_i420(&i420, 1920, 1080, 90, false, &mut out);
        assert_eq!(dims, Some((1080, 1920)));
        assert_eq!(out.len(), 1920 * 1080 * 3 / 2);
        // Top-left (0,0) rotated 90 CW moves to top-right (1079, 0) in 1080x1920.
        assert_eq!(out[1079], 0xAA);

        let uhd = vec![0u8; 3840 * 2160 * 3 / 2];
        let mut out_uhd = Vec::new();
        let dims_uhd = transform_i420(&uhd, 3840, 2160, 90, false, &mut out_uhd);
        assert_eq!(dims_uhd, Some((2160, 3840)));
        assert_eq!(out_uhd.len(), MAX_SHM_DATA_BYTES);
    }

    #[cfg(windows)]
    #[test]
    fn vcam_sink_creates_shm_and_clears_cleanly() {
        let sink = VcamSink::new(Arc::new(AtomicBool::new(false)));
        let frame = DecodedFrame {
            width: 64,
            height: 64,
            i420: Arc::new(vec![128u8; 64 * 64 * 3 / 2]),
            timestamp_us: 12345,
            rotation: 0,
        };
        sink.on_frame(&frame);
        sink.on_disconnected();
    }
}
