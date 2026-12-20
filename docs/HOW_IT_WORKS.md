# How nokcam works: a technical walkthrough for the product owner

> This document explains nokcam's architecture in plain language — without unnecessary jargon, but with concrete details. For each module: the problem it solves, how it works internally, why we chose this approach (and what we rejected), the pitfalls we have already hit, and the cost of the solution.

---

## 1. Overall skeleton: one Rust core + thin shells

**Problem.** The camera must run on an old tablet with Android 7.0 (2 GB RAM), a modern flagship with Android 15/16, and potentially on a PC or VPS. If we wrote the logic separately for each platform, we would have to fix bugs three times, and guard behavior would diverge across platforms.

**How it works.** All logic — motion detection, the event journal, backup encryption, queues, P2P connectivity, the Telegram bot, hub epochs — lives in the Rust core `core/`. It compiles into a native `.so` library for three Android architectures (`arm64-v8a`, `armeabi-v7a`, `x86_64`). The Kotlin shell handles only what the Android OS itself can do: open the camera, record video via the hardware encoder, show a notification, request a permission. The UI is static HTML/CSS/JS written in pure ES5 inside a WebView (no React/Vue or frontend bundlers).

**Why this and not something else.** We rejected Flutter/React Native (extra runtime and binary size on weak devices, plus complex Camera2/MediaCodec access) and a pure Kotlin prototype (harder to port the core to other OSes and to test network scenarios). Rust provides C++-level speed, buffer-overflow safety, and easy cross-compilation.

**Cost and pitfalls.** Kotlin and Rust communicate over JNI — the call boundary must be kept narrow. Gradle does **not** rebuild Rust on its own: if you forget to run `cargo ndk`, the APK gets a stale `.so` and crashes or behaves like the old build. That is why we have the `scripts/install-dev.ps1` script, and every core module has unit tests (`cargo test`, 103 tests at the time of writing).

---

## 2. Motion detector: a 16×9 grid instead of heavy AI

**Problem.** The camera watches 24/7. It needs to spot a person while ignoring lamp flicker, tree-branch shadows, and exposure shifts — all without draining the battery or overheating the phone.

**How it works.** CameraX's analysis stream (`ImageAnalysis`) delivers 640×360 frames. The shell extracts only the luminance Y plane (no color — it already comes first in `YUV_420_888`) and downsamples it to **160×90**. In the Rust core, the frame is averaged into a **16×9 = 144-cell** grid. Each cell tracks a background luminance level; when enough neighboring cells change (the threshold depends on the 0–100% sensitivity setting and "large motion only"), an event is raised. The user can mask up to 143 cells as "do not watch" zones (a street-facing window, a fan).

**Adapting to the environment.** If the owner taps "All clear" several times during a particular night hour, the core gently raises the sensitivity threshold for that specific hour (rather than globally).

**Why not run a neural network on every frame.** Continuous AI on the CPU drains the battery even in an empty room. A luminance-based detector costs almost no CPU, while local AI person/pet classification (Block B8) runs only **after a motion event has already fired**, to filter out the cat.

---

## 3. Zero-latency moment-of-event snapshot (color buffer)

**Problem.** The classic pain point of security cameras: a quick hand wave triggers an alarm, but the photo in Telegram shows an empty room. The reason: `ImageCapture.takePicture()` takes a **new** frame from the sensor 200–600 ms after detection, by which time the moving object has already left the frame.

**How it works.** While guard is armed, every 600 ms the shell converts the current analysis frame (640×360) from YUV to a color JPEG using Android's built-in `YuvImage` class and stores it in a ring buffer in RAM — just the **last 5 frames (~200 KB of RAM)**.
When the core reports motion:
1. In the same millisecond, the latest buffered frame is saved to disk (`event_..._pre.jpg`) with the exact motion timestamp. That is the image sent first to the app and Telegram — with the person or hand still in frame.
2. After 1.5 s, a full-resolution 1280×960 snapshot (`event_..._hi.jpg`) is taken to update the event card locally — without a second Telegram spam message.

**Pitfalls.** If the analysis resolution is 160×90, the frame is too small for Telegram; if it is 640×360, we must watch the CPU load on Rust (so the detector receives the 160×90 downsample, and the full frame is used only for the buffer). In the dark with a flash, the buffered frame may be dark — in that case, the flashlight turns on for 400 ms first, and the snapshot is taken with illumination.

---

## 4. Gapless video: continuous segment rotation

**Problem.** If an alarm stops the ring buffer and starts a new clip recording, the CameraX encoder is recreated — leaving a ~0.5–1 s gap between "before" and "after", so the crucial entry moment can be lost.

**How it works.** While guard is armed, `VideoRecorder` continuously writes 2-second MP4 segments to cache, keeping the last 3. On an alarm, we **do not stop** the stream: we take the last 2 completed segments (4 s before detection), let the current 2-second segment finish, and keep recording subsequent segments until the clip ends (15 s by default). Then `Mp4Merger` stitches them into a single MP4 using the stock `MediaExtractor` / `MediaMuxer` **without re-encoding** — simply adjusting timestamps.

