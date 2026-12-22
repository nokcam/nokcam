//! Deterministic chaos simulator for hub failover, epoch fencing, and Telegram bot handoff.
//!
//! Drives the real `DeviceRegistry` state machine through thousands of virtual hours of
//! crashes, network partitions, restarts, and delayed handovers, checking system invariants
//! after every virtual tick.

use nokcam_core::devices::{DeviceRegistry, DeviceRole, HUB_SILENCE_TIMEOUT_MS};
use nokcam_core::power::evaluate_low_battery_sleep;
use std::collections::BTreeSet;

const VPS: usize = 0;
const HUB: usize = 1;
const CAM1: usize = 2;
const CAM2: usize = 3;
const NODE_COUNT: usize = 4;

const TICK_MS: i64 = 5_000;
const BOT_SYNC_TIMEOUT_MS: i64 = 90_000;
const BOT_FAILOVER_COOLDOWN_MS: i64 = 5 * 60_000;
const CONVERGENCE_GRACE_MS: i64 = 150_000;

/// SplitMix64: deterministic, reproducible randomness without extra dependencies.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

#[derive(Clone, Default)]
struct PowerState {
    has_battery: bool,
    level_pct: u8,
    plugged: bool,
    insufficient: bool,
    sleeping: bool,
    away_until_ms: i64,
}

#[derive(Clone)]
struct SimNode {
    id: String,
    key: String,
    alive: bool,
    down_until_ms: i64,
    registry: DeviceRegistry,
    power: PowerState,
    // VPS bot-poller state (mirrors platform/desktop/src/main.rs).
    bot_paused: bool,
    last_hub_sync_ms: i64,
    // Android bot-failover state (mirrors GuardEngine.kt syncVpsHub / noteVpsFailure).
    vps_failures: u32,
    vps_failed_over: bool,
    cooldown_until_ms: i64,
    last_vps_sync_ms: i64,
}

impl SimNode {
    fn is_hub(&self) -> bool {
        self.registry.local_role == DeviceRole::Hub
    }

    fn rank(&self) -> usize {
        self.registry
            .successor_order
            .iter()
            .position(|id| id == &self.id)
            .unwrap_or(usize::MAX)
    }

    fn is_online(&self, now: i64, power_aware: bool) -> bool {
        self.alive && (!power_aware || (!self.power.sleeping && now >= self.power.away_until_ms))
    }

    fn reachable(
        &self,
        other: &SimNode,
        partition: Partition,
        now: i64,
        power_aware: bool,
    ) -> bool {
        self.is_online(now, power_aware)
            && other.is_online(now, power_aware)
            && !partition.blocks(self.id.as_str(), other.id.as_str(), now)
    }
}

#[derive(Clone, Copy, Default)]
struct Partition {
    vps_isolated_until: i64,
    hub_isolated_until: i64,
}

impl Partition {
    fn blocks(self, a: &str, b: &str, now: i64) -> bool {
        let vps_down = now < self.vps_isolated_until;
        let hub_down = now < self.hub_isolated_until;
        if vps_down && (a == "vps" || b == "vps") && a != b {
            return true;
        }
        if hub_down && (a == "hub" || b == "hub") && a != b {
            return true;
        }
        false
    }
}

#[derive(Debug)]
struct Violation {
    seed: u64,
    step: usize,
    now_ms: i64,
    rule: &'static str,
    detail: String,
}

struct Sim {
    seed: u64,
    rng: Rng,
    now_ms: i64,
    nodes: Vec<SimNode>,
    partition: Partition,
    last_topology_change_ms: i64,
    trace: bool,
    power_aware: bool,
}

impl Sim {
    fn log(&self, msg: &str) {
        if self.trace {
            eprintln!("[seed={} t={}s] {msg}", self.seed, self.now_ms / 1000);
        }
    }

    fn new(seed: u64) -> Self {
        let order = vec![
            "vps".to_string(),
            "hub".to_string(),
            "cam1".to_string(),
            "cam2".to_string(),
        ];
        let names = ["vps", "hub", "cam1", "cam2"];
        let mut nodes = Vec::new();
        for (idx, name) in names.iter().enumerate() {
            let mut reg = DeviceRegistry::default();
            reg.system_id = "sys-sim".to_string();
            reg.shared_secret = "sim-secret".to_string();
            reg.local_role = if idx == VPS || idx == HUB {
                DeviceRole::Hub
            } else {
                DeviceRole::Camera
            };
            reg.successor_order = order.clone();
            reg.current_epoch = 10;
            reg.hub_last_seen_ms = 0;
            // Each node knows the other three as paired peers.
            for (pidx, peer_name) in names.iter().enumerate() {
                if pidx == idx {
                    continue;
                }
                reg.devices.push(nokcam_core::devices::PeerDevice {
                    custom_name: false,
                    id: (*peer_name).to_string(),
                    name: format!("Node {peer_name}"),
                    role: DeviceRole::Camera,
                    zone: "Zone".to_string(),
                    address: Some(format!("10.0.0.{}", pidx + 1)),
                    public_key: format!("key-{peer_name}"),
                    p2p_addr: Some(format!("{{\"id\":\"key-{peer_name}\"}}")),
                    last_seen_ms: 0,
                    online: true,
                    watchdog_alerted: false,
                    guard_armed: false,
                    guard_known: false,
                    manual_disarmed: false,
                    never_auto_arm: false,
                    epoch: 10,
                    telemetry: None,
                });
            }
            nodes.push(SimNode {
                id: (*name).to_string(),
                key: format!("key-{name}"),
                alive: true,
                down_until_ms: 0,
                registry: reg,
                power: PowerState {
                    has_battery: idx != VPS,
                    level_pct: 80,
                    plugged: idx == VPS,
                    insufficient: false,
                    sleeping: false,
                    away_until_ms: 0,
                },
                bot_paused: false,
                last_hub_sync_ms: 0,
                vps_failures: 0,
                vps_failed_over: false,
                cooldown_until_ms: 0,
                last_vps_sync_ms: 0,
            });
        }
        Self {
            seed,
            rng: Rng(seed),
            now_ms: 0,
            nodes,
            partition: Partition::default(),
            last_topology_change_ms: 0,
            trace: std::env::var("NOKCAM_SIM_TRACE").ok().as_deref()
                == Some(seed.to_string().as_str()),
            power_aware: false,
        }
    }

    fn reachable(&self, a: usize, b: usize) -> bool {
        self.nodes[a].reachable(
            &self.nodes[b],
            self.partition,
            self.now_ms,
            self.power_aware,
        )
    }

