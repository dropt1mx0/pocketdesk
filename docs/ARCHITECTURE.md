# PocketDesk — Cross-Platform Zero-Trust Remote Access & Management System

## 1. System Architecture Diagram

```
+---------------------------------------------------------------------------------------------------+
|                                   MOBILE CLIENT (PWA / Browser)                                   |
|  +------------------+  +------------------+  +------------------+  +---------------------------+  |
|  | Virtual Trackpad |  |  xterm.js PTY    |  | File Explorer    |  | System, Power & Clipboard |  |
|  | & Touch Magnifier|  |  & Thumb Bar     |  | (Chunked Resume) |  | (Telemetry & WakeLock)    |  |
|  +--------+---------+  +--------+---------+  +--------+---------+  +-------------+-------------+  |
|           |                     |                     |                          |                |
|  +--------v---------------------v---------------------v--------------------------v-------------+  |
|  |             Transport & Multiplexer Engine (WebRTC + TLS 1.3 WSS Fallback)                  |  |
|  |  - WebCrypto Ed25519 Device Keypair (IndexedDB) + SPKI Cert Pinning                         |  |
|  |  - Auto-Reconnect (Exponential Backoff + Jitter) on Wi-Fi <-> 5G Handover                   |  |
|  |  - Channels: [0: Input P0] [1: Video RTP] [2: PTY/Control P1-P2] [3: File Chunks P3]         |  |
+--+---------------+--------------+--------------------+---------------------------+-------------+--+
                   |              |                    |                           |
         UDP / DTLS-SRTP    UDP / SCTP           TLS 1.3 / WSS              UDP / SCTP (Paced)
       (NAT: STUN / ICE)   (Unordered)        (Signaling + Fallback)       (64 KiB + SHA-256)
                   |              |                    |                           |
+------------------v--------------v--------------------v---------------------------v----------------+
|                                 HOST AGENT (pocketdesk-agent Daemon)                              |
|  +---------------------------------------------------------------------------------------------+  |
|  |                   Security & Session Plane (crates/pd-crypto)                               |  |
|  |  - ChaCha20-Poly1305 Encrypted Keystore (sealed with Argon2id / Machine-Key + 0600 perms)   |  |
|  |  - QR / 6-digit One-Time Pairing (X25519 Ephemeral ECDH + Ed25519 Mutual Signatures)        |  |
|  |  - Sliding-Window Rate Limiter & Lockout + Append-Only JSONL Audit Log                      |  |
|  +---------------------------------------------------------------------------------------------+  |
|  +---------------------------------------------------------------------------------------------+  |
|  |             Priority QoS Multiplexer & WebRTC Engine (str0m + Axum/Rustls)                  |  |
|  |  - Strict 4-Tier Scheduler: P0 Input (14B Binary) > P1 PTY > P2 Telemetry > P3 File Chunks  |  |
|  |  - STUN Reflexive Candidate Discovery + ICE + DTLS-SRTP Media + SCTP DataChannels           |  |
|  +-----+------------------------+--------------------+---------------------------+-------------+  |
|        |                        |                    |                           |                |
|  +-----v------------+  +--------v---------+  +-------v----------+  +-------------v-------------+  |
|  | HAL: Input       |  | HAL: Screen      |  | Persistent PTY   |  | System Control & FS       |  |
|  | (crates/pd-hal)  |  | (crates/pd-hal)  |  | (portable-pty)   |  | (sysinfo + zbus + sha2)   |  |
|  | - Linux:         |  | - Linux:         |  | - Ring-Buffer    |  | - 1Hz CPU/RAM/Temp/Batt   |  |
|  |   /dev/uinput    |  |   PipeWire +     |  |   Scrollback     |  | - Volume/Brightness/Lock  |  |
|  |   xdg-portal     |  |   VA-API / x264  |  |   (256 KiB)      |  | - login1 Inhibit WakeLock |  |
|  |   X11 XTest      |  |   X11 fallback   |  | - Seq Resume     |  | - Wake-on-LAN Magic Pkt   |  |
|  | - Windows:       |  | - Windows:       |  | - Win/Linux      |  | - Bidirectional Clipboard |  |
|  |   SendInput API  |  |   DXGI Dupl+NVENC|  |   ConPTY / PTY   |  | - Path-Safe Chunked FS    |  |
|  +------------------+  +------------------+  +------------------+  +---------------------------+  |
+---------------------------------------------------------------------------------------------------+
```

## 2. Channel Multiplexing & Anti-HoL Blocking Design

To guarantee **zero Head-of-Line (HoL) blocking** even while downloading a 500 MiB file over a constrained link:

1. **Channel P0 — Input (`pd-input`, WebRTC DataChannel `ordered: false, maxRetransmits: 0`, or Binary Frame type `0x01`)**
   - Ultra-compact fixed-size binary frames (10–14 bytes) for `MouseMoveRel(dx, dy)`, `MouseMoveAbs(x, y)`, `MouseBtn(btn, down)`, `Scroll(dx, dy)`, `Key(hid_or_evdev_code, down, modifiers)`.
   - Dispatched directly on the P0 high-priority task to OS input injection with zero JSON parsing and zero queue wait behind file transfers.
