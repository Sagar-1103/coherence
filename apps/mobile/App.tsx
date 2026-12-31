import { useCallback, useEffect, useRef, useState } from "react";
import { StatusBar } from "expo-status-bar";
import {
  AccessibilityInfo,
  Animated,
  AppState,
  Easing,
  Image,
  PermissionsAndroid,
  Platform,
  Pressable,
  ScrollView,
  StatusBar as RNStatusBar,
  StyleSheet,
  Switch,
  Text,
  View,
} from "react-native";
import {
  colors,
  motion,
  radii,
  shadows,
  spacing,
  typography,
} from "@coherence/theme";
import {
  CoherencePreviewView,
  CoherenceQrScannerView,
  CoherenceStream,
  type StreamStatus,
} from "./modules/coherence-stream/src";

const logoSource = require("./assets/coherence-logo.png");

type MobileTab = "camera" | "settings";

interface VideoConfigState {
  width: number;
  height: number;
  fps: number;
  bitrate: number;
}

const VIDEO_PRESETS: ReadonlyArray<{
  id: string;
  label: string;
  subtitle: string;
  config: VideoConfigState;
}> = [
  {
    id: "saver",
    label: "480p Saver",
    subtitle: "30 fps · 1.5 Mbps · Lowest Wi-Fi load & battery",
    config: { width: 848, height: 480, fps: 30, bitrate: 1_500_000 },
  },
  {
    id: "smooth",
    label: "720p Fast",
    subtitle: "30 fps · 2.5 Mbps · Lowest lag on weak Wi-Fi",
    config: { width: 1280, height: 720, fps: 30, bitrate: 2_500_000 },
  },
  {
    id: "balanced",
    label: "720p Balanced",
    subtitle: "30 fps · 4 Mbps · Everyday video calls",
    config: { width: 1280, height: 720, fps: 30, bitrate: 4_000_000 },
  },
  {
    id: "smooth60",
    label: "720p 60 fps",
    subtitle: "60 fps · 4.5 Mbps · Extra-smooth motion",
    config: { width: 1280, height: 720, fps: 60, bitrate: 4_500_000 },
  },
  {
    id: "hd",
    label: "1080p HD",
    subtitle: "30 fps · 6 Mbps · Crisp Full HD for meetings",
    config: { width: 1920, height: 1080, fps: 30, bitrate: 6_000_000 },
  },
  {
    id: "hd_sharp",
    label: "1080p Max",
    subtitle: "30 fps · 8.5 Mbps · Best 1080p detail (USB / 5 GHz)",
    config: { width: 1920, height: 1080, fps: 30, bitrate: 8_500_000 },
  },
  {
    id: "hd60",
    label: "1080p 60 fps",
    subtitle: "60 fps · 11 Mbps · Fluid Full HD (USB / 5 GHz)",
    config: { width: 1920, height: 1080, fps: 60, bitrate: 11_000_000 },
  },
  {
    id: "qhd",
    label: "1440p QHD",
    subtitle: "30 fps · 14 Mbps · Ultra-sharp OBS crop headroom",
    config: { width: 2560, height: 1440, fps: 30, bitrate: 14_000_000 },
  },
  {
    id: "uhd",
    label: "4K UHD",
    subtitle: "30 fps · 20 Mbps · Max detail over USB / HEVC",
    config: { width: 3840, height: 2160, fps: 30, bitrate: 20_000_000 },
  },
];

function FlipGlyph({ color }: { color: string }) {
  return (
    <View style={glyphStyles.flipBox}>
      <View style={[glyphStyles.flipArcTop, { borderColor: color }]} />
      <View style={[glyphStyles.flipArrowRight, { borderLeftColor: color }]} />
      <View style={[glyphStyles.flipDot, { backgroundColor: color }]} />
      <View style={[glyphStyles.flipArcBottom, { borderColor: color }]} />
      <View style={[glyphStyles.flipArrowLeft, { borderRightColor: color }]} />
    </View>
  );
}

function RotateGlyph({ color }: { color: string }) {
  return (
    <View style={glyphStyles.rotBox}>
      <View style={[glyphStyles.rotFrame, { borderColor: color }]} />
      <View style={[glyphStyles.rotCornerArm, { borderColor: color }]} />
      <View style={[glyphStyles.rotArrowDown, { borderTopColor: color }]} />
    </View>
  );
}

function MirrorGlyph({ color }: { color: string }) {
  return (
    <View style={glyphStyles.mirrorBox}>
      <View style={[glyphStyles.mirrorTriLeft, { borderLeftColor: color }]} />
      <View style={[glyphStyles.mirrorAxis, { backgroundColor: color }]} />
      <View style={[glyphStyles.mirrorTriRight, { borderRightColor: color }]} />
    </View>
  );
}

function TorchGlyph({ color, active }: { color: string; active: boolean }) {
  return (
    <View style={glyphStyles.boltWrap}>
      <View
        style={[
          glyphStyles.boltTop,
          { borderBottomColor: color, opacity: active ? 1 : 0.9 },
        ]}
      />
      <View
        style={[
          glyphStyles.boltBottom,
          { borderTopColor: color, opacity: active ? 1 : 0.9 },
        ]}
      />
    </View>
  );
}

function CameraTabGlyph({ color }: { color: string }) {
  return (
    <View style={glyphStyles.tabCamWrap}>
      <View style={[glyphStyles.tabCamBump, { backgroundColor: color }]} />
      <View style={[glyphStyles.tabCamBody, { borderColor: color }]}>
        <View style={[glyphStyles.tabCamLens, { borderColor: color }]} />
      </View>
    </View>
  );
}

function SlidersTabGlyph({ color }: { color: string }) {
  return (
    <View style={glyphStyles.slidersWrap}>
      <View style={[glyphStyles.sliderLine, { backgroundColor: color }]}>
        <View style={[glyphStyles.sliderKnobLeft, { backgroundColor: color }]} />
      </View>
      <View style={[glyphStyles.sliderLine, { backgroundColor: color }]}>
        <View style={[glyphStyles.sliderKnobRight, { backgroundColor: color }]} />
      </View>
    </View>
  );
}

const defaultTopInset =
  Platform.OS === "android" ? (RNStatusBar.currentHeight ?? 24) : 44;
const defaultBottomInset = Platform.OS === "android" ? 24 : 20;

