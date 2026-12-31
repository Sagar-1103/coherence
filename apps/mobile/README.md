<p align="center">
  <img src="../../.github/assets/coherence-banner.png" alt="Coherence logo and wordmark" width="460" />
</p>

# Coherence Mobile

Android camera and microphone streamer for [Coherence](../../README.md), built with Expo (`~58.1.5`), React Native (`0.88.2`), and a local Kotlin Expo Module (`coherence-stream`).

> [!IMPORTANT]
> **Expo Go is not supported.** Coherence uses native Android `Camera2`, `MediaCodec`, `AudioRecord`, a foreground service (`CoherenceForegroundService`), and raw TCP/UDP sockets inside [modules/coherence-stream](modules/coherence-stream).

## What lives here

- **UI (`App.tsx`):** Standby pairing screen (displays local Wi-Fi IP + 6-digit PIN + QR scanner), active camera preview, resolution/FPS/codec/audio settings, and one-tap background shutdown.
- **Native module (`modules/coherence-stream/`):**
  - `CoherenceStreamer.kt` — `Camera2` capture pipeline, `MediaCodec` H.264/HEVC encoding, `AudioRecord` PCM capture, TCP stream server (`47470`), UDP discovery responder (`47471`), HMAC-SHA256 challenge-response authentication, per-IP failure lockouts, and QR pairing client.
  - `CoherenceForegroundService.kt` — Keeps camera and mic streaming active while the app is backgrounded or dimmed.
  - `CoherenceQrScannerView.kt` — CameraX/ZXing QR view for scanning the desktop pairing code.
- **CNG / EAS build config:** [modules/coherence-stream/android/src/main/AndroidManifest.xml](modules/coherence-stream/android/src/main/AndroidManifest.xml), [plugins/withCoherenceAndroid.js](plugins/withCoherenceAndroid.js), and [eas.json](eas.json) allow `expo prebuild --clean` and EAS Cloud builds without checking in `android/`.

## Commands

Run from `apps/mobile` or use the root workspace shortcuts:

```powershell
# Typecheck React Native code
pnpm --filter @coherence/mobile typecheck

# Build & install debug native build on a connected Android phone
pnpm mobile:android

# Regenerate the ephemeral android/ project via Expo CNG
pnpm mobile:prebuild

# Verify native Kotlin compilation locally (requires Android SDK + JDK)
apps\mobile\android\gradlew.bat -p apps\mobile\android :coherence-stream:compileDebugKotlin
```

### Cloud APK builds (Expo EAS)

1. Link your Expo project once (populates `expo.extra.eas.projectId` in [app.json](app.json)):
   ```powershell
   cd apps\mobile
   pnpm dlx eas-cli init
   ```
2. Build a signed standalone `.apk`:
   ```powershell
   # Production release APK
   pnpm deploy:mobile:prod

   # Internal preview APK / dev client APK
   pnpm deploy:mobile:preview
   pnpm deploy:mobile:dev
   ```