2. **Channel Media — Desktop Video (`RTP/SRTP` H.264/VP8 over WebRTC)**
   - Hardware encoder priority order on Linux: `vah264enc` (Intel/AMD VA-API) -> `nvh264enc` (NVIDIA NVENC) -> `x264enc tune=zerolatency` -> `vp8enc deadline=1` (PipeWire `ScreenCast` via `xdg-desktop-portal` on Wayland, `ximagesrc` on X11; DXGI Desktop Duplication on Windows).
   - Dynamic bitrate adaptation (`500 kbps` to `8 Mbps`) based on RTCP/WebRTC congestion feedback and RTT.
3. **Channel P1/P2 — Control, PTY & Telemetry (`pd-control`, ordered reliable DataChannel / Binary Frame `0x02`)**
   - Interactive PTY frames (`session_id`, `seq`, raw bytes, resize `cols x rows`, signal `SIGINT`/`SIGTERM`).
   - 1 Hz Telemetry snapshots, Clipboard sync events, Volume/Brightness/Lock/Power commands.
4. **Channel P3 — File Explorer & Chunked Transfer (`pd-files`, paced DataChannel / Binary Frame `0x03`)**
   - 64 KiB chunks (`transfer_id`, `offset`, `total_size`, `chunk_sha256`, `payload`).
   - Strict token-bucket / `bufferedAmount` backpressure pacing in both WebRTC SCTP and TLS WebSocket fallback so P0 Input and P1 PTY always preempt P3 File chunks.

## 3. Zero-Trust Security Model

- **Key Generation & Encrypted At-Rest Storage (`crates/pd-crypto`)**:
  - First run generates a host `Ed25519` signing identity keypair, a `TLS 1.3` ECDSA P-256 certificate (`rcgen`), and seals the private keys inside an encrypted keystore (`keystore.enc`) using `ChaCha20-Poly1305` with a key derived via `Argon2id` from a system/passphrase secret (`0600` file mode).
  - Never stores plaintext passwords, static tokens, or raw private keys on disk.
- **QR / One-Time PIN Pairing (`X25519 + Ed25519`)**:
  - `pocketdesk-agent pair` opens a 120-second single-use pairing window with a cryptographically random 6-digit PIN and ephemeral `X25519` public key, rendered as an ASCII QR code containing `{host_id, endpoints, spki_sha256, pairing_nonce, pin_hint}`.
  - Client generates its own `Ed25519` keypair (kept in browser IndexedDB), computes shared secret via `X25519` / HKDF-SHA256 bound to the 6-digit PIN and `spki_sha256` (MITM-proof!), and signs a binding proof. Host verifies & registers only the client's `Ed25519` public key.
- **Mutual Challenge-Response Auth & Rate Limiting**:
  - Every new session (including Wi-Fi <-> LTE reconnects) runs a fresh 32-byte random challenge signed by both Host (`Ed25519`) and Client (`Ed25519`) inside `TLS 1.3`.
  - Per-IP sliding-window rate limiter locks out brute-force pairing or signature failures with exponential cooldowns.
  - All security and privileged control actions are written to an append-only `audit.jsonl` log without ever logging secrets.

## 4. Directory Structure

```text
pocketdesk/
├── Cargo.toml                         # Rust workspace manifest
├── docs/
│   └── ARCHITECTURE.md                # Architecture, protocols, security & HAL spec
├── crates/
│   ├── pd-protocol/                   # Wire frames, binary input codec, QoS priority types, RPC schemas
│   ├── pd-crypto/                     # Encrypted keystore, Ed25519/X25519 pairing, rate limiter, audit log, TLS
│   ├── pd-hal/                        # OS HAL: Linux (uinput, portal, PipeWire/GStreamer, X11) & Windows (SendInput/DXGI)
│   └── pd-agent/                      # Host daemon: TLS/WSS server, str0m WebRTC engine, PTY manager, FS, sysctl, CLI
├── client/                            # Mobile-first React + TypeScript PWA (Vite)
│   ├── public/
│   │   ├── manifest.webmanifest
│   │   └── sw.js
│   └── src/
│       ├── crypto/                    # WebCrypto / Ed25519 keystore in IndexedDB + SPKI pairing parser
│       ├── transport/                 # Dual WebRTC + TLS WSS multiplexer, priority queue, exponential backoff
│       ├── components/                # Virtual Trackpad, Touch Magnifier, Modifier Keyboard, Terminal, Files, System
│       └── App.tsx
└── deploy/
    ├── systemd/
    │   ├── pocketdesk-agent.service   # Systemd unit (Session-independent daemon)
    │   └── 99-pocketdesk-uinput.rules # udev rule for /dev/uinput
    └── windows/
        └── install-service.ps1        # Windows Service + Session-0 helper setup
```
