# Google Play Permissions Declarations (nokcam 0.1)

> Draft answers for the **Google Play Console → Policy → Permissions Declaration Form** and app review. Completed before uploading the `v0.1.0` release (Block V3). All statements match the actual code: no hidden features and no collection of personal data.

## App summary

- **Purpose:** an open-source (AGPLv3) security camera system built from a spare Android phone or tablet (Android 7.0+), with no mandatory cloud or subscription.
- **Key scenario:** a stationary camera in an apartment or shop runs 24/7 with the screen off, detects motion/sound, saves encrypted copies to the owner's personal storage, and sends alerts to Telegram.

---

## 1. Foreground Service: Camera (`android.permission.FOREGROUND_SERVICE_CAMERA`) and Microphone (`RECORD_AUDIO`, `FOREGROUND_SERVICE_MICROPHONE`)

**Where to fill this in:** Play Console → App content → Foreground service permissions → Video demonstration + description.

**Form text (EN):**
> NokCam turns a spare Android phone into a stationary security camera. When the user explicitly arms the guard, the app must continuously analyze the camera preview for motion/tamper detection and record event clips even with the screen turned off or the app in the background. If "Guard with sound" is enabled by the user, the microphone is used only for local sound-level detection (night sound alert) and event audio recording; raw ambient audio is never streamed to our servers. The service starts only after an explicit user action (arming) or after a device reboot if the guard was armed before reboot. A persistent notification with a Stop action is always shown while the service is active.

**What to show in the video (60–90 seconds, no login cut):**
1. Open the app → pre-flight check → "Arm guard" → the persistent service notification appears with a Stop button.
2. Lock the screen → walk in front of the camera → notification in Telegram / the notification shade with a snapshot → disarm.
3. Reboot the device with guard active → the service automatically restarts and recording resumes.
4. Separately (if "Night listening" is enabled): toggle sound on → trigger on a sharp sound → toggle sound off.

**Policy compliance points:**
- The `camera` and `microphone` types are explicitly declared in the manifest (`foregroundServiceType="camera|connectedDevice|microphone"`).
- The microphone is enabled only by a separate user toggle; audio is never sent to a third-party server.
- The store build (`play`) contains no ads or third-party analytics; IP addresses and event history are not sent to a server.

---

## 2. Display Over Other Apps (`android.permission.SYSTEM_ALERT_WINDOW`)

**Form text (EN):**
> SYSTEM_ALERT_WINDOW is used solely for reliable background recovery after a device reboot on Android 14+. Android 14 blocks starting a camera foreground service from the background unless the app has a visible window or an exemption. A 1×1 fully transparent, non-interactive helper window (added only for a few milliseconds during BOOT_COMPLETED recovery and immediately removed) satisfies Android's background-activity-launch rule so the previously user-enabled security guard can resume without leaving the camera unprotected. The app never draws ads, overlays on other apps, or reads screen content.

**What to show in the video:**
1. The system "Display over other apps" screen with the toggle enabled for NokCam.
2. Reboot Android 14/15+ → after a few seconds, guard is active again (service notification) without manually opening the app.

---

## 3. Exact Alarms (`android.permission.SCHEDULE_EXACT_ALARM`)

- Only `SCHEDULE_EXACT_ALARM` is used (no `USE_EXACT_ALARM`, which is restricted to alarm clocks).
- **Purpose:** self-healing watchdog for the guard service every 15 minutes and "Camera Trap" mode (a power-saving capture cycle).
- **Fallback:** if the permission is revoked, the app automatically switches to an inexact alarm (`setAndAllowWhileIdle`) and keeps working.

---

## 4. SMS and Phone Permissions (`RECEIVE_SMS`, `SEND_SMS`, `CALL_PHONE`, `READ_PHONE_STATE`)

> ⚠️ **Review risk area.** By default, Google Play approves SMS/Call permissions only for apps that are the user's default SMS/phone handler, or for a narrow list of exceptions (including verified safety devices). Therefore, the "Offline backup: SMS and call" feature is **disabled by default** and must be enabled manually by the user.

**Form text (EN):**
> NokCam protects homes and small shops even when internet connectivity is completely lost (e.g., router failure or cellular-only locations). As an optional user-enabled fallback (off by default, Settings → Autonomy & background → SMS & call backup), the device can: (1) send an emergency SMS alert to the owner's trusted number when motion is detected and no internet connection is available; (2) receive a strictly formatted command (e.g., `NOKCAM STATUS`, `NOKCAM DISARM <PIN>`) from the owner's verified phone number; (3) place an automated voice/data call alert when configured. All messages are processed locally on the device; SMS content is never uploaded to any server.

**What to show in the video:**
1. The "Offline backup: SMS and call" toggle in settings (off by default).
2. Enable the feature → disable Wi-Fi/mobile data → trigger an alarm → the owner receives the SMS on a second phone.
3. Reply with `NOKCAM STATUS` from the owner's number → receive the guard status.

**Fallback plan (if Google Play rejects the SMS/Call permissions):**
- Add `platform/android/app/src/play/AndroidManifest.xml` to the `play` build, using `tools:node="remove"` to strip `RECEIVE_SMS`, `SEND_SMS`, `CALL_PHONE`, and `SmsCommandReceiver` (and hide the "Offline backup" menu item when `BuildConfig.DISTRIBUTION_CHANNEL == "play"`).
- The `direct` build (GitHub Releases / website) retains the full SMS backup channel without restrictions.

---

## 5. StrandHogg / StrandHogg 2.0 Protection (already in code)

- `MainActivity` uses `android:launchMode="singleTop"` and `android:taskAffinity=""`.
- `android:allowBackup="false"`, WebView restricted to local files (`allowFileAccessFromFileURLs=false`, `allowUniversalAccessFromFileURLs=false`), cleartext HTTP allowed only for local devices on the LAN.
