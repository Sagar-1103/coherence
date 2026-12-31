import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { CoherenceLogo } from "./components/CoherenceLogo";
import { VideoPreview } from "./components/VideoPreview";
import { WifiRadar, type DiscoveredDevice } from "./components/WifiRadar";
import {
  BoltIcon,
  EyeIcon,
  EyeOffIcon,
  FlipCameraIcon,
  FocusIcon,
  MirrorIcon,
  RefreshIcon,
  RotateIcon,
  SlidersIcon,
  TorchIcon,
  UsbIcon,
  WifiIcon,
} from "./components/Icons";
import "./App.css";

interface AdbDevice {
  serial: string;
  state: string;
  model: string | null;
}

type ConnectionStatus =
  | "idle"
  | "connecting"
  | "connected"
  | "reconnecting"
  | { error: string };

type ConnectTab = "usb" | "wifi";
type QualityPreset = "smooth" | "balanced" | "smooth60" | "hd" | "hd_sharp";

const QUALITY_PRESETS: Record<
  QualityPreset,
  {
    name: string;
    label: string;
    spec: string;
    hint: string;
    width: number;
    height: number;
    fps: number;
    bitrate_bps: number;
  }
> = {
  smooth: {
    name: "720p Smooth",
    label: "720p30 · 2.5M",
    spec: "1280×720 · 30 fps · 2.5 Mbps",
    hint: "Lowest Wi-Fi bandwidth & latency",
    width: 1280,
    height: 720,
    fps: 30,
    bitrate_bps: 2_500_000,
  },
  balanced: {
    name: "720p Sharp",
    label: "720p30 · 4M",
    spec: "1280×720 · 30 fps · 4.0 Mbps",
    hint: "Balanced calls & cleaner edges",
    width: 1280,
    height: 720,
    fps: 30,
    bitrate_bps: 4_000_000,
  },
  smooth60: {
    name: "720p 60fps",
    label: "720p60 · 4.5M",
    spec: "1280×720 · 60 fps · 4.5 Mbps",
    hint: "Fluid motion for gestures & demos",
    width: 1280,
    height: 720,
    fps: 60,
    bitrate_bps: 4_500_000,
  },
  hd: {
    name: "1080p HD",
    label: "1080p30 · 6M",
    spec: "1920×1080 · 30 fps · 6.0 Mbps",
    hint: "Crisp Full HD meetings & OBS",
    width: 1920,
    height: 1080,
    fps: 30,
    bitrate_bps: 6_000_000,
  },
  hd_sharp: {
    name: "1080p Sharp",
    label: "1080p30 · 8.5M",
    spec: "1920×1080 · 30 fps · 8.5 Mbps",
    hint: "Max detail over USB or strong 5 GHz",
    width: 1920,
    height: 1080,
    fps: 30,
    bitrate_bps: 8_500_000,
  },
};

const QUALITY_ORDER: QualityPreset[] = [
  "smooth",
  "balanced",
  "smooth60",
  "hd",
  "hd_sharp",
];

