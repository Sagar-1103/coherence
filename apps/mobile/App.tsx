import { useEffect, useRef, useState } from "react";
import { StatusBar } from "expo-status-bar";
import {
  Animated,
  Image,
  PermissionsAndroid,
  Platform,
  Pressable,
  SafeAreaView,
  StatusBar as RNStatusBar,
  StyleSheet,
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
  CoherenceStream,
  type StreamStatus,
} from "./modules/coherence-stream/src";

const logoSource = require("./assets/coherence-logo.png");

function FlipGlyph({ color }: { color: string }) {
  return (
    <View style={glyphStyles.box}>
      <View style={[glyphStyles.arcTop, { borderColor: color }]} />
      <View style={[glyphStyles.arcBottom, { borderColor: color }]} />
    </View>
  );
}

function TorchGlyph({ color, active }: { color: string; active: boolean }) {
  return (
    <View style={glyphStyles.torchWrap}>
      <View
        style={[
          glyphStyles.torchHead,
          { borderColor: color },
          active && { backgroundColor: color },
        ]}
      />
      <View style={[glyphStyles.torchStem, { backgroundColor: color }]} />
    </View>
  );
}

export default function App() {
  const [status, setStatus] = useState<StreamStatus>({
    state: "idle",
    port: 47470,
    width: 1280,
    height: 720,
    fps: 30,
    activeLens: "back",
    localIp: CoherenceStream?.getLocalIpAddress() ?? null,
  });
  const [torchOn, setTorchOn] = useState(false);
  const [dimmed, setDimmed] = useState(false);
  const [permissionError, setPermissionError] = useState<string | null>(null);
  const lastTapRef = useRef(0);
  const shutterScale = useRef(new Animated.Value(1)).current;

  useEffect(() => {
    if (!CoherenceStream) return;
    const sub = CoherenceStream.addListener("onStatusChange", (next) => {
      setStatus(next);
      if (next.state === "idle") {
        setTorchOn(false);
        setDimmed(false);
      }
    });
    return () => {
      sub.remove();
      void CoherenceStream?.stopServer();
    };
  }, []);

  const isStreaming = status.state === "listening" || status.state === "connected";

  function animateShutter(toValue: number) {
    Animated.spring(shutterScale, {
      toValue,
      useNativeDriver: true,
      damping: motion.spring.damping,
      stiffness: motion.spring.stiffness,
      mass: motion.spring.mass,
    }).start();
  }

  async function handleToggleStream() {
    if (!CoherenceStream) return;
    setPermissionError(null);

    if (isStreaming) {
      await CoherenceStream.stopServer();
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

    await CoherenceStream.startServer({
      width: 1280,
      height: 720,
      fps: 30,
      bitrate: 2_500_000,
      port: 47470,
      facing: status.activeLens,
    });
  }

  async function handleSwitchLens() {
    if (!CoherenceStream || !isStreaming) return;
    setTorchOn(false);
    await CoherenceStream.switchCamera();
  }

  async function handleToggleTorch() {
    if (!CoherenceStream || !isStreaming || status.activeLens === "front") return;
    const next = !torchOn;
    setTorchOn(next);
    await CoherenceStream.setTorch(next);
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
    : `USB (ADB) · :${status.port}`;

  const badgeText =
    status.state === "connected"
      ? "LIVE · CONNECTED"
      : status.state === "listening"
        ? "READY · LISTENING"
        : status.state === "error"
          ? "ERROR"
          : "720P30 · H.264";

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
            Streaming · 720p30 · Double-tap to wake
          </Text>
        </View>
        <StatusBar style="light" hidden />
      </Pressable>
    );
  }

  return (
    <SafeAreaView style={styles.safeArea}>
      <View style={styles.container}>
        <View style={styles.topbar}>
          <View style={styles.brand}>
            <Image
              source={logoSource}
              style={styles.logo}
              resizeMode="contain"
              accessibilityLabel="Coherence logo"
            />
            <Text style={styles.title}>Coherence Mobile</Text>
          </View>

          {isStreaming ? (
            <Pressable
              onPress={() => setDimmed(true)}
              accessibilityRole="button"
              accessibilityLabel="Dim screen to save battery"
              style={({ pressed }) => [
                styles.dimButton,
                pressed && styles.btnPressedSoft,
              ]}
            >
              <Text style={styles.dimButtonText}>Dim</Text>
            </Pressable>
          ) : (
            <View style={styles.statusPill}>
              <View style={[styles.dot, styles.dotIdle]} />
              <Text style={styles.statusBadgeText}>Standby</Text>
            </View>
          )}
        </View>

        <View style={styles.previewStage}>
          {isStreaming && CoherencePreviewView ? (
            <CoherencePreviewView active style={styles.previewNative} />
          ) : (
            <View style={styles.previewPlaceholder}>
              <View style={styles.standbyHalo}>
                <Image
                  source={logoSource}
                  style={styles.standbyLogo}
                  resizeMode="contain"
                />
              </View>
              <Text style={styles.standbyTitle}>
                {CoherenceStream ? "Waiting to stream" : "Dev build required"}
              </Text>
              <Text style={styles.placeholderText}>
                {CoherenceStream
                  ? "Tap the shutter below to start broadcasting your camera."
                  : "Run npx expo run:android to enable native Camera2 streaming."}
              </Text>
            </View>
          )}

          <View style={styles.hudTop}>
            <View style={styles.hudPill}>
              <View
                style={[
                  styles.dot,
                  status.state === "connected"
                    ? styles.dotConnected
                    : status.state === "listening"
                      ? styles.dotListening
                      : status.state === "error"
                        ? styles.dotError
                        : styles.dotStandby,
                ]}
              />
              <Text style={styles.hudText}>{badgeText}</Text>
            </View>
          </View>

          <View style={styles.hudBottom}>
            <View style={styles.hudPill}>
              <Text style={styles.endpointText} numberOfLines={1}>
                {permissionError ??
                  (status.state === "error" && status.error
                    ? status.error
                    : status.state === "connected" && status.clientIp
                      ? `Desktop · ${status.clientIp}`
                      : endpointLabel)}
              </Text>
            </View>
          </View>
        </View>

        <View style={styles.thumbDock}>
          <View style={styles.sideSlot}>
            <Pressable
              onPress={() => void handleSwitchLens()}
              disabled={!isStreaming}
              accessibilityRole="button"
              accessibilityLabel={`Switch camera lens, currently ${status.activeLens}`}
              style={({ pressed }) => [
                styles.circleBtn,
                pressed && styles.btnPressedSoft,
                !isStreaming && styles.btnDisabled,
              ]}
            >
              <FlipGlyph color={colors.ink.primary} />
            </Pressable>
            <Text style={styles.slotCaption}>
              {status.activeLens === "front" ? "Front" : "Back"}
            </Text>
          </View>

          <View style={styles.shutterSlot}>
            <Animated.View style={{ transform: [{ scale: shutterScale }] }}>
              <Pressable
                onPressIn={() => animateShutter(0.93)}
                onPressOut={() => animateShutter(1)}
                onPress={() => void handleToggleStream()}
                disabled={!CoherenceStream}
                accessibilityRole="button"
                accessibilityLabel={
                  isStreaming ? "Stop camera stream" : "Start camera stream"
                }
                style={[
                  styles.shutterRing,
                  !CoherenceStream && styles.btnDisabled,
                ]}
              >
                <View
                  style={[
                    styles.shutterCore,
                    isStreaming ? styles.shutterCoreStop : styles.shutterCoreStart,
                  ]}
                />
              </Pressable>
            </Animated.View>
            <Text style={styles.slotCaption}>
              {isStreaming ? "Stop" : "Stream"}
            </Text>
          </View>

          <View style={styles.sideSlot}>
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
      </View>
      <StatusBar style="dark" />
    </SafeAreaView>
  );
}

