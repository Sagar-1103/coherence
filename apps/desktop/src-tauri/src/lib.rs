use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coherence_core::adb::{list_usb_devices as adb_list_devices, remove_adb_forward, setup_adb_forward, AdbDevice};
use coherence_core::discovery::{discover_wifi_devices as core_discover_wifi, DiscoveredDevice};
use coherence_core::session::{connect_stream, SessionHandle};
use coherence_core::{ConnectionStatus, DecodedFrame, StreamStats, TransportMode, VideoSink};
use coherence_protocol::{ControlCommand, DEFAULT_PORT};
use serde::Serialize;
use tauri::ipc::Response;
use tauri::{AppHandle, Emitter, Manager, RunEvent, State};

#[derive(Clone, Serialize)]
struct DesktopStateEvent {
    status: ConnectionStatus,
    stats: StreamStats,
}

#[derive(Default)]
struct LatestPreviewSlot {
    seq: u64,
    frame: Option<DecodedFrame>,
}

struct ActiveSession {
    handle: SessionHandle,
    usb_forward_port: Option<u16>,
}

struct AppState {
    session: tokio::sync::Mutex<Option<ActiveSession>>,
    latest_frame: Arc<Mutex<LatestPreviewSlot>>,
    preview_enabled: Arc<AtomicBool>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            session: tokio::sync::Mutex::new(None),
            latest_frame: Arc::new(Mutex::new(LatestPreviewSlot::default())),
            preview_enabled: Arc::new(AtomicBool::new(true)),
        }
    }
}

struct PreviewSlotSink {
    slot: Arc<Mutex<LatestPreviewSlot>>,
}

impl VideoSink for PreviewSlotSink {
    fn on_frame(&self, frame: &DecodedFrame) {
        if let Ok(mut guard) = self.slot.lock() {
            guard.seq = guard.seq.wrapping_add(1);
            guard.frame = Some(frame.clone());
        }
    }

    fn on_disconnected(&self) {
        if let Ok(mut guard) = self.slot.lock() {
            guard.seq = guard.seq.wrapping_add(1);
            guard.frame = None;
        }
    }
}

async fn stop_active_session(state: &AppState) {
    let mut guard = state.session.lock().await;
    if let Some(active) = guard.take() {
        active.handle.stop();
        if let Some(port) = active.usb_forward_port {
            remove_adb_forward(port).await;
        }
    }
    if let Ok(mut slot) = state.latest_frame.lock() {
        slot.seq = slot.seq.wrapping_add(1);
        slot.frame = None;
    }
}

fn spawn_state_emitter(app: AppHandle, handle: &SessionHandle) {
    let mut stats_rx = handle.stats_rx.clone();
    let mut status_rx = handle.status_rx.clone();
    tauri::async_runtime::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(250));
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                res = status_rx.changed() => {
                    if res.is_err() { break; }
                }
                res = stats_rx.changed() => {
                    if res.is_err() { break; }
                }
            }
            let status = status_rx.borrow().clone();
            let stats = stats_rx.borrow().clone();
            let is_idle = matches!(status, ConnectionStatus::Idle);
            let _ = app.emit("coherence://state", DesktopStateEvent { status, stats });
            if is_idle {
                break;
            }
        }
    });
}

