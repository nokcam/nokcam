# nokcam Permissions and OEM Quirks

nokcam does not collect location data, does not share data with third parties, and does not require third-party clouds. Permissions are requested only when needed for a specific feature. Below is the full list of permissions declared in `AndroidManifest.xml`, the Android versions they apply to, and what happens if the user denies them.

## 1. Camera, Microphone, and Screen

| Permission | Android versions | Why it is needed | If denied |
|---|---|---|---|
| `CAMERA` | 7.0+ | Video and photo capture, motion detector, live view, QR scanning when adding a camera. | The camera does not work; arming the guard is blocked (blocking check). |
| `RECORD_AUDIO` | 7.0+ | Optional audio in recordings, "night listening", voice commands, and two-way talk. | Video and motion detection keep working without audio. |
| `VIBRATE` | 7.0+ | Haptic feedback and vibration on alarms. | Alarms arrive without vibration. |
| `USE_FULL_SCREEN_INTENT` | 7.0+ | Showing the alarm screen over the lock screen and briefly launching a recovery window to restore guard after reboot on Android 14/15+. | Alarms are shown as regular notifications; after a reboot, a single tap on the recovery notification may be required. |

## 2. Network, P2P, and Hotspot

| Permission | Android versions | Why it is needed | If denied |
|---|---|---|---|
| `INTERNET` | 7.0+ | Telegram bot, `iroh` P2P tunnels, live view, cloud backups. | The app works locally on the device only. |
| `ACCESS_NETWORK_STATE` | 7.0+ | Detecting whether a network and internet are available, switching between LAN and P2P, detecting router outages. | Connection status in the UI may be inaccurate. |
| `ACCESS_WIFI_STATE` | 7.0+ | Reading Wi-Fi state and the local IP address for the local server. | Automatic discovery of cameras on the local network will not work. |
| `CHANGE_WIFI_STATE` | 7.0+ | Starting an emergency hotspot after 10 minutes of router silence; `connectedDevice` service type on Android 14+. | Automatically starting a hotspot when the router is down will be unavailable. |
| `CHANGE_WIFI_MULTICAST_STATE` | 7.0+ | Discovering nodes on the local network via mDNS/NSD. | Cameras on the same Wi-Fi network can be added manually by IP/code. |
| `ACCESS_FINE_LOCATION` + `ACCESS_COARSE_LOCATION` | 7.0–12L (API 24–32, `maxSdkVersion=32`) | Android OS requirement for Wi-Fi scanning and calling `startLocalOnlyHotspot()`. Location is **not used or stored** by the app. | On Android 8–12, the system will block starting an emergency hotspot or reading Wi-Fi signal level; all other features work. |
| `NEARBY_WIFI_DEVICES` (`neverForLocation`) | 13+ (API 33+) | "Nearby devices" permission for hotspot and direct Wi-Fi without location access. | The emergency hotspot will not start on Android 13+. |
| `WRITE_SETTINGS` | 7.0–7.1 (API 24–25, `maxSdkVersion=25`) | One-time permission for the hidden system call `setWifiApEnabled` to start a hotspot autonomously. | On Android 7, the hotspot must be turned on manually. |

## 3. Offline Bluetooth Relay

| Permission | Android versions | Why it is needed | If denied |
|---|---|---|---|
| `BLUETOOTH` | 7.0–11 (API 24–30, `maxSdkVersion=30`) | Discovering nearby nodes and relaying alerts with snapshots over BLE when Wi-Fi is lost. | Bluetooth fallback is disabled. |
| `BLUETOOTH_SCAN` (`neverForLocation`) | 12+ (API 31+) | Discovering nearby nokcam nodes over BLE. | Automatic Bluetooth peer discovery is unavailable. |
| `BLUETOOTH_CONNECT` | 12+ (API 31+) | Connecting to BLE nodes and routing the siren to a Bluetooth speaker. | No BLE relay and no audio output to a Bluetooth speaker. |
| `BLUETOOTH_ADVERTISE` | 12+ (API 31+) | Making the device visible to neighboring cameras over BLE. | Other nodes will not be able to find this device over Bluetooth. |

## 4. Background Operation, Power, and Notifications

