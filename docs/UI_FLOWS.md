# Screen Logic for the 0.1 Prototype

This document describes screen behavior, navigation, states, and contracts with the core. The visual style (colors, typography, icons, animations) is designed separately after the prototype has been validated.

## 0. Scope and Cross-Cutting Rules for 0.1

- **One to multiple Android devices.** Each device is a camera with local logic; the head unit (the "brain") coordinates the system, while cameras and consoles receive a registry of peers and can view each other directly over P2P. Cameras are grouped into zones that can be armed independently.
- **Primary goal for the first 5 minutes:** the user installs the APK, completes the wizard, minimizes the app — and gets a working guard with recording and Telegram alerts. Advanced scenarios (custom modes, schedules, chains, multiple sequential recipients) are available in Settings but do not block the initial setup.
- **Bottom navigation:** `Home · Events · Settings · Help`. There is no separate "Devices" tab in 0.1: the camera grid, quick actions, and multiview are on "Home", and fine-grained configuration is in "Settings".
- **The app can be open on a camera, hub, or console.** States where a "camera/hub is unreachable" are shown honestly on tiles and in connectivity diagnostics. We distinguish two separate facts: (1) local guard and recording are working, and (2) whether internet/P2P connectivity is available to deliver alerts to Telegram and commands.
- **Control protection:** viewing status, preview, and the journal is open. "Disarm guard", "Siren", changing settings while guard is active, and unlocking the camera screen require Android system lock (fingerprint / device PIN) or a 4-digit PIN with brute-force protection (`RateLimiter`).
- **Time and timers live in the core, not in JS.** The 60-second countdown is stored as an absolute deadline (`exit_delay_until_ms`) — it survives minimizing the WebView and restarting the process.
- **The siren and camera lifecycle** is tied to `GuardService` and the core, not to the open `MainActivity` window.

---

## 1. First 5 Minutes Wizard

Goal: complete in 3–5 minutes without external instructions and without dead ends. Back is always available; pressing "Back" on the final step does not accidentally arm guard.

| Step | Screen | What the user does | Rules and dead-end prevention |
|---|---|---|---|
| K0 | Welcome | "Set up a camera", "Connect to a system" (QR sheet with manual code entry and role selection: "Camera" / "Console"), language selection | Scan a QR code or enter a 6-digit code; if the LAN is unavailable, pairing proceeds over a P2P tunnel |
| K1 | Guard Permissions | Grants permissions one by one | See below: a granted permission turns into a checkmark, and its button disappears |
| K2 | Where to send alerts | "To Telegram" or "Record locally only" | For Telegram — a link to `@BotFather` with pre-filled text, and a token field; format is validated immediately, and an invalid token blocks proceeding |
| K3 | Camera location | "Indoors / Outdoors", a preset or custom name, live preview, Wi-Fi signal level | Both the preset and manual input are saved without losing text |
| K4 | View check | Watches the live feed with a 16×9 grid and taps "Everything is visible, next" | **Does not require** walking in front of the camera or waving a hand. The button is always active; when motion occurs, "✓ Motion detected" appears |
| K5 | Ready to arm | Reviews the summary; in "Nowhere" mode, sets a PIN or skips with a warning; taps "Arm guard in 60 s" or "Don't arm yet" | Honest notice: without internet the device records locally, but cannot send alerts on its own |
| — | 60-second countdown | "Arm now", "Cancel", or leaves the frame | Countdown runs in the core; system "Back" = "Cancel" |

### K1 "Guard Permissions" — Request Order

Permissions are requested strictly just-in-time, with each item explained in plain language:

1. **Camera (required):** "To detect motion and record events." Without it, "Continue" is disabled. If the permission is already granted in the system, it immediately shows `✓ Camera connected`.
2. **Notifications (Android 13+; on 7–12 they are already available):** "To see guard status and alerts on screen." "Allow" button → `✓ Enabled`.
3. **Background operation without battery restrictions:** "So the system doesn't put guard to sleep after an hour on a shelf or in a pocket." System dialog `ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS` → `✓ Unrestricted`.
4. **OEM autostart (if Xiaomi / Huawei / Oppo / Vivo / Samsung):** if the system restricts autostart — a single row with a button to open the relevant settings screen and a hint on which toggle to enable.
5. **Microphone and Bluetooth:** not requested in the wizard. Microphone — on first enabling "Night listening", audio recording, or "Megaphone"; Bluetooth — when connecting a speaker.

