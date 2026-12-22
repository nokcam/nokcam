//! Device registry, one-time code pairing, and hub ("brain") successor order (SRS, 4.5 and 5.5).

use serde::{Deserialize, Serialize};

pub const PAIRING_TTL_MS: i64 = 5 * 60 * 1_000;
pub const HUB_SILENCE_TIMEOUT_MS: i64 = 45_000;
/// Session resume window: if the previous hub returns within 15 minutes of its last
/// contact, the temporary hub yields its role instead of requiring manual re-pairing.
pub const SESSION_RESUME_WINDOW_MS: i64 = 15 * 60_000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceRole {
    /// Primary device ("brain"): stores the registry, receives camera events.
    Hub,
    /// Camera ("eyes"): records, detects motion, sends events to the "brain".
    #[default]
    Camera,
    /// Control panel without a camera: receives events and controls the system from the app.
    Console,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerDevice {
    pub id: String,
    pub name: String,
    /// Owner-renamed on this node: directory imports must not overwrite name/zone with a
    /// device's self-reported defaults. An imported entry carrying its own owner rename
    /// (custom_name = true) still wins, so renames propagate through handovers and VPS sync.
    #[serde(default)]
    pub custom_name: bool,
    #[serde(default)]
    pub role: DeviceRole,
    /// Camera zone/group (e.g., "Porch", "Garage").
    #[serde(default)]
    pub zone: String,
    pub address: Option<String>,
    pub public_key: String,
    #[serde(default)]
    pub p2p_addr: Option<String>,
    pub last_seen_ms: i64,
    pub online: bool,
    /// Watchdog has already alerted about this camera going silent (reset on recovery).
    #[serde(default)]
    pub watchdog_alerted: bool,
    /// Last guard state known to the hub (updated on /ping and guard commands).
    #[serde(default)]
    pub guard_armed: bool,
    #[serde(default)]
    pub guard_known: bool,
    /// Camera was disarmed by a per-camera owner command — do not auto-arm it again on /ping.
    #[serde(default)]
    pub manual_disarmed: bool,
    /// Owner flag (never-arm): excluded from mass arming ("arm all" button, bot "arm all",
    /// schedules); the device can still be armed explicitly per device.
    #[serde(default)]
    pub never_auto_arm: bool,
    pub epoch: u64,
    /// Camera telemetry from the latest /ping (battery, temperature, free space, model).
    #[serde(default)]
    pub telemetry: Option<PeerTelemetry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerTelemetry {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub battery_pct: Option<u8>,
    #[serde(default)]
    pub temp_c: Option<f32>,
    #[serde(default)]
    pub plugged: bool,
    #[serde(default)]
    pub free_storage_mb: Option<u64>,
    /// Available camera lenses: "back", "front", "other".
    #[serde(default)]
    pub lenses: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingOffer {
    pub code: String,
    pub expires_at_ms: i64,
}

/// Parameters of an incoming pairing request from a camera.
#[derive(Debug, Clone)]
pub struct PairingRequest<'a> {
    pub code: &'a str,
    pub device_name: &'a str,
    pub public_key: &'a str,
    pub address: Option<String>,
    pub p2p_addr: Option<String>,
    pub profile: Option<DeviceProfile>,
    pub role: DeviceRole,
    pub zone: String,
    /// Preferred ID when moving between sites (used only if free or owned by the same key).
    pub preferred_device_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SystemTicket {
    pub system_id: String,
    pub shared_secret: String,
    pub epoch: u64,
    #[serde(default)]
    pub config: Option<SystemConfig>,
    /// Already paired cameras in the system (excluding consoles), so the new device
    /// can connect to them directly over P2P, bypassing the central hub.
    #[serde(default)]
    pub peers: Vec<PeerDevice>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceRegistry {
    pub system_id: String,
    pub shared_secret: String,
    pub local_role: DeviceRole,
    /// Stable ID of this node in the perimeter (set from the platform layer after pairing).
    #[serde(default)]
    pub local_device_id: String,
    pub devices: Vec<PeerDevice>,
    pub successor_order: Vec<String>,
    pub current_epoch: u64,
    pairing: Option<PairingOffer>,
    pub hub_last_seen_ms: i64,
    /// Desired guard state from the latest owner command (to detect unauthorized camera disarming).
    #[serde(default)]
    pub guard_intent_armed: bool,
    /// Deadline for resuming the previous session if this node took over as a temporary hub.
    #[serde(default)]
    pub resumable_hub_until_ms: i64,
    /// Local device model (shown in system status).
    #[serde(default)]
    pub local_model: String,
    /// Free space on the local device in MB.
    #[serde(default)]
    pub local_free_storage_mb: u64,
    /// Last known health of every node in the perimeter (shared with peers on /ping and hub_sync).
    #[serde(default)]
    pub peer_health: Vec<NodeHealth>,
}

/// A short entry in a node's recent activity tail (e.g. power_lost, tamper_impact).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HealthEvent {
    pub kind: String,
    pub timestamp_ms: i64,
    #[serde(default)]
    pub detail: String,
}

/// Collective health snapshot of one node, replicated between hub, cameras, and VPS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeHealth {
    pub device_id: String,
    pub updated_at_ms: i64,
    #[serde(default)]
    pub level_pct: i32,
    #[serde(default)]
    pub plugged: bool,
    #[serde(default)]
    pub insufficient: bool,
    /// "wifi", "cellular", "ethernet", "offline", or "unknown".
    #[serde(default)]
    pub network: String,
    #[serde(default)]
    pub guard_armed: bool,
    #[serde(default)]
    pub camera_ok: bool,
    /// Validated internet backhaul (home WAN or cellular 4G).
    #[serde(default)]
    pub internet_validated: bool,
    /// Wi-Fi RSSI in dBm (0 when unknown or not on Wi-Fi).
    #[serde(default)]
    pub wifi_rssi_dbm: i32,
    /// Total physical RAM in MB (0 when unknown).
    #[serde(default)]
    pub ram_mb: u32,
    /// Currently hosting the emergency Wi-Fi access point.
    #[serde(default)]
    pub hosting_ap: bool,
    /// Has a direct LAN/P2P link to the central hub (VPS / head Android node).
    #[serde(default)]
    pub direct_to_hub: bool,
    /// ID of the intermediate node relaying this node's traffic, if any.
    #[serde(default)]
    pub via_device_id: String,
    #[serde(default)]
    pub recent_events: Vec<HealthEvent>,
}

/// Automatic seniority inputs (block Г11): internet/perimeter connectivity first,
/// then Wi-Fi radio quality, then power and hardware capacity. Manual pin always wins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuccessorCandidate {
    pub device_id: String,
    pub online: bool,
    pub internet_validated: bool,
    /// Cellular (4G/5G) backhaul: keeps internet access even if the home router dies.
    pub cellular_backhaul: bool,
    pub hosting_ap: bool,
    pub on_perimeter: bool,
    pub wifi_rssi_dbm: i32,
    pub ram_mb: u32,
    pub battery_pct: i32,
    pub plugged: bool,
    pub insufficient: bool,
    pub manual_pin: bool,
    /// Direct link to the central hub outranks routing through an intermediate node.
    pub direct_to_hub: bool,
    pub via_device_id: String,
}

/// Minimum score lead required to displace a reachable incumbent hub (prevents RSSI/battery flapping).
pub const SENIORITY_HYSTERESIS_MARGIN: i64 = 1_500;

pub fn score_successor(c: &SuccessorCandidate) -> i64 {
    if !c.online {
        return i64::MIN / 2;
    }
    if c.manual_pin {
        return 1_000_000;
    }
    let mut score = 0i64;
    // 1. Internet backhaul and local perimeter reachability.
    if c.cellular_backhaul {
        score += 20_000;
    } else if c.internet_validated {
        score += 4_000;
    }
    if c.hosting_ap {
        score += 8_000;
    }
    if c.on_perimeter {
        score += 2_000;
    } else if !c.cellular_backhaul && !c.internet_validated {
        // Truly isolated node with neither LAN/AP reachability nor an internet backhaul for P2P.
        score -= 20_000;
    }
    // Prefer nodes directly linked to the central hub over nodes relayed through a peer.
    if c.direct_to_hub {
        score += 3_000;
    }
    if !c.via_device_id.is_empty() {
        score -= 2_000;
    }
    // 2. Wi-Fi radio quality (-90..-30 dBm -> 0..600).
    if c.wifi_rssi_dbm < 0 {
        score += (c.wifi_rssi_dbm.clamp(-90, -30) as i64 + 90) * 10;
    }
    // 3. Power and hardware capacity. A 2 GB tablet should only lead when alone or manually pinned.
    if c.plugged && !c.insufficient {
        score += 400;
    }
    if c.battery_pct > 0 {
        score += (c.battery_pct as i64).min(100) * 3;
    }
    score += match c.ram_mb {
        6_000.. => 800,
        3_000..=5_999 => 300,
        1_500..=2_999 => -600,
        _ => 0,
    };
    score
}

/// JSON bridge for the platform layer so proactive handover uses the exact same ranking as the core.
pub fn rank_successor_json(candidates_json: &str, incumbent: &str) -> Vec<String> {
    #[derive(Deserialize)]
    struct WireCandidate {
        device_id: String,
        online: bool,
        #[serde(default)]
        internet_validated: bool,
        #[serde(default)]
        cellular_backhaul: bool,
        #[serde(default)]
        hosting_ap: bool,
        #[serde(default)]
        on_perimeter: bool,
        #[serde(default)]
        wifi_rssi_dbm: i32,
        #[serde(default)]
        ram_mb: u32,
        #[serde(default)]
        battery_pct: i32,
        #[serde(default)]
        plugged: bool,
        #[serde(default)]
        insufficient: bool,
        #[serde(default)]
        manual_pin: bool,
        #[serde(default)]
        direct_to_hub: bool,
        #[serde(default)]
        via_device_id: String,
    }
    let Ok(wire) = serde_json::from_str::<Vec<WireCandidate>>(candidates_json) else {
        return Vec::new();
    };
    let candidates: Vec<SuccessorCandidate> = wire
        .into_iter()
        .map(|w| SuccessorCandidate {
            device_id: w.device_id,
            online: w.online,
            internet_validated: w.internet_validated,
            cellular_backhaul: w.cellular_backhaul,
            hosting_ap: w.hosting_ap,
            on_perimeter: w.on_perimeter,
            wifi_rssi_dbm: w.wifi_rssi_dbm,
            ram_mb: w.ram_mb,
            battery_pct: w.battery_pct,
            plugged: w.plugged,
            insufficient: w.insufficient,
            manual_pin: w.manual_pin,
            direct_to_hub: w.direct_to_hub,
            via_device_id: w.via_device_id,
        })
        .collect();
    rank_successor_candidates(
        &candidates,
        if incumbent.is_empty() {
            None
        } else {
            Some(incumbent)
        },
    )
}

/// Ranks online candidates by score; keeps `incumbent` unless a challenger clearly beats it
/// (or the incumbent lost internet/perimeter reachability while a challenger has them).
pub fn rank_successor_candidates(
    candidates: &[SuccessorCandidate],
    incumbent: Option<&str>,
) -> Vec<String> {
    let mut scored: Vec<(&SuccessorCandidate, i64)> = candidates
        .iter()
        .filter(|c| c.online)
        .map(|c| (c, score_successor(c)))
        .collect();
    scored.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| a.0.device_id.cmp(&b.0.device_id))
    });
    let Some((best, best_score)) = scored.first().copied() else {
        return Vec::new();
    };
    let mut ordered: Vec<String> = Vec::new();
    if let Some(inc) = incumbent {
        if let Some((cur, cur_score)) = scored.iter().find(|(c, _)| c.device_id == inc).copied() {
            let clear_upgrade = best.internet_validated && !cur.internet_validated
                || best.on_perimeter && !cur.on_perimeter;
            if best.device_id != cur.device_id
                && best_score < cur_score + SENIORITY_HYSTERESIS_MARGIN
                && !clear_upgrade
            {
                ordered.push(cur.device_id.clone());
            }
        }
    }
    for (c, _) in scored {
        if !ordered.contains(&c.device_id) {
            ordered.push(c.device_id.clone());
        }
    }
    ordered
}

