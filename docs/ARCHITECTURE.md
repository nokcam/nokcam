# nokcam 0.1 Architecture

## Principles

1. **One portable core, thin platform shells.** All logic lives in `core/` in Rust. The Android (`platform/android/`) and desktop (`platform/desktop/`) shells implement the contract in `core/src/platform.rs` and contain no business logic.
2. **No network or server required for detection and recording.** Motion detection, night listening, and recording run locally even without internet access.
3. **Self-healing without human intervention.** A watchdog restarts the service; data updates are atomic and roll back on failure.
4. **Transparency instead of dead ends.** If a capability is unavailable (`Capabilities`) or a component fails, the user sees an error code and the next step to take.

## Platform Contract (`core/src/platform.rs`)

15 interfaces: `DeviceInfo`, `Camera`, `VideoEncoder`, `Audio`, `Notify`, `Background`, `Permissions`, `Network`, `Storage`, `KeyStore`, `Clock`, `Auth`, `Clipboard`, `UiHost`, and `Capabilities` (via `DeviceInfo::capabilities`).

- All mutable states (charging, overheating, network, speaker, permissions, camera, storage) send events through `PlatformEvent`.
- Permissions are requested strictly just-in-time; location is not used.
- An automated boundary check in CI ensures that `core/` does not depend on platform APIs.

## Updatable Data (RAM Packages)

Translations, the error catalog, device profiles (`data/devices/`), time zones, thresholds, and web interface assets (`ui/`) are distributed as separate Ed25519-signed packages. Three versions are kept for each package: `current` → `previous` → `baseline` (bundled in the APK). Vulnerable versions can be revoked (`revoked`).

## Repository Layout

- `core/` — the core (Cargo workspace).
- `platform/android/` — Android shell (Kotlin, WebView, CameraX/Camera2, MediaCodec).
- `platform/desktop/` — desktop test harness and foundation for server builds.
- `ui/` — static web interface (compatible with the legacy Android 7 WebView).
- `data/` — package manifest and community device profiles.
- `tests/` — synthetic video scenarios, a mock Telegram Bot API, and reference responses.
- `docs/` — architecture, roadmap, and decision log.

## Media Pipeline and Device-to-Device Communication

1. **Channel and pairing.** The local HTTP server `LanHubServer` (port 47833) accepts pairing via a one-time 6-digit code or QR code, as well as events and commands. On the same Wi-Fi network, hubs are discovered automatically via NSD (`_nokcam._tcp.`). Across different networks (4G/CGNAT), the same HTTP traffic travels inside an encrypted `iroh` QUIC tunnel (`core/src/p2p.rs`) authenticated by node public keys (`PeerAllowlist`) and persistent hub and client keys. During pairing, the node calls `adopt_ticket` in `DeviceRegistry`, receives a peer list (`peers`) for direct communication and the `hub_p2p` address (returned in `/pair` even without a QR code). The peer directory (`peer_directory`) is updated on cameras on every hub state sync, so tiles for new cameras appear automatically on all devices, and direct live view from a neighboring camera (`startPeerCameraLive`) works even when the hub is unreachable.
2. **Live-view fallback ladder:**
   - **WebRTC** (LAN / hole-punchable NAT): hardware capture via `RtcCameraCapturer` (CameraX → GPU texture → `MediaCodec` H.264 + Opus). If no media arrives within 6 seconds (e.g., symmetric CGNAT), the session is closed.
   - **H.264 + AAC over P2P/HTTP:** `H264StreamSession` feeds CameraX frames directly into the hardware `MediaCodec` input `Surface` and outputs the `NOKH v1` stream (`GET /preview/h264` or `/live/<token>/h264` via the hub proxy `/hub/proxy/<id>/<token>/h264`). The protocol uses a single 14-byte message header: type 1 — configuration (including on-the-fly rotation), type 2 — H.264 Annex B, type 3 — AAC-LC. Bitrate adapts to recording channel congestion, and a fresh keyframe is requested when the queue fills up. On the viewer, `H264PlayerView` decodes video via hardware `MediaCodec` into a `TextureView` and plays audio in a separate thread via `AudioTrack` (works on Android 7.0 without WebCodecs).
   - **MJPEG** — emergency fallback for unstable networks or outdated clients. The app's main page uses lightweight preview covers instead of background MJPEG to save CPU and RAM.
