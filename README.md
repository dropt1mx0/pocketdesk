<div align="center">

# PocketDesk

**Cross-platform, Zero-Trust Remote Access & Management (RMM) from any smartphone browser.**  
Turn your **Linux**, **macOS**, or **Windows** laptop/PC into a private 24/7 workstation reachable over local Wi-Fi, **Tailscale** (direct P2P without a VPS or domain), or **Cloudflare Tunnel**.

![Platforms](https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows-blue?style=flat-square)
![Backend](https://img.shields.io/badge/agent-Rust%20(Axum%20%2B%20str0m)-orange?style=flat-square)
![Frontend](https://img.shields.io/badge/client-React%20%2B%20TypeScript%20PWA-61dafb?style=flat-square)
![License](https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-green?style=flat-square)

[Quick Start](#quick-start) · [24/7 Server Mode (No VPS)](#247-server-mode-no-vps-needed) · [Platform Matrix](#platform-matrix) · [Hosting Guide (RU)](docs/HOSTING_GUIDE.md) · [Architecture](docs/ARCHITECTURE.md)

</div>

---

## Why PocketDesk?

Most remote-desktop tools either depend on third-party cloud relays, lack a real mobile terminal, or freeze input while transferring files. **PocketDesk** runs directly on your machine as a lightweight Rust daemon and serves a mobile-first **PWA cockpit** with strict QoS isolation and end-to-end cryptographic device authentication.

### Key Features

- **Direct Screen Touch + Zoom + Trackpad**
  - **Touch mode:** tap to click, long-press or 2-finger tap to right-click, double-tap+hold or `Drag` toggle to drag, 2-finger pinch-to-zoom up to `3.5×`, 2-finger scroll, and fullscreen `⛶`.
  - **Trackpad mode:** relative cursor acceleration and thumb mouse buttons.
- **Persistent Mobile Terminal (`xterm.js` + `portable-pty`)**
  - Mobile IME helper bar for Android Gboard / iOS keyboards (Latin, Cyrillic, UTF-8), `IUTF8` PTY mode, and a `256 KiB` scrollback ring buffer that survives Wi-Fi ↔ 4G/5G handovers.
- **One-Scan Zero-Trust QR Pairing (`X25519 + Ed25519 + PIN`)**
  - Scan the terminal QR code with your phone's camera to open the PWA and complete pairing automatically — no static passwords or manual IP typing.
  - At-rest encrypted keystore (`ChaCha20-Poly1305` + `Argon2id` + `0600` permissions), mutual `Ed25519` challenge-response, `SPKI` certificate pinning, sliding-window rate limiter, and append-only `audit.jsonl`.
- **Host Keyboard Layout Switcher & Unicode Input**
  - Live `🌐 RU / US / UA` indicator and one-tap layout switcher (`Super+Space` on Linux/Windows, `Ctrl+Space` on macOS).
- **Anywhere Access (Wi-Fi ↔ 4G/5G)**
  - **Tailscale P2P:** direct WireGuard UDP + WebRTC with lowest latency, zero VPS, and zero domain required.
  - **Cloudflare Quick Tunnel (`--cloudflare`):** instant HTTPS `*.trycloudflare.com` endpoint with automatic `WebCodecs` H.264 over `WSS` fallback when carrier NAT blocks UDP.
  - **Cloudflare Named Tunnel / Custom VPS (`--public-url`):** permanent HTTPS domain support.
- **Non-Blocking 4-Tier QoS Multiplexer & System Controls**
  - `P0` Input > `P1` PTY / Video > `P2` 1 Hz Telemetry (CPU/RAM/thermal/battery) > `P3` 64 KiB SHA-256 verified file chunks. Includes WakeLock (`systemd-inhibit` / `caffeinate` / `SetThreadExecutionState`), volume, lock screen, Wake-on-LAN, and one-tap **Stop Agent** (`System` tab).
- **Linux Desktop Control Center (`GTK4 + Libadwaita`)**
  - Optional native desktop launcher ([`pocketdesk_gui.py`](pocketdesk_gui.py)) with one-click Start/Stop, live CPU/RAM metrics, Cloudflare/Tailscale/LAN quick links, graphical QR pairing, and a built-in interactive terminal (`journalctl` live logs + shell prompt).

---

## Screenshots

<table>
  <tr>
    <td width="72%" valign="top">
      <strong>Linux Desktop Control Center (GUI + Built-in Terminal)</strong><br/><br/>
      <img src="docs/screenshots/desktop-control-center.png" alt="PocketDesk Desktop Control Center GUI" width="100%"/>
    </td>
    <td width="28%" valign="top">
      <strong>Mobile Zero-Trust PWA</strong><br/><br/>
      <img src="docs/screenshots/mobile-cockpit.png" alt="PocketDesk Mobile PWA" width="100%"/>
    </td>
  </tr>
</table>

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

- **All platforms:** [Rust toolchain](https://rustup.rs/), [Node.js](https://nodejs.org/) (18+), and optionally [`cloudflared`](https://developers.cloudflare.com/cloudflare-one/connections/connect-networks/downloads/) or [Tailscale](https://tailscale.com/).
- **Linux (Ubuntu/Debian):**
  ```bash
  sudo apt update
  sudo apt install -y python3-gi gir1.2-gst-plugins-base-1.0 gir1.2-gstreamer-1.0 \
    gstreamer1.0-plugins-good gstreamer1.0-plugins-ugly gstreamer1.0-pipewire pkg-config
  ```
- **macOS:**
  ```bash
  brew install ffmpeg cloudflared
  ```
  *(Grant **Screen Recording** & **Accessibility** permissions to your terminal / binary in System Settings → Privacy & Security.)*
- **Windows:**
  ```powershell
  winget install Gyan.FFmpeg
  winget install Cloudflare.cloudflared
  ```

### 2. Build the Mobile PWA & Host Agent

```bash
git clone https://github.com/dropt1mx0/pocketdesk.git
cd pocketdesk

# Build the React PWA client
cd client
npm install
npm run build
cd ..

# Build the Rust host daemon
cargo build --release -p pd-agent
```

### 3. Run the Agent

**Local Wi-Fi only:**
```bash
cargo run --release -p pd-agent -- --pair-on-start --port 8443
```

**Anywhere over 4G/5G without a domain (Cloudflare Quick Tunnel):**
```bash
cargo run --release -p pd-agent -- --pair-on-start --cloudflare --port 8443
```

**Permanent P2P over Tailscale:**
```bash
cargo run --release -p pd-agent -- --pair-on-start --public-url "https://$(tailscale ip -4):8443" --port 8443
```

Scan the printed QR code with your phone's camera (or open the printed `Auto-Link`).

---

## 24/7 Server Mode (No VPS Needed)

You can turn an old laptop into an always-on personal server in minutes using **Tailscale** + **`systemd --user`** (on Linux Wayland) and lid-close protection — no VPS, port forwarding, or custom domain required:

```bash
# 1. Install Tailscale on laptop & phone, then grab your static Tailscale IPv4
tailscale ip -4

# 2. Install binary, PWA assets, and /dev/uinput udev rule
sudo cp target/release/pd-agent /usr/local/bin/pocketdesk-agent
sudo mkdir -p /usr/local/share/pocketdesk
sudo cp -r client/dist /usr/local/share/pocketdesk/client-dist
sudo cp deploy/systemd/99-pocketdesk-uinput.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules && sudo udevadm trigger
sudo usermod -aG input,video,render "$USER"

# 3. Enable user-session autostart (Wayland-compatible)
mkdir -p ~/.config/systemd/user
cp deploy/systemd/pocketdesk-agent.user.service ~/.config/systemd/user/pocketdesk-agent.service
sed -i "s/<TAILSCALE_IP>/$(tailscale ip -4)/g" ~/.config/systemd/user/pocketdesk-agent.service
systemctl --user daemon-reload
systemctl --user enable --now pocketdesk-agent

# 4. Pair your phone
pocketdesk-agent pair

# 5. (Optional) Install the Linux Desktop Control Center shortcut
./deploy/linux/install-desktop.sh
```

For full step-by-step instructions — including **preventing laptop sleep on lid close**, **X11 system-wide service**, **Cloudflare Named Tunnel**, **macOS LaunchAgent**, **Windows Task Scheduler**, and **troubleshooting** — see **[`docs/HOSTING_GUIDE.md`](docs/HOSTING_GUIDE.md)**.

---

## CLI Reference

| Command | Description |
| :--- | :--- |
| `pocketdesk-agent --pair-on-start --port 8443` | Start daemon and immediately print a 300s QR/PIN pairing session |
| `pocketdesk-agent --cloudflare` | Automatically open a `trycloudflare.com` HTTPS tunnel |
| `pocketdesk-agent --public-url <URL>` | Advertise a permanent HTTPS endpoint (Tailscale / Named Tunnel / VPS) |
| `pocketdesk-agent pair` | Mint a fresh 120s one-time QR code & PIN on the running agent |
| `pocketdesk-agent devices` | List paired trusted mobile devices |
| `pocketdesk-agent revoke <DEVICE_ID>` | Revoke trust for a paired device |

---

## Documentation

- **[`docs/HOSTING_GUIDE.md`](docs/HOSTING_GUIDE.md)** — Complete 24/7 Server & Hosting Guide (Tailscale, Cloudflare Quick/Named Tunnel, Linux Wayland/X11, macOS, Windows, VPS, Troubleshooting, Security Checklist).
- **[`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md)** — Wire protocol, 4-tier QoS multiplexer, HAL backends, and Zero-Trust cryptography specification.

---

<div align="center">
<sub>Licensed under MIT OR Apache-2.0 · Secrets and keystores are stored outside the repository in the OS user data directory.</sub>
</div>
