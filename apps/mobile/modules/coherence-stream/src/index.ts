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
  state: "idle" | "listening" | "connected" | "error";
  clientIp?: string | null;
  localIp?: string | null;
  port: number;
  width: number;
  height: number;
  fps: number;
  activeLens: "front" | "back";
  error?: string | null;
}

interface CoherenceStreamNativeModule {
  startServer(options?: StreamOptions): Promise<void>;
  stopServer(): Promise<void>;
  switchCamera(facing?: string): Promise<void>;
  setTorch(enabled: boolean): Promise<void>;
  requestIdr(): Promise<void>;
  getLocalIpAddress(): string | null;
  addListener(eventName: "onStatusChange", listener: (status: StreamStatus) => void): { remove: () => void };
}

export const CoherenceStream =
  requireOptionalNativeModule<CoherenceStreamNativeModule>("CoherenceStream");

export interface CoherencePreviewProps extends ViewProps {
  active?: boolean;
}

export const CoherencePreviewView = CoherenceStream
  ? requireNativeViewManager<CoherencePreviewProps>("CoherenceStream")
  : null;
