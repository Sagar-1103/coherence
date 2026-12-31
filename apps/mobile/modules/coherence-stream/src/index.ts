import { requireOptionalNativeModule, requireNativeViewManager } from "expo-modules-core";
import type { ViewProps } from "react-native";

export interface StreamOptions {
  width?: number;
  height?: number;
  fps?: number;
  bitrate?: number;
  port?: number;
  facing?: "front" | "back";
}

export interface StreamStatus {
  state: "idle" | "listening" | "connected" | "streaming" | "error";
  streaming?: boolean;
  paused?: boolean;
  torchEnabled?: boolean;
  clientIp?: string | null;
  localIp?: string | null;
  port: number;
  width: number;
  height: number;
  fps: number;
  bitrate?: number;
  activeLens: "front" | "back";
  mirror?: boolean;
  audioEnabled?: boolean;
  audioSource?: "camcorder" | "mic" | "voice_communication";
  codec?: "h264" | "hevc";
  hevcSupported?: boolean;
  supportedResolutions?: Array<{ width: number; height: number; fps: number }>;
  rotationOffset?: number;
  orientationLock?: "auto" | "portrait" | "landscape";
  zoomRatio?: number;
  maxZoom?: number;
  exposureEv?: number;
  exposureMin?: number;
  exposureMax?: number;
  thermalWarning?: boolean;
  authPin?: string | null;
  error?: string | null;
}

export interface StreamPermissionRequest {
  kind?: "camera" | "audio";
  width: number;
  height: number;
  fps: number;
  bitrate: number;
  facing: "front" | "back";
}

interface CoherenceStreamNativeModule {
  startListening(port?: number): Promise<void>;
  stopListening(): Promise<void>;
  shutdownApp(): Promise<void>;
  disconnectClient(): Promise<void>;
  startStream(options?: StreamOptions): Promise<void>;
  stopStream(): Promise<void>;
  switchCamera(facing?: string): Promise<void>;
  setTorch(enabled: boolean): Promise<void>;
  setPaused(paused: boolean): Promise<void>;
  setMirror(enabled: boolean): Promise<void>;
  setAudioEnabled(enabled: boolean): Promise<void>;
  setAudioSource(source: "camcorder" | "mic" | "voice_communication"): Promise<void>;
  setCodec(codec: "h264" | "hevc"): Promise<void>;
  setRotationOffset(degrees: number): Promise<void>;
  setOrientationLock(mode: "auto" | "portrait" | "landscape"): Promise<void>;
  setZoom(ratio: number): Promise<void>;
  setExposure(ev: number): Promise<void>;
  triggerFocus(): Promise<void>;
  setAuthPin(pin: string | null): Promise<void>;
  pairWithDesktop(payloadUri: string): Promise<{ host: string; port: number }>;
  requestIdr(): Promise<void>;
  setQuality(options?: StreamOptions): Promise<void>;
  getStatus(): StreamStatus;
  getLocalIpAddress(): string | null;
  getSystemInsets(): { top: number; bottom: number };
  addListener(eventName: "onStatusChange", listener: (status: StreamStatus) => void): { remove: () => void };
  addListener(
    eventName: "onPermissionRequired",
    listener: (req: StreamPermissionRequest) => void
  ): { remove: () => void };
}

export const CoherenceStream =
  requireOptionalNativeModule<CoherenceStreamNativeModule>("CoherenceStream");

export interface CoherencePreviewProps extends ViewProps {
  active?: boolean;
  mirrored?: boolean;
}

export const CoherencePreviewView = CoherenceStream
  ? requireNativeViewManager<CoherencePreviewProps>("CoherenceStream")
  : null;

export interface CoherenceQrScannerProps extends ViewProps {
  active?: boolean;
  onQrScanned?: (event: { nativeEvent: { payload: string } }) => void;
}

export const CoherenceQrScannerView = CoherenceStream
  ? requireNativeViewManager<CoherenceQrScannerProps>("CoherenceStream", "CoherenceQrScannerView")
  : null;