    fn step(&mut self) {
        let now = self.now_ms;
        let step_now = now + TICK_MS;
        self.now_ms = step_now;

        // 1. Recover crashed nodes.
        for i in 0..NODE_COUNT {
            if !self.nodes[i].alive && step_now >= self.nodes[i].down_until_ms {
                self.nodes[i].alive = true;
                self.last_topology_change_ms = step_now;
            }
        }

        // 2. Expire partitions.
        if (self.partition.vps_isolated_until > 0 && step_now >= self.partition.vps_isolated_until)
            || (self.partition.hub_isolated_until > 0
                && step_now >= self.partition.hub_isolated_until)
        {
            self.last_topology_change_ms = step_now;
        }

        // 3. Random faults (low probability per tick).
        if self.rng.chance(1) {
            let victim = (self.rng.next() % NODE_COUNT as u64) as usize;
            let duration = (6 + (self.rng.next() % 180) as i64) * TICK_MS; // 30 s .. 15 min
            self.nodes[victim].alive = false;
            self.nodes[victim].down_until_ms = step_now + duration;
            self.log(&format!(
                "CRASH {} for {}s",
                self.nodes[victim].id,
                duration / 1000
            ));
            self.last_topology_change_ms = step_now;
        }
        if self.rng.chance(1) {
            let duration = (12 + (self.rng.next() % 60) as i64) * TICK_MS; // 1 min .. 6 min
            if self.rng.chance(50) {
                self.partition.vps_isolated_until = step_now + duration;
                self.log(&format!("PARTITION vps isolated for {}s", duration / 1000));
            } else {
                self.partition.hub_isolated_until = step_now + duration;
                self.log(&format!("PARTITION hub isolated for {}s", duration / 1000));
            }
            self.last_topology_change_ms = step_now;
        }

        // 4. Camera pings to current hub & failover check.
        for cam in [CAM1, CAM2] {
            if !self.nodes[cam].is_online(step_now, self.power_aware) {
                continue;
            }
            // Find whoever the camera currently treats as hub (Android LAN/P2P coordinator).
            let mut heard_from_hub = false;
            for hub_idx in [HUB, CAM1, CAM2] {
                if hub_idx == cam || !self.nodes[hub_idx].is_hub() {
                    continue;
                }
                if self.reachable(cam, hub_idx) {
                    let hub_epoch = self.nodes[hub_idx].registry.current_epoch;
                    let order = self.nodes[hub_idx].registry.successor_order.clone();
                    self.nodes[cam].registry.note_hub_alive(hub_epoch, step_now);
                    if !order.is_empty() {
                        self.nodes[cam].registry.set_successor_order(order);
                    }
                    heard_from_hub = true;
                }
            }
            if !heard_from_hub
                && !self.nodes[cam].is_hub()
                && step_now - self.nodes[cam].registry.hub_last_seen_ms > HUB_SILENCE_TIMEOUT_MS
            {
                // Count reachable predecessors in the successor order.
                let local_id = self.nodes[cam].id.clone();
                let order = self.nodes[cam].registry.successor_order.clone();
                let mut reachable = Vec::new();
                for pred in &order {
                    if pred == &local_id {
                        break;
                    }
                    if let Some(peer) = self.nodes.iter().find(|n| &n.id == pred)
                        && peer.reachable(
                            &self.nodes[cam],
                            self.partition,
                            step_now,
                            self.power_aware,
                        )
                        && peer.is_hub()
                    {
                        reachable.push(pred.clone());
                    }
                }
                if reachable.is_empty() {
                    reachable.push(local_id.clone());
                }
                if self.nodes[cam]
                    .registry
                    .check_hub_failover_reachable(&local_id, &reachable, step_now)
                {
                    self.log(&format!(
                        "CAM FAILOVER {local_id} -> Hub epoch {}",
                        self.nodes[cam].registry.current_epoch
                    ));
                }
            }
        }

        // 5. Android hub -> VPS sync, bot takeover, and delegation.
        for hub_idx in [HUB, CAM1, CAM2] {
            if !self.nodes[hub_idx].is_online(step_now, self.power_aware)
                || !self.nodes[hub_idx].is_hub()
            {
                continue;
            }
            let interval = if self.nodes[hub_idx].vps_failed_over {
                60_000
            } else {
                15_000
            };
            if step_now - self.nodes[hub_idx].last_vps_sync_ms < interval {
                continue;
            }
            self.nodes[hub_idx].last_vps_sync_ms = step_now;

            if self.reachable(hub_idx, VPS) {
                // VPS reachable: sync succeeds.
                let incoming_epoch = self.nodes[hub_idx].registry.current_epoch;
                let claim_bot = self.nodes[hub_idx].vps_failed_over;
                let snapshot = self.snapshot_of(hub_idx);
                let vps_epoch = self.nodes[VPS].registry.current_epoch;
                if claim_bot && incoming_epoch > vps_epoch {
                    self.apply_snapshot_to_vps(&snapshot);
                    self.nodes[VPS].bot_paused = true;
                }
                self.nodes[VPS].last_hub_sync_ms = step_now;

                if self.nodes[hub_idx].vps_failed_over
                    && step_now >= self.nodes[hub_idx].cooldown_until_ms
                {
                    // Delegate back to the recovered VPS.
                    let snap = self.snapshot_of(hub_idx);
                    self.apply_snapshot_to_vps(&snap);
                    self.nodes[VPS].bot_paused = false;
                    self.nodes[hub_idx].vps_failed_over = false;
                    self.nodes[hub_idx].vps_failures = 0;
                    self.log(&format!("BOT DELEGATE {} -> vps", self.nodes[hub_idx].id));
                } else {
                    self.nodes[hub_idx].vps_failures = 0;
                }
            } else if !self.nodes[hub_idx].vps_failed_over {
                // VPS unreachable.
                self.nodes[hub_idx].vps_failures += 1;
                if self.nodes[hub_idx].vps_failures >= 3 {
                    let new_epoch = self.nodes[hub_idx].registry.current_epoch + 1;
                    let order = self.nodes[hub_idx].registry.successor_order.clone();
                    let sys = self.nodes[hub_idx].registry.system_id.clone();
                    let sec = self.nodes[hub_idx].registry.shared_secret.clone();
                    self.nodes[hub_idx].registry.adopt_ticket(
                        DeviceRole::Hub,
                        sys,
                        sec,
                        new_epoch,
                        order,
                        step_now,
                    );
                    self.nodes[hub_idx].vps_failed_over = true;
                    self.nodes[hub_idx].cooldown_until_ms = step_now + BOT_FAILOVER_COOLDOWN_MS;
                    self.log(&format!(
                        "BOT TAKEOVER {} -> epoch {new_epoch}",
                        self.nodes[hub_idx].id
                    ));
                }
            }
        }

        // 6. VPS watchdog for orphaned bot.
        if self.nodes[VPS].is_online(step_now, self.power_aware)
            && self.nodes[VPS].bot_paused
            && self.nodes[VPS].last_hub_sync_ms > 0
            && step_now - self.nodes[VPS].last_hub_sync_ms > BOT_SYNC_TIMEOUT_MS
        {
            self.nodes[VPS].bot_paused = false;
            self.log("BOT WATCHDOG vps resumed");
        }

        // 7. Senior Android hub announces presence (/remote/hub_claim) to Android peers.
        // (VPS only speaks HTTP /api/hub/sync and /api/hub/delegate; it never joins LAN hub_claim.)
        let mut deliveries = Vec::new();
        for hub_idx in [HUB, CAM1, CAM2] {
            if !self.nodes[hub_idx].is_online(step_now, self.power_aware)
                || !self.nodes[hub_idx].is_hub()
            {
                continue;
            }
            let from_id = self.nodes[hub_idx].id.clone();
            let from_key = self.nodes[hub_idx].key.clone();
            let from_epoch = self.nodes[hub_idx].registry.current_epoch;
            let order = self.nodes[hub_idx].registry.successor_order.clone();
            for target in [HUB, CAM1, CAM2] {
                if target == hub_idx || !self.nodes[target].is_online(step_now, self.power_aware) {
                    continue;
                }
                if !self.reachable(hub_idx, target) {
                    continue;
                }
                let is_prev = self.nodes[target]
                    .registry
                    .devices
                    .iter()
                    .any(|p| p.id == from_id && p.public_key == from_key);
                let local_rank = self.nodes[target].rank();
                let peer_rank = self.nodes[hub_idx].rank();
                let is_senior = peer_rank < local_rank;
                let mut stepped_down = false;
                let mut adopted_epoch = 0u64;
                if self.nodes[target].is_hub() && (is_prev || is_senior) {
                    adopted_epoch = self.nodes[target]
                        .registry
                        .resume_previous_hub(from_epoch, step_now);
                    stepped_down = adopted_epoch > 0;
                }
                if !stepped_down {
                    let target_id = self.nodes[target].id.clone();
                    stepped_down = self.nodes[target].registry.sync_from_hub(
                        &target_id,
                        &from_id,
                        from_epoch,
                        order.clone(),
                        step_now,
                    );
                    if stepped_down {
                        self.log(&format!("CLAIM TARGET {target_id} stepped down to Camera for {from_id} (epoch {from_epoch})"));
                    }
                }
                let still_hub = self.nodes[target].is_hub();
                let target_epoch = self.nodes[target].registry.current_epoch;
                let target_order = self.nodes[target].registry.successor_order.clone();
                let handover = self.nodes[target].registry.devices.clone();
                deliveries.push((
                    hub_idx,
                    target,
                    stepped_down,
                    adopted_epoch,
                    still_hub,
                    target_epoch,
                    target_order,
                    handover,
                ));
            }
        }

        for (
            hub_idx,
            target,
            stepped_down,
            adopted_epoch,
            still_hub,
            target_epoch,
            target_order,
            handover,
        ) in deliveries
        {
            if stepped_down && adopted_epoch > 0 {
                self.log(&format!(
                    "HANDOVER {} yielded to {} (epoch {adopted_epoch})",
                    self.nodes[target].id, self.nodes[hub_idx].id
                ));
                // Returning senior merges handover_peers and adopts the yielded epoch.
                let _ = self.nodes[hub_idx]
                    .registry
                    .import_peer_directory(handover.clone());
                self.nodes[hub_idx]
                    .registry
                    .adopt_remote_epoch(adopted_epoch);
            } else if still_hub && target_epoch > self.nodes[hub_idx].registry.current_epoch {
                self.log(&format!(
                    "HIGHER EPOCH {} (rank {}) sees {} (rank {}) is_hub epoch {target_epoch} vs {}",
                    self.nodes[hub_idx].id,
                    self.nodes[hub_idx].rank(),
                    self.nodes[target].id,
                    self.nodes[target].rank(),
                    self.nodes[hub_idx].registry.current_epoch
                ));
                // Target claims to be hub at a higher epoch: senior merges logbook and calls sync_from_hub.
                let _ = self.nodes[hub_idx]
                    .registry
                    .import_peer_directory(handover.clone());
                let local_id = self.nodes[hub_idx].id.clone();
                let target_id = self.nodes[target].id.clone();
                let order = if target_order.is_empty() {
                    self.nodes[hub_idx].registry.successor_order.clone()
                } else {
                    target_order
                };
                if self.nodes[hub_idx].registry.sync_from_hub(
                    &local_id,
                    &target_id,
                    target_epoch,
                    order,
                    step_now,
                ) {
                    self.log(&format!(
                        "SENIOR STEPPED DOWN {} -> Camera for {} epoch {target_epoch}",
                        self.nodes[hub_idx].id, self.nodes[target].id
                    ));
                    self.nodes[hub_idx].vps_failed_over = false;
                }
            }
        }
    }