impl DeviceRegistry {
    /// Upsert a node's health snapshot, keeping at most 5 recent events per node.
    pub fn update_node_health(&mut self, mut health: NodeHealth) {
        if health.device_id.trim().is_empty() {
            return;
        }
        health.recent_events.sort_by_key(|e| e.timestamp_ms);
        if health.recent_events.len() > 5 {
            let drop = health.recent_events.len() - 5;
            health.recent_events.drain(..drop);
        }
        if let Some(existing) = self
            .peer_health
            .iter_mut()
            .find(|h| h.device_id == health.device_id)
        {
            if health.updated_at_ms >= existing.updated_at_ms {
                *existing = health;
            }
        } else {
            self.peer_health.push(health);
        }
        let cutoff = self
            .peer_health
            .iter()
            .map(|h| h.updated_at_ms)
            .max()
            .unwrap_or(0)
            - 7 * 24 * 3_600_000;
        self.peer_health.retain(|h| h.updated_at_ms >= cutoff);
    }

    /// Append an event to this node's own health tail (used for the tamper dying gasp).
    pub fn record_local_health_event(
        &mut self,
        local_device_id: &str,
        kind: &str,
        detail: &str,
        now_ms: i64,
    ) {
        let local_id = if local_device_id.trim().is_empty() {
            "hub"
        } else {
            local_device_id
        };
        let mut health = self
            .peer_health
            .iter()
            .find(|h| h.device_id == local_id)
            .cloned()
            .unwrap_or(NodeHealth {
                device_id: local_id.to_string(),
                updated_at_ms: now_ms,
                level_pct: -1,
                plugged: false,
                insufficient: false,
                network: "unknown".to_string(),
                guard_armed: self.guard_intent_armed,
                camera_ok: true,
                internet_validated: false,
                wifi_rssi_dbm: 0,
                ram_mb: 0,
                hosting_ap: false,
                direct_to_hub: false,
                via_device_id: String::new(),
                recent_events: Vec::new(),
            });
        health.updated_at_ms = now_ms;
        health.recent_events.push(HealthEvent {
            kind: kind.to_string(),
            timestamp_ms: now_ms,
            detail: detail.to_string(),
        });
        self.update_node_health(health);
    }
}

/// Capability profile of the device scanning the QR code (audit items 5 and 11).
/// Unknown fields are ignored for compatibility across core versions.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DeviceProfile {
    #[serde(default)]
    pub sdk_int: u32,
    #[serde(default)]
    pub webview_version: String,
    #[serde(default)]
    pub ram_mb: u32,
    #[serde(default)]
    pub abi: String,
    #[serde(default)]
    pub cameras: Vec<String>,
    #[serde(default)]
    pub codecs: Vec<String>,
    #[serde(default)]
    pub free_storage_mb: u64,
    #[serde(default)]
    pub timezone: String,
    /// Additive offline-perimeter capabilities (BLE + emergency 2.4 GHz hotspot).
    /// Older cores ignore this field; newer cores default missing fields to false.
    #[serde(default)]
    pub offline_perimeter: OfflinePerimeterProfile,
}

/// Raw hardware/OS signals collected by Android for offline router-outage fallback.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflinePerimeterProfile {
    #[serde(default)]
    pub ble_supported: bool,
    #[serde(default)]
    pub permissions_granted: bool,
    #[serde(default)]
    pub location_enabled: bool,
    #[serde(default)]
    pub sta_ap_concurrency: bool,
    #[serde(default)]
    pub wifi_aware_supported: bool,
}

/// Honest capability tier shown in the setup wizard (experimental option, never a hard OEM guarantee).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OfflinePerimeterTier {
    /// BLE relay works and cameras <= Android 9 can join the emergency AP silently.
    BlePlusSilentHotspot,
    /// BLE relay works; Android 10+ needs one-time network approval during onboarding.
    BlePlusPreapprovedHotspot,
    /// Only BLE coordination + local recording is reliable; IP hotspot fallback is unavailable.
    BleOnly,
    /// Neither BLE nor hotspot prerequisites are met; keep local recording and deferred sync.
    LocalOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflinePerimeterAssessment {
    pub tier: OfflinePerimeterTier,
    pub can_host_hotspot: bool,
    pub silent_hotspot_join: bool,
    pub needs_location_toggle: bool,
    pub experimental: bool,
}

/// Evaluates what an offline router-outage fallback can realistically do on this device.
pub fn assess_offline_perimeter(
    sdk_int: u32,
    p: &OfflinePerimeterProfile,
) -> OfflinePerimeterAssessment {
    let needs_location_toggle = (26..=32).contains(&sdk_int) && !p.location_enabled;
    let can_host_hotspot = p.permissions_granted && (sdk_int < 26 || !needs_location_toggle);
    let silent_hotspot_join = can_host_hotspot && (24..=28).contains(&sdk_int);
    let tier = if !p.ble_supported && !can_host_hotspot {
        OfflinePerimeterTier::LocalOnly
    } else if !p.ble_supported || !can_host_hotspot {
        OfflinePerimeterTier::BleOnly
    } else if silent_hotspot_join {
        OfflinePerimeterTier::BlePlusSilentHotspot
    } else {
        OfflinePerimeterTier::BlePlusPreapprovedHotspot
    };
    OfflinePerimeterAssessment {
        tier,
        can_host_hotspot,
        silent_hotspot_join,
        needs_location_toggle,
        experimental: true,
    }
}

/// Per-node configuration returned by the coordinator after pairing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemConfig {
    pub epoch: u64,
    #[serde(default)]
    pub successor_order: Vec<String>,
    /// Frame analysis rate in frames per second.
    #[serde(default = "default_analysis_fps")]
    pub analysis_fps: u8,
    /// Use WebRTC H.264 (false = fallback to MJPEG).
    #[serde(default = "default_true")]
    pub prefer_webrtc: bool,
    /// Event clip duration in seconds.
    #[serde(default = "default_clip_secs")]
    pub clip_secs: u16,
    #[serde(default)]
    pub timezone: String,
    /// STUN/TURN servers for WebRTC; an empty list means direct LAN candidates only.
    #[serde(default)]
    pub ice_servers: Vec<IceServerConfig>,
    /// Self-hosted iroh relay URL (`http(s)://...`), if configured on a VPS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    /// Shared access token for the self-hosted iroh relay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_token: Option<String>,
    /// Optional VPS head-node address so every paired node can sync or fail over immediately.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vps_host: Option<String>,
    /// Whether the VPS currently owns Telegram bot polling.
    #[serde(default)]
    pub vps_active: bool,
    /// Telegram bot token replicated over the protected pairing channel for seamless hub takeover.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_token: Option<String>,
    /// Owner chat ID paired with the bot token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_chat_id: Option<i64>,
}

/// ICE server configuration for WebRTC (STUN or TURN).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IceServerConfig {
    pub urls: Vec<String>,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub credential: String,
}

fn default_analysis_fps() -> u8 {
    4
}
fn default_true() -> bool {
    true
}
fn default_clip_secs() -> u16 {
    15
}

