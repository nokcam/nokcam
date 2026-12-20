# Android 24/7 Camera Reliability: Pitfalls and Mitigation Plan (0.1)

Date: 20.12.2026. Compiled from AlfredCamera support docs, IP Webcam / iCam / Haven / tinyCam user reports, and open GitHub issues (CameraX, iroh, Signal, GrapheneOS). Tracked in `ROADMAP.md` as **Block G (pre-release hardening and calibration)** before the 24–48 h soak test (A3).

## 1. Hardware failures

| Failure mode | Real-world evidence | nokcam status / plan |
|---|---|---|
| Camera HAL deadlock or `ERROR_CAMERA_DEVICE` | Signal-Android [#15078](https://github.com/signalapp/Signal-Android/issues/15078) (front camera hangs after `ERROR_CAMERA_DEVICE`); GrapheneOS [#8785](https://github.com/GrapheneOS/os-issue-tracker/issues/8785) (Pixel HAL deadlock); vendor HAL crash loops on unsupported extension modes. | **Partial:** zero-frame watchdog (`CAM-01`) and lens switch exist, but no `CameraInfo.cameraState` observer or backoff rebind. **G1:** observe `CameraState`, rebind with exponential backoff (2→5→15→30 s), fall back to the other lens, and alert the owner if the sensor is dead. |
| Thermal throttling and heat shutdown during 24/7 charging | AlfredCamera officially recommends removing the case and lowering resolution; sustained ISP + H.264 + battery charging throttles FPS or shuts the device down. | **Partial:** `CableTracker` warns at ≥50 °C battery temperature. **G2:** read `PowerManager.thermalStatus` (API 29+, battery temperature fallback on API 24–28), reduce `analysis_fps` / preview resolution at `MODERATE`/`SEVERE`, pause heavy recording and alert at `CRITICAL`. |
| Worn battery, weak USB port, loose connector | Voltage sag under load powers off the phone even at 20–30 % indicated charge. | **Done (20.12):** weak-cable detection, deep sleep at ≤20 %, wake at ≥35 % (even without cable), battery-less devices (`hasBattery=false`) never sleep, debounced power-unplug alert, re-armed `WakeOnChargeJobService` (`63789c4`, verified on API 30 emulator). |
| microSD / eMMC wear-out or read-only mount | Continuous H.264 ring-buffer writes wear out cheap SD cards (I/O errors, read-only mount, truncated MP4s). | **Partial:** storage quotas and unfinished-MP4 scan exist. **G4:** periodic write/read probe with `fsync`, early Telegram alert on I/O errors or read-only storage. |
| Physical damage, impact, drop, tampering | Device knocked off a shelf, hit, or tilted by an intruder. | **Partial:** `TamperDetector` (`core/src/tamper.rs`) detects impact ≥14 m/s² and tilt >35° (1.5 s hold) while armed, triggering flashlight + snapshot + emergency recording. **G3:** add free-fall detection (<0.5 m/s² for 250–400 ms), distinct `impact` / `free_fall` / `tilt` Telegram alerts, and per-mount sensitivity profiles (desk stand / wall mount / vibrating surface). **G7:** cascade emergency recording to **all cameras of the site** via `/remote/emergency` (LAN → P2P) only on owner confirmation or armed tamper/fall (power loss / cable unplug / router drop never triggers it; 30 min cooldown, 3–5 min continuous cap). **G8:** replicate a compact peer-health map and recent event tail in `/ping` and `hub_sync`, persisted on every node (`peer_health.json`), plus an urgent tamper "dying gasp" packet (`/remote/emergency` + VPS sync) so surviving nodes distinguish a smashed hub from a powered-off one. |

## 2. OEM OS restrictions and background killers

- **Xiaomi / POCO (MIUI, HyperOS):** stock battery-optimization exemption is not enough; Autostart, "No restrictions", and locking the app in Recents are required. HyperOS may still kill camera foreground services on screen-off or swipe-away ([reference](https://dev.to/superfunicular/why-does-my-redmi-poco-or-xiaomi-phone-stop-the-camera-app-with-the-screen-off-autostart-battery-29kg)).
- **Samsung One UI:** Sleeping / Deep sleeping apps lists and "Put unused apps to sleep" ([guide](https://www.eklanth.com/guides/android-background-app-killer-oem-fixes)).
- **Oppo / Vivo / OnePlus / Huawei:** aggressive background cleanup ([dontkillmyapp.com](https://dontkillmyapp.com/)).
- **Android 12–16:** foreground-service type `camera` cannot be started from the background in Doze; Android 14+ notification dismissal or force-stop terminates FGS.
- **Status:** adaptive permission wizard (`Б10`, `64`) and `PERMISSIONS.md` exist. **G6:** refresh the OEM matrix and verify autostart intent fallbacks.

## 3. Network and P2P subtleties

- **Cellular CGNAT UDP mapping expiry (50–75 s):** [iroh #4424](https://github.com/n0-computer/iroh/issues/4424). Keep-alive intervals must not be tuned blindly; relay fallback takes 16–41 s.
- **Idle modem power drain:** iroh 5 s path heartbeat ([#4651](https://github.com/n0-computer/iroh/issues/4651)), 15 s relay ping ([#4590](https://github.com/n0-computer/iroh/issues/4590)), and redundant QAD QUIC handshakes ([#4589](https://github.com/n0-computer/iroh/issues/4589) / [PR #4524](https://github.com/n0-computer/iroh/pull/4524)).
- **Router AP/client isolation and IGMP snooping:** break LAN NSD discovery (`_nokcam._tcp.`); P2P relay remains the fallback path.
- **On-device VPN apps:** may route LAN or P2P traffic through a remote exit node.
- **Split-brain and bot ownership races:** mitigated by rank-first succession, `claim_bot` fencing, a 90 s VPS orphan-bot watchdog, and full config replication in `/pair` and `/ping`. A deterministic 10,000-seed chaos simulator (`core/tests/failover_simulation.rs`) now guards these invariants in CI.

## 4. Software and clock nuances

- **Android 7 (API 24) WebView:** no modern JS (`?.`, `??`, numeric separators) — enforced by CI syntax guard and ES5 UI.
- **Clock jumps after reboot without internet:** can break TLS validation and timestamp ordering; desktop watchdog uses monotonic deltas (`clock_skew_does_not_pause_polling`).
- **Camera contention:** another app (QR scanner, video call) opening the camera triggers `ERROR_CAMERA_IN_USE` / `ERROR_MAX_CAMERAS_IN_USE` — handled under G1 backoff and owner alerts.
- **Large-archive I/O under the core mutex (found on POCO F3, 20.12):** polling storage info every few seconds used to run `find_unfinished()` under the global runtime mutex, and `has_mp4_moov` called `fs::read(path)` on every MP4 (21 GB / 2,274 clips). Flash I/O starved the main thread (`processMotionSensor`) for >20 s, triggering HyperOS ANR kills and starving the camera HAL into `ERROR_CAMERA_DEVICE` loops. Fix: read only the 64 KiB header and scan the filesystem outside the runtime mutex.

## References

- [AlfredCamera: Why camera devices go offline (7006/7007/7009/7010)](https://support.alfred.camera/hc/en-us/articles/360040107531-Why-do-my-Camera-devices-go-offline-including-error-code-7006-7007-7009-7010)
- [AlfredCamera Error Codes Wikipedia](https://support.alfred.camera/hc/en-us/articles/360030851431-Error-Codes-Wikipedia)
- [AlfredCamera: Tips for optimizing performance](https://support.alfred.camera/hc/en-us/articles/360039653532-Tips-for-optimizing-AlfredCamera-s-performance)
- [Haven #383: motion detection on low-end devices](https://github.com/guardianproject/haven/issues/383)
- [Signal-Android #15078](https://github.com/signalapp/Signal-Android/issues/15078)
- [GrapheneOS #8785](https://github.com/GrapheneOS/os-issue-tracker/issues/8785)
- [dontkillmyapp.com](https://dontkillmyapp.com/)