If the user skips items 2–4, an honest notice appears at the bottom: "Without background operation and notifications, the system may stop recording in the background. You can enable them later in Settings."

---

## 2. Home (Everyday Use)

Answers within 3 seconds: whether guard is active, whether there is an alert or a fault, and what happened most recently.

### Top Section Priority
1. Active alert (including confirmed alert and emergency recording).
2. 60-second exit countdown.
3. Urgent fault when guard is blind (`PERM`, `CAM`, `BOOT`, critical `PWR`).
4. Guard banner ("Guard armed · since 08:40" / "Guard disarmed").
5. Yellow non-urgent fault line below the banner (`NET`, `TG`, `MEM`, `TIME`, `SPK`, low `PWR`).

### States
- **S1. Loading:** neutral status + last cached snapshot; control buttons are disabled until the first `getHomeState()` response to avoid flashing a false "disarmed" state.
- **S2. Guard disarmed (monitoring):** banner "Camera is monitoring, alerts are not sent"; live preview, location, Wi-Fi, battery, speaker; "Live", "Snapshot", and "Arm guard" buttons; below them, "Last event" and a single dismissible "Tip" card.
- **S3. 60-second countdown:** "Leave the room", remaining time from the core, "Arm now", and "Cancel". Frame recording is already running, and alerts will be sent after the countdown. If minimized or restarted, the remaining time is restored from the deadline.
- **S4. Guard armed:** "Guard armed · since 08:40" + connectivity level. Without internet: "No internet since 14:05 — recording to device, N events queued." Buttons: "Live", "Snapshot", "Siren", "Disarm guard" (biometrics / PIN).
- **S5. Active alert:** card with type ("Motion", "Light in the dark", "New motion after marked as 'false alarm'"), location, time, snapshot and video clip (once finalized), delivery status, and responses. Buttons:
  - **"All clear"** (1 tap): closes the alert as a false alarm, keeps guard armed, removes Telegram buttons, and slightly adjusts the threshold for that hour (see section 3).
  - **"Confirm alert"** (1 tap): starts continuous emergency recording and notifies the other users.
  - **"Live"**, **"Send clip"** (if still recording — queues it with an honest status).
  - **"Megaphone"** (in live view): hold-to-talk, microphone permission is requested on the first press.
  - **"Siren"**: starts only via a 2-second long press, with a choice of duration (15 s / 30 s / 1 min / 3 min / until disarmed). If no speaker is connected — honestly states "Will play on the phone speaker." While sounding, a persistent banner is always visible: "Siren sounding · 0:42 remaining · Stop". Closing the window or pressing "Back" does not silence the siren.
  - **"Call"**: opens the system dialer; the user places the call themselves.
- **S6. Fault:** urgent — red banner "Guard is not working: camera is not responding (CAM-02) · Troubleshoot"; non-urgent — yellow line with a code and a link to the troubleshooting card. When resolved, the card closes automatically.

### Home Edge Cases
- **Second alert:** within the 60-second merge window it silently updates the same card; after the window or after "All clear", a new card is created, and a banner "New alert · Open" appears over the open old card — we never silently replace the old one.
- **"All clear" without internet:** closes locally immediately; the Telegram button update is sent once connectivity returns, labeled "Marked on device at 14:10".
- **"Live" without internet:** local viewing on the device works; the remote tunnel is unavailable — instead of a dead end, we offer the latest snapshot, the latest clip, or the send queue. If the tunnel service crashes while the network is up — automatic fallback to an honest message and a 10-second "just now" clip.
- **Disarming during an alert and siren:** after biometrics/PIN, the siren stops, emergency recording is finalized, and a summary "Guard disarmed on device" is sent to Telegram.

---

## 3. Events and Statistics

### Weekly Summary (Top of the Tab)
"In the last 7 days: 6 alerts · 2 false · 1 confirmed. Storage: 318 of 512 MB · ~9 days until cleanup."

- **Alerts:** unique `motion` and `dark_light` events (repeats within 60 s count as one event). Night listening without motion, faults, and human actions are not counted in the alert counter.
- **False / Confirmed / Unanswered:** counted by the event's current status. The false-alarm percentage is shown only if there were alerts; comparison with the previous week is shown only when there are ≥4 alerts in each period.
- **Night listening:** a separate informational line: "Night listening detected noise 9 times with no motion — audio was not recorded".
- **Incomplete observation:** if the app was installed 3 days ago, we write "Monitoring for 3 days; no alerts during this time", rather than "a quiet week".