impl SystemConfig {
    /// Selects settings based on the specific device's capabilities and Android version.
    pub fn for_device(epoch: u64, successor_order: Vec<String>, profile: &DeviceProfile) -> Self {
        let low_mem = profile.ram_mb > 0 && profile.ram_mb < 3_072;
        let old_os = profile.sdk_int > 0 && profile.sdk_int < 26;
        Self {
            epoch,
            successor_order,
            analysis_fps: if low_mem { 2 } else { 4 },
            prefer_webrtc: profile.codecs.iter().any(|c| c.contains("h264")) && !old_os,
            clip_secs: if low_mem { 10 } else { 15 },
            timezone: profile.timezone.clone(),
            ice_servers: Vec::new(),
            relay_url: None,
            relay_token: None,
            vps_host: None,
            vps_active: false,
            bot_token: None,
            owner_chat_id: None,
        }
    }
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    if getrandom::fill(&mut buf).is_err() {
        // Fallback entropy source via an Ed25519 key (uses the same OS CSPRNG internally).
        let fallback = iroh::SecretKey::generate().to_bytes();
        let n = buf.len().min(fallback.len());
        buf[..n].copy_from_slice(&fallback[..n]);
    }
    let mut out = String::with_capacity(bytes * 2);
    for b in buf {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

impl Default for DeviceRegistry {
    fn default() -> Self {
        Self {
            system_id: format!("sys-{}", random_hex(8)),
            shared_secret: format!("sec-{}", random_hex(16)),
            local_role: DeviceRole::Hub,
            local_device_id: String::new(),
            devices: Vec::new(),
            successor_order: Vec::new(),
            current_epoch: 1,
            pairing: None,
            hub_last_seen_ms: 0,
            guard_intent_armed: false,
            resumable_hub_until_ms: 0,
            local_model: String::new(),
            local_free_storage_mb: 0,
            peer_health: Vec::new(),
        }
    }
}

impl DeviceRegistry {
    /// Create a 5-minute one-time pairing code (shown in QR or entered manually).
    pub fn create_pairing_offer(&mut self, now_ms: i64) -> PairingOffer {
        let mut raw = [0u8; 4];
        let seed = if getrandom::fill(&mut raw).is_ok() {
            u32::from_le_bytes(raw) as u64
        } else {
            iroh::SecretKey::generate().to_bytes()[0] as u64
        };
        let code = format!("{:06}", seed % 1_000_000);
        let offer = PairingOffer {
            code,
            expires_at_ms: now_ms + PAIRING_TTL_MS,
        };
        self.pairing = Some(offer.clone());
        offer
    }

    /// Accept a camera using a one-time code. Returns a system ticket for the encrypted channel.
    pub fn accept_pairing(
        &mut self,
        req: PairingRequest<'_>,
        now_ms: i64,
    ) -> Result<(PeerDevice, SystemTicket), String> {
        let valid = self
            .pairing
            .as_ref()
            .map(|o| o.code == req.code.trim() && o.expires_at_ms > now_ms)
            .unwrap_or(false);
        if !valid {
            return Err("Код сопряжения неверен или истёк".to_string());
        }
        self.pairing = None; // the code is invalidated after the first use
        let is_console = req.role == DeviceRole::Console;
        // Re-pairing the same device (e.g., after a timeout or network change)
        // updates the existing entry by key instead of creating duplicate tiles.
        let existing_idx = if req.public_key.trim().is_empty() {
            None
        } else {
            self.devices
                .iter()
                .position(|d| d.public_key == req.public_key && d.role == req.role)
        };
        let id = existing_idx
            .and_then(|i| self.devices.get(i).map(|d| d.id.clone()))
            .or_else(|| {
                let wanted = req.preferred_device_id.as_deref()?.trim();
                let valid_shape = wanted.len() >= 6
                    && wanted.len() <= 40
                    && wanted
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-');
                if valid_shape && !self.devices.iter().any(|d| d.id == wanted) {
                    Some(wanted.to_string())
                } else {
                    None
                }
            })
            .unwrap_or_else(|| {
                format!(
                    "{}-{}",
                    if is_console { "con" } else { "cam" },
                    random_hex(4)
                )
            });
        let name = existing_idx
            .and_then(|i| self.devices.get(i).map(|d| d.name.clone()))
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| {
                if req.device_name.trim().is_empty() {
                    if is_console {
                        "Пульт управления".to_string()
                    } else {
                        "Новая камера".to_string()
                    }
                } else {
                    req.device_name.trim().to_string()
                }
            });
        let peer = PeerDevice {
            custom_name: false,
            id,
            name,
            role: req.role,
            zone: req.zone,
            address: req.address,
            public_key: req.public_key.to_string(),
            p2p_addr: req.p2p_addr.filter(|s| !s.trim().is_empty()),
            last_seen_ms: now_ms,
            online: true,
            watchdog_alerted: false,
            guard_armed: false,
            guard_known: false,
            manual_disarmed: false,
            never_auto_arm: false,
            epoch: self.current_epoch,
            telemetry: None,
        };
        self.devices.retain(|d| d.id != peer.id);
        self.devices.push(peer.clone());
        // Consoles are excluded from automatic camera failover by default.
        if !is_console && !self.successor_order.contains(&peer.id) {
            self.successor_order.push(peer.id.clone());
        }
        let profile = req.profile.unwrap_or_default();
        let config = Some(SystemConfig::for_device(
            self.current_epoch,
            self.successor_order.clone(),
            &profile,
        ));
        let peers = self
            .devices
            .iter()
            .filter(|d| d.role != DeviceRole::Console && d.id != peer.id)
            .cloned()
            .collect();
        Ok((
            peer,
            SystemTicket {
                system_id: self.system_id.clone(),
                shared_secret: self.shared_secret.clone(),
                epoch: self.current_epoch,
                config,
                peers,
            },
        ))
    }

    pub fn mark_seen(&mut self, device_id: &str, now_ms: i64) {
        if let Some(d) = self.devices.iter_mut().find(|d| d.id == device_id) {
            d.last_seen_ms = now_ms;
            d.online = true;
        }
    }

    /// Camera reported its current P2P address (e.g., when a relay came online after pairing).
    pub fn update_peer_p2p_addr(&mut self, device_id: &str, p2p_addr: &str, now_ms: i64) -> bool {
        if p2p_addr.trim().is_empty() {
            return false;
        }
        if let Some(d) = self.devices.iter_mut().find(|d| d.id == device_id) {
            d.last_seen_ms = now_ms;
            d.online = true;
            if d.p2p_addr.as_deref() != Some(p2p_addr) {
                d.p2p_addr = Some(p2p_addr.to_string());
            }
            // The authenticated /ping carries the camera's live iroh key; replace stale local-* placeholders or rotated keys.
            if let Ok(addr) = serde_json::from_str::<serde_json::Value>(p2p_addr)
                && let Some(live_key) = addr.get("id").and_then(|v| v.as_str())
                && live_key.len() == 64
                && live_key.bytes().all(|b| b.is_ascii_hexdigit())
                && d.public_key != live_key
            {
                d.public_key = live_key.to_string();
            }
            return true;
        }
        false
    }

    /// Hub learned the actual camera guard state (from /ping or a command response).
    pub fn update_peer_guard(&mut self, device_id: &str, armed: bool, now_ms: i64) -> bool {
        if let Some(d) = self.devices.iter_mut().find(|d| d.id == device_id) {
            d.last_seen_ms = now_ms;
            d.online = true;
            d.guard_armed = armed;
            d.guard_known = true;
            return true;
        }
        false
    }

    /// Rename a camera and/or change its zone on the primary device.
    pub fn rename_device(&mut self, device_id: &str, name: &str, zone: &str) -> bool {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 60 {
            return false;
        }
        if let Some(d) = self.devices.iter_mut().find(|d| d.id == device_id) {
            d.name = name.to_string();
            d.custom_name = true;
            let zone = zone.trim();
            if !zone.is_empty() && zone.chars().count() <= 40 {
                d.zone = zone.to_string();
            }
            return true;
        }
        false
    }

    pub fn mark_offline(&mut self, device_id: &str) {
        if let Some(d) = self.devices.iter_mut().find(|d| d.id == device_id) {
            d.online = false;
        }
    }

    /// Camera watchdog on the hub: marks cameras silent longer than `timeout_ms` as offline
    /// and returns names of those that just went offline (`newly_offline`) and recovered (`recovered`).
    pub fn check_camera_watchdog(
        &mut self,
        now_ms: i64,
        timeout_ms: i64,
    ) -> (Vec<String>, Vec<String>) {
        let mut newly_offline = Vec::new();
        let mut recovered = Vec::new();
        for d in self.devices.iter_mut() {
            if d.role == DeviceRole::Console {
                continue;
            }
            let silent = d.last_seen_ms > 0 && now_ms - d.last_seen_ms > timeout_ms;
            if silent && !d.watchdog_alerted {
                d.watchdog_alerted = true;
                d.online = false;
                newly_offline.push(d.name.clone());
            } else if !silent && d.watchdog_alerted {
                d.watchdog_alerted = false;
                d.online = true;
                recovered.push(d.name.clone());
            }
        }
        (newly_offline, recovered)
    }

    /// Update camera telemetry from a fresh /ping.
    pub fn update_peer_telemetry(&mut self, device_id: &str, telemetry: PeerTelemetry) -> bool {
        if let Some(d) = self.devices.iter_mut().find(|d| d.id == device_id) {
            d.telemetry = Some(telemetry);
            true
        } else {
            false
        }
    }

    /// Record a per-camera owner override for a specific camera's guard state.
    pub fn set_peer_manual_guard(&mut self, device_id: &str, armed: bool) {
        if let Some(d) = self.devices.iter_mut().find(|d| d.id == device_id) {
            d.manual_disarmed = !armed;
            d.guard_armed = armed;
            d.guard_known = true;
        }
    }

    /// Global arm/disarm clears per-camera overrides.
    pub fn reset_manual_guard_overrides(&mut self) {
        for d in &mut self.devices {
            d.manual_disarmed = false;
        }
    }

    /// Whether to auto-arm the camera on its /ping (global guard is active,
    /// zone is armed, and the owner did not manually disarm this specific camera).
    pub fn should_auto_arm_peer(&self, device_id: &str, zone_armed: bool) -> bool {
        if !self.guard_intent_armed || !zone_armed {
            return false;
        }
        self.devices
            .iter()
            .find(|d| d.id == device_id)
            .map(|d| d.guard_known && !d.guard_armed && !d.manual_disarmed)
            .unwrap_or(false)
    }

    /// Remove a camera from the system (unpair from the primary device).
    pub fn remove_device(&mut self, device_id: &str) -> bool {
        let before = self.devices.len();
        self.devices.retain(|d| d.id != device_id);
        self.successor_order.retain(|id| id != device_id);
        self.devices.len() != before
    }

    /// Accept a previously paired device from the unassigned pool into the active registry.
    pub fn accept_paired_peer(&mut self, peer: PeerDevice) {
        let is_console = peer.role == DeviceRole::Console;
        let id = peer.id.clone();
        self.devices.retain(|d| d.id != id);
        self.devices.push(peer);
        if !is_console && !self.successor_order.contains(&id) {
            self.successor_order.push(id);
        }
    }

    /// Whether the pairing window is open (one-time code is unused and unexpired).
    pub fn pairing_active(&self, now_ms: i64) -> bool {
        self.pairing
            .as_ref()
            .map(|o| o.expires_at_ms > now_ms)
            .unwrap_or(false)
    }

    /// Node adopts a ticket when pairing with the primary device: switches its role,
    /// joins the hub's system, and receives the initial successor order.
    pub fn adopt_ticket(
        &mut self,
        role: DeviceRole,
        system_id: String,
        shared_secret: String,
        epoch: u64,
        successor_order: Vec<String>,
        now_ms: i64,
    ) {
        self.local_role = role;
        self.system_id = system_id;
        self.shared_secret = shared_secret;
        self.current_epoch = epoch;
        self.successor_order = successor_order;
        self.hub_last_seen_ms = now_ms;
        self.pairing = None;
    }

    /// Import the camera registry from the previous hub when promoting a new primary:
    /// the new "brain" immediately sees all system cameras without waiting for re-pairing.
    /// Registry entries that stayed offline beyond `max_offline_ms` are removed automatically.
    /// Without this, stale duplicates (reinstalled devices, old pairings) linger for days,
    /// reappear in every status view, and keep flowing into the VPS registry with every sync.
    /// This node and successor-order members (incl. the manual hub pin target) are never pruned.
    /// Returns the removed device ids.
    pub fn prune_stale_devices(&mut self, now_ms: i64, max_offline_ms: i64) -> Vec<String> {
        let keep: std::collections::HashSet<&str> = self
            .successor_order
            .iter()
            .map(|s| s.as_str())
            .chain(std::iter::once(self.local_device_id.as_str()))
            .collect();
        let mut removed: Vec<String> = Vec::new();
        self.devices.retain(|d| {
            let keep_it = keep.contains(d.id.as_str())
                || d.last_seen_ms <= 0
                || now_ms.saturating_sub(d.last_seen_ms) < max_offline_ms;
            if !keep_it {
                removed.push(d.id.clone());
            }
            keep_it
        });
        if !removed.is_empty() {
            let gone: std::collections::HashSet<&str> =
                removed.iter().map(|s| s.as_str()).collect();
            self.peer_health
                .retain(|h| !gone.contains(h.device_id.as_str()));
        }
        removed
    }

    pub fn import_peer_directory(&mut self, peers: Vec<PeerDevice>) -> usize {
        let mut imported = 0;
        for peer in peers {
            if peer.id.trim().is_empty() || peer.role == DeviceRole::Console {
                continue;
            }
            if let Some(existing) = self.devices.iter_mut().find(|d| d.id == peer.id) {
                if peer.last_seen_ms >= existing.last_seen_ms {
                    existing.online = peer.online;
                    existing.last_seen_ms = peer.last_seen_ms;
                    if peer.guard_known {
                        existing.guard_armed = peer.guard_armed;
                        existing.guard_known = true;
                    }
                    if peer.telemetry.is_some() {
                        existing.telemetry = peer.telemetry;
                    }
                    let existing_is_placeholder =
                        existing.public_key.is_empty() || existing.public_key.starts_with("local-");
                    if !peer.public_key.is_empty()
                        && peer.public_key != existing.public_key
                        && (existing_is_placeholder || peer.epoch > existing.epoch)
                    {
                        existing.public_key = peer.public_key;
                    }
                }
                if peer.p2p_addr.is_some() {
                    existing.p2p_addr = peer.p2p_addr;
                }
                if peer.address.is_some() {
                    existing.address = peer.address;
                }
                if !existing.custom_name || peer.custom_name {
                    existing.name = peer.name;
                    existing.zone = peer.zone;
                    existing.custom_name = peer.custom_name;
                }
                // The owner-set never-arm flag is sticky across sync: an imported "true" wins,
                // an imported "false" clears only a locally unset flag (same rule as renames).
                if !existing.never_auto_arm || peer.never_auto_arm {
                    existing.never_auto_arm = peer.never_auto_arm;
                }
                // Roles change over a node's lifetime (temporary hub steps down to camera);
                // the authoritative registry merge must carry the current role.
                existing.role = peer.role;
                existing.epoch = existing.epoch.max(peer.epoch);
            } else {
                self.devices.push(peer);
            }
            imported += 1;
        }
        imported
    }

    /// Set or clear the never-arm flag (owner decision 22.12: a viewing pult is never armed
    /// by mass operations but stays manually armable). Returns true when the flag changed.
    pub fn set_never_auto_arm(&mut self, device_id: &str, value: bool) -> bool {
        if let Some(d) = self.devices.iter_mut().find(|d| d.id == device_id) {
            if d.never_auto_arm != value {
                d.never_auto_arm = value;
                return true;
            }
        }
        false
    }

    /// Devices included in mass arming: online cameras without the never-arm flag.
    pub fn mass_arm_targets(&self) -> Vec<String> {
        self.devices
            .iter()
            .filter(|d| d.online && d.role == DeviceRole::Camera && !d.never_auto_arm)
            .map(|d| d.id.clone())
            .collect()
    }

    /// Camera received a signal from the current "brain".
    pub fn note_hub_alive(&mut self, epoch: u64, now_ms: i64) -> bool {
        if epoch < self.current_epoch {
            // The old "brain" returned with a stale epoch — do not accept it as primary.
            return false;
        }
        if epoch > self.current_epoch {
            self.current_epoch = epoch;
            self.local_role = DeviceRole::Camera;
        }
        self.hub_last_seen_ms = now_ms;
        true
    }

    /// Update the successor order from the coordinator.
    pub fn set_successor_order(&mut self, order: Vec<String>) {
        self.successor_order = order;
    }

    /// Recompute `successor_order` from collective `peer_health` (block Г11).
    /// `manual_hub_id` pins an owner-selected head node at rank 0 while it is online.
    pub fn auto_rank_successors(&mut self, now_ms: i64, manual_hub_id: Option<&str>) -> bool {
        let incumbent = if self.local_role == DeviceRole::Hub {
            Some(self.local_device_id.as_str())
        } else {
            None
        };
        let mut candidates: Vec<SuccessorCandidate> = Vec::new();
        // Local node candidate.
        let local_h = self
            .peer_health
            .iter()
            .find(|h| h.device_id == self.local_device_id);
        if !self.local_device_id.is_empty() {
            let (net, inet, ap, rssi, ram, batt, plug, insuff) = match local_h {
                Some(h) => (
                    h.network.as_str(),
                    h.internet_validated,
                    h.hosting_ap,
                    h.wifi_rssi_dbm,
                    h.ram_mb,
                    h.level_pct,
                    h.plugged,
                    h.insufficient,
                ),
                None => ("unknown", false, false, 0, 0, -1, false, false),
            };
            candidates.push(SuccessorCandidate {
                device_id: self.local_device_id.clone(),
                online: true,
                internet_validated: inet || net == "cellular",
                cellular_backhaul: net == "cellular",
                hosting_ap: ap,
                on_perimeter: matches!(net, "wifi" | "ethernet") || ap,
                wifi_rssi_dbm: rssi,
                ram_mb: ram,
                battery_pct: batt,
                plugged: plug,
                insufficient: insuff,
                manual_pin: manual_hub_id == Some(self.local_device_id.as_str()),
                direct_to_hub: self.local_role == DeviceRole::Hub
                    || local_h.map(|h| h.direct_to_hub).unwrap_or(false),
                via_device_id: local_h.map(|h| h.via_device_id.clone()).unwrap_or_default(),
            });
        }
        for peer in self
            .devices
            .iter()
            .filter(|d| d.role != DeviceRole::Console)
        {
            let fresh = self
                .peer_health
                .iter()
                .find(|h| h.device_id == peer.id && now_ms - h.updated_at_ms < 120_000);
            let online = peer.online || fresh.is_some();
            let (net, inet, ap, rssi, ram, batt, plug, insuff) = match fresh {
                Some(h) => (
                    h.network.as_str(),
                    h.internet_validated,
                    h.hosting_ap,
                    h.wifi_rssi_dbm,
                    h.ram_mb,
                    h.level_pct,
                    h.plugged,
                    h.insufficient,
                ),
                None => ("unknown", false, false, 0, 0, -1, false, false),
            };
            candidates.push(SuccessorCandidate {
                device_id: peer.id.clone(),
                online,
                internet_validated: inet || net == "cellular",
                cellular_backhaul: net == "cellular",
                hosting_ap: ap,
                on_perimeter: matches!(net, "wifi" | "ethernet") || ap,
                wifi_rssi_dbm: rssi,
                ram_mb: ram,
                battery_pct: batt,
                plugged: plug,
                insufficient: insuff,
                manual_pin: manual_hub_id == Some(peer.id.as_str()),
                direct_to_hub: peer.role == DeviceRole::Hub
                    || fresh.map(|h| h.direct_to_hub).unwrap_or(false),
                via_device_id: fresh.map(|h| h.via_device_id.clone()).unwrap_or_default(),
            });
        }
        let mut ranked = rank_successor_candidates(&candidates, incumbent);
        // Dampen runner-up churn too: keep the current rank-1 unless a challenger beats it by >=800 points.
        if ranked.len() > 1 && ranked.first() == self.successor_order.first() {
            if let Some(prev_second) = self.successor_order.get(1) {
                let new_second = &ranked[1];
                if prev_second != new_second {
                    let prev_score = candidates
                        .iter()
                        .find(|c| &c.device_id == prev_second)
                        .map(score_successor)
                        .unwrap_or(i64::MIN / 2);
                    let new_score = candidates
                        .iter()
                        .find(|c| &c.device_id == new_second)
                        .map(score_successor)
                        .unwrap_or(i64::MIN / 2);
                    if prev_score > i64::MIN / 4 && new_score < prev_score + 800 {
                        if let Some(pos) = ranked.iter().position(|id| id == prev_second) {
                            ranked.swap(1, pos);
                        }
                    }
                }
            }
        }
        if ranked != self.successor_order {
            self.successor_order = ranked;
            return true;
        }
        false
    }

    /// Sync configuration from another node with split-brain protection.
    /// Returns `true` if this node stepped down from the coordinator role (`step_down`).
    pub fn sync_from_hub(
        &mut self,
        local_device_id: &str,
        from_device_id: &str,
        epoch: u64,
        order: Vec<String>,
        now_ms: i64,
    ) -> bool {
        if !order.is_empty() {
            self.successor_order = order;
        }
        if epoch > self.current_epoch {
            self.current_epoch = epoch;
            let was_hub = self.local_role == DeviceRole::Hub;
            self.local_role = DeviceRole::Camera;
            self.hub_last_seen_ms = now_ms;
            return was_hub;
        }
        if epoch == self.current_epoch && self.local_role == DeviceRole::Hub {
            // For equal epochs, the node higher in the successor order wins.
            let remote_rank = self
                .successor_order
                .iter()
                .position(|id| id == from_device_id);
            let local_rank = self
                .successor_order
                .iter()
                .position(|id| id == local_device_id);
            if let (Some(r), Some(l)) = (remote_rank, local_rank) {
                if r < l {
                    self.local_role = DeviceRole::Camera;
                    self.hub_last_seen_ms = now_ms;
                    return true;
                }
            }
        }
        false
    }

    /// Failover check: if the "brain" is silent for >45 s and this device is next in line,
    /// it takes over with an incremented epoch (split-brain protection).
    pub fn check_hub_failover(&mut self, local_device_id: &str, now_ms: i64) -> bool {
        self.check_hub_failover_reachable(local_device_id, &[], now_ms)
    }

    /// Variant accounting for peer reachability: if the first successor is also offline,
    /// the first reachable (`reachable_peer_ids`) node takes over instead of stalling the system.
    pub fn check_hub_failover_reachable(
        &mut self,
        local_device_id: &str,
        reachable_peer_ids: &[String],
        now_ms: i64,
    ) -> bool {
        if self.local_role == DeviceRole::Hub {
            return false;
        }
        let first_available = if reachable_peer_ids.is_empty() {
            self.successor_order.first()
        } else {
            self.successor_order
                .iter()
                .find(|id| reachable_peer_ids.contains(id))
        };
        let is_next_available = first_available
            .map(|id| id == local_device_id)
            .unwrap_or(false);
        let silent =
            self.hub_last_seen_ms > 0 && now_ms - self.hub_last_seen_ms > HUB_SILENCE_TIMEOUT_MS;
        if is_next_available && silent {
            // Remember the last contact time with the previous hub: it may return within 15 minutes.
            self.resumable_hub_until_ms = self
                .hub_last_seen_ms
                .saturating_add(SESSION_RESUME_WINDOW_MS);
            self.current_epoch += 1;
            self.local_role = DeviceRole::Hub;
            return true;
        }
        false
    }

    /// Temporary hub yields its role to a returning senior coordinator of the same system.
    /// Called only after verifying the iroh key/rank and `shared_secret` at the transport layer,
    /// so the outage duration is unlimited: the senior node always resumes command.
    /// Returns the new epoch (`max(current, incoming) + 1`), or 0 if this node is not a temporary hub.
    pub fn resume_previous_hub(&mut self, remote_epoch: u64, now_ms: i64) -> u64 {
        if self.local_role != DeviceRole::Hub || self.resumable_hub_until_ms == 0 {
            return 0;
        }
        self.current_epoch = self.current_epoch.max(remote_epoch) + 1;
        self.local_role = DeviceRole::Camera;
        self.hub_last_seen_ms = now_ms;
        self.resumable_hub_until_ms = 0;
        self.current_epoch
    }

    /// Returning primary hub adopts the epoch issued when the temporary hub yielded, staying primary.
    pub fn adopt_remote_epoch(&mut self, epoch: u64) -> bool {
        if self.local_role != DeviceRole::Hub || epoch <= self.current_epoch {
            return false;
        }
        self.current_epoch = epoch;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req<'a>(code: &'a str, name: &'a str, key: &'a str) -> PairingRequest<'a> {
        PairingRequest {
            code,
            device_name: name,
            public_key: key,
            address: None,
            p2p_addr: None,
            profile: None,
            role: DeviceRole::Camera,
            zone: "Основная".to_string(),
            preferred_device_id: None,
        }
    }