export default function App() {
  const [activeTab, setActiveTab] = useState<MobileTab>("camera");
  const [tabTrackWidth, setTabTrackWidth] = useState(0);
  const [insets, setInsets] = useState(() => {
    const nativeInsets = CoherenceStream?.getSystemInsets();
    return {
      top: Math.max(nativeInsets?.top ?? 0, defaultTopInset),
      bottom: Math.max(nativeInsets?.bottom ?? 0, defaultBottomInset),
    };
  });
  const [videoConfig, setVideoConfig] = useState<VideoConfigState>({
    width: 1280,
    height: 720,
    fps: 30,
    bitrate: 2_500_000,
  });
  const [status, setStatus] = useState<StreamStatus>(() => {
    const existing = CoherenceStream?.getStatus();
    if (existing) return existing;
    return {
      state: "idle",
      port: 47470,
      width: 1280,
      height: 720,
      fps: 30,
      bitrate: 2_500_000,
      activeLens: "back",
      mirror: false,
      rotationOffset: 0,
      localIp: CoherenceStream?.getLocalIpAddress() ?? null,
    };
  });
  const [mirror, setMirror] = useState(() => CoherenceStream?.getStatus()?.mirror ?? false);
  const [audioEnabled, setAudioEnabled] = useState(
    () => CoherenceStream?.getStatus()?.audioEnabled ?? false
  );
  const [audioSource, setAudioSource] = useState<"camcorder" | "mic" | "voice_communication">(
    () => CoherenceStream?.getStatus()?.audioSource ?? "camcorder"
  );
  const [videoCodec, setVideoCodec] = useState<"h264" | "hevc">(
    () => CoherenceStream?.getStatus()?.codec ?? "h264"
  );
  const [rotationOffset, setRotationOffset] = useState(
    () => CoherenceStream?.getStatus()?.rotationOffset ?? 0
  );
  const [torchOn, setTorchOn] = useState(
    () => CoherenceStream?.getStatus()?.torchEnabled ?? false
  );
  const [paused, setPaused] = useState(
    () => CoherenceStream?.getStatus()?.paused ?? false
  );
  const [dimmed, setDimmed] = useState(false);
  const [appForeground, setAppForeground] = useState(AppState.currentState === "active");
  const [orientationLock, setOrientationLock] = useState<"auto" | "portrait" | "landscape">(
    () => CoherenceStream?.getStatus()?.orientationLock ?? "auto"
  );
  const [zoomRatio, setZoomRatio] = useState(() => CoherenceStream?.getStatus()?.zoomRatio ?? 1);
  const [exposureEv, setExposureEv] = useState(() => CoherenceStream?.getStatus()?.exposureEv ?? 0);
  const [authPin, setAuthPin] = useState<string | null>(() => CoherenceStream?.getStatus()?.authPin ?? null);
  const [permissionError, setPermissionError] = useState<string | null>(null);
  const [qrScannerOpen, setQrScannerOpen] = useState(false);
  const [qrPairingBusy, setQrPairingBusy] = useState(false);

  const lastTapRef = useRef(0);
  const shutterScale = useRef(new Animated.Value(1)).current;
  const tabThumbX = useRef(new Animated.Value(0)).current;
  const settingsReveal = useRef(new Animated.Value(0)).current;
  const [splashMounted, setSplashMounted] = useState(true);
  const [splashExiting, setSplashExiting] = useState(false);
  const splashOpacity = useRef(new Animated.Value(1)).current;
  const splashLockupOpacity = useRef(new Animated.Value(0)).current;
  const splashLockupScale = useRef(new Animated.Value(0.95)).current;

  useEffect(() => {
    let cancelled = false;
    let exitTimer: ReturnType<typeof setTimeout> | null = null;
    let enterAnim: Animated.CompositeAnimation | null = null;
    let exitAnim: Animated.CompositeAnimation | null = null;

    const runSplash = async () => {
      const reduced = await AccessibilityInfo.isReduceMotionEnabled().catch(() => false);
      if (cancelled) return;

      if (reduced) {
        splashLockupScale.setValue(1);
        enterAnim = Animated.timing(splashLockupOpacity, {
          toValue: 1,
          duration: 180,
          easing: Easing.out(Easing.cubic),
          useNativeDriver: true,
        });
      } else {
        enterAnim = Animated.parallel([
          Animated.timing(splashLockupOpacity, {
            toValue: 1,
            duration: 280,
            easing: Easing.out(Easing.cubic),
            useNativeDriver: true,
          }),
          Animated.timing(splashLockupScale, {
            toValue: 1,
            duration: 300,
            easing: Easing.out(Easing.cubic),
            useNativeDriver: true,
          }),
        ]);
      }
      enterAnim.start();

      exitTimer = setTimeout(() => {
        if (cancelled) return;
        setSplashExiting(true);
        exitAnim = Animated.parallel([
          Animated.timing(splashOpacity, {
            toValue: 0,
            duration: 220,
            easing: Easing.out(Easing.cubic),
            useNativeDriver: true,
          }),
          ...(reduced
            ? []
            : [
                Animated.timing(splashLockupScale, {
                  toValue: 0.985,
                  duration: 220,
                  easing: Easing.out(Easing.cubic),
                  useNativeDriver: true,
                }),
              ]),
        ]);
        exitAnim.start(({ finished }) => {
          if (finished && !cancelled) {
            setSplashMounted(false);
          }
        });
      }, 520);
    };

    void runSplash();

    return () => {
      cancelled = true;
      if (exitTimer) clearTimeout(exitTimer);
      enterAnim?.stop();
      exitAnim?.stop();
    };
  }, [splashLockupOpacity, splashLockupScale, splashOpacity]);

  const refreshInsets = useCallback(() => {
    if (!CoherenceStream) return;
    const next = CoherenceStream.getSystemInsets();
    setInsets((prev) => {
      const top = Math.max(next.top, defaultTopInset);
      const bottom = Math.max(next.bottom, defaultBottomInset);
      if (prev.top === top && prev.bottom === bottom) return prev;
      return { top, bottom };
    });
  }, []);

  const applyNativeStatus = useCallback((next: StreamStatus) => {
    setStatus(next);
    if (typeof next.mirror === "boolean") {
      setMirror(next.mirror);
    }
    if (typeof next.audioEnabled === "boolean") {
      setAudioEnabled(next.audioEnabled);
    }
    if (next.audioSource) {
      setAudioSource(next.audioSource);
    }
    if (next.codec) {
      setVideoCodec(next.codec);
    }
    if (typeof next.rotationOffset === "number") {
      setRotationOffset(next.rotationOffset);
    }
    if (next.orientationLock) {
      setOrientationLock(next.orientationLock);
    }
    if (typeof next.zoomRatio === "number") {
      setZoomRatio(next.zoomRatio);
    }
    if (typeof next.exposureEv === "number") {
      setExposureEv(next.exposureEv);
    }
    if (next.authPin !== undefined) {
      setAuthPin(next.authPin);
    }
    if (next.width > 0 && next.height > 0 && next.fps > 0) {
      setVideoConfig((prev) => ({
        width: next.width,
        height: next.height,
        fps: next.fps,
        bitrate: next.bitrate ?? prev.bitrate,
      }));
    }
    if (typeof next.paused === "boolean") {
      setPaused(next.paused);
    }
    if (typeof next.torchEnabled === "boolean") {
      setTorchOn(next.torchEnabled);
    }
    if (next.state !== "streaming") {
      setTorchOn(false);
      setPaused(false);
      setDimmed(false);
    }
    if (next.state === "connected" || next.state === "streaming") {
      setQrScannerOpen(false);
    }
  }, []);

  useEffect(() => {
    refreshInsets();
    const raf = requestAnimationFrame(refreshInsets);

    const stream = CoherenceStream;
    if (!stream) {
      return () => cancelAnimationFrame(raf);
    }

    const requestNotificationPerm = async () => {
      if (Platform.OS === "android" && Number(Platform.Version) >= 33) {
        try {
          await PermissionsAndroid.request(
            PermissionsAndroid.PERMISSIONS.POST_NOTIFICATIONS
          );
        } catch {
          // Foreground service remains active even if notification shade permission is declined.
        }
      }
    };

    const statusSub = stream.addListener("onStatusChange", applyNativeStatus);

    const permSub = stream.addListener(
      "onPermissionRequired",
      async (req) => {
        setPermissionError(null);
        if (req.kind === "audio") {
          if (Platform.OS === "android") {
            const granted = await PermissionsAndroid.request(
              PermissionsAndroid.PERMISSIONS.RECORD_AUDIO
            );
            if (granted !== PermissionsAndroid.RESULTS.GRANTED) {
              setAudioEnabled(false);
              setPermissionError("Microphone permission is required for phone audio.");
              return;
            }
          }
          setAudioEnabled(true);
          await stream.setAudioEnabled(true);
          return;
        }
        if (Platform.OS === "android") {
          const granted = await PermissionsAndroid.request(
            PermissionsAndroid.PERMISSIONS.CAMERA
          );
          if (granted !== PermissionsAndroid.RESULTS.GRANTED) {
            setPermissionError("Camera permission is required to stream.");
            return;
          }
        }
        await stream.startStream({
          width: req.width,
          height: req.height,
          fps: req.fps,
          bitrate: req.bitrate,
          facing: req.facing,
        });
      }
    );

    const appStateSub = AppState.addEventListener("change", (nextState) => {
      const active = nextState === "active";
      setAppForeground(active);
      if (active) {
        refreshInsets();
        applyNativeStatus(stream.getStatus());
      }
    });

    const current = stream.getStatus();
    if (current.state === "idle") {
      void requestNotificationPerm().then(() => stream.startListening(47470));
    } else {
      applyNativeStatus(current);
    }

    return () => {
      cancelAnimationFrame(raf);
      statusSub.remove();
      permSub.remove();
      appStateSub.remove();
    };
  }, [applyNativeStatus, refreshInsets]);

  const isResolutionSupported = useCallback(
    (w: number, h: number, fps: number) => {
      const list = status.supportedResolutions;
      if (!list || list.length === 0) return h <= 1080;
      return list.some((opt) => opt.width === w && opt.height === h && opt.fps >= fps);
    },
    [status.supportedResolutions]
  );

  const tabSegmentWidth = tabTrackWidth > 6 ? (tabTrackWidth - 6) / 2 : 0;

  useEffect(() => {
    if (tabSegmentWidth > 0) {
      Animated.spring(tabThumbX, {
        toValue: activeTab === "camera" ? 0 : tabSegmentWidth,
        useNativeDriver: true,
        damping: 24,
        stiffness: 380,
        mass: 0.9,
      }).start();
    }

    if (activeTab === "settings") {
      settingsReveal.setValue(0);
      Animated.timing(settingsReveal, {
        toValue: 1,
        duration: 180,
        easing: Easing.bezier(0.23, 1, 0.32, 1),
        useNativeDriver: true,
      }).start();
    }
  }, [activeTab, tabSegmentWidth, tabThumbX, settingsReveal]);

  const isStreaming = status.state === "streaming";
  const isConnected = status.state === "connected" || Boolean(status.clientIp);
  const backgroundActive = status.state !== "idle";
  const canStartOrStop = Boolean(CoherenceStream) && (isConnected || isStreaming);
  const bitrateMbps = (videoConfig.bitrate / 1_000_000).toFixed(1);

  function animateShutter(toValue: number) {
    Animated.spring(shutterScale, {
      toValue,
      useNativeDriver: true,
      damping: motion.spring.damping,
      stiffness: motion.spring.stiffness,
      mass: motion.spring.mass,
    }).start();
  }

  async function applyVideoConfig(next: VideoConfigState) {
    setVideoConfig(next);
    if (!CoherenceStream) return;
    await CoherenceStream.setQuality({
      width: next.width,
      height: next.height,
      fps: next.fps,
      bitrate: next.bitrate,
    });
  }

  async function handleToggleStream() {
    if (!CoherenceStream) return;
    setPermissionError(null);

    if (isStreaming) {
      await CoherenceStream.stopStream();
      return;
    }

    if (!isConnected) {
      return;
    }

    if (Platform.OS === "android") {
      const granted = await PermissionsAndroid.request(
        PermissionsAndroid.PERMISSIONS.CAMERA
      );
      if (granted !== PermissionsAndroid.RESULTS.GRANTED) {
        setPermissionError("Camera permission is required to stream.");
        return;
      }
    }

    await CoherenceStream.startStream({
      width: videoConfig.width,
      height: videoConfig.height,
      fps: videoConfig.fps,
      bitrate: videoConfig.bitrate,
      port: 47470,
      facing: status.activeLens,
    });
  }

  async function handleDisconnectDesktop() {
    if (!CoherenceStream || !isConnected) return;
    setTorchOn(false);
    setDimmed(false);
    await CoherenceStream.disconnectClient();
  }

  async function handleToggleBackgroundService(enabled: boolean) {
    if (!CoherenceStream) return;
    setPermissionError(null);
    if (enabled) {
      await CoherenceStream.startListening(47470);
    } else {
      setTorchOn(false);
      setDimmed(false);
      setQrScannerOpen(false);
      await CoherenceStream.stopListening();
    }
  }

  async function handleQuitApp() {
    if (!CoherenceStream) return;
    setTorchOn(false);
    setDimmed(false);
    setQrScannerOpen(false);
    await CoherenceStream.shutdownApp();
  }

  async function handleOpenQrScanner() {
    if (!CoherenceStream || isConnected) return;
    setPermissionError(null);
    if (Platform.OS === "android") {
      const granted = await PermissionsAndroid.request(
        PermissionsAndroid.PERMISSIONS.CAMERA
      );
      if (granted !== PermissionsAndroid.RESULTS.GRANTED) {
        setPermissionError("Camera permission is required to scan the desktop QR code.");
        return;
      }
    }
    setQrScannerOpen(true);
  }

  async function handleQrScanned(event: { nativeEvent: { payload: string } }) {
    if (!CoherenceStream || qrPairingBusy) return;
    const payload = event.nativeEvent?.payload;
    if (!payload) return;
    setQrPairingBusy(true);
    setQrScannerOpen(false);
    setPermissionError(null);
    try {
      await CoherenceStream.pairWithDesktop(payload);
    } catch (e) {
      setPermissionError(
        e instanceof Error ? e.message : "Could not pair using scanned QR code."
      );
    } finally {
      setQrPairingBusy(false);
    }
  }

  async function handleSwitchLens(facing?: "front" | "back") {
    if (!CoherenceStream) return;
    setTorchOn(false);
    await CoherenceStream.switchCamera(facing);
  }

  async function handleRotateStep(targetDegrees?: number) {
    const next =
      typeof targetDegrees === "number"
        ? ((targetDegrees % 360) + 360) % 360
        : (rotationOffset + 90) % 360;
    setRotationOffset(next);
    if (!CoherenceStream) return;
    await CoherenceStream.setRotationOffset(next);
  }

  async function handleToggleMirror(force?: boolean) {
    const next = force ?? !mirror;
    setMirror(next);
    if (!CoherenceStream) return;
    await CoherenceStream.setMirror(next);
  }

  async function handleToggleAudio(force?: boolean) {
    const next = force ?? !audioEnabled;
    if (!CoherenceStream) {
      setAudioEnabled(next);
      return;
    }
    setPermissionError(null);
    if (next && Platform.OS === "android") {
      const granted = await PermissionsAndroid.request(
        PermissionsAndroid.PERMISSIONS.RECORD_AUDIO
      );
      if (granted !== PermissionsAndroid.RESULTS.GRANTED) {
        setAudioEnabled(false);
        setPermissionError("Microphone permission is required for phone audio.");
        return;
      }
    }
    setAudioEnabled(next);
    await CoherenceStream.setAudioEnabled(next);
  }

  async function handleSelectAudioSource(src: "camcorder" | "mic" | "voice_communication") {
    setAudioSource(src);
    if (!CoherenceStream) return;
    await CoherenceStream.setAudioSource(src);
  }

  async function handleSelectCodec(codec: "h264" | "hevc") {
    setVideoCodec(codec);
    if (!CoherenceStream) return;
    await CoherenceStream.setCodec(codec);
  }

  async function handleToggleTorch(force?: boolean) {
    if (!CoherenceStream || !isStreaming || status.activeLens === "front") return;
    const next = force ?? !torchOn;
    setTorchOn(next);
    await CoherenceStream.setTorch(next);
  }

  async function handleTogglePaused(force?: boolean) {
    if (!CoherenceStream || !isStreaming) return;
    const next = force ?? !paused;
    setPaused(next);
    await CoherenceStream.setPaused(next);
  }

  async function handleOrientationLockChange(mode: "auto" | "portrait" | "landscape") {
    setOrientationLock(mode);
    if (!CoherenceStream) return;
    await CoherenceStream.setOrientationLock(mode);
  }

  async function handleZoomChange(ratio: number) {
    const maxZ = Math.max(1, status.maxZoom ?? 4);
    const clamped = Math.round(Math.min(maxZ, Math.max(1, ratio)) * 10) / 10;
    setZoomRatio(clamped);
    if (!CoherenceStream) return;
    await CoherenceStream.setZoom(clamped);
  }

  async function handleExposureChange(ev: number) {
    const minEv = status.exposureMin ?? -6;
    const maxEv = status.exposureMax ?? 6;
    const clamped = Math.min(maxEv, Math.max(minEv, Math.round(ev)));
    setExposureEv(clamped);
    if (!CoherenceStream) return;
    await CoherenceStream.setExposure(clamped);
  }

  async function handleToggleAuthPin(enabled: boolean) {
    if (!CoherenceStream) return;
    await CoherenceStream.setAuthPin(enabled ? "RANDOM" : null);
    const updated = CoherenceStream.getStatus();
    setAuthPin(updated.authPin ?? null);
  }

  function handleDimmerPress() {
    const now = Date.now();
    if (now - lastTapRef.current < 320) {
      setDimmed(false);
    }
    lastTapRef.current = now;
  }

  const endpointLabel = status.localIp
    ? `${status.localIp}:${status.port}`
    : `USB :${status.port}`;

  const headerStatusText =
    status.state === "error" && status.error
      ? status.error
      : isStreaming && isConnected
        ? `Live · ${status.clientIp ?? "Desktop"}`
        : isConnected
          ? `Connected · ${status.clientIp ?? "Desktop"}`
          : status.state === "listening"
            ? `Not connected · ${endpointLabel}`
            : "Off";

  if (dimmed && isStreaming) {
    return (
      <Pressable
        style={styles.dimOverlay}
        onPress={handleDimmerPress}
        accessibilityRole="button"
        accessibilityLabel="Screen dimmed to save battery. Double-tap to wake."
      >
        <View style={styles.dimPill}>
          <View style={styles.dimDot} />
          <Text style={styles.dimText}>
            Streaming {videoConfig.height}p{videoConfig.fps} · Double-tap to wake
          </Text>
        </View>
        <StatusBar style="light" hidden />
      </Pressable>
    );
  }

  return (
    <View
      onLayout={refreshInsets}
      style={[
        styles.safeRoot,
        {
          paddingTop: insets.top + 8,
          paddingBottom: insets.bottom + 8,
        },
      ]}
    >
      <View style={styles.container}>
        <View style={styles.headerStack}>
          <View style={styles.topbar}>
            <View style={styles.brandRow}>
              <Image
                source={logoSource}
                style={styles.logo}
                resizeMode="contain"
                accessibilityLabel="Coherence logo"
              />
              <Text style={styles.title}>Coherence</Text>
            </View>

            <View style={styles.inlineStatusRow}>
              <View
                style={[
                  styles.statusDot,
                  status.state === "error"
                    ? styles.dotError
                    : isStreaming || isConnected
                      ? styles.dotConnected
                      : status.state === "listening"
                        ? styles.dotListening
                        : styles.dotIdle,
                ]}
              />
              <Text style={styles.inlineStatusText} numberOfLines={1}>
                {headerStatusText}
              </Text>
            </View>
          </View>

          <View
            style={styles.tabTrack}
            accessibilityRole="tablist"
            onLayout={(e) => setTabTrackWidth(e.nativeEvent.layout.width)}
          >
            {tabSegmentWidth > 0 && (
              <Animated.View
                pointerEvents="none"
                style={[
                  styles.tabSlider,
                  {
                    width: tabSegmentWidth,
                    transform: [{ translateX: tabThumbX }],
                  },
                ]}
              />
            )}
            <Pressable
              onPress={() => setActiveTab("camera")}
              accessibilityRole="tab"
              accessibilityState={{ selected: activeTab === "camera" }}
              style={styles.tabSegment}
            >
              <CameraTabGlyph
                color={
                  activeTab === "camera"
                    ? colors.ink.onSolid
                    : colors.ink.secondary
                }
              />
              <Text
                style={[
                  styles.tabSegmentText,
                  activeTab === "camera" && styles.tabSegmentTextActive,
                ]}
              >
                Camera
              </Text>
            </Pressable>
            <Pressable
              onPress={() => setActiveTab("settings")}
              accessibilityRole="tab"
              accessibilityState={{ selected: activeTab === "settings" }}
              style={styles.tabSegment}
            >
              <SlidersTabGlyph
                color={
                  activeTab === "settings"
                    ? colors.ink.onSolid
                    : colors.ink.secondary
                }
              />
              <Text
                style={[
                  styles.tabSegmentText,
                  activeTab === "settings" && styles.tabSegmentTextActive,
                ]}
              >
                Settings
              </Text>
            </Pressable>
          </View>
        </View>

        {activeTab === "camera" ? (
          <>
            <View style={styles.previewStage}>
              {isStreaming && CoherencePreviewView ? (
                <CoherencePreviewView
                  active={!dimmed && appForeground}
                  mirrored={status.activeLens === "front" ? false : mirror}
                  style={styles.previewNative}
                />
              ) : !isConnected && qrScannerOpen && CoherenceQrScannerView ? (
                <>
                  <CoherenceQrScannerView
                    active={appForeground && activeTab === "camera"}
                    onQrScanned={(e) => void handleQrScanned(e)}
                    style={styles.previewNative}
                  />
                  <View pointerEvents="none" style={styles.qrReticleWrap}>
                    <View style={styles.qrReticleBox} />
                    <Text style={styles.qrReticleHint}>
                      Point camera at Coherence Desktop QR
                    </Text>
                  </View>
                  <View style={styles.stageTopActions}>
                    <Pressable
                      onPress={() => setQrScannerOpen(false)}
                      accessibilityRole="button"
                      accessibilityLabel="Close QR scanner"
                      style={({ pressed }) => [
                        styles.stageTopBtn,
                        pressed && styles.btnPressedSoft,
                      ]}
                    >
                      <Text style={styles.stageTopBtnText}>Cancel</Text>
                    </Pressable>
                  </View>
                </>
              ) : !isConnected && !backgroundActive ? (
                <View style={styles.stageCenter}>
                  <Text style={styles.stageEyebrow}>
                    {CoherenceStream ? "Background service off" : "Dev build required"}
                  </Text>
                  <Text style={styles.stageTitle}>
                    {CoherenceStream ? "Coherence is off" : "Native build missing"}
                  </Text>
                  <Text style={styles.stageSub}>
                    {CoherenceStream
                      ? "Camera, microphone, and background listeners are stopped."
                      : "Run pnpm exec expo run:android to enable Camera2 streaming."}
                  </Text>
                  {CoherenceStream && (
                    <View style={styles.stageActionRow}>
                      <Pressable
                        onPress={() => void handleToggleBackgroundService(true)}
                        style={({ pressed }) => [
                          styles.stageGhostBtn,
                          pressed && styles.btnPressedSoft,
                        ]}
                      >
                        <Text style={styles.stageGhostBtnText}>Turn on</Text>
                      </Pressable>
                    </View>
                  )}
                </View>
              ) : !isConnected ? (
                <View style={styles.stageCenter}>
                  <Text style={styles.stageEyebrow}>
                    {CoherenceStream ? endpointLabel : "Dev build required"}
                  </Text>
                  <Text style={styles.stageTitle}>
                    {CoherenceStream ? "Not connected" : "Native build missing"}
                  </Text>
                  <Text style={styles.stageSub}>
                    {permissionError ??
                      (qrPairingBusy
                        ? "Pairing with Coherence Desktop…"
                        : !CoherenceStream
                          ? "Run pnpm exec expo run:android to enable Camera2 streaming."
                          : authPin
                            ? `Wi-Fi PIN: ${authPin} · Connect via radar, QR code, or USB.`
                            : "Open Coherence Desktop and connect via Wi-Fi radar, QR code, or USB.")}
                  </Text>
                  {CoherenceStream && (
                    <View style={styles.stageActionRow}>
                      <Pressable
                        onPress={() => void handleOpenQrScanner()}
                        disabled={qrPairingBusy}
                        style={({ pressed }) => [
                          styles.stageGhostBtn,
                          pressed && styles.btnPressedSoft,
                          qrPairingBusy && styles.btnDisabled,
                        ]}
                      >
                        <Text style={styles.stageGhostBtnText}>
                          {qrPairingBusy ? "Pairing…" : "Scan Desktop QR"}
                        </Text>
                      </Pressable>
                    </View>
                  )}
                </View>
              ) : (
                <View style={styles.stageCenter}>
                  <View style={styles.stageConnectedRow}>
                    <View style={[styles.statusDot, styles.dotConnected]} />
                    <Text style={styles.stageConnectedText}>
                      Connected to {status.clientIp ?? "Desktop"}
                    </Text>
                  </View>
                  <Text style={styles.stageTitle}>Ready to stream</Text>
                  <Text style={styles.stageSub}>
                    {permissionError ??
                      `${status.activeLens === "front" ? "Front" : "Back"} camera · ${videoConfig.height}p${videoConfig.fps} · ${bitrateMbps}M${rotationOffset > 0 ? ` · ${rotationOffset}°` : ""}${mirror ? " · Mirror" : ""}`}
                  </Text>
                  <View style={styles.stageActionRow}>
                    <Pressable
                      onPress={() => setActiveTab("settings")}
                      style={({ pressed }) => [
                        styles.stageGhostBtn,
                        pressed && styles.btnPressedSoft,
                      ]}
                    >
                      <Text style={styles.stageGhostBtnText}>Video settings</Text>
                    </Pressable>
                    <Pressable
                      onPress={() => void handleDisconnectDesktop()}
                      style={({ pressed }) => [
                        styles.stageGhostBtn,
                        pressed && styles.btnPressedSoft,
                      ]}
                    >
                      <Text style={styles.stageDisconnectText}>Disconnect</Text>
                    </Pressable>
                  </View>
                </View>
              )}

              {isStreaming && (
                <>
                  <View style={styles.monitorOsd}>
                    <View
                      style={[
                        styles.statusDot,
                        paused ? styles.dotListening : styles.dotConnected,
                      ]}
                    />
                    <Text style={styles.monitorOsdText}>
                      {paused
                        ? `Paused${audioEnabled ? " · Mic live" : ""}`
                        : `${videoConfig.width}×${videoConfig.height} · ${videoConfig.fps} fps${
                            zoomRatio > 1.05 ? ` · ${zoomRatio.toFixed(1)}×` : ""
                          }${rotationOffset > 0 ? ` · ${rotationOffset}°` : ""}${
                            mirror ? " · Mirror" : ""
                          }${audioEnabled ? " · Mic" : ""}${
                            status.thermalWarning ? " · Warm" : ""
                          }`}
                    </Text>
                  </View>

                  <View style={styles.stageTopActions}>
                    <Pressable
                      onPress={() => void handleTogglePaused()}
                      accessibilityRole="button"
                      accessibilityLabel={paused ? "Resume video stream" : "Pause video stream"}
                      style={({ pressed }) => [
                        styles.stageTopBtn,
                        paused && styles.stageTopBtnActive,
                        pressed && styles.btnPressedSoft,
                      ]}
                    >
                      <Text
                        style={[
                          styles.stageTopBtnText,
                          paused && styles.stageTopBtnActiveText,
                        ]}
                      >
                        {paused ? "Resume" : "Pause"}
                      </Text>
                    </Pressable>
                    <Pressable
                      onPress={() => setDimmed(true)}
                      accessibilityRole="button"
                      accessibilityLabel="Dim screen to save battery"
                      style={({ pressed }) => [
                        styles.stageTopBtn,
                        pressed && styles.btnPressedSoft,
                      ]}
                    >
                      <Text style={styles.stageTopBtnText}>Dim</Text>
                    </Pressable>
                    <Pressable
                      onPress={() => void handleDisconnectDesktop()}
                      accessibilityRole="button"
                      accessibilityLabel="Disconnect desktop"
                      style={({ pressed }) => [
                        styles.stageTopBtn,
                        pressed && styles.btnPressedSoft,
                      ]}
                    >
                      <Text style={styles.stageDisconnectText}>Disconnect</Text>
                    </Pressable>
                  </View>
                </>
              )}
            </View>

            <View style={styles.thumbDock}>
              <View style={styles.dockSlot}>
                <Pressable
                  onPress={() => void handleSwitchLens()}
                  disabled={!CoherenceStream}
                  accessibilityRole="button"
                  accessibilityLabel={`Switch camera lens, currently ${status.activeLens}`}
                  style={({ pressed }) => [
                    styles.circleBtn,
                    pressed && styles.btnPressedSoft,
                    !CoherenceStream && styles.btnDisabled,
                  ]}
                >
                  <FlipGlyph color={colors.ink.primary} />
                </Pressable>
                <Text style={styles.slotCaption}>
                  {status.activeLens === "front" ? "Front" : "Back"}
                </Text>
              </View>

              <View style={styles.dockSlot}>
                <Pressable
                  onPress={() => void handleRotateStep()}
                  disabled={!CoherenceStream}
                  accessibilityRole="button"
                  accessibilityLabel={`Rotate output 90 degrees, currently ${rotationOffset} degrees`}
                  style={({ pressed }) => [
                    styles.circleBtn,
                    rotationOffset > 0 && styles.circleBtnActive,
                    pressed && styles.btnPressedSoft,
                    !CoherenceStream && styles.btnDisabled,
                  ]}
                >
                  <RotateGlyph
                    color={
                      rotationOffset > 0
                        ? colors.ink.onSolid
                        : colors.ink.primary
                    }
                  />
                </Pressable>
                <Text style={styles.slotCaption}>
                  {rotationOffset > 0 ? `${rotationOffset}°` : "Rotate"}
                </Text>
              </View>

              <View style={styles.shutterSlot}>
                <Animated.View style={{ transform: [{ scale: shutterScale }] }}>
                  <Pressable
                    onPressIn={() => {
                      if (canStartOrStop) animateShutter(0.93);
                    }}
                    onPressOut={() => {
                      if (canStartOrStop) animateShutter(1);
                    }}
                    onPress={() => void handleToggleStream()}
                    disabled={!canStartOrStop}
                    accessibilityRole="button"
                    accessibilityLabel={
                      isStreaming
                        ? "Stop camera stream"
                        : isConnected
                          ? "Start camera stream"
                          : "Connect to desktop before streaming"
                    }
                    style={[
                      styles.shutterRing,
                      !canStartOrStop && styles.btnDisabled,
                    ]}
                  >
                    <View
                      style={[
                        styles.shutterCore,
                        isStreaming
                          ? styles.shutterCoreStop
                          : styles.shutterCoreStart,
                      ]}
                    />
                  </Pressable>
                </Animated.View>
                <Text style={styles.slotCaption}>
                  {isStreaming
                    ? "Stop"
                    : isConnected
                      ? "Stream"
                      : "Waiting"}
                </Text>
              </View>

              <View style={styles.dockSlot}>
                <Pressable
                  onPress={() => void handleToggleMirror()}
                  disabled={!CoherenceStream}
                  accessibilityRole="button"
                  accessibilityLabel="Mirror video horizontally"
                  accessibilityState={{ selected: mirror }}
                  style={({ pressed }) => [
                    styles.circleBtn,
                    mirror && styles.circleBtnActive,
                    pressed && styles.btnPressedSoft,
                    !CoherenceStream && styles.btnDisabled,
                  ]}
                >
                  <MirrorGlyph
                    color={mirror ? colors.ink.onSolid : colors.ink.primary}
                  />
                </Pressable>
                <Text style={styles.slotCaption}>Mirror</Text>
              </View>

              <View style={styles.dockSlot}>
                <Pressable
                  onPress={() => void handleToggleTorch()}
                  disabled={!isStreaming || status.activeLens === "front"}
                  accessibilityRole="button"
                  accessibilityLabel="Toggle flashlight torch"
                  style={({ pressed }) => [
                    styles.circleBtn,
                    torchOn && styles.circleBtnActive,
                    pressed && styles.btnPressedSoft,
                    (!isStreaming || status.activeLens === "front") &&
                      styles.btnDisabled,
                  ]}
                >
                  <TorchGlyph
                    color={torchOn ? colors.ink.onSolid : colors.ink.primary}
                    active={torchOn}
                  />
                </Pressable>
                <Text style={styles.slotCaption}>Torch</Text>
              </View>
            </View>
          </>
        ) : (
          <Animated.View
            style={[
              styles.settingsWrap,
              {
                opacity: settingsReveal.interpolate({
                  inputRange: [0, 1],
                  outputRange: [0.85, 1],
                }),
                transform: [
                  {
                    translateY: settingsReveal.interpolate({
                      inputRange: [0, 1],
                      outputRange: [6, 0],
                    }),
                  },
                ],
              },
            ]}
          >
            <ScrollView
              style={styles.settingsScroll}
              contentContainerStyle={styles.settingsContent}
              showsVerticalScrollIndicator={false}
            >
              <View style={styles.sectionBlock}>
                <Text style={styles.sectionTitle}>Video presets</Text>
                <View style={styles.groupBox}>
                  {VIDEO_PRESETS.map((preset, idx) => {
                    const selected =
                      videoConfig.width === preset.config.width &&
                      videoConfig.height === preset.config.height &&
                      videoConfig.fps === preset.config.fps &&
                      videoConfig.bitrate === preset.config.bitrate;
                    const supported = isResolutionSupported(
                      preset.config.width,
                      preset.config.height,
                      preset.config.fps
                    );
                    return (
                      <Pressable
                        key={preset.id}
                        disabled={!supported}
                        onPress={() => void applyVideoConfig(preset.config)}
                        style={({ pressed }) => [
                          styles.groupRow,
                          idx > 0 && styles.groupRowBorder,
                          pressed && styles.rowPressed,
                          !supported && styles.rowMuted,
                        ]}
                      >
                        <View style={styles.rowTextCol}>
                          <Text style={styles.rowLabel}>{preset.label}</Text>
                          <Text style={styles.rowSub}>
                            {supported
                              ? preset.subtitle
                              : `${preset.subtitle} · Unsupported on device`}
                          </Text>
                        </View>
                        <View
                          style={[
                            styles.radioOuter,
                            selected && styles.radioOuterActive,
                          ]}
                        >
                          {selected && <View style={styles.radioInner} />}
                        </View>
                      </Pressable>
                    );
                  })}
                </View>
              </View>

              <View style={styles.sectionBlock}>
                <Text style={styles.sectionTitle}>Stream tuning</Text>
                <View style={styles.groupBox}>
                  <View style={styles.groupRow}>
                    <Text style={styles.rowLabel}>Resolution</Text>
                    <ScrollView
                      horizontal
                      showsHorizontalScrollIndicator={false}
                      contentContainerStyle={styles.miniSegmentGroup}
                    >
                      {[
                        { label: "480p", w: 848, h: 480 },
                        { label: "720p", w: 1280, h: 720 },
                        { label: "1080p", w: 1920, h: 1080 },
                        { label: "1440p", w: 2560, h: 1440 },
                        { label: "4K", w: 3840, h: 2160 },
                      ].map((opt) => {
                        const active = videoConfig.height === opt.h;
                        const supported = isResolutionSupported(opt.w, opt.h, 30);
                        return (
                          <Pressable
                            key={opt.label}
                            disabled={!supported}
                            onPress={() =>
                              void applyVideoConfig({
                                ...videoConfig,
                                width: opt.w,
                                height: opt.h,
                                fps: opt.h > 1080 ? 30 : videoConfig.fps,
                              })
                            }
                            style={[
                              styles.miniSegment,
                              active && styles.miniSegmentActive,
                              !supported && styles.btnDisabled,
                            ]}
                          >
                            <Text
                              style={[
                                styles.miniSegmentText,
                                active && styles.miniSegmentTextActive,
                              ]}
                            >
                              {opt.label}
                            </Text>
                          </Pressable>
                        );
                      })}
                    </ScrollView>
                  </View>

                  <View style={[styles.groupRow, styles.groupRowBorder]}>
                    <Text style={styles.rowLabel}>Frame rate</Text>
                    <View style={styles.miniSegmentGroup}>
                      {[30, 60].map((fpsVal) => {
                        const active = videoConfig.fps === fpsVal;
                        const supported =
                          fpsVal === 30 ||
                          isResolutionSupported(videoConfig.width, videoConfig.height, fpsVal);
                        return (
                          <Pressable
                            key={fpsVal}
                            disabled={!supported}
                            onPress={() =>
                              void applyVideoConfig({
                                ...videoConfig,
                                fps: fpsVal,
                              })
                            }
                            style={[
                              styles.miniSegment,
                              active && styles.miniSegmentActive,
                              !supported && styles.btnDisabled,
                            ]}
                          >
                            <Text
                              style={[
                                styles.miniSegmentText,
                                active && styles.miniSegmentTextActive,
                              ]}
                            >
                              {fpsVal} fps
                            </Text>
                          </Pressable>
                        );
                      })}
                    </View>
                  </View>

                  <View style={[styles.groupRow, styles.groupRowBorder]}>
                    <Text style={styles.rowLabel}>Bitrate</Text>
                    <ScrollView
                      horizontal
                      showsHorizontalScrollIndicator={false}
                      contentContainerStyle={styles.miniSegmentGroup}
                    >
                      {[
                        { label: "1.5M", bps: 1_500_000 },
                        { label: "2.5M", bps: 2_500_000 },
                        { label: "4M", bps: 4_000_000 },
                        { label: "6M", bps: 6_000_000 },
                        { label: "8.5M", bps: 8_500_000 },
                        { label: "11M", bps: 11_000_000 },
                        { label: "14M", bps: 14_000_000 },
                        { label: "20M", bps: 20_000_000 },
                      ].map((opt) => {
                        const active = videoConfig.bitrate === opt.bps;
                        return (
                          <Pressable
                            key={opt.label}
                            onPress={() =>
                              void applyVideoConfig({
                                ...videoConfig,
                                bitrate: opt.bps,
                              })
                            }
                            style={[
                              styles.miniSegment,
                              active && styles.miniSegmentActive,
                            ]}
                          >
                            <Text
                              style={[
                                styles.miniSegmentText,
                                active && styles.miniSegmentTextActive,
                              ]}
                            >
                              {opt.label}
                            </Text>
                          </Pressable>
                        );
                      })}
                    </ScrollView>
                  </View>
                </View>
              </View>

              <View style={styles.sectionBlock}>
                <Text style={styles.sectionTitle}>Camera & orientation</Text>
                <View style={styles.groupBox}>
                  <View style={styles.groupRow}>
                    <Text style={styles.rowLabel}>Lens</Text>
                    <View style={styles.miniSegmentGroup}>
                      {(["back", "front"] as const).map((lens) => {
                        const active = status.activeLens === lens;
                        return (
                          <Pressable
                            key={lens}
                            onPress={() => void handleSwitchLens(lens)}
                            style={[
                              styles.miniSegment,
                              active && styles.miniSegmentActive,
                            ]}
                          >
                            <Text
                              style={[
                                styles.miniSegmentText,
                                active && styles.miniSegmentTextActive,
                              ]}
                            >
                              {lens === "back" ? "Back" : "Front"}
                            </Text>
                          </Pressable>
                        );
                      })}
                    </View>
                  </View>

                  <View style={[styles.groupRow, styles.groupRowBorder]}>
                    <View style={styles.rowTextCol}>
                      <Text style={styles.rowLabel}>Rotate output</Text>
                      <Text style={styles.rowSub}>
                        Adds clockwise offset to desktop stream
                      </Text>
                    </View>
                    <View style={styles.miniSegmentGroup}>
                      {[0, 90, 180, 270].map((deg) => {
                        const active = rotationOffset === deg;
                        return (
                          <Pressable
                            key={deg}
                            onPress={() => void handleRotateStep(deg)}
                            style={[
                              styles.miniSegment,
                              active && styles.miniSegmentActive,
                            ]}
                          >
                            <Text
                              style={[
                                styles.miniSegmentText,
                                active && styles.miniSegmentTextActive,
                              ]}
                            >
                              {deg}°
                            </Text>
                          </Pressable>
                        );
                      })}
                    </View>
                  </View>

                  <View style={[styles.groupRow, styles.groupRowBorder]}>
                    <View style={styles.rowTextCol}>
                      <Text style={styles.rowLabel}>Orientation lock</Text>
                      <Text style={styles.rowSub}>
                        Keep Auto or lock Portrait / Landscape
                      </Text>
                    </View>
                    <View style={styles.miniSegmentGroup}>
                      {(
                        [
                          { id: "auto", label: "Auto" },
                          { id: "portrait", label: "Port" },
                          { id: "landscape", label: "Land" },
                        ] as const
                      ).map((opt) => {
                        const active = orientationLock === opt.id;
                        return (
                          <Pressable
                            key={opt.id}
                            onPress={() => void handleOrientationLockChange(opt.id)}
                            style={[
                              styles.miniSegment,
                              active && styles.miniSegmentActive,
                            ]}
                          >
                            <Text
                              style={[
                                styles.miniSegmentText,
                                active && styles.miniSegmentTextActive,
                              ]}
                            >
                              {opt.label}
                            </Text>
                          </Pressable>
                        );
                      })}
                    </View>
                  </View>

                  <View style={[styles.groupRow, styles.groupRowBorder]}>
                    <View style={styles.rowTextCol}>
                      <Text style={styles.rowLabel}>Zoom</Text>
                      <Text style={styles.rowSub}>
                        {`${zoomRatio.toFixed(1)}× (max ${(status.maxZoom ?? 1).toFixed(1)}×)`}
                      </Text>
                    </View>
                    <View style={styles.miniSegmentGroup}>
                      {[1, 1.5, 2, 3]
                        .filter((z) => z === 1 || z <= (status.maxZoom ?? 4) + 0.05)
                        .map((z) => {
                          const active = Math.abs(zoomRatio - z) < 0.15;
                          return (
                            <Pressable
                              key={z}
                              disabled={(status.maxZoom ?? 1) <= 1.05 && z > 1}
                              onPress={() => void handleZoomChange(z)}
                              style={[
                                styles.miniSegment,
                                active && styles.miniSegmentActive,
                              ]}
                            >
                              <Text
                                style={[
                                  styles.miniSegmentText,
                                  active && styles.miniSegmentTextActive,
                                ]}
                              >
                                {`${z}×`}
                              </Text>
                            </Pressable>
                          );
                        })}
                    </View>
                  </View>

                  <View style={[styles.groupRow, styles.groupRowBorder]}>
                    <View style={styles.rowTextCol}>
                      <Text style={styles.rowLabel}>Exposure (EV)</Text>
                      <Text style={styles.rowSub}>
                        {exposureEv > 0 ? `+${exposureEv}` : `${exposureEv}`}
                      </Text>
                    </View>
                    <View style={styles.miniSegmentGroup}>
                      <Pressable
                        disabled={(status.exposureMax ?? 0) <= (status.exposureMin ?? 0)}
                        onPress={() => void handleExposureChange(exposureEv - 2)}
                        style={styles.miniSegment}
                      >
                        <Text style={styles.miniSegmentText}>−</Text>
                      </Pressable>
                      <Pressable
                        disabled={(status.exposureMax ?? 0) <= (status.exposureMin ?? 0)}
                        onPress={() => void handleExposureChange(0)}
                        style={[
                          styles.miniSegment,
                          exposureEv === 0 && styles.miniSegmentActive,
                        ]}
                      >
                        <Text
                          style={[
                            styles.miniSegmentText,
                            exposureEv === 0 && styles.miniSegmentTextActive,
                          ]}
                        >
                          0
                        </Text>
                      </Pressable>
                      <Pressable
                        disabled={(status.exposureMax ?? 0) <= (status.exposureMin ?? 0)}
                        onPress={() => void handleExposureChange(exposureEv + 2)}
                        style={styles.miniSegment}
                      >
                        <Text style={styles.miniSegmentText}>+</Text>
                      </Pressable>
                    </View>
                  </View>

                  <Pressable
                    disabled={!isStreaming || !CoherenceStream}
                    onPress={() => void CoherenceStream?.triggerFocus()}
                    style={({ pressed }) => [
                      styles.groupRow,
                      styles.groupRowBorder,
                      pressed && styles.rowPressed,
                      (!isStreaming || !CoherenceStream) && styles.rowMuted,
                    ]}
                  >
                    <View style={styles.rowTextCol}>
                      <Text style={styles.rowLabel}>Refocus camera (AF)</Text>
                      <Text style={styles.rowSub}>
                        Triggers continuous autofocus pulse
                      </Text>
                    </View>
                    <Text style={styles.rowActionText}>Focus</Text>
                  </Pressable>

                  <View style={[styles.groupRow, styles.groupRowBorder]}>
                    <View style={styles.rowTextCol}>
                      <Text style={styles.rowLabel}>Mirror horizontally</Text>
                      <Text style={styles.rowSub}>
                        Syncs preview and desktop output
                      </Text>
                    </View>
                    <View style={styles.miniSegmentGroup}>
                      {[false, true].map((enabled) => {
                        const active = mirror === enabled;
                        return (
                          <Pressable
                            key={String(enabled)}
                            onPress={() => void handleToggleMirror(enabled)}
                            style={[
                              styles.miniSegment,
                              active && styles.miniSegmentActive,
                            ]}
                          >
                            <Text
                              style={[
                                styles.miniSegmentText,
                                active && styles.miniSegmentTextActive,
                              ]}
                            >
                              {enabled ? "On" : "Off"}
                            </Text>
                          </Pressable>
                        );
                      })}
                    </View>
                  </View>

                  <View style={[styles.groupRow, styles.groupRowBorder]}>
                    <View style={styles.rowTextCol}>
                      <Text style={styles.rowLabel}>Phone microphone</Text>
                      <Text style={styles.rowSub}>
                        Streams 48 kHz mono audio with noise suppression
                      </Text>
                    </View>
                    <View style={styles.miniSegmentGroup}>
                      {[false, true].map((enabled) => {
                        const active = audioEnabled === enabled;
                        return (
                          <Pressable
                            key={`audio-${String(enabled)}`}
                            onPress={() => void handleToggleAudio(enabled)}
                            style={[
                              styles.miniSegment,
                              active && styles.miniSegmentActive,
                            ]}
                          >
                            <Text
                              style={[
                                styles.miniSegmentText,
                                active && styles.miniSegmentTextActive,
                              ]}
                            >
                              {enabled ? "On" : "Off"}
                            </Text>
                          </Pressable>
                        );
                      })}
                    </View>
                  </View>

                  <View style={[styles.groupRow, styles.groupRowBorder]}>
                    <View style={styles.rowTextCol}>
                      <Text style={styles.rowLabel}>Microphone profile</Text>
                      <Text style={styles.rowSub}>
                        Clean avoids fighting Zoom/Discord DSP; Call adds phone AEC
                      </Text>
                    </View>
                    <View style={styles.miniSegmentGroup}>
                      {(
                        [
                          { id: "camcorder", label: "Clean" },
                          { id: "voice_communication", label: "AEC" },
                          { id: "mic", label: "Raw" },
                        ] as const
                      ).map((opt) => {
                        const active = audioSource === opt.id;
                        return (
                          <Pressable
                            key={opt.id}
                            onPress={() => void handleSelectAudioSource(opt.id)}
                            style={[
                              styles.miniSegment,
                              active && styles.miniSegmentActive,
                            ]}
                          >
                            <Text
                              style={[
                                styles.miniSegmentText,
                                active && styles.miniSegmentTextActive,
                              ]}
                            >
                              {opt.label}
                            </Text>
                          </Pressable>
                        );
                      })}
                    </View>
                  </View>

                  <View style={[styles.groupRow, styles.groupRowBorder]}>
                    <View style={styles.rowTextCol}>
                      <Text style={styles.rowLabel}>Video codec</Text>
                      <Text style={styles.rowSub}>
                        {status.hevcSupported
                          ? "HEVC lowers Wi-Fi bandwidth at matching quality"
                          : "H.264 active (hardware HEVC encoder unavailable)"}
                      </Text>
                    </View>
                    <View style={styles.miniSegmentGroup}>
                      {(["h264", "hevc"] as const).map((c) => {
                        const active = videoCodec === c;
                        const disabled = c === "hevc" && !status.hevcSupported;
                        return (
                          <Pressable
                            key={c}
                            disabled={disabled}
                            onPress={() => void handleSelectCodec(c)}
                            style={[
                              styles.miniSegment,
                              active && styles.miniSegmentActive,
                              disabled && styles.btnDisabled,
                            ]}
                          >
                            <Text
                              style={[
                                styles.miniSegmentText,
                                active && styles.miniSegmentTextActive,
                              ]}
                            >
                              {c === "h264" ? "H.264" : "HEVC"}
                            </Text>
                          </Pressable>
                        );
                      })}
                    </View>
                  </View>

                  <View style={[styles.groupRow, styles.groupRowBorder]}>
                    <View style={styles.rowTextCol}>
                      <Text style={styles.rowLabel}>Flashlight torch</Text>
                      <Text style={styles.rowSub}>
                        {!isStreaming
                          ? "Available while streaming"
                          : status.activeLens === "front"
                            ? "Back camera only"
                            : torchOn
                              ? "Torch enabled"
                              : "Off"}
                      </Text>
                    </View>
                    <View style={styles.miniSegmentGroup}>
                      {[false, true].map((enabled) => {
                        const active = torchOn === enabled;
                        const disabled =
                          !isStreaming || status.activeLens === "front";
                        return (
                          <Pressable
                            key={String(enabled)}
                            disabled={disabled}
                            onPress={() => void handleToggleTorch(enabled)}
                            style={[
                              styles.miniSegment,
                              active && styles.miniSegmentActive,
                              disabled && styles.btnDisabled,
                            ]}
                          >
                            <Text
                              style={[
                                styles.miniSegmentText,
                                active && styles.miniSegmentTextActive,
                              ]}
                            >
                              {enabled ? "On" : "Off"}
                            </Text>
                          </Pressable>
                        );
                      })}
                    </View>
                  </View>

                  <Pressable
                    disabled={!isStreaming || !CoherenceStream}
                    onPress={() => void CoherenceStream?.requestIdr()}
                    style={({ pressed }) => [
                      styles.groupRow,
                      styles.groupRowBorder,
                      pressed && styles.rowPressed,
                      (!isStreaming || !CoherenceStream) && styles.rowMuted,
                    ]}
                  >
                    <View style={styles.rowTextCol}>
                      <Text style={styles.rowLabel}>Refresh keyframe (IDR)</Text>
                      <Text style={styles.rowSub}>
                        Clears artifacts if Wi-Fi drops packets
                      </Text>
                    </View>
                    <Text style={styles.rowActionText}>Send</Text>
                  </Pressable>

                  <Pressable
                    disabled={!isStreaming}
                    onPress={() => {
                      setActiveTab("camera");
                      setDimmed(true);
                    }}
                    style={({ pressed }) => [
                      styles.groupRow,
                      styles.groupRowBorder,
                      pressed && styles.rowPressed,
                      !isStreaming && styles.rowMuted,
                    ]}
                  >
                    <View style={styles.rowTextCol}>
                      <Text style={styles.rowLabel}>OLED screen dimmer</Text>
                      <Text style={styles.rowSub}>
                        Saves phone battery during long calls
                      </Text>
                    </View>
                    <Text style={styles.rowActionText}>Dim</Text>
                  </Pressable>
                </View>
              </View>

              <View style={styles.sectionBlock}>
                <Text style={styles.sectionTitle}>Connection</Text>
                <View style={styles.groupBox}>
                  <View style={styles.groupRow}>
                    <Text style={styles.rowLabel}>Wi-Fi address</Text>
                    <Text style={styles.rowValue}>
                      {status.localIp
                        ? `${status.localIp}:${status.port}`
                        : "Not connected"}
                    </Text>
                  </View>
                  <View style={[styles.groupRow, styles.groupRowBorder]}>
                    <Text style={styles.rowLabel}>Wi-Fi radar port</Text>
                    <Text style={styles.rowValue}>
                      {status.state === "idle" ? "Idle" : "UDP 47471"}
                    </Text>
                  </View>
                  <View style={[styles.groupRow, styles.groupRowBorder]}>
                    <Text style={styles.rowLabel}>Desktop peer</Text>
                    <Text style={styles.rowValue}>
                      {status.clientIp ?? "Not connected"}
                    </Text>
                  </View>
                  <View style={[styles.groupRow, styles.groupRowBorder]}>
                    <View style={styles.rowTextCol}>
                      <Text style={styles.rowLabel}>Wi-Fi pairing PIN</Text>
                      <Text style={styles.rowSub}>
                        {authPin
                          ? `PIN: ${authPin} (required on Wi-Fi)`
                          : "Off (unprotected on shared Wi-Fi)"}
                      </Text>
                    </View>
                    <View style={styles.miniSegmentGroup}>
                      {[false, true].map((enabled) => {
                        const active = Boolean(authPin) === enabled;
                        return (
                          <Pressable
                            key={String(enabled)}
                            onPress={() => void handleToggleAuthPin(enabled)}
                            style={[
                              styles.miniSegment,
                              active && styles.miniSegmentActive,
                            ]}
                          >
                            <Text
                              style={[
                                styles.miniSegmentText,
                                active && styles.miniSegmentTextActive,
                              ]}
                            >
                              {enabled ? (authPin ? "Rotate" : "On") : "Off"}
                            </Text>
                          </Pressable>
                        );
                      })}
                    </View>
                  </View>
                  {isConnected && (
                    <Pressable
                      onPress={() => void handleDisconnectDesktop()}
                      style={({ pressed }) => [
                        styles.groupRow,
                        styles.groupRowBorder,
                        pressed && styles.rowPressed,
                      ]}
                    >
                      <View style={styles.rowTextCol}>
                        <Text style={styles.rowDangerLabel}>
                          Disconnect desktop
                        </Text>
                        <Text style={styles.rowSub}>
                          Stops stream and returns to pairing standby
                        </Text>
                      </View>
                      <Text style={styles.rowDangerAction}>Disconnect</Text>
                    </Pressable>
                  )}
                </View>
              </View>

              <View style={styles.sectionBlock}>
                <Text style={styles.sectionTitle}>Background & power</Text>
                <View style={styles.groupBox}>
                  <View style={styles.groupRow}>
                    <View style={styles.rowTextCol}>
                      <Text style={styles.rowLabel}>Background service</Text>
                      <Text style={styles.rowSub}>
                        {!CoherenceStream
                          ? "Native build required"
                          : !backgroundActive
                            ? "Off · all camera, mic & background tasks stopped"
                            : isStreaming
                              ? "Camera & background stream active"
                              : isConnected
                                ? "Keeping desktop session alive in background"
                                : "Listening on Wi-Fi radar & USB in background"}
                      </Text>
                    </View>
                    <Switch
                      value={backgroundActive}
                      disabled={!CoherenceStream}
                      onValueChange={(next) =>
                        void handleToggleBackgroundService(next)
                      }
                      trackColor={{
                        false: colors.bg.surfacePressed,
                        true: colors.ink.primary,
                      }}
                      thumbColor={colors.ink.onSolid}
                      accessibilityLabel="Background service"
                    />
                  </View>

                  <Pressable
                    disabled={!CoherenceStream}
                    onPress={() => void handleQuitApp()}
                    style={({ pressed }) => [
                      styles.groupRow,
                      styles.groupRowBorder,
                      pressed && styles.rowPressed,
                      !CoherenceStream && styles.rowMuted,
                    ]}
                  >
                    <View style={styles.rowTextCol}>
                      <Text style={styles.rowDangerLabel}>Quit Coherence</Text>
                      <Text style={styles.rowSub}>
                        Stop all background processes and close app
                      </Text>
                    </View>
                    <Text style={styles.rowDangerAction}>Quit</Text>
                  </Pressable>
                </View>
              </View>
            </ScrollView>
          </Animated.View>
        )}
      </View>
      <StatusBar style="dark" />
      {splashMounted && (
        <Animated.View
          pointerEvents={splashExiting ? "none" : "auto"}
          accessibilityElementsHidden
          importantForAccessibility="no-hide-descendants"
          style={[styles.splashOverlay, { opacity: splashOpacity }]}
        >
          <Animated.View
            style={[
              styles.splashLockup,
              {
                opacity: splashLockupOpacity,
                transform: [{ scale: splashLockupScale }],
              },
            ]}
          >
            <Image
              source={logoSource}
              style={styles.splashLogo}
              resizeMode="contain"
            />
            <Text style={styles.splashWordmark}>Coherence</Text>
          </Animated.View>
        </Animated.View>
      )}
    </View>
  );
}