**Why not FFmpegKit.** Bundling 30+ MB of native FFmpeg libraries into the APK just to concatenate H.264 is wasteful (and FFmpegKit has been officially archived). The stock `MediaMuxer` does the same job with zero binary-size cost. For emergency continuous recording (confirmed threat or no response for 3 minutes), 60-second segments are used. On weak tablets whose HAL cannot handle 4 simultaneous camera streams, the ring buffer is automatically disabled with a fallback to standard event-based recording.

---

## 5. Live view and megaphone: a three-step ladder

**Problem.** In real-world networks (home Wi-Fi, carrier CGNAT, symmetric NAT), no single video transport can be guaranteed.

**How it works.** The app tries the steps from highest quality to most resilient:
1. **WebRTC** (hardware H.264 + Opus) — primary mode on LAN and with hole-punchable NAT. If media does not start within 6 s, the session is closed.
2. **H.264 + AAC over a P2P tunnel** — a lightweight custom protocol over an `iroh` QUIC tunnel (local HTTP proxy on `127.0.0.1`). On the viewer, video is decoded by hardware `MediaCodec` into a `TextureView`, and audio plays via `AudioTrack` — working even on Android 7.0 without WebCodecs.
3. **MJPEG / preview covers** — fallback mode for very weak networks and battery saving on the main screen.

**Megaphone (push-to-talk).** Voice from the owner's console goes directly to the camera over the same encrypted P2P channel — with no mandatory VPS. If a Bluetooth speaker disconnects, audio automatically switches to the phone speaker, and a silent technical notification is sent to the owner.

---

## 6. Serverless P2P: `iroh`, QUIC, and the relay watchdog

**Problem.** The camera at home and the owner on 4G are on different networks, often behind CGNAT. A classic VPN or router port forwarding is too complex for an average user, while a cloud surveillance server costs money and can see all recordings.

**How it works.** We use the `iroh` library (Rust): every device gets a persistent cryptographic key (NodeId). A connection is established by node ID: first a direct QUIC channel is attempted (NAT hole-punching), and if the carrier blocks direct UDP packets, traffic goes through public `n0` relays (still QUIC, end-to-end encrypted; the relay sees only encrypted packets). Pairing uses a QR code or a one-time 6-digit code, without needing a shared Wi-Fi network.

**Pitfalls we have already solved (A1):**
- **False relay rotation.** Previously, if one of the cameras was powered off and unresponsive, the app concluded that its own home relay was broken and switched regions, breaking live connections. Now rotation triggers only if the node itself has lost connectivity to all relays or has an explicit error.
- **Silent disconnects.** Sometimes a carrier silently drops the TCP session to the relay without an API error. We added a watchdog: if a relay was online and then disappeared from the active list for more than ~60 s, the node forcibly reconnects.

**Honest limitation.** Public `n0` relays are free, but not controlled by us: as device counts grow, latency is possible. That is why we honestly warn users with 2+ devices, and the roadmap includes a backup self-hosted `iroh-relay` on a VPS.

---

## 7. Who is in charge: epochs and split-brain protection

**Problem.** If the home hub loses connectivity for a minute, and a camera promotes itself to hub in the meantime, two "brains" sending conflicting guard commands will appear on the network when the old hub returns.

**How it works.** The system maintains an **epoch** counter (`epoch`) and an ordered list of successors (`successor_order`). If the hub is silent for >45–60 s, the first reachable successor takes over with `epoch + 1`. When the old hub returns, it sees a higher epoch (or a senior rank on an equal epoch) and **yields** control, keeping its role as a regular camera. All guard commands (`/remote/guard`) validate the current epoch (fencing) — a command from an old epoch is rejected with HTTP 409.

**Race-free guard sync (B12).** Previously, "Arm" armed all nodes, "Disarm" disarmed only the local hub, and a delayed 60 s arming could not be cancelled. Now any "Disarm" command cancels the pending timer (by command generation) and propagates to all nodes through a single method, `setGuardEverywhere` — from both the app and Telegram.

---

## 8. Auto-recovery after reboot on Android 14–16

**Problem.** Google is progressively restricting background apps from launching the camera and microphone. On Android 14+, starting a `camera`-type service from `BOOT_COMPLETED` crashes (`ForegroundServiceStartNotAllowedException`), while a direct `startActivity` from the background is silently blocked by the system (`BAL_BLOCK`, code 102) with no exception in code.

**How our solution works (verified on a real POCO F5 with HyperOS 2 and an Android 16 emulator):**
1. **Direct Boot:** the "guard was armed" flag is mirrored into Device Protected Storage — accessible before entering the PIN after a reboot.
2. **Before screen unlock:** `BootReceiver` catches `LOCKED_BOOT_COMPLETED` and shows an urgent `BOOT-01` notification ("Unlock your phone once — the camera will start").
3. **After unlock (or if there is no screen PIN):** the app briefly attaches an invisible 1×1 overlay window (`TYPE_APPLICATION_OVERLAY`). When the first frame is drawn (`OnPreDrawListener`), the window gains permission to launch an activity (`BAL_ALLOW_VISIBLE_WINDOW`). `MainActivity` opens with the recovery flag, legally starts `GuardService` with the camera, and after 10 s minimizes itself and turns off the screen.