    #[test]
    fn pairing_respects_preferred_device_id() {
        let mut reg = DeviceRegistry::default();
        let offer = reg.create_pairing_offer(1_000);
        let mut r = req(&offer.code, "Door", "pk-1");
        r.preferred_device_id = Some("cam-keepme1".into());
        let (peer, _) = reg.accept_pairing(r, 2_000).unwrap();
        assert_eq!(peer.id, "cam-keepme1");
    }

    #[test]
    fn pairing_code_is_single_use_and_expires() {
        let mut reg = DeviceRegistry::default();
        let offer = reg.create_pairing_offer(10_000);
        assert!(
            reg.accept_pairing(req("000000", "Чужой", "pk"), 10_100)
                .is_err()
        );
        let mut garage = req(&offer.code, "Гараж", "pk-garage");
        garage.address = Some("192.168.1.5".into());
        garage.p2p_addr = Some("{\"id\":\"pk-garage\"}".into());
        garage.profile = Some(DeviceProfile {
            ram_mb: 2048,
            sdk_int: 24,
            ..DeviceProfile::default()
        });
        let (peer, ticket) = reg.accept_pairing(garage, 10_200).unwrap();
        assert_eq!(peer.name, "Гараж");
        assert_eq!(peer.p2p_addr.as_deref(), Some("{\"id\":\"pk-garage\"}"));
        assert_eq!(ticket.system_id, reg.system_id);
        assert!(ticket.config.is_some());
        assert!(
            reg.accept_pairing(req(&offer.code, "Повтор", "pk2"), 10_300)
                .is_err()
        );

        let offer2 = reg.create_pairing_offer(20_000);
        assert!(
            reg.accept_pairing(
                req(&offer2.code, "Поздний", "pk3"),
                20_000 + PAIRING_TTL_MS + 1
            )
            .is_err()
        );
    }

