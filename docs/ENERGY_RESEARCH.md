# Research: nokcam energy efficiency without sacrificing security reliability

Date: 17.12.2026 (expanded version with analysis of GitHub issues, `iroh 1.7.0` source code, and open-source cameras).
Core principle: **battery savings must never miss motion, delay an alarm, or drop the P2P connection while the system is armed.**

## 1. What is already done (B13 steps 1–4)

- Preview is disabled on secondary tabs, in the background, and when the screen is off (`974d916`, `f7d4031`, `34d5fde`).
- The `Preview` viewfinder is unbound from the camera when the screen turns off, without restarting the detector or recording (`d4e3aa4`).
- The JS bridge is not polled in the background (`document.hidden`), and the main-state JSON is cached (`5f2a55b`).
- **Result on POCO F3:** the `camera.provider` HAL dropped from **89% to 8% CPU**, `cameraserver` from **17% to 0.5%**, and app RSS from **213 MB to 157 MB**.

## 2. Real power profile on our test bench

### POCO F5 (Android 15, HyperOS 2, 4G life:), `dumpsys batterystats` over ~37 minutes

| Consumer | Energy share (arbitrary units) | Activity | Conclusion |
|---|---|---|---|
| **Cellular modem** (`mobile_radio`) | **35.1** | 36 min 52 s, **32,178 packets** (~14.5 packets/s) | Main consumer. The modem barely sleeps. |
| **Camera module** (`camera`) | **30.3** | 3 min 28 s | Sensor and ISP run at 30 FPS even with no motion. |
| **App CPU** (`cpu`) | **4.67** | 2 min 48 s | After steps 1–4, no longer the main power drain. |
| **Video encoder** (`video`) | **1.86** | 3 min 11 s | Hardware H.264 ring buffer runs 24/7. |

## 3. Findings from GitHub and source code (real-world cases)

### 3.1. P2P `iroh` — why the modem burns power even at idle (our version: `iroh 1.7.0`)

We reviewed issues in `n0-computer/iroh` and the `iroh-1.7.0` sources in the local Cargo cache. Our measurements (~14.5 packets/s) match open library issues exactly:

