import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
  type RefObject,
} from "react";
import { createPortal } from "react-dom";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { CoherenceLogo } from "./components/CoherenceLogo";
import { VideoPreview } from "./components/VideoPreview";
import { WifiRadar, type DiscoveredDevice } from "./components/WifiRadar";
import {
  BoltIcon,
  ChevronDownIcon,
  CloseIcon,
  EyeIcon,
  EyeOffIcon,
  FlipCameraIcon,
  FocusIcon,
  LockIcon,
  MicIcon,
  MicOffIcon,
  MirrorIcon,
  PauseIcon,
  PlayIcon,
  QrCodeIcon,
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
type DecoderPreference = "auto" | "hardware" | "software";
type AspectRatioPreset = "original" | "16:9" | "4:3" | "1:1" | "9:16";
type FramingMode = "fit" | "fill";
type AudioSourceMode = "camcorder" | "voice_communication" | "mic";
type OrientationLockMode = "auto" | "portrait" | "landscape";
type VideoCodecMode = "h264" | "hevc";
type QualityPreset =
  | "saver"
  | "smooth"
  | "balanced"
  | "smooth60"
  | "hd"
  | "hd_sharp"
  | "hd60"
  | "qhd"
  | "uhd"
  | "custom";

interface QualityConfig {
  width: number;
  height: number;
  fps: number;
  bitrate_bps: number;
}

interface ResolutionOption {
  width: number;
  height: number;
  fps: number;
}

const QUALITY_PRESETS: Record<
  Exclude<QualityPreset, "custom">,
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
  saver: {
    name: "480p Saver",
    label: "480p · Saver",
    spec: "30 fps · 1.5 Mbps",
    hint: "Lowest Wi-Fi bandwidth & phone battery use",
    width: 848,
    height: 480,
    fps: 30,
    bitrate_bps: 1_500_000,
  },
  smooth: {
    name: "720p Fast",
    label: "720p · Fast",
    spec: "30 fps · 2.5 Mbps",
    hint: "Lowest lag on weak Wi-Fi",
    width: 1280,
    height: 720,
    fps: 30,
    bitrate_bps: 2_500_000,
  },
  balanced: {
    name: "720p Balanced",
    label: "720p · 30 fps",
    spec: "30 fps · 4 Mbps",
    hint: "Everyday video calls",
    width: 1280,
    height: 720,
    fps: 30,
    bitrate_bps: 4_000_000,
  },
  smooth60: {
    name: "720p 60 fps",
    label: "720p · 60 fps",
    spec: "60 fps · 4.5 Mbps",
    hint: "Extra-smooth motion & demos",
    width: 1280,
    height: 720,
    fps: 60,
    bitrate_bps: 4_500_000,
  },
  hd: {
    name: "1080p HD",
    label: "1080p · HD",
    spec: "30 fps · 6 Mbps",
    hint: "Crisp Full HD for meetings & OBS",
    width: 1920,
    height: 1080,
    fps: 30,
    bitrate_bps: 6_000_000,
  },
  hd_sharp: {
    name: "1080p Max",
    label: "1080p · Max",
    spec: "30 fps · 8.5 Mbps",
    hint: "Best 1080p detail (USB or 5 GHz Wi-Fi)",
    width: 1920,
    height: 1080,
    fps: 30,
    bitrate_bps: 8_500_000,
  },
  hd60: {
    name: "1080p 60 fps",
    label: "1080p · 60 fps",
    spec: "60 fps · 11 Mbps",
    hint: "Fluid Full HD for USB & strong 5 GHz",
    width: 1920,
    height: 1080,
    fps: 60,
    bitrate_bps: 11_000_000,
  },
  qhd: {
    name: "1440p QHD",
    label: "1440p · QHD",
    spec: "30 fps · 14 Mbps",
    hint: "Ultra-sharp detail & OBS crop headroom",
    width: 2560,
    height: 1440,
    fps: 30,
    bitrate_bps: 14_000_000,
  },
  uhd: {
    name: "4K UHD",
    label: "4K · 30 fps",
    spec: "30 fps · 20 Mbps",
    hint: "Maximum detail over USB or HEVC",
    width: 3840,
    height: 2160,
    fps: 30,
    bitrate_bps: 20_000_000,
  },
};

const QUALITY_ORDER: Exclude<QualityPreset, "custom">[] = [
  "saver",
  "smooth",
  "balanced",
  "smooth60",
  "hd",
  "hd_sharp",
  "hd60",
  "qhd",
  "uhd",
];

function isResolutionSupportedByDevice(
  supported: ResolutionOption[] | undefined,
  width: number,
  height: number,
  fps: number
): boolean {
  if (!supported || supported.length === 0) {
    return height <= 1080;
  }
  return supported.some((o) => o.width === width && o.height === height && o.fps >= fps);
}

function AnchoredPopover({
  anchorRef,
  open,
  onClose,
  width,
  align = "left",
  className = "",
  role = "dialog",
  ariaLabel,
  children,
}: {
  anchorRef: RefObject<HTMLElement | null>;
  open: boolean;
  onClose: () => void;
  width: number;
  align?: "left" | "right";
  className?: string;
  role?: "dialog" | "listbox";
  ariaLabel: string;
  children: ReactNode;
}) {
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const [coords, setCoords] = useState<{
    left: number;
    bottom: number;
    width: number;
    maxHeight: number;
  } | null>(null);

  const updatePosition = useCallback(() => {
    const anchor = anchorRef.current;
    if (!anchor) return;
    const rect = anchor.getBoundingClientRect();
    const pad = 12;
    const clampedWidth = Math.min(width, Math.max(240, window.innerWidth - pad * 2));
    const rawLeft = align === "right" ? rect.right - clampedWidth : rect.left;
    const left = Math.max(pad, Math.min(rawLeft, window.innerWidth - clampedWidth - pad));
    const bottom = Math.max(pad, window.innerHeight - rect.top + 10);
    const maxHeight = Math.max(180, window.innerHeight - bottom - pad);
    setCoords({ left, bottom, width: clampedWidth, maxHeight });
  }, [anchorRef, width, align]);

  useLayoutEffect(() => {
    if (!open) return;
    updatePosition();
  }, [open, updatePosition]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (anchorRef.current?.contains(target)) return;
      if (popoverRef.current?.contains(target)) return;
      onClose();
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("resize", updatePosition);
    window.addEventListener("scroll", updatePosition, true);
    return () => {
      window.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("resize", updatePosition);
      window.removeEventListener("scroll", updatePosition, true);
    };
  }, [open, anchorRef, onClose, updatePosition]);

  if (!open || typeof document === "undefined") return null;

  return createPortal(
    <div
      ref={popoverRef}
      className={`floating-popover ${className}`.trim()}
      role={role}
      aria-label={ariaLabel}
      style={{
        left: coords?.left ?? -9999,
        bottom: coords?.bottom ?? 72,
        width: coords?.width ?? width,
        maxHeight: coords?.maxHeight ?? 440,
        transformOrigin: align === "right" ? "bottom right" : "bottom left",
      }}
    >
      {children}
    </div>,
    document.body
  );
}