### Filters and List
- Period: `7 days` (default) / `Today` / `Entire journal`.
- Type: `All` / `Motion` / `Night listening` / `Light in the dark` / `Faults` / `Human actions`.
- Quick filters: `Alerts only`, `False alarms`, `Unanswered`. Active filters can be cleared via chips + "Reset".
- Grouping: `Today`, `Yesterday`, then by date, newest first.
- List card: thumbnail (or reason for absence), time, type, location, status, clip duration/parts, latest response, and an "It was a false alarm" button for unreviewed alerts.
- Viewing a card does not count as a response.

### Event Details
- Snapshots and video segments open in the system viewer/player via `FileProvider`.
- Response and delivery timeline: "who → what → from where (Telegram / device) → when".
- Clip states: `Recording` (completed parts are available, the current part after stopping), `Partially recovered`, `Corrupted` (with a "Try to recover" button), `Deleted by rotation` (not labeled as corrupted), `No space — not saved`.
- "Share / save": via the Android system menu (`ACTION_SEND`); the file is re-verified on disk before opening.
- "Send clip to Telegram": a multi-segment clip is sent in parts labeled "Part 1 of N"; without network it is queued, with no duplicates after delivery.

### "It Was a False Alarm"
- Guard remains armed; the snapshot and clip are not deleted.
- For the event's hour, `min_changed_ratio` is increased by `+0.005` (base `0.04`, safe maximum `0.08`; step and cap are configured via RAM parameters). After 7 days, the threshold smoothly returns to the base value.
- The UI shows the actual result: "Threshold for 14:00–15:00: 4.0% → 4.5% (maximum 8.0%) · Undo".
- If the cap is reached: "Threshold is already at maximum — 'Do not watch' zones will help" + a button to open the zone editor.
- Auto-tuning never paints zones or changes the guard mode on its own. A zone tip appears at most once per 7 days when there are ≥3 false alarms in the same hour range and the same cells.

### Recording Storage (in Settings)
- "On this device: 318 MB of 512 MB · 1.4 GB free on device" + breakdown (clips, event snapshots, manual snapshots, journal).
- Forecast is calculated from actual bytes written per day (including files already deleted by cleanup): `days = (quota × 0.95 − used) / daily_rate`.
- Cleanup order (from 95% down to 85%): oldest MP4s → oldest manual snapshots → event snapshots (last). The journal is bounded by entry count and is not wiped by quota cleanup. The active segment is protected.
- "Files after crashes" section: find unfinished/corrupted MP4s, recover them, or delete unrecoverable ones — deletion only with confirmation.

---

## 4. Settings (Camera Control)

At the top is the guard status bar. Each item explicitly indicates when changes take effect: **immediately (on the fly)** or **with a guard restart (2–3 s)**. If an alert recording is in progress, the restart is deferred until the segment is closed.

### General (Always Expanded)
1. **Location and camera:** name, "Indoors/Outdoors", camera selection (if multiple), and rotation. Changing the camera/rotation restarts guard with a warning about resetting masks and the background.
2. **Sensitivity:** slider 0–100% (default 50%), live mini-preview of cells. Sent to the core once on release (`onchange`); the background and capture are not reset.
3. **"Do not watch" zones (16×9):** "N of 144 cells masked · Configure zones".
   - Tapping or dragging a finger paints/clears an area over the live feed.
   - "Show motion" toggle: the brush is locked, masked zones are dimmed and do not flash, while active zones flash amber.
   - At ≥85% masked cells — a warning; at 100% — "Save" is available only after explicit confirmation.
   - Applied via the "Save" button without restarting guard; pressing "Back" with unsaved edits prompts "Save zone changes?".
4. **Night mode:** schedule (22:00–07:00 by default, spanning midnight) / by darkness / off; flashlight in the dark (off by default); "Night listening" (off by default, microphone requested just-in-time). Fine-grained light/recording/listening timers are under "Advanced → Night settings".
5. **Audio and siren:** audio in recordings (off by default + legal warning + microphone, with restart); "Test quietly" (3 s ≤ 5/15); default siren duration 30 s; auto-start siren on alert via a separate checkbox (off by default); 30 Hz keep-alive for a BT speaker (if connected).