3. **High availability.** The hub monitors camera silence (`check_camera_watchdog`, warning after 5 minutes). If the hub is silent for more than 45 seconds, the first reachable successor in `successor_order` takes over with an incremented `epoch` (`check_hub_failover_reachable`). If the old hub returns after failover, `/remote/hub_claim` passes the successor's current epoch, and if that epoch is higher (or the rank is senior on an equal epoch), the old hub stores the new leader's address and yields its role (`sync_from_hub`).
4. **VPS as the top-priority node in the failover chain (Block B7).** When installed via the SSH wizard (password or key + host TOFU pinning, automatic Docker installation via `get.docker.com` if missing), the phone passes a registry snapshot into the container's `.env` (`NOKCAM_HUB_IMPORT_B64`, permissions 600) — the VPS gets the same `system_id` and `shared_secret`, so cameras do not need to be re-paired. While the VPS is active, the Telegram bot is polled only from the VPS (`BOT_PAUSED`), and the Android hub sends camera state to `POST /api/hub/sync` every 15 seconds. If the VPS is silent for ~45 seconds (3 failed checks), the Android hub increments `epoch` by 1 and takes the bot back. When the VPS wakes up, it sees the higher epoch on the next sync, pauses its own polling, and accepts the fresh snapshot; after a 5-minute anti-flapping interval, Android hands control back via `POST /api/hub/delegate`. All service endpoints require `X-Nokcam-Token` (`shared_secret`). Verified by a live test with an Android emulator and a Docker container (`tools-scratch/b7-check/vps_failover_test.py`).
5. **Owner profile and multi-site support (`core/src/sites.rs`, 0.1).** The profile stores `account_id`, name/email, a list of sites (`Site`), and an unassigned device pool (`UnassignedDevice`). Signing in on a new device uses a QR token `NOKACC1.<base64url>`: the payload is signed with the profile's HMAC-SHA256 key, expires in 15 minutes, and contains a one-time 6-digit pairing code, `hub_ip`/`hub_p2p`, and the list of sites. Scanning the QR code on a new phone connects it as the owner's console (`Console`) or as a camera in the unassigned pool. Site suggestions are determined solely by the local network fingerprint (`SiteNetworkHint`: SHA-256 hash of the BSSID or the subnet IPv4 gateway from `LinkProperties`) — no location data is collected. The owner creates and renames sites, assigns unassigned cameras to a site and zone (`/remote/assign`), or switches the active site in one tap. Email is saved in the profile; passwordless email sign-in without a central server requires a configured VPS/SMTP, so in 0.1 QR remains the primary offline method. Verified by an end-to-end test on API 30 + API 24 emulators over P2P (`tools-scratch/multiobj-check/e2e_multiobj.py`).
6. **Self-hosted P2P relay and TURN (`iroh-relay`, PlannerTaTe #43).** `deploy/docker-compose.yml` adds an optional `iroh-relay` service (profile `relay`, limited to 128 MB RAM and 0.25 CPU, ~0.6 MB RAM at idle) with a shared access token (`access.shared_token`, passed via `IROH_RELAY_ACCESS_TOKEN`). The core (`P2pRelayOptions`) uses the self-hosted relay as its sole home relay, while n0 regions remain in `relay_candidates` for automatic rotation on failure. Relay and STUN/TURN settings (`ice_servers`) are distributed from the VPS via `/api/hub/sync` and `/pair` (`SystemConfig`) and applied on Android (`P2pTransport.applyRelayConfig`, `WebRtcSession`).
7. **Server-side storage and temporary access (0.1):**
   - `core/src/mediabuffer.rs` — configurable media buffer on the VPS: `transit_only` (delete after a confirmed cloud copy), `primary_storage`, and `hybrid` modes; separate pools for snapshots and video, MB quota, and transit TTL.
   - `core/src/guest.rs` — temporary guest links `/guest/<token>` (TTL 60–1800 s in the VPS process RAM) with MJPEG proxying via `dial_peer` and snapshot, flashlight, and zoom buttons, without access to settings.
   - `core/src/email.rs` — critical email alerts and daily/weekly digests over SMTP (`lettre` with `rustls-tls`, no OpenSSL), with 5/30/60-minute backoff on authentication errors.
   - `core/src/archive.rs` — long-term event archive on the VPS: `archive/events-YYYY-MM-DD.jsonl` segments + JPEG thumbnails, strict byte quota and TTL with oldest-segment eviction, deduplication by `event_id`. Syncs from the Android hub every 5 minutes; disabled by default.
