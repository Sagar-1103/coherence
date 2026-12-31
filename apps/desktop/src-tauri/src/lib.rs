use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coherence_core::adb::{list_usb_devices as adb_list_devices, remove_adb_forward, setup_adb_forward, AdbDevice};
use coherence_core::discovery::{discover_wifi_devices as core_discover_wifi, DiscoveredDevice};
use coherence_core::session::{connect_stream, SessionHandle};
use coherence_core::vcam::VcamSink;
use coherence_core::{ConnectionStatus, DecodedFrame, StreamStats, TransportMode, VideoSink};
use coherence_protocol::{ControlCommand, DEFAULT_PORT};
use serde::Serialize;

mod vcam_admin;
use vcam_admin::VcamStatus;
use tauri::ipc::Response;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, RunEvent, State, WindowEvent};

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

#[derive(Clone, Copy)]
struct LastStreamPreset {
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
}

impl Default for LastStreamPreset {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 720,
            fps: 30,
            bitrate_bps: 2_500_000,
        }
    }
}

struct TrayControls {
    stream_item: MenuItem<tauri::Wry>,
    switch_item: MenuItem<tauri::Wry>,
    disconnect_item: MenuItem<tauri::Wry>,
}

struct AppState {
    session: tokio::sync::Mutex<Option<ActiveSession>>,
    latest_frame: Arc<Mutex<LatestPreviewSlot>>,
    vcam_mirror: Arc<AtomicBool>,
    vcam: Arc<VcamSink>,
    preview_enabled: Arc<AtomicBool>,
    window_visible: Arc<AtomicBool>,
    last_preset: Mutex<LastStreamPreset>,
    tray_controls: Mutex<Option<TrayControls>>,
}

