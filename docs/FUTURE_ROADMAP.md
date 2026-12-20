# nokcam future feature tree (after the 0.1 release)

> This is an open development plan. It is not a promise of exact dates: priorities after 0.1 are set by community voting in [GitHub Discussions](https://github.com/nokcam/nokcam/discussions). Core security features, recording, P2P, and your own cloud storage remain free with no limit on the number of devices.

---

## Branch 1. `NokCam Cloud` — accounts, families, and business (0.2)

**What it is.** An optional cloud coordinator for accounts and permissions. Video streams and recordings **never pass through** our servers — as before, they travel directly over P2P or to your own storage/VPS.

- **Account and access recovery.** If you lose or break the owner's phone, you do not lose the system: sign in via email/OAuth and re-link devices without reconfiguring the whole home.
- **Family and business profiles.** Multiple personal consoles (spouse, kids, employees) with server-side permission sync: who can watch the live stream, who can arm/disarm, who controls the siren.
- **Multi-site support and moving devices by stable `device_id`.** One device or one account can participate in several independent sites (apartment, dacha, shop) with one-tap switching. A stable globally unique `device_id` (16+ bytes of cryptographic entropy or derived from the iroh public key to rule out collisions across users) acts as the device's "internal address": the user physically moves the phone, say from the "Pool" zone to the "Garage", and updates its zone of responsibility and local hub binding in software by `device_id`, without losing settings or device history.
  - **QR or email sign-in and unassigned device pool (base multi-site support shipped in 0.1).** On a new device, you can sign in to the owner profile via a QR code (an HMAC-signed `NOKACC1` token valid for 15 minutes). A device is first added to the system without a hard site binding: if it is on the same local network as an existing site (without collecting location — only via a Wi-Fi BSSID hash or gateway address), the app suggests the matching site; for 4G cameras and remote locations, the owner creates sites in the app and assigns devices manually. Left for 0.2+: cloud sync of the profile across multiple personal consoles and passwordless email sign-in via a central coordinator.
- **Pricing tiers and trial.** Core features and schedules are available on the Personal tier; tiers differ by number of users and sites:
  - **Personal** — family, up to ~5 users;
  - **Business S** — up to 10 users;
  - **Business M** — up to 25 users;
  - **Business L** — up to 50 users;
  - **Enterprise** — custom contract, SLA, and deployment inside the company perimeter.
  - **2–3 day trial** with a card, to try cloud sync before committing to a monthly subscription.
- **Platform-specific billing.** In the Google Play build — Google Play Billing; in direct builds (GitHub / RuStore / F-Droid) — transparent checkout on the website under the same account.
- **Automatic dedicated VPS provisioning with a subscription (after self-hosted validation in 0.1).** In the free self-hosted option, the user rents a server and enters SSH credentials — flexible, but requires setup effort. In the paid tier, the user simply signs in and pays for a plan: the system automatically provisions a dedicated VPS, generates strong keys/tokens and an access password, sends a QR code and credentials by email (with the option to change the password later), and connects the primary hub to their sites with no manual setup.

## Branch 2. Self-hosted VPS and connectivity resilience

> **Status in 0.1:** most of the self-hosted server stack has already been implemented in 0.1 for self-hosted testing. The remaining 0.2+ work focuses on hardening, acceptance testing under strict NAT, and site-wide automation.

- **SSH setup wizard for deploying the hub on your own VPS (implemented in 0.1).** Directly from the app: server address + key → Docker check → deployment of a ready-made stack (Rust hub + coturn + backup `iroh-relay`) with automatic rollback on failure (`docs/ARCHITECTURE.md`, section 4).
- **Backup relays alongside n0 (own iroh-relay + coturn TURN implemented in 0.1).** `deploy/docker-compose.yml` includes optional `iroh-relay` (profile `relay`, 128 MB RAM / 0.25 CPU limit) and `coturn` services with token authentication. The core (`P2pRelayOptions`) uses your own relay as the primary home relay, keeps n0 regions as automatic fallbacks, and distributes relay and STUN/TURN (`ice_servers`) settings to devices via `/api/hub/sync` and `/pair` (`docs/ARCHITECTURE.md`, section 6). *Remaining for 0.2+:* live-view and P2P acceptance testing through your own TURN/relay on a VPS under strict CGNAT.
- **Temporary media buffer on your own VPS (store-and-forward; base implementation in 0.1, hardening in 0.2+).** A VPS usually has a stable, high-bandwidth link and 24/7 uptime: the server node can quickly receive alert clips and snapshots from cameras over P2P (offloading home internet and not losing events during a brief cloud outage), store them on disk with a quota, and then move them in the background to the chosen cloud (S3 / WebDAV / NAS / Telegram), cleaning up the local copy.
  - *Already implemented in 0.1 for self-hosted testing (`core/src/mediabuffer.rs`, `/api/buffer/ingest`):* `transit_only` (delete once cloud delivery is confirmed), `primary_storage`, and `hybrid` modes; separate snapshot and video pools; an MB quota, a `max_disk_pct` threshold (default 80%), a transit TTL (default 72 h), and atomic fragment commits.
  - *Lessons from self-hosted NVRs (Frigate / Shinobi / Nextcloud) planned for 0.2+:* separate retention periods for alert and regular clips, and encrypting media on the device before sending it to the VPS (append-only, restic-like model) so that compromising the VPS does not expose the archive. Heavy NVR stacks (MySQL/PHP/Node) and server-side AI on 1 GB RAM are out of scope.
  - **Cloud storage pool with health monitoring (pool routing in 0.1, VPS-side checks in 0.2+).** Connect multiple accounts from the same provider (e.g., 2–3 or 10 different Google Drive accounts, not just Google + Yandex + others). `core/src/backup.rs` in 0.1 already tracks per-target health (`TargetHealth`, `check_pool_health`, `record_health`), emits `PoolHealthAlert` on state changes, and automatically routes new copies to the healthiest active storage in the pool (`select_pool_target`), skipping full or auth-failed targets. *Remaining for 0.2+:* running continuous health checks and failover directly from the VPS node.
- **Email notifications and digests via VPS (implemented in 0.1).** Critical alerts and daily/weekly reports are sent directly from the server node (`core/src/email.rs` via SMTP using `lettre` + `rustls-tls`, with 5/30/60-minute backoff on auth errors) regardless of which Android phone currently acts as the hub. *For 0.2+:* evaluate a lightweight ntfy / Apprise gateway as an alternative to configuring your own SMTP server.
- **External "site completely offline" dead man's switch (0.2+, not started).** A VPS sits outside your home: if all nodes go silent simultaneously (power outage or ISP failure), the server distinguishes a total site outage from a single phone going silent and notifies the owner of a site emergency. Plus external reachability checks for the router/services.
- **Long-term event log and archive on VPS (base archive in 0.1, search and export in 0.2+).** Store months of guard history, arm/disarm reasons, and event thumbnails without consuming phone storage. `core/src/archive.rs` in 0.1 already syncs daily `archive/events-YYYY-MM-DD.jsonl` segments and JPEG thumbnails from the Android hub every 5 minutes, with deduplication by `event_id`, a strict byte quota, and TTL eviction (disabled by default). *Remaining for 0.2+:* search and report export.
- **Notification gateway to smart home and messengers (implemented in 0.1).** `core/src/webhook.rs` sends webhooks to Home Assistant, Mattermost, Discord, Slack, ntfy, and Apprise, backed by a disk-persisted queue that survives restarts, from both the Android hub and the VPS node.
- **Temporary guest live-view links via your own VPS (implemented in 0.1).** An alternative to public Pinggy/localhost.run tunnels: `core/src/guest.rs` lets the server serve a temporary live page (`/guest/<token>`, TTL 60–1800 s in VPS process RAM) on its own domain without opening home ports, with MJPEG proxying and snapshot/flashlight/zoom controls, without access to settings.
- **Fleet health monitoring (0.2+, not started).** 24/7 telemetry collection (battery wear, overheating, disk usage, frequent restarts) with recommendations for replacing or reconfiguring nodes.
- **Hub-cascade advisor (0.2+, not started).** Analyzes network stability, battery level, and node uptime to recommend which phone or tablet should be the primary hub.

## Branch 3. Smart local AI and sensors

- **Person / pet filter (0.1–0.2).** A downloadable LiteRT/TFLite model run on a motion event frame. A pet or tree-branch shadow does not trigger a loud alarm, but the event is saved to the feed.
- **Local personalization for "familiar objects" (0.2+).** The user labels recurring events ("this is our cat", "the kid", "a regular delivery on the porch"). Reference snapshots stay strictly local on the device (never uploaded to nokcam servers or third-party clouds), and the system gradually learns the object's size, color, shape, and appearance, lowering the response intensity (a silent event in the feed instead of a loud alarm), with the ability to view, correct, or reset learned references.
- **Zone loitering and delivery scenarios.** For example, "a person lingered at the front door for more than 10 s" or "a package was left in the porch zone" (if the base filter ships in 0.1, advanced scenarios follow as the next step).
- **IP cameras and sensors.** ONVIF / RTSP camera support, Zigbee/Z-Wave sensors via an external hub, and smart plugs (light/siren on event).

## Branch 4. Platforms and ecosystem

- **iOS console and Windows/macOS hub.** Watch the live stream and control guard from an iPhone, or use an old laptop or mini-PC as the home hub.
- **3D-printed mounts and turnkey kits.** Open-source mount models for specific phone models, affiliate links to vetted used smartphones and VPS providers (Selectel, Timeweb Cloud, DigitalOcean), and remote installation for businesses.

---

## How to vote on priorities

After 0.1 is published, each branch will get its own GitHub Discussions topic (under **Ideas**):

1. **NokCam Cloud: accounts and family access** — do you need cloud permission sync?
2. **Hardening self-hosted VPS setup (0.1 SSH wizard + relay/TURN)** — how important is independence from public n0 relays, and what NAT setups do you run into?
3. **Local AI: person/pet and advanced scenarios** — what bothers you most often: cats, outdoor shadows, or couriers?
4. **IP camera support (ONVIF/RTSP) and smart sensors** — which protocols do you need?
5. **iOS console and Windows/macOS hub** — which platform does your family or business need?

Give a 👍 on the topic for the feature you want and describe your use case: it directly influences what goes into 0.2.

---

## Summary

This is the post-0.1 roadmap for nokcam. Core security features, local recording, serverless P2P, and your own cloud storage stay **free forever with no device limit**.

- **Branch 1 — NokCam Cloud (0.2):** optional account recovery, family/business profiles with synced permissions, and multi-site support (base local multi-site support is already in 0.1). Video never passes through our servers. Tiered pricing by user/object count (Personal up to ~5 users, Business S/M/L, Enterprise), with a 2–3 day trial.
- **Branch 2 — Self-hosted VPS:** the 0.1 self-hosted stack already includes the SSH wizard, hub + coturn + backup `iroh-relay`, the store-and-forward media buffer, cloud pool health routing, SMTP alerts and daily/weekly digests, webhooks (Home Assistant, Discord, Slack, Mattermost, ntfy, Apprise), guest live-view links, and a base event archive. Post-0.1 work covers strict-CGNAT TURN acceptance testing, device-side encryption for the VPS buffer, VPS-side pool checks, archive search/export, an offline-site dead man's switch, fleet health monitoring, and a hub-cascade advisor.
- **Branch 3 — Local AI & sensors:** person/pet filtering on motion events, on-device personalization for familiar objects (pets, kids, regular packages) with local-only reference snapshots and no cloud upload, zone loitering/package detection, ONVIF/RTSP IP cameras, and smart sensors.
- **Branch 4 — Ecosystem:** iOS console, Windows/macOS hub, open-source 3D-printed mounts, and turnkey business installation.

After 0.1 ships, each branch gets a GitHub Discussions thread under **Ideas** — upvote the features you need most and share your use case.
