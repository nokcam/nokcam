# 24–48 h Soak Test Plan (Block A3)

Date: 20.12.2026. Goal: prove multi-node stability, power-save sleep/wake, and senior-hub succession without discovering basic bugs during a two-day hardware run.

## Stage 1 — Synthetic simulation (no hardware)

- Test: `power_soak_48h_with_weak_cable_and_intermittent_daily_driver` in `core/tests/failover_simulation.rs`.
- Volume: 2,000 deterministic seeds × 576 steps (5 virtual minutes per step = 48 h per seed = **96,000 virtual hours**).
- What it models:
  - Weak laptop USB cables (`insufficient=true`), healthy wall chargers, and battery-only drain (up to 36 %/h).
  - Deep sleep at ≤20 % on battery or weak cable, hysteresis hold through 21–34 %, and wake at ≥35 %.
  - A daily-driver phone (`CAM2`) leaving the home network for 1–8 hours and returning with a stale epoch.
  - Battery-less nodes (must never sleep).
- Invariants checked on every tick: `evaluate_low_battery_sleep` rules, no epoch regression, at most one hub in a connected awake segment (senior rank wins), and no split-brain Telegram bot polling.
- Result (20.12): 96,000 virtual hours, 37,401 sleep cycles, 34,595 wake cycles — **0 violations** in ~5 s.

## Stage 2 — Stock AOSP emulator matrix (no OEM skins)

- Emulators: `emulator-5556` (Android 7 / API 24), `emulator-5558` (Android 11 / API 30), `emulator-5560` (Android 13 / API 33); optional `Medium_Phone_API_36.1` for Android 16.
- Driver: `scripts/chaos_emulators.py` (x86_64 debug APK built via `cargo ndk -t x86_64`).
- Scenarios:
  - `kill`: `kill -9` of the app process → `GuardService` returns to foreground.
  - `doze`: `dumpsys deviceidle force-idle` → service survives Doze.
  - `battery`: 80 % → 20 % (asleep) → 30 % (asleep) → 35 % (awake).
  - `power_doze`: 18 % (asleep) → forced Doze → charger at 20 % and 34 % (stays asleep) → 35 % (wakes **inside Doze**, `GuardService` foreground).
  - `rejoin`: junior node drops Wi-Fi for 90 s and returns → service alive, epoch monotonic, no epoch storm, no junior hub takeover while the senior hub is reachable.
- Result (20.12, HEAD `700551e`): **6/6 PASS, 0 failures** across Android 7 (75 s + 114 s), Android 11 (73 s + 116 s), and Android 13 (74 s + 112 s). On API 24, `svc wifi` requires `adb root` because the shell user lacks `CHANGE_WIFI_STATE`.

## Stage 3 — Physical 48 h active fault-injection marathon (Block A3)

A passive 48 h run (all devices on chargers, same router, VPS reachable) hides the weak spots. Instead, the devices sit next to the dev PC and undergo **active fault injection** over 48 h, with bugs fixed and hot-fixed in place **without resetting the 48 h marathon clock**. The start time is agreed verbally and recorded in the shift log; the blocks below are a **menu of scenarios**, not a rigid hourly timetable.

### Scenario menu (run in rotating order over 48 h)

1. **Baseline + Wi-Fi flapping:** each node (one at a time) loses Wi-Fi for 2 min and returns; check seniority, epoch monotonicity, and camera stream recovery.
2. **Router outage + dual-channel fallback:** disable router WAN/Wi-Fi (or block LAN) → verify the senior surviving node raises the 2.4 GHz hotspot, peers follow it, **BLE carries control/alarms and `hotspot_cfg` keys** when Android 10+ Wi-Fi join needs a dialog, and media flows once Wi-Fi joins. Restore router → verify merge back and emergency AP teardown.
3. **Bluetooth + Wi-Fi kill:** toggle Bluetooth off/on across the perimeter (hotspot stays up → control must fall back to Wi-Fi), then toggle Wi-Fi off while BLE stays on (control must survive on BLE alone, including multi-hop corridor relay).
4. **Battery & weak-power drill:** on OnePlus 6 (or emulator `power_doze`), run battery-only drain → proactive handover at 21–35 % → sleep ≤20 % → recharge ≥35 % → wake; on F5 (Android 15), test 4G ↔ Wi-Fi handover and CGNAT direct→relay transitions.
5. **Process & Doze kill chain:** `kill -9` / force-stop / forced Doze on the hub and on one camera every 30 min; verify `GuardService` recovery and no ANR.
6. **Senior departure:** F5 leaves home Wi-Fi / sleeps → F3 takes command (and hotspot if active) → OnePlus 6 and ASUS follow F3 → F5 returns and either reclaims seniority per rank or stays in its assigned order without epoch flapping.
7. **Soak + light switches:** lights on/off and sudden night darkness (must not trigger false motion alerts); daily-driver F5 natural comings/goings; deferred event outbox flush after network restoration.

