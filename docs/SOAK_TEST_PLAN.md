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

## Stage 3 — Physical 24–48 h bench layout

Devices may stay in one room, but placement and power determine what the test actually proves:

| Node | Physical placement | Power | Purpose |
|---|---|---|---|
| **POCO F3** (senior Android hub) | Lies flat on its back, screen up, using the **front camera** so the owner can read status and tap without moving the phone. (Back camera remains the default for new users; front/back selection persists per device.) | Wall charger or laptop USB; no forced pre-charging. | Hub duties, HAL recovery, thermal watch, UI taps. |
| **ASUS tablet** (Android 7 camera) | Lies screen-up using the **front camera**; room lights turning on/off and sudden night darkness must not raise false motion alerts (`illumination_shift` covers uniform luma jumps). | Wall charger or laptop USB. | Android 7 WebView/camera stability, `/ping` + `NodeHealth` replication, light-switch rejection. |
| **OnePlus 6** (junior camera) | Lies screen-up using the **front camera**, within Wi-Fi coverage. | **Intentionally weak/insufficient charger** via charge-only USB cable (no data); managed over **Wi-Fi ADB**. Expected to drain under load, sleep at ≤20 %, recharge while asleep, and wake at ≥35 %. | Real weak-power sleep/wake cycles, OxygenOS background survival. |
| **POCO F5** (owner's daily phone) | Does **not** stay on the bench; carries on normal daily use. | Normal daily use; deliberately switches between **4G and Wi-Fi**. | Senior-node departure over CGNAT/4G ↔ Wi-Fi, temporary hub takeover, handover on return. |
| **PC emulators + VPS** | Headless on the dev PC; VPS in Amsterdam. | Uninterrupted. | High-frequency chaos rounds, bot arbitration, epoch referee. |

### Bench operating rules

1. **After every `adb install -r`**, open the app once on the device (or reboot): Android puts reinstalled packages into a stopped state where manifest watchdog alarms do not fire.
2. **Do not siren at night**; test motion and tamper events with sound off or during agreed hours.
3. **Low battery is part of the test:** devices are not pre-charged; discharging to ≤20 %, sleeping, and waking at ≥35 % on a weak charger is expected behavior (verify via `soak_monitor.py` rather than pausing).
4. **Monitor passively** with `soak_monitor.py` (`run-as` reads `runtime_state.json` every 30 s without waking screens or WebView).
5. **Failure criteria (reset the 24–48 h counter):** any FATAL crash, ANR, split-brain hub lasting >3 min, bot double-polling (Telegram 409), or a node failing to wake at ≥35 % charge.