#[tauri::command]
async fn list_usb_devices() -> Result<Vec<AdbDevice>, String> {
    adb_list_devices().await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn discover_wifi_devices() -> Result<Vec<DiscoveredDevice>, String> {
    core_discover_wifi(Duration::from_millis(750))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn connect_usb(
    app: AppHandle,
    state: State<'_, AppState>,
    serial: Option<String>,
) -> Result<(), String> {
    stop_active_session(&state).await;

    let local_port = DEFAULT_PORT;
    setup_adb_forward(serial.as_deref(), local_port, DEFAULT_PORT)
        .await
        .map_err(|e| e.to_string())?;

    let sink: Arc<dyn VideoSink> = Arc::new(PreviewSlotSink {
        slot: Arc::clone(&state.latest_frame),
    });

    let addr = format!("127.0.0.1:{local_port}");
    match connect_stream(addr, TransportMode::Usb, None, vec![sink]).await {
        Ok(handle) => {
            spawn_state_emitter(app, &handle);
            let mut guard = state.session.lock().await;
            *guard = Some(ActiveSession {
                handle,
                usb_forward_port: Some(local_port),
            });
            Ok(())
        }
        Err(e) => {
            remove_adb_forward(local_port).await;
            Err(e.to_string())
        }
    }
}

#[tauri::command]
async fn connect_wifi(
    app: AppHandle,
    state: State<'_, AppState>,
    address: String,
) -> Result<(), String> {
    stop_active_session(&state).await;

    let trimmed = address.trim();
    if trimmed.is_empty() {
        return Err("Enter the phone IP address (e.g. 192.168.1.42)".into());
    }
    let addr = if trimmed.contains(':') {
        trimmed.to_string()
    } else {
        format!("{trimmed}:{DEFAULT_PORT}")
    };

    let sink: Arc<dyn VideoSink> = Arc::new(PreviewSlotSink {
        slot: Arc::clone(&state.latest_frame),
    });

    let handle = connect_stream(addr, TransportMode::Wifi, None, vec![sink])
        .await
        .map_err(|e| e.to_string())?;

    spawn_state_emitter(app, &handle);
    let mut guard = state.session.lock().await;
    *guard = Some(ActiveSession {
        handle,
        usb_forward_port: None,
    });
    Ok(())
}

#[tauri::command]
async fn disconnect(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    stop_active_session(&state).await;
    let _ = app.emit(
        "coherence://state",
        DesktopStateEvent {
            status: ConnectionStatus::Idle,
            stats: StreamStats::default(),
        },
    );
    Ok(())
}

#[tauri::command]
async fn send_control(state: State<'_, AppState>, cmd: ControlCommand) -> Result<(), String> {
    let guard = state.session.lock().await;
    let Some(active) = guard.as_ref() else {
        return Err("No active stream session".into());
    };
    active
        .handle
        .send_command(cmd)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn set_preview_enabled(state: State<'_, AppState>, enabled: bool) {
    state.preview_enabled.store(enabled, Ordering::Relaxed);
}

/// Pull-based preview frame endpoint: returns
/// `[width: u32_le, height: u32_le, seq: u64_le, rotation: u16_le, reserved: u16_le, ...i420]`
/// when a newer frame is available, or empty bytes if unchanged/paused. Prevents IPC queue lag.
#[tauri::command]
fn pull_preview_frame(state: State<'_, AppState>, after_seq: u64) -> Response {
    if !state.preview_enabled.load(Ordering::Relaxed) {
        return Response::new(Vec::new());
    }

    let (seq, frame_opt) = {
        let Ok(guard) = state.latest_frame.lock() else {
            return Response::new(Vec::new());
        };
        if guard.seq == after_seq {
            return Response::new(Vec::new());
        }
        (guard.seq, guard.frame.clone())
    };

    let Some(frame) = frame_opt else {
        return Response::new(Vec::new());
    };

    let mut packet = Vec::with_capacity(20 + frame.i420.len());
    packet.extend_from_slice(&frame.width.to_le_bytes());
    packet.extend_from_slice(&frame.height.to_le_bytes());
    packet.extend_from_slice(&seq.to_le_bytes());
    packet.extend_from_slice(&frame.rotation.to_le_bytes());
    packet.extend_from_slice(&0u16.to_le_bytes());
    packet.extend_from_slice(&frame.i420);
    Response::new(packet)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            list_usb_devices,
            discover_wifi_devices,
            connect_usb,
            connect_wifi,
            disconnect,
            send_control,
            set_preview_enabled,
            pull_preview_frame,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(|app_handle, event| {
        if let RunEvent::Exit = event {
            let state = app_handle.state::<AppState>();
            tauri::async_runtime::block_on(stop_active_session(&state));
        }
    });
}