const glyphStyles = StyleSheet.create({
  flipBox: {
    width: 22,
    height: 18,
    position: "relative",
    alignItems: "center",
    justifyContent: "center",
  },
  flipArcTop: {
    position: "absolute",
    top: 1,
    width: 16,
    height: 7,
    borderTopWidth: 2,
    borderLeftWidth: 2,
    borderRightWidth: 2,
    borderTopLeftRadius: 8,
    borderTopRightRadius: 8,
  },
  flipArrowRight: {
    position: "absolute",
    top: 4,
    right: 0,
    width: 0,
    height: 0,
    borderTopWidth: 3.5,
    borderBottomWidth: 3.5,
    borderLeftWidth: 5,
    borderTopColor: "transparent",
    borderBottomColor: "transparent",
    transform: [{ rotate: "35deg" }],
  },
  flipDot: {
    width: 4,
    height: 4,
    borderRadius: 2,
  },
  flipArcBottom: {
    position: "absolute",
    bottom: 1,
    width: 16,
    height: 7,
    borderBottomWidth: 2,
    borderLeftWidth: 2,
    borderRightWidth: 2,
    borderBottomLeftRadius: 8,
    borderBottomRightRadius: 8,
  },
  flipArrowLeft: {
    position: "absolute",
    bottom: 4,
    left: 0,
    width: 0,
    height: 0,
    borderTopWidth: 3.5,
    borderBottomWidth: 3.5,
    borderRightWidth: 5,
    borderTopColor: "transparent",
    borderBottomColor: "transparent",
    transform: [{ rotate: "35deg" }],
  },
  rotBox: {
    width: 20,
    height: 18,
    position: "relative",
  },
  rotFrame: {
    position: "absolute",
    left: 1,
    bottom: 1,
    width: 11,
    height: 11,
    borderRadius: 2.5,
    borderWidth: 1.8,
  },
  rotCornerArm: {
    position: "absolute",
    top: 2,
    right: 3,
    width: 7,
    height: 7,
    borderTopWidth: 1.8,
    borderRightWidth: 1.8,
    borderTopRightRadius: 4,
  },
  rotArrowDown: {
    position: "absolute",
    top: 7,
    right: 0.5,
    width: 0,
    height: 0,
    borderLeftWidth: 3.5,
    borderRightWidth: 3.5,
    borderTopWidth: 4.5,
    borderLeftColor: "transparent",
    borderRightColor: "transparent",
  },
  mirrorBox: {
    width: 20,
    height: 16,
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
  },
  mirrorTriLeft: {
    width: 0,
    height: 0,
    borderTopWidth: 5,
    borderBottomWidth: 5,
    borderLeftWidth: 6.5,
    borderTopColor: "transparent",
    borderBottomColor: "transparent",
  },
  mirrorAxis: {
    width: 2,
    height: 16,
    borderRadius: 1,
  },
  mirrorTriRight: {
    width: 0,
    height: 0,
    borderTopWidth: 5,
    borderBottomWidth: 5,
    borderRightWidth: 6.5,
    borderTopColor: "transparent",
    borderBottomColor: "transparent",
  },
  boltWrap: {
    width: 14,
    height: 18,
    position: "relative",
  },
  boltTop: {
    position: "absolute",
    top: 0,
    left: 2,
    width: 0,
    height: 0,
    borderLeftWidth: 5,
    borderRightWidth: 1,
    borderBottomWidth: 10,
    borderLeftColor: "transparent",
    borderRightColor: "transparent",
    transform: [{ skewX: "-14deg" }],
  },
  boltBottom: {
    position: "absolute",
    bottom: 0,
    right: 2,
    width: 0,
    height: 0,
    borderLeftWidth: 1,
    borderRightWidth: 5,
    borderTopWidth: 10,
    borderLeftColor: "transparent",
    borderRightColor: "transparent",
    transform: [{ skewX: "-14deg" }],
  },
  tabCamWrap: {
    width: 14,
    height: 12,
    alignItems: "center",
    justifyContent: "flex-end",
  },
  tabCamBump: {
    width: 6,
    height: 2,
    borderTopLeftRadius: 1.5,
    borderTopRightRadius: 1.5,
  },
  tabCamBody: {
    width: 14,
    height: 10,
    borderRadius: 3,
    borderWidth: 1.6,
    alignItems: "center",
    justifyContent: "center",
  },
  tabCamLens: {
    width: 5,
    height: 5,
    borderRadius: 3,
    borderWidth: 1.4,
  },
  slidersWrap: {
    width: 13,
    height: 10,
    justifyContent: "space-between",
  },
  sliderLine: {
    height: 1.6,
    borderRadius: 1,
    position: "relative",
    justifyContent: "center",
  },
  sliderKnobLeft: {
    position: "absolute",
    left: 2,
    width: 4,
    height: 4,
    borderRadius: 2,
  },
  sliderKnobRight: {
    position: "absolute",
    right: 2,
    width: 4,
    height: 4,
    borderRadius: 2,
  },
});

