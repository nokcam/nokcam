# Third-Party Components and Licenses

The license of each dependency is reviewed before it is added (spec, section 4.8). The core nokcam codebase is distributed under **AGPL-3.0-or-later**, and device profiles under **CC BY 4.0**.

## Core (Rust)

| Component | Purpose | License |
| --- | --- | --- |
| `serde`, `serde_json`, `base64` | Serialization of events, settings, QR packages, and reports | MIT OR Apache-2.0 |
| `iroh` (`1.7`, `tls-ring`) | P2P transport: QUIC, NAT hole-punching, network migration, and backup relays | MIT OR Apache-2.0 |
| `tokio` | Async runtime for P2P tunnels and background tasks | MIT |
| `ureq` (`3`) + `rustls` | HTTPS client for the Bot API and cloud backups without OpenSSL | MIT OR Apache-2.0 |
| `chacha20poly1305` (XChaCha20-Poly1305) | Streaming end-to-end encryption of cloud backups | MIT OR Apache-2.0 |
| `ed25519-dalek`, `sha2`, `hmac`, `getrandom` | RAM package signing, HMAC signatures for BLE alerts, cryptographic keys and codes | MIT OR Apache-2.0 / BSD-3-Clause |
| `bip39` (`3`) | Generating and verifying 24-word encryption key recovery phrases | MIT |
| `smb2` (`0.44`) | Writing backups to SMB2/3 shares | MIT |
| `tar`, `flate2`, `zip` (`4`) | Archives for data packages and diagnostic reports | MIT OR Apache-2.0 |
| `lettre` (`0.11`) + `rustls` | Optional SMTP email alerts and daily/weekly digests via VPS | MIT |
| `reqwest` (`0.13`) + `tokio-websockets` | HTTPS and WebSocket clients for P2P/WebRTC signaling and webhooks | MIT OR Apache-2.0 |
| `jni` (`0.21`, Android only) | Kotlin ↔ Rust bridge | MIT OR Apache-2.0 |
| `tempfile` (dev) | Atomic writes and test isolation | MIT OR Apache-2.0 |

## Server Test Harness / Headless Node (`platform/desktop`)

| Component | Purpose | License |
| --- | --- | --- |
| `axum` (`0.8`), `tower-http` | HTTP interface of the server node and static file serving | MIT |
| `turn`, `webrtc-util` (`0.17`) | Built-in TURN server for end-to-end WebRTC | MIT OR Apache-2.0 |

## Android

| Component | Purpose | License |
| --- | --- | --- |
| AndroidX Core / Activity / SplashScreen (`core-splashscreen:1.0.1`) | Compatibility with Android 7.0+ and branded splash screen on Android 7–16 | Apache-2.0 |
| JSch (`com.github.mwiede:jsch:0.2.20`) | SSH/SFTP connection for the wizard installing a hub node on the user's VPS | BSD-3-Clause |
| AndroidX Fragment (`1.8.6`) | `FragmentActivity` host for system dialogs and compatibility with ActivityResultRegistry | Apache-2.0 |
| AndroidX Biometric (`1.1.0`) | Identity confirmation (fingerprint / device PIN) when disarming guard | Apache-2.0 |
| CameraX (`core`, `camera2`, `lifecycle`, `video`, `view`) | Preview, frame analysis, hardware H.264 recording to MP4 | Apache-2.0 |
| WebRTC (`io.github.webrtc-sdk:android:150.7871.10`) | Hardware H.264 + Opus, adaptive bitrate, and two-way audio (minSdk 21) | BSD-3-Clause |
| ZXing (`core:3.5.3`, `zxing-android-embedded:4.3.0`) | Generating and scanning pairing QR codes | Apache-2.0 |
| AppAuth (`0.11.1`) | OAuth 2.0 + PKCE for Google Drive, Dropbox, OneDrive, and Yandex Disk | Apache-2.0 |
| Kotlin / Kotlinx | Language of the thin shell | Apache-2.0 |

## Ideas and Patterns (No Code Copied)

- **Frigate / Motion / ZoneMinder** — background grid model for the motion detector.
- **Myzel394/Alibi (GPL-3.0) and Animesh-Varma/Atropos (GPL-3.0)** — patterns for continuous segment rotation and a hidden recording buffer (no code was copied).
- **judemanutd/AutoStarter and urbandroid-team/dont-kill-my-app** — reference Intents for OEM autostart settings screens.
- **TUF / Minisign / Nyam RRM** — signed manifests, `current / previous / baseline`, version revocation.
- **Matter / Home Assistant** — explicit list of shell `Capabilities`.
- **fail2ban** — progressive backoff on incorrect PIN/password entry.

The full tree of transitive dependencies is locked in `Cargo.lock` and the Gradle files.