function QualityPopover({
  value,
  customConfig,
  autoAdapt,
  supportedResolutions,
  onSelectPreset,
  onSelectCustom,
  onToggleAutoAdapt,
}: {
  value: QualityPreset;
  customConfig: QualityConfig;
  autoAdapt: boolean;
  supportedResolutions: ResolutionOption[];
  onSelectPreset: (next: Exclude<QualityPreset, "custom">) => void;
  onSelectCustom: (next: QualityConfig) => void;
  onToggleAutoAdapt: () => void;
}) {
  const [open, setOpen] = useState(false);
  const [customExpanded, setCustomExpanded] = useState(value === "custom");
  const triggerRef = useRef<HTMLButtonElement | null>(null);

  const triggerLabel =
    value === "custom"
      ? `${customConfig.height === 2160 ? "4K" : `${customConfig.height}p`} · ${customConfig.fps} · ${(customConfig.bitrate_bps / 1_000_000).toFixed(customConfig.bitrate_bps % 1_000_000 === 0 ? 0 : 1)}M`
      : QUALITY_PRESETS[value].label;

  return (
    <div className="quality-menu-wrap">
      <button
        ref={triggerRef}
        type="button"
        className={`btn btn-soft quality-trigger ${open ? "open" : ""}`}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-label={`Stream quality preset: ${triggerLabel}`}
        onClick={() => setOpen((v) => !v)}
      >
        <span>{triggerLabel}</span>
        {autoAdapt && <span className="quality-auto-chip">Auto</span>}
        <ChevronDownIcon className="quality-chevron" size={12} />
      </button>

      <AnchoredPopover
        anchorRef={triggerRef}
        open={open}
        onClose={() => setOpen(false)}
        width={334}
        align="left"
        className="quality-popover"
        role="listbox"
        ariaLabel="Stream quality presets"
      >
        <div className="quality-popover-header-row">
          <span className="popover-subhead-inline">Stream quality</span>
          <div className="quality-header-actions">
            <button
              type="button"
              className={`quality-auto-pill ${autoAdapt ? "active" : ""}`}
              aria-pressed={autoAdapt}
              onClick={onToggleAutoAdapt}
              title="Automatically reduce bitrate or resolution on Wi-Fi congestion, then recover when clear"
            >
              Auto-adapt {autoAdapt ? "On" : "Off"}
            </button>
          </div>
        </div>

        <div className="popover-scroll quality-presets-scroll">
          {QUALITY_ORDER.map((key) => {
            const item = QUALITY_PRESETS[key];
            const selected = key === value;
            const supported = isResolutionSupportedByDevice(
              supportedResolutions,
              item.width,
              item.height,
              item.fps
            );
            return (
              <button
                key={key}
                type="button"
                role="option"
                aria-selected={selected}
                disabled={!supported}
                className={`quality-option ${selected ? "selected" : ""}`}
                onClick={() => {
                  onSelectPreset(key);
                  setOpen(false);
                }}
              >
                <div className="quality-option-top">
                  <span className="quality-option-name">{item.name}</span>
                  <span className="quality-option-spec">
                    {supported ? item.spec : "Unsupported"}
                    {selected && supported ? " · Active" : ""}
                  </span>
                </div>
                <span className="quality-option-hint">{item.hint}</span>
              </button>
            );
          })}
        </div>

        <div className="popover-divider" />

        <div className="quality-custom-wrap">
          <button
            type="button"
            className="quality-custom-toggle"
            onClick={() => setCustomExpanded((v) => !v)}
            aria-expanded={customExpanded}
          >
            <span className="popover-subhead-inline">Custom resolution & bitrate</span>
            <span className="quality-custom-state">
              {customExpanded ? "Hide" : value === "custom" ? "Active" : "Edit"}
            </span>
          </button>

          {customExpanded && (
            <div className="quality-custom-body">
              <div className="tune-kv-row">
                <span className="popover-label">Size</span>
                <div className="tune-seg" role="group" aria-label="Custom stream resolution">
                  {[
                    { label: "480p", w: 848, h: 480 },
                    { label: "720p", w: 1280, h: 720 },
                    { label: "1080p", w: 1920, h: 1080 },
                    { label: "1440p", w: 2560, h: 1440 },
                    { label: "4K", w: 3840, h: 2160 },
                  ].map((res) => {
                    const active = customConfig.height === res.h;
                    const supported = isResolutionSupportedByDevice(
                      supportedResolutions,
                      res.w,
                      res.h,
                      30
                    );
                    return (
                      <button
                        key={res.label}
                        type="button"
                        disabled={!supported}
                        className={`tune-seg-btn ${active ? "active" : ""}`}
                        onClick={() =>
                          onSelectCustom({
                            ...customConfig,
                            width: res.w,
                            height: res.h,
                            fps: res.h > 1080 ? 30 : customConfig.fps,
                          })
                        }
                      >
                        {res.label}
                      </button>
                    );
                  })}
                </div>
              </div>

              <div className="tune-kv-row">
                <span className="popover-label">Frame rate</span>
                <div className="tune-seg" role="group" aria-label="Custom frame rate">
                  {[30, 60].map((fpsVal) => {
                    const active = customConfig.fps === fpsVal;
                    const supported =
                      fpsVal === 30 ||
                      isResolutionSupportedByDevice(
                        supportedResolutions,
                        customConfig.width,
                        customConfig.height,
                        fpsVal
                      );
                    return (
                      <button
                        key={fpsVal}
                        type="button"
                        disabled={!supported}
                        className={`tune-seg-btn ${active ? "active" : ""}`}
                        onClick={() =>
                          onSelectCustom({
                            ...customConfig,
                            fps: fpsVal,
                          })
                        }
                      >
                        {fpsVal} fps
                      </button>
                    );
                  })}
                </div>
              </div>

              <div className="quality-bitrate-row">
                <span className="popover-label">Bitrate</span>
                <div className="tune-seg quality-bitrate-seg" role="group" aria-label="Custom bitrate">
                  {[
                    { label: "1.5M", bps: 1_500_000 },
                    { label: "2.5M", bps: 2_500_000 },
                    { label: "4M", bps: 4_000_000 },
                    { label: "6M", bps: 6_000_000 },
                    { label: "8.5M", bps: 8_500_000 },
                    { label: "11M", bps: 11_000_000 },
                    { label: "14M", bps: 14_000_000 },
                    { label: "20M", bps: 20_000_000 },
                  ].map((b) => (
                    <button
                      key={b.label}
                      type="button"
                      className={`tune-seg-btn ${customConfig.bitrate_bps === b.bps ? "active" : ""}`}
                      onClick={() =>
                        onSelectCustom({
                          ...customConfig,
                          bitrate_bps: b.bps,
                        })
                      }
                    >
                      {b.label}
                    </button>
                  ))}
                </div>
              </div>
            </div>
          )}
        </div>
      </AnchoredPopover>
    </div>
  );
}

