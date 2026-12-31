use serde::Serialize;

#[derive(Clone, Serialize)]
pub struct VcamStatus {
    pub supported: bool,
    pub registered: bool,
    pub needs_update: bool,
    pub needs_browser_restart: bool,
    pub win11_supported: bool,
    pub camera_mode: String,
    pub mf_active: bool,
    pub device_name: String,
    pub dll_path: Option<String>,
    pub message: String,
}

#[cfg(windows)]
mod platform {
    use super::VcamStatus;
    use sha2::{Digest, Sha256};
    use std::ffi::c_void;
    use std::os::windows::process::CommandExt;
    use std::path::{Component, Path, PathBuf};
    use std::process::{Command, Output};
    use std::ptr;

    const VCAM_DLL_BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/coherence_vcam.dll"));
    const VCAM_MF_DLL_BYTES: &[u8] =
        include_bytes!(concat!(env!("OUT_DIR"), "/coherence_vcam_mf.dll"));
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    const HKEY_LOCAL_MACHINE: *mut c_void = 0x8000_0002usize as *mut c_void;
    const KEY_READ: u32 = 0x20019;
    const REG_SZ: u32 = 1;
    const REG_EXPAND_SZ: u32 = 2;

    const CLSID_CATEGORY_INSTANCE_KEY: &str =
        "SOFTWARE\\Classes\\CLSID\\{860BB310-5D01-11d0-BD3B-00A0C911CE86}\\Instance\\Coherence Camera";
    const CLSID_CATEGORY_GUID_KEY: &str =
        "SOFTWARE\\Classes\\CLSID\\{860BB310-5D01-11d0-BD3B-00A0C911CE86}\\Instance\\{7E4C9A10-3F2B-4D8E-9A5C-1D6F8B2E4747}";
    const CLSID_INPROC_KEY: &str =
        "SOFTWARE\\Classes\\CLSID\\{7E4C9A10-3F2B-4D8E-9A5C-1D6F8B2E4747}\\InprocServer32";
    const CLSID_MF_INPROC_KEY: &str =
        "SOFTWARE\\Classes\\CLSID\\{7E4C9A12-3F2B-4D8E-9A5C-1D6F8B2E4747}\\InprocServer32";
    const CLSID_MF_SOURCE_ID: &str = "{7E4C9A12-3F2B-4D8E-9A5C-1D6F8B2E4747}";
    const WIN_VER_KEY: &str = "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion";

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegOpenKeyExW(
            h_key: *mut c_void,
            lp_sub_key: *const u16,
            ul_options: u32,
            sam_desired: u32,
            phk_result: *mut *mut c_void,
        ) -> i32;
        fn RegQueryValueExW(
            h_key: *mut c_void,
            lp_value_name: *const u16,
            lp_reserved: *mut u32,
            lp_type: *mut u32,
            lp_data: *mut u8,
            lpcb_data: *mut u32,
        ) -> i32;
        fn RegCloseKey(h_key: *mut c_void) -> i32;
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct FileTime {
        dw_low_date_time: u32,
        dw_high_date_time: u32,
    }

    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const INVALID_HANDLE_VALUE_USIZE: usize = usize::MAX;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> *mut c_void;
        fn Process32FirstW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(h_snapshot: *mut c_void, lppe: *mut ProcessEntry32W) -> i32;
        fn OpenProcess(
            dw_desired_access: u32,
            b_inherit_handle: i32,
            dw_process_id: u32,
        ) -> *mut c_void;
        fn GetProcessTimes(
            h_process: *mut c_void,
            lp_creation_time: *mut FileTime,
            lp_exit_time: *mut FileTime,
            lp_kernel_time: *mut FileTime,
            lp_user_time: *mut FileTime,
        ) -> i32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn hklm_key_exists(subkey: &str) -> bool {
        let wide = to_wide(subkey);
        let mut hkey: *mut c_void = ptr::null_mut();
        let rc = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, wide.as_ptr(), 0, KEY_READ, &mut hkey) };
        if rc == 0 {
            unsafe {
                RegCloseKey(hkey);
            }
            true
        } else {
            false
        }
    }

    fn hklm_read_string_value(subkey: &str, value_name: Option<&str>) -> Option<String> {
        let wide = to_wide(subkey);
        let val_wide = value_name.map(to_wide);
        let val_ptr = val_wide.as_ref().map_or(ptr::null(), |v| v.as_ptr());

        let mut hkey: *mut c_void = ptr::null_mut();
        let rc = unsafe { RegOpenKeyExW(HKEY_LOCAL_MACHINE, wide.as_ptr(), 0, KEY_READ, &mut hkey) };
        if rc != 0 {
            return None;
        }

        let mut value_type = 0u32;
        let mut byte_len = 0u32;
        let q1 = unsafe {
            RegQueryValueExW(
                hkey,
                val_ptr,
                ptr::null_mut(),
                &mut value_type,
                ptr::null_mut(),
                &mut byte_len,
            )
        };
        if q1 != 0 || byte_len == 0 || (value_type != REG_SZ && value_type != REG_EXPAND_SZ) {
            unsafe {
                RegCloseKey(hkey);
            }
            return None;
        }

        let mut buf = vec![0u16; (byte_len as usize / 2) + 2];
        let mut actual_len = (buf.len() * 2) as u32;
        let q2 = unsafe {
            RegQueryValueExW(
                hkey,
                val_ptr,
                ptr::null_mut(),
                &mut value_type,
                buf.as_mut_ptr() as *mut u8,
                &mut actual_len,
            )
        };
        unsafe {
            RegCloseKey(hkey);
        }
        if q2 != 0 {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    fn hklm_read_default_string(subkey: &str) -> Option<String> {
        hklm_read_string_value(subkey, None)
    }

    fn target_dll_path() -> PathBuf {
        let program_data =
            std::env::var("ProgramData").unwrap_or_else(|_| "C:\\ProgramData".to_string());
        PathBuf::from(program_data)
            .join("Coherence")
            .join("coherence_vcam.dll")
    }

    fn target_mf_dll_path() -> PathBuf {
        let program_data =
            std::env::var("ProgramData").unwrap_or_else(|_| "C:\\ProgramData".to_string());
        PathBuf::from(program_data)
            .join("Coherence")
            .join("coherence_vcam_mf.dll")
    }

    fn windows_build_number() -> u32 {
        hklm_read_string_value(WIN_VER_KEY, Some("CurrentBuildNumber"))
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(0)
    }

    pub fn is_windows_11() -> bool {
        windows_build_number() >= 22000
    }

    fn ps_escape(s: &str) -> String {
        s.replace('\'', "''")
    }

    fn hex_encode(bytes: &[u8]) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
        out
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        hex_encode(&Sha256::digest(bytes))
    }

    fn csprng_hex(num_bytes: usize) -> Result<String, String> {
        let mut buf = vec![0u8; num_bytes];
        getrandom::fill(&mut buf).map_err(|e| format!("CSPRNG error: {e}"))?;
        Ok(hex_encode(&buf))
    }

    fn base64_encode(input: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
        let mut i = 0;
        while i < input.len() {
            let b0 = input[i];
            let b1 = if i + 1 < input.len() { input[i + 1] } else { 0 };
            let b2 = if i + 2 < input.len() { input[i + 2] } else { 0 };
            let n = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push(if i + 1 < input.len() {
                TABLE[((n >> 6) & 0x3f) as usize] as char
            } else {
                '='
            });
            out.push(if i + 2 < input.len() {
                TABLE[(n & 0x3f) as usize] as char
            } else {
                '='
            });
            i += 3;
        }
        out
    }

    fn encode_ps_utf16le_base64(script: &str) -> String {
        let mut bytes = Vec::with_capacity(script.len() * 2);
        for unit in script.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        base64_encode(&bytes)
    }

    fn program_data_coherence_dir() -> PathBuf {
        let program_data =
            std::env::var("ProgramData").unwrap_or_else(|_| "C:\\ProgramData".to_string());
        PathBuf::from(program_data).join("Coherence")
    }

    fn is_allowed_uninstall_path(path: &Path, expected_filename: &str) -> bool {
        if path
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return false;
        }
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        if !fname.eq_ignore_ascii_case(expected_filename) {
            return false;
        }
        let Some(parent) = path.parent() else {
            return false;
        };
        parent
            .to_string_lossy()
            .eq_ignore_ascii_case(&program_data_coherence_dir().to_string_lossy())
    }

    fn user_staging_dir() -> Result<PathBuf, String> {
        let suffix = csprng_hex(8)?;
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(program_data_coherence_dir);
        let dir = base.join("Coherence").join(format!("staging-{suffix}"));
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("Failed to prepare user staging directory: {e}"))?;
        Ok(dir)
    }

    fn run_elevated_powershell(elevated_script: &str, uac_err_prefix: &str) -> Result<Output, String> {
        let inner_b64 = encode_ps_utf16le_base64(elevated_script);
        let launcher = format!(
            "$p = Start-Process -FilePath 'powershell.exe' -Verb RunAs -Wait -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile','-ExecutionPolicy','Bypass','-EncodedCommand','{inner_b64}'); exit $p.ExitCode"
        );
        let outer_b64 = encode_ps_utf16le_base64(&launcher);
        Command::new("powershell.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-EncodedCommand", &outer_b64])
            .output()
            .map_err(|e| format!("{uac_err_prefix}: {e}"))
    }

    fn restart_marker_path() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(program_data_coherence_dir);
        base.join("Coherence").join("browser_restart_needed.txt")
    }

    fn current_unix_secs() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    fn set_restart_marker(pending: bool) {
        let path = restart_marker_path();
        if pending {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(&path, current_unix_secs().to_string());
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }

    fn filetime_to_unix_secs(ft: FileTime) -> Option<u64> {
        let ticks = ((ft.dw_high_date_time as u64) << 32) | (ft.dw_low_date_time as u64);
        const WINDOWS_TO_UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;
        ticks
            .checked_sub(WINDOWS_TO_UNIX_EPOCH_TICKS)
            .map(|t| t / 10_000_000)
    }

    fn has_pre_update_media_consumer(update_unix_secs: u64) -> bool {
        const TARGET_EXES: &[&str] = &[
            "chrome.exe",
            "msedge.exe",
            "brave.exe",
            "firefox.exe",
            "opera.exe",
            "vivaldi.exe",
            "obs64.exe",
            "teams.exe",
            "ms-teams.exe",
            "zoom.exe",
        ];

        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap.is_null() || (snap as usize) == INVALID_HANDLE_VALUE_USIZE {
            return false;
        }

        let mut entry = ProcessEntry32W {
            dw_size: std::mem::size_of::<ProcessEntry32W>() as u32,
            cnt_usage: 0,
            th32_process_id: 0,
            th32_default_heap_id: 0,
            th32_module_id: 0,
            cnt_threads: 0,
            th32_parent_process_id: 0,
            pc_pri_class_base: 0,
            dw_flags: 0,
            sz_exe_file: [0; 260],
        };

        let mut found = false;
        let mut ok = unsafe { Process32FirstW(snap, &mut entry) };
        while ok != 0 {
            let end = entry
                .sz_exe_file
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.sz_exe_file.len());
            let exe = String::from_utf16_lossy(&entry.sz_exe_file[..end]);
            if TARGET_EXES.iter().any(|t| exe.eq_ignore_ascii_case(t)) {
                let proc_h = unsafe {
                    OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.th32_process_id)
                };
                if !proc_h.is_null() {
                    let mut creation = FileTime {
                        dw_low_date_time: 0,
                        dw_high_date_time: 0,
                    };
                    let mut exit = creation;
                    let mut kernel = creation;
                    let mut user = creation;
                    if unsafe {
                        GetProcessTimes(proc_h, &mut creation, &mut exit, &mut kernel, &mut user)
                    } != 0
                    {
                        if let Some(started) = filetime_to_unix_secs(creation) {
                            if started <= update_unix_secs {
                                found = true;
                            }
                        }
                    }
                    unsafe {
                        CloseHandle(proc_h);
                    }
                    if found {
                        break;
                    }
                }
            }
            ok = unsafe { Process32NextW(snap, &mut entry) };
        }
        unsafe {
            CloseHandle(snap);
        }
        found
    }

    fn is_browser_locked_old_dll() -> bool {
        let marker = restart_marker_path();
        let Ok(raw) = std::fs::read_to_string(&marker) else {
            return false;
        };
        let Ok(update_unix_secs) = raw.trim().parse::<u64>() else {
            set_restart_marker(false);
            return false;
        };
        if has_pre_update_media_consumer(update_unix_secs) {
            true
        } else {
            // Pre-update browser/meet instances have closed or restarted; clear notice.
            set_restart_marker(false);
            false
        }
    }

    pub fn query_status() -> VcamStatus {
        let win11 = is_windows_11();
        let has_ds_category = hklm_key_exists(CLSID_CATEGORY_INSTANCE_KEY)
            || hklm_key_exists(CLSID_CATEGORY_GUID_KEY);
        let inproc_ds = hklm_read_default_string(CLSID_INPROC_KEY);
        let inproc_mf = hklm_read_default_string(CLSID_MF_INPROC_KEY);
        let expected_ds = target_dll_path();
        let expected_mf = target_mf_dll_path();

        let mf_registered = win11
            && inproc_mf
                .as_ref()
                .map(|p| Path::new(p).exists())
                .unwrap_or(false);
        let ds_registered = inproc_ds
            .as_ref()
            .map(|p| Path::new(p).exists() && has_ds_category)
            .unwrap_or(false);

        let camera_mode = if mf_registered {
            "mf".to_string()
        } else {
            "directshow".to_string()
        };

        let (registered, needs_update, dll_path, message) = if mf_registered {
            let mf_path = inproc_mf.clone().unwrap_or_default();
            let mf_bytes_ok = std::fs::read(&mf_path)
                .map(|b| b == VCAM_MF_DLL_BYTES)
                .unwrap_or(false);
            let ds_bytes_ok = inproc_ds
                .as_ref()
                .and_then(|p| std::fs::read(p).ok())
                .map(|b| b == VCAM_DLL_BYTES)
                .unwrap_or(false);
            let path_ok = Path::new(&mf_path)
                .to_string_lossy()
                .eq_ignore_ascii_case(&expected_mf.to_string_lossy());
            if mf_bytes_ok && ds_bytes_ok && path_ok {
                (
                    true,
                    false,
                    inproc_mf,
                    "Coherence Camera is active in Windows 11 Media Foundation mode (Works in New Teams, Windows Camera & browsers)."
                        .to_string(),
                )
            } else {
                (
                    true,
                    true,
                    inproc_mf,
                    "Windows 11 Media Foundation camera update available.".to_string(),
                )
            }
        } else if ds_registered {
            let reg_path = inproc_ds.clone().unwrap_or_default();
            let bytes_match = std::fs::read(&reg_path)
                .map(|existing| existing == VCAM_DLL_BYTES)
                .unwrap_or(false);
            let path_matches = Path::new(&reg_path)
                .to_string_lossy()
                .eq_ignore_ascii_case(&expected_ds.to_string_lossy());
            if bytes_match && path_matches {
                (
                    true,
                    false,
                    inproc_ds,
                    "Coherence Camera is registered for Chrome, Meet, Zoom, Discord, and OBS."
                        .to_string(),
                )
            } else {
                (
                    true,
                    true,
                    inproc_ds,
                    "Coherence Camera & Coherence Audio update available.".to_string(),
                )
            }
        } else {
            (
                false,
                false,
                None,
                "Enable Coherence Camera so browsers and video apps can select it as a webcam."
                    .to_string(),
            )
        };

        let mf_active = is_mf_session_running();
        let locked_old = is_browser_locked_old_dll();
        let final_message = if locked_old {
            "Driver updated. Restart Chrome/Edge/Meet once so it loads the new Coherence Camera."
                .to_string()
        } else {
            message
        };

        VcamStatus {
            supported: true,
            registered,
            needs_update,
            needs_browser_restart: locked_old,
            win11_supported: win11,
            camera_mode,
            mf_active,
            device_name: "Coherence Camera".to_string(),
            dll_path,
            message: final_message,
        }
    }

    static MF_ACTIVE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    static MF_STOP_FLAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    pub fn is_mf_session_running() -> bool {
        MF_ACTIVE.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn ensure_mf_session_started() {
        if !is_windows_11() {
            return;
        }
        let status = query_status();
        if status.camera_mode != "mf" || !status.registered {
            return;
        }
        if MF_ACTIVE.swap(true, std::sync::atomic::Ordering::AcqRel) {
            return;
        }
        MF_STOP_FLAG.store(false, std::sync::atomic::Ordering::Release);
        std::thread::Builder::new()
            .name("coherence-mf-vcam-host".into())
            .spawn(|| {
                run_mf_virtual_camera_host();
                MF_ACTIVE.store(false, std::sync::atomic::Ordering::Release);
            })
            .ok();
    }

    pub fn stop_mf_session() {
        MF_STOP_FLAG.store(true, std::sync::atomic::Ordering::Release);
    }

    fn run_mf_virtual_camera_host() {
        #[repr(C)]
        struct Guid {
            data1: u32,
            data2: u16,
            data3: u16,
            data4: [u8; 8],
        }
        const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x0000_0800;
        const COINIT_APARTMENTTHREADED: u32 = 0x2;
        const MF_VIRTUAL_CAMERA_TYPE_SOFTWARE: u32 = 0;
        const MF_VIRTUAL_CAMERA_LIFETIME_SESSION: u32 = 0;
        const MF_VIRTUAL_CAMERA_ACCESS_CURRENT_USER: u32 = 0;

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn LoadLibraryExW(
                lp_lib_file_name: *const u16,
                h_file: *mut c_void,
                dw_flags: u32,
            ) -> *mut c_void;
            fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *const c_void;
            fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
        }
        #[link(name = "ole32")]
        unsafe extern "system" {
            fn CoInitializeEx(pv_reserved: *const c_void, dw_co_init: u32) -> i32;
            fn CoUninitialize();
        }
        #[link(name = "mfplat")]
        unsafe extern "system" {
            fn MFStartup(version: u32, dw_flags: u32) -> i32;
            fn MFShutdown() -> i32;
        }

        #[repr(C)]
        struct IUnknownVtbl {
            _query_interface:
                unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
            _add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
            release: unsafe extern "system" fn(*mut c_void) -> u32,
        }
        #[repr(C)]
        struct ImfVirtualCameraVtblPartial {
            _head: [*const c_void; 33],
            _add_device_source_info: *const c_void,
            _add_property: *const c_void,
            _add_registry_entry: *const c_void,
            start: unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32,
            stop: unsafe extern "system" fn(*mut c_void) -> i32,
            remove: unsafe extern "system" fn(*mut c_void) -> i32,
        }

        type FnCreateVirtualCamera = unsafe extern "system" fn(
            u32,
            u32,
            u32,
            *const u16,
            *const u16,
            *const Guid,
            u32,
            *mut *mut c_void,
        ) -> i32;

        unsafe {
            let co = CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED);
            let _ = MFStartup(0x0002_0070, 0);
            let dll_w = to_wide("mfsensorgroup.dll");
            let mod_h =
                LoadLibraryExW(dll_w.as_ptr(), ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
            if !mod_h.is_null() {
                let proc = GetProcAddress(mod_h, b"MFCreateVirtualCamera\0".as_ptr());
                if !proc.is_null() {
                    let create_fn: FnCreateVirtualCamera = std::mem::transmute(proc);
                    let name_w = to_wide("Coherence Camera");
                    let src_w = to_wide(CLSID_MF_SOURCE_ID);
                    let mut vcam: *mut c_void = ptr::null_mut();
                    let hr = create_fn(
                        MF_VIRTUAL_CAMERA_TYPE_SOFTWARE,
                        MF_VIRTUAL_CAMERA_LIFETIME_SESSION,
                        MF_VIRTUAL_CAMERA_ACCESS_CURRENT_USER,
                        name_w.as_ptr(),
                        src_w.as_ptr(),
                        ptr::null(),
                        0,
                        &mut vcam,
                    );
                    if hr >= 0 && !vcam.is_null() {
                        let vtbl = *(vcam as *const *const ImfVirtualCameraVtblPartial);
                        let start_hr = ((*vtbl).start)(vcam, ptr::null_mut());
                        if start_hr >= 0 {
                            while !MF_STOP_FLAG.load(std::sync::atomic::Ordering::Acquire) {
                                std::thread::sleep(std::time::Duration::from_millis(200));
                            }
                            let _ = ((*vtbl).stop)(vcam);
                            let _ = ((*vtbl).remove)(vcam);
                        }
                        let unk_vtbl = *(vcam as *const *const IUnknownVtbl);
                        ((*unk_vtbl).release)(vcam);
                    }
                }
                FreeLibrary(mod_h);
            }
            let _ = MFShutdown();
            if co >= 0 {
                CoUninitialize();
            }
        }
    }

    pub fn install_with_mode(mode: Option<&str>) -> Result<VcamStatus, String> {
        let target_mode = match mode {
            Some("mf") if is_windows_11() => "mf",
            _ => "directshow",
        };
        let target_dll = target_dll_path();
        let target_mf_dll = target_mf_dll_path();
        let target_dir = target_dll
            .parent()
            .ok_or_else(|| "Invalid virtual camera destination path".to_string())?;

        let staging_dir = user_staging_dir()?;
        let stage_dll = staging_dir.join("coherence_vcam.dll");
        let stage_mf_dll = staging_dir.join("coherence_vcam_mf.dll");
        let vcam_sha256 = sha256_hex(VCAM_DLL_BYTES);
        let vcam_mf_sha256 = sha256_hex(VCAM_MF_DLL_BYTES);

        if let Err(e) = std::fs::write(&stage_dll, VCAM_DLL_BYTES) {
            let _ = std::fs::remove_dir_all(&staging_dir);
            return Err(format!("Failed to stage coherence_vcam.dll: {e}"));
        }
        if let Err(e) = std::fs::write(&stage_mf_dll, VCAM_MF_DLL_BYTES) {
            let _ = std::fs::remove_dir_all(&staging_dir);
            return Err(format!("Failed to stage coherence_vcam_mf.dll: {e}"));
        }

        stop_mf_session();

        let register_mf_line = if target_mode == "mf" {
            concat!(
                "$p2 = Start-Process -FilePath \"$env:SystemRoot\\System32\\regsvr32.exe\" -ArgumentList @('/s', $dstMf) -Wait -PassThru -NoNewWindow\r\n",
                "if ($p2.ExitCode -ne 0) { throw \"MF regsvr32 failed with exit code $($p2.ExitCode)\" }\r\n",
                "Remove-Item -LiteralPath 'HKLM:\\SOFTWARE\\Classes\\CLSID\\{860BB310-5D01-11d0-BD3B-00A0C911CE86}\\Instance\\Coherence Camera' -Recurse -Force -ErrorAction SilentlyContinue\r\n",
                "Remove-Item -LiteralPath 'HKLM:\\SOFTWARE\\Classes\\CLSID\\{860BB310-5D01-11d0-BD3B-00A0C911CE86}\\Instance\\{7E4C9A10-3F2B-4D8E-9A5C-1D6F8B2E4747}' -Recurse -Force -ErrorAction SilentlyContinue\r\n"
            )
        } else {
            concat!(
                "if (Test-Path -LiteralPath $dstMf) {\r\n",
                "    Start-Process -FilePath \"$env:SystemRoot\\System32\\regsvr32.exe\" -ArgumentList @('/s', '/u', $dstMf) -Wait -NoNewWindow | Out-Null\r\n",
                "}\r\n"
            )
        };

        let script = format!(
            concat!(
                "$ErrorActionPreference = 'Stop'\r\n",
                "$dir = '{}'\r\n",
                "$dst = '{}'\r\n",
                "$src = '{}'\r\n",
                "$srcHash = '{}'\r\n",
                "$dstMf = '{}'\r\n",
                "$srcMf = '{}'\r\n",
                "$srcMfHash = '{}'\r\n",
                "$moved = $false\r\n",
                "New-Item -ItemType Directory -Force -Path $dir | Out-Null\r\n",
                "foreach ($item in @(@($src, $dst, $srcHash), @($srcMf, $dstMf, $srcMfHash))) {{\r\n",
                "    $s = $item[0]; $d = $item[1]; $expectedHash = $item[2]\r\n",
                "    $actual = (Get-FileHash -LiteralPath $s -Algorithm SHA256).Hash.ToLowerInvariant()\r\n",
                "    if ($actual -ne $expectedHash) {{ throw \"Staged binary integrity check failed for $s\" }}\r\n",
                "    $old = \"$d.old\"\r\n",
                "    if (Test-Path -LiteralPath $old) {{ Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue }}\r\n",
                "    if (Test-Path -LiteralPath $d) {{\r\n",
                "        try {{ Copy-Item -LiteralPath $s -Destination $d -Force }} catch {{\r\n",
                "            Move-Item -LiteralPath $d -Destination $old -Force\r\n",
                "            Copy-Item -LiteralPath $s -Destination $d -Force\r\n",
                "            $moved = $true\r\n",
                "        }}\r\n",
                "    }} else {{\r\n",
                "        Copy-Item -LiteralPath $s -Destination $d -Force\r\n",
                "    }}\r\n",
                "    $dstActual = (Get-FileHash -LiteralPath $d -Algorithm SHA256).Hash.ToLowerInvariant()\r\n",
                "    if ($dstActual -ne $expectedHash) {{ throw \"Installed binary integrity check failed for $d\" }}\r\n",
                "}}\r\n",
                "$p = Start-Process -FilePath \"$env:SystemRoot\\System32\\regsvr32.exe\" -ArgumentList @('/s', $dst) -Wait -PassThru -NoNewWindow\r\n",
                "if ($p.ExitCode -ne 0) {{ throw \"regsvr32 failed with exit code $($p.ExitCode)\" }}\r\n",
                "{}\r\n",
                "if ($moved) {{ exit 2 }} else {{ exit 0 }}\r\n"
            ),
            ps_escape(&target_dir.to_string_lossy()),
            ps_escape(&target_dll.to_string_lossy()),
            ps_escape(&stage_dll.to_string_lossy()),
            vcam_sha256,
            ps_escape(&target_mf_dll.to_string_lossy()),
            ps_escape(&stage_mf_dll.to_string_lossy()),
            vcam_mf_sha256,
            register_mf_line,
        );

        let output = run_elevated_powershell(&script, "Failed to launch UAC prompt");
        let _ = std::fs::remove_dir_all(&staging_dir);

        let output = output?;
        let exit_code = output.status.code();
        if exit_code != Some(0) && exit_code != Some(2) {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(if stderr.is_empty() {
                "Virtual camera installation was cancelled or did not complete.".to_string()
            } else {
                format!("Virtual camera registration failed: {stderr}")
            });
        }
        let was_locked = exit_code == Some(2);
        set_restart_marker(was_locked);

        if target_mode == "mf" {
            ensure_mf_session_started();
        }
        let mut status = query_status();
        if !status.registered {
            return Err(
                "Registration completed without an HKLM driver entry. Try running Coherence as administrator once."
                    .to_string(),
            );
        }
        if was_locked {
            status.needs_browser_restart = true;
            status.message = "Updated Coherence Camera. Restart Chrome/Meet so the browser loads the new driver.".to_string();
        }
        Ok(status)
    }

    pub fn install() -> Result<VcamStatus, String> {
        let cur = query_status();
        install_with_mode(Some(&cur.camera_mode))
    }

    pub fn uninstall() -> Result<VcamStatus, String> {
        stop_mf_session();
        let existing_path = hklm_read_default_string(CLSID_INPROC_KEY)
            .map(PathBuf::from)
            .filter(|p| is_allowed_uninstall_path(p, "coherence_vcam.dll"))
            .unwrap_or_else(target_dll_path);
        let existing_mf = hklm_read_default_string(CLSID_MF_INPROC_KEY)
            .map(PathBuf::from)
            .filter(|p| is_allowed_uninstall_path(p, "coherence_vcam_mf.dll"))
            .unwrap_or_else(target_mf_dll_path);

        let script = format!(
            concat!(
                "$ErrorActionPreference = 'Stop'\r\n",
                "$dst = '{}'\r\n",
                "$dstMf = '{}'\r\n",
                "foreach ($f in @($dst, $dstMf)) {{\r\n",
                "    if (Test-Path -LiteralPath $f) {{\r\n",
                "        Start-Process -FilePath \"$env:SystemRoot\\System32\\regsvr32.exe\" -ArgumentList @('/s', '/u', $f) -Wait -NoNewWindow | Out-Null\r\n",
                "        Remove-Item -LiteralPath $f -Force -ErrorAction SilentlyContinue\r\n",
                "    }}\r\n",
                "    $old = \"$f.old\"\r\n",
                "    if (Test-Path -LiteralPath $old) {{ Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue }}\r\n",
                "}}\r\n"
            ),
            ps_escape(&existing_path.to_string_lossy()),
            ps_escape(&existing_mf.to_string_lossy()),
        );

        let output = run_elevated_powershell(&script, "Failed to launch UAC prompt")?;
        if !output.status.success() {
            return Err("Virtual camera removal was cancelled or failed.".to_string());
        }
        set_restart_marker(false);
        Ok(query_status())
    }

    pub fn install_vb_cable() -> Result<(), String> {
        let rand = csprng_hex(8)?;
        let script = format!(
            concat!(
                "$ErrorActionPreference = 'Stop'\r\n",
                "[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12\r\n",
                "$work = Join-Path $env:SystemRoot 'Temp\\coherence-vbcable-{rand}'\r\n",
                "New-Item -ItemType Directory -Force -Path $work | Out-Null\r\n",
                "try {{\r\n",
                "    $url = 'https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack45.zip'\r\n",
                "    $zip = Join-Path $work 'VBCABLE_Driver_Pack45.zip'\r\n",
                "    Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $zip\r\n",
                "    Expand-Archive -LiteralPath $zip -DestinationPath $work -Force\r\n",
                "    $exe = Join-Path $work 'VBCABLE_Setup_x64.exe'\r\n",
                "    if (-not (Test-Path -LiteralPath $exe)) {{ $exe = Join-Path $work 'VBCABLE_Setup.exe' }}\r\n",
                "    if (-not (Test-Path -LiteralPath $exe)) {{ throw 'VB-CABLE installer executable not found in archive.' }}\r\n",
                "    $sig = Get-AuthenticodeSignature -FilePath $exe\r\n",
                "    if ($sig.Status -ne 'Valid' -or ($sig.SignerCertificate.Subject -notmatch 'VB-Audio|BUREL VINCENT')) {{\r\n",
                "        throw \"Authenticode signature verification failed ($($sig.Status): $($sig.SignerCertificate.Subject)).\"\r\n",
                "    }}\r\n",
                "    $p = Start-Process -FilePath $exe -Wait -PassThru -ArgumentList @('-i', '-h')\r\n",
                "    if ($p.ExitCode -ne 0 -and $p.ExitCode -ne 3010) {{ throw \"VB-CABLE setup exited with $($p.ExitCode)\" }}\r\n",
                "}} finally {{\r\n",
                "    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue\r\n",
                "}}\r\n"
            ),
            rand = rand,
        );

        let output = run_elevated_powershell(&script, "Failed to launch VB-CABLE setup")?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(if stderr.is_empty() {
                "VB-CABLE installation was cancelled or failed.".to_string()
            } else {
                format!("VB-CABLE installation failed: {stderr}")
            });
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn uninstall_path_validation_rejects_arbitrary_locations() {
            let valid = program_data_coherence_dir().join("coherence_vcam.dll");
            assert!(is_allowed_uninstall_path(&valid, "coherence_vcam.dll"));
            assert!(!is_allowed_uninstall_path(&valid, "coherence_vcam_mf.dll"));
            assert!(!is_allowed_uninstall_path(
                Path::new("C:\\Windows\\System32\\evil.dll"),
                "coherence_vcam.dll"
            ));
            assert!(!is_allowed_uninstall_path(
                &program_data_coherence_dir().join("..\\coherence_vcam.dll"),
                "coherence_vcam.dll"
            ));
        }

        #[test]
        fn encoded_command_produces_shell_safe_base64() {
            let encoded = encode_ps_utf16le_base64("Write-Output 'ok'");
            assert!(!encoded.is_empty());
            assert!(encoded
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=')));
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use super::VcamStatus;

    pub fn ensure_mf_session_started() {}
    pub fn stop_mf_session() {}

    fn restart_marker_path() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(program_data_coherence_dir);
        base.join("Coherence").join("browser_restart_needed.txt")
    }

    fn current_unix_secs() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    }

    fn set_restart_marker(pending: bool) {
        let path = restart_marker_path();
        if pending {
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let _ = std::fs::write(&path, current_unix_secs().to_string());
        } else {
            let _ = std::fs::remove_file(&path);
        }
    }

    fn filetime_to_unix_secs(ft: FileTime) -> Option<u64> {
        let ticks = ((ft.dw_high_date_time as u64) << 32) | (ft.dw_low_date_time as u64);
        const WINDOWS_TO_UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;
        ticks
            .checked_sub(WINDOWS_TO_UNIX_EPOCH_TICKS)
            .map(|t| t / 10_000_000)
    }

    fn has_pre_update_media_consumer(update_unix_secs: u64) -> bool {
        const TARGET_EXES: &[&str] = &[
            "chrome.exe",
            "msedge.exe",
            "brave.exe",
            "firefox.exe",
            "opera.exe",
            "vivaldi.exe",
            "obs64.exe",
            "teams.exe",
            "ms-teams.exe",
            "zoom.exe",
        ];

        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap.is_null() || (snap as usize) == INVALID_HANDLE_VALUE_USIZE {
            return false;
        }

        let mut entry = ProcessEntry32W {
            dw_size: std::mem::size_of::<ProcessEntry32W>() as u32,
            cnt_usage: 0,
            th32_process_id: 0,
            th32_default_heap_id: 0,
            th32_module_id: 0,
            cnt_threads: 0,
            th32_parent_process_id: 0,
            pc_pri_class_base: 0,
            dw_flags: 0,
            sz_exe_file: [0; 260],
        };

        let mut found = false;
        let mut ok = unsafe { Process32FirstW(snap, &mut entry) };
        while ok != 0 {
            let end = entry
                .sz_exe_file
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.sz_exe_file.len());
            let exe = String::from_utf16_lossy(&entry.sz_exe_file[..end]);
            if TARGET_EXES.iter().any(|t| exe.eq_ignore_ascii_case(t)) {
                let proc_h = unsafe {
                    OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.th32_process_id)
                };
                if !proc_h.is_null() {
                    let mut creation = FileTime {
                        dw_low_date_time: 0,
                        dw_high_date_time: 0,
                    };
                    let mut exit = creation;
                    let mut kernel = creation;
                    let mut user = creation;
                    if unsafe {
                        GetProcessTimes(proc_h, &mut creation, &mut exit, &mut kernel, &mut user)
                    } != 0
                    {
                        if let Some(started) = filetime_to_unix_secs(creation) {
                            if started <= update_unix_secs {
                                found = true;
                            }
                        }
                    }
                    unsafe {
                        CloseHandle(proc_h);
                    }
                    if found {
                        break;
                    }
                }
            }
            ok = unsafe { Process32NextW(snap, &mut entry) };
        }
        unsafe {
            CloseHandle(snap);
        }
        found
    }

    fn is_browser_locked_old_dll() -> bool {
        let marker = restart_marker_path();
        let Ok(raw) = std::fs::read_to_string(&marker) else {
            return false;
        };
        let Ok(update_unix_secs) = raw.trim().parse::<u64>() else {
            set_restart_marker(false);
            return false;
        };
        if has_pre_update_media_consumer(update_unix_secs) {
            true
        } else {
            // Pre-update browser/meet instances have closed or restarted; clear notice.
            set_restart_marker(false);
            false
        }
    }

    pub fn query_status() -> VcamStatus {
        let linux_v4l = coherence_core::linux_vcam_status_summary();
        VcamStatus {
            supported: cfg!(target_os = "linux"),
            registered: linux_v4l.0,
            needs_update: false,
            needs_browser_restart: false,
            win11_supported: false,
            camera_mode: "v4l2loopback".to_string(),
            mf_active: false,
            device_name: "Coherence Camera".to_string(),
            dll_path: linux_v4l.1,
            message: linux_v4l.2,
        }
    }

    pub fn install() -> Result<VcamStatus, String> {
        install_with_mode(None)
    }

    pub fn install_with_mode(_mode: Option<&str>) -> Result<VcamStatus, String> {
        #[cfg(target_os = "linux")]
        {
            coherence_core::setup_linux_vcam()?;
            return Ok(query_status());
        }
        #[cfg(not(target_os = "linux"))]
        {
            Err("Virtual camera setup not available on this platform.".to_string())
        }
    }

    pub fn uninstall() -> Result<VcamStatus, String> {
        Ok(query_status())
    }

    pub fn install_vb_cable() -> Result<(), String> {
        Err("VB-CABLE installation is Windows-only; Linux uses user-space PipeWire.".to_string())
    }
}

pub use platform::{
    ensure_mf_session_started, install, install_vb_cable, install_with_mode, query_status,
    stop_mf_session, uninstall,
};