function QualityPopover({
  value,
  onChange,
}: {
  value: QualityPreset;
  onChange: (next: QualityPreset) => void;
}) {
  const [open, setOpen] = useState(false);
  const wrapRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: MouseEvent) => {
      if (wrapRef.current && !wrapRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setOpen(false);
      }
    };
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  const activePreset = QUALITY_PRESETS[value];

  return (
    <div ref={wrapRef} className="quality-menu-wrap">
      <button
        type="button"
        className={`btn btn-soft quality-trigger ${open ? "open" : ""}`}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-label={`Stream quality preset: ${activePreset.name}`}
        onClick={() => setOpen((v) => !v)}
      >
        <span>{activePreset.label}</span>
        <svg
          className="quality-chevron"
          width={12}
          height={12}
          viewBox="0 0 24 24"
          fill="none"
          stroke="currentColor"
          strokeWidth="2.2"
          strokeLinecap="round"
          strokeLinejoin="round"
          aria-hidden="true"
        >
          <path d="m6 9 6 6 6-6" />
        </svg>
      </button>

      {open && (
        <div
          className="quality-popover"
          role="listbox"
          aria-label="Stream quality presets"
        >
          {QUALITY_ORDER.map((key) => {
            const item = QUALITY_PRESETS[key];
            const selected = key === value;
            return (
              <button
                key={key}
                type="button"
                role="option"
                aria-selected={selected}
                className={`quality-option ${selected ? "selected" : ""}`}
                onClick={() => {
                  onChange(key);
                  setOpen(false);
                }}
              >
                <div className="quality-option-top">
                  <span className="quality-option-name">{item.name}</span>
                  <span className="quality-option-spec">{item.spec}</span>
                </div>
                <span className="quality-option-hint">{item.hint}</span>
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}

const PREFS_STORAGE_KEY = "coherence.prefs.v1";

interface SavedPrefs {
  connectTab?: ConnectTab;
  wifiAddress?: string;
  quality?: QualityPreset;
}

function loadSavedPrefs(): SavedPrefs {
  if (typeof window === "undefined") return {};
  try {
    const raw = window.localStorage.getItem(PREFS_STORAGE_KEY);
    if (!raw) return {};
    return JSON.parse(raw) as SavedPrefs;
  } catch {
    return {};
  }
}

interface StreamStats {
  device_name: string | null;
  transport: "usb" | "wifi" | null;
  streaming: boolean;
  width: number;
  height: number;
  fps: number;
  bitrate_kbps: number;
  rtt_ms: number | null;
  battery_percent: number | null;
  charging: boolean | null;
  thermal_warning: boolean;
  active_lens: string | null;
  mirror: boolean;
  rotation_offset: number;
  zoom_ratio: number;
  max_zoom: number;
  exposure_ev: number;
  exposure_min: number;
  exposure_max: number;
  orientation_lock: "auto" | "portrait" | "landscape";
  color_space: string;
}

interface DesktopStateEvent {
  status: ConnectionStatus;
  stats: StreamStats;
}

interface VcamStatus {
  supported: boolean;
  registered: boolean;
  needs_update: boolean;
  needs_browser_restart: boolean;
  device_name: string;
  dll_path: string | null;
  message: string;
}

function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

function App() {
  const initialPrefsRef = useRef<SavedPrefs | null>(null);
  if (initialPrefsRef.current === null) {
    initialPrefsRef.current = loadSavedPrefs();
  }
  const initialPrefs = initialPrefsRef.current;

  const [status, setStatus] = useState<ConnectionStatus>("idle");
  const [stats, setStats] = useState<StreamStats>({
    device_name: null,
    transport: null,
    streaming: false,
    width: 0,
    height: 0,
    fps: 0,
    bitrate_kbps: 0,
    rtt_ms: null,
    battery_percent: null,
    charging: null,
    thermal_warning: false,
    active_lens: null,
    mirror: false,
    rotation_offset: 0,
    zoom_ratio: 1,
    max_zoom: 1,
    exposure_ev: 0,
    exposure_min: 0,
    exposure_max: 0,
    orientation_lock: "auto",
    color_space: "bt709",
  });
  const [connectTab, setConnectTab] = useState<ConnectTab>(initialPrefs.connectTab ?? "usb");
  const [usbDevices, setUsbDevices] = useState<AdbDevice[]>([]);
  const [wifiDevices, setWifiDevices] = useState<DiscoveredDevice[]>([]);
  const [wifiAddress, setWifiAddress] = useState(initialPrefs.wifiAddress ?? "");
  const [wifiPin, setWifiPin] = useState("");
  const [actionError, setActionError] = useState<string | null>(null);
  const [torchOn, setTorchOn] = useState(false);
  const [previewVisible, setPreviewVisible] = useState(true);
  const [tuneOpen, setTuneOpen] = useState(false);
  const [scanningUsb, setScanningUsb] = useState(false);
  const [scanningWifi, setScanningWifi] = useState(false);
  const [sweepActive, setSweepActive] = useState(false);
  const [connectingWifiAddress, setConnectingWifiAddress] = useState<string | null>(null);
  const [quality, setQuality] = useState<QualityPreset>(
    initialPrefs.quality && initialPrefs.quality in QUALITY_PRESETS
      ? initialPrefs.quality
      : "smooth"
  );
  const [mirror, setMirror] = useState(false);
  const [vcamStatus, setVcamStatus] = useState<VcamStatus | null>(null);
  const [vcamBusy, setVcamBusy] = useState(false);
  const [vcamNotice, setVcamNotice] = useState<string | null>(null);
  const wifiScanInFlightRef = useRef(false);
  const wifiAddressEditedRef = useRef(Boolean(initialPrefs.wifiAddress));

  const isConnected = status === "connected";
  const isReconnecting = status === "reconnecting";
  const isConnecting = status === "connecting";
  const isStreaming = isConnected && stats.streaming;
  const showWifiRadar = !isConnected && !isReconnecting && !isStreaming && connectTab === "wifi";

  useEffect(() => {
    if (typeof window === "undefined") return;
    try {
      const payload: SavedPrefs = { connectTab, wifiAddress, quality };
      window.localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify(payload));
    } catch {
      // Ignore storage quota / privacy mode errors.
    }
  }, [connectTab, wifiAddress, quality]);

  useEffect(() => {
    if (!isTauriRuntime()) return;

    const unlistenPromise = listen<DesktopStateEvent>("coherence://state", (event) => {
      setStatus(event.payload.status);
      setStats(event.payload.stats);
      setMirror(event.payload.stats.mirror);
      if (event.payload.status === "idle" || !event.payload.stats.streaming) {
        setTorchOn(false);
      }
    });

    const syncPreviewState = () => {
      void invoke("set_preview_enabled", {
        enabled: !document.hidden && previewVisible,
      });
    };
    document.addEventListener("visibilitychange", syncPreviewState);
    window.addEventListener("focus", syncPreviewState);

    void refreshUsb();
    void refreshVcamStatus();

    return () => {
      document.removeEventListener("visibilitychange", syncPreviewState);
      window.removeEventListener("focus", syncPreviewState);
      void unlistenPromise.then((unlisten) => unlisten());
    };
  }, [previewVisible]);

  useEffect(() => {
    if (!isTauriRuntime() || isConnected || connectTab !== "wifi") return;
    void scanWifiDevices();
  }, [connectTab, isConnected]);

  async function scanWifiDevices() {
    if (!isTauriRuntime() || wifiScanInFlightRef.current) return;
    wifiScanInFlightRef.current = true;
    setScanningWifi(true);
    setSweepActive(true);
    try {
      const devices = await invoke<DiscoveredDevice[]>("discover_wifi_devices");
      setWifiDevices(devices);
      if (devices.length > 0 && !wifiAddressEditedRef.current) {
        setWifiAddress(`${devices[0].ip}:${devices[0].port}`);
      }
    } catch {
      // Background sweeps fail silently; manual IP entry remains available.
    } finally {
      wifiScanInFlightRef.current = false;
      setScanningWifi(false);
      if (
        typeof window !== "undefined" &&
        window.matchMedia("(prefers-reduced-motion: reduce)").matches
      ) {
        setSweepActive(false);
      }
    }
  }

  async function refreshUsb() {
    if (!isTauriRuntime()) return;
    setActionError(null);
    setScanningUsb(true);
    try {
      const devices = await invoke<AdbDevice[]>("list_usb_devices");
      setUsbDevices(devices);
    } catch (e) {
      setActionError(String(e));
    } finally {
      setScanningUsb(false);
    }
  }

  async function handleConnectUsb(serial?: string) {
    if (!isTauriRuntime()) return;
    setActionError(null);
    setStatus("connecting");
    try {
      await invoke("connect_usb", {
        serial: serial ?? null,
      });
    } catch (e) {
      setStatus("idle");
      setActionError(String(e));
    }
  }

  async function connectToWifiAddress(targetAddress: string, explicitPin?: string) {
    if (!isTauriRuntime()) return;
    setActionError(null);
    const trimmed = targetAddress.trim();
    if (!trimmed) {
      setActionError("Select a phone on the radar or enter the IP address shown on Coherence Mobile.");
      return;
    }
    wifiAddressEditedRef.current = false;
    setWifiAddress(trimmed);
    setConnectingWifiAddress(trimmed);
    setStatus("connecting");
    try {
      const pinValue = (explicitPin ?? wifiPin).trim();
      await invoke("connect_wifi", {
        address: trimmed,
        token: pinValue.length > 0 ? pinValue : null,
      });
    } catch (e) {
      setStatus("idle");
      setActionError(String(e));
    } finally {
      setConnectingWifiAddress(null);
    }
  }

  async function handleConnectWifi(e: React.FormEvent) {
    e.preventDefault();
    await connectToWifiAddress(wifiAddress);
  }

  async function handleDisconnect() {
    if (!isTauriRuntime()) return;
    setActionError(null);
    setTorchOn(false);
    await invoke("disconnect");
  }

  async function handleStartStream() {
    if (!isTauriRuntime() || !isConnected) return;
    setActionError(null);
    const preset = QUALITY_PRESETS[quality];
    await invoke("send_control", {
      cmd: {
        cmd: "start_stream",
        width: preset.width,
        height: preset.height,
        fps: preset.fps,
        bitrate_bps: preset.bitrate_bps,
      },
    });
  }

  async function handleStopStream() {
    if (!isTauriRuntime() || !isConnected) return;
    setActionError(null);
    setTorchOn(false);
    await invoke("send_control", { cmd: { cmd: "stop_stream" } });
  }

  async function handleSwitchLens() {
    if (!isTauriRuntime() || !isConnected) return;
    setTorchOn(false);
    await invoke("send_control", { cmd: { cmd: "switch_camera", facing: null } });
  }

  async function handleToggleTorch() {
    if (!isTauriRuntime() || !isConnected) return;
    const next = !torchOn;
    setTorchOn(next);
    await invoke("send_control", { cmd: { cmd: "set_torch", enabled: next } });
  }

  async function handleToggleMirror() {
    const next = !mirror;
    setMirror(next);
    if (!isTauriRuntime() || !isConnected) return;
    await invoke("send_control", { cmd: { cmd: "set_mirror", enabled: next } });
  }

  async function handleRotateStep() {
    if (!isTauriRuntime() || !isConnected) return;
    const next = (stats.rotation_offset + 90) % 360;
    await invoke("send_control", { cmd: { cmd: "set_rotation", degrees: next } });
  }

  async function handleQualityChange(next: QualityPreset) {
    setQuality(next);
    if (!isTauriRuntime() || !isConnected) return;
    const preset = QUALITY_PRESETS[next];
    await invoke("send_control", {
      cmd: {
        cmd: "set_quality",
        width: preset.width,
        height: preset.height,
        fps: preset.fps,
        bitrate_bps: preset.bitrate_bps,
      },
    });
  }

  async function handleZoomChange(ratio: number) {
    if (!isTauriRuntime() || !isConnected) return;
    await invoke("send_control", { cmd: { cmd: "set_zoom", ratio } });
  }

  async function handleExposureChange(ev: number) {
    if (!isTauriRuntime() || !isConnected) return;
    await invoke("send_control", { cmd: { cmd: "set_exposure", ev } });
  }

  async function handleTriggerFocus() {
    if (!isTauriRuntime() || !isConnected) return;
    await invoke("send_control", { cmd: { cmd: "trigger_focus" } });
  }

  async function handleOrientationLock(mode: "auto" | "portrait" | "landscape") {
    if (!isTauriRuntime() || !isConnected) return;
    await invoke("send_control", { cmd: { cmd: "set_orientation_lock", mode } });
  }

  async function refreshVcamStatus() {
    if (!isTauriRuntime()) return;
    try {
      const next = await invoke<VcamStatus>("get_vcam_status");
      setVcamStatus(next);
    } catch {
      // Ignore outside Windows / older shells.
    }
  }

  async function handleInstallVcam() {
    if (!isTauriRuntime() || vcamBusy) return;
    setVcamBusy(true);
    setActionError(null);
    setVcamNotice(null);
    try {
      const next = await invoke<VcamStatus>("install_vcam");
      setVcamStatus(next);
      if (next.needs_browser_restart) {
        setVcamNotice(next.message);
      }
    } catch (e) {
      setActionError(String(e));
      void refreshVcamStatus();
    } finally {
      setVcamBusy(false);
    }
  }

  async function handleTogglePreview() {
    const next = !previewVisible;
    setPreviewVisible(next);
    if (isTauriRuntime()) {
      await invoke("set_preview_enabled", { enabled: next && !document.hidden });
    }
  }

  const readyUsb = usbDevices.find((d) => d.state === "device");
  const unauthorizedUsb = usbDevices.find((d) => d.state === "unauthorized");
  const selectedWifiDevice = wifiDevices.find(
    (d) => `${d.ip}:${d.port}` === wifiAddress.trim()
  );
  const errorText =
    actionError ??
    (typeof status === "object" && "error" in status ? status.error : null);
  const showPinInput = Boolean(
    selectedWifiDevice?.auth_required ||
      wifiPin.length > 0 ||
      (errorText && errorText.toLowerCase().includes("pin"))
  );

  return (
    <main className="workspace">
      <header className="topbar">
        <div className="brand">
          <CoherenceLogo size={22} />
          <h1 className="title">Coherence</h1>
        </div>

        <div className="topbar-right">
          {vcamStatus?.supported && (!vcamStatus.registered || vcamStatus.needs_update) && (
            <button
              type="button"
              className="btn topbar-vcam-btn"
              onClick={() => void handleInstallVcam()}
              disabled={vcamBusy}
              title={vcamStatus.message}
            >
              <span>
                {vcamBusy
                  ? "Updating…"
                  : vcamStatus.registered
                    ? "Update Virtual Camera"
                    : "Enable Virtual Camera"}
              </span>
            </button>
          )}
          {isStreaming && (
            <button
              type="button"
              className="quiet-action"
              onClick={() => void handleTogglePreview()}
              aria-pressed={!previewVisible}
            >
              {previewVisible ? <EyeOffIcon size={14} /> : <EyeIcon size={14} />}
              <span>{previewVisible ? "Hide preview" : "Show preview"}</span>
            </button>
          )}
          <span className="inline-status" aria-live="polite">
            <span
              className={`dot ${
                isStreaming || isConnected
                  ? "dot-live"
                  : isConnecting || isReconnecting
                    ? "dot-warn dot-pulse"
                    : "dot-idle"
              }`}
            />
            <span>
              {isReconnecting
                ? `${stats.device_name ?? "Phone"} · Reconnecting…`
                : isConnected
                  ? `${stats.device_name ?? "Phone"} · ${stats.transport?.toUpperCase() ?? "USB"} · ${isStreaming ? "Live" : "Connected"}`
                  : isConnecting
                    ? "Connecting…"
                    : "Not connected"}
            </span>
          </span>
        </div>
      </header>

      <section className="stage" aria-label="Camera viewfinder">
        <div className="preview-stage">
          <VideoPreview
            active={isStreaming && previewVisible}
            rotationOffset={0}
            mirror={mirror}
            colorSpace={stats.color_space}
            className={`preview-canvas ${isStreaming && previewVisible ? "visible" : "hidden"}`}
          />

          {isStreaming && (
            <div className="stage-osd" aria-live="off">
              <span className="dot dot-live" />
              {stats.width > 0 && (
                <>
                  <span>
                    {stats.width}×{stats.height}
                  </span>
                  <span className="hud-sep" aria-hidden="true">·</span>
                </>
              )}
              <span>{stats.fps.toFixed(1)} fps</span>
              <span className="hud-sep" aria-hidden="true">·</span>
              <span>{(stats.bitrate_kbps / 1000).toFixed(2)} Mbps</span>
              <span className="hud-sep" aria-hidden="true">·</span>
              <span>{stats.rtt_ms !== null ? `${stats.rtt_ms} ms` : "—"}</span>
              {stats.battery_percent !== null && (
                <>
                  <span className="hud-sep" aria-hidden="true">·</span>
                  <span className="hud-battery">
                    {stats.battery_percent}%
                    {stats.charging ? <BoltIcon size={11} /> : null}
                  </span>
                </>
              )}
              {stats.thermal_warning && (
                <>
                  <span className="hud-sep" aria-hidden="true">·</span>
                  <span>Warm</span>
                </>
              )}
            </div>
          )}

          {showWifiRadar ? (
            <WifiRadar
              devices={wifiDevices}
              scanning={scanningWifi}
              sweepActive={sweepActive}
              connectingAddress={connectingWifiAddress}
              onSweepCycleEnd={() => {
                if (!wifiScanInFlightRef.current) {
                  setSweepActive(false);
                }
              }}
              onSelectDevice={(device) =>
                void connectToWifiAddress(`${device.ip}:${device.port}`)
              }
            />
          ) : isReconnecting ? (
            <div className="stage-message">
              <div className="stage-connected-line">
                <span className="dot dot-warn dot-pulse" />
                <span>Connection interrupted</span>
              </div>
              <h2 className="stage-device-name">
                {stats.device_name ?? "Phone"}
              </h2>
              <p className="stage-sub">
                Reconnecting automatically — Coherence Camera holds your standby logo in the meantime.
              </p>
              <button
                type="button"
                className="btn stage-start-btn"
                onClick={() => void handleDisconnect()}
              >
                Cancel
              </button>
            </div>
          ) : !isConnected ? (
            <div className="stage-message">
              <p className="stage-title">
                {readyUsb
                  ? `${readyUsb.model ?? readyUsb.serial}`
                  : unauthorizedUsb
                    ? "USB permission needed"
                    : "No phone connected"}
              </p>
              <p className="stage-sub">
                {vcamNotice
                  ? vcamNotice
                  : vcamStatus?.supported && (!vcamStatus.registered || vcamStatus.needs_update)
                    ? vcamStatus.message
                    : readyUsb
                      ? "Ready to pair over USB. Click Connect USB below."
                      : unauthorizedUsb
                        ? "Accept the USB debugging prompt on your phone."
                        : "Plug in an Android phone with USB debugging enabled, or switch to Wi-Fi."}
              </p>
            </div>
          ) : isConnected && !isStreaming ? (
            <div className="stage-message">
              <div className="stage-connected-line">
                <span className="dot dot-live" />
                <span>
                  Connected via {stats.transport?.toUpperCase() ?? "USB"}
                  {stats.rtt_ms !== null ? ` · ${stats.rtt_ms} ms` : ""}
                  {stats.battery_percent !== null ? ` · ${stats.battery_percent}%` : ""}
                </span>
              </div>
              <h2 className="stage-device-name">
                {stats.device_name ?? "Phone"}
              </h2>
              <p className="stage-sub">
                {stats.active_lens === "front" ? "Front" : "Back"} camera · {QUALITY_PRESETS[quality].label}
              </p>
              <button
                type="button"
                className="btn stage-start-btn"
                onClick={() => void handleStartStream()}
              >
                Start Stream
              </button>
            </div>
          ) : (
            !previewVisible && (
              <div className="stage-message">
                <p className="stage-title">Preview paused</p>
                <p className="stage-sub">
                  Stream continues running while preview rendering is off.
                </p>
              </div>
            )
          )}
        </div>
      </section>

      <footer className="dock-wrap">
        {!isConnected && !isReconnecting ? (
          <div className="dock-card">
            <div className="segmented" role="tablist" aria-label="Connection transport">
              <button
                type="button"
                role="tab"
                aria-selected={connectTab === "usb"}
                className="seg-btn"
                onClick={() => {
                  setActionError(null);
                  setConnectTab("usb");
                }}
              >
                <UsbIcon size={14} />
                <span>USB</span>
              </button>
              <button
                type="button"
                role="tab"
                aria-selected={connectTab === "wifi"}
                className="seg-btn"
                onClick={() => {
                  setActionError(null);
                  setConnectTab("wifi");
                }}
              >
                <WifiIcon size={14} />
                <span>Wi-Fi</span>
              </button>

              <div
                aria-hidden="true"
                className="segmented-active-overlay"
                data-tab={connectTab}
              >
                <span className="seg-btn seg-btn-active">
                  <UsbIcon size={14} />
                  <span>USB</span>
                </span>
                <span className="seg-btn seg-btn-active">
                  <WifiIcon size={14} />
                  <span>Wi-Fi</span>
                </span>
              </div>
            </div>

            {connectTab === "usb" ? (
              <div key="usb" className="dock-action-row dock-panel-enter">
                <div className="device-readout">
                  <span className="device-label">
                    {readyUsb
                      ? `${readyUsb.model ?? readyUsb.serial} · Ready`
                      : unauthorizedUsb
                        ? "Approve USB debugging prompt on phone"
                        : "Connect Android phone via USB cable"}
                  </span>
                </div>
                <button
                  type="button"
                  className="btn btn-soft btn-circle"
                  onClick={() => void refreshUsb()}
                  disabled={scanningUsb}
                  aria-label="Scan USB devices"
                  title="Scan USB devices"
                >
                  <span className={scanningUsb ? "spin-icon" : ""}>
                    <RefreshIcon size={15} />
                  </span>
                </button>
                <button
                  type="button"
                  className="btn btn-primary"
                  disabled={isConnecting}
                  onClick={() => void handleConnectUsb(readyUsb?.serial)}
                >
                  {isConnecting ? "Connecting…" : "Connect USB"}
                </button>
              </div>
            ) : (
              <form
                key="wifi"
                className="dock-action-row dock-panel-enter"
                onSubmit={(e) => void handleConnectWifi(e)}
              >
                <div className="ip-input-wrap">
                  <input
                    id="wifi-address"
                    name="wifiAddress"
                    type="text"
                    className="ip-input"
                    value={wifiAddress}
                    onChange={(e) => {
                      const val = e.currentTarget.value;
                      wifiAddressEditedRef.current = val.trim().length > 0;
                      setActionError(null);
                      setWifiAddress(val);
                    }}
                    placeholder="192.168.1.42:47470"
                    aria-label="Phone IP address and port"
                    autoComplete="off"
                  />
                  {wifiDevices.length > 0 &&
                    wifiAddress.trim() !== `${wifiDevices[0].ip}:${wifiDevices[0].port}` && (
                      <button
                        type="button"
                        className="ip-autofill-btn"
                        onClick={() => {
                          wifiAddressEditedRef.current = false;
                          setActionError(null);
                          setWifiAddress(`${wifiDevices[0].ip}:${wifiDevices[0].port}`);
                        }}
                        title={`Fill ${wifiDevices[0].device_name} IP`}
                      >
                        Use {wifiDevices[0].ip}
                      </button>
                    )}
                </div>
                {showPinInput && (
                  <input
                    id="wifi-pin"
                    name="wifiPin"
                    type="text"
                    inputMode="numeric"
                    maxLength={8}
                    className="ip-input pin-input"
                    value={wifiPin}
                    onChange={(e) => {
                      setActionError(null);
                      setWifiPin(e.currentTarget.value);
                    }}
                    placeholder="PIN"
                    aria-label="Wi-Fi pairing PIN"
                    autoComplete="off"
                  />
                )}
                <button
                  type="button"
                  className="btn btn-soft btn-circle"
                  onClick={() => void scanWifiDevices()}
                  disabled={scanningWifi || sweepActive}
                  aria-label="Scan Wi-Fi devices"
                  title="Scan Wi-Fi devices"
                >
                  <span className={scanningWifi || sweepActive ? "spin-icon" : ""}>
                    <RefreshIcon size={15} />
                  </span>
                </button>
                <button
                  type="submit"
                  className="btn btn-primary"
                  disabled={isConnecting || !wifiAddress.trim()}
                >
                  {isConnecting ? "Connecting…" : "Connect Wi-Fi"}
                </button>
              </form>
            )}
          </div>
        ) : isReconnecting ? (
          <div className="dock-card dock-active">
            <div className="device-readout">
              <span className="device-label">Reconnecting to {stats.device_name ?? "Phone"}…</span>
            </div>
            <button
              type="button"
              className="btn btn-soft"
              onClick={() => void handleDisconnect()}
            >
              Disconnect
            </button>
          </div>
        ) : !isStreaming ? (
          <div className="dock-card dock-active">
            <div className="active-controls-left">
              <button
                type="button"
                className="btn btn-soft"
                onClick={() => void handleSwitchLens()}
              >
                <FlipCameraIcon size={15} />
                <span>{stats.active_lens === "front" ? "Front lens" : "Back lens"}</span>
              </button>
              <QualityPopover
                value={quality}
                onChange={(next) => void handleQualityChange(next)}
              />
            </div>
            <div className="active-controls-left">
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => void handleStartStream()}
              >
                Start Stream
              </button>
              <button
                type="button"
                className="btn btn-soft"
                onClick={() => void handleDisconnect()}
              >
                Disconnect
              </button>
            </div>
          </div>
        ) : (
          <div className="dock-card dock-active">
            <div className="active-controls-left">
              <button
                type="button"
                className="btn btn-soft"
                onClick={() => void handleSwitchLens()}
                title="Switch camera lens"
              >
                <FlipCameraIcon size={15} />
                <span>{stats.active_lens === "front" ? "Front" : "Back"}</span>
              </button>
              <button
                type="button"
                className={`btn btn-circle ${torchOn ? "btn-primary" : "btn-soft"}`}
                disabled={stats.active_lens === "front"}
                onClick={() => void handleToggleTorch()}
                aria-pressed={torchOn}
                aria-label="Toggle torch"
                title={torchOn ? "Torch on" : "Torch"}
              >
                <TorchIcon size={15} />
              </button>
              <button
                type="button"
                className={`btn ${stats.rotation_offset > 0 ? "btn-primary" : "btn-soft btn-circle"}`}
                onClick={() => void handleRotateStep()}
                aria-label="Rotate video 90 degrees"
                title={`Rotate 90° (${stats.rotation_offset}°)`}
              >
                <RotateIcon size={15} />
                {stats.rotation_offset > 0 && <span>{stats.rotation_offset}°</span>}
              </button>
              <button
                type="button"
                className={`btn btn-circle ${mirror ? "btn-primary" : "btn-soft"}`}
                onClick={() => void handleToggleMirror()}
                aria-pressed={mirror}
                aria-label="Mirror video horizontally"
                title="Mirror"
              >
                <MirrorIcon size={15} />
              </button>
              <button
                type="button"
                className={`btn btn-circle ${tuneOpen ? "btn-primary" : "btn-soft"}`}
                onClick={() => setTuneOpen((v) => !v)}
                aria-pressed={tuneOpen}
                aria-label="Toggle camera tuning controls"
                title="Focus, Zoom, Exposure & Orientation"
              >
                <SlidersIcon size={15} />
              </button>
              <QualityPopover
                value={quality}
                onChange={(next) => void handleQualityChange(next)}
              />
            </div>
            <div className="active-controls-right">
              <button
                type="button"
                className="btn btn-primary"
                onClick={() => void handleStopStream()}
              >
                Stop Stream
              </button>
              <button
                type="button"
                className="btn btn-soft"
                onClick={() => void handleDisconnect()}
              >
                Disconnect
              </button>
            </div>
          </div>
        )}

        {isStreaming && tuneOpen && (
          <div className="dock-card dock-tune-row" aria-label="Camera tuning controls">
            <button
              type="button"
              className="btn btn-soft"
              onClick={() => void handleTriggerFocus()}
              title="Trigger autofocus"
            >
              <FocusIcon size={14} />
              <span>Focus</span>
            </button>

            <label className="tune-group">
              <span className="tune-label">Zoom {stats.zoom_ratio.toFixed(1)}×</span>
              <input
                type="range"
                className="tune-range"
                min={1}
                max={Math.max(1, stats.max_zoom)}
                step={0.1}
                disabled={stats.max_zoom <= 1.05}
                value={Math.min(Math.max(1, stats.zoom_ratio), Math.max(1, stats.max_zoom))}
                onChange={(e) => void handleZoomChange(Number(e.currentTarget.value))}
              />
            </label>

            <label className="tune-group">
              <span className="tune-label">
                EV {stats.exposure_ev > 0 ? `+${stats.exposure_ev}` : stats.exposure_ev}
              </span>
              <input
                type="range"
                className="tune-range"
                min={stats.exposure_min}
                max={stats.exposure_max}
                step={1}
                disabled={stats.exposure_max <= stats.exposure_min}
                value={stats.exposure_ev}
                onChange={(e) => void handleExposureChange(Number(e.currentTarget.value))}
              />
            </label>

            <div className="tune-seg" role="group" aria-label="Orientation lock">
              {(["auto", "portrait", "landscape"] as const).map((mode) => (
                <button
                  key={mode}
                  type="button"
                  className={`tune-seg-btn ${stats.orientation_lock === mode ? "active" : ""}`}
                  onClick={() => void handleOrientationLock(mode)}
                >
                  {mode === "auto" ? "Auto" : mode === "portrait" ? "Port" : "Land"}
                </button>
              ))}
            </div>
          </div>
        )}

        {errorText && (
          <p className="error-banner" role="alert">
            {errorText}
          </p>
        )}
      </footer>
    </main>
  );
}

export default App;
