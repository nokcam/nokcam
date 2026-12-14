# nokcam

[![CI](https://github.com/nokcam/nokcam/actions/workflows/ci.yml/badge.svg)](https://github.com/nokcam/nokcam/actions/workflows/ci.yml)

Open-source security for the devices you already have.

**Status: pre-release.** We are building nokcam 0.1: an open-source app that turns one Android phone into a security camera, with local recording and Telegram alerts. No public release is available yet.

0.1 is designed to run entirely on your own device, without a nokcam server or cloud account.

## Repository layout

- `core/` — portable Rust core: 16×9 motion detector, Telegram bot engine, signed RAM package manager with rollback, circular event storage.
- `platform/android/` — thin Kotlin shell (CameraX + WebView) with JNI bridge to the Rust core. Minimum Android 7.0 (API 24).
- `platform/desktop/` — desktop test harness and foundation for future server builds.
- `ui/` — static web interface served inside the app and updated via signed RAM packages.
- `data/` — community device profiles and RAM manifest.
- `docs/` — [architecture](docs/ARCHITECTURE.md), [roadmap](docs/ROADMAP.md), [permissions & OEM quirks](docs/PERMISSIONS.md) and [third-party licenses](docs/DEPENDENCIES.md).

## Development

Prerequisites: Rust stable (`rustup`), `cargo-ndk`, Android SDK + NDK (API 24+), JDK 17.

```sh
# Core checks (Linux, Windows, macOS)
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo run -p nokcam-desktop

# Android debug APK
cargo ndk -t arm64-v8a -t armeabi-v7a -t x86_64 -P 24 \
  -o platform/android/app/src/main/jniLibs build -p nokcam_core --release
cd platform/android && ./gradlew assembleDebug
```

License: [AGPL-3.0](LICENSE)
