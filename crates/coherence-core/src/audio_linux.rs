use std::ffi::CString;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::process::Command;

use crate::audio::AudioOutputDevice;

const FIFO_PATH: &str = "/tmp/coherence-mic.pcm";
const O_NONBLOCK: i32 = 0o4000;

unsafe extern "C" {
    fn mkfifo(pathname: *const i8, mode: u32) -> i32;
}

pub fn list_linux_audio_outputs() -> Vec<AudioOutputDevice> {
    vec![AudioOutputDevice {
        id: "coherence_mic_pipewire".to_string(),
        name: "Coherence Microphone (PipeWire / PulseAudio)".to_string(),
        is_virtual: true,
        is_default: false,
    }]
}

pub struct LinuxAudioPipe {
    module_id: Option<String>,
    writer: Option<File>,
}

impl LinuxAudioPipe {
    pub fn open_or_create() -> Option<Self> {
        let fifo = PathBuf::from(FIFO_PATH);
        if !fifo.exists() {
            if let Ok(cpath) = CString::new(FIFO_PATH) {
                unsafe {
                    mkfifo(cpath.as_ptr(), 0o600);
                }
            }
        }

        // Load PulseAudio/PipeWire user-space pipe source with zero root privileges.
        let prop_arg = "source_properties=device.description=Coherence_Microphone";
        let file_arg = format!("file={FIFO_PATH}");
        let module_id = Command::new("pactl")
            .args([
                "load-module",
                "module-pipe-source",
                "source_name=coherence_mic",
                &file_arg,
                "format=s16le",
                "rate=48000",
                "channels=1",
                prop_arg,
            ])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty());

        Some(Self {
            module_id,
            writer: None,
        })
    }

    pub fn push_samples(&mut self, samples: &[i16]) {
        if samples.is_empty() {
            return;
        }
        if self.writer.is_none() {
            self.writer = OpenOptions::new()
                .write(true)
                .custom_flags(O_NONBLOCK)
                .open(FIFO_PATH)
                .ok();
        }
        let Some(file) = self.writer.as_mut() else {
            return;
        };
        let bytes = unsafe {
            std::slice::from_raw_parts(samples.as_ptr() as *const u8, samples.len() * 2)
        };
        if let Err(err) = file.write_all(bytes) {
            // Broken pipe / no active consumer yet: reopen lazily on next packet.
            if err.kind() != std::io::ErrorKind::WouldBlock {
                self.writer = None;
            }
        }
    }

    pub fn set_inactive(&mut self) {
        self.writer = None;
    }
}

impl Drop for LinuxAudioPipe {
    fn drop(&mut self) {
        self.writer = None;
        if let Some(id) = self.module_id.take() {
            let _ = Command::new("pactl").args(["unload-module", &id]).output();
        }
    }
}
