# PocketDesk

Cross-platform, Zero-Trust Remote Access & Management (RMM) system for controlling your **Linux**, **macOS**, or **Windows** laptop/PC from any smartphone browser (PWA) — over local Wi-Fi or anywhere over 4G/5G via Cloudflare Tunnel.

## Key Features

- **Direct Screen Touch + Zoom + Trackpad**:
  - Control directly on the live desktop stream (`Touch` mode: tap to click, long-press or 2-finger tap for right click, double-tap+hold or `Drag` to drag, 2-finger pinch to zoom up to `3.5×`, 2-finger swipe to scroll, fullscreen mode `⛶`).
  - Switchable `Trackpad` mode with acceleration and thumb mouse buttons.
- **Persistent Mobile Terminal (`xterm.js` + `portable-pty`)**:
  - Live mobile IME keyboard bar (works with Android Gboard / iOS keyboards in English, Cyrillic/Russian, and UTF-8), `IUTF8` PTY support, `256 KiB` scrollback replay across Wi-Fi ↔ LTE handovers.
- **One-Scan Zero-Trust QR Pairing**:
  - Scan the terminal QR code with your phone's native camera app — opens the web cockpit and completes `X25519 + Ed25519 + PIN` pairing automatically with zero manual typing.
  - Encrypted at-rest keystore (`ChaCha20-Poly1305` + `Argon2id`), mutual `Ed25519` challenge-response, SPKI certificate pinning, sliding-window rate limiter, and append-only `audit.jsonl`.
- **Host Keyboard Layout Switcher & Unicode Input**:
  - Live `🌐 RU / US / UA` indicator & one-tap layout switcher (`Super+Space` on Linux/Windows, `Ctrl+Space` on macOS).
- **Anywhere Access (Wi-Fi ↔ 4G/5G)**:
  - Built-in `--cloudflare` Quick Tunnel flag (`trycloudflare.com`) or `--public-url` for permanent named tunnels, with automatic multi-endpoint failover and `WebCodecs` H.264 over `WSS` when carrier NAT blocks WebRTC UDP.
- **Non-Blocking Chunked File Explorer & System Controls**:
  - Strict 4-tier QoS multiplexer (`P0` Input > `P1` PTY/Video > `P2` Telemetry > `P3` 64 KiB SHA-256 verified file chunks), live CPU/RAM/thermal/battery telemetry, WakeLock, volume, lock screen, and Wake-on-LAN.

---

## Platform Matrix

| OS | Input Injection | Screen Capture (H.264) | System & Layout Control |
| :--- | :--- | :--- | :--- |
| **Linux** (Wayland & X11) | `/dev/uinput`, `xdg-desktop-portal` `RemoteDesktop`, X11 `XTEST` | PipeWire (`ScreenCast`), `ximagesrc`, VA-API / NVENC / `x264enc` | `loginctl`, `zbus` Inhibit WakeLock, `wpctl`/`pactl`, GNOME `gsettings` |
| **macOS** (Apple Silicon & Intel) | CoreGraphics `CGEvent` + native Unicode | `ffmpeg` `avfoundation` (`h264_videotoolbox` / `libx264`) | `caffeinate`, `CGSession`, `osascript` volume/power, `pmset`, `Ctrl+Space` |
| **Windows** (10 / 11) | Win32 `SendInput` (mouse, scancodes, modifiers, Unicode) | `ffmpeg` `gdigrab` (`h264_nvenc` / `qsv` / `amf` / `libx264`) | `SetThreadExecutionState`, `LockWorkStation`, `GetSystemPowerStatus`, `Win+Space` |

---

## Quick Start

### 1. Prerequisites

- **All platforms**: [Rust toolchain](https://rustup.rs/), [Node.js](https://nodejs.org/) (18+), and optionally [`cloudflared`](https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/downloads/) for access outside Wi-Fi.
- **Linux**: Python 3 + PyGObject + GStreamer (`python3-gi`, `gstreamer1.0-plugins-ugly` or `vaapi`, `pipewire`), `libxcb` / `pkg-config`.
- **macOS**: `brew install ffmpeg cloudflared` (grant **Screen Recording** & **Accessibility** permissions to your terminal / binary in *System Settings → Privacy & Security*).
- **Windows**: Install `ffmpeg` (e.g. `winget install Gyan.FFmpeg`) and optionally `cloudflared` (`winget install Cloudflare.cloudflared`), ensuring both are in `PATH`.

### 2. Build the Mobile PWA Client

```bash
cd client
npm install
npm run build
cd ..
```

### 3. Run the Host Agent

**Local Wi-Fi only:**
```bash
cargo run --release -p pd-agent -- --pair-on-start --port 8443
```

**Anywhere (Wi-Fi + 4G/5G via Cloudflare Quick Tunnel, no domain needed):**
```bash
cargo run --release -p pd-agent -- --pair-on-start --cloudflare --port 8443
```

Scan the printed QR code with your phone camera! To generate a fresh pairing QR while the agent is already running:
```bash
cargo run --release -p pd-agent -- pair
```

---

## Detailed Server & Always-On Hosting Guide

See **[`docs/HOSTING_GUIDE.md`](docs/HOSTING_GUIDE.md)** for full step-by-step instructions (in Russian & English) on:
- Setting up a permanent custom domain with **Cloudflare Named Tunnel** (`https://desk.yourdomain.com`)
- Running 24/7 as a background service on **Linux (`systemd`)**, **macOS (`LaunchAgent`)**, and **Windows (`Task Scheduler` / Service)**
- Hosting through your own **VPS / WireGuard / Tailscale**
- Security checklist before publishing or exposing to the internet

## Architecture

See [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for the wire protocol, QoS multiplexer, and Zero-Trust cryptography specification.
