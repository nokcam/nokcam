# nokcam

[![CI](https://github.com/nokcam/nokcam/actions/workflows/ci.yml/badge.svg)](https://github.com/nokcam/nokcam/actions/workflows/ci.yml)

Turn the Android phones you already own into a private, self-hosted security camera system. No mandatory cloud, no subscriptions, no port forwarding — and it works on Android 7.0+.

**Website: [nokcam.com](https://nokcam.com)** — overview, features, FAQ, and download links.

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

## Verified on real hardware — and what's not

We test on a live multi-device stand, not only in emulators. Everything below was reproduced, root-caused, and fixed on physical phones/tablets (December 2026):

- **Multi-day fault-injection soak.** A 4-device stand (Xiaomi POCO F3 as hub, POCO F5, OnePlus 6, ASUS ZenPad 10) runs continuous guard duty with injected failures — forced Doze, process kills, Wi-Fi/4G flaps, hub restarts — while a monitor tracks every crash, ANR, and role flip.
- **P2P through real CGNAT.** Live 4G (carrier NAT) ↔ home Wi-Fi tunnels with automatic relay fallback and 45-second hub takeover/return, verified repeatedly in both directions.
- **Battery and thermal discipline.** On battery power, ~1 hour of armed guard on a Snapdragon 870 costs ~5 % of a healthy cell while the device cools down (measured 98 % → 93 %); idle background CPU is ~3–8 % of one core, and the camera HAL load dropped from ~89 % to single digits. Treat these numbers as tied to the test units, not as guarantees: our bench phones ran from PC USB ports (weak power, not a wall charger — a proper charger does better), and a more degraded battery will drain faster than ours.
- **Storage that never fills up.** A hard 512 MB ring quota evicts oldest segments automatically; it freed 4 GB on a 10 GB tablet and ~27 GB on a hub phone during testing. Emergency clips self-cap at 15/30 minutes.
- **Telegram control that works while you sleep.** Callback buttons ("All clear", confirm), per-camera guard toggles, targeted snapshots, browser live links, and voice megaphone — all functional with the bot living on the VPS and cameras behind CGNAT.
- **OEM quirks we have already hit and handled** (see [`docs/PERMISSIONS.md`](docs/PERMISSIONS.md) for the matrix): HyperOS kills screen-off CPU hogs (mitigated by camera pipeline throttling), OxygenOS intermittently blocks background camera opens (auto-recovery + lens-switch limits), MediaTek tablets ship a broken system mDNS resolver (parallel subnet discovery), and Xiaomi CameraX GL threads can SIGSEGV on preview teardown (fresh Preview per bind, no background preview binding).

**Honest limits.** The app is verified on the devices above plus emulators (API 24–36). Other models may misbehave in ways we have not seen — bug reports with the built-in anonymous diagnostic report are genuinely welcome. The AI pet/person filter is experimental and not yet field-proven on real animals. Reliability with many simultaneous live viewers is tuned for home scale, not NVR scale. Battery figures come from our specific units; your cell's health and charger change them.

**Not on the bench, but designed for.** A camera running without a battery at all — wired straight to a USB adapter — is untested on our stand, yet the power policy already accounts for it: when the system reports no battery present, the low-battery deep-sleep thresholds (20 % / 35 % handover) are bypassed entirely, so a battery-less node is never force-slept by a percentage it cannot have. Reports from real battery-less installs are welcome.

## Hard problems solved so far

A short list of failures that only appear after hours of real use, each fixed with a regression test:

- CameraX 1.6.2 `SurfaceTexture.release` SIGSEGV on MIUI preview teardown (`bea89ea`, `1bedee8`, `cccb7fd`).
- Hour-long emergency recordings on ignored alerts (now 15/30 min self-capping clips) (`719f739`, `78df669`).
- A storage quota module that was implemented and unit-tested but never wired into the runtime (`719f739`).
- Telegram bot ownership races between Android hub and VPS (409 conflicts, dead callback buttons) (`27ec8de`, `015b2b1`, `07c901c`, `7056a49`, `c0646d5`).
- Cameras answering hub discovery pings and accidentally acting as hubs (explicit `is_hub` fencing + leader hints) (`c52bf4b`, `f00ec70`).
- Decoy "disarmed" state re-arming cameras against the owner's manual disarm (`c65fe23`, `6bda930`, `ba02d8e`).
- Equal-epoch command fencing blocking a legitimate hub; rank fencing now applies only between competing hub claimants (`8d3e4d0`).
- axum's default 2 MiB body limit silently rejecting event videos over HTTP 413 (`719f739`).
- A live registry accumulating zombie device IDs from previous installs; the VPS now prunes whatever the Android hub no longer lists (`8d3e4d0`).

## Approaches we tried and rejected

Deliberate dead ends, recorded so nobody has to rediscover them:

- **Reusing a CameraX `Preview` across `unbindAll()`, or binding preview to a hidden `TextureView` in the background.** The orphaned `SurfaceRequest` completer throws `FutureGarbageCollectedException` on GC; the hidden preview double-releases the `SurfaceTexture` and SIGSEGVs on MIUI. Rule: a fresh `Preview` per bind, preview only while a viewer is actually attached (`bea89ea`, `1bedee8`).
- **FFmpegKit for clip merging.** +30 MB of binary for work `MediaMuxer` already does without re-encoding.
- **YOLO weights for the AI filter.** AGPL-3.0 is a licensing risk for a distributed app; Apache-2.0 EfficientDet-Lite / SSD MobileNet instead.
- **CRDTs (Automerge/Yjs) for guard sync, and full Raft consensus.** Guard state is a single-writer finite state machine; monotonic epochs + fencing give the same split-brain safety with a fraction of the complexity and survive flapping 4G.
- **Short-polling Telegram every 2 s** (`getUpdates(timeout=0)`). ~15 modem wakeups per second in idle; long polling with 15–20 s timeout on a dedicated thread instead (`cc19e49`).
- **Trusting system mDNS alone.** MediaTek tablets ship a broken `MDnsDS` resolver; every hub-discovery path falls back to a parallel `/24` subnet scan (`6c21a46`, `61c0c4c`).
- **Tuning `iroh` NAT timeouts to out-stubborn CGNAT.** Carrier mapping expiry (~50–75 s) is left alone on purpose — the answer is our own anchor relay plus session resumption, not riskier keep-alives.
- **Screen-white "flashlight" and heavy on-device re-compression (ZIP/7z).** Rejected by design: the flash must only illuminate the scene the active lens sees, and JPEG/MP4 are already compressed (~1–3 % gain at full CPU on a 2 GB device).
- **A fixed `successor_order` by pairing order, and leader ranking by hardware age.** Internet/perimeter reachability, direct hub connectivity, and radio quality outrank raw specs; the owner's manual pin always wins.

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

[AGPL-3.0](LICENSE) · [Privacy Policy](PRIVACY.md) · [Terms of Use](TERMS.md) · [Third-party notices](docs/DEPENDENCIES.md)
