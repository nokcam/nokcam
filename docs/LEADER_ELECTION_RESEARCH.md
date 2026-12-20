# Leader Election & Graceful Handover Research (for Block G11)

Date: 20.12.2026. Requested by the owner: study how non-camera distributed device-communication systems assign leadership, and whether nokcam's "most connected node is the hub; VPS stays primary when present" model aligns with proven designs.

## 1. How comparable systems choose a leader

| System | Leader model | Criteria & lessons for nokcam |
|---|---|---|
| **OpenThread / Thread Mesh** | Per-partition **Leader** + multiple **Border Routers** for internet backhaul. | Uses a **Leader Weight**: mains-powered nodes beat battery-powered ones, **border-router capability** and commissioning/stability raise priority. Matches the owner's rule: internet gateway + power stability first, raw novelty last. |
| **Zigbee** | Single **Coordinator** formed by the first node started. | Static coordinator (similar to pairing order). Rejected: a weak first-paired node or a tablet without internet stays coordinator even when a better node is available. |
| **Bluetooth Mesh / Meshtastic** | **No permanent coordinator.** Roles (relay/proxy/friend or flooding) are distributed. | Splitting functions works well, but nokcam still needs one registry writer and one Telegram bot poller to avoid double-polling (HTTP 409). We already split roles: VPS owns the bot when reachable; Android hub owns the LAN registry. |
| **Raft / etcd / ZooKeeper** | Majority quorum (3/5 nodes) elects a leader for a term. | Full Raft heartbeats are too chatty for 2–4 battery Android nodes behind CGNAT/Doze. However, Raft's **term fencing** (our `current_epoch`) and **Leadership Transfer** extension (a leader steps down *before* shutdown by transferring state to the most up-to-date follower) map directly to our needs. |
| **Tailscale Subnet Router HA** | Multiple routers advertise the same prefix; clients fail over when one drops. | Redundancy without consensus chatter; cryptographic node identity + fencing token prevents stale-node split-brain. |

## 2. Gap found in nokcam on 20.12 (owner's observation)

Currently, when an Android hub drains on battery or a weak cable, `GuardEngine.updateLowBatterySleep` waits until **≤20 %**, then abruptly stops the camera and releases the WakeLock. Reachable peers must wait out `HUB_SILENCE_TIMEOUT_MS` and bump the epoch through failover. **No proactive handover happens while the hub is still healthy and connected.**

We already have the transfer primitive: `GuardEngine.transferHubTo(ctx, targetDeviceId)` (`GuardEngine.kt:1171`) calls `/remote/become_hub` with `epoch + 1`, the peer directory, and the Telegram bot token/offset, then demotes the old hub to Camera.

## 3. Target design for G11

1. **Power-aware proactive handover:**
   - Trigger when an Android hub is on battery (or insufficient cable) at **≤35 %** (above the 20 % deep-sleep floor, leaving a safe margin to finish the transfer) **and** a reachable successor is healthier.
   - Execute `transferHubTo` to the best successor, notify the owner once (`tech` message), and continue local camera recording until 20 % sleep.
   - When the old hub later charges back (e.g. ≥80 %), it may reclaim command via the existing key-verified `resume_previous_hub` path (with dwell time so it does not flap).
2. **Automatic seniority ranking (when no manual override is set):**
   1. **Internet backhaul + perimeter connectivity** (can reach VPS/Telegram directly; number of reachable peers).
   2. **Radio link quality** (Wi-Fi RSSI / RTT / stability, hysteresis + minimum role dwell time).
   3. **Hardware capacity** (RAM, SoC class, thermal headroom).
   - Manual owner selection ("Сделать головным") always overrides the automatic score.
3. **Hotspot follows the surviving senior node (offline perimeter):**
   - If the current head node (e.g. F5 with 4G hosting the local AP) sleeps or leaves, the next senior surviving node (F3) takes over both coordination and AP hosting; OnePlus 6 and ASUS join it.
   - BLE (`BluetoothRelay.kt`) remains the zero-dialog fallback for signed guard/alarm state and AP credential delivery until Wi-Fi joins.

## Sources

- [OpenThread leader weight & border routers (MDPI)](https://www.mdpi.com/2624-831x/7/1/8)
- [Resilient Thread network with multiple border routers (OpenHAB)](https://community.openhab.org/t/how-to-build-a-redundant-and-resilient-thread-network-for-matter-with-openthread/168220)
- [Leader election overview: Raft, ZooKeeper, Bully (SystemCraft)](https://systemcraft.in/concepts/leader-election/)
- [PraSLE: leader election for resource-constrained IoT (Michigan Tech)](https://www.mtu.edu/cs/research/papers/pdfs/ebnenasir-tech-paper-prasle-april-2021.pdf)
- [State-aware edge migration & Raft leadership transfer (Politecnico di Torino)](https://webthesis.biblio.polito.it/26751/1/tesi.pdf)
- [Ermes: stateful edge platform with hysteresis handoffs (arXiv)](https://arxiv.org/html/2609.18924v1)
- [Tailscale subnet router overlapping-route failover](https://tailscale.com/docs/reference/troubleshooting/network-configuration/overlapping-subnet-route-failover)
- [Zigbee coordinator role (ST Wiki)](https://wiki.st.com/stm32mcu/wiki/Category:Getting_Started_with_STM32WB-WBA_and_Zigbee)