function formatAudioDeviceLabel(name: string): { title: string; driver: string | null } {
  const match = name.match(/^([^(]+?)\s*\((.+)\)\s*$/);
  if (!match) return { title: name.trim(), driver: null };
  return { title: match[1].trim() || name.trim(), driver: match[2].trim() };
}

function AudioPopover({
  audioEnabled,
  audioLevel,
  audioSource,
  outputs,
  target,
  gain,
  isWindows,
  vbCableBusy,
  onRefreshOutputs,
  onToggleAudio,
  onChangeTarget,
  onChangeGain,
  onChangeAudioSource,
  onInstallVbCable,
}: {
  audioEnabled: boolean;
  audioLevel: number;
  audioSource: AudioSourceMode;
  outputs: AudioOutputDevice[];
  target: string;
  gain: number;
  isWindows: boolean;
  vbCableBusy: boolean;
  onRefreshOutputs: () => void;
  onToggleAudio: () => void;
  onChangeTarget: (next: string) => void;
  onChangeGain: (next: number) => void;
  onChangeAudioSource: (next: AudioSourceMode) => void;
  onInstallVbCable: () => void;
}) {
  const [open, setOpen] = useState(false);
  const splitRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!open) return;
    onRefreshOutputs();
  }, [open, onRefreshOutputs]);

  const hasVirtualCable = outputs.some((d) => d.is_virtual);
  const activeDevice = outputs.find((d) => d.id === target);
  const targetLabel =
    target === "directshow_only"
      ? "OBS Audio"
      : activeDevice
        ? formatAudioDeviceLabel(activeDevice.name).title.slice(0, 14)
        : hasVirtualCable
          ? "VB-Cable"
          : "Mic Output";

  return (
    <div className="quality-menu-wrap audio-menu-wrap">
      <div ref={splitRef} className="audio-split">
        <button
          type="button"
          className={`audio-split-toggle ${audioEnabled ? "active" : ""}`}
          onClick={onToggleAudio}
          aria-pressed={audioEnabled}
          aria-label={audioEnabled ? "Mute phone microphone" : "Enable phone microphone"}
          title={audioEnabled ? "Phone mic active (click to mute)" : "Use phone as microphone"}
        >
          {audioEnabled ? <MicIcon size={14} /> : <MicOffIcon size={14} />}
        </button>
        <span className="audio-split-divider" aria-hidden="true" />
        <button
          type="button"
          className={`audio-split-route ${open ? "open" : ""}`}
          onClick={() => setOpen((v) => !v)}
          aria-expanded={open}
          aria-haspopup="dialog"
          aria-label={`Audio routing: ${targetLabel}`}
          title="Configure phone microphone routing & gain"
        >
          <span>{targetLabel}</span>
          <ChevronDownIcon className="quality-chevron" size={12} />
        </button>
      </div>

      <AnchoredPopover
        anchorRef={splitRef}
        open={open}
        onClose={() => setOpen(false)}
        width={344}
        align="left"
        className="audio-popover"
        ariaLabel="Phone microphone routing"
      >
        <div className="popover-section">
          <div className="audio-meter-row">
            <span className="popover-label">
              {audioEnabled ? "Input level" : "Mic off"}
            </span>
            <div className="audio-meter-track" aria-hidden="true">
              <div
                className="audio-meter-fill"
                style={{
                  transform: `scaleX(${audioEnabled ? Math.min(1, Math.max(0.02, audioLevel)) : 0})`,
                }}
              />
            </div>
            <span className="audio-gain-pct">{Math.round(gain * 100)}%</span>
          </div>

          <label className="audio-gain-row">
            <span className="popover-label">Gain</span>
            <input
              type="range"
              className="tune-range"
              min={0}
              max={2}
              step={0.05}
              value={gain}
              onChange={(e) => onChangeGain(Number(e.currentTarget.value))}
            />
          </label>

          <div className="audio-source-row">
            <span className="popover-label">Phone DSP</span>
            <div className="tune-seg" role="group" aria-label="Phone microphone DSP mode">
              {(
                [
                  { id: "camcorder", label: "Clean" },
                  { id: "voice_communication", label: "AEC" },
                  { id: "mic", label: "Raw" },
                ] as const
              ).map((opt) => (
                <button
                  key={opt.id}
                  type="button"
                  className={`tune-seg-btn ${audioSource === opt.id ? "active" : ""}`}
                  onClick={() => onChangeAudioSource(opt.id)}
                  title={
                    opt.id === "camcorder"
                      ? "Clean mic without double echo cancellation (Best for Zoom/Discord)"
                      : opt.id === "voice_communication"
                        ? "Phone-side echo canceller & noise suppressor"
                        : "Raw phone microphone"
                  }
                >
                  {opt.label}
                </button>
              ))}
            </div>
          </div>
        </div>

        <div className="popover-divider" />
        <div className="popover-subhead">Output route</div>

        <div className="popover-scroll audio-routes-scroll">
          <button
            type="button"
            className={`quality-option ${target === "auto" ? "selected" : ""}`}
            onClick={() => {
              onChangeTarget("auto");
              setOpen(false);
            }}
          >
            <div className="quality-option-top">
              <span className="quality-option-name">Auto (VB-Cable + OBS)</span>
              <span className="quality-option-spec">
                {target === "auto" ? "Active" : "Recommended"}
              </span>
            </div>
            <span className="quality-option-hint">
              {hasVirtualCable
                ? "Routes to CABLE Input → pick 'CABLE Output' in Meet/Zoom"
                : "Feeds Coherence Audio for OBS; skips speakers"}
            </span>
          </button>

          <button
            type="button"
            className={`quality-option ${target === "directshow_only" ? "selected" : ""}`}
            onClick={() => {
              onChangeTarget("directshow_only");
              setOpen(false);
            }}
          >
            <div className="quality-option-top">
              <span className="quality-option-name">OBS Only (Coherence Audio)</span>
              {target === "directshow_only" && (
                <span className="quality-option-spec">Active</span>
              )}
            </div>
            <span className="quality-option-hint">
              DirectShow capture source without speaker monitor
            </span>
          </button>

          {outputs.map((dev) => {
            const active = target === dev.id;
            const parsed = formatAudioDeviceLabel(dev.name);
            return (
              <button
                key={dev.id}
                type="button"
                className={`quality-option ${active ? "selected" : ""}`}
                onClick={() => {
                  onChangeTarget(dev.id);
                  setOpen(false);
                }}
              >
                <div className="quality-option-top">
                  <span className="quality-option-name">{parsed.title}</span>
                  <span className="quality-option-spec">
                    {active ? "Active" : parsed.driver ?? (dev.is_default ? "Default" : "")}
                  </span>
                </div>
                <span className="quality-option-hint">
                  {dev.is_virtual
                    ? "Virtual Audio Cable (use Output as browser mic)"
                    : dev.is_default
                      ? "Default Windows playback (monitor)"
                      : "Windows audio playback output"}
                </span>
              </button>
            );
          })}
        </div>

        <div className="popover-footer">
          {!audioEnabled && (
            <button
              type="button"
              className="audio-install-btn"
              onClick={onToggleAudio}
            >
              Enable Phone Microphone
            </button>
          )}
          {!hasVirtualCable && isWindows && (
            <button
              type="button"
              className="audio-install-btn"
              disabled={vbCableBusy}
              onClick={onInstallVbCable}
            >
              {vbCableBusy ? "Installing VB-CABLE…" : "Install VB-CABLE (1-Click)"}
            </button>
          )}
          <p className="audio-popover-note">
            {hasVirtualCable
              ? 'In Google Meet, Zoom, or Discord, select "CABLE Output (VB-Audio Virtual Cable)" as your microphone.'
              : "For Meet/Zoom/Discord mic input, install VB-Audio Virtual Cable or pick Coherence Audio inside OBS."}
          </p>
        </div>
      </AnchoredPopover>
    </div>
  );
}

