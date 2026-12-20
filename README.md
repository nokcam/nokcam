# nokcam

[![CI](https://github.com/nokcam/nokcam/actions/workflows/ci.yml/badge.svg)](https://github.com/nokcam/nokcam/actions/workflows/ci.yml)

Turn the Android phones you already own into a private, self-hosted security camera system. No mandatory cloud, no subscriptions, no port forwarding — and it works on Android 7.0+.

**Status: 0.1 pre-release.** Core features are implemented and tested on physical devices and emulators (API 24–36); a public store release is still ahead. The GitHub (`direct`) build is the full-featured reference version.

## Why nokcam

Most DIY camera apps either die behind mobile CGNAT, depend on a paid cloud, or fall over when the hub phone sleeps or runs out of battery. nokcam is built around a portable Rust core (`nokcam_core`) that keeps watch even when individual devices or networks fail:

- **Serverless multi-camera P2P out of the box.** Encrypted QUIC tunnels ([`iroh`](https://iroh.computer/)) connect cameras, consoles, and hubs across 4G CGNAT and home Wi-Fi with zero configuration. Add a self-hosted `iroh-relay` on your own VPS for a private home relay with token auth — n0 relays remain as an automatic fallback.
- **A chain of command that heals itself.** Deterministic seniority (`successor_order`) plus monotonic epoch fencing prevents split-brain. Every paired device receives the full failover package (VPS address, bot credentials, relay, TURN, and peer directory) at pairing time. When a temporary hub hands command back to a returning senior node, it hands over its camera statuses too — nothing is lost.
- **No orphaned bots.** If the head phone goes silent right after taking over, the VPS detects the silence within 90 seconds and resumes Telegram polling on its own. If the VPS itself is unreachable for ~45 seconds, the Android hub steps up seamlessly.
- **Survives weak USB cables and dead batteries.** If a plugged-in charger cannot keep up with camera + P2P load, the node enters deep sleep at 22% instead of draining to a hard 0% shutdown, and wakes up automatically once charge recovers above 25%.
- **Gapless event capture.** A 150 ms color frame buffer plus continuous MP4 segment rotation produces an instant peak-motion snapshot and a pre-roll + event video merged without re-encoding. Night audio listening, lens-cover, and tamper detection included.
- **Your storage, your rules.** XChaCha20-encrypted backups (24-word recovery phrase) to WebDAV, SMB, S3, Telegram channels, Google Drive, Dropbox, or Yandex Disk. Group multiple accounts into pools with health checks and automatic spillover when one provider runs out of space.
- **Optional self-hosted VPS hub in one tap.** An in-app SSH wizard deploys a prebuilt Docker stack (`nokcam-server` + `iroh-relay` + coturn) in seconds without touching your existing VPN containers. Adds a site-wide dead man's switch, temporary guest live-view links (`/guest/<token>`, 1–30 min TTL), SMTP email alerts and daily/weekly digests, and an optional quota-bound event archive.
- **Fast Telegram remote control.** Targeted snapshot, siren, registration-free browser live view, push-to-talk voice megaphone over P2P, per-camera guard toggles, and per-device settings — while complex setup stays in the app.
- **Built for legacy hardware.** Hardware CameraX + `MediaCodec` H.264/AAC, decoupled standby preview (~3.3% CPU on Snapdragon 870 in idle guard), and an ES5 WebView UI compatible with Chrome 51+ on 2 GB RAM Android 7.0 tablets.
- **Experimental on-device AI filter.** Optional EfficientDet-Lite person/pet classification on 1-in-3 motion frames, gated by device RAM and benchmark, with SHA-256-verified model downloads and fail-safe to a normal alert.

## Quick start

### 1. Build the Android app

Prerequisites: Rust stable (`rustup`), `cargo-ndk`, Android SDK + NDK (API 24+), JDK 17.

```sh
cargo ndk --platform 24 -t arm64-v8a -t armeabi-v7a -t x86_64 \
  -o platform/android/app/src/main/jniLibs build -p nokcam_core --release
cd platform/android && ./gradlew assembleDirectDebug
```

Install the APK on two or more Android devices (Android 7.0+). On the first device, finish the 6-step wizard, open **Pair a camera**, and enter the 6-digit code (or scan the QR) on the second device. Everything works locally without a server.

### 2. Optional: add your own VPS head node

In the app, open **Settings → Hub on your VPS (SSH)**, enter your server's SSH details (password or key), and tap **Install**. The wizard verifies the host key (TOFU), installs Docker if needed, and pulls the prebuilt CI image from GHCR.

Manual deployment is also supported via [`deploy/docker-compose.yml`](deploy/docker-compose.yml) (`nokcam-server` + `iroh-relay` + `coturn`).

## Repository layout

- `core/` — portable Rust core: motion & night detection, gapless event journal, Telegram bot engine, hub failover, multi-site profiles, encrypted backups & pools, webhooks, VPS media buffer, guest links, SMTP email, event archive, Ed25519-signed data packages (`ram`), and `iroh` P2P transport.
- `platform/android/` — thin Kotlin shell (CameraX + MediaCodec + WebView) with JNI bindings to `nokcam_core`. Product flavors: `direct` (GitHub) and `play`.
- `platform/desktop/` — `nokcam-server`: the self-hosted VPS / desktop head-node server (axum HTTP API, P2P dialer, watchdogs, guest proxy).
- `deploy/` — Docker Compose stack for the VPS (`nokcam-server`, token-protected `iroh-relay`, `coturn`).
- `ui/` — static ES5 web interface (Chromium 51+ compatible) embedded in the APK.
- `data/` — community device profiles and signed package manifest.
- `scripts/` — `install-dev.ps1`, `lab-auto-pair.py` (ADB pairing without QR), and the browser diagnostic lab (`scripts/lab/`).
- `docs/` — [architecture](docs/ARCHITECTURE.md), [roadmap](docs/ROADMAP.md), [how it works](docs/HOW_IT_WORKS.md), [future features & voting](docs/FUTURE_ROADMAP.md), [permissions & OEM quirks](docs/PERMISSIONS.md), and [third-party licenses](docs/DEPENDENCIES.md).

## Development

```sh
# Core checks (Linux, Windows, macOS)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p nokcam-desktop

# Android debug & release builds (flavors: direct / play)
cd platform/android && ./gradlew assembleDirectDebug assembleDirectRelease assemblePlayRelease lintDirectRelease lintPlayRelease
```

### Browser diagnostic stand & PC camera simulator

```sh
# 1. Start a simulated P2P hub/camera on the PC (prints pairing code and address)
cargo run -p nokcam_core --example lab_peer

# 2. Start the web stand and open http://localhost:8899/ (WebCodecs requires localhost or HTTPS)
python scripts/lab/server.py --host 0.0.0.0 --port 8899
```

## License

[AGPL-3.0](LICENSE) · [Privacy Policy](PRIVACY.md) · [Third-party notices](docs/DEPENDENCIES.md)