const styles = StyleSheet.create({
  safeRoot: {
    flex: 1,
    backgroundColor: colors.bg.canvas,
  },
  container: {
    flex: 1,
    paddingHorizontal: spacing.md,
    gap: 12,
  },
  headerStack: {
    gap: 10,
  },
  topbar: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    gap: 12,
  },
  brandRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: 8,
  },
  logo: {
    width: 22,
    height: 22,
  },
  title: {
    fontSize: 18,
    fontWeight: "600",
    letterSpacing: -0.4,
    color: colors.ink.primary,
  },
  inlineStatusRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: 6,
    flexShrink: 1,
  },
  inlineStatusText: {
    fontSize: 12.5,
    fontWeight: "500",
    color: colors.ink.secondary,
    fontVariant: ["tabular-nums"],
  },
  statusDot: {
    width: 6,
    height: 6,
    borderRadius: radii.pill,
  },
  dotConnected: {
    backgroundColor: colors.status.live,
  },
  dotListening: {
    backgroundColor: colors.ink.primary,
  },
  dotError: {
    backgroundColor: colors.status.error,
  },
  dotIdle: {
    backgroundColor: colors.ink.muted,
  },
  tabTrack: {
    flexDirection: "row",
    position: "relative",
    backgroundColor: colors.bg.surfaceRecessed,
    borderRadius: radii.pill,
    padding: 3,
  },
  tabSlider: {
    position: "absolute",
    top: 3,
    bottom: 3,
    left: 3,
    backgroundColor: colors.ink.primary,
    borderRadius: radii.pill,
    boxShadow: shadows.card,
  },
  tabSegment: {
    flex: 1,
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "center",
    gap: 6,
    paddingVertical: 8,
    borderRadius: radii.pill,
    zIndex: 1,
  },
  tabSegmentText: {
    fontSize: 13,
    fontWeight: "500",
    color: colors.ink.secondary,
  },
  tabSegmentTextActive: {
    color: colors.ink.onSolid,
  },
  previewStage: {
    flex: 1,
    borderRadius: radii.xl,
    borderCurve: "continuous",
    backgroundColor: colors.bg.stageDark,
    borderWidth: 1,
    borderColor: colors.border.subtle,
    overflow: "hidden",
    position: "relative",
    boxShadow: shadows.stage,
  },
  previewNative: {
    flex: 1,
  },
  stageCenter: {
    flex: 1,
    alignItems: "center",
    justifyContent: "center",
    padding: spacing.xl,
    gap: 10,
  },
  stageEyebrow: {
    fontSize: 13,
    fontWeight: "600",
    color: colors.bg.canvas,
    fontVariant: ["tabular-nums"],
  },
  stageConnectedRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: 7,
  },
  stageConnectedText: {
    fontSize: 13,
    fontWeight: "500",
    color: colors.bg.canvas,
    fontVariant: ["tabular-nums"],
  },
  stageTitle: {
    fontSize: 20,
    fontWeight: "600",
    letterSpacing: -0.3,
    color: colors.ink.onSolid,
  },
  stageSub: {
    fontSize: typography.caption.size,
    color: colors.ink.onDarkMuted,
    textAlign: "center",
    lineHeight: 20,
    maxWidth: 270,
    fontVariant: ["tabular-nums"],
  },
  stageActionRow: {
    flexDirection: "row",
    alignItems: "center",
    gap: 8,
    marginTop: 6,
  },
  stageGhostBtn: {
    paddingHorizontal: 13,
    paddingVertical: 8,
    borderRadius: 10,
    backgroundColor: "rgba(255, 255, 255, 0.08)",
    borderWidth: 1,
    borderColor: "rgba(255, 255, 255, 0.12)",
  },
  stageGhostBtnText: {
    fontSize: 12.5,
    fontWeight: "500",
    color: colors.ink.onSolid,
  },
  stageDisconnectText: {
    fontSize: 12.5,
    fontWeight: "500",
    color: colors.bg.canvas,
  },
  monitorOsd: {
    position: "absolute",
    top: 12,
    left: 12,
    flexDirection: "row",
    alignItems: "center",
    gap: 7,
    backgroundColor: colors.overlay.hudDark,
    borderRadius: 10,
    paddingHorizontal: 10,
    paddingVertical: 5,
    zIndex: 3,
  },
  monitorOsdText: {
    fontSize: 11,
    fontWeight: "500",
    color: colors.ink.onSolid,
    fontVariant: ["tabular-nums"],
  },
  qrReticleWrap: {
    position: "absolute",
    top: 0,
    right: 0,
    bottom: 0,
    left: 0,
    alignItems: "center",
    justifyContent: "center",
    gap: 14,
  },
  qrReticleBox: {
    width: 196,
    height: 196,
    borderRadius: 20,
    borderWidth: 2,
    borderColor: colors.bg.canvas,
    backgroundColor: "rgba(11, 13, 12, 0.12)",
  },
  qrReticleHint: {
    fontSize: 12.5,
    fontWeight: "500",
    color: colors.ink.onSolid,
    backgroundColor: colors.overlay.hudDark,
    paddingHorizontal: 12,
    paddingVertical: 5,
    borderRadius: 10,
  },
  stageTopActions: {
    position: "absolute",
    top: 12,
    right: 12,
    flexDirection: "row",
    alignItems: "center",
    gap: 6,
    zIndex: 3,
  },
  stageTopBtn: {
    backgroundColor: colors.overlay.hudDark,
    borderRadius: 10,
    paddingHorizontal: 11,
    paddingVertical: 5,
  },
  stageTopBtnActive: {
    backgroundColor: colors.bg.canvas,
  },
  stageTopBtnText: {
    fontSize: 11.5,
    fontWeight: "500",
    color: colors.ink.onSolid,
  },
  stageTopBtnActiveText: {
    color: colors.ink.primary,
    fontWeight: "600",
  },
  thumbDock: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    backgroundColor: colors.bg.surface,
    borderRadius: radii.xl,
    borderCurve: "continuous",
    paddingVertical: 12,
    paddingHorizontal: 10,
    boxShadow: shadows.raised,
  },
  dockSlot: {
    flex: 1,
    alignItems: "center",
    gap: 5,
  },
  shutterSlot: {
    flex: 1.2,
    alignItems: "center",
    gap: 5,
  },
  circleBtn: {
    width: 44,
    height: 44,
    borderRadius: radii.pill,
    backgroundColor: "rgba(255, 255, 255, 0.72)",
    borderWidth: 1,
    borderColor: colors.border.subtle,
    alignItems: "center",
    justifyContent: "center",
  },
  circleBtnActive: {
    backgroundColor: colors.ink.primary,
    borderColor: colors.ink.primary,
  },
  shutterRing: {
    width: 60,
    height: 60,
    borderRadius: radii.pill,
    borderWidth: 2.5,
    borderColor: colors.ink.primary,
    padding: 4,
    alignItems: "center",
    justifyContent: "center",
    backgroundColor: "#FFFFFF",
  },
  shutterCore: {
    backgroundColor: colors.ink.primary,
  },
  shutterCoreStart: {
    width: "100%",
    height: "100%",
    borderRadius: radii.pill,
  },
  shutterCoreStop: {
    width: 20,
    height: 20,
    borderRadius: 5,
    borderCurve: "continuous",
    backgroundColor: colors.status.error,
  },
  slotCaption: {
    fontSize: 11,
    fontWeight: "500",
    color: colors.ink.secondary,
    fontVariant: ["tabular-nums"],
  },
  btnPressedSoft: {
    opacity: 0.85,
    transform: [{ scale: 0.96 }],
  },
  btnDisabled: {
    opacity: 0.35,
  },
  settingsWrap: {
    flex: 1,
  },
  settingsScroll: {
    flex: 1,
  },
  settingsContent: {
    paddingTop: 4,
    paddingBottom: spacing.lg,
    gap: 18,
  },
  sectionBlock: {
    gap: 8,
  },
  sectionTitle: {
    fontSize: 12,
    fontWeight: "600",
    color: colors.ink.secondary,
    paddingHorizontal: 6,
    letterSpacing: 0.2,
  },
  groupBox: {
    backgroundColor: colors.bg.surface,
    borderRadius: radii.lg,
    borderCurve: "continuous",
    overflow: "hidden",
  },
  groupRow: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    paddingHorizontal: 16,
    paddingVertical: 13,
    gap: 12,
  },
  groupRowBorder: {
    borderTopWidth: StyleSheet.hairlineWidth,
    borderTopColor: colors.border.subtle,
  },
  rowPressed: {
    backgroundColor: colors.bg.surfaceRecessed,
  },
  rowMuted: {
    opacity: 0.45,
  },
  rowTextCol: {
    flex: 1,
    gap: 2,
  },
  rowLabel: {
    fontSize: 15,
    fontWeight: "500",
    color: colors.ink.primary,
  },
  rowSub: {
    fontSize: 12,
    color: colors.ink.muted,
    fontVariant: ["tabular-nums"],
  },
  rowValue: {
    fontSize: 13,
    fontWeight: "500",
    color: colors.ink.secondary,
    fontVariant: ["tabular-nums"],
  },
  rowActionText: {
    fontSize: 14,
    fontWeight: "600",
    color: colors.ink.primary,
  },
  rowDangerLabel: {
    fontSize: 15,
    fontWeight: "500",
    color: colors.status.error,
  },
  rowDangerAction: {
    fontSize: 14,
    fontWeight: "600",
    color: colors.status.error,
  },
  radioOuter: {
    width: 20,
    height: 20,
    borderRadius: radii.pill,
    borderWidth: 1.5,
    borderColor: colors.ink.muted,
    alignItems: "center",
    justifyContent: "center",
  },
  radioOuterActive: {
    borderColor: colors.ink.primary,
  },
  radioInner: {
    width: 10,
    height: 10,
    borderRadius: radii.pill,
    backgroundColor: colors.ink.primary,
  },
  miniSegmentGroup: {
    flexDirection: "row",
    backgroundColor: colors.bg.surfaceRecessed,
    borderRadius: radii.sm,
    padding: 2,
    gap: 2,
  },
  miniSegment: {
    paddingHorizontal: 9,
    paddingVertical: 6,
    borderRadius: 8,
  },
  miniSegmentActive: {
    backgroundColor: colors.ink.primary,
  },
  miniSegmentText: {
    fontSize: 12,
    fontWeight: "500",
    color: colors.ink.secondary,
    fontVariant: ["tabular-nums"],
  },
  miniSegmentTextActive: {
    color: colors.ink.onSolid,
  },
  dimOverlay: {
    flex: 1,
    backgroundColor: colors.overlay.oledDim,
    alignItems: "center",
    justifyContent: "center",
    padding: spacing.xl,
  },
  dimPill: {
    flexDirection: "row",
    alignItems: "center",
    gap: 8,
    borderWidth: 1,
    borderColor: "#262121",
    borderRadius: radii.pill,
    paddingHorizontal: 16,
    paddingVertical: 10,
  },
  dimDot: {
    width: 6,
    height: 6,
    borderRadius: radii.pill,
    backgroundColor: colors.overlay.oledDimText,
  },
  dimText: {
    color: colors.overlay.oledDimText,
    fontSize: 12,
    fontVariant: ["tabular-nums"],
  },
  splashOverlay: {
    position: "absolute",
    top: 0,
    right: 0,
    bottom: 0,
    left: 0,
    zIndex: 999,
    backgroundColor: colors.bg.canvas,
    alignItems: "center",
    justifyContent: "center",
  },
  splashLockup: {
    alignItems: "center",
    gap: 14,
  },
  splashLogo: {
    width: 72,
    height: 72,
  },
  splashWordmark: {
    fontSize: 22,
    fontWeight: "600",
    lineHeight: 26,
    letterSpacing: -0.55,
    color: colors.ink.primary,
  },
});
