# nokcam

[![CI](https://github.com/nokcam/nokcam/actions/workflows/ci.yml/badge.svg)](https://github.com/nokcam/nokcam/actions/workflows/ci.yml)

Open-source security for the devices you already have.

**Status: pre-release.** We are building nokcam 0.1: an open-source app that turns one Android phone into a security camera, with local recording and Telegram alerts. No public release is available yet.

0.1 is designed to run entirely on your own device, without a nokcam server or cloud account.

### Highlights in 0.1 (pre-release)

- **Multi-camera system:** pair cameras and consoles by scanning a QR code; every device receives the peer directory and can talk directly to the others.
- **No-VPS remote access:** encrypted P2P tunnels via [`iroh`](https://iroh.computer/) (QUIC + NAT hole-punching, public relays only as fallback) work across Wi-Fi and mobile CGNAT.
- **Hardware H.264 + AAC live streaming:** CameraX feeds `MediaCodec` directly; the native Android player (`TextureView` + `AudioTrack`) works on Android 7.0+ without WebView codecs, adapts bitrate to tunnel congestion, and falls back WebRTC → H.264 over P2P → MJPEG.
- **Resilience:** deterministic hub succession with epochs (skipping offline successors), camera offline watchdog, pre-flight diagnostics, and camera/CPU watchdogs.
- **Single-screen dashboard:** calm dark/light UI with lightweight camera covers (no background MJPEG iframe), responsive down to 2 GB RAM devices.

## Repository layout

- `core/` — portable Rust core: 16×9 motion detector, Telegram bot engine, signed RAM package manager with rollback, circular event storage, device registry and `iroh` P2P transport.
- `platform/android/` — thin Kotlin shell (CameraX + MediaCodec + WebView) with JNI bridge to the Rust core. Minimum Android 7.0 (API 24).
- `platform/desktop/` — desktop test harness and foundation for future server builds.
- `ui/` — static web interface (ES5, Chromium 51+ compatible) served inside the app and updated via signed RAM packages.
- `data/` — community device profiles and RAM manifest.
- `scripts/lab/` — browser diagnostic stand (MJPEG, WebRTC, H.264 WebCodecs player) and `core/examples/lab_peer.rs` PC camera/hub simulator.
- `docs/` — [architecture](docs/ARCHITECTURE.md), [roadmap](docs/ROADMAP.md), [permissions & OEM quirks](docs/PERMISSIONS.md) and [third-party licenses](docs/DEPENDENCIES.md).

## Development

Prerequisites: Rust stable (`rustup`), `cargo-ndk`, Android SDK + NDK (API 24+), JDK 17, Python 3 (for the browser lab stand).

```sh
# Core checks (Linux, Windows, macOS)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p nokcam-desktop

# Android debug APK
cargo ndk -t arm64-v8a -t armeabi-v7a -t x86_64 -P 24 \
  -o platform/android/app/src/main/jniLibs build -p nokcam_core --release
cd platform/android && ./gradlew assembleDebug lintDebug
```

### Browser diagnostic stand & PC camera simulator

```sh
# 1. Start a simulated P2P hub/camera on the PC (prints pairing code and address)
cargo run -p nokcam_core --example lab_peer

# 2. Start the web stand and open http://localhost:8899/ (WebCodecs requires localhost or HTTPS)
python scripts/lab/server.py --host 0.0.0.0 --port 8899
```

License: [AGPL-3.0](LICENSE)