function TunePopover({
  anchorRef,
  open,
  onClose,
  stats,
  decoderPref,
  hevcSupported,
  aspectRatio,
  framingMode,
  brightness,
  contrast,
  warmth,
  vcamStatus,
  vcamBusy,
  onDemand,
  thermalGuard,
  matchVcamRes,
  vcamConsumers,
  onTriggerFocus,
  onZoomChange,
  onExposureChange,
  onOrientationLock,
  onDecoderPrefChange,
  onCodecChange,
  onAspectRatioChange,
  onFramingModeChange,
  onBrightnessChange,
  onContrastChange,
  onWarmthChange,
  onResetLook,
  onInstallVcamMode,
  onToggleOnDemand,
  onToggleThermalGuard,
  onToggleMatchVcamRes,
}: {
  anchorRef: RefObject<HTMLElement | null>;
  open: boolean;
  onClose: () => void;
  stats: StreamStats;
  decoderPref: DecoderPreference;
  hevcSupported: boolean;
  aspectRatio: AspectRatioPreset;
  framingMode: FramingMode;
  brightness: number;
  contrast: number;
  warmth: number;
  vcamStatus: VcamStatus | null;
  vcamBusy: boolean;
  onDemand: boolean;
  thermalGuard: boolean;
  matchVcamRes: boolean;
  vcamConsumers: number;
  onTriggerFocus: () => void;
  onZoomChange: (zoom: number) => void;
  onExposureChange: (ev: number) => void;
  onOrientationLock: (mode: OrientationLockMode) => void;
  onDecoderPrefChange: (pref: DecoderPreference) => void;
  onCodecChange: (codec: VideoCodecMode) => void;
  onAspectRatioChange: (ar: AspectRatioPreset) => void;
  onFramingModeChange: (mode: FramingMode) => void;
  onBrightnessChange: (val: number) => void;
  onContrastChange: (val: number) => void;
  onWarmthChange: (val: number) => void;
  onResetLook: () => void;
  onInstallVcamMode: (mode: "directshow" | "mf") => void;
  onToggleOnDemand: () => void;
  onToggleThermalGuard: () => void;
  onToggleMatchVcamRes: () => void;
}) {
  const lookModified =
    aspectRatio !== "original" ||
    framingMode !== "fit" ||
    Math.abs(brightness) > 0.01 ||
    Math.abs(contrast - 1) > 0.01 ||
    Math.abs(warmth) > 0.01;

  return (
    <AnchoredPopover
      anchorRef={anchorRef}
      open={open}
      onClose={onClose}
      width={356}
      align="left"
      className="tune-popover"
      ariaLabel="Camera tuning and virtual camera settings"
    >
      <div className="popover-section">
        <div className="tune-popover-head">
          <span className="popover-subhead-inline">Optics & Orientation</span>
          <button
            type="button"
            className="btn btn-soft tune-focus-btn"
            onClick={onTriggerFocus}
            title="Trigger autofocus on phone"
          >
            <FocusIcon size={13} />
            <span>Autofocus</span>
          </button>
        </div>

        <label className="tune-slider-row">
          <span className="popover-label">Zoom</span>
          <input
            type="range"
            className="tune-range"
            min={1}
            max={Math.max(1, stats.max_zoom)}
            step={0.1}
            disabled={stats.max_zoom <= 1.05}
            value={Math.min(Math.max(1, stats.zoom_ratio), Math.max(1, stats.max_zoom))}
            onChange={(e) => onZoomChange(Number(e.currentTarget.value))}
          />
          <span className="tune-val">{stats.zoom_ratio.toFixed(1)}×</span>
        </label>

        <label className="tune-slider-row">
          <span className="popover-label">Exposure</span>
          <input
            type="range"
            className="tune-range"
            min={stats.exposure_min}
            max={stats.exposure_max}
            step={1}
            disabled={stats.exposure_max <= stats.exposure_min}
            value={stats.exposure_ev}
            onChange={(e) => onExposureChange(Number(e.currentTarget.value))}
          />
          <span className="tune-val">
            {stats.exposure_ev > 0 ? `+${stats.exposure_ev}` : stats.exposure_ev}
          </span>
        </label>

        <div className="tune-kv-row">
          <span className="popover-label">Orientation</span>
          <div className="tune-seg" role="group" aria-label="Orientation lock">
            {(["auto", "portrait", "landscape"] as const).map((mode) => (
              <button
                key={mode}
                type="button"
                className={`tune-seg-btn ${stats.orientation_lock === mode ? "active" : ""}`}
                onClick={() => onOrientationLock(mode)}
              >
                {mode === "auto" ? "Auto" : mode === "portrait" ? "Port" : "Land"}
              </button>
            ))}
          </div>
        </div>
      </div>

      <div className="popover-divider" />

      <div className="popover-section">
        <div className="tune-popover-head">
          <span className="popover-subhead-inline">Framing & Look</span>
          {lookModified && (
            <button type="button" className="tune-reset-btn" onClick={onResetLook}>
              Reset look
            </button>
          )}
        </div>

        <div className="tune-kv-row">
          <span className="popover-label">Aspect</span>
          <div className="tune-seg" role="group" aria-label="Aspect ratio framing">
            {(
              [
                { id: "original", label: "Orig" },
                { id: "16:9", label: "16:9" },
                { id: "4:3", label: "4:3" },
                { id: "1:1", label: "1:1" },
                { id: "9:16", label: "9:16" },
              ] as const
            ).map((ar) => (
              <button
                key={ar.id}
                type="button"
                className={`tune-seg-btn ${aspectRatio === ar.id ? "active" : ""}`}
                onClick={() => onAspectRatioChange(ar.id)}
              >
                {ar.label}
              </button>
            ))}
          </div>
        </div>

        <div className="tune-kv-row">
          <span className="popover-label">VCam fit</span>
          <div
            className="tune-seg"
            role="group"
            aria-label="Virtual camera framing mode"
            title="Fit shows full frame with bars when needed; Fill crops edges to fill Zoom/Meet canvas"
          >
            {(
              [
                { id: "fit", label: "Fit (Full)" },
                { id: "fill", label: "Fill (Crop)" },
              ] as const
            ).map((fm) => (
              <button
                key={fm.id}
                type="button"
                className={`tune-seg-btn ${framingMode === fm.id ? "active" : ""}`}
                onClick={() => onFramingModeChange(fm.id)}
              >
                {fm.label}
              </button>
            ))}
          </div>
        </div>

        <label className="tune-slider-row">
          <span className="popover-label">Brightness</span>
          <input
            type="range"
            className="tune-range"
            min={-0.35}
            max={0.35}
            step={0.05}
            value={brightness}
            onChange={(e) => onBrightnessChange(Number(e.currentTarget.value))}
          />
          <span className="tune-val">{brightness > 0 ? `+${brightness.toFixed(2)}` : brightness.toFixed(2)}</span>
        </label>

        <label className="tune-slider-row">
          <span className="popover-label">Contrast</span>
          <input
            type="range"
            className="tune-range"
            min={0.7}
            max={1.35}
            step={0.05}
            value={contrast}
            onChange={(e) => onContrastChange(Number(e.currentTarget.value))}
          />
          <span className="tune-val">{contrast.toFixed(2)}</span>
        </label>

        <label className="tune-slider-row">
          <span className="popover-label">Warmth</span>
          <input
            type="range"
            className="tune-range"
            min={-0.4}
            max={0.4}
            step={0.05}
            value={warmth}
            onChange={(e) => onWarmthChange(Number(e.currentTarget.value))}
          />
          <span className="tune-val">{warmth > 0 ? `+${warmth.toFixed(2)}` : warmth.toFixed(2)}</span>
        </label>
      </div>

      <div className="popover-divider" />

      <div className="popover-section">
        <div className="tune-popover-head">
          <span className="popover-subhead-inline">Engine & Virtual Camera</span>
        </div>

        <div className="tune-kv-row">
          <span className="popover-label">Codec</span>
          <div className="tune-seg" role="group" aria-label="Video codec">
            {(["h264", "hevc"] as const).map((c) => (
              <button
                key={c}
                type="button"
                disabled={c === "hevc" && !hevcSupported}
                className={`tune-seg-btn ${stats.codec === c ? "active" : ""}`}
                onClick={() => onCodecChange(c)}
                title={
                  c === "hevc" && !hevcSupported
                    ? "HEVC decoder unavailable on this PC"
                    : c === "hevc"
                      ? "HEVC / H.265 (lower bitrate)"
                      : "H.264 / AVC"
                }
              >
                {c === "h264" ? "H.264" : "HEVC"}
              </button>
            ))}
          </div>
        </div>

        <div className="tune-kv-row">
          <span className="popover-label">Decoder</span>
          <div className="tune-seg" role="group" aria-label="Video decoder mode" title="Takes effect on next connection">
            {(["auto", "hardware", "software"] as const).map((pref) => (
              <button
                key={pref}
                type="button"
                className={`tune-seg-btn ${decoderPref === pref ? "active" : ""}`}
                onClick={() => onDecoderPrefChange(pref)}
              >
                {pref === "auto" ? "Auto" : pref === "hardware" ? "GPU" : "CPU"}
              </button>
            ))}
          </div>
        </div>

        {vcamStatus?.supported && vcamStatus.registered && vcamStatus.win11_supported && (
          <div className="tune-kv-row">
            <span className="popover-label">Driver</span>
            <div
              className="tune-seg"
              role="group"
              aria-label="Windows 11 Virtual Camera driver mode"
              title="DirectShow works everywhere; Win11 MF adds Windows Camera & New Teams support"
            >
              {(["directshow", "mf"] as const).map((m) => (
                <button
                  key={m}
                  type="button"
                  disabled={vcamBusy}
                  className={`tune-seg-btn ${vcamStatus.camera_mode === m ? "active" : ""}`}
                  onClick={() => onInstallVcamMode(m)}
                >
                  {m === "directshow" ? "DirectShow" : "Win11 MF"}
                </button>
              ))}
            </div>
          </div>
        )}

        {vcamStatus?.supported && vcamStatus.registered && (
          <div className="tune-kv-row">
            <span className="popover-label">Match app</span>
            <div
              className="tune-seg"
              role="group"
              aria-label="Match virtual camera consumer resolution"
              title="Cap phone encode size to match what Zoom/Meet/OBS opened"
            >
              <button
                type="button"
                className={`tune-seg-btn ${!matchVcamRes ? "active" : ""}`}
                onClick={() => {
                  if (matchVcamRes) onToggleMatchVcamRes();
                }}
              >
                Off
              </button>
              <button
                type="button"
                className={`tune-seg-btn ${matchVcamRes ? "active" : ""}`}
                onClick={() => {
                  if (!matchVcamRes) onToggleMatchVcamRes();
                }}
              >
                {stats.vcam_requested_width && stats.vcam_requested_height
                  ? `${stats.vcam_requested_height}p`
                  : "Auto"}
              </button>
            </div>
          </div>
        )}

        <div className="tune-kv-row">
          <span className="popover-label">Heat guard</span>
          <div
            className="tune-seg"
            role="group"
            aria-label="Thermal cool-down guard"
            title="Automatically step down FPS/resolution when phone reports thermal throttling"
          >
            <button
              type="button"
              className={`tune-seg-btn ${!thermalGuard ? "active" : ""}`}
              onClick={() => {
                if (thermalGuard) onToggleThermalGuard();
              }}
            >
              Off
            </button>
            <button
              type="button"
              className={`tune-seg-btn ${thermalGuard ? "active" : ""}`}
              onClick={() => {
                if (!thermalGuard) onToggleThermalGuard();
              }}
            >
              On
            </button>
          </div>
        </div>

        {vcamStatus?.supported && vcamStatus.registered && (
          <div className="tune-kv-row">
            <span className="popover-label">Auto-wake</span>
            <div className="tune-seg" role="group" aria-label="Virtual camera auto-wake">
              <button
                type="button"
                className={`tune-seg-btn ${!onDemand ? "active" : ""}`}
                onClick={() => {
                  if (onDemand) onToggleOnDemand();
                }}
              >
                Manual
              </button>
              <button
                type="button"
                className={`tune-seg-btn ${onDemand ? "active" : ""}`}
                onClick={() => {
                  if (!onDemand) onToggleOnDemand();
                }}
              >
                {vcamConsumers > 0 ? "In use" : "On-Demand"}
              </button>
            </div>
          </div>
        )}
      </div>
    </AnchoredPopover>
  );
}

const PREFS_STORAGE_KEY = "coherence.prefs.v1";