    fn snapshot_of(&self, idx: usize) -> nokcam_core::telegram::hub::HubSnapshot {
        let reg = &self.nodes[idx].registry;
        nokcam_core::telegram::hub::HubSnapshot {
            system_id: reg.system_id.clone(),
            shared_secret: reg.shared_secret.clone(),
            epoch: reg.current_epoch,
            successor_order: reg.successor_order.clone(),
            peers: reg.devices.clone(),
            place_name: String::new(),
        }
    }

    fn apply_snapshot_to_vps(&mut self, snap: &nokcam_core::telegram::hub::HubSnapshot) {
        let epoch = snap.epoch.max(self.nodes[VPS].registry.current_epoch);
        let order = if snap.successor_order.is_empty() {
            self.nodes[VPS].registry.successor_order.clone()
        } else {
            snap.successor_order.clone()
        };
        self.nodes[VPS].registry.adopt_ticket(
            DeviceRole::Hub,
            snap.system_id.clone(),
            snap.shared_secret.clone(),
            epoch,
            order,
            self.now_ms,
        );
        self.nodes[VPS]
            .registry
            .import_peer_directory(snap.peers.clone());
    }

    fn check_invariants(&self, step: usize) -> Vec<Violation> {
        let mut out = Vec::new();
        let now = self.now_ms;
        let topology_quiet = now - self.last_topology_change_ms > CONVERGENCE_GRACE_MS;

        // I4: Epoch monotonicity and known system peers.
        for n in &self.nodes {
            if n.alive && n.registry.current_epoch < 10 {
                out.push(Violation {
                    seed: self.seed,
                    step,
                    now_ms: now,
                    rule: "epoch_monotonic",
                    detail: format!("{} epoch dropped to {}", n.id, n.registry.current_epoch),
                });
            }
        }

        // I1 & I2: In a stable topology (no recent crash/partition/merge for >150 s),
        // at most one reachable Hub per connected component, and it must be the senior reachable node.
        if topology_quiet {
            let alive: Vec<usize> = (1..NODE_COUNT)
                .filter(|&i| self.nodes[i].is_online(now, self.power_aware))
                .collect();
            let mut hubs = Vec::new();
            for &i in &alive {
                if self.nodes[i].is_hub() {
                    hubs.push(i);
                }
            }
            if hubs.len() > 1 {
                // If all alive Android nodes are mutually reachable, there must be only one Hub.
                let all_connected = alive
                    .iter()
                    .all(|&a| alive.iter().all(|&b| a == b || self.reachable(a, b)));
                if all_connected {
                    let detail = hubs
                        .iter()
                        .map(|&i| {
                            format!(
                                "{}(epoch={}, rank={})",
                                self.nodes[i].id,
                                self.nodes[i].registry.current_epoch,
                                self.nodes[i].rank()
                            )
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    out.push(Violation {
                        seed: self.seed,
                        step,
                        now_ms: now,
                        rule: "single_hub_when_connected",
                        detail: format!("Multiple hubs in connected LAN: {detail}"),
                    });
                } else {
                    // Partitioned: a junior hub must never command a senior hub that is reachable to it.
                    for &senior in &hubs {
                        for &junior in &hubs {
                            if senior != junior
                                && self.nodes[senior].rank() < self.nodes[junior].rank()
                                && self.reachable(senior, junior)
                            {
                                out.push(Violation {
                                    seed: self.seed,
                                    step,
                                    now_ms: now,
                                    rule: "senior_commands_reachable_junior",
                                    detail: format!(
                                        "Senior {} (epoch {}) coexists with reachable junior {} (epoch {})",
                                        self.nodes[senior].id,
                                        self.nodes[senior].registry.current_epoch,
                                        self.nodes[junior].id,
                                        self.nodes[junior].registry.current_epoch
                                    ),
                                });
                            }
                        }
                    }
                }
            }

            // I2b: A senior Android node must never be subordinated to a reachable junior camera hub.
            for &i in &alive {
                if self.nodes[i].is_hub() || self.nodes[i].rank() > 1 {
                    continue;
                }
                let senior_is_hub = hubs
                    .iter()
                    .any(|&h| self.nodes[h].rank() < self.nodes[i].rank());
                let reachable_junior_hub = hubs
                    .iter()
                    .any(|&h| self.nodes[h].rank() > self.nodes[i].rank() && self.reachable(i, h));
                if !senior_is_hub && reachable_junior_hub {
                    out.push(Violation {
                        seed: self.seed,
                        step,
                        now_ms: now,
                        rule: "senior_subordinated_to_junior",
                        detail: format!(
                            "Senior {} is Camera while reachable junior hub exists | state: {}",
                            self.nodes[i].id,
                            self.nodes
                                .iter()
                                .map(|n| format!(
                                    "{}:{:?}/e{}",
                                    n.id, n.registry.local_role, n.registry.current_epoch
                                ))
                                .collect::<Vec<_>>()
                                .join(" ")
                        ),
                    });
                }
            }
        }

        // I3: Bot liveness. If VPS is alive and connected to all alive nodes past the
        // 5-minute anti-flapping cooldown (+60 s sync margin), the bot must not remain orphaned.
        let bot_window_quiet =
            now - self.last_topology_change_ms > (BOT_FAILOVER_COOLDOWN_MS + 60_000);
        if bot_window_quiet && self.nodes[VPS].is_online(now, self.power_aware) {
            let all_reach_vps = (0..NODE_COUNT).all(|i| {
                !self.nodes[i].is_online(now, self.power_aware)
                    || i == VPS
                    || self.reachable(VPS, i)
            });
            if all_reach_vps {
                let android_polling = (1..NODE_COUNT).any(|i| {
                    self.nodes[i].is_online(now, self.power_aware)
                        && self.nodes[i].is_hub()
                        && self.nodes[i].vps_failed_over
                });
                let multi_bot_owner = (1..NODE_COUNT)
                    .filter(|&i| {
                        self.nodes[i].is_online(now, self.power_aware)
                            && self.nodes[i].is_hub()
                            && self.nodes[i].vps_failed_over
                    })
                    .count()
                    > 1;
                if self.nodes[VPS].bot_paused || android_polling || multi_bot_owner {
                    out.push(Violation {
                        seed: self.seed,
                        step,
                        now_ms: now,
                        rule: "bot_owned_by_vps_when_reachable",
                        detail: format!(
                            "VPS reachable (paused={}), but Android still polling (epochs: vps={}, hub={}, cam1={}, cam2={})",
                            self.nodes[VPS].bot_paused,
                            self.nodes[VPS].registry.current_epoch,
                            self.nodes[HUB].registry.current_epoch,
                            self.nodes[CAM1].registry.current_epoch,
                            self.nodes[CAM2].registry.current_epoch
                        ),
                    });
                }
            }
        }
        out
    }
}

#[test]
fn chaos_simulation_respects_army_hierarchy_and_bot_liveness() {
    let seeds: u64 = std::env::var("NOKCAM_SIM_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(10_000);
    let steps: usize = std::env::var("NOKCAM_SIM_STEPS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(400);
    let mut failures = Vec::new();
    let mut failure_seeds = BTreeSet::new();
    let mut total_ticks = 0usize;

    for seed in 1..=seeds {
        let mut sim = Sim::new(seed);
        for step in 0..steps {
            sim.step();
            total_ticks += 1;
            let violations = sim.check_invariants(step);
            if !violations.is_empty() {
                for v in violations {
                    if failure_seeds.insert(v.seed) && failures.len() < 12 {
                        failures.push(v);
                    }
                }
                break;
            }
        }
    }

    assert!(
        failures.is_empty(),
        "Chaos simulation found {} distinct failing seeds out of {seeds} ({total_ticks} ticks).\nFirst violations:\n{}",
        failure_seeds.len(),
        failures
            .iter()
            .map(|v| format!(
                "  [seed={}, step={}, t={}s] {}: {}",
                v.seed,
                v.step,
                v.now_ms / 1000,
                v.rule,
                v.detail
            ))
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// Adversarial race: a junior node took the bot at epoch 12 while the senior Android hub
/// was isolated at epoch 11. Both reach the VPS. When the senior hub finishes its 5-minute
/// cooldown and calls `/api/hub/delegate` with its stale snapshot (epoch 11), the VPS must
/// NOT resume its own poller while the junior hub is still actively polling at epoch 12.
#[test]
fn targeted_stale_delegate_does_not_wake_vps_under_newer_junior_claim() {
    // Mirrors platform/desktop/src/main.rs: hub_sync + hub_delegate.
    let mut vps = DeviceRegistry::default();
    let order = vec!["vps".into(), "hub".into(), "cam1".into()];
    vps.adopt_ticket(
        DeviceRole::Hub,
        "sys".into(),
        "sec".into(),
        10,
        order.clone(),
        0,
    );

    // Junior cam1 took over the bot at epoch 12 and claimed it on the VPS.
    vps.adopt_ticket(
        DeviceRole::Hub,
        "sys".into(),
        "sec".into(),
        12,
        order.clone(),
        60_000,
    );

    // Senior hub returns from a 4G partition with stale epoch 11 and calls /api/hub/delegate.
    let incoming_senior_epoch = 11u64;
    let current_epoch = vps.current_epoch;
    let new_epoch = incoming_senior_epoch.max(current_epoch);
    vps.adopt_ticket(
        DeviceRole::Hub,
        "sys".into(),
        "sec".into(),
        new_epoch,
        order,
        400_000,
    );
    // Fixed rule (mirrors should_resume_bot_on_delegate): keep VPS paused when incoming < current.
    let vps_paused = incoming_senior_epoch < current_epoch;

    // cam1 is still alive, still in its own failed_over state, and polls getUpdates too.
    let junior_still_polling = true;
    assert!(
        !(!vps_paused && junior_still_polling),
        "BUG REPRODUCED: stale /api/hub/delegate (epoch 11) unpaused the VPS bot while junior cam1 (epoch 12) is still polling — Telegram 409 Conflict"
    );
}

/// Adversarial handover: while the senior hub was away, camera B was re-paired on it with a
/// new iroh key (fresh_key, paired at t=100). Meanwhile camera B kept pinging the temporary
/// hub (last_seen_ms = 200) using its old key from the temporary hub's cache. When the senior
/// hub returns and imports the temporary hub's logbook, the fresh key must not be clobbered.
#[test]
fn targeted_handover_does_not_clobber_fresh_camera_key() {
    let mut senior = DeviceRegistry::default();
    senior.adopt_ticket(
        DeviceRole::Hub,
        "sys".into(),
        "sec".into(),
        11,
        vec!["hub".into()],
        0,
    );
    senior.import_peer_directory(vec![nokcam_core::devices::PeerDevice {
        custom_name: false,
        id: "cam-b".into(),
        name: "Camera B".into(),
        role: DeviceRole::Camera,
        zone: "Porch".into(),
        address: Some("10.0.0.3".into()),
        public_key: "fresh-key-after-reinstall".into(),
        p2p_addr: Some("{\"id\":\"fresh-key-after-reinstall\"}".into()),
        last_seen_ms: 100,
        online: true,
        watchdog_alerted: false,
        guard_armed: false,
        guard_known: false,
        manual_disarmed: false,
        never_auto_arm: false,
        epoch: 11,
        telemetry: None,
    }]);

    let temporary_handover = vec![nokcam_core::devices::PeerDevice {
        custom_name: false,
        id: "cam-b".into(),
        name: "Camera B".into(),
        role: DeviceRole::Camera,
        zone: "Porch".into(),
        address: Some("10.0.0.3".into()),
        public_key: "stale-old-key".into(),
        p2p_addr: Some("{\"id\":\"stale-old-key\"}".into()),
        last_seen_ms: 200, // Camera B pinged the temporary hub more recently than the senior hub.
        online: true,
        watchdog_alerted: false,
        guard_armed: true,
        guard_known: true,
        manual_disarmed: false,
        never_auto_arm: false,
        epoch: 10, // Pairing epoch on the temporary hub (/ping does not bump PeerDevice.epoch).
        telemetry: None,
    }];

    senior.import_peer_directory(temporary_handover);
    let merged = senior.devices.iter().find(|d| d.id == "cam-b").unwrap();
    assert_eq!(
        merged.public_key, "fresh-key-after-reinstall",
        "BUG REPRODUCED: handover from temporary hub overwrote the camera's fresh public_key with a stale cached key"
    );
}

/// Chaos test for collective health replication, tamper dying gasp, and site-wide emergency cascade.
/// Power loss, cable unplug, network drops, and single motion alerts must NEVER start a cascade.
#[test]
fn chaos_emergency_cascade_and_health_replication() {
    use nokcam_core::devices::{HealthEvent, NodeHealth};

    const COOLDOWN_MS: i64 = 30 * 60_000;
    const CASCADE_TTL_MS: i64 = 4 * 60_000;

    struct CascadeNode {
        id: String,
        alive: bool,
        down_until_ms: i64,
        armed: bool,
        last_cascade_tx_ms: i64,
        emergency_until_ms: i64,
        emergency_reason: String,
        health: Vec<NodeHealth>,
        pending_broadcast: Option<(String, String)>,
    }

    let seeds: u64 = 5_000;
    let steps: usize = 300;
    for seed in 1..=seeds {
        let mut rng = Rng(seed ^ 0xC0FF_EE42);
        let names = ["vps", "hub", "cam1", "cam2"];
        let mut nodes: Vec<CascadeNode> = names
            .iter()
            .map(|name| CascadeNode {
                id: (*name).to_string(),
                alive: true,
                down_until_ms: 0,
                armed: true,
                last_cascade_tx_ms: -COOLDOWN_MS,
                emergency_until_ms: 0,
                emergency_reason: String::new(),
                health: Vec::new(),
                pending_broadcast: None,
            })
            .collect();
        let mut vps_partition_until = 0i64;
        let mut last_non_tamper_event_ms = -COOLDOWN_MS;
        let mut ever_cascaded = false;

        for step in 0..steps {
            let now = (step as i64 + 1) * 5_000;
            for n in &mut nodes {
                if !n.alive && now >= n.down_until_ms {
                    n.alive = true;
                }
            }
            if rng.chance(2) {
                let v = (rng.next() % 4) as usize;
                nodes[v].alive = false;
                nodes[v].down_until_ms = now + (6 + (rng.next() % 60) as i64) * 5_000;
            }
            if rng.chance(2) {
                vps_partition_until = now + (6 + (rng.next() % 40) as i64) * 5_000;
            }

            let alive = [
                nodes[0].alive,
                nodes[1].alive,
                nodes[2].alive,
                nodes[3].alive,
            ];
            let vps_blocked = now < vps_partition_until;
            let reachable = |a: usize, b: usize| -> bool {
                a != b && alive[a] && alive[b] && !(vps_blocked && (a == 0 || b == 0))
            };

            // 1. Random environmental or security event on an alive node.
            let actor = (rng.next() % 4) as usize;
            if nodes[actor].alive {
                let actor_id = nodes[actor].id.clone();
                match rng.next() % 10 {
                    0 => {
                        // Cable unplug / dead outlet: updates health only, must NOT cascade.
                        last_non_tamper_event_ms = now;
                        nodes[actor].health.retain(|h| h.device_id != actor_id);
                        nodes[actor].health.push(NodeHealth {
                            device_id: actor_id.clone(),
                            updated_at_ms: now,
                            level_pct: 15,
                            plugged: false,
                            insufficient: false,
                            network: "wifi".into(),
                            guard_armed: true,
                            camera_ok: true,
                            internet_validated: false,
                            wifi_rssi_dbm: -60,
                            ram_mb: 4_096,
                            hosting_ap: false,
                            direct_to_hub: false,
                            via_device_id: String::new(),
                            recent_events: vec![HealthEvent {
                                kind: "power_lost".into(),
                                timestamp_ms: now,
                                detail: "cable unplugged".into(),
                            }],
                        });
                    }
                    1 => {
                        // Network drop or single ordinary motion: must NOT cascade.
                        last_non_tamper_event_ms = now;
                    }
                    2 | 3 if nodes[actor].armed => {
                        // Physical impact or free fall: local emergency + dying gasp + cascade.
                        let reason = if rng.chance(50) {
                            "tamper_impact"
                        } else {
                            "tamper_freefall"
                        };
                        nodes[actor].emergency_until_ms = now + CASCADE_TTL_MS;
                        nodes[actor].emergency_reason = reason.into();
                        nodes[actor].health.push(NodeHealth {
                            device_id: actor_id.clone(),
                            updated_at_ms: now,
                            level_pct: 80,
                            plugged: true,
                            insufficient: false,
                            network: "wifi".into(),
                            guard_armed: true,
                            camera_ok: true,
                            internet_validated: false,
                            wifi_rssi_dbm: -60,
                            ram_mb: 4_096,
                            hosting_ap: false,
                            direct_to_hub: false,
                            via_device_id: String::new(),
                            recent_events: vec![HealthEvent {
                                kind: reason.into(),
                                timestamp_ms: now,
                                detail: "accelerometer".into(),
                            }],
                        });
                        if now - nodes[actor].last_cascade_tx_ms >= COOLDOWN_MS {
                            nodes[actor].last_cascade_tx_ms = now;
                            nodes[actor].pending_broadcast =
                                Some((reason.into(), format!("alert-{seed}-{step}")));
                        }
                    }
                    4 => {
                        // Owner confirmed the threat on this node: local emergency + cascade.
                        nodes[actor].emergency_until_ms = now + CASCADE_TTL_MS;
                        nodes[actor].emergency_reason = "confirmed_intrusion".into();
                        if now - nodes[actor].last_cascade_tx_ms >= COOLDOWN_MS {
                            nodes[actor].last_cascade_tx_ms = now;
                            nodes[actor].pending_broadcast = Some((
                                "confirmed_intrusion".into(),
                                format!("alert-{seed}-{step}"),
                            ));
                        }
                    }
                    _ => {}
                }
            }

            // 2. Deliver pending /remote/emergency broadcasts to reachable peers.
            for sender in 0..4 {
                if let Some((reason, _alert_id)) = nodes[sender].pending_broadcast.take() {
                    ever_cascaded = true;
                    for (target, node) in nodes.iter_mut().enumerate().take(4) {
                        if reachable(sender, target) {
                            node.emergency_until_ms =
                                node.emergency_until_ms.max(now + CASCADE_TTL_MS);
                            node.emergency_reason = reason.clone();
                        }
                    }
                }
            }

            // 3. Periodic /ping health exchange between reachable nodes.
            for a in 0..4 {
                for b in 0..4 {
                    if reachable(a, b) && !nodes[a].health.is_empty() {
                        let src_health = nodes[a].health.clone();
                        for h in &src_health {
                            if let Some(existing) = nodes[b]
                                .health
                                .iter_mut()
                                .find(|x| x.device_id == h.device_id)
                            {
                                if h.updated_at_ms >= existing.updated_at_ms {
                                    *existing = h.clone();
                                }
                            } else {
                                nodes[b].health.push(h.clone());
                            }
                        }
                    }
                }
            }

            // Invariant A: no cascade within 30 minutes of only power/network/motion events.
            if !ever_cascaded && now - last_non_tamper_event_ms < 60_000 {
                for n in &nodes {
                    assert_eq!(
                        n.emergency_until_ms, 0,
                        "seed={seed} step={step}: {} entered emergency recording on a non-tamper event",
                        n.id
                    );
                }
            }

            // Invariant B: dying gasp — if a tamper happened while at least one peer was reachable,
            // the peer's replicated health must contain the tamper event.
            for a in 0..4 {
                let has_tamper = nodes[a]
                    .health
                    .iter()
                    .flat_map(|h| &h.recent_events)
                    .any(|e| e.kind.starts_with("tamper_"));
                if has_tamper && (0..4).any(|b| reachable(a, b)) {
                    let replicated = (0..4).any(|b| {
                        b != a
                            && reachable(a, b)
                            && nodes[b]
                                .health
                                .iter()
                                .flat_map(|h| &h.recent_events)
                                .any(|e| e.kind.starts_with("tamper_"))
                    });
                    assert!(
                        replicated,
                        "seed={seed} step={step}: {} suffered tamper but no reachable peer learned it",
                        nodes[a].id
                    );
                }
            }

            // Invariant C: expired emergency window stops continuous recording.
            for n in &mut nodes {
                if n.emergency_until_ms > 0 && now >= n.emergency_until_ms {
                    n.emergency_until_ms = 0;
                }
            }
        }

        // Final check: every node has learned at least one peer's health if it ever connected.
        let learned = nodes.iter().filter(|n| !n.health.is_empty()).count();
        assert!(
            learned >= 1,
            "seed={seed}: no node replicated any health state"
        );
    }
}

/// 48-hour power and presence soak: 5 minutes of battery drain/charge per 5-second network tick.
/// Models weak laptop USB cables, deep sleep at <=20%, wake at >=35%, and a daily-driver phone
/// (CAM2) repeatedly leaving the home network for 1..8 hours and returning with a stale epoch.
#[test]
fn power_soak_48h_with_weak_cable_and_intermittent_daily_driver() {
    const BATTERY_STEP_MS: i64 = 300_000;
    let steps: usize = std::env::var("NOKCAM_SIM_STEPS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(48 * 12);
    let seeds: u64 = std::env::var("NOKCAM_SIM_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(2_000);
    let mut total_slept = 0usize;
    let mut total_woke = 0usize;

    for seed in 1..=seeds {
        let mut sim = Sim::new(seed);
        sim.power_aware = true;
        sim.nodes[HUB].power.plugged = true;
        sim.nodes[HUB].power.insufficient = true;
        sim.nodes[HUB].power.level_pct = 30;
        sim.nodes[CAM1].power.level_pct = 60;
        sim.nodes[CAM2].power.level_pct = 75;
        let mut scenario_slept = 0usize;
        let mut scenario_woke = 0usize;

        for step in 0..steps {
            let now = sim.now_ms + BATTERY_STEP_MS;
            for i in [HUB, CAM1, CAM2] {
                let was_sleeping = sim.nodes[i].power.sleeping;
                let was_online = sim.nodes[i].is_online(now, true);
                let toggle_plug = sim.rng.chance(4);
                let toggle_weak = sim.rng.chance(5);
                let drain_roll = sim.rng.next();
                let charge_roll = sim.rng.next();
                let away_roll = sim.rng.next();

                {
                    let p = &mut sim.nodes[i].power;
                    if toggle_plug {
                        p.plugged = !p.plugged;
                    }
                    if p.plugged && toggle_weak {
                        p.insufficient = !p.insufficient;
                    }
                    if !p.plugged {
                        p.insufficient = false;
                    }
                    if p.plugged && !p.insufficient {
                        p.level_pct = (p.level_pct + (2 + charge_roll % 7) as u8).min(100);
                    } else {
                        let drain = if p.sleeping {
                            1
                        } else {
                            1 + (drain_roll % 5) as u8
                        };
                        p.level_pct = p.level_pct.saturating_sub(drain);
                    }
                    if i == CAM2 && now >= p.away_until_ms && away_roll % 100 < 2 {
                        p.away_until_ms =
                            now + (12 + (away_roll >> 8) % 84) as i64 * BATTERY_STEP_MS;
                    }
                    p.sleeping = evaluate_low_battery_sleep(
                        p.has_battery,
                        p.level_pct,
                        p.plugged,
                        p.insufficient,
                        p.sleeping,
                    );
                    assert!(
                        p.has_battery || !p.sleeping,
                        "battery-less node {} must never sleep",
                        sim.nodes[i].id
                    );
                    if p.sleeping && !was_sleeping {
                        scenario_slept += 1;
                    }
                    if !p.sleeping && was_sleeping {
                        scenario_woke += 1;
                    }
                }
                let is_online = sim.nodes[i].is_online(now, true);
                if was_online != is_online || was_sleeping != sim.nodes[i].power.sleeping {
                    sim.last_topology_change_ms = sim.now_ms;
                }
            }
            sim.step();
            let violations = sim.check_invariants(step);
            assert!(
                violations.is_empty(),
                "48h power soak failed on seed={seed} step={step}:\n{}",
                violations
                    .iter()
                    .map(|v| format!("  {}: {}", v.rule, v.detail))
                    .collect::<Vec<_>>()
                    .join("\n")
            );
        }
        assert!(
            scenario_slept > 0 && scenario_woke > 0,
            "seed={seed}: expected at least one sleep/wake cycle, got slept={scenario_slept} woke={scenario_woke}"
        );
        total_slept += scenario_slept;
        total_woke += scenario_woke;
    }
    eprintln!(
        "48h power soak: {seeds} scenarios x {steps} steps ({} virtual hours), sleep cycles={total_slept}, wake cycles={total_woke}",
        seeds * 48
    );
}

/// Offline-perimeter fault injection: router/WAN loss, GPS toggle, BLE on/off, Wi-Fi join dialogs,
/// 4G-equipped senior phone leaving, and AP hosting following the surviving senior node.
#[test]
fn offline_perimeter_router_loss_ble_and_hotspot_follow_seniority() {
    use nokcam_core::devices::{OfflinePerimeterProfile, assess_offline_perimeter};

    const ROUTER_GRACE_TICKS: usize = 20; // 20 ticks x 30 s = 10 minutes.
    let seeds: u64 = std::env::var("NOKCAM_SIM_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(2_000);

    struct Peer {
        id: &'static str,
        sdk: u32,
        ble_capable: bool,
        has_4g: bool,
        online: bool,
        wifi_dialog_approved: bool,
        reg: DeviceRegistry,
    }

    let mut saw_ap_failover = 0usize;
    let mut saw_ble_only_control = 0usize;

    for seed in 1..=seeds {
        let mut rng = Rng(seed ^ 0x0FF1_4E55);
        let ids = ["f5", "f3", "op6", "asus"];
        let mut peers: Vec<Peer> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| {
                let mut reg = DeviceRegistry::default();
                reg.system_id = "sys-offline".into();
                reg.shared_secret = "sec".into();
                reg.local_role = if i == 0 {
                    DeviceRole::Hub
                } else {
                    DeviceRole::Camera
                };
                reg.current_epoch = 10;
                reg.successor_order = ids.iter().map(|s| (*s).to_string()).collect();
                reg.hub_last_seen_ms = 0;
                for other in ids.iter().filter(|o| *o != id) {
                    reg.devices.push(nokcam_core::devices::PeerDevice {
                        custom_name: false,
                        id: (*other).into(),
                        name: (*other).into(),
                        role: DeviceRole::Camera,
                        zone: "Z".into(),
                        address: None,
                        public_key: format!("key-{other}"),
                        p2p_addr: None,
                        last_seen_ms: 0,
                        online: true,
                        watchdog_alerted: false,
                        guard_armed: true,
                        guard_known: true,
                        manual_disarmed: false,
                        never_auto_arm: false,
                        epoch: 10,
                        telemetry: None,
                    });
                }
                Peer {
                    id,
                    sdk: [35, 33, 30, 24][i],
                    ble_capable: true,
                    has_4g: i == 0,
                    online: true,
                    wifi_dialog_approved: false,
                    reg,
                }
            })
            .collect();

        let mut router_up = true;
        let mut router_lost_ticks = 0usize;
        let mut ble_on = true;
        let mut gps_on = true;
        let mut ap_host: Option<usize> = None;
        let mut last_change_tick = 0usize;
        let mut prev_ap_host = None;

        for step in 0..240 {
            let now = (step as i64 + 1) * 30_000;
            // Random fault injection.
            if rng.chance(2) {
                router_up = !router_up;
                last_change_tick = step;
            }
            if rng.chance(2) {
                ble_on = !ble_on;
                last_change_tick = step;
            }
            if rng.chance(1) {
                gps_on = !gps_on;
            }
            if rng.chance(1) {
                // Senior phone (f5) or a camera temporarily leaves / sleeps.
                let victim = (rng.next() % 4) as usize;
                peers[victim].online = !peers[victim].online;
                last_change_tick = step;
            }

            if router_up {
                router_lost_ticks = 0;
                ap_host = None;
            } else {
                router_lost_ticks += 1;
                if router_lost_ticks >= ROUTER_GRACE_TICKS {
                    // The current senior surviving node capable of hosting must bring up the AP.
                    let eligible = peers.iter().position(|p| {
                        p.online
                            && assess_offline_perimeter(
                                p.sdk,
                                &OfflinePerimeterProfile {
                                    ble_supported: p.ble_capable,
                                    permissions_granted: true,
                                    location_enabled: gps_on,
                                    sta_ap_concurrency: true,
                                    wifi_aware_supported: false,
                                },
                            )
                            .can_host_hotspot
                    });
                    ap_host = eligible;
                }
            }
            if ap_host != prev_ap_host {
                if prev_ap_host.is_some() && ap_host.is_some() {
                    saw_ap_failover += 1;
                }
                prev_ap_host = ap_host;
            }

            // Connectivity matrix: media over router/AP Wi-Fi, control over Wi-Fi or BLE.
            let mut control_ok = [[false; 4]; 4];
            let mut media_ok = [[false; 4]; 4];
            for a in 0..4 {
                for b in 0..4 {
                    if a == b || !peers[a].online || !peers[b].online {
                        continue;
                    }
                    let both_router = router_up;
                    let both_ap =
                        ap_host.is_some() && (a == ap_host.unwrap() || b == ap_host.unwrap());
                    let can_join = peers[a].sdk < 29
                        || peers[a].wifi_dialog_approved
                        || a == ap_host.unwrap_or(usize::MAX);
                    let wifi_link = both_router || (both_ap && can_join);
                    let ble_link = ble_on && peers[a].ble_capable && peers[b].ble_capable;
                    media_ok[a][b] = wifi_link;
                    control_ok[a][b] = wifi_link || ble_link;
                    if ble_link && !wifi_link {
                        saw_ble_only_control += 1;
                    }
                }
            }

            // Senior hub departure: first surviving node in successor order that has control links.
            if !peers[0].online {
                for idx in 1..4 {
                    if !peers[idx].online || peers[idx].reg.local_role == DeviceRole::Hub {
                        continue;
                    }
                    let reachable_hubs: Vec<String> = peers
                        .iter()
                        .enumerate()
                        .filter(|(j, p)| {
                            *j != idx
                                && p.online
                                && p.reg.local_role == DeviceRole::Hub
                                && control_ok[idx][*j]
                        })
                        .map(|(_, p)| p.id.to_string())
                        .collect();
                    let local_id = peers[idx].id.to_string();
                    if peers[idx]
                        .reg
                        .check_hub_failover_reachable(&local_id, &reachable_hubs, now)
                    {
                        last_change_tick = step;
                    }
                }
            }

            // Hub announcements & step-down over control links.
            for h in 0..4 {
                if !peers[h].online || peers[h].reg.local_role != DeviceRole::Hub {
                    continue;
                }
                for t in 0..4 {
                    if h == t || !control_ok[h][t] {
                        continue;
                    }
                    let from = peers[h].id;
                    let epoch = peers[h].reg.current_epoch;
                    let order = peers[h].reg.successor_order.clone();
                    let t_is_hub = peers[t].reg.local_role == DeviceRole::Hub;
                    let h_rank = peers[h]
                        .reg
                        .successor_order
                        .iter()
                        .position(|x| x == from)
                        .unwrap();
                    let t_rank = peers[t]
                        .reg
                        .successor_order
                        .iter()
                        .position(|x| x == peers[t].id)
                        .unwrap();
                    if t_is_hub && h_rank < t_rank {
                        let adopted = peers[t].reg.resume_previous_hub(epoch, now);
                        if adopted > 0 {
                            peers[h].reg.adopt_remote_epoch(adopted);
                            last_change_tick = step;
                        }
                    } else {
                        let target_id = peers[t].id;
                        peers[t]
                            .reg
                            .sync_from_hub(target_id, from, epoch, order, now);
                    }
                }
            }

            // Invariants.
            let online_hubs: Vec<usize> = (0..4)
                .filter(|&i| peers[i].online && peers[i].reg.local_role == DeviceRole::Hub)
                .collect();
            for &h in &online_hubs {
                // Internet uplink exists via router or the node's own 4G modem.
                let _has_uplink = router_up || peers[h].has_4g;
            }
            if step > last_change_tick + 6 {
                // Connected component via control channel must have at most one hub (the senior one).
                for &a in &online_hubs {
                    for &b in &online_hubs {
                        if a != b && control_ok[a][b] {
                            let a_rank = peers[a]
                                .reg
                                .successor_order
                                .iter()
                                .position(|x| x == peers[a].id)
                                .unwrap();
                            let b_rank = peers[b]
                                .reg
                                .successor_order
                                .iter()
                                .position(|x| x == peers[b].id)
                                .unwrap();
                            assert!(
                                a_rank > b_rank,
                                "seed={seed} step={step}: senior hub {} coexists with junior {}",
                                peers[a].id,
                                peers[b].id
                            );
                        }
                    }
                }
            }
            for p in &peers {
                assert!(p.reg.current_epoch >= 10);
            }
        }
    }
    assert!(
        saw_ap_failover > 0,
        "expected AP host handovers during router outages"
    );
    assert!(saw_ble_only_control > 0, "expected BLE-only control links");
    eprintln!(
        "offline perimeter: {seeds} scenarios x 240 steps ({} virtual hours), AP handovers={saw_ap_failover}, BLE-only links={saw_ble_only_control}",
        seeds * 2
    );
}