    #[test]
    fn offline_perimeter_assessment_tracks_os_permissions_and_location_toggle() {
        let ready = OfflinePerimeterProfile {
            ble_supported: true,
            permissions_granted: true,
            location_enabled: true,
            sta_ap_concurrency: true,
            wifi_aware_supported: false,
        };
        assert_eq!(
            assess_offline_perimeter(24, &ready).tier,
            OfflinePerimeterTier::BlePlusSilentHotspot
        );
        assert_eq!(
            assess_offline_perimeter(28, &ready).tier,
            OfflinePerimeterTier::BlePlusSilentHotspot
        );
        let modern = assess_offline_perimeter(33, &ready);
        assert_eq!(modern.tier, OfflinePerimeterTier::BlePlusPreapprovedHotspot);
        assert!(!modern.silent_hotspot_join);
        assert!(modern.experimental);

        let loc_off = OfflinePerimeterProfile {
            location_enabled: false,
            ..ready.clone()
        };
        let blocked = assess_offline_perimeter(30, &loc_off);
        assert_eq!(blocked.tier, OfflinePerimeterTier::BleOnly);
        assert!(blocked.needs_location_toggle);
        assert!(!blocked.can_host_hotspot);
        // On Android 13+ location toggle is not required for hotspot hosting.
        assert!(assess_offline_perimeter(33, &loc_off).can_host_hotspot);

        let ble_only = OfflinePerimeterProfile {
            permissions_granted: false,
            ..ready.clone()
        };
        assert_eq!(
            assess_offline_perimeter(28, &ble_only).tier,
            OfflinePerimeterTier::BleOnly
        );
        let bare = OfflinePerimeterProfile::default();
        assert_eq!(
            assess_offline_perimeter(24, &bare).tier,
            OfflinePerimeterTier::LocalOnly
        );
    }

