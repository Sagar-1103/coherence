use serde::Serialize;

#[derive(Clone, Serialize)]
pub struct VcamStatus {
    pub supported: bool,
    pub registered: bool,
    pub needs_update: bool,
    pub needs_browser_restart: bool,
    pub device_name: String,
    pub dll_path: Option<String>,
    pub message: String,
}

#[cfg(windows)]
mod platform {
    use super::VcamStatus;
    use std::ffi::c_void;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::ptr;

    const VCAM_DLL_BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/coherence_vcam.dll"));
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    const HKEY_LOCAL_MACHINE: *mut c_void = 0x8000_0002usize as *mut c_void;
    const KEY_READ: u32 = 0x20019;
    const REG_SZ: u32 = 1;
    const REG_EXPAND_SZ: u32 = 2;

    const CLSID_CATEGORY_INSTANCE_KEY: &str = "SOFTWARE\\Classes\\CLSID\\{860BB310-5D01-11d0-BD3B-00A0C911CE86}\\Instance\\Coherence Camera";
    const CLSID_CATEGORY_GUID_KEY: &str = "SOFTWARE\\Classes\\CLSID\\{860BB310-5D01-11d0-BD3B-00A0C911CE86}\\Instance\\{7E4C9A10-3F2B-4D8E-9A5C-1D6F8B2E4747}";
    const CLSID_INPROC_KEY: &str = "SOFTWARE\\Classes\\CLSID\\{7E4C9A10-3F2B-4D8E-9A5C-1D6F8B2E4747}\\InprocServer32";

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