impl Default for AppState {
    fn default() -> Self {
        let vcam_mirror = Arc::new(AtomicBool::new(false));
        let vcam = Arc::new(VcamSink::new(Arc::clone(&vcam_mirror)));
        Self {
            session: tokio::sync::Mutex::new(None),
            latest_frame: Arc::new(Mutex::new(LatestPreviewSlot::default())),
            vcam_mirror,
            vcam,
            preview_enabled: Arc::new(AtomicBool::new(true)),
            window_visible: Arc::new(AtomicBool::new(true)),
            last_preset: Mutex::new(LastStreamPreset::default()),
            tray_controls: Mutex::new(None),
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

fn update_tray_ui(app: &AppHandle, status: &ConnectionStatus, stats: &StreamStats) {
    let state = app.state::<AppState>();
    let connected = matches!(status, ConnectionStatus::Connected);
    let active_or_reconnecting = matches!(
        status,
        ConnectionStatus::Connected | ConnectionStatus::Reconnecting | ConnectionStatus::Connecting
    );

    if let Ok(guard) = state.tray_controls.lock() {
        if let Some(controls) = guard.as_ref() {
            let _ = controls.stream_item.set_text(if stats.streaming {
                "Stop Stream"
            } else {
                "Start Stream"
            });
            let _ = controls.stream_item.set_enabled(connected);
            let _ = controls.switch_item.set_enabled(connected);
            let _ = controls.disconnect_item.set_enabled(active_or_reconnecting);
        }
    }

    if let Some(tray) = app.tray_by_id("coherence-tray") {
        let device = stats.device_name.as_deref().unwrap_or("Phone");
        let tooltip = match status {
            ConnectionStatus::Connected if stats.streaming => {
                format!(
                    "Coherence — {} · {}×{} · Live",
                    device, stats.width, stats.height
                )
            }
            ConnectionStatus::Connected => format!("Coherence — {} · Connected", device),
            ConnectionStatus::Reconnecting => format!("Coherence — {} · Reconnecting…", device),
            _ => "Coherence — Background Camera".to_string(),
        };
        let _ = tray.set_tooltip(Some(&tooltip));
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
    state.vcam_mirror.store(false, Ordering::Relaxed);
    state.vcam.on_disconnected();
    if let Ok(mut slot) = state.latest_frame.lock() {
        slot.seq = slot.seq.wrapping_add(1);
        slot.frame = None;
    }
}

fn spawn_state_emitter(app: AppHandle, handle: &SessionHandle, vcam_mirror: Arc<AtomicBool>) {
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
            vcam_mirror.store(stats.mirror, Ordering::Relaxed);
            update_tray_ui(&app, &status, &stats);
            let is_terminal = matches!(status, ConnectionStatus::Idle | ConnectionStatus::Error(_));
            let _ = app.emit("coherence://state", DesktopStateEvent { status, stats });
            if is_terminal {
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

    let preview_sink: Arc<dyn VideoSink> = Arc::new(PreviewSlotSink {
        slot: Arc::clone(&state.latest_frame),
    });
    let vcam_sink: Arc<dyn VideoSink> = Arc::clone(&state.vcam) as Arc<dyn VideoSink>;
    let sinks = vec![preview_sink, vcam_sink];

    let addr = format!("127.0.0.1:{local_port}");
    let connect_res = match connect_stream(addr.clone(), TransportMode::Usb, None, sinks.clone()).await {
        Ok(handle) => Ok(handle),
        Err(_) => {
            tokio::time::sleep(Duration::from_millis(200)).await;
            connect_stream(addr, TransportMode::Usb, None, sinks).await
        }
    };
    match connect_res {
        Ok(handle) => {
            spawn_state_emitter(app, &handle, Arc::clone(&state.vcam_mirror));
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
    token: Option<String>,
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

    let clean_token = token
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());

    let preview_sink: Arc<dyn VideoSink> = Arc::new(PreviewSlotSink {
        slot: Arc::clone(&state.latest_frame),
    });
    let vcam_sink: Arc<dyn VideoSink> = Arc::clone(&state.vcam) as Arc<dyn VideoSink>;

    let handle = connect_stream(addr, TransportMode::Wifi, clean_token, vec![preview_sink, vcam_sink])
        .await
        .map_err(|e| e.to_string())?;

    spawn_state_emitter(app, &handle, Arc::clone(&state.vcam_mirror));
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
    let idle = ConnectionStatus::Idle;
    let empty_stats = StreamStats::default();
    update_tray_ui(&app, &idle, &empty_stats);
    let _ = app.emit(
        "coherence://state",
        DesktopStateEvent {
            status: idle,
            stats: empty_stats,
        },
    );
    Ok(())
}

#[tauri::command]
async fn send_control(state: State<'_, AppState>, cmd: ControlCommand) -> Result<(), String> {
    match &cmd {
        ControlCommand::SetMirror { enabled } => {
            state.vcam_mirror.store(*enabled, Ordering::Relaxed);
        }
        ControlCommand::StartStream {
            width,
            height,
            fps,
            bitrate_bps,
        }
        | ControlCommand::SetQuality {
            width,
            height,
            fps,
            bitrate_bps,
        } => {
            if let Ok(mut preset) = state.last_preset.lock() {
                *preset = LastStreamPreset {
                    width: *width,
                    height: *height,
                    fps: *fps,
                    bitrate_bps: *bitrate_bps,
                };
            }
        }
        _ => {}
    }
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
fn get_vcam_status() -> VcamStatus {
    vcam_admin::query_status()
}

#[tauri::command]
async fn install_vcam() -> Result<VcamStatus, String> {
    tokio::task::spawn_blocking(vcam_admin::install)
        .await
        .map_err(|e| format!("Virtual camera task failed: {e}"))?
}

#[tauri::command]
async fn uninstall_vcam() -> Result<VcamStatus, String> {
    tokio::task::spawn_blocking(vcam_admin::uninstall)
        .await
        .map_err(|e| format!("Virtual camera task failed: {e}"))?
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
    if !state.preview_enabled.load(Ordering::Relaxed)
        || !state.window_visible.load(Ordering::Relaxed)
    {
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

fn show_main_window(app: &AppHandle) {
    let state = app.state::<AppState>();
    state.window_visible.store(true, Ordering::Relaxed);
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(AppState::default())
        .setup(|app| {
            let show_item = MenuItem::with_id(app, "show", "Open Coherence", true, None::<&str>)?;
            let stream_item = MenuItem::with_id(app, "stream", "Start Stream", false, None::<&str>)?;
            let switch_item = MenuItem::with_id(app, "switch", "Switch Camera", false, None::<&str>)?;
            let disconnect_item = MenuItem::with_id(app, "disconnect", "Disconnect", false, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit Coherence", true, None::<&str>)?;
            let sep1 = PredefinedMenuItem::separator(app)?;
            let sep2 = PredefinedMenuItem::separator(app)?;
            let menu = Menu::with_items(
                app,
                &[
                    &show_item,
                    &sep1,
                    &stream_item,
                    &switch_item,
                    &disconnect_item,
                    &sep2,
                    &quit_item,
                ],
            )?;

            if let Ok(mut guard) = app.state::<AppState>().tray_controls.lock() {
                *guard = Some(TrayControls {
                    stream_item: stream_item.clone(),
                    switch_item: switch_item.clone(),
                    disconnect_item: disconnect_item.clone(),
                });
            }

            let mut tray_builder = TrayIconBuilder::with_id("coherence-tray")
                .tooltip("Coherence — Background Camera")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => show_main_window(app),
                    "stream" => {
                        let app_handle = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let state = app_handle.state::<AppState>();
                            let preset = state
                                .last_preset
                                .lock()
                                .map(|g| *g)
                                .unwrap_or_default();
                            let guard = state.session.lock().await;
                            if let Some(active) = guard.as_ref() {
                                let streaming = active.handle.stats_rx.borrow().streaming;
                                let cmd = if streaming {
                                    ControlCommand::StopStream
                                } else {
                                    ControlCommand::StartStream {
                                        width: preset.width,
                                        height: preset.height,
                                        fps: preset.fps,
                                        bitrate_bps: preset.bitrate_bps,
                                    }
                                };
                                let _ = active.handle.send_command(cmd).await;
                            }
                        });
                    }
                    "switch" => {
                        let app_handle = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let state = app_handle.state::<AppState>();
                            let guard = state.session.lock().await;
                            if let Some(active) = guard.as_ref() {
                                let _ = active
                                    .handle
                                    .send_command(ControlCommand::SwitchCamera { facing: None })
                                    .await;
                            }
                        });
                    }
                    "disconnect" => {
                        let app_handle = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let state = app_handle.state::<AppState>();
                            stop_active_session(&state).await;
                            let idle = ConnectionStatus::Idle;
                            let empty_stats = StreamStats::default();
                            update_tray_ui(&app_handle, &idle, &empty_stats);
                            let _ = app_handle.emit(
                                "coherence://state",
                                DesktopStateEvent {
                                    status: idle,
                                    stats: empty_stats,
                                },
                            );
                        });
                    }
                    "quit" => {
                        let app_handle = app.clone();
                        tauri::async_runtime::spawn(async move {
                            let state = app_handle.state::<AppState>();
                            stop_active_session(&state).await;
                            app_handle.exit(0);
                        });
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                });

            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }
            tray_builder.build(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let state = window.state::<AppState>();
                state.window_visible.store(false, Ordering::Relaxed);
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            list_usb_devices,
            discover_wifi_devices,
            connect_usb,
            connect_wifi,
            disconnect,
            send_control,
            set_preview_enabled,
            pull_preview_frame,
            get_vcam_status,
            install_vcam,
            uninstall_vcam,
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
