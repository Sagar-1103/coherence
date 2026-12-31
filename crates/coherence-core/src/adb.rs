use std::path::PathBuf;
use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::CoreError;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AdbDevice {
    pub serial: String,
    pub state: String,
    pub model: Option<String>,
}

/// Locates `adb` on PATH or in the standard Windows Android SDK platform-tools directory.
pub fn find_adb_binary() -> PathBuf {
    if cfg!(windows) {
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            let candidate = PathBuf::from(local_app_data)
                .join("Android")
                .join("Sdk")
                .join("platform-tools")
                .join("adb.exe");
            if candidate.exists() {
                return candidate;
            }
        }
        if let Ok(sdk) = std::env::var("ANDROID_HOME").or_else(|_| std::env::var("ANDROID_SDK_ROOT")) {
            let candidate = PathBuf::from(sdk).join("platform-tools").join("adb.exe");
            if candidate.exists() {
                return candidate;
            }
        }
        PathBuf::from("adb.exe")
    } else {
        PathBuf::from("adb")
    }
}

fn adb_cmd() -> Command {
    let mut cmd = Command::new(find_adb_binary());
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Lists Android devices visible to `adb devices -l`.
pub async fn list_usb_devices() -> Result<Vec<AdbDevice>, CoreError> {
    let output = adb_cmd()
        .args(["devices", "-l"])
        .output()
        .await
        .map_err(|e| CoreError::Adb(format!("failed to invoke adb: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(CoreError::Adb(format!("adb devices failed: {stderr}")));
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut devices = Vec::new();
    for line in stdout.lines().skip(1) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(serial) = parts.next() else { continue };
        let Some(state) = parts.next() else { continue };
        let model = parts
            .find_map(|tok| tok.strip_prefix("model:"))
            .map(|m| m.replace('_', " "));
        devices.push(AdbDevice {
            serial: serial.to_string(),
            state: state.to_string(),
            model,
        });
    }
    Ok(devices)
}

/// Validates an ADB device serial (`adb -s <serial>`) against option injection and invalid characters.
pub fn validate_adb_serial(serial: &str) -> Result<&str, CoreError> {
    let trimmed = serial.trim();
    if trimmed.is_empty() || trimmed.len() > 128 || trimmed.starts_with('-') {
        return Err(CoreError::Adb("invalid adb device serial".to_string()));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        return Err(CoreError::Adb("invalid adb device serial characters".to_string()));
    }
    Ok(trimmed)
}

/// Sets up `adb forward tcp:<local_port> tcp:<remote_port>`.
pub async fn setup_adb_forward(
    serial: Option<&str>,
    local_port: u16,
    remote_port: u16,
) -> Result<(), CoreError> {
    let mut cmd = adb_cmd();
    if let Some(s) = serial {
        let valid = validate_adb_serial(s)?;
        cmd.args(["-s", valid]);
    }
    let output = cmd
        .args([
            "forward",
            &format!("tcp:{local_port}"),
            &format!("tcp:{remote_port}"),
        ])
        .output()
        .await
        .map_err(|e| CoreError::Adb(format!("failed to invoke adb forward: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(CoreError::Adb(format!("adb forward failed: {stderr}")));
    }
    Ok(())
}

/// Removes an active `adb forward` mapping for `local_port`.
pub async fn remove_adb_forward(local_port: u16) {
    let _ = adb_cmd()
        .args(["forward", "--remove", &format!("tcp:{local_port}")])
        .output()
        .await;
}

#[cfg(test)]
mod tests {
    use super::validate_adb_serial;

    #[test]
    fn adb_serial_validation_accepts_hardware_and_network_serials() {
        assert_eq!(validate_adb_serial("R5CT123456A").unwrap(), "R5CT123456A");
        assert_eq!(validate_adb_serial("emulator-5554").unwrap(), "emulator-5554");
        assert_eq!(validate_adb_serial("192.168.1.50:5555").unwrap(), "192.168.1.50:5555");
    }

    #[test]
    fn adb_serial_validation_rejects_option_injection_and_metachars() {
        assert!(validate_adb_serial("").is_err());
        assert!(validate_adb_serial("-H192.168.1.2").is_err());
        assert!(validate_adb_serial("abc;calc.exe").is_err());
        assert!(validate_adb_serial("abc def").is_err());
        assert!(validate_adb_serial(&"a".repeat(129)).is_err());
    }
}