| Permission | Android versions | Why it is needed | If denied |
|---|---|---|---|
| `POST_NOTIFICATIONS` | 13+ (API 33+) | Notifications for alarms, low battery, overheating, and service status. | Alarms are not shown in the notification shade; Telegram continues to work. |
| `WAKE_LOCK` | 7.0+ | Keeping the CPU and Wi-Fi awake while armed; releasing the lock at 20% battery (wakes at 35%). | The OEM firmware may suspend the camera when the screen is off. |
| `RECEIVE_BOOT_COMPLETED` | 7.0+ | Restoring guard after reboot and scheduling a wake-up task on power connection. | The app must be opened manually after a reboot. |
| `FOREGROUND_SERVICE` | 7.0+ | Persistent guard service with a notification. | The system will more frequently kill the camera in the background. |
| `FOREGROUND_SERVICE_CAMERA` | 10+ (API 29+) | Recording and analyzing video in the background while guard is active. | Background camera access is restricted on Android 10+. |
| `FOREGROUND_SERVICE_MICROPHONE` | 14+ (API 34+) | Background audio recording and "night listening" when "Guard with sound" is enabled in settings. | Background audio is not recorded on Android 14+ (video keeps working). |
| `FOREGROUND_SERVICE_CONNECTED_DEVICE` | 14+ (API 34+) | Safely starting the service in the background after reboot or from the watchdog (when the OS forbids the `camera` type from the background). | On Android 14+, the service cannot start from the background without opening the app. |
| `MODIFY_AUDIO_SETTINGS` | 7.0+ | WebRTC audio routing (echo cancellation, speakerphone for voice messages and two-way talk). | Echo may occur, or voice clips may play through the earpiece. |
| `SCHEDULE_EXACT_ALARM` | 12+ (API 31+) | Precise service restart watchdog and "Camera Trap" mode. Granted automatically on Android 12–13; on a clean install on Android 14+, enabled in one tap via the wizard's "Precise watchdog alarms" button. | The watchdog uses an inexact alarm with delay (`setAndAllowWhileIdle`). |
| `REQUEST_IGNORE_BATTERY_OPTIMIZATIONS` | 7.0+ | The "Unrestricted battery" button in settings. | Doze and OEM skins will restrict background operation. |
| `SYSTEM_ALERT_WINDOW` | 6.0+ (API 23+) | Invisible 1×1 helper window for auto-recovery after reboot on Android 14+: it legally launches the guard recovery window from the background (`BAL_ALLOW_VISIBLE_WINDOW`). The app never draws ads or overlays on other apps. | On Android 14+ without a PIN, guard resumes only after tapping the recovery notification. |

> **Why no `USE_EXACT_ALARM`:** Google Play allows `USE_EXACT_ALARM` only for alarm clock, timer, and calendar apps. For a security camera, this permission risks rejection during review. Therefore, nokcam uses `SCHEDULE_EXACT_ALARM` with a fallback to an inexact alarm. When updating an older build that already declared `USE_EXACT_ALARM`, Android revokes it — the wizard will show a button to enable precise alarms.
>
> **Verified on Android 16 (API 36, emulator):** if the battery optimization exemption is granted in the wizard (`isIgnoringBatteryOptimizations == true`), the system automatically puts the app on the exact-alarm allowlist (`exactAllowReason=allow-listed` in `dumpsys alarm`), and "Precise watchdog alarms" turns green immediately. If the battery exemption is not granted, the wizard shows a separate button to enable precise alarms on Android 14+.

## Wizard: "Autonomy & Background Operation" (Settings)

The app programmatically checks whether the device is ready for 24/7 security monitoring and shows the status of each item with a direct button to the corresponding system screen:

| Check | API | How it is checked |
|---|---|---|
| Notifications | 33+ | `POST_NOTIFICATIONS` granted |
| Full-screen recovery call | 34+ | `NotificationManager.canUseFullScreenIntent()` |
| Display over other apps (auto-recovery) | 23+ | `Settings.canDrawOverlays()` |
| Precise watchdog alarms | 31+ | `AlarmManager.canScheduleExactAlarms()` |
| Battery optimization exemption | 23+ | `PowerManager.isIgnoringBatteryOptimizations()` |
| Screen PIN/biometrics | 23+ | `KeyguardManager.isDeviceSecure()` — on Android 14+, honestly warns that one unlock will be required after reboot |
| OEM autostart | all | Detected against a database of 6,000 models (`DeviceAdvisor`); opens the autostart screen on Xiaomi/Oppo/Vivo/Huawei/Samsung with fallbacks |
| Anonymous compatibility report | all | Manual submission with a field preview (model, SoC, OS version, permission statuses) — no IPs, serial numbers, or keys |

