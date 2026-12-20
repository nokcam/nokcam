# Offline Perimeter Coordination Without a Router (Wi-Fi Hotspot Fallback)

Research note (20.12.2026) on surviving a router/power outage with or without a 4G SIM.

## Physical boundary

- If no node on the site has an internet uplink (WAN or 4G), **no data can leave the site** during the outage (no Telegram pushes or VPS sync). This is a hard physical constraint, not a software gap.
- What local coordination *can* preserve: single-hub election and epoch fencing, guard/disarm sync, cross-camera emergency recording cascade, local event/clip storage, and deferred upload once connectivity returns.
- If one node *has* 4G, it can act as the perimeter's uplink: other cameras send signed events/snapshots to it over the local emergency AP, and it forwards them to Telegram/VPS (without tethering heavy video streams unless requested).

## Existing nokcam building blocks

- `PerimeterManager.kt`: watches `TRANSPORT_WIFI + NET_CAPABILITY_INTERNET`; after 10 min of router loss while armed, asks the first live node in `successor_order` to start `HotspotManager`.
- `HotspotManager.kt`: starts a local-only AP (`startLocalOnlyHotspot` on API 26+, reflective `setWifiApEnabled` on API 24–25) and joins peers via `WifiNetworkSpecifier` (API 29+) or `addNetwork`/`enableNetwork` (API 24–28). `bindLocalSocket` binds local traffic to the AP network without hijacking the mobile route.
- `BluetoothRelay.kt`: GMS-free BLE GATT relay for signed alarm packets, snapshots and hotspot credentials when Wi-Fi is unavailable.

## Android version matrix and pitfalls

| Android version | Hosting an emergency AP | Joining peers to the AP | Key restrictions |
|---|---|---|---|
| **7.0–7.1 (API 24–25)** (ASUS) | Hidden `setWifiApEnabled` via reflection | Silent via `addNetwork` / `enableNetwork` | Requires one-time `WRITE_SETTINGS` grant; some OEM kernels block SoftAP or kill it on screen-off. |
| **8.0–9 (API 26–28)** | `startLocalOnlyHotspot()` — no dialog, no root | Silent via `addNetwork` / `enableNetwork` | Requires `ACCESS_FINE_LOCATION` **and** system-wide Location Services (GPS) ON. SSID/password are randomized by the OS and shared over BLE. **Most reliable fully automatic range.** |
| **10–12L (API 29–32)** (OnePlus 6) | `startLocalOnlyHotspot()` (Location ON) | **System approval dialog** on first `WifiNetworkSpecifier` connect | `addNetwork` is blocked for third-party apps. An unattended camera cannot tap the dialog. `WifiNetworkSuggestion` needs a one-time notification opt-in and Android may still deprioritize an AP with no internet. |
| **13–16 (API 33+)** (POCO F3/F5) | `NEARBY_WIFI_DEVICES` instead of location for AP | Same dialog restriction for new networks | OEM skins (HyperOS/MIUI, Samsung) restrict background hotspot start and background camera FGS; STA+AP concurrency depends on chipset (`isStaApConcurrencySupported`, API 30+). |

## Gap in the current code

- `PerimeterManager` starts hosting after 10 min, but on **Android 10+** the other cameras will see a system confirmation dialog instead of silently reconnecting.
- When the router disappears, the old `hub_ip` becomes unreachable; joining cameras must switch discovery to the new hotspot gateway (usually `192.168.43.1`) or mDNS/NSD on the AP subnet, then restore the normal router profile when WAN returns.

## Recommended strategy

1. **BLE relay as the zero-dialog safety net** on Android 10+ (already implemented): signed alarm/heartbeat packets and guard state flow over BLE even if Wi-Fi cannot auto-join.
2. **Pre-approve / pre-provision the emergency network during onboarding** while the user is present with the phone, so subsequent reconnects on Android 10+ do not require an unattended tap.
3. **Use SoftAP immediately on Android 8–9** and for high-bandwidth sync (clips, snapshots, local live view) on newer devices once the network is approved.
4. **4G-equipped hub as perimeter uplink:** if the host has a SIM, route its own outbound traffic via 4G while serving local HTTP on the emergency AP; resync with the router when WAN recovers.

## Hotspot follows seniority (owner requirement, 20.12)

- The emergency hotspot must always be hosted by the **current senior surviving node** in `successor_order`, not started independently by every device.
- Example (F5 → F3 → OnePlus 6 → ASUS): while F5 has 4G and stays awake, F5 can host the AP and forward alerts. If F5 sleeps or leaves, **F3** takes over the hub role and brings up the AP; OnePlus 6 and ASUS must follow F3.
- **BLE carries control + AP credentials:** even if a peer (e.g. OnePlus 6 on Android 11) hits the system `WifiNetworkSpecifier` approval dialog, it still receives signed guard/alarm state and the new hub's AP credentials over BLE until Wi-Fi joins.
- **Dual-channel split (control plane vs data plane):**
  - **BLE (preferred for control/service when available):** heartbeats, guard arm/disarm, epoch fencing, alarm signals, and hotspot credentials — low power, no dialogs.
  - **Wi-Fi hotspot (for media/data):** snapshots, event clips, ring-buffer sync, and local live view.
  - **Fallback:** if BLE is unavailable or blocked, control messages fall back to the local Wi-Fi link; if Wi-Fi cannot join (dialog or OEM block), BLE alone keeps the perimeter coordinated until connectivity returns.
- When the senior node returns or WAN recovers, local state merges via the existing epoch-fenced handover (`docs/LEADER_ELECTION_RESEARCH.md`).