### Advanced (Collapsed)
- **Storage and power:** quota (512 MB by default), forecast, clip recovery; power saving when unplugged; "Camera trap" mode (timed sleep, with an honest warning about delays of up to 5 min).
- **Telegram and people:** bot status, token replacement only after a successful `getMe` with the new token (the old token stays active on error), list of users and roles, invitation via a one-time 24-hour code, test message, "heartbeat".
- **Security:** set/change PIN (old PIN required), reset PIN via owner confirmation in Telegram or system lock; if neither is available — honestly, only a full app reset in Android settings.
- **Updates:** APK version, RAM package versions (`current / previous / baseline`), "Check now", manual APK installation, data package rollback.
- **Export and import settings:** JSON without bot token, PIN, `chat_id`, and recordings; import with a preview of changes.
- **Language, "Stealth"** (modal legal warning + consent checkbox; the Android status-bar notification remains regardless), **About**.

---

## 5. Help and Diagnostics

### Entry Point
- "Check the entire system" button — live check of 5 links with a 10–15 s timeout each:
  1. **Camera and device** (`PERM`, `CAM`, `PWR`, `BOOT`, `SPK`): permission, frame freshness, charging, overheating.
  2. **Storage and recording** (`MEM`): free space, test write, corrupted files.
  3. **Network and time** (`NET`, `TIME`): Wi-Fi dBm, internet, clock drift ≤ 60 s.
  4. **Telegram bot** (`TG`): token saved, `getMe`, no 401/403, recipients present.
  5. **"Live" tunnel** (`TUN`): service/VPS reachability and local page password.
- Quick scenarios under "What did you notice?": "Alerts are not arriving", "Too many false alarms" (→ zones + sensitivity), "Black screen", "Poor image", "Device shuts down", "Lost my phone", "Other".

### Fault Card
- Title in plain language + code (`NET-03`), start time, and location.
- Honest impact line: "Guard is currently blind" / "Recording locally, alerts will arrive later".
- "Fix" (if fixable in software) or **one step at a time** with a "Done — check" button and a "needs to be nearby" label.
- Physical steps can be forwarded to someone at home, or set as a reminder.
- Resolved on its own → a single "Back to normal" update + what was saved during the outage. No spam.

### Fault Log, FAQ, and Report
- Local fault log (code, start, duration, outcome) + recurring patterns.
- FAQ and camera placement tips from the RAM package (work offline).
- "Generate and share report": archive contents preview → ZIP without tokens, PIN, snapshots, or video → system "Share" menu.

### Camera Device Screen Lock
- While armed, the screen is dimmed/off; on touch, large readouts show: guard status, recording, battery, connectivity.
- "Unlock": PIN (4 digits, progressive delay after errors, unlocks for 5 min) or Android system biometrics/PIN, or confirmation in Telegram.

---

## 6. Unified Core ↔ Shell Contract and Rollout Plan

### Already Implemented in Code
- Rust: `MotionGrid` (144 cells, masks, 144-character `changed_map`), `BotEngine` (roles, invitations, `ok/confirm/clip/live` buttons, queue), `RamStore` (Ed25519 signing and rollback), `EventStorage` (95→85% quota, corrupted MP4 scan), `EventJournal`, `NightController`, `LiveSessions`, `RateLimiter`, `Wizard`.
- Android: CameraX (JPEG preview frames 160×90 at ~5 FPS to WebView, luminance frames to Rust, JPEG and MP4 segments), Keystore (token, PIN hash), camera, notification, and battery-optimization exemption requests, software siren, diagnostics export.

### Rollout Order for the Live Prototype (P0 → P2)
- **P0 — close the live loop on the device:**
  1. Align storage paths: `filesDir/events/{videos,snapshots}/` and `journal.jsonl` (currently snapshots are written to the root of `events/`).
  2. Move camera and siren ownership into `GuardService` (a foreground service with its own `LifecycleOwner` for CameraX) so guard works with the app minimized and the screen off.
  3. Wire up `BotEngine` via JNI (`CoreRuntime` with `Mutex`): sending the alert with a snapshot on trigger and background `getUpdates` polling so Telegram buttons actually stop the alert / start emergency recording.
  4. Move the 60-second countdown into the core (`exit_delay_until_ms`) and gate `disarmGuard()` behind PIN/biometric verification.
- **P1 — live data in the screens:**
  - `getHomeState()` (aggregated JSON for "Home"), `listEvents()` + `getWeekSummary()` instead of static text, `markFalseAlarm()` with undo, `getStorageStatus()` / `setQuota()`, live `setSensitivity()` and `setMaskedCells()`.
- **P2 — convenience and protection:**
  - `SettingsStore` (atomic settings JSON, export/import without secrets), 16×9 zone editor with swipe, diagnostic link checks, `BiometricPrompt`, push-to-talk, and the "Live" tunnel.