const androidTopInset =
  Platform.OS === "android" ? (RNStatusBar.currentHeight ?? 24) : 0;

const glyphStyles = StyleSheet.create({
  box: {
    width: 18,
    height: 18,
    alignItems: "center",
    justifyContent: "center",
  },
  arcTop: {
    width: 15,
    height: 8,
    borderTopWidth: 1.8,
    borderLeftWidth: 1.8,
    borderRightWidth: 1.8,
    borderTopLeftRadius: 8,
    borderTopRightRadius: 8,
  },
  arcBottom: {
    width: 15,
    height: 8,
    marginTop: 2,
    borderBottomWidth: 1.8,
    borderLeftWidth: 1.8,
    borderRightWidth: 1.8,
    borderBottomLeftRadius: 8,
    borderBottomRightRadius: 8,
  },
  torchWrap: {
    alignItems: "center",
    justifyContent: "center",
    gap: 1.5,
  },
  torchHead: {
    width: 10,
    height: 6,
    borderWidth: 1.8,
    borderRadius: 2,
  },
  torchStem: {
    width: 4,
    height: 10,
    borderRadius: 2,
  },
});

const styles = StyleSheet.create({
  safeArea: {
    flex: 1,
    backgroundColor: colors.bg.canvas,
    paddingTop: androidTopInset,
  },
  container: {
    flex: 1,
    backgroundColor: colors.bg.canvas,
    paddingHorizontal: spacing.lg,
    paddingTop: spacing.md,
    paddingBottom: spacing.lg,
    gap: spacing.md,
  },
  topbar: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-between",
    gap: spacing.sm,
  },
  brand: {
    flexDirection: "row",
    alignItems: "center",
    gap: 10,
  },
  logo: {
    width: 28,
    height: 28,
  },
  title: {
    fontSize: 18,
    fontWeight: typography.display.weight,
    letterSpacing: -0.4,
    color: colors.ink.primary,
  },
  statusPill: {
    flexDirection: "row",
    alignItems: "center",
    gap: 6,
    backgroundColor: colors.bg.surface,
    borderWidth: 1,
    borderColor: colors.border.subtle,
    borderRadius: radii.pill,
    paddingHorizontal: 12,
    paddingVertical: 6,
  },
  statusBadgeText: {
    fontSize: 12,
    fontWeight: "500",
    color: colors.ink.primary,
  },
  dimButton: {
    backgroundColor: colors.bg.surface,
    borderWidth: 1,
    borderColor: colors.border.subtle,
    borderRadius: radii.pill,
    paddingHorizontal: 14,
    paddingVertical: 6,
  },
  dimButtonText: {
    fontSize: 12,
    fontWeight: "500",
    color: colors.ink.primary,
  },
  dot: {
    width: 7,
    height: 7,
    borderRadius: radii.pill,
  },
  dotConnected: {
    backgroundColor: colors.status.live,
  },
  dotListening: {
    backgroundColor: colors.bg.canvas,
  },
  dotError: {
    backgroundColor: colors.status.error,
  },
  dotStandby: {
    backgroundColor: "rgba(241, 211, 211, 0.65)",
  },
  dotIdle: {
    backgroundColor: colors.ink.muted,
  },
  previewStage: {
    flex: 1,
    borderRadius: radii.xl,
    borderCurve: "continuous",
    backgroundColor: colors.bg.stageDark,
    borderWidth: 1,
    borderColor: colors.border.onDark,
    overflow: "hidden",
    position: "relative",
    boxShadow: shadows.stage,
  },
  previewNative: {
    flex: 1,
  },
  hudTop: {
    position: "absolute",
    top: 14,
    left: 14,
    zIndex: 3,
  },
  hudBottom: {
    position: "absolute",
    bottom: 14,
    left: 14,
    right: 14,
    alignItems: "center",
    zIndex: 3,
  },
  hudPill: {
    flexDirection: "row",
    alignItems: "center",
    gap: 7,
    backgroundColor: colors.overlay.hudDark,
    borderWidth: 1,
    borderColor: colors.border.onDarkHighlight,
    borderRadius: radii.pill,
    paddingHorizontal: 12,
    paddingVertical: 6,
  },
  hudText: {
    fontSize: 11,
    fontWeight: "600",
    letterSpacing: 0.4,
    color: colors.ink.onSolid,
    fontVariant: ["tabular-nums"],
  },
  endpointText: {
    fontSize: 12,
    fontWeight: "500",
    fontVariant: ["tabular-nums"],
    color: colors.ink.onSolid,
  },
  previewPlaceholder: {
    flex: 1,
    alignItems: "center",
    justifyContent: "center",
    padding: spacing.xl,
    gap: 10,
  },
  standbyHalo: {
    width: 68,
    height: 68,
    borderRadius: radii.lg,
    borderCurve: "continuous",
    backgroundColor: colors.bg.canvas,
    alignItems: "center",
    justifyContent: "center",
    marginBottom: 4,
  },
  standbyLogo: {
    width: 34,
    height: 34,
  },
  standbyTitle: {
    fontSize: 17,
    fontWeight: "500",
    color: colors.ink.onSolid,
  },
  placeholderText: {
    fontSize: typography.caption.size,
    color: colors.ink.onDarkMuted,
    textAlign: "center",
    lineHeight: 20,
  },
  thumbDock: {
    flexDirection: "row",
    alignItems: "center",
    justifyContent: "space-around",
    backgroundColor: colors.bg.surface,
    borderRadius: radii.xl,
    borderCurve: "continuous",
    borderWidth: 1,
    borderColor: colors.border.highlight,
    paddingVertical: 14,
    paddingHorizontal: spacing.md,
    boxShadow: shadows.raised,
  },
  sideSlot: {
    alignItems: "center",
    gap: 6,
    minWidth: 64,
  },
  shutterSlot: {
    alignItems: "center",
    gap: 6,
  },
  circleBtn: {
    width: 48,
    height: 48,
    borderRadius: radii.pill,
    backgroundColor: colors.bg.surfaceRecessed,
    borderWidth: 1,
    borderColor: colors.border.subtle,
    alignItems: "center",
    justifyContent: "center",
  },
  circleBtnActive: {
    backgroundColor: colors.ink.primary,
  },
  shutterRing: {
    width: 64,
    height: 64,
    borderRadius: radii.pill,
    borderWidth: 3,
    borderColor: colors.ink.primary,
    padding: 4,
    alignItems: "center",
    justifyContent: "center",
    backgroundColor: colors.bg.surface,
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
    width: 22,
    height: 22,
    borderRadius: 6,
    borderCurve: "continuous",
    backgroundColor: colors.status.error,
  },
  slotCaption: {
    fontSize: 12,
    fontWeight: "500",
    color: colors.ink.secondary,
  },
  btnPressedSoft: {
    opacity: 0.85,
    transform: [{ scale: 0.96 }],
  },
  btnDisabled: {
    opacity: 0.38,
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
});