1. **5-second heartbeat per P2P path — [issue #4651](https://github.com/n0-computer/iroh/issues/4651).**
   - *Case:* an Android P2P sync app developer measured two idle connections over an hour: **~5,200 outgoing + ~5,000 incoming packets, 1.4 MB of traffic, Wi-Fi radio active ~10 minutes per hour**. Almost all of the battery drain went to the radio.
   - *In our code:* `iroh-1.7.0/src/socket.rs:109` sets `HEARTBEAT_INTERVAL = 5 s`, and `endpoint/quic.rs:518-526` hard-clamps `default_path_keep_alive_interval` to a maximum of 5 s. In 1.7.0, it cannot be increased through the public API.

2. **Relay ping every 15 seconds — [issue #4590](https://github.com/n0-computer/iroh/issues/4590).**
   - *Case:* the TCP connection to an n0 relay is pinged by the client every 15 s (`socket/transports/relay/actor.rs:75: PING_INTERVAL = 15 s`). That is ~60 MB per month just at idle. Maintainer `flub` agrees that 15 s is too frequent, but warns that manually setting the interval is risky: too rare a ping will kill the NAT mapping on strict routers.

3. **Periodic QAD net report every 20–26 s + redundant QUIC handshake — [issue #4589](https://github.com/n0-computer/iroh/issues/4589) and [PR #4524](https://github.com/n0-computer/iroh/pull/4524).**
   - *Case:* even with zero open P2P connections, `iroh` runs a QAD measurement (UDP to the relay + portmapper) every 20–26 s. In `iroh-1.7.0/src/net_report.rs:858`, `Watchable::new(None)` causes every measurement to open a **new QUIC connection with a full handshake** to each relay. Measurements in #4589 show ~75 KB/min outgoing and ~105 KB/min incoming (~4–5 MB/hour); a 2-line fix cuts this to ~7 KB/min. The latest release, `v1.7.0` (10.12.2026), does not yet include this fix.

4. **Mobile CGNAT drops the direct path every 50–75 s — [issue #4424](https://github.com/n0-computer/iroh/issues/4424).**
   - *Case:* on cellular connections with CGNAT (like life:), the carrier may reset the UDP mapping every 50–75 s. If keep-alive is made too rare, the direct F5 ↔ F3 P2P channel will silently die and fall back to the slow relay. **That is why `iroh` timeouts must not be tuned blindly — doing so directly risks connectivity.**

### 3.2. Motion detection and recording: Frigate's architecture and Haven's experience

- **[Frigate](https://github.com/blakeblackshear/frigate) (open-source NVR):** classic stream separation — a low-rate `detect` stream (5 FPS by default) for motion/object analysis and a full-rate `record` stream for recording. At idle, the detector does not push 30 FPS through the CPU. For us, this confirms that frame skipping in `ImageAnalysis` is safe: the ring video buffer is written by hardware and does not depend on how many frames the detector inspects.
- **[Haven (Guardian Project)](https://github.com/guardianproject/haven):**
  - [Issue #346](https://github.com/guardianproject/haven/issues/346): the app kept the screen on during guard — users had to press the power button, shifting the camera and causing a false alarm. In nokcam, the screen turns off on its own without disturbing the camera — this is already solved properly.
  - [Issue #383](https://github.com/guardianproject/haven/issues/383): on a low-end Samsung Galaxy J1 mini, the motion detector on the full video stream could not keep up. Lesson for us: on old devices (2 GB RAM), we must not run heavy processing on every frame.

### 3.3. Commercial experience from AlfredCamera

According to [AlfredCamera's official support guide](https://support.alfred.camera/hc/en-us/articles/360039653532-Tips-for-optimizing-AlfredCamera-s-performance), overheating and rapid battery drain on old phones are widespread complaints. They recommend removing the case, lowering resolution / reducing false alarms, and disabling Android battery optimization. However, disabling battery optimization only stops the OS from killing the process — it does not reduce the app's own power consumption. We go further: we reduce actual hardware work.

### 3.4. Telegram: long polling instead of short polling

- At the time of research, `core/src/telegram/mod.rs:368` used `getUpdates` with `"timeout": 0` every 2 s — 30 requests per minute.
- Per the [Telegram Bot API docs](https://core.telegram.org/bots/api#getupdates) and [long polling guides](https://botservice.biz/en/telegram-bot-api/long-polling), `timeout=20` adds no latency: the server responds immediately when an event arrives, and at idle holds the connection open for up to 20 s. The HTTP client timeout must exceed `timeout` (e.g., 30 s).

## 4. Target matrix by device class

| Device class | Examples | Main constraints | Strategy | Standby guard target |
|---|---|---|---|---|
| **Low-end / old** | ASUS Z301MFL (Android 7, 2 GB), 2016–2019 phones | Low RAM → GC; weak ISP/encoder; slow eMMC | Minimal allocations and frame copies; 5 FPS detector; 10–15 FPS SD buffer; release locks when unarmed | CPU ≤ 10% of a core; no OOM; ≤ 5%/hour |
| **Mid-range** | POCO F3 (SD 870, 8 GB) | Power-hungry CamX HAL with active `Preview`; 4G modem | Unbind `Preview` (done: HAL 89%→8%); long polling; 5 FPS frame skipping | CPU ≤ 8–10% of a core; heating ≤ +3 °C; ≤ 3–4%/hour |
| **New flagships** | POCO F5+ (Android 14–16, Wi-Fi 6E/7) | Aggressive Doze/FGS; heating at 1080p30; modem drain on weak signal | Hardware pipelines; adaptive FPS via `Camera2Interop`; precise alarms via `allow-listed` | CPU ≤ 5–6% of a core; ≤ 2%/hour |

## 5. Rollout plan and security/connectivity guarantees

| Step | Change | Effect | Why security and connectivity do not suffer |
|---|---|---|---|
| **B13-E1** ✅ | Telegram long polling (`timeout: 15`, dedicated `tgExecutor` thread) — `cc19e49` | 7.5× fewer bot requests; commands arrive instantly | Alerts are sent in parallel on `ioExecutor` and do not wait for polling |
| **B13-E2** | Leave untouched on paired nodes: `PARTIAL_WAKE_LOCK` and `iroh` timeouts are kept for reliable remote arming from Telegram over P2P | Connection reliability matters more than lock savings | Confirmed by the owner as a hard requirement |
| **B13-E3** ✅ | Frame skipping down to 10 FPS in `ImageAnalysis` at idle — `3a63fbd` (app CPU on F3 dropped to **3.3%**) | −75% detector CPU at idle | Rate immediately returns to full on motion or preview; ring buffer is written by hardware |
| **B13-E4** ✅ | Read battery every 15 s instead of every 2 s — `8326f48` | Less Binder IPC in `system_server` | Battery indicator and 22% low-battery protection work as before |
| **B13-E5** | Upgrade `iroh` to a version with [PR #4524](https://github.com/n0-computer/iroh/pull/4524) (QAD report cache) | Removes the redundant QUIC handshake every 20–26 s | Heartbeat/keep-alive timeouts are **not changed** |
| **B13-E6** | Experiment with `AE_TARGET_FPS_RANGE [10, 15]` / single-pass NV21 rotation | Further reduction in sensor heat and GC | Only if needed after the battery-only hour test |

## 6. Success criteria

- **Low-end devices (Android 7, 2 GB):** no OOM, detector CPU ≤ 10% of a core.
- **POCO F3:** in clean standby guard, app CPU ≤ 8–10% of a core, heating ≤ +3 °C over an hour on battery.
- **POCO F5+:** CPU ≤ 5–6% of a core, no noticeable heating.
- **Connectivity:** zero lost Telegram commands, command latency < 1 s; direct P2P over 4G CGNAT at least as stable as before.

**One-hour POCO F3 run summary (19.12.2026, 16:53–17:53, details in `PERMISSIONS.md`):** battery 98 → 93%, actual coulomb-counter drain **119 mAh (~0.50 Wh, average power ~0.48 W)**, temperature 31.7 → 26.0 °C (no heating — the device cooled by 5.7 °C), average app CPU 10.5% of one core by instantaneous samples / 12.6% by CPU-time delta (~1.6% of 8 cores), VmRSS 145 → 89 MB, process alive all 60 minutes, zero crashes. Per `batterystats`, 12.7 of the 13.8 mAh on the nokcam UID came from holding a `PARTIAL_WAKE_LOCK`. At 22% while unplugged, deep sleep kicks in with wake-up on `ACTION_POWER_CONNECTED` — the battery never drains to 0%. B13-E6 (`AE_TARGET_FPS_RANGE`) is not needed: there is no overheating.

## Sources

- [iroh #4651 — 5 s per-path keep-alive and Android battery drain](https://github.com/n0-computer/iroh/issues/4651)
- [iroh #4589 — periodic QAD net_report at idle](https://github.com/n0-computer/iroh/issues/4589)
- [iroh PR #4524 — caching the initial QAD report](https://github.com/n0-computer/iroh/pull/4524)
- [iroh #4590 — configuring the relay ping interval](https://github.com/n0-computer/iroh/issues/4590)
- [iroh #4424 — direct path drops behind CGNAT every 50–75 s](https://github.com/n0-computer/iroh/issues/4424)
- [Frigate #7000 — CPU load during active motion](https://github.com/blakeblackshear/frigate/issues/7000)
- [Haven #346 — blocking screen off](https://github.com/guardianproject/haven/issues/346) and [Haven #383 — detector on a low-end Galaxy J1 mini](https://github.com/guardianproject/haven/issues/383)
- [AlfredCamera — performance and overheating tips](https://support.alfred.camera/hc/en-us/articles/360039653532-Tips-for-optimizing-AlfredCamera-s-performance)
- [Telegram Bot API — getUpdates](https://core.telegram.org/bots/api#getupdates) and [Long polling guide](https://botservice.biz/en/telegram-bot-api/long-polling)
- [Energy Characterization and Optimization of Image Sensing (MobiSys 2013)](https://www.yecl.org/publications/likamwa2013mobisys1.pdf)