    fn hklm_read_default_string(subkey: &str) -> Option<String> {
        let wide = to_wide(subkey);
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
                ptr::null(),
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

        let u16_len = (byte_len as usize).div_ceil(2);
        let mut buf = vec![0u16; u16_len];
        let q2 = unsafe {
            RegQueryValueExW(
                hkey,
                ptr::null(),
                ptr::null_mut(),
                &mut value_type,
                buf.as_mut_ptr() as *mut u8,
                &mut byte_len,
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

    fn target_dll_path() -> PathBuf {
        let program_data =
            std::env::var("ProgramData").unwrap_or_else(|_| "C:\\ProgramData".to_string());
        PathBuf::from(program_data)
            .join("Coherence")
            .join("coherence_vcam.dll")
    }

    fn ps_escape(s: &str) -> String {
        s.replace('\'', "''")
    }

    pub fn query_status() -> VcamStatus {
        let has_category = hklm_key_exists(CLSID_CATEGORY_INSTANCE_KEY)
            || hklm_key_exists(CLSID_CATEGORY_GUID_KEY);
        let inproc_path = hklm_read_default_string(CLSID_INPROC_KEY);
        let expected_path = target_dll_path();

        let (registered, needs_update, message) = match (&inproc_path, has_category) {
            (Some(reg_path), true) if Path::new(reg_path).exists() => {
                let bytes_match = std::fs::read(reg_path)
                    .map(|existing| existing == VCAM_DLL_BYTES)
                    .unwrap_or(false);
                let path_matches = Path::new(reg_path)
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&expected_path.to_string_lossy());
                if bytes_match && path_matches {
                    (
                        true,
                        false,
                        "Coherence Camera is registered for Chrome, Meet, Zoom, Discord, and OBS."
                            .to_string(),
                    )
                } else {
                    (
                        true,
                        true,
                        "Coherence Camera is registered, and an updated build is available."
                            .to_string(),
                    )
                }
            }
            _ => (
                false,
                true,
                "Enable Coherence Camera so browsers and video apps can select it as a webcam."
                    .to_string(),
            ),
        };

        VcamStatus {
            supported: true,
            registered,
            needs_update,
            needs_browser_restart: false,
            device_name: "Coherence Camera".to_string(),
            dll_path: inproc_path,
            message,
        }
    }

    pub fn install() -> Result<VcamStatus, String> {
        let target_dll = target_dll_path();
        let target_dir = target_dll
            .parent()
            .ok_or_else(|| "Invalid virtual camera destination path".to_string())?;

        let temp_dir = std::env::temp_dir();
        let stage_dll = temp_dir.join("coherence_vcam_stage.dll");
        let script_path = temp_dir.join("coherence_install_vcam.ps1");
        let moved_marker = temp_dir.join("coherence_vcam_locked.flag");
        let _ = std::fs::remove_file(&moved_marker);

        std::fs::write(&stage_dll, VCAM_DLL_BYTES)
            .map_err(|e| format!("Failed to stage coherence_vcam.dll: {e}"))?;

        let script = format!(
            concat!(
                "$ErrorActionPreference = 'Stop'\r\n",
                "$dir = '{}'\r\n",
                "$dst = '{}'\r\n",
                "$src = '{}'\r\n",
                "$marker = '{}'\r\n",
                "New-Item -ItemType Directory -Force -Path $dir | Out-Null\r\n",
                "if (Test-Path -LiteralPath $dst) {{\r\n",
                "    try {{\r\n",
                "        Copy-Item -LiteralPath $src -Destination $dst -Force\r\n",
                "    }} catch {{\r\n",
                "        $old = \"$dst.old\"\r\n",
                "        if (Test-Path -LiteralPath $old) {{ Remove-Item -LiteralPath $old -Force -ErrorAction SilentlyContinue }}\r\n",
                "        Move-Item -LiteralPath $dst -Destination $old -Force\r\n",
                "        Copy-Item -LiteralPath $src -Destination $dst -Force\r\n",
                "        '1' | Set-Content -LiteralPath $marker -Encoding Ascii\r\n",
                "    }}\r\n",
                "}} else {{\r\n",
                "    Copy-Item -LiteralPath $src -Destination $dst -Force\r\n",
                "}}\r\n",
                "$p = Start-Process -FilePath \"$env:SystemRoot\\System32\\regsvr32.exe\" -ArgumentList @('/s', $dst) -Wait -PassThru -NoNewWindow\r\n",
                "if ($p.ExitCode -ne 0) {{ throw \"regsvr32 failed with exit code $($p.ExitCode)\" }}\r\n"
            ),
            ps_escape(&target_dir.to_string_lossy()),
            ps_escape(&target_dll.to_string_lossy()),
            ps_escape(&stage_dll.to_string_lossy()),
            ps_escape(&moved_marker.to_string_lossy()),
        );

        std::fs::write(&script_path, script)
            .map_err(|e| format!("Failed to write virtual camera setup script: {e}"))?;

        let launcher = format!(
            "$p = Start-Process -FilePath 'powershell.exe' -Verb RunAs -Wait -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile','-ExecutionPolicy','Bypass','-File','{}'); exit $p.ExitCode",
            ps_escape(&script_path.to_string_lossy()),
        );

        let output = Command::new("powershell.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &launcher])
            .output()
            .map_err(|e| format!("Failed to launch UAC prompt: {e}"));

        let was_locked = moved_marker.exists();
        let _ = std::fs::remove_file(&stage_dll);
        let _ = std::fs::remove_file(&script_path);
        let _ = std::fs::remove_file(&moved_marker);

        let output = output?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(if stderr.is_empty() {
                "Virtual camera installation was cancelled or did not complete.".to_string()
            } else {
                format!("Virtual camera registration failed: {stderr}")
            });
        }

        let mut status = query_status();
        if !status.registered {
            return Err(
                "Registration completed without an HKLM DirectShow entry. Try running Coherence as administrator once."
                    .to_string(),
            );
        }
        if was_locked {
            status.needs_browser_restart = true;
            status.message = "Updated Coherence Camera. Restart Chrome/Meet so the browser loads the new driver.".to_string();
        }
        Ok(status)
    }

    pub fn uninstall() -> Result<VcamStatus, String> {
        let existing_path = hklm_read_default_string(CLSID_INPROC_KEY)
            .map(PathBuf::from)
            .unwrap_or_else(target_dll_path);

        let temp_dir = std::env::temp_dir();
        let script_path = temp_dir.join("coherence_uninstall_vcam.ps1");
        let script = format!(
            concat!(
                "$ErrorActionPreference = 'Stop'\r\n",
                "$dst = '{}'\r\n",
                "if (Test-Path -LiteralPath $dst) {{\r\n",
                "    $p = Start-Process -FilePath \"$env:SystemRoot\\System32\\regsvr32.exe\" -ArgumentList @('/s', '/u', $dst) -Wait -PassThru -NoNewWindow\r\n",
                "    if ($p.ExitCode -ne 0) {{ throw \"regsvr32 /u failed with exit code $($p.ExitCode)\" }}\r\n",
                "    Remove-Item -LiteralPath $dst -Force -ErrorAction SilentlyContinue\r\n",
                "}}\r\n"
            ),
            ps_escape(&existing_path.to_string_lossy()),
        );

        std::fs::write(&script_path, script)
            .map_err(|e| format!("Failed to write uninstall script: {e}"))?;

        let launcher = format!(
            "$p = Start-Process -FilePath 'powershell.exe' -Verb RunAs -Wait -PassThru -WindowStyle Hidden -ArgumentList @('-NoProfile','-ExecutionPolicy','Bypass','-File','{}'); exit $p.ExitCode",
            ps_escape(&script_path.to_string_lossy()),
        );

        let output = Command::new("powershell.exe")
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &launcher])
            .output()
            .map_err(|e| format!("Failed to launch UAC prompt: {e}"));

        let _ = std::fs::remove_file(&script_path);
        let output = output?;
        if !output.status.success() {
            return Err("Virtual camera removal was cancelled or failed.".to_string());
        }
        Ok(query_status())
    }
}

#[cfg(not(windows))]
mod platform {
    use super::VcamStatus;

    pub fn query_status() -> VcamStatus {
        VcamStatus {
            supported: false,
            registered: false,
            needs_update: false,
            needs_browser_restart: false,
            device_name: "Coherence Camera".to_string(),
            dll_path: None,
            message: "Windows virtual camera driver is only supported on Windows.".to_string(),
        }
    }

    pub fn install() -> Result<VcamStatus, String> {
        Err("Windows virtual camera is only supported on Windows.".to_string())
    }

    pub fn uninstall() -> Result<VcamStatus, String> {
        Err("Windows virtual camera is only supported on Windows.".to_string())
    }
}

pub use platform::{install, query_status, uninstall};