interface SavedPrefs {
  connectTab?: ConnectTab;
  wifiAddress?: string;
  quality?: QualityPreset;
  customQuality?: QualityConfig;
  autoAdapt?: boolean;
  thermalGuard?: boolean;
  matchVcamRes?: boolean;
  decoderPref?: DecoderPreference;
  audioTarget?: string;
  audioGain?: number;
  aspectRatio?: AspectRatioPreset;
  framingMode?: FramingMode;
  brightness?: number;
  contrast?: number;
  warmth?: number;
  onDemand?: boolean;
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
  active_decoder: string | null;
  audio_enabled: boolean;
  audio_level: number;
  audio_source: AudioSourceMode;
  codec: "h264" | "hevc";
  paused: boolean;
  torch_enabled: boolean;
  target_width?: number | null;
  target_height?: number | null;
  target_fps?: number | null;
  target_bitrate_bps?: number | null;
  wifi_ip: string | null;
  wifi_port: number | null;
  supported_resolutions?: ResolutionOption[];
  auto_quality_active?: boolean;
  thermal_throttled?: boolean;
  vcam_requested_width?: number | null;
  vcam_requested_height?: number | null;
  vcam_requested_fps?: number | null;
}

interface AudioOutputDevice {
  id: string;
  name: string;
  is_virtual: boolean;
  is_default: boolean;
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
  win11_supported: boolean;
  camera_mode: string;
  mf_active: boolean;
  device_name: string;
  dll_path: string | null;
  message: string;
}

interface PairingSessionInfo {
  hosts: string[];
  port: number;
  token: string;
  payload_uri: string;
  qr_svg: string;
}