## OEM Background-Killer Checklist (24/7 Reliability)

Stock Android battery-optimization exemption alone is not sufficient on heavily customized firmware (see [dontkillmyapp.com](https://dontkillmyapp.com/)):

- **Xiaomi / POCO (MIUI & HyperOS 1.0–2.x):** enable **Autostart**, set Battery Saver to **No restrictions**, and **lock nokcam in Recents** (pull down on the app card). HyperOS can otherwise kill the camera foreground service on screen-off or swipe-away. On Android 14+ devices, also grant "Display over other apps" so guard can auto-recover after reboot without a PIN.
- **Samsung One UI:** exclude nokcam from **Sleeping apps** and **Deep sleeping apps**, and disable "Put unused apps to sleep" if the camera is dedicated.
- **Oppo / Vivo / OnePlus / Huawei:** allow **Auto-launch** and **Background activity / Run in background**, and disable aggressive battery cleanup for nokcam.
- **Thermal protection:** on 24/7 charging, remove thick cases and avoid soft surfaces; nokcam reads `PowerManager.thermalStatus` (API 29+, battery temperature fallback on API 24–28), reduces detector FPS on `MODERATE`/`SEVERE`, and pauses the camera on `CRITICAL` until it cools down.

## 5. Optional Offline Backup: SMS and Call

This feature is disabled by default. It is enabled manually under "Settings → Autonomy & background operation → Offline backup".

| Permission | Android versions | Why it is needed | If denied |
|---|---|---|---|
| `SEND_SMS` | 7.0+ | Sending an emergency SMS on an offline alarm and replying to commands. | Emergency SMS messages are not sent. |
| `RECEIVE_SMS` | 7.0+ | Receiving `NOKCAM STATUS / ARM / DISARM <pin>` commands strictly from allowlisted numbers. | Control via incoming SMS is disabled. |
| `CALL_PHONE` | 7.0+ | Automatically calling the primary number on a critical offline alarm. | Automatic calling is disabled. |
| `READ_PHONE_STATE` | 7.0+ | Checking for a SIM card and selecting the SIM slot on dual-SIM devices. | On some devices, the system may show a SIM selection dialog. |

## 6. App Updates

| Permission | Android versions | Why it is needed | If denied |
|---|---|---|---|
| `REQUEST_INSTALL_PACKAGES` | 8.0+ (API 26+) | Installing an APK update downloaded from official GitHub Releases (for builds distributed outside Google Play). | Updates are installed manually. In the Google Play build, updates are handled exclusively by Play. |

## Manufacturer Quirks (not replaceable by Android permissions)

On some OEM skins, standard permissions are not enough — the manufacturer requires manual toggles in system settings. The app detects the brand and offers a direct navigation button:

- **Xiaomi / Redmi / POCO (MIUI, HyperOS):** allow "Autostart" and choose "No restrictions" in battery saver; pin the app in the recents list for stability.
- **Samsung:** exclude nokcam from "Sleeping apps" and add it to "Never sleeping apps".
- **Oppo / Realme / OnePlus (ColorOS / OxygenOS):** allow autostart and background activity, and pin the app in recents.
- **Vivo / iQOO:** allow "Background launch" and high background power usage.
- **Huawei / Honor:** add to "Protected apps" and disable automatic battery management.
- **Tecno / Infinix / Itel:** disable battery saver for nokcam and allow autostart.

## Restoring Guard After Reboot (verified on the bench on 16.12.2026)

For the camera to resume after a reboot or battery drain without human intervention, three things matter: delivery of the system boot event, full-screen intent permission, and protection against sleep.

| Environment | Behavior after reboot | What must be enabled |
|---|---|---|
| **Android 7–13 without a screen PIN** (tested: POCO F3 Android 11, ASUS Android 7, OnePlus 6) | `BOOT_COMPLETED` arrives immediately, and `BootReceiver` starts `GuardService` directly (no overlay, no swipe unlock). If the HAL temporarily rejects the camera during boot or the OEM skin blocks the front camera with the screen off, the watchdog restarts the stream and, after 2 failures, switches to the fallback lens | OEM autostart + "Unrestricted battery" |
| **Android 14–16 without a screen PIN** (tested: POCO F5, HyperOS 2, Android 15; API 36.1 emulator) | `BootReceiver` attaches a 1×1 helper overlay, waits for the first drawn frame (`BAL_ALLOW_VISIBLE_WINDOW`), and opens the recovery window; the camera starts from the visible window (`PROC_STATE_TOP`), then after 10 s the window minimizes and the screen turns off | "Display over other apps" (`SYSTEM_ALERT_WINDOW`), "Full-screen notifications", "Unrestricted battery" |
| **Xiaomi / MIUI (Android 11+, tested on POCO F3)** | When updating the APK via `adb install -r`, MIUI may revoke `POST_NOTIFICATIONS` and `SYSTEM_ALERT_WINDOW` — `BootReceiver` then logs "No notification permission". Once permissions are re-granted, the recovery window launches via the overlay, but MIUI may still kill the process (`LOW_MEMORY`) during boot unless it is pinned in autostart | Open the app once after the APK update, re-grant permissions via the "Autonomy" wizard, and enable "Autostart" and "No restrictions" in MIUI settings |
| **Android 14–16 with a PIN/pattern** (tested: POCO F5, HyperOS 2, Android 15) | Before the first unlock, the OS keeps app data encrypted and blocks starting the camera. nokcam immediately shows a **`BOOT-01`** notification on the lock screen; guard resumes automatically after a single unlock | For a personal phone — nothing needs to be disabled. For an unattended stationary security camera, we recommend "Swipe without PIN" screen lock (disarming and settings remain protected by the internal nokcam PIN) |

**Why we request "Full-screen notifications" and "Precise alarms":** starting with Android 14, the system forbids starting camera and microphone services from a boot receiver in the background. A full-screen intent is the only standard mechanism (like an alarm clock) to briefly show an app window over the lock screen and legally start the camera. The precise alarm is needed by the self-healing watchdog and "Camera Trap" mode so the firmware cannot postpone checks for hours during deep sleep.

**SIM card PIN:** if a PIN is enabled on the SIM card, mobile data will not work after a reboot until the PIN is entered on screen. For stationary security devices, we recommend disabling the SIM PIN in security settings (local recording works without it anyway).

## Performance and Power Benchmarks (Block B13, 17.12.2026)

Bench: **POCO F3** (Snapdragon 870, 8 GB RAM, Android 11 / MIUI, screen off, standby guard active, P2P/Telegram connected). `top` measurements per PID in steady state. On all stages on the F3, background emergency recording was running due to an open test alarm.

| Component | Stage 1: baseline | Stage 2: unbind `Preview` + pause MJPEG + JS cache (`5f2a55b`) | Stage 3: final B13-E (+ long polling, 10 FPS detector, battery cache — `8326f48`) |
|---|---|---|---|
| `com.nokcam.app.dev` (CPU) | **49–58%** of one core (MJPEG 20 fps + 30 FPS to detector + `GL Thread` + GC) | **15.5%** of one core | **3.3%** of one core (15–17× lower than baseline) |
| `camera.provider` (Xiaomi HAL, CPU) | **89%** (10 `Preview_*` threads) | **8%** | **3–8%** |
| `cameraserver` (CPU) | **17%** | **0.5%** | **~0.5%** |
| App process RSS | **~213 MB** | **~157 MB** | **~165–195 MB** (depends on active recording) |
| Without active guard (background) | 49–57% | **< 2%** | **< 2%** |

**What drove each stage transition:**
- **Stage 1 → 2:** pausing local MJPEG and preview when the screen is off / in background (`34d5fde`), unbinding the `Preview` use case without restarting recording (`d4e3aa4`), pausing JS polling when `document.hidden`, and caching JSON (`5f2a55b`).
- **Stage 2 → 3:** Telegram long polling `timeout: 15` on a dedicated `tgExecutor` thread (`cc19e49`), throttling frames to the detector to 10 FPS at idle without affecting hardware recording (`3a63fbd`), reading battery every 15 s (`8326f48`), and protecting CAM-01 against endless lens switching (`0c35044`).

> **Checks:** Android 7.0 emulator (API 24) and POCO F5 (Android 15, HyperOS 2) — no crashes; `lintDirectRelease` / `lintPlayRelease` green; 111 core tests green.

### One-Hour Battery-Only Run of B13-E on POCO F3 (19.12.2026, 16:53–17:53)

USB power was disconnected for a full hour; screen off, standby guard active (hardware 30 FPS ring buffer + 10 FPS detector + `iroh` P2P + Telegram long polling), no active alarms or live view. Measured over Wi-Fi ADB every 5 minutes (`samples.jsonl` + `samples_tail.jsonl`).

| Metric | Start (16:53) | End (17:53) | One-hour summary |
|---|---|---|---|
| Battery level (`dumpsys battery`) | **98%** | **93%** | **−5 percentage points/hour** (MIUI integer gauge) |
| Battery temperature | **31.7 °C** | **26.0 °C** | **−5.7 °C** — no heating; the device cooled down to room temperature |
| App CPU `com.nokcam.app.dev` | — | **1.1%** (instantaneous) | **10.5%** of one core (average across 5-min samples) / **12.6%** of one core (by CPU-time delta of 302 s over 40.1 min), i.e. **~1.6% of all 8 cores** |
| `cameraserver` / HAL CPU | — | **~1%** / **0%** | No leaks or background spam |
| Memory (main process VmRSS) | **144.8 MB** | **89.0 MB** | No leaks; total package PSS at the end — **80.9 MB** |
| Liveness and stability | `alive: true`, `plugged: false` | `alive: true`, `plugged: false` | 13/13 samples alive; 0 crashes, ANRs, or OOMs in logcat |

**Conclusion:** the heating target (≤ +3 °C) was exceeded with margin — the F3 cooled by 5.7 °C during an hour of guard. Average CPU load (10.5–12.6% of one core) met the standby guard criterion. Consumption of 5 percentage points/hour on MIUI's integer scale is slightly above the 3–4%/h target (the real range accounting for rounding is 4.0–5.9 percentage points/hour); multi-day autonomy on the F3 requires external power, which is normal for a stationary camera. UI response latency < 100 ms is also verified before release (B13).

#### Energy in Watt-Hours and the Effect of Battery Health

Percentage drain depends on the capacity and wear of the specific battery, so coulomb-counter (`charge`) readings and a `dumpsys batterystats --charged` model were also captured for the same run:

- **Actual coulomb-counter drain:** `charge` 2470 → 2351 mAh over 1 h 03 min (**Δ = 119 mAh**) at an average voltage of ~4.21 V → **~0.50 Wh**, average whole-phone power in standby guard — **~0.48 W (480 mW)**.
- **Android estimate (`batterystats`):** computed drain **137 mAh** (~0.58 W), actual drain **153–183 mAh** (~0.64–0.77 W).
- **nokcam breakdown (UID `u0a351`):** **13.8 mAh** total, of which **12.7 mAh** is holding a `PARTIAL_WAKE_LOCK` (keeping the CPU out of deep suspend for instant P2P/Telegram response), `system_services` — 0.93 mAh, sensors — 0.15 mAh, Wi-Fi — <0.01 mAh.
- **Bench battery health:** the system reported the F3's current capacity as **3050 mAh** (factory rating 4520 mAh, ~32% wear).

Estimated runtime in standby guard without charging (at 0.48–0.58 W):

| Battery condition | Effective capacity | Energy (~3.85 V) | Runtime |
|---|---|---|---|
| New F3 / 4520 mAh flagship | 4520 mAh | ~17.4 Wh | **~30–36 hours** |
| Current F3 (32% wear) | 3050 mAh | ~11.7 Wh | **~20–24 hours** (Android predicts ~17 h from 93%) |
| Phone with a new 4000 mAh battery | 4000 mAh | ~15.4 Wh | **~26–32 hours** |
| Heavily worn battery (−50%) | 2000 mAh | ~7.7 Wh | **~13–16 hours** |

**Forced deep-sleep scenario when unplugged:** when battery drops to **22%** without a cable, the app automatically stops the camera and recording, releases the `PARTIAL_WAKE_LOCK`, puts the device into deep sleep (`lowBatterySleep`), and sends a silent Telegram notification. In this mode only the `ACTION_POWER_CONNECTED` receiver and a rare watchdog remain active, so the remaining charge lasts a long time and the battery never reaches a dangerous 0% deep discharge. When power is connected (or charge exceeds 25%), guard resumes automatically, and the owner receives a message with the sleep duration and a verification snapshot (`GuardEngine.updateLowBatterySleep` / `onPowerRestored`).

**Devices with the battery removed (powered directly from a USB adapter):** if `ACTION_BATTERY_CHANGED` reports `EXTRA_PRESENT=false` (an old device without a battery), nokcam treats it as mains-powered: a bogus low charge percentage from the Linux kernel does not trigger deep sleep or a false weak-cable warning, and the status shows "External power (battery removed)". At zero or unreadable charge (`level ≤ 0`), low-battery sleep is also not triggered.