    #[test]
    fn device_profile_from_old_server_without_offline_block_still_parses() {
        let legacy = r#"{"sdk_int":29,"webview_version":"","ram_mb":4096,"abi":"arm64-v8a","cameras":[],"codecs":[],"free_storage_mb":1000,"timezone":"UTC"}"#;
        let parsed: DeviceProfile = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.sdk_int, 29);
        assert!(!parsed.offline_perimeter.ble_supported);
        // Newer profiles serialize additively so older cores simply skip the unknown key.
        let fresh = DeviceProfile {
            sdk_int: 33,
            offline_perimeter: OfflinePerimeterProfile {
                ble_supported: true,
                ..OfflinePerimeterProfile::default()
            },
            ..DeviceProfile::default()
        };
        let json = serde_json::to_string(&fresh).unwrap();
        let mut stripped: serde_json::Value = serde_json::from_str(&json).unwrap();
        stripped
            .as_object_mut()
            .unwrap()
            .remove("offline_perimeter");
        let old_core: DeviceProfile = serde_json::from_value(stripped).unwrap();
        assert_eq!(old_core.sdk_int, 33);
    }

    #[test]
    fn re_pairing_same_key_reuses_device_id_and_custom_name() {
        let mut reg = DeviceRegistry::default();
        let offer1 = reg.create_pairing_offer(1_000);
        let (first, _) = reg
            .accept_pairing(req(&offer1.code, "M2012K11AG", "pk-same"), 1_100)
            .unwrap();
        if let Some(d) = reg.devices.iter_mut().find(|d| d.id == first.id) {
            d.name = "Гараж".to_string();
        }

        let offer2 = reg.create_pairing_offer(2_000);
        let (second, _) = reg
            .accept_pairing(req(&offer2.code, "M2012K11AG", "pk-same"), 2_100)
            .unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(second.name, "Гараж");
        assert_eq!(reg.devices.len(), 1);
        assert_eq!(reg.successor_order, vec![first.id]);
    }

    #[test]
    fn remove_device_unpairs_camera_and_successor() {
        let mut reg = DeviceRegistry::default();
        let offer = reg.create_pairing_offer(1_000);
        let (peer, _) = reg
            .accept_pairing(req(&offer.code, "Крыльцо", "pk"), 1_100)
            .unwrap();
        reg.successor_order.push(peer.id.clone());
        assert!(reg.remove_device(&peer.id));
        assert!(reg.devices.is_empty());
        assert!(reg.successor_order.is_empty());
        assert!(!reg.remove_device(&peer.id));
    }

    #[test]
    fn successor_takes_over_only_after_silence_and_old_hub_yields() {
        let mut reg = DeviceRegistry {
            local_role: DeviceRole::Camera,
            successor_order: vec!["tab-1".to_string()],
            hub_last_seen_ms: 10_000,
            ..DeviceRegistry::default()
        };
        assert!(!reg.check_hub_failover("tab-1", 10_000 + HUB_SILENCE_TIMEOUT_MS));
        assert!(reg.check_hub_failover("tab-1", 10_000 + HUB_SILENCE_TIMEOUT_MS + 1));
        assert_eq!(reg.current_epoch, 2);
        // A returning old "brain" with epoch 1 is rejected.
        assert!(!reg.note_hub_alive(1, 60_000));
        assert!(reg.note_hub_alive(2, 61_000));
    }

    #[test]
    fn ticket_includes_existing_camera_peers_without_consoles() {
        let mut reg = DeviceRegistry::default();
        let o1 = reg.create_pairing_offer(1_000);
        let mut r1 = req(&o1.code, "Крыльцо", "pk-1");
        r1.p2p_addr = Some("{\"id\":\"pk-1\"}".into());
        let (cam1, ticket1) = reg.accept_pairing(r1, 1_100).unwrap();
        assert!(ticket1.peers.is_empty());

        let o2 = reg.create_pairing_offer(2_000);
        let (_, ticket2) = reg
            .accept_pairing(req(&o2.code, "Гараж", "pk-2"), 2_100)
            .unwrap();
        assert_eq!(ticket2.peers.len(), 1);
        assert_eq!(ticket2.peers[0].id, cam1.id);
        assert_eq!(
            ticket2.peers[0].p2p_addr.as_deref(),
            Some("{\"id\":\"pk-1\"}")
        );

        let o3 = reg.create_pairing_offer(3_000);
        let mut rc = req(&o3.code, "Пульт", "pk-c");
        rc.role = DeviceRole::Console;
        let (_, ticket_console) = reg.accept_pairing(rc, 3_100).unwrap();
        assert_eq!(ticket_console.peers.len(), 2);
        assert!(
            ticket_console
                .peers
                .iter()
                .all(|p| p.role != DeviceRole::Console)
        );

        // Legacy JSON without the peers field deserializes to an empty list.
        let legacy = r#"{"system_id":"sys-1","shared_secret":"sec-1","epoch":1}"#;
        let parsed: SystemTicket = serde_json::from_str(legacy).unwrap();
        assert!(parsed.peers.is_empty());
    }

    #[test]
    fn failover_skips_offline_first_successor() {
        let mut reg = DeviceRegistry {
            local_role: DeviceRole::Camera,
            successor_order: vec!["cam-1".into(), "cam-2".into()],
            hub_last_seen_ms: 10_000,
            ..DeviceRegistry::default()
        };
        // The first in line is offline; only cam-2 is reachable, so it must take over.
        let reachable = vec!["cam-2".to_string()];
        assert!(!reg.check_hub_failover_reachable(
            "cam-1",
            &reachable,
            10_000 + HUB_SILENCE_TIMEOUT_MS + 1
        ));
        assert!(reg.check_hub_failover_reachable(
            "cam-2",
            &reachable,
            10_000 + HUB_SILENCE_TIMEOUT_MS + 1
        ));
        assert_eq!(reg.current_epoch, 2);
        assert_eq!(reg.local_role, DeviceRole::Hub);
    }

    #[test]
    fn owner_rename_survives_self_reported_directory_import() {
        // A device exports its own directory entry with its self-reported place_name after
        // every restart/handover (POCO F5 kept coming back as "POCO F3 · Main"). An owner
        // rename on this node must win over that self-report; only an imported entry that
        // itself carries an owner rename propagates.
        let mut reg = DeviceRegistry {
            local_device_id: "cam-hub".into(),
            ..DeviceRegistry::default()
        };
        let make = |name: &str, custom: bool, seen: i64| PeerDevice {
            custom_name: custom,
            id: "cam-f5".into(),
            name: name.into(),
            role: DeviceRole::Camera,
            zone: "Основная".into(),
            address: None,
            public_key: "pk".into(),
            p2p_addr: None,
            last_seen_ms: seen,
            online: true,
            watchdog_alerted: false,
            guard_armed: true,
            guard_known: true,
            manual_disarmed: false,
            never_auto_arm: false,
            epoch: 1,
            telemetry: None,
        };
        reg.import_peer_directory(vec![make("POCO F3 · Main", false, 1_000)]);
        assert_eq!(reg.devices[0].name, "POCO F3 · Main");
        assert!(reg.rename_device("cam-f5", "POCO F5", ""));
        // Restart/handover: the device re-exports its stale self-name — must not stick.
        reg.import_peer_directory(vec![make("POCO F3 · Main", false, 2_000)]);
        assert_eq!(
            reg.devices[0].name, "POCO F5",
            "self-report must not undo the owner rename"
        );
        assert!(reg.devices[0].custom_name);
        // A directory entry carrying its own owner rename (another console) propagates.
        reg.import_peer_directory(vec![make("Коттедж", true, 3_000)]);
        assert_eq!(reg.devices[0].name, "Коттедж");
        assert_eq!(reg.devices[0].zone, "Основная");
    }

    #[test]
    fn never_auto_arm_is_sticky_and_excluded_from_mass_arm() {
        let mut reg = DeviceRegistry {
            local_device_id: "cam-hub".into(),
            ..DeviceRegistry::default()
        };
        let make = |never: bool| PeerDevice {
            custom_name: false,
            id: "cam-f5".into(),
            name: "POCO F5".into(),
            role: DeviceRole::Camera,
            zone: "Main".into(),
            address: None,
            public_key: "pk".into(),
            p2p_addr: None,
            last_seen_ms: 1_000,
            online: true,
            watchdog_alerted: false,
            guard_armed: false,
            guard_known: false,
            manual_disarmed: false,
            never_auto_arm: never,
            epoch: 1,
            telemetry: None,
        };
        reg.import_peer_directory(vec![make(false)]);
        // Owner sets the flag on the hub; a device self-report without the flag must not clear it.
        assert!(reg.set_never_auto_arm("cam-f5", true));
        assert!(!reg.set_never_auto_arm("cam-f5", true), "idempotent set");
        reg.import_peer_directory(vec![make(false)]);
        assert!(
            reg.devices[0].never_auto_arm,
            "flag survives self-reported sync"
        );
        // An authoritative import carrying the flag propagates to nodes that lack it.
        let mut other = DeviceRegistry::default();
        other.import_peer_directory(vec![make(true)]);
        assert!(other.devices[0].never_auto_arm);
        // Mass arming excludes the flagged device; explicit per-device arming stays possible
        // (the flag is filtered only in mass-arm enumeration).
        assert!(reg.mass_arm_targets().is_empty());
        other.import_peer_directory(vec![PeerDevice {
            id: "cam-door".into(),
            ..make(false)
        }]);
        assert_eq!(other.mass_arm_targets(), vec!["cam-door".to_string()]);
    }

    #[test]
    fn import_peer_directory_merges_hub_cameras() {
        let mut reg = DeviceRegistry::default();
        let peer = PeerDevice {
            custom_name: false,
            id: "cam-garage".into(),
            name: "Гараж".into(),
            role: DeviceRole::Camera,
            zone: "Гараж".into(),
            address: Some("192.168.1.20".into()),
            public_key: "pk-garage".into(),
            p2p_addr: Some("{\"id\":\"abc\"}".into()),
            last_seen_ms: 1_000,
            online: true,
            watchdog_alerted: false,
            guard_armed: false,
            guard_known: false,
            manual_disarmed: false,
            never_auto_arm: false,
            epoch: 2,
            telemetry: None,
        };
        assert_eq!(reg.import_peer_directory(vec![peer.clone()]), 1);
        assert_eq!(reg.devices.len(), 1);
        assert_eq!(reg.devices[0].name, "Гараж");
        // Re-importing updates the existing entry instead of creating duplicates.
        let mut updated = peer;
        updated.name = "Гараж №2".into();
        assert_eq!(reg.import_peer_directory(vec![updated]), 1);
        assert_eq!(reg.devices.len(), 1);
        assert_eq!(reg.devices[0].name, "Гараж №2");
    }

    #[test]
    fn import_peer_directory_updates_stale_role() {
        // A temporary hub that stepped down must arrive as Camera on the next authoritative sync.
        let mut reg = DeviceRegistry::default();
        let mut stale = PeerDevice {
            custom_name: false,
            id: "cam-a".into(),
            name: "ASUS".into(),
            role: DeviceRole::Hub,
            zone: "Основная".into(),
            address: None,
            public_key: "pk-a".into(),
            p2p_addr: None,
            last_seen_ms: 1_000,
            online: true,
            watchdog_alerted: false,
            guard_armed: true,
            guard_known: true,
            manual_disarmed: false,
            never_auto_arm: false,
            epoch: 5,
            telemetry: None,
        };
        reg.import_peer_directory(vec![stale.clone()]);
        assert_eq!(reg.devices[0].role, DeviceRole::Hub);
        stale.role = DeviceRole::Camera;
        stale.last_seen_ms = 2_000;
        reg.import_peer_directory(vec![stale]);
        assert_eq!(reg.devices[0].role, DeviceRole::Camera);
    }

    #[test]
    fn adopt_ticket_switches_hub_to_camera_and_enables_failover() {
        let mut reg = DeviceRegistry::default(); // by default the node assumed it was a hub
        assert_eq!(reg.local_role, DeviceRole::Hub);
        reg.adopt_ticket(
            DeviceRole::Camera,
            "sys-hub".into(),
            "sec-hub".into(),
            1,
            vec!["cam-1".into()],
            10_000,
        );
        assert_eq!(reg.local_role, DeviceRole::Camera);
        assert_eq!(reg.system_id, "sys-hub");
        assert_eq!(reg.hub_last_seen_ms, 10_000);
        // When the hub goes silent, this node can now take over.
        assert!(reg.check_hub_failover("cam-1", 10_000 + HUB_SILENCE_TIMEOUT_MS + 1));
        assert_eq!(reg.local_role, DeviceRole::Hub);
        assert_eq!(reg.current_epoch, 2);
    }

    #[test]
    fn camera_watchdog_detects_silence_and_recovery_once() {
        let mut reg = DeviceRegistry::default();
        let offer = reg.create_pairing_offer(1_000);
        let (peer, _) = reg
            .accept_pairing(req(&offer.code, "Крыльцо", "pk-1"), 1_100)
            .unwrap();
        let t = peer.last_seen_ms + 300_001;
        let (off, rec) = reg.check_camera_watchdog(t, 300_000);
        assert_eq!(off, vec!["Крыльцо".to_string()]);
        assert!(rec.is_empty());
        // A repeated check does not send a duplicate alert.
        let (off2, _) = reg.check_camera_watchdog(t + 1_000, 300_000);
        assert!(off2.is_empty());
        // The camera came back online — the hub reports recovery once.
        reg.mark_seen(&peer.id, t + 2_000);
        let (_, rec2) = reg.check_camera_watchdog(t + 3_000, 300_000);
        assert_eq!(rec2, vec!["Крыльцо".to_string()]);
    }

    #[test]
    fn secrets_and_codes_come_from_csprng() {
        let a = DeviceRegistry::default();
        let b = DeviceRegistry::default();
        assert_ne!(a.shared_secret, b.shared_secret);
        assert_ne!(a.system_id, b.system_id);
        assert_eq!(a.shared_secret.len(), 36); // "sec-" + 32 hex chars (128 bits)
        assert!(
            a.shared_secret
                .chars()
                .skip(4)
                .all(|c| c.is_ascii_hexdigit())
        );

        let mut reg = a;
        let offer1 = reg.create_pairing_offer(1_000);
        let offer2 = reg.create_pairing_offer(1_000);
        assert_eq!(offer1.code.len(), 6);
        assert_ne!(offer1.code, offer2.code);
    }

    #[test]
    fn old_hub_steps_down_on_higher_epoch_and_config_adapts() {
        let mut old_hub = DeviceRegistry::default();
        let mut camera = DeviceRegistry {
            local_role: DeviceRole::Camera,
            current_epoch: 2,
            ..DeviceRegistry::default()
        };
        camera.set_successor_order(vec!["cam-2".into(), "cam-1".into()]);

        // A returning old hub with epoch 1 yields control to the node with epoch 2.
        assert!(old_hub.sync_from_hub(
            "cam-1",
            "cam-2",
            2,
            vec!["cam-2".into(), "cam-1".into()],
            50_000
        ));
        assert_eq!(old_hub.local_role, DeviceRole::Camera);
        assert_eq!(old_hub.current_epoch, 2);
        // On equal epochs, the junior hub yields to the senior one in order, but not vice versa.
        let mut junior = DeviceRegistry {
            local_role: DeviceRole::Hub,
            current_epoch: 2,
            successor_order: vec!["cam-1".into(), "cam-2".into()],
            ..DeviceRegistry::default()
        };
        assert!(junior.sync_from_hub(
            "cam-2",
            "cam-1",
            2,
            vec!["cam-1".into(), "cam-2".into()],
            51_000
        ));
        assert!(!old_hub.sync_from_hub(
            "cam-1",
            "cam-2",
            2,
            vec!["cam-1".into(), "cam-2".into()],
            52_000
        ));

        let weak = DeviceProfile {
            ram_mb: 2048,
            sdk_int: 24,
            codecs: vec!["h264".into()],
            timezone: "Europe/Minsk".into(),
            ..DeviceProfile::default()
        };
        let cfg = SystemConfig::for_device(2, vec!["cam-2".into()], &weak);
        assert_eq!(cfg.analysis_fps, 2);
        assert!(!cfg.prefer_webrtc);
        assert_eq!(cfg.clip_secs, 10);

        let strong = DeviceProfile {
            ram_mb: 8192,
            sdk_int: 33,
            codecs: vec!["h264".into(), "hevc".into()],
            ..DeviceProfile::default()
        };
        let cfg2 = SystemConfig::for_device(2, vec![], &strong);
        assert!(cfg2.prefer_webrtc);
        assert_eq!(cfg2.clip_secs, 15);
    }

    #[test]
    fn console_pairing_skips_camera_failover() {
        let mut reg = DeviceRegistry::default();
        let offer = reg.create_pairing_offer(1_000);
        let mut console_req = req(&offer.code, "Телефон владельца", "pk-console");
        console_req.role = DeviceRole::Console;
        let (peer, _) = reg.accept_pairing(console_req, 1_100).unwrap();
        assert_eq!(peer.role, DeviceRole::Console);
        assert!(peer.id.starts_with("con-"));
        assert!(reg.successor_order.is_empty());
    }

    #[test]
    fn three_node_failover_cascade_and_stale_hub_rejection() {
        let order = vec!["cam-1".to_string(), "cam-2".to_string()];
        let mut hub = DeviceRegistry::default();
        let mut cam1 = DeviceRegistry {
            local_role: DeviceRole::Camera,
            successor_order: order.clone(),
            hub_last_seen_ms: 1_000,
            ..DeviceRegistry::default()
        };
        let mut cam2 = DeviceRegistry {
            local_role: DeviceRole::Camera,
            successor_order: order.clone(),
            hub_last_seen_ms: 1_000,
            ..DeviceRegistry::default()
        };
        let reachable = vec!["cam-1".to_string(), "cam-2".to_string()];

        // Hub goes silent — cam-1 takes over with epoch 2.
        assert!(cam1.check_hub_failover_reachable(
            "cam-1",
            &reachable,
            1_000 + HUB_SILENCE_TIMEOUT_MS + 1
        ));
        assert_eq!(cam1.current_epoch, 2);
        // cam-2 sees the new epoch from cam-1 and does not claim the role.
        assert!(cam2.note_hub_alive(2, 50_000));
        assert!(!cam2.check_hub_failover_reachable(
            "cam-2",
            &reachable,
            50_000 + HUB_SILENCE_TIMEOUT_MS + 1
        ));
        // cam-1 also goes down: cam-2 takes over with epoch 3.
        cam2.note_hub_alive(2, 100_000);
        assert!(cam2.check_hub_failover_reachable(
            "cam-2",
            &["cam-2".to_string()],
            100_000 + HUB_SILENCE_TIMEOUT_MS + 1
        ));
        assert_eq!(cam2.current_epoch, 3);
        // Old hub with epoch 1 returns — cam-2 rejects it, and cam-1 yields to cam-2 at epoch 3.
        assert!(!cam2.note_hub_alive(1, 200_000));
        assert!(cam1.sync_from_hub("cam-1", "cam-2", 3, order.clone(), 201_000));
        assert_eq!(cam1.local_role, DeviceRole::Camera);
        assert_eq!(cam1.current_epoch, 3);
        hub.note_hub_alive(3, 202_000);
        assert_eq!(hub.local_role, DeviceRole::Camera);
    }

    #[test]
    fn returning_previous_hub_resumes_session_within_window() {
        let mut cam = DeviceRegistry {
            local_role: DeviceRole::Camera,
            successor_order: vec!["cam-1".to_string()],
            hub_last_seen_ms: 10_000,
            current_epoch: 4,
            ..DeviceRegistry::default()
        };
        assert!(cam.check_hub_failover("cam-1", 10_000 + HUB_SILENCE_TIMEOUT_MS + 1));
        assert_eq!(cam.current_epoch, 5);
        assert!(cam.resumable_hub_until_ms > 10_000);

        // Previous hub returned after 3 minutes with epoch 4: the camera yields at epoch 6.
        let now = 10_000 + 3 * 60_000;
        let adopted = cam.resume_previous_hub(4, now);
        assert_eq!(adopted, 6);
        assert_eq!(cam.local_role, DeviceRole::Camera);
        assert_eq!(cam.current_epoch, 6);
        assert_eq!(cam.resumable_hub_until_ms, 0);

        // Returning primary hub adopts epoch 6 and remains primary.
        let mut hub = DeviceRegistry {
            local_role: DeviceRole::Hub,
            current_epoch: 4,
            ..DeviceRegistry::default()
        };
        assert!(hub.adopt_remote_epoch(adopted));
        assert_eq!(hub.current_epoch, 6);
        assert_eq!(hub.local_role, DeviceRole::Hub);
        assert!(!hub.adopt_remote_epoch(5));

        // Even hours after the outage, returning to the senior hub is still possible (key verified in Kotlin).
        let mut late_cam = DeviceRegistry {
            local_role: DeviceRole::Camera,
            successor_order: vec!["cam-1".to_string()],
            hub_last_seen_ms: 10_000,
            current_epoch: 1,
            ..DeviceRegistry::default()
        };
        assert!(late_cam.check_hub_failover("cam-1", 10_000 + HUB_SILENCE_TIMEOUT_MS + 1));
        assert!(late_cam.resume_previous_hub(1, 10_000 + SESSION_RESUME_WINDOW_MS + 3_600_000) > 0);
        assert_eq!(late_cam.local_role, DeviceRole::Camera);
    }

    #[test]
    fn auto_arm_on_return_respects_manual_disarm() {
        let mut reg = DeviceRegistry {
            guard_intent_armed: true,
            devices: vec![PeerDevice {
                custom_name: false,
                id: "cam-1".into(),
                name: "Гараж".into(),
                role: DeviceRole::Camera,
                zone: "Основная".into(),
                address: None,
                public_key: "pk1".into(),
                p2p_addr: None,
                last_seen_ms: 1,
                online: false,
                watchdog_alerted: false,
                guard_armed: false,
                guard_known: true,
                manual_disarmed: false,
                never_auto_arm: false,
                epoch: 1,
                telemetry: None,
            }],
            ..DeviceRegistry::default()
        };
        // Global guard is active and the camera was not manually disarmed — arm it on return.
        assert!(reg.should_auto_arm_peer("cam-1", true));
        // Owner disarmed this camera specifically — do not arm it automatically.
        reg.set_peer_manual_guard("cam-1", false);
        assert!(!reg.should_auto_arm_peer("cam-1", true));
        // A new "Arm all" command clears the override.
        reg.reset_manual_guard_overrides();
        assert!(reg.should_auto_arm_peer("cam-1", true));
        // A disarmed zone is not armed.
        assert!(!reg.should_auto_arm_peer("cam-1", false));
    }

    #[test]
    fn pairing_ticket_carries_full_failover_package() {
        let mut cfg = SystemConfig::for_device(7, vec!["cam-2".into()], &DeviceProfile::default());
        cfg.relay_url = Some("http://203.0.113.10:3340".into());
        cfg.relay_token = Some("relay-secret".into());
        cfg.vps_host = Some("203.0.113.10".into());
        cfg.vps_active = true;
        cfg.bot_token = Some("123456:bot-secret".into());
        cfg.owner_chat_id = Some(42);

        let json = serde_json::to_value(&cfg).expect("config serializes");
        assert_eq!(json["vps_host"], "203.0.113.10");
        assert_eq!(json["vps_active"], true);
        assert_eq!(json["bot_token"], "123456:bot-secret");
        assert_eq!(json["owner_chat_id"], 42);
        assert_eq!(json["relay_url"], "http://203.0.113.10:3340");

        // Older hubs omit these fields: deserialization must stay backward-compatible.
        let legacy: SystemConfig = serde_json::from_str(
            r#"{"epoch":1,"successor_order":[],"analysis_fps":4,"prefer_webrtc":true,"clip_secs":15,"timezone":"UTC"}"#,
        )
        .expect("legacy config deserializes");
        assert_eq!(legacy.vps_host, None);
        assert!(!legacy.vps_active);
        assert_eq!(legacy.bot_token, None);
        assert_eq!(legacy.owner_chat_id, None);
    }

    #[test]
    fn handover_merges_statuses_without_losing_existing_cameras() {
        let mut senior = DeviceRegistry {
            local_role: DeviceRole::Hub,
            current_epoch: 101,
            devices: vec![
                PeerDevice {
                    custom_name: false,
                    id: "cam-1".into(),
                    name: "Door".into(),
                    role: DeviceRole::Camera,
                    zone: "Main".into(),
                    address: None,
                    public_key: "pk1".into(),
                    p2p_addr: None,
                    last_seen_ms: 1_000,
                    online: true,
                    watchdog_alerted: false,
                    guard_armed: false,
                    guard_known: false,
                    manual_disarmed: false,
                    never_auto_arm: false,
                    epoch: 101,
                    telemetry: None,
                },
                PeerDevice {
                    custom_name: false,
                    id: "cam-2".into(),
                    name: "Yard".into(),
                    role: DeviceRole::Camera,
                    zone: "Main".into(),
                    address: None,
                    public_key: "pk2".into(),
                    p2p_addr: None,
                    last_seen_ms: 1_000,
                    online: true,
                    watchdog_alerted: false,
                    guard_armed: false,
                    guard_known: false,
                    manual_disarmed: false,
                    never_auto_arm: false,
                    epoch: 101,
                    telemetry: None,
                },
            ],
            ..DeviceRegistry::default()
        };
        // Temporary hub hands over fresher status for cam-1 and a newly discovered cam-3.
        let mut fresh = senior.devices[0].clone();
        fresh.last_seen_ms = 5_000;
        fresh.guard_armed = true;
        fresh.guard_known = true;
        let mut newcomer = fresh.clone();
        newcomer.id = "cam-3".into();
        newcomer.name = "Porch".into();
        newcomer.public_key = "pk3".into();

        let count = senior.import_peer_directory(vec![fresh, newcomer]);
        assert_eq!(count, 2);
        assert_eq!(senior.devices.len(), 3);
        assert!(senior.devices[0].guard_armed && senior.devices[0].guard_known);
        // An empty handover never wipes out the senior registry.
        assert_eq!(senior.import_peer_directory(Vec::new()), 0);
        assert_eq!(senior.devices.len(), 3);
    }

    #[test]
    fn authenticated_ping_replaces_placeholder_public_key() {
        let mut reg = DeviceRegistry {
            devices: vec![PeerDevice {
                custom_name: false,
                id: "cam-1".into(),
                name: "Tablet".into(),
                role: DeviceRole::Camera,
                zone: "Main".into(),
                address: None,
                public_key: "local-P00L".into(),
                p2p_addr: None,
                last_seen_ms: 1_000,
                online: false,
                watchdog_alerted: false,
                guard_armed: false,
                guard_known: false,
                manual_disarmed: false,
                never_auto_arm: false,
                epoch: 1,
                telemetry: None,
            }],
            ..DeviceRegistry::default()
        };
        let live_key = "ab".repeat(32);
        let addr = format!("{{\"id\":\"{live_key}\",\"addrs\":[]}}");
        assert!(reg.update_peer_p2p_addr("cam-1", &addr, 2_000));
        assert_eq!(reg.devices[0].public_key, live_key);
    }

    #[test]
    fn node_health_replicates_and_caps_recent_events() {
        // Legacy JSON without peer_health and local_device_id still deserializes.
        let legacy = r#"{"system_id":"s","shared_secret":"x","local_role":"Hub","devices":[],"successor_order":[],"current_epoch":1,"pairing":null,"hub_last_seen_ms":0}"#;
        let mut restored: DeviceRegistry = serde_json::from_str(legacy).unwrap();
        assert!(restored.peer_health.is_empty());

        for i in 0..7 {
            restored.record_local_health_event("cam-a", "motion", "zone 1", 1_000 + i * 10);
        }
        let h = restored
            .peer_health
            .iter()
            .find(|h| h.device_id == "cam-a")
            .unwrap();
        assert_eq!(h.recent_events.len(), 5);
        assert_eq!(h.recent_events.first().unwrap().timestamp_ms, 1_020);

        // An older snapshot never overwrites a newer one.
        let stale = NodeHealth {
            device_id: "cam-a".into(),
            updated_at_ms: 500,
            level_pct: 10,
            plugged: false,
            insufficient: false,
            network: "wifi".into(),
            guard_armed: true,
            camera_ok: true,
            internet_validated: false,
            wifi_rssi_dbm: 0,
            ram_mb: 0,
            hosting_ap: false,
            direct_to_hub: false,
            via_device_id: String::new(),
            recent_events: vec![],
        };
        restored.update_node_health(stale);
        assert_eq!(restored.peer_health[0].updated_at_ms, 1_060);
    }

    #[test]
    fn returning_camera_higher_epoch_converges_via_ping_epoch() {
        let mut hub = DeviceRegistry {
            local_role: DeviceRole::Hub,
            current_epoch: 151,
            ..DeviceRegistry::default()
        };
        let mut cam = DeviceRegistry {
            local_role: DeviceRole::Camera,
            current_epoch: 156,
            ..DeviceRegistry::default()
        };
        // Before the camera reports its epoch, the older hub is rejected as stale.
        assert!(!cam.note_hub_alive(hub.current_epoch, 1_000));
        // Hub adopts the camera's reported epoch from POST /ping, then the camera accepts it.
        assert!(hub.adopt_remote_epoch(cam.current_epoch));
        assert_eq!(hub.current_epoch, 156);
        assert_eq!(hub.local_role, DeviceRole::Hub);
        assert!(cam.note_hub_alive(hub.current_epoch, 2_000));
        assert_eq!(cam.local_role, DeviceRole::Camera);
    }

    fn cand(id: &str, inet: bool, ap: bool, rssi: i32, ram: u32) -> SuccessorCandidate {
        SuccessorCandidate {
            device_id: id.into(),
            online: true,
            internet_validated: inet,
            cellular_backhaul: false,
            hosting_ap: ap,
            on_perimeter: true,
            wifi_rssi_dbm: rssi,
            ram_mb: ram,
            battery_pct: 80,
            plugged: true,
            insufficient: false,
            manual_pin: false,
            direct_to_hub: false,
            via_device_id: String::new(),
        }
    }

    #[test]
    fn direct_hub_link_beats_relayed_peer() {
        let mut direct = cand("direct", true, false, -70, 4_096);
        direct.direct_to_hub = true;
        direct.plugged = false;
        let mut relayed = cand("relayed", true, false, -55, 8_192);
        relayed.via_device_id = "cam-middle".into();
        let ranked = rank_successor_candidates(&[relayed, direct], None);
        assert_eq!(ranked.first().map(String::as_str), Some("direct"));
    }

    #[test]
    fn internet_backhaul_and_ram_beat_old_tablet() {
        // Paired first, but 2 GB RAM, no internet and weak Wi-Fi: must not outrank F5 with 4G.
        let tablet = cand("asus", false, false, -82, 2_048);
        let f5 = cand("f5", true, false, -65, 8_192);
        let f3 = cand("f3", false, true, -55, 8_192);
        let ranked =
            rank_successor_candidates(&[tablet.clone(), f5.clone(), f3.clone()], Some("asus"));
        assert_eq!(ranked, vec!["f3", "f5", "asus"]);

        // Router dies: F5 loses home Wi-Fi (off perimeter) -> F3 hosting the emergency AP leads.
        let mut f5_away = f5.clone();
        f5_away.on_perimeter = false;
        f5_away.internet_validated = false;
        let ranked_outage = rank_successor_candidates(&[tablet.clone(), f5_away, f3], Some("f5"));
        assert_eq!(ranked_outage.first().map(String::as_str), Some("f3"));
    }

    #[test]
    fn hysteresis_keeps_incumbent_until_clear_upgrade() {
        let hub = cand("f3", true, false, -60, 8_192);
        let mut challenger = cand("f5", true, false, -50, 8_192);
        challenger.plugged = false;
        challenger.battery_pct = 95;
        // Small Wi-Fi/power advantage (<1500 points): keep the current hub to avoid flapping.
        let ranked = rank_successor_candidates(&[challenger.clone(), hub.clone()], Some("f3"));
        assert_eq!(ranked.first().map(String::as_str), Some("f3"));

        // Incumbent loses validated internet while challenger has 4G: switch immediately.
        let mut hub_no_inet = hub.clone();
        hub_no_inet.internet_validated = false;
        let ranked_loss = rank_successor_candidates(&[challenger, hub_no_inet], Some("f3"));
        assert_eq!(ranked_loss.first().map(String::as_str), Some("f5"));
    }

    #[test]
    fn manual_owner_pin_overrides_automatic_ranking() {
        let mut pinned = cand("asus", false, false, -85, 2_048);
        pinned.manual_pin = true;
        let f5 = cand("f5", true, false, -55, 8_192);
        let ranked = rank_successor_candidates(&[f5, pinned], Some("f5"));
        assert_eq!(ranked.first().map(String::as_str), Some("asus"));
    }

    #[test]
    fn low_ram_tablet_loses_to_stronger_phone_unless_alone_or_pinned() {
        // Live bench scenario from diag.jsonl: F3 at 31% on weak USB, F5 at 75% battery, ASUS at 100% wall power.
        let mut asus = cand("asus", true, false, -55, 2_048);
        asus.plugged = true;
        asus.battery_pct = 100;
        let mut f5 = cand("f5", true, false, -69, 11_160);
        f5.plugged = false;
        f5.battery_pct = 75;
        let mut f3 = cand("f3", true, false, -70, 7_521);
        f3.insufficient = true;
        f3.battery_pct = 31;

        let ranked = rank_successor_candidates(&[asus.clone(), f5.clone(), f3.clone()], Some("f3"));
        assert_ne!(ranked.first().map(String::as_str), Some("asus"));
        assert!(score_successor(&f5) > score_successor(&asus));
        assert!(score_successor(&f3) > score_successor(&asus));
        // Hysteresis keeps the stronger 8 GB incumbent F3 rather than flapping to F5 for a minor gain.
        assert_eq!(ranked.first().map(String::as_str), Some("f3"));

        // If F5 and F3 are offline, the alive tablet still takes over rather than leaving no hub.
        let mut asus_only = asus.clone();
        asus_only.online = true;
        let mut f5_off = f5.clone();
        f5_off.online = false;
        let mut f3_off = f3.clone();
        f3_off.online = false;
        assert_eq!(
            rank_successor_candidates(&[asus_only, f5_off, f3_off], None)
                .first()
                .map(String::as_str),
            Some("asus")
        );

        // Cellular backhaul outranks every home-Wi-Fi node when the router has internet.
        let mut f5_4g = f5;
        f5_4g.cellular_backhaul = true;
        f5_4g.internet_validated = false;
        f5_4g.on_perimeter = false;
        assert!(score_successor(&f5_4g) > score_successor(&asus) + 10_000);
    }
}
