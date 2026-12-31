<p align="center">
  <img src="../../.github/assets/coherence-banner.png" alt="Coherence logo and wordmark" width="460" />
</p>

# Coherence Desktop

Windows desktop receiver, control surface, and virtual webcam/microphone host for [Coherence](../../README.md), built with Tauri v2, React 19, and Rust.

## What lives here

- **Frontend (`src/`):** Connection radar (Wi-Fi / USB / QR modal), live canvas preview, audio router & DSP mode selector, resolution/bitrate presets, orientation/mirror/zoom/exposure controls, and virtual camera status controls.
- **Tauri backend (`src-tauri/src/`):**
  - `lib.rs` — App state, system tray background mode, pairing/discovery commands, and stats polling.
  - `vcam_admin.rs` — UAC-elevated registration and uninstall for `coherence_vcam.dll` / `coherence_vcam_mf.dll` in `%ProgramData%\Coherence\`, plus Authenticode-verified VB-CABLE installation.
  - `build.rs` — Compiles C++ virtual camera DLLs from [drivers/windows-vcam](../../drivers/windows-vcam) using MSVC `cl.exe` and generates the embedded standby logo mask from [public/coherence-logo.png](public/coherence-logo.png).
- **WebView security (`src-tauri/tauri.conf.json`):** Enforces a restrictive CSP and bundles the production frontend from `dist/`.

## Prerequisites

- Windows 10/11 (x64) with Visual Studio C++ Build Tools + Windows SDK (`cl.exe` and Media Foundation / DirectShow libs)
- Rust stable (`x86_64-pc-windows-msvc`)
- Node.js 22+ and `pnpm`

## Commands

Run from repository root (or inside `apps/desktop`):

```powershell
# Typecheck frontend
pnpm --filter @coherence/desktop typecheck

# Run Tauri + Vite in development
pnpm desktop:dev

# Run Rust tests for the desktop crate
cargo test --locked --manifest-path apps/desktop/src-tauri/Cargo.toml

# Build production NSIS (.exe) and MSI installers
pnpm deploy:desktop
```

Because this repository uses a Cargo workspace at the root, compiled outputs are written to `target\release\`:

- Installer EXE: `target\release\bundle\nsis\Coherence_0.1.0_x64-setup.exe`
- MSI package: `target\release\bundle\msi\Coherence_0.1.0_x64_en-US.msi`
- Raw binary: `target\release\desktop.exe`