**Honest OS boundary.** If a screen PIN/biometric lock is set, Android 14+ physically prevents opening the camera before the first unlock after a reboot. For a stationary camera, we recommend "Swipe without PIN" (the internal nokcam PIN still protects settings and disarming), and we clearly warn about this in the permissions wizard.

---

## 9. Secrets, PINs, and named access codes

**Problem.** The Telegram bot token, system P2P secret, and PIN codes must not sit in plaintext or be brute-forceable within seconds if the phone is lost.

**How it works.** Secrets are encrypted with **AES-256/GCM**, whose key is stored in the hardware **Android Keystore** (inside the TEE/StrongBox, inaccessible to other apps). The owner PIN is hashed with **PBKDF2WithHmacSHA256 (120,000 iterations, 16-byte random salt)**, compared in constant time, and rate-limited globally (exponential backoff after failed attempts). Legacy SHA-256 hashes are automatically migrated to PBKDF2 on the first successful entry.

**Named codes (B1).** The owner can create codes like "Masha" or "Shift 1" with individual permissions: arm, disarm, or close false alarms. Revocation takes 2 taps, and the code label is written to the audit log.

---

## 10. Encrypted `.nke` backups and the 24-word recovery phrase

**Problem.** If a phone is stolen or breaks, the recordings on it are lost. But uploading videos to a third-party WebDAV/S3 in plaintext is unsafe.

**How it works.** Before uploading to WebDAV, SMB, S3, or OAuth clouds, the file is streamed through **XChaCha20-Poly1305** encryption (`NKENC01` container format) under a random system key. The key can be recovered from a **24-word** phrase (BIP-39) that the owner writes down on paper. On the storage server, only meaningless bytes remain.

**Pitfalls.** When connectivity drops, backup tasks accumulate in a queue with exponential retry backoff. Once on a real F5, we caught a core crash: when deleting completed tasks by precomputed indices, the array shifted and the loop went out of bounds (`index out of bounds`). Fixed by switching to task IDs plus a regression test.

---

## 11. Telegram remote and night-spam protection

**Problem.** The bot must keep working even when the app is swiped away from recents, and technical notifications ("camera back online", "battery 22%") must not wake the owner in the middle of the night.

**How it works.**
- Bot polling lives in the background `GuardService`, not in the WebView. The bot token can be handed over to a new hub when changing the primary device.
- When the internet drops, alarms and snapshots are queued on disk in `unsent_alerts` and sent once connectivity returns.
- The "🛡 Guard" button (or `/guard`) opens an **inline panel per device** (`🟢/⚪/⚫`) plus global "Arm all" / "Disarm all" buttons. The hub learns the real camera states from their periodic `/ping`.
- **Silent technical notifications:** camera watchdog, power, connectivity recovery, daily heartbeat, and the weekly report are sent with `disable_notification: true` (no sound). Motion alarms, `LENS-01` (blocked lens), tamper, and unauthorized disarming remain loud.

---

## 12. Battery, Android 7–16 compatibility, and tracking-free diagnostics

**How we save battery.** Night listening analyzes only the sound level in decibels (without recording audio) and illuminates the scene with the flashlight. If battery drops to 22% while unplugged, the camera enters deep sleep (an alarm wakes it when charging is connected). If the phone discharges while plugged into a weak PC USB port, the app warns the user honestly.

**Compatibility.** Any API newer than Android 7.0 (API 24) is called only behind a version check and fallback. Settings include the "Autonomy & background operation" wizard: it checks notifications, full-screen recovery intent (Android 14+), display-over-other-apps overlay, precise alarms (Android 12+), battery optimization, and screen PIN lock status, providing direct navigation buttons tailored to the OEM skin (Xiaomi/HyperOS, Samsung, Oppo/Vivo, Huawei, stock).

**Diagnostic privacy.** We do not collect IP addresses or guard schedules. The compatibility database contains 6,000 device models, and an anonymous technical report (model, chip, Android version, permission statuses) is sent only manually after the user previews its contents.

---

## Quick cheat sheet for talking to a CTO or investor

- **Why this is not just another cloud camera:** all detection, recording, P2P, and even the Telegram bot run on the phone itself; no mandatory VPS is needed, and when a VPS is used, traffic flows over end-to-end-encrypted QUIC.
- **Hard problems we have already solved:** bypassing Android 14–16 background camera launch restrictions via Direct Boot + a visible overlay until the first frame; gapless video via continuous segment rotation; instant snapshots from a YUV RAM buffer; guard consistency via epochs and cancellable delayed commands.
- **Honest limitations:** with a screen PIN, Android 14+ requires one unlock after reboot; public `n0` relays are a shared resource, so a self-hosted backup relay is provided; running a "screenless camera" requires at least a basic cooled enclosure (overheating is mitigated by pausing the encoder).
