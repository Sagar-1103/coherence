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
  MirrorIcon,
  RefreshIcon,
  RotateIcon,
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
  | { error: string };

type ConnectTab = "usb" | "wifi";
type QualityPreset = "smooth" | "balanced" | "smooth60" | "hd";

const QUALITY_PRESETS: Record<
  QualityPreset,
  { label: string; width: number; height: number; fps: number; bitrate_bps: number }
> = {
  smooth: { label: "720p30 · 2.5M", width: 1280, height: 720, fps: 30, bitrate_bps: 2_500_000 },
  balanced: { label: "720p30 · 4M", width: 1280, height: 720, fps: 30, bitrate_bps: 4_000_000 },
  smooth60: { label: "720p60 · 4.5M", width: 1280, height: 720, fps: 60, bitrate_bps: 4_500_000 },
  hd: { label: "1080p30 · 6M", width: 1920, height: 1080, fps: 30, bitrate_bps: 6_000_000 },
};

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
  active_lens: string | null;
  mirror: boolean;
  rotation_offset: number;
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
    active_lens: null,
    mirror: false,
    rotation_offset: 0,
  });
  const [connectTab, setConnectTab] = useState<ConnectTab>("usb");
  const [usbDevices, setUsbDevices] = useState<AdbDevice[]>([]);
  const [wifiDevices, setWifiDevices] = useState<DiscoveredDevice[]>([]);
  const [wifiAddress, setWifiAddress] = useState("");
  const [actionError, setActionError] = useState<string | null>(null);
  const [torchOn, setTorchOn] = useState(false);
  const [previewVisible, setPreviewVisible] = useState(true);
  const [scanningUsb, setScanningUsb] = useState(false);
  const [scanningWifi, setScanningWifi] = useState(false);
  const [sweepActive, setSweepActive] = useState(false);
  const [connectingWifiAddress, setConnectingWifiAddress] = useState<string | null>(null);
  const [quality, setQuality] = useState<QualityPreset>("smooth");
  const [mirror, setMirror] = useState(false);
  const [vcamStatus, setVcamStatus] = useState<VcamStatus | null>(null);
  const [vcamBusy, setVcamBusy] = useState(false);
  const [vcamNotice, setVcamNotice] = useState<string | null>(null);
  const wifiScanInFlightRef = useRef(false);
  const wifiAddressEditedRef = useRef(false);

  const isConnected = status === "connected";
  const isConnecting = status === "connecting";
  const isStreaming = isConnected && stats.streaming;
  const showWifiRadar = !isConnected && !isStreaming && connectTab === "wifi";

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

  async function connectToWifiAddress(targetAddress: string) {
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
      await invoke("connect_wifi", {
        address: trimmed,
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
  const errorText =
    actionError ??
    (typeof status === "object" && "error" in status ? status.error : null);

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
                  : isConnecting
                    ? "dot-warn dot-pulse"
                    : "dot-idle"
              }`}
            />
            <span>
              {isConnected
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
        {!isConnected ? (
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
              <select
                aria-label="Stream quality preset"
                className="quality-select"
                value={quality}
                onChange={(e) => void handleQualityChange(e.currentTarget.value as QualityPreset)}
              >
                {Object.entries(QUALITY_PRESETS).map(([key, preset]) => (
                  <option key={key} value={key}>
                    {preset.label}
                  </option>
                ))}
              </select>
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
              <select
                aria-label="Stream quality preset"
                className="quality-select"
                value={quality}
                onChange={(e) => void handleQualityChange(e.currentTarget.value as QualityPreset)}
              >
                {Object.entries(QUALITY_PRESETS).map(([key, preset]) => (
                  <option key={key} value={key}>
                    {preset.label}
                  </option>
                ))}
              </select>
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
