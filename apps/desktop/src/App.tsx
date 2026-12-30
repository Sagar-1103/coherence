import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { CoherenceLogo } from "./components/CoherenceLogo";
import { VideoPreview } from "./components/VideoPreview";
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
type QualityPreset = "smooth" | "balanced" | "hd";

const QUALITY_PRESETS: Record<
  QualityPreset,
  { label: string; width: number; height: number; fps: number; bitrate_bps: number }
> = {
  smooth: { label: "720p Smooth", width: 1280, height: 720, fps: 30, bitrate_bps: 2_500_000 },
  balanced: { label: "720p Sharp", width: 1280, height: 720, fps: 30, bitrate_bps: 4_000_000 },
  hd: { label: "1080p HD", width: 1920, height: 1080, fps: 30, bitrate_bps: 6_000_000 },
};

interface StreamStats {
  device_name: string | null;
  transport: "usb" | "wifi" | null;
  width: number;
  height: number;
  fps: number;
  bitrate_kbps: number;
  rtt_ms: number | null;
  battery_percent: number | null;
  charging: boolean | null;
  active_lens: string | null;
}

interface DesktopStateEvent {
  status: ConnectionStatus;
  stats: StreamStats;
}

function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

function App() {
  const [status, setStatus] = useState<ConnectionStatus>("idle");
  const [stats, setStats] = useState<StreamStats>({
    device_name: null,
    transport: null,
    width: 0,
    height: 0,
    fps: 0,
    bitrate_kbps: 0,
    rtt_ms: null,
    battery_percent: null,
    charging: null,
    active_lens: null,
  });
  const [connectTab, setConnectTab] = useState<ConnectTab>("usb");
  const [usbDevices, setUsbDevices] = useState<AdbDevice[]>([]);
  const [wifiAddress, setWifiAddress] = useState("");
  const [actionError, setActionError] = useState<string | null>(null);
  const [torchOn, setTorchOn] = useState(false);
  const [previewVisible, setPreviewVisible] = useState(true);
  const [scanningUsb, setScanningUsb] = useState(false);
  const [quality, setQuality] = useState<QualityPreset>("smooth");
  const [rotationOffset, setRotationOffset] = useState(0);
  const [mirror, setMirror] = useState(false);

  const isConnected = status === "connected";
  const isConnecting = status === "connecting";

  useEffect(() => {
    if (!isTauriRuntime()) return;

    const unlistenPromise = listen<DesktopStateEvent>("coherence://state", (event) => {
      setStatus(event.payload.status);
      setStats(event.payload.stats);
      if (event.payload.status === "idle") {
        setTorchOn(false);
      }
    });

    const onVisibility = () => {
      void invoke("set_preview_enabled", {
        enabled: !document.hidden && previewVisible,
      });
    };
    document.addEventListener("visibilitychange", onVisibility);

    void refreshUsb();

    return () => {
      document.removeEventListener("visibilitychange", onVisibility);
      void unlistenPromise.then((unlisten) => unlisten());
    };
  }, [previewVisible]);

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

  async function handleConnectWifi(e: React.FormEvent) {
    e.preventDefault();
    if (!isTauriRuntime()) return;
    setActionError(null);
    if (!wifiAddress.trim()) {
      setActionError("Enter the phone IP address shown on Coherence Mobile.");
      return;
    }
    setStatus("connecting");
    try {
      await invoke("connect_wifi", {
        address: wifiAddress,
      });
    } catch (e) {
      setStatus("idle");
      setActionError(String(e));
    }
  }

  async function handleDisconnect() {
    if (!isTauriRuntime()) return;
    setActionError(null);
    setTorchOn(false);
    await invoke("disconnect");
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
          <CoherenceLogo size={26} />
          <h1 className="title">Coherence Desktop</h1>
        </div>

        <div className="topbar-right">
          {isConnected && (
            <button
              type="button"
              className="pill-action"
              onClick={() => void handleTogglePreview()}
              aria-pressed={!previewVisible}
            >
              {previewVisible ? <EyeOffIcon size={14} /> : <EyeIcon size={14} />}
              <span>{previewVisible ? "Hide preview" : "Show preview"}</span>
            </button>
          )}
          <div className="status-pill" aria-live="polite">
            <span
              className={`dot ${
                isConnected
                  ? "dot-live"
                  : isConnecting
                    ? "dot-warn dot-pulse"
                    : "dot-idle"
              }`}
            />
            <span>
              {isConnected
                ? `${stats.device_name ?? "Connected"}${stats.transport ? ` · ${stats.transport.toUpperCase()}` : ""}`
                : isConnecting
                  ? "Connecting…"
                  : "Standby"}
            </span>
          </div>
        </div>
      </header>

      <section className="stage" aria-label="Camera viewfinder">
        <div className="preview-stage">
          <div className="stage-glow" aria-hidden="true" />

          <VideoPreview
            active={isConnected && previewVisible}
            rotationOffset={rotationOffset}
            mirror={mirror}
            className={`preview-canvas ${isConnected && previewVisible ? "visible" : "hidden"}`}
          />

          <div className="hud-top">
            <div className="hud-pill">
              <span
                className={`dot ${
                  isConnected
                    ? "dot-live"
                    : isConnecting
                      ? "dot-warn dot-pulse"
                      : "dot-standby"
                }`}
              />
              <span>
                {isConnected
                  ? stats.width > 0
                    ? `LIVE · ${stats.width}×${stats.height}`
                    : "LIVE"
                  : isConnecting
                    ? "PAIRING"
                    : "720P30 · H.264"}
              </span>
            </div>

            {isConnected && (
              <div className="hud-pill hud-metrics">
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
          </div>

          {(!isConnected || !previewVisible) && (
            <div className="preview-standby">
              <div className="standby-halo">
                <CoherenceLogo size={34} />
              </div>
              <p className="standby-title">
                {isConnected ? "Preview paused" : "Waiting for mobile camera"}
              </p>
              <p className="standby-sub">
                {isConnected
                  ? "Your camera feed stays live in the background while preview rendering is paused."
                  : "Start streaming in Coherence Mobile, then connect over USB or Wi-Fi below."}
              </p>
            </div>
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
                <input
                  id="wifi-address"
                  name="wifiAddress"
                  type="text"
                  className="ip-input"
                  value={wifiAddress}
                  onChange={(e) => {
                    setActionError(null);
                    setWifiAddress(e.currentTarget.value);
                  }}
                  placeholder="192.168.1.42:47470"
                  aria-label="Phone IP address and port"
                  autoComplete="off"
                />
                <button
                  type="submit"
                  className="btn btn-primary"
                  disabled={isConnecting}
                >
                  {isConnecting ? "Connecting…" : "Connect Wi-Fi"}
                </button>
              </form>
            )}
          </div>
        ) : (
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
              <button
                type="button"
                className={`btn ${torchOn ? "btn-primary" : "btn-soft"}`}
                disabled={stats.active_lens === "front"}
                onClick={() => void handleToggleTorch()}
              >
                <TorchIcon size={15} />
                <span>{torchOn ? "Torch on" : "Torch"}</span>
              </button>
              <button
                type="button"
                className="btn btn-soft btn-circle"
                onClick={() => setRotationOffset((r) => (r + 90) % 360)}
                aria-label="Rotate video 90 degrees"
                title="Rotate 90°"
              >
                <RotateIcon size={15} />
              </button>
              <button
                type="button"
                className={`btn btn-circle ${mirror ? "btn-primary" : "btn-soft"}`}
                onClick={() => setMirror((m) => !m)}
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
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => void handleDisconnect()}
            >
              Disconnect
            </button>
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