### Monitoring and exit criteria

- **On-device source of truth (PC not required 24/7):** every node writes `filesDir/events/diag.jsonl` (4 MiB + 4 MiB rotation: UTC + monotonic uptime + boot ID, role/epoch, sleep/wake, network transitions, hub transfers, camera HAL errors, mirrored `tech` Telegram messages, and synchronous crash breadcrumbs) plus `journal.jsonl` and `peer_health.json`. When a node leaves Wi-Fi, it keeps logging locally; we pull its bundle via `DiagnosticExporter` / `run-as` after it returns and align timelines by UTC + `mono_ms`.
- **Auxiliary PC collector:** `soak_monitor.py` (`run-as` reads `runtime_state.json` every 30 s without waking screens) + logcat crash/ANR scan + VPS `/api/status` (`epoch`, `bot_paused`, `device_count`) — best-effort only, never treated as proof of a node outage.
- **Bug-fix loop:** anomalies are diagnosed and fixed in batches during the 48 h window; the marathon clock keeps running.
- **Final clean verification (optional, 12–24 h):** if the active marathon surfaced bugs that were fixed near the end, run a shorter unattended confirmation window with zero interventions and zero crashes/ANRs/split-brains before tagging the release.

### Physical bench layout (front cameras, screen-up)

| Node | Physical placement | Power | Purpose |
|---|---|---|---|
| **POCO F3** (senior Android hub) | Lies flat on its back, screen up, using the **front camera** so the owner can read status and tap without moving the phone. (Back camera remains the default for new users; front/back selection persists per device.) | USB / wall charger; battery allowed to drain in scheduled drills. | Hub duties, HAL recovery, thermal watch, UI taps. |
| **ASUS tablet** (Android 7 camera) | Lies screen-up using the **front camera**; room lights turning on/off and sudden night darkness must not raise false motion alerts (`illumination_shift` covers uniform luma jumps). | Wall charger or laptop USB. | Android 7 WebView/camera stability, `/ping` + `NodeHealth` replication, light-switch rejection. |
| **OnePlus 6** (junior camera) | Lies screen-up using the **front camera**, within Wi-Fi coverage. | Connected to its original working wall charger (worn USB port); power can be unplugged manually for battery drills. Managed over **Wi-Fi ADB** (`192.168.31.105:42213`). | Non-USB node, OxygenOS background survival, Wi-Fi reconnection. |
| **POCO F5** (owner's daily phone) | Does **not** stay on the bench; carries on normal daily use. | Normal daily use; deliberately switches between **4G and Wi-Fi**. Wireless debugging on port `37777` (mDNS discovery via `connect-wireless.py`). | Senior-node departure over CGNAT/4G ↔ Wi-Fi, temporary hub takeover, handover on return. |
| **PC emulators + VPS** | Headless on the dev PC (API 24, 30, 33); VPS in Amsterdam. | Uninterrupted. | High-frequency chaos rounds, bot arbitration, epoch referee. |

### Bench operating rules

1. **After every `adb install -r`**, open the app once on the device (or reboot): Android puts reinstalled packages into a stopped state where manifest watchdog alarms do not fire.
2. **Do not siren at night**; test motion and tamper events with sound off or during agreed hours.
3. **Low battery is part of the test:** devices are not pre-charged; discharging to ≤20 %, sleeping, and waking at ≥35 % is expected behavior (verify via `soak_monitor.py` rather than pausing).
4. **Monitor passively** with `soak_monitor.py` (`run-as` reads `runtime_state.json` every 30 s without waking screens or WebView).
5. **Failure criteria:** any FATAL crash, ANR, split-brain hub lasting >3 min, bot double-polling (Telegram 409), failure to wake at ≥35 % charge, or loss of BLE-only control when Wi-Fi drops. During the 48 h marathon these trigger a fix and continue; the final clean run must have zero of them.

