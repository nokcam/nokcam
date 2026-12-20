# nokcam roadmap

Version ordering is a working guide, not a hard contract. Priorities may change based on community voting in [GitHub Discussions](https://github.com/nokcam/nokcam/discussions).

- **0.1 — "Frog" (final polish and public launch).** Runs entirely without a server or account on Android 7.0+ (one or more devices):
  - camera, hub, and consoles with direct connectivity over encrypted P2P tunnels (`iroh`: QUIC + NAT hole-punching, n0 relays);
  - motion detector with "do not watch" zones, night mode (flashlight, "night listening" by sound level, foreign light in the dark), local JPEG/MP4 recording with a ring buffer;
  - live stream (WebRTC → H.264 over P2P → MJPEG) and live voice megaphone without a VPS;
  - alerts and remote control in Telegram (roles, snapshots, status, siren, offline queue);
  - per-zone guard and tile toggles, named local PIN codes with permissions and an audit log, an incident screen with frames from multiple cameras;
  - backups to your own clouds (WebDAV, SMB, S3, Telegram, Google Drive, Dropbox, Yandex Disk) with optional encryption;
  - quick 5–6 step setup wizard, "Camera Trap" mode, self-recovery after reboot, and optional SSH deployment of the hub to your own VPS;
  - final stage before public release: new visual design from mockups, publishing to Google Play, RuStore, and F-Droid (builds from one codebase via Product Flavors respecting each store's rules, e.g., billing).

  **Everything local, P2P, and self-hosted is free forever with no artificial device limits.**

- **0.2 — `NokCam Cloud` (optional subscription).** Cloud account coordination: family and business profiles with role-based permissions, recovery on phone loss, and a device participating in multiple sites simultaneously. The server stores only accounts and permissions — video streams go directly over P2P or through the user's own VPS.
- **0.3 — Local AI and external hardware.** Expanded on-device object recognition (delivery packages, zones), IP cameras (ONVIF, RTSP) and Bluetooth sensors (BTHome), a computer as a camera, and desktop consoles.
- **0.4+ — Platforms and ecosystems.** iOS/macOS clients, smart home integrations (Matter, Home Assistant), and community extensions.

Detailed feature tree and voting topics: [FUTURE_ROADMAP.md](FUTURE_ROADMAP.md).

Support development: [GitHub Sponsors](https://github.com/sponsors/nokcam).