interface PairRequest {
  ip: string;
  port: number;
  pin: string | null;
  device_name: string;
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
    active_decoder: null,
    audio_enabled: false,
    audio_level: 0,
    audio_source: "camcorder",
    codec: "h264",
    paused: false,
    torch_enabled: false,
    target_width: null,
    target_height: null,
    target_fps: null,
    target_bitrate_bps: null,
    wifi_ip: null,
    wifi_port: null,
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
    initialPrefs.quality &&
      (initialPrefs.quality === "custom" || initialPrefs.quality in QUALITY_PRESETS)
      ? initialPrefs.quality
      : "smooth"
  );
  const [customQuality, setCustomQuality] = useState<QualityConfig>(
    initialPrefs.customQuality ?? {
      width: 1280,
      height: 720,
      fps: 30,
      bitrate_bps: 2_500_000,
    }
  );
  const [autoAdapt, setAutoAdapt] = useState<boolean>(initialPrefs.autoAdapt ?? false);
  const [thermalGuard, setThermalGuard] = useState<boolean>(initialPrefs.thermalGuard ?? true);
  const [matchVcamRes, setMatchVcamRes] = useState<boolean>(initialPrefs.matchVcamRes ?? false);
  const [decoderPref, setDecoderPref] = useState<DecoderPreference>(
    initialPrefs.decoderPref ?? "auto"
  );
  const [audioTarget, setAudioTarget] = useState<string>(
    initialPrefs.audioTarget ?? "auto"
  );
  const [audioGain, setAudioGain] = useState<number>(
    typeof initialPrefs.audioGain === "number" ? initialPrefs.audioGain : 1.0
  );
  const [audioOutputs, setAudioOutputs] = useState<AudioOutputDevice[]>([]);
  const [vbCableBusy, setVbCableBusy] = useState(false);
  const [aspectRatio, setAspectRatio] = useState<AspectRatioPreset>(
    initialPrefs.aspectRatio ?? "original"
  );
  const [framingMode, setFramingMode] = useState<FramingMode>(
    initialPrefs.framingMode ?? "fit"
  );
  const [brightness, setBrightness] = useState<number>(
    typeof initialPrefs.brightness === "number" ? initialPrefs.brightness : 0
  );
  const [contrast, setContrast] = useState<number>(
    typeof initialPrefs.contrast === "number" ? initialPrefs.contrast : 1
  );
  const [warmth, setWarmth] = useState<number>(
    typeof initialPrefs.warmth === "number" ? initialPrefs.warmth : 0
  );
  const [paused, setPaused] = useState(false);
  const [onDemand, setOnDemand] = useState<boolean>(initialPrefs.onDemand ?? false);
  const [vcamConsumers, setVcamConsumers] = useState(0);
  const [hevcSupported, setHevcSupported] = useState(false);
  const [mirror, setMirror] = useState(false);
  const [vcamStatus, setVcamStatus] = useState<VcamStatus | null>(null);
  const [vcamBusy, setVcamBusy] = useState(false);
  const [vcamNotice, setVcamNotice] = useState<string | null>(null);
  const [qrPairing, setQrPairing] = useState<PairingSessionInfo | null>(null);
  const [qrBusy, setQrBusy] = useState(false);
  const [pinPrompt, setPinPrompt] = useState<{
    address: string;
    deviceName: string;
  } | null>(null);
  const tuneButtonRef = useRef<HTMLButtonElement | null>(null);
  const pinModalInputRef = useRef<HTMLInputElement | null>(null);
  const wifiScanInFlightRef = useRef(false);
  const wifiAddressEditedRef = useRef(Boolean(initialPrefs.wifiAddress));
  const wifiAddressRef = useRef(wifiAddress);
  wifiAddressRef.current = wifiAddress;
  const lastRemoteQualityRef = useRef<string | null>(null);
  const connectToWifiRef = useRef<(address: string, explicitPin?: string) => Promise<void>>(
    async () => {}
  );

  const isConnected = status === "connected";
  const isReconnecting = status === "reconnecting";
  const isConnecting = status === "connecting";
  const isStreaming = isConnected && stats.streaming;
  const showWifiRadar = !isConnected && !isReconnecting && !isStreaming && connectTab === "wifi";

  const activeQualityTarget: QualityConfig =
    quality === "custom" ? customQuality : QUALITY_PRESETS[quality];

  useEffect(() => {
    if (typeof window === "undefined") return;
    try {
      const payload: SavedPrefs = {
        connectTab,
        wifiAddress,
        quality,
        customQuality,
        autoAdapt,
        thermalGuard,
        matchVcamRes,
        decoderPref,
        audioTarget,
        audioGain,
        aspectRatio,
        framingMode,
        brightness,
        contrast,
        warmth,
        onDemand,
      };
      window.localStorage.setItem(PREFS_STORAGE_KEY, JSON.stringify(payload));
    } catch {
      // Ignore storage quota / privacy mode errors.
    }
  }, [
    connectTab,
    wifiAddress,
    quality,
    customQuality,
    autoAdapt,
    thermalGuard,
    matchVcamRes,
    decoderPref,
    audioTarget,
    audioGain,
    aspectRatio,
    framingMode,
    brightness,
    contrast,
    warmth,
    onDemand,
  ]);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    void invoke<boolean>("supports_hevc_decode")
      .then((ok) => setHevcSupported(ok))
      .catch(() => {});
    const unlistenConsumers = listen<number>("coherence://vcam-consumers", (event) => {
      setVcamConsumers(event.payload);
    });
    return () => {
      void unlistenConsumers.then((u) => u());
    };
  }, []);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    void invoke("set_video_adjustments", {
      adjustments: {
        aspect_ratio: aspectRatio,
        framing_mode: framingMode,
        brightness,
        contrast,
        warmth,
        paused,
      },
    }).catch(() => {});
  }, [aspectRatio, framingMode, brightness, contrast, warmth, paused]);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    void invoke("set_quality_policy", {
      policy: {
        target: activeQualityTarget,
        auto_adapt: autoAdapt,
        thermal_guard: thermalGuard,
        match_vcam_res: matchVcamRes,
      },
    }).catch(() => {});
  }, [activeQualityTarget, autoAdapt, thermalGuard, matchVcamRes]);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    void invoke("set_on_demand", { enabled: onDemand }).catch(() => {});
  }, [onDemand]);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    void invoke("set_decoder_preference", { preference: decoderPref }).catch(() => {});
  }, [decoderPref]);

  const refreshAudioOutputs = useCallback(() => {
    if (!isTauriRuntime()) return;
    void invoke<AudioOutputDevice[]>("list_audio_output_devices")
      .then((list) => setAudioOutputs(list))
      .catch(() => {});
  }, []);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    void invoke("set_audio_output", {
      target: audioTarget === "auto" ? null : audioTarget,
    }).catch(() => {});
  }, [audioTarget]);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    void invoke("set_audio_gain", { gain: audioGain }).catch(() => {});
  }, [audioGain]);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    refreshAudioOutputs();
  }, [refreshAudioOutputs]);

  useEffect(() => {
    if (!isTauriRuntime()) return;

    const unlistenPromise = listen<DesktopStateEvent>("coherence://state", (event) => {
      setStatus(event.payload.status);
      setStats(event.payload.stats);
      setMirror(event.payload.stats.mirror);
      setTorchOn(Boolean(event.payload.stats.torch_enabled));
      if (event.payload.status === "connected") {
        setPinPrompt(null);
        setPaused(Boolean(event.payload.stats.paused));
      }
      const { target_width, target_height, target_fps, target_bitrate_bps } =
        event.payload.stats;
      if (
        event.payload.status === "connected" &&
        target_width &&
        target_height &&
        target_fps &&
        target_bitrate_bps
      ) {
        const sig = `${target_width}x${target_height}@${target_fps}:${target_bitrate_bps}`;
        if (lastRemoteQualityRef.current !== sig) {
          lastRemoteQualityRef.current = sig;
          const matchedPreset = QUALITY_ORDER.find((id) => {
            const p = QUALITY_PRESETS[id];
            return (
              p.width === target_width &&
              p.height === target_height &&
              p.fps === target_fps &&
              p.bitrate_bps === target_bitrate_bps
            );
          });
          setCustomQuality({
            width: target_width,
            height: target_height,
            fps: target_fps,
            bitrate_bps: target_bitrate_bps,
          });
          setQuality(matchedPreset ?? "custom");
        }
      } else if (event.payload.status === "idle") {
        lastRemoteQualityRef.current = null;
      }
      if (
        typeof event.payload.status === "object" &&
        "error" in event.payload.status &&
        event.payload.status.error.toLowerCase().includes("pin")
      ) {
        const addr = wifiAddressRef.current.trim();
        if (addr) {
          setPinPrompt((prev) =>
            prev ?? {
              address: addr,
              deviceName: event.payload.stats.device_name ?? addr,
            }
          );
        }
      }
      if (event.payload.status === "idle" || !event.payload.stats.streaming) {
        setTorchOn(false);
        setPaused(false);
      }
    });

    const unlistenPairPromise = listen<PairRequest>("coherence://pair-request", (event) => {
      const req = event.payload;
      setQrPairing(null);
      setConnectTab("wifi");
      if (req.pin) {
        setWifiPin(req.pin);
      }
      const nextAddr = `${req.ip}:${req.port}`;
      void connectToWifiRef.current(nextAddr, req.pin ?? undefined);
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
      void unlistenPairPromise.then((unlisten) => unlisten());
    };
  }, [previewVisible]);

  useEffect(() => {
    if (!qrPairing) return;
    if (status !== "idle" || connectTab !== "wifi") {
      setQrPairing(null);
      if (isTauriRuntime()) {
        void invoke("stop_pairing_qr").catch(() => {});
      }
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setQrPairing(null);
        if (isTauriRuntime()) {
          void invoke("stop_pairing_qr").catch(() => {});
        }
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [qrPairing, status, connectTab]);

  useEffect(() => {
    if (!pinPrompt) return;
    if (isConnected || isReconnecting || connectTab !== "wifi" || qrPairing) {
      setPinPrompt(null);
      return;
    }
    const raf = window.requestAnimationFrame(() => {
      pinModalInputRef.current?.focus();
      pinModalInputRef.current?.select();
    });
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setPinPrompt(null);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.cancelAnimationFrame(raf);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [pinPrompt, isConnected, isReconnecting, connectTab, qrPairing]);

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
    setPinPrompt(null);
    setConnectingWifiAddress(trimmed);
    setStatus("connecting");
    try {
      const pinValue = (explicitPin ?? wifiPin).trim();
      await invoke("connect_wifi", {
        address: trimmed,
        token: pinValue.length > 0 ? pinValue : null,
      });
    } catch (e) {
      const msg = String(e);
      setStatus("idle");
      setActionError(msg);
      if (msg.toLowerCase().includes("pin")) {
        setPinPrompt({
          address: trimmed,
          deviceName: selectedWifiDevice?.device_name ?? trimmed,
        });
      }
    } finally {
      setConnectingWifiAddress(null);
    }
  }
  connectToWifiRef.current = connectToWifiAddress;

  async function handleToggleQrPairing() {
    if (!isTauriRuntime()) return;
    if (qrPairing) {
      setQrPairing(null);
      await invoke("stop_pairing_qr").catch(() => {});
      return;
    }
    setActionError(null);
    setPinPrompt(null);
    setQrBusy(true);
    try {
      const info = await invoke<PairingSessionInfo>("start_pairing_qr");
      setQrPairing(info);
    } catch (e) {
      setActionError(String(e));
    } finally {
      setQrBusy(false);
    }
  }

  function handleSelectRadarDevice(device: DiscoveredDevice) {
    const addr = `${device.ip}:${device.port}`;
    wifiAddressEditedRef.current = false;
    setWifiAddress(addr);
    setActionError(null);
    if (device.auth_required && wifiPin.trim().length === 0) {
      setPinPrompt({
        address: addr,
        deviceName: device.device_name,
      });
      return;
    }
    void connectToWifiAddress(addr);
  }

  async function handleConnectWifi(e: React.FormEvent) {
    e.preventDefault();
    const trimmed = wifiAddress.trim();
    if (
      selectedWifiDevice?.auth_required &&
      wifiPin.trim().length === 0 &&
      trimmed.length > 0
    ) {
      setActionError(null);
      setPinPrompt({
        address: trimmed,
        deviceName: selectedWifiDevice.device_name,
      });
      return;
    }
    await connectToWifiAddress(wifiAddress);
  }

  async function handleSubmitPinPrompt(e: React.FormEvent) {
    e.preventDefault();
    if (!pinPrompt) return;
    const cleanPin = wifiPin.trim();
    if (cleanPin.length < 4) return;
    await connectToWifiAddress(pinPrompt.address, cleanPin);
  }

  async function handleDisconnect() {
    if (!isTauriRuntime()) return;
    setActionError(null);
    setTorchOn(false);
    setPaused(false);
    await invoke("disconnect");
  }

  async function handleSwitchToWifi() {
    if (!isTauriRuntime() || !stats.wifi_ip) return;
    const addr = `${stats.wifi_ip}:${stats.wifi_port ?? 47470}`;
    setConnectTab("wifi");
    setPaused(false);
    await connectToWifiAddress(addr);
  }

  async function handleStartStream() {
    if (!isTauriRuntime() || !isConnected) return;
    setActionError(null);
    await invoke("send_control", {
      cmd: {
        cmd: "start_stream",
        width: activeQualityTarget.width,
        height: activeQualityTarget.height,
        fps: activeQualityTarget.fps,
        bitrate_bps: activeQualityTarget.bitrate_bps,
      },
    });
  }

  async function handleStopStream() {
    if (!isTauriRuntime() || !isConnected) return;
    setActionError(null);
    setTorchOn(false);
    setPaused(false);
    setTuneOpen(false);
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

  async function handleQualityPresetChange(next: Exclude<QualityPreset, "custom">) {
    setQuality(next);
    const preset = QUALITY_PRESETS[next];
    lastRemoteQualityRef.current = `${preset.width}x${preset.height}@${preset.fps}:${preset.bitrate_bps}`;
    setCustomQuality({
      width: preset.width,
      height: preset.height,
      fps: preset.fps,
      bitrate_bps: preset.bitrate_bps,
    });
    if (!isTauriRuntime() || !isConnected) return;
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

  async function handleCustomQualityChange(next: QualityConfig) {
    setQuality("custom");
    lastRemoteQualityRef.current = `${next.width}x${next.height}@${next.fps}:${next.bitrate_bps}`;
    setCustomQuality(next);
    if (!isTauriRuntime() || !isConnected) return;
    await invoke("send_control", {
      cmd: {
        cmd: "set_quality",
        width: next.width,
        height: next.height,
        fps: next.fps,
        bitrate_bps: next.bitrate_bps,
      },
    });
  }

  async function handleTogglePaused(force?: boolean) {
    const next = force ?? !paused;
    setPaused(next);
    if (!isTauriRuntime() || !isConnected) return;
    await invoke("send_control", {
      cmd: { cmd: "set_paused", paused: next },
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

  async function handleToggleAudio() {
    if (!isTauriRuntime() || !isConnected) return;
    await invoke("send_control", {
      cmd: { cmd: "set_audio", enabled: !stats.audio_enabled },
    });
  }

  async function handleAudioSourceChange(source: AudioSourceMode) {
    if (!isTauriRuntime() || !isConnected) return;
    await invoke("send_control", { cmd: { cmd: "set_audio_source", source } });
  }

  async function handleCodecChange(codec: "h264" | "hevc") {
    if (!isTauriRuntime() || !isConnected) return;
    await invoke("send_control", { cmd: { cmd: "set_codec", codec } });
  }

  async function handleInstallVcamMode(mode: "directshow" | "mf") {
    if (!isTauriRuntime() || vcamBusy) return;
    setVcamBusy(true);
    setActionError(null);
    setVcamNotice(null);
    try {
      const next = await invoke<VcamStatus>("install_vcam_mode", { mode });
      setVcamStatus(next);
      setVcamNotice(next.message);
    } catch (e) {
      setActionError(String(e));
      void refreshVcamStatus();
    } finally {
      setVcamBusy(false);
    }
  }

  async function handleInstallVbCable() {
    if (!isTauriRuntime() || vbCableBusy) return;
    setVbCableBusy(true);
    setActionError(null);
    try {
      const updated = await invoke<AudioOutputDevice[]>("install_vb_cable");
      setAudioOutputs(updated);
      setAudioTarget("auto");
    } catch (e) {
      setActionError(String(e));
    } finally {
      setVbCableBusy(false);
    }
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
      wifiAddress.trim().length > 0 ||
      wifiPin.length > 0 ||
      (errorText && errorText.toLowerCase().includes("pin"))
  );

  const [splashExiting, setSplashExiting] = useState(false);
  const [splashMounted, setSplashMounted] = useState(true);

  useEffect(() => {
    const exitTimer = window.setTimeout(() => {
      setSplashExiting(true);
    }, 520);
    const unmountTimer = window.setTimeout(() => {
      setSplashMounted(false);
    }, 820);
    return () => {
      window.clearTimeout(exitTimer);
      window.clearTimeout(unmountTimer);
    };
  }, []);

  return (
    <main className="workspace">
      {splashMounted && (
        <div
          className={`app-splash${splashExiting ? " app-splash--exiting" : ""}`}
          aria-hidden="true"
          onTransitionEnd={(e) => {
            if (splashExiting && e.target === e.currentTarget && e.propertyName === "opacity") {
              setSplashMounted(false);
            }
          }}
        >
          <div className="app-splash-lockup">
            <CoherenceLogo size={72} />
            <span className="app-splash-wordmark">Coherence</span>
          </div>
        </div>
      )}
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
          {vcamStatus?.supported && vcamStatus.registered && (onDemand || vcamConsumers > 0) && (
            <span
              className="topbar-demand-badge"
              title="Auto-wake enabled when Zoom, Meet, or OBS opens Coherence Camera"
            >
              <span className={`dot ${vcamConsumers > 0 ? "dot-live" : "dot-idle"}`} />
              <span>{vcamConsumers > 0 ? "Camera in use" : "On-Demand"}</span>
            </span>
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
            active={isStreaming && previewVisible && !paused}
            rotationOffset={0}
            mirror={mirror}
            colorSpace={stats.color_space}
            className={`preview-canvas ${isStreaming && previewVisible && !paused ? "visible" : "hidden"}`}
          />

          {isStreaming && (
            <div className="stage-osd" aria-live="off">
              <span className={`dot ${paused ? "dot-warn" : "dot-live"}`} />
              {stats.width > 0 && (
                <>
                  <span>
                    {stats.width}×{stats.height}
                  </span>
                  <span className="hud-sep" aria-hidden="true">·</span>
                </>
              )}
              <span>{paused ? "Paused" : `${stats.fps.toFixed(1)} fps`}</span>
              {stats.codec === "hevc" && (
                <>
                  <span className="hud-sep" aria-hidden="true">·</span>
                  <span>HEVC</span>
                </>
              )}
              {stats.active_decoder && (
                <>
                  <span className="hud-sep" aria-hidden="true">·</span>
                  <span title={stats.active_decoder}>
                    {stats.active_decoder.includes("OpenH264") ? "CPU" : "GPU"}
                  </span>
                </>
              )}
              {stats.audio_enabled && (
                <>
                  <span className="hud-sep" aria-hidden="true">·</span>
                  <span>Mic</span>
                </>
              )}
              <span className="hud-sep" aria-hidden="true">·</span>
              <span>{(stats.bitrate_kbps / 1000).toFixed(2)} Mbps</span>
              <span className="hud-sep" aria-hidden="true">·</span>
              <span>{stats.rtt_ms !== null ? `${stats.rtt_ms} ms` : "--"}</span>
              {stats.battery_percent !== null && (
                <>
                  <span className="hud-sep" aria-hidden="true">·</span>
                  <span className="hud-battery">
                    {stats.battery_percent}%
                    {stats.charging ? <BoltIcon size={11} /> : null}
                  </span>
                </>
              )}
              {stats.auto_quality_active && (
                <>
                  <span className="hud-sep" aria-hidden="true">·</span>
                  <span>Auto</span>
                </>
              )}
              {(stats.thermal_warning || stats.thermal_throttled) && (
                <>
                  <span className="hud-sep" aria-hidden="true">·</span>
                  <span>{stats.thermal_throttled ? "Warm · capped" : "Warm"}</span>
                </>
              )}
            </div>
          )}

          {qrPairing ? (
            <div className="qr-overlay" role="dialog" aria-label="QR Code Pairing">
              <div className="qr-card">
                <div className="qr-card-head">
                  <span className="qr-card-title">Scan from Coherence Mobile</span>
                  <button
                    type="button"
                    className="btn btn-soft btn-circle qr-close-btn"
                    onClick={() => void handleToggleQrPairing()}
                    aria-label="Close QR code"
                  >
                    <CloseIcon size={13} />
                  </button>
                </div>
                <div className="qr-frame">
                  <img
                    className="qr-image"
                    src={`data:image/svg+xml;utf8,${encodeURIComponent(qrPairing.qr_svg)}`}
                    alt="QR code for pairing Coherence Mobile over Wi-Fi"
                  />
                </div>
                <p className="qr-card-sub">
                  Open Coherence Mobile and tap <strong>Scan Desktop QR</strong>.
                </p>
                <span className="qr-card-meta">
                  {qrPairing.hosts.join(" · ")}:{qrPairing.port}
                </span>
              </div>
            </div>
          ) : pinPrompt ? (
            <div className="qr-overlay" role="dialog" aria-modal="true" aria-label="Enter Wi-Fi PIN">
              <form className="pin-modal-card" onSubmit={(e) => void handleSubmitPinPrompt(e)}>
                <div className="qr-card-head">
                  <span className="pin-modal-title-row">
                    <span className="pin-modal-icon-badge" aria-hidden="true">
                      <LockIcon size={14} />
                    </span>
                    <span className="qr-card-title">Enter Wi-Fi PIN</span>
                  </span>
                  <button
                    type="button"
                    className="btn btn-soft btn-circle qr-close-btn"
                    onClick={() => setPinPrompt(null)}
                    aria-label="Cancel PIN prompt"
                  >
                    <CloseIcon size={13} />
                  </button>
                </div>

                <p className="pin-modal-sub">
                  Enter the PIN shown on <strong>{pinPrompt.deviceName}</strong> ({pinPrompt.address}).
                </p>

                <input
                  ref={pinModalInputRef}
                  id="wifi-pin-modal"
                  type="text"
                  inputMode="numeric"
                  maxLength={8}
                  value={wifiPin}
                  onChange={(e) => {
                    const digits = e.currentTarget.value.replace(/[^0-9]/g, "");
                    setActionError(null);
                    setWifiPin(digits);
                  }}
                  placeholder="••••••"
                  aria-label="Wi-Fi pairing PIN"
                  autoComplete="off"
                  className={`pin-modal-input${
                    errorText && errorText.toLowerCase().includes("pin")
                      ? " pin-modal-input-error"
                      : ""
                  }`}
                />

                {errorText && errorText.toLowerCase().includes("pin") ? (
                  <p className="pin-modal-error" role="alert">
                    {errorText}. Check Settings → Connection PIN on your phone.
                  </p>
                ) : (
                  <span className="qr-card-meta">
                    Visible on Coherence Mobile standby or Settings → Connection PIN
                  </span>
                )}

                <div className="pin-modal-actions">
                  <button
                    type="button"
                    className="btn pin-modal-cancel"
                    onClick={() => setPinPrompt(null)}
                  >
                    Cancel
                  </button>
                  <button
                    type="submit"
                    className="btn pin-modal-submit"
                    disabled={isConnecting || wifiPin.trim().length < 4}
                  >
                    {isConnecting ? "Connecting…" : "Connect"}
                  </button>
                </div>
              </form>
            </div>
          ) : showWifiRadar ? (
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
              onSelectDevice={handleSelectRadarDevice}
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
                Reconnecting automatically. Coherence Camera holds your standby logo in the meantime.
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
                {stats.active_lens === "front" ? "Front" : "Back"} camera ·{" "}
                {quality === "custom"
                  ? `${customQuality.height === 2160 ? "4K" : `${customQuality.height}p`} ${customQuality.fps} fps`
                  : QUALITY_PRESETS[quality].name}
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
            (paused || !previewVisible) && (
              <div className="stage-message">
                <p className="stage-title">{paused ? "Video paused" : "Preview paused"}</p>
                <p className="stage-sub">
                  {paused
                    ? "Coherence Camera holds your standby logo while audio & session stay live."
                    : "Stream continues running while preview rendering is off."}
                </p>
                {paused && (
                  <button
                    type="button"
                    className="btn stage-start-btn"
                    onClick={() => void handleTogglePaused(false)}
                  >
                    Resume Video
                  </button>
                )}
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
                  <div
                    className={`pin-input-wrap${
                      errorText && errorText.toLowerCase().includes("pin")
                        ? " pin-input-wrap-error"
                        : ""
                    }`}
                  >
                    <LockIcon size={13} className="pin-input-icon" />
                    <input
                      id="wifi-pin"
                      name="wifiPin"
                      type="text"
                      inputMode="numeric"
                      maxLength={8}
                      className="ip-input pin-input"
                      value={wifiPin}
                      onChange={(e) => {
                        const digits = e.currentTarget.value.replace(/[^0-9]/g, "");
                        setActionError(null);
                        setWifiPin(digits);
                      }}
                      placeholder="PIN"
                      aria-label="Wi-Fi pairing PIN"
                      autoComplete="off"
                    />
                    {wifiPin.length > 0 && (
                      <button
                        type="button"
                        className="pin-clear-btn"
                        onClick={() => {
                          setActionError(null);
                          setWifiPin("");
                        }}
                        aria-label="Clear PIN"
                        title="Clear PIN"
                      >
                        <CloseIcon size={11} />
                      </button>
                    )}
                  </div>
                )}
                <button
                  type="button"
                  className={`btn btn-circle ${qrPairing ? "btn-primary" : "btn-soft"}`}
                  onClick={() => void handleToggleQrPairing()}
                  disabled={qrBusy || isConnecting}
                  aria-pressed={Boolean(qrPairing)}
                  aria-label="Pair with QR code"
                  title="Pair with QR code (for AP isolation / blocked multicast)"
                >
                  <QrCodeIcon size={15} />
                </button>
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
                customConfig={customQuality}
                autoAdapt={autoAdapt}
                supportedResolutions={stats.supported_resolutions ?? []}
                onSelectPreset={(next) => void handleQualityPresetChange(next)}
                onSelectCustom={(next) => void handleCustomQualityChange(next)}
                onToggleAutoAdapt={() => setAutoAdapt((v) => !v)}
              />
              <AudioPopover
                audioEnabled={stats.audio_enabled}
                audioLevel={stats.audio_level}
                audioSource={stats.audio_source}
                outputs={audioOutputs}
                target={audioTarget}
                gain={audioGain}
                isWindows={Boolean(vcamStatus?.supported && vcamStatus.camera_mode !== "v4l2loopback")}
                vbCableBusy={vbCableBusy}
                onRefreshOutputs={refreshAudioOutputs}
                onToggleAudio={() => void handleToggleAudio()}
                onChangeTarget={setAudioTarget}
                onChangeGain={setAudioGain}
                onChangeAudioSource={(src) => void handleAudioSourceChange(src)}
                onInstallVbCable={() => void handleInstallVbCable()}
              />
              {stats.transport === "usb" && stats.wifi_ip && (
                <button
                  type="button"
                  className="btn btn-soft"
                  onClick={() => void handleSwitchToWifi()}
                  title={`Switch session to Wi-Fi (${stats.wifi_ip})`}
                >
                  <WifiIcon size={14} />
                  <span>Switch to Wi-Fi</span>
                </button>
              )}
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
              <div className="dock-cluster">
                <button
                  type="button"
                  className="btn btn-soft dock-lens-btn"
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
                  className={`btn ${stats.rotation_offset > 0 ? "btn-primary dock-rot-btn" : "btn-soft btn-circle"}`}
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
                  ref={tuneButtonRef}
                  type="button"
                  className={`btn btn-circle ${tuneOpen ? "btn-primary" : "btn-soft"}`}
                  onClick={() => setTuneOpen((v) => !v)}
                  aria-pressed={tuneOpen}
                  aria-haspopup="dialog"
                  aria-label="Toggle camera tuning & driver settings"
                  title="Optics, framing, look & virtual camera"
                >
                  <SlidersIcon size={15} />
                </button>
              </div>

              <span className="dock-sep" aria-hidden="true" />

              <div className="dock-cluster">
                <QualityPopover
                  value={quality}
                  customConfig={customQuality}
                  autoAdapt={autoAdapt}
                  supportedResolutions={stats.supported_resolutions ?? []}
                  onSelectPreset={(next) => void handleQualityPresetChange(next)}
                  onSelectCustom={(next) => void handleCustomQualityChange(next)}
                  onToggleAutoAdapt={() => setAutoAdapt((v) => !v)}
                />
                <AudioPopover
                  audioEnabled={stats.audio_enabled}
                  audioLevel={stats.audio_level}
                  audioSource={stats.audio_source}
                  outputs={audioOutputs}
                  target={audioTarget}
                  gain={audioGain}
                  isWindows={Boolean(vcamStatus?.supported && vcamStatus.camera_mode !== "v4l2loopback")}
                  vbCableBusy={vbCableBusy}
                  onRefreshOutputs={refreshAudioOutputs}
                  onToggleAudio={() => void handleToggleAudio()}
                  onChangeTarget={setAudioTarget}
                  onChangeGain={setAudioGain}
                  onChangeAudioSource={(src) => void handleAudioSourceChange(src)}
                  onInstallVbCable={() => void handleInstallVbCable()}
                />
              </div>

              <span className="dock-sep" aria-hidden="true" />

              <button
                type="button"
                className={`btn btn-circle ${paused ? "btn-primary" : "btn-soft"}`}
                onClick={() => void handleTogglePaused()}
                aria-pressed={paused}
                aria-label={paused ? "Resume video stream" : "Pause video on standby slate"}
                title={paused ? "Resume video" : "Pause video (hold standby logo)"}
              >
                {paused ? <PlayIcon size={14} /> : <PauseIcon size={14} />}
              </button>
            </div>

            <div className="active-controls-right">
              <button
                type="button"
                className="btn btn-primary dock-stop-btn"
                onClick={() => void handleStopStream()}
              >
                <span className="dock-stop-full">Stop Stream</span>
                <span className="dock-stop-compact">Stop</span>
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

        <TunePopover
          anchorRef={tuneButtonRef}
          open={isStreaming && tuneOpen}
          onClose={() => setTuneOpen(false)}
          stats={stats}
          decoderPref={decoderPref}
          hevcSupported={hevcSupported}
          aspectRatio={aspectRatio}
          framingMode={framingMode}
          brightness={brightness}
          contrast={contrast}
          warmth={warmth}
          vcamStatus={vcamStatus}
          vcamBusy={vcamBusy}
          onDemand={onDemand}
          thermalGuard={thermalGuard}
          matchVcamRes={matchVcamRes}
          vcamConsumers={vcamConsumers}
          onTriggerFocus={() => void handleTriggerFocus()}
          onZoomChange={(z) => void handleZoomChange(z)}
          onExposureChange={(ev) => void handleExposureChange(ev)}
          onOrientationLock={(mode) => void handleOrientationLock(mode)}
          onDecoderPrefChange={setDecoderPref}
          onCodecChange={(c) => void handleCodecChange(c)}
          onAspectRatioChange={setAspectRatio}
          onFramingModeChange={setFramingMode}
          onBrightnessChange={setBrightness}
          onContrastChange={setContrast}
          onWarmthChange={setWarmth}
          onResetLook={() => {
            setAspectRatio("original");
            setFramingMode("fit");
            setBrightness(0);
            setContrast(1);
            setWarmth(0);
          }}
          onInstallVcamMode={(mode) => void handleInstallVcamMode(mode)}
          onToggleOnDemand={() => setOnDemand((v) => !v)}
          onToggleThermalGuard={() => setThermalGuard((v) => !v)}
          onToggleMatchVcamRes={() => setMatchVcamRes((v) => !v)}
        />

        {vcamStatus?.needs_browser_restart && (
          <div className="notice-banner" role="status">
            <span>{vcamStatus.message}</span>
            <button
              type="button"
              className="notice-action-btn"
              onClick={() => void refreshVcamStatus()}
            >
              Recheck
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
