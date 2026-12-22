//! Unified 0.1 core orchestrator: guard mode, active alerts, self-learning, PIN, and journal.
//! State is persisted atomically to survive backgrounding, process termination, and reboots.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::adaptive::{AdaptiveProfile, TuningResult};
use crate::journal::{EventJournal, JournalEntry};
use crate::motion::{CELL_COUNT, MotionGrid};
use crate::security::{LockoutDecision, RateLimiter};
use crate::settings::{DeviceSettings, SettingsStore};
use crate::storage::{CleanupReport, EventStorage, StorageQuota};

pub const MERGE_WINDOW_MS: i64 = 60_000;
/// Motion-family alerts with no activity for this long end on their own (AlertStatus::Expired).
pub const ALERT_EXPIRE_MS: i64 = 2 * 3_600_000;
/// Registry entries offline longer than this are pruned automatically.
pub const DEVICE_MAX_OFFLINE_MS: i64 = 72 * 3_600_000;
/// How often the automatic registry prune runs.
pub const REGISTRY_PRUNE_INTERVAL_MS: i64 = 3_600_000;
/// Quiet period after which the detector adopts the static scene as the new long-term reference.
pub const QUIET_REBASELINE_MS: i64 = 30 * 60_000;
pub const WARN_MASKED_RATIO: f32 = 0.85;

static ID_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum GuardMode {
    Off,
    Arming { until_ms: i64 },
    Armed { since_ms: i64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlertStatus {
    Active,
    Confirmed,
    FalseAlarm,
    Disarmed,
    /// The event ended on its own (no activity for a long while). The owner is not obliged to
    /// press "All fine" on every alert; stale motion alerts must not pile up as "active".
    Expired,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveAlert {
    pub id: String,
    pub kind: String,
    pub started_at_ms: i64,
    pub last_seen_ms: i64,
    pub status: AlertStatus,
    pub snapshot: Option<String>,
    pub videos: Vec<String>,
    pub emergency_recording: bool,
    #[serde(default)]
    pub emergency_since_ms: Option<i64>,
    /// Set once the automatic emergency clip finishes so an unacknowledged alert does not restart it.
    #[serde(default)]
    pub auto_emergency_done: bool,
    #[serde(with = "serde_alert_cells")]
    pub changed_cells: [u64; 3],
    pub hour: u8,
    pub base_ratio: f32,
    pub previous_false_id: Option<String>,
    /// Telegram `(chat_id, message_id)` pairs carrying this alert's inline buttons (no media).
    #[serde(default)]
    pub telegram_messages: Vec<(i64, i64)>,
}

mod serde_alert_cells {
    use super::*;

    pub fn serialize<S: serde::Serializer>(data: &[u64; 3], s: S) -> Result<S::Ok, S::Error> {
        data.as_slice().serialize(s)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<[u64; 3], D::Error> {
        let v = Vec::<u64>::deserialize(d)?;
        if v.len() != 3 {
            return Err(serde::de::Error::invalid_length(v.len(), &"3 элемента"));
        }
        Ok([v[0], v[1], v[2]])
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RuntimeEvent {
    GuardArmed,
    GuardDisarmed,
    ArmCancelled,
    AlertStarted(String),
    AlertUpdated(String),
}

#[derive(Debug, Clone, PartialEq)]
pub enum PinAttempt {
    Unlocked,
    Disarmed,
    Wrong { pause_ms: i64 },
    Wait { remaining_ms: i64 },
    NoPinConfigured,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedRuntime {
    guard: GuardMode,
    alerts: Vec<ActiveAlert>,
    adaptive: AdaptiveProfile,
    pending_telegram_edits: Vec<String>,
    #[serde(default)]
    devices: crate::devices::DeviceRegistry,
    /// Zones disarmed while overall system guard is active (empty list — all zones are armed).
    #[serde(default)]
    disarmed_zones: Vec<String>,
    /// Owner profile with sites and unassigned devices.
    #[serde(default)]
    profile: crate::sites::OwnerProfile,
}

impl Default for PersistedRuntime {
    fn default() -> Self {
        Self {
            guard: GuardMode::Off,
            alerts: Vec::new(),
            adaptive: AdaptiveProfile::default(),
            pending_telegram_edits: Vec::new(),
            devices: crate::devices::DeviceRegistry::default(),
            disarmed_zones: Vec::new(),
            profile: crate::sites::OwnerProfile::default(),
        }
    }
}

pub struct CoreRuntime {
    root: PathBuf,
    pub settings: DeviceSettings,
    pub guard: GuardMode,
    pub alerts: Vec<ActiveAlert>,
    pub adaptive: AdaptiveProfile,
    pub grid: MotionGrid,
    pub pin_limiter: RateLimiter,
    pub hearing: crate::night::NightHearing,
    pub tamper: crate::tamper::TamperDetector,
    pub devices: crate::devices::DeviceRegistry,
    /// Owner profile and site directory (0.1 multi-site support).
    pub profile: crate::sites::OwnerProfile,
    /// Zones disarmed while overall system guard is active (spec 5.11: zone-based guard).
    pub disarmed_zones: Vec<String>,
    /// Latest thumbnails of remote cameras (in-memory only, for the grid on the "brain").
    pub peer_thumbs: std::collections::HashMap<String, String>,
    pub pending_telegram_edits: Vec<String>,
    /// Start timestamp of the current video recording (in-memory only, reported by the Android layer).
    pub recording_started_at_ms: Option<i64>,
    /// Whether Telegram is currently reachable (in-memory only, reported by the Android layer).
    pub connection_online: bool,
    /// Number of alerts waiting to be resent in the persistent queue.
    pub pending_telegram_count: usize,
    /// Anti-noise notification engine (T1–T4 tiers, soft/hard escalation, flap detection).
    /// In-memory: after a restart the machine re-evaluates; transitions are journaled by callers.
    pub notify: crate::notify::NotifyEngine,
    /// Last time a motion candidate was auto-filtered as illumination-only (in-memory throttle).
    last_filtered_at_ms: i64,
    /// Last automatic registry prune (in-memory throttle).
    last_registry_prune_ms: i64,
    /// Start of the current quiet period (no motion, no active alerts); after QUIET_REBASELINE_MS
    /// the detector adopts the static scene as the new long-term reference.
    quiet_since_ms: i64,
    settings_store: SettingsStore,
    state_path: PathBuf,
    journal: EventJournal,
    storage: EventStorage,
}

impl CoreRuntime {
    pub fn open(root: impl Into<PathBuf>) -> io::Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        let settings_store = SettingsStore::new(root.join("settings.json"));
        let settings = settings_store.load()?;
        let state_path = root.join("runtime_state.json");
        let persisted = if state_path.exists() {
            let raw = fs::read_to_string(&state_path)?;
            serde_json::from_str(&raw).unwrap_or_default()
        } else {
            PersistedRuntime::default()
        };
        let mut grid = MotionGrid::new(settings.motion_config());
        grid.set_masked_cells(settings.masked_cells);
        let hearing = crate::night::NightHearing::new(settings.night_config);
        let journal = EventJournal::new(&root, 2_000)?;
        let storage = EventStorage::new(
            &root,
            StorageQuota {
                quota_bytes: settings.quota_mb * 1024 * 1024,
                high_watermark_percent: 95,
            },
        )?;

        let notify_engine = crate::notify::NotifyEngine::new(settings.notify.clone());
        Ok(Self {
            root,
            settings,
            guard: persisted.guard,
            alerts: persisted.alerts,
            adaptive: persisted.adaptive,
            grid,
            pin_limiter: RateLimiter::new(3, 1_000, 60_000),
            hearing,
            tamper: crate::tamper::TamperDetector::default(),
            devices: persisted.devices,
            profile: persisted.profile,
            disarmed_zones: persisted.disarmed_zones,
            peer_thumbs: std::collections::HashMap::new(),
            pending_telegram_edits: persisted.pending_telegram_edits,
            recording_started_at_ms: None,
            connection_online: true,
            pending_telegram_count: 0,
            notify: notify_engine,
            last_filtered_at_ms: 0,
            last_registry_prune_ms: 0,
            quiet_since_ms: 0,
            settings_store,
            state_path,
            journal,
            storage,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn journal(&self) -> &EventJournal {
        &self.journal
    }

    pub fn storage(&self) -> &EventStorage {
        &self.storage
    }

    /// Arm or disarm a zone (while overall system guard is active).
    pub fn set_zone_armed(&mut self, zone: &str, armed: bool) -> io::Result<()> {
        let zone = zone.trim();
        if zone.is_empty() {
            return Ok(());
        }
        let present = self.disarmed_zones.iter().any(|z| z == zone);
        if armed && present {
            self.disarmed_zones.retain(|z| z != zone);
            self.persist()?;
        } else if !armed && !present {
            self.disarmed_zones.push(zone.to_string());
            self.persist()?;
        }
        Ok(())
    }

    pub fn is_zone_armed(&self, zone: &str) -> bool {
        !self.disarmed_zones.iter().any(|z| z == zone)
    }

    /// Atomically persist guard and self-learning state.
    pub fn persist(&self) -> io::Result<()> {
        let payload = PersistedRuntime {
            guard: self.guard,
            alerts: self.alerts.clone(),
            adaptive: self.adaptive.clone(),
            pending_telegram_edits: self.pending_telegram_edits.clone(),
            devices: self.devices.clone(),
            disarmed_zones: self.disarmed_zones.clone(),
            profile: self.profile.clone(),
        };
        let tmp = self.state_path.with_extension("json.tmp");
        let data = serde_json::to_string(&payload)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        fs::write(&tmp, data)?;
        fs::rename(&tmp, &self.state_path)
    }

    fn sync_detector_config(&mut self, hour: u8, now_ms: i64) {
        let mut cfg = self.settings.motion_config();
        cfg.min_changed_ratio = self
            .adaptive
            .effective_ratio(hour, now_ms, cfg.min_changed_ratio);
        self.grid.set_config(cfg);
    }

    /// Background service tick: completes the countdown based on absolute time and starts emergency recording
    /// if nobody responded to the alert within the configured timeout.
    pub fn tick(&mut self, now_ms: i64) -> Vec<RuntimeEvent> {
        let mut events = Vec::new();
        if let GuardMode::Arming { until_ms } = self.guard {
            if now_ms >= until_ms {
                self.guard = GuardMode::Armed { since_ms: until_ms };
                self.devices.guard_intent_armed = true;
                self.devices.reset_manual_guard_overrides();
                let _ = self.journal.append(&JournalEntry {
                    event_id: format!("sys-arm-{now_ms}"),
                    timestamp_ms: now_ms,
                    place: self.settings.place_name.clone(),
                    kind: "system".to_string(),
                    snapshot: None,
                    video: None,
                    reason: Some("arm_delay_elapsed".to_string()),
                });
                events.push(RuntimeEvent::GuardArmed);
            }
        }
        let auto_ms = i64::from(self.settings.auto_emergency_secs) * 1_000;
        for alert in self.alerts.iter_mut() {
            // Motion-family alerts that saw no activity for two hours are over — the owner is not
            // obliged to acknowledge every event. Without this, "active alerts" grows without bound
            // and drowns the status headline and notification panels. Tamper alerts stay manual.
            let motion_family = alert.kind == "motion"
                || alert.kind.starts_with("peer:")
                || alert.kind.starts_with("dark_light");
            if alert.status == AlertStatus::Active
                && motion_family
                && now_ms.saturating_sub(alert.last_seen_ms) >= ALERT_EXPIRE_MS
            {
                alert.status = AlertStatus::Expired;
                alert.emergency_recording = false;
                alert.emergency_since_ms = None;
                let _ = self.journal.append(&JournalEntry {
                    event_id: format!("sys-autoexpire-{}", alert.id),
                    timestamp_ms: now_ms,
                    place: self.settings.place_name.clone(),
                    kind: "system".to_string(),
                    snapshot: alert.snapshot.clone(),
                    video: None,
                    reason: Some("auto_expired".to_string()),
                });
                events.push(RuntimeEvent::AlertUpdated(alert.id.clone()));
            }
            if auto_ms > 0
                && alert.status == AlertStatus::Active
                && !alert.emergency_recording
                && !alert.auto_emergency_done
                && now_ms - alert.started_at_ms >= auto_ms
            {
                alert.emergency_recording = true;
                alert.emergency_since_ms = Some(now_ms);
                let _ = self.journal.append(&JournalEntry {
                    event_id: format!("sys-autoemerg-{}", alert.id),
                    timestamp_ms: now_ms,
                    place: self.settings.place_name.clone(),
                    kind: "system".to_string(),
                    snapshot: alert.snapshot.clone(),
                    video: None,
                    reason: None,
                });
                events.push(RuntimeEvent::AlertUpdated(alert.id.clone()));
            }
            // Emergency recording is bounded: 15 minutes for unconfirmed alerts, 30 minutes after the
            // last motion for confirmed ones. The alert stays in history; the camera returns to the ring buffer.
            if alert.emergency_recording {
                let limit_ms = if alert.status == AlertStatus::Confirmed {
                    30 * 60_000
                } else {
                    15 * 60_000
                };
                let since = *alert
                    .emergency_since_ms
                    .get_or_insert_with(|| now_ms.min(alert.started_at_ms + auto_ms));
                // Unconfirmed clips are hard-capped from the emergency start: rolling `last_seen`
                // (continuous motion or exposure hunting) must not extend them indefinitely.
                // Confirmed clips follow the last real motion instead.
                let active_until = if alert.status == AlertStatus::Confirmed {
                    alert.last_seen_ms
                } else {
                    since
                };
                if now_ms - active_until >= limit_ms {
                    alert.emergency_recording = false;
                    alert.emergency_since_ms = None;
                    alert.auto_emergency_done = true;
                    let _ = self.journal.append(&JournalEntry {
                        event_id: format!("sys-autoemerg-stop-{}", alert.id),
                        timestamp_ms: now_ms,
                        place: self.settings.place_name.clone(),
                        kind: "system".to_string(),
                        snapshot: alert.snapshot.clone(),
                        video: None,
                        reason: Some("auto_emergency_expired".to_string()),
                    });
                    events.push(RuntimeEvent::AlertUpdated(alert.id.clone()));
                }
            }
        }
        // Automatic registry maintenance: entries offline for days are stale duplicates
        // (reinstalled devices, old pairings). No matter which peer re-introduces them, they die
        // here within DEVICE_MAX_OFFLINE_MS and stop flowing into the VPS registry.
        if now_ms.saturating_sub(self.last_registry_prune_ms) >= REGISTRY_PRUNE_INTERVAL_MS {
            self.last_registry_prune_ms = now_ms;
            let removed = self
                .devices
                .prune_stale_devices(now_ms, DEVICE_MAX_OFFLINE_MS);
            if !removed.is_empty() {
                let _ = self.journal.append(&JournalEntry {
                    event_id: format!("sys-prune-{now_ms}"),
                    timestamp_ms: now_ms,
                    place: self.settings.place_name.clone(),
                    kind: "system".to_string(),
                    snapshot: None,
                    video: None,
                    reason: Some(format!("registry_prune:{}", removed.join(","))),
                });
                let _ = self.persist();
            }
        }
        if !events.is_empty() {
            let _ = self.persist();
        }
        events
    }

    pub fn request_arm(&mut self, now_ms: i64, exit_delay_secs: u32) -> io::Result<()> {
        // Record the owner's intent to arm immediately, before the countdown finishes.
        self.devices.guard_intent_armed = true;
        self.guard = GuardMode::Arming {
            until_ms: now_ms + i64::from(exit_delay_secs) * 1_000,
        };
        self.persist()
    }

    pub fn arm_now(&mut self, now_ms: i64) -> io::Result<()> {
        self.arm_now_with_reason(now_ms, "local_or_remote")
    }

    pub fn arm_now_with_reason(&mut self, now_ms: i64, reason: &str) -> io::Result<()> {
        self.guard = GuardMode::Armed { since_ms: now_ms };
        self.devices.guard_intent_armed = true;
        self.devices.reset_manual_guard_overrides();
        let _ = self.journal.append(&JournalEntry {
            event_id: format!("sys-arm-now-{now_ms}"),
            timestamp_ms: now_ms,
            place: self.settings.place_name.clone(),
            kind: "system".to_string(),
            snapshot: None,
            video: None,
            reason: Some(reason.to_string()),
        });
        self.persist()
    }

    pub fn cancel_arm(&mut self) -> io::Result<Option<RuntimeEvent>> {
        if matches!(self.guard, GuardMode::Arming { .. }) {
            self.guard = GuardMode::Off;
            self.devices.guard_intent_armed = false;
            self.persist()?;
            return Ok(Some(RuntimeEvent::ArmCancelled));
        }
        Ok(None)
    }

    /// Frame processing: creates or merges an alert when armed; only updates the grid when disarmed.
    pub fn process_frame(
        &mut self,
        gray: &[u8],
        width: usize,
        height: usize,
        hour: u8,
        now_ms: i64,
    ) -> Option<ActiveAlert> {
        self.sync_detector_config(hour, now_ms);
        let result = self.grid.process_frame(gray, width, height)?;
        let dark_light = if self.settings.night_enabled {
            crate::night::detect_dark_light(
                &self.settings.night_config,
                self.grid.last_prev_mean_luma(),
                result.mean_luma,
                result.illumination_shift,
                result.is_motion,
            )
        } else {
            None
        };
        if let Some(event) = dark_light {
            let kind = match event {
                crate::night::DarkLightEvent::LightTurnedOn => "dark_light_on",
                crate::night::DarkLightEvent::MovingLightSpot => "dark_light_spot",
            };
            if let Some(alert) = self.record_event(
                kind,
                hour,
                now_ms,
                result.changed_cells,
                self.settings.motion_config().min_changed_ratio,
            ) {
                return Some(alert);
            }
        }
        // Quiet-period reference refresh (owner decision): after 30 minutes without motion or
        // active alerts the long-term reference adopts the current static scene in one step, so
        // slow seasonal illumination drift never accumulates into false alerts.
        let has_active_alert = self.alerts.iter().any(|a| a.status == AlertStatus::Active);
        if result.is_motion || has_active_alert || self.quiet_since_ms == 0 {
            self.quiet_since_ms = now_ms;
        } else if now_ms.saturating_sub(self.quiet_since_ms) >= QUIET_REBASELINE_MS {
            self.grid.rebaseline();
            self.quiet_since_ms = now_ms;
            let _ = self.journal.append(&JournalEntry {
                event_id: format!("sys-rebaseline-{now_ms}"),
                timestamp_ms: now_ms,
                place: self.settings.place_name.clone(),
                kind: "system".to_string(),
                snapshot: None,
                video: None,
                reason: Some("quiet_rebaseline".to_string()),
            });
        }
        if !result.is_motion {
            if matches!(self.guard, GuardMode::Armed { .. })
                && self.grid.last_rejection() == Some("illumination_shift")
                && now_ms - self.last_filtered_at_ms >= 300_000
            {
                self.last_filtered_at_ms = now_ms;
                let _ = self.journal.append(&JournalEntry {
                    event_id: format!("filtered-{now_ms}"),
                    timestamp_ms: now_ms,
                    place: self.settings.place_name.clone(),
                    kind: "filtered_motion".to_string(),
                    snapshot: None,
                    video: None,
                    reason: Some("illumination_shift".to_string()),
                });
            }
            return None;
        }
        if !matches!(self.guard, GuardMode::Armed { .. }) {
            return None;
        }

        let base_ratio = self.settings.motion_config().min_changed_ratio;
        if let Some(active) = self
            .alerts
            .iter_mut()
            .find(|a| a.status == AlertStatus::Active && now_ms - a.last_seen_ms <= MERGE_WINDOW_MS)
        {
            active.last_seen_ms = now_ms;
            active.changed_cells = result.changed_cells;
            let updated = active.clone();
            let _ = self.persist();
            return Some(updated);
        }

        let previous_false = self
            .alerts
            .iter()
            .filter(|a| a.status == AlertStatus::FalseAlarm)
            .max_by_key(|a| a.started_at_ms)
            .map(|a| a.id.clone());
        let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
        let alert = ActiveAlert {
            id: format!("a{now_ms}-{seq}"),
            kind: "motion".to_string(),
            started_at_ms: now_ms,
            last_seen_ms: now_ms,
            status: AlertStatus::Active,
            snapshot: None,
            videos: Vec::new(),
            emergency_recording: false,
            emergency_since_ms: None,
            auto_emergency_done: false,
            changed_cells: result.changed_cells,
            hour: hour % 24,
            base_ratio,
            previous_false_id: previous_false,
            telegram_messages: Vec::new(),
        };
        self.push_alert(alert.clone());
        let _ = self.journal.append(&JournalEntry {
            event_id: alert.id.clone(),
            timestamp_ms: now_ms,
            place: self.settings.place_name.clone(),
            kind: alert.kind.clone(),
            snapshot: None,
            video: None,
            reason: None,
        });
        let _ = self.persist();
        Some(alert)
    }

    /// Append a new alert, keeping the vec bounded. Eviction prefers the oldest
    /// resolved alert (false alarm / expired / disarmed / confirmed): those are
    /// history, while Active ones still drive recording, notifications and expiry.
    /// Only an all-Active overflow evicts the oldest Active entry.
    fn push_alert(&mut self, alert: ActiveAlert) {
        self.alerts.push(alert);
        if self.alerts.len() > 100 {
            let evict = self
                .alerts
                .iter()
                .position(|a| a.status != AlertStatus::Active)
                .unwrap_or(0);
            self.alerts.remove(evict);
        }
    }

    /// Sound level from the platform layer (no audio recording): a spike is journaled and turns on the flashlight for motion verification.
    /// Only subsequent motion in the frame raises an alert.
    pub fn process_sound_level(&mut self, level_db: f32, hour: u8, now_ms: i64) -> bool {
        if !self.settings.night_hearing {
            return false;
        }
        let minutes = ((now_ms / 60_000) % 1440).max(0) as u16;
        if !self.settings.night_schedule.is_night(minutes) {
            return false;
        }
        let res = self.hearing.process_level(hour, level_db, now_ms);
        if res.is_spike && matches!(self.guard, GuardMode::Armed { .. }) {
            let _ = self.journal.append(&JournalEntry {
                event_id: format!("snd-{now_ms}"),
                timestamp_ms: now_ms,
                place: self.settings.place_name.clone(),
                kind: "night_sound".to_string(),
                snapshot: None,
                video: None,
                reason: Some("wrong_pin".to_string()),
            });
            true
        } else {
            false
        }
    }

    /// Accelerometer sample: when armed, a sharp impact or tilt raises a tamper alert.
    pub fn process_motion_sample(
        &mut self,
        x: f32,
        y: f32,
        z: f32,
        now_ms: i64,
    ) -> Option<ActiveAlert> {
        if !matches!(self.guard, GuardMode::Armed { .. }) {
            self.tamper.reset();
            return None;
        }
        let kind = self.tamper.process_sample(x, y, z, now_ms)?;
        let hour = ((now_ms / 3_600_000) % 24).max(0) as u8;
        let alert = self.record_event("tamper", hour, now_ms, [0; 3], 0.0)?;
        if let Some(a) = self.alerts.last_mut() {
            a.kind = match kind {
                crate::tamper::TamperKind::Moved => "tamper_moved".to_string(),
                crate::tamper::TamperKind::Impact => "tamper_impact".to_string(),
                crate::tamper::TamperKind::FreeFall => "tamper_freefall".to_string(),
            };
            let updated = a.clone();
            let local_id = self.devices.local_device_id.clone();
            self.devices.record_local_health_event(
                &local_id,
                &updated.kind,
                "accelerometer",
                now_ms,
            );
            let _ = self.persist();
            return Some(updated);
        }
        Some(alert)
    }

    /// Create an alert of another kind (e.g., "light in the dark") or merge it with an active one.
    pub fn record_event(
        &mut self,
        kind: &str,
        hour: u8,
        now_ms: i64,
        changed_cells: [u64; 3],
        base_ratio: f32,
    ) -> Option<ActiveAlert> {
        if !matches!(self.guard, GuardMode::Armed { .. }) {
            return None;
        }
        if let Some(active) = self
            .alerts
            .iter_mut()
            .find(|a| a.status == AlertStatus::Active && now_ms - a.last_seen_ms <= MERGE_WINDOW_MS)
        {
            active.last_seen_ms = now_ms;
            return active.clone().into();
        }
        let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
        let alert = ActiveAlert {
            id: format!("a{now_ms}-{seq}"),
            kind: kind.to_string(),
            started_at_ms: now_ms,
            last_seen_ms: now_ms,
            status: AlertStatus::Active,
            snapshot: None,
            videos: Vec::new(),
            emergency_recording: false,
            emergency_since_ms: None,
            auto_emergency_done: false,
            changed_cells,
            hour: hour % 24,
            base_ratio,
            previous_false_id: None,
            telegram_messages: Vec::new(),
        };
        self.push_alert(alert.clone());
        let _ = self.journal.append(&JournalEntry {
            event_id: alert.id.clone(),
            timestamp_ms: now_ms,
            place: self.settings.place_name.clone(),
            kind: alert.kind.clone(),
            snapshot: None,
            video: None,
            reason: None,
        });
        let _ = self.persist();
        Some(alert)
    }

    pub fn attach_snapshot(&mut self, alert_id: &str, path: String) -> io::Result<()> {
        if let Some(alert) = self.alerts.iter_mut().find(|a| a.id == alert_id) {
            alert.snapshot = Some(path);
            self.persist()?;
        }
        Ok(())
    }

    pub fn attach_video(&mut self, alert_id: &str, path: String) -> io::Result<()> {
        if let Some(alert) = self.alerts.iter_mut().find(|a| a.id == alert_id) {
            alert.videos.push(path);
            self.persist()?;
        }
        Ok(())
    }

    pub fn mark_false_alarm(
        &mut self,
        alert_id: &str,
        now_ms: i64,
    ) -> Result<TuningResult, String> {
        let alert = self
            .alerts
            .iter_mut()
            .find(|a| a.id == alert_id)
            .ok_or_else(|| "Событие не найдено".to_string())?;
        if alert.status == AlertStatus::FalseAlarm {
            return Err("Событие уже отмечено ложным".to_string());
        }
        alert.status = AlertStatus::FalseAlarm;
        alert.emergency_recording = false;
        let hour = alert.hour;
        let base = alert.base_ratio;
        let cells = alert.changed_cells;
        let result = self.adaptive.mark_false_alarm(hour, base, cells, now_ms);
        if !self.pending_telegram_edits.contains(&alert_id.to_string()) {
            self.pending_telegram_edits.push(alert_id.to_string());
        }
        let _ = self.persist();
        Ok(result)
    }

    /// Bulk-close accumulated alerts: update the self-learning threshold once using the latest event.
    pub fn mark_all_false_alarms(&mut self, now_ms: i64) -> usize {
        let mut latest: Option<(u8, f32, [u64; 3])> = None;
        let mut count = 0;
        for alert in &mut self.alerts {
            if matches!(alert.status, AlertStatus::Active | AlertStatus::Confirmed) {
                alert.status = AlertStatus::FalseAlarm;
                alert.emergency_recording = false;
                latest = Some((alert.hour, alert.base_ratio, alert.changed_cells));
                if !self.pending_telegram_edits.contains(&alert.id) {
                    self.pending_telegram_edits.push(alert.id.clone());
                }
                count += 1;
            }
        }
        if let Some((hour, base, cells)) = latest {
            self.adaptive.mark_false_alarm(hour, base, cells, now_ms);
        }
        if count > 0 {
            let _ = self.persist();
        }
        count
    }

    pub fn undo_false_alarm(&mut self, alert_id: &str) -> Result<(), String> {
        let alert = self
            .alerts
            .iter_mut()
            .find(|a| a.id == alert_id)
            .ok_or_else(|| "Событие не найдено".to_string())?;
        if alert.status != AlertStatus::FalseAlarm {
            return Err("Событие не отмечено ложным".to_string());
        }
        alert.status = AlertStatus::Active;
        self.adaptive.undo_false_alarm(alert.hour);
        if !self.pending_telegram_edits.contains(&alert_id.to_string()) {
            self.pending_telegram_edits.push(alert_id.to_string());
        }
        let _ = self.persist();
        Ok(())
    }

    pub fn confirm_alert(&mut self, alert_id: &str) -> Result<(), String> {
        let alert = self
            .alerts
            .iter_mut()
            .find(|a| a.id == alert_id)
            .ok_or_else(|| "Событие не найдено".to_string())?;
        if alert.status == AlertStatus::FalseAlarm || alert.status == AlertStatus::Disarmed {
            return Err("Тревога уже закрыта".to_string());
        }
        alert.status = AlertStatus::Confirmed;
        alert.emergency_recording = true;
        alert.emergency_since_ms = None;
        alert.auto_emergency_done = false;
        let _ = self.persist();
        Ok(())
    }

    pub fn stop_emergency_recording(&mut self, alert_id: &str) -> io::Result<()> {
        if let Some(alert) = self.alerts.iter_mut().find(|a| a.id == alert_id) {
            alert.emergency_recording = false;
            self.persist()?;
        }
        Ok(())
    }

    /// Verify PIN to unlock management without disarming (shared attempt rate limiter).
    pub fn verify_pin(
        &mut self,
        pin: &str,
        has_pin: bool,
        now_ms: i64,
        verify_hash: impl FnOnce(&str) -> bool,
    ) -> PinAttempt {
        if !has_pin {
            return PinAttempt::NoPinConfigured;
        }
        if let LockoutDecision::Wait { remaining_ms } = self.pin_limiter.check(now_ms) {
            return PinAttempt::Wait { remaining_ms };
        }
        if verify_hash(pin) {
            self.pin_limiter.record_success();
            PinAttempt::Unlocked
        } else {
            let pause_ms = self.pin_limiter.record_failure(now_ms);
            let _ = self.journal.append(&JournalEntry {
                event_id: format!("sec-pin-{now_ms}"),
                timestamp_ms: now_ms,
                place: self.settings.place_name.clone(),
                kind: "system".to_string(),
                snapshot: None,
                video: None,
                reason: Some("wrong_pin".to_string()),
            });
            PinAttempt::Wrong { pause_ms }
        }
    }

    /// Disarm with PIN verification via a platform callback (the hash lives in Keystore).
    pub fn verify_pin_and_disarm(
        &mut self,
        pin: &str,
        has_pin: bool,
        now_ms: i64,
        verify_hash: impl FnOnce(&str) -> bool,
    ) -> io::Result<PinAttempt> {
        if !has_pin {
            self.disarm(now_ms)?;
            return Ok(PinAttempt::NoPinConfigured);
        }
        match self.verify_pin(pin, has_pin, now_ms, verify_hash) {
            PinAttempt::Unlocked => {
                self.disarm(now_ms)?;
                Ok(PinAttempt::Disarmed)
            }
            other => Ok(other),
        }
    }

    /// Log a camera disarm that occurred without an owner command.
    pub fn note_unauthorized_disarm(&self, device_id: &str, now_ms: i64) {
        let _ = self.journal.append(&JournalEntry {
            event_id: format!("sec-unauth-disarm-{device_id}-{now_ms}"),
            timestamp_ms: now_ms,
            place: self.settings.place_name.clone(),
            kind: "system".to_string(),
            snapshot: None,
            video: None,
            reason: Some(format!("unauthorized_disarm:{device_id}")),
        });
    }

    pub fn disarm(&mut self, now_ms: i64) -> io::Result<()> {
        self.disarm_with_reason(now_ms, "local_or_remote")
    }

    pub fn disarm_with_reason(&mut self, now_ms: i64, reason: &str) -> io::Result<()> {
        self.guard = GuardMode::Off;
        self.devices.guard_intent_armed = false;
        for alert in self.alerts.iter_mut() {
            if alert.status == AlertStatus::Active || alert.status == AlertStatus::Confirmed {
                alert.status = AlertStatus::Disarmed;
                alert.emergency_recording = false;
            }
        }
        let _ = self.journal.append(&JournalEntry {
            event_id: format!("sys-disarm-{now_ms}"),
            timestamp_ms: now_ms,
            place: self.settings.place_name.clone(),
            kind: "system".to_string(),
            snapshot: None,
            video: None,
            reason: Some(reason.to_string()),
        });
        self.persist()
    }

    /// Save settings: returns a warning if ≥85% of cells are masked.
    pub fn update_settings(
        &mut self,
        next: DeviceSettings,
    ) -> Result<(Vec<crate::settings::RestartReason>, bool), String> {
        let masked = next.masked_count();
        if masked == CELL_COUNT {
            return Err(
                "Нельзя закрыть все 144 клетки — камера перестанет видеть движение".to_string(),
            );
        }
        let reasons = self.settings.restart_reasons(&next);
        let warn = (masked as f32 / CELL_COUNT as f32) >= WARN_MASKED_RATIO;
        self.settings_store.save(&next).map_err(|e| e.to_string())?;
        self.grid.set_masked_cells(next.masked_cells);
        self.settings = next;
        Ok((reasons, warn))
    }

    /// Updates only the place name and persists settings (used when adopting a head-node snapshot).
    pub fn set_place_name(&mut self, place_name: &str) -> Result<(), String> {
        let trimmed = place_name.trim();
        if trimmed.is_empty() {
            return Ok(());
        }
        let mut next = self.settings.clone();
        next.place_name = trimmed.to_string();
        self.settings_store.save(&next).map_err(|e| e.to_string())?;
        self.settings = next;
        Ok(())
    }

    /// Registers the current system in the owner profile as a site (on first launch)
    /// and updates its cached camera registry and network fingerprint.
    /// Returns `true` if state changed and needs to be persisted to disk.
    pub fn sync_profile_site(
        &mut self,
        default_site_name: &str,
        network_hint: Option<crate::sites::SiteNetworkHint>,
        hub_ip: Option<String>,
        hub_p2p: Option<String>,
        now_ms: i64,
    ) -> bool {
        let sys_id = self.devices.system_id.clone();
        if !self.profile.sites.iter().any(|s| s.system_id == sys_id) {
            let name = if !self.settings.place_name.trim().is_empty() {
                self.settings.place_name.trim().to_string()
            } else {
                default_site_name.trim().to_string()
            };
            let _ = self
                .profile
                .create_site(&name, &sys_id, &self.devices.shared_secret);
        }
        if let Some(site) = self
            .profile
            .sites
            .iter_mut()
            .find(|s| s.system_id == sys_id)
        {
            if site.shared_secret != self.devices.shared_secret {
                site.shared_secret = self.devices.shared_secret.clone();
            }
        }
        let peers: Vec<_> = self
            .devices
            .devices
            .iter()
            .filter(|d| d.role != crate::devices::DeviceRole::Console)
            .cloned()
            .collect();
        let place = self.settings.place_name.clone();
        let guard_armed = !matches!(self.guard, GuardMode::Off);
        let epoch = self.devices.current_epoch;
        let hint = network_hint.or_else(|| {
            self.profile
                .sites
                .iter()
                .find(|s| s.system_id == sys_id)
                .and_then(|s| s.network_hint.clone())
        });
        let unchanged = self
            .profile
            .sites
            .iter()
            .find(|s| s.system_id == sys_id)
            .map(|s| {
                s.epoch == epoch
                    && s.peers == peers
                    && s.place_name == place
                    && s.guard_armed == guard_armed
                    && s.network_hint == hint
                    && (now_ms - s.last_seen_ms) < 60_000
            })
            .unwrap_or(false);
        if unchanged {
            return false;
        }
        if self
            .profile
            .update_site_state(crate::sites::SiteStateUpdate {
                system_id: &sys_id,
                epoch,
                peers,
                place_name: &place,
                guard_armed,
                network_hint: hint,
                now_ms,
            })
        {
            if let Some(site) = self
                .profile
                .sites
                .iter_mut()
                .find(|s| s.system_id == sys_id)
            {
                if site.hub_ip.is_none() {
                    site.hub_ip = hub_ip;
                }
                if site.hub_p2p.is_none() {
                    site.hub_p2p = hub_p2p;
                }
            }
            return true;
        }
        false
    }

    /// Enforces the configured ring quota without touching segments younger than 2 minutes
    /// or media files still queued for cloud upload.
    pub fn enforce_quota(&self, now_ms: i64) -> io::Result<CleanupReport> {
        enforce_quota_for_root(&self.root, self.settings.quota_mb, now_ms)
    }
}

/// Lock-free ring cleanup entry point so callers can release the runtime mutex before disk I/O.
pub fn enforce_quota_for_root(
    root: &Path,
    quota_mb: u64,
    now_ms: i64,
) -> io::Result<CleanupReport> {
    let backup = crate::backup::BackupStore::new(root).load();
    let protected: std::collections::HashSet<PathBuf> = backup
        .queue
        .iter()
        .filter(|task| task.attempts < 3 && now_ms - task.created_at_ms < 6 * 3_600_000)
        .map(|task| PathBuf::from(&task.local_path))
        .collect();
    let storage = EventStorage::new(
        root,
        StorageQuota {
            quota_bytes: quota_mb * 1024 * 1024,
            high_watermark_percent: 95,
        },
    )?;
    storage.enforce_quota_with_protection(quota_mb * 1024 * 1024, now_ms, 120_000, &protected)
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::devices::PeerDevice;

    fn gray_frame(base: u8, rect: Option<(usize, usize, usize, usize)>) -> Vec<u8> {
        let (w, h) = (160usize, 90usize);
        let mut px = vec![base; w * h];
        if let Some((rx, ry, rw, rh)) = rect {
            for y in ry..(ry + rh).min(h) {
                for x in rx..(rx + rw).min(w) {
                    px[y * w + x] = 235;
                }
            }
        }
        px
    }

    #[test]
    fn stale_motion_alerts_expire_without_owner_action() {
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        rt.arm_now(1_000).unwrap();
        // Two frames with a moving object create a motion alert (first frame is candidate only).
        rt.process_frame(&gray_frame(100, None), 160, 90, 14, 1_000);
        rt.process_frame(&gray_frame(100, Some((60, 20, 40, 50))), 160, 90, 14, 1_500);
        let alert = rt
            .process_frame(&gray_frame(100, Some((60, 20, 40, 50))), 160, 90, 14, 2_000)
            .expect("confirmed alert");
        assert_eq!(alert.status, AlertStatus::Active);
        // No activity for two hours: the alert ends on its own instead of piling up as "active".
        rt.tick(2_000 + ALERT_EXPIRE_MS + 1);
        let expired = rt.alerts.iter().find(|a| a.id == alert.id).unwrap();
        assert_eq!(expired.status, AlertStatus::Expired);
        assert!(!expired.emergency_recording);
        // Tamper alerts are not motion-family: they stay until the owner reacts.
        rt.record_event("tamper_impact", 14, 2_000 + ALERT_EXPIRE_MS, [0; 3], 0.07);
        rt.tick(2_000 + 2 * ALERT_EXPIRE_MS);
        let tamper = rt
            .alerts
            .iter()
            .find(|a| a.kind == "tamper_impact")
            .unwrap();
        assert_eq!(tamper.status, AlertStatus::Active);
    }

    #[test]
    fn new_alert_stays_identifiable_when_alert_vec_is_full() {
        // The JNI layer detects "new alert" by checking identity + fresh started_at_ms of
        // the LAST vec entry, because alerts.len() cannot be used: the 100-entry cap evicts
        // on push and keeps the length constant once the vec is full. POCO F3 hub regression:
        // a saturated vec made every new alert look like "motion continues", so the app
        // silently skipped the snapshot/notification pipeline for ~21 hours.
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        rt.arm_now(1_000).unwrap();
        // Fill the alert vec to its 100-entry cap; spacing beyond the merge window so each
        // event becomes its own alert instead of merging into the previous one.
        for i in 0..100 {
            let t = 1_000 + i as i64 * (MERGE_WINDOW_MS + 1);
            rt.record_event("motion", 14, t, [0; 3], 0.07);
        }
        assert_eq!(rt.alerts.len(), 100);
        // Motion on the saturated vec must still surface as a brand-new last alert.
        let base = 1_000 + 100 * (MERGE_WINDOW_MS + 1);
        rt.process_frame(&gray_frame(100, None), 160, 90, 14, base);
        rt.process_frame(
            &gray_frame(100, Some((60, 20, 40, 50))),
            160,
            90,
            14,
            base + 500,
        );
        let alert = rt
            .process_frame(
                &gray_frame(100, Some((60, 20, 40, 50))),
                160,
                90,
                14,
                base + 1_000,
            )
            .expect("confirmed alert on a saturated alert vec");
        assert_eq!(rt.alerts.len(), 100, "cap keeps the vec at 100 entries");
        let last = rt.alerts.last().unwrap();
        assert_eq!(last.id, alert.id, "new alert must be the last vec entry");
        assert_eq!(last.started_at_ms, base + 1_000);
        assert_eq!(last.status, AlertStatus::Active);
    }

    #[test]
    fn alert_cap_evicts_resolved_alerts_before_active_ones() {
        // The 100-entry cap must not silently drop an Active alert while resolved
        // history (false alarms, expired entries) is still occupying the vec.
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        rt.arm_now(1_000).unwrap();
        for i in 0..100 {
            let t = 1_000 + i as i64 * (MERGE_WINDOW_MS + 1);
            rt.record_event("motion", 14, t, [0; 3], 0.07);
        }
        let oldest_active_id = rt.alerts[0].id.clone();
        rt.alerts[0].status = AlertStatus::Active;
        for a in rt.alerts.iter_mut().skip(1) {
            a.status = AlertStatus::FalseAlarm;
        }
        rt.record_event(
            "motion",
            14,
            1_000 + 200 * (MERGE_WINDOW_MS + 1),
            [0; 3],
            0.07,
        );
        assert_eq!(rt.alerts.len(), 100);
        assert!(
            rt.alerts.iter().any(|a| a.id == oldest_active_id),
            "overflow must evict resolved history before an Active alert"
        );
        assert_eq!(
            rt.alerts
                .iter()
                .filter(|a| a.status == AlertStatus::FalseAlarm)
                .count(),
            98
        );
    }

    #[test]
    fn quiet_period_rebaseline_is_recorded() {
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        rt.arm_now(1_000).unwrap();
        let scene = gray_frame(100, None);
        rt.process_frame(&scene, 160, 90, 14, 1_000);
        // 30 quiet minutes: the reference adopts the current scene in one step, with a journal mark.
        rt.process_frame(&scene, 160, 90, 14, 1_000 + QUIET_REBASELINE_MS + 1);
        let recent = rt.journal.recent(5).unwrap();
        assert!(
            recent
                .iter()
                .any(|e| e.reason.as_deref() == Some("quiet_rebaseline")),
            "quiet-period refresh must be visible in the journal"
        );
        // Motion resets the quiet clock: two consecutive candidate frames confirm motion,
        // so the next refresh is a full quiet period away.
        let moving = gray_frame(100, Some((60, 20, 40, 50)));
        rt.process_frame(&moving, 160, 90, 14, 2_000 + QUIET_REBASELINE_MS);
        rt.process_frame(&moving, 160, 90, 14, 3_000 + QUIET_REBASELINE_MS);
        assert!(
            rt.quiet_since_ms == 3_000 + QUIET_REBASELINE_MS,
            "motion must reset the quiet clock"
        );
    }

    #[test]
    fn registry_corpses_are_pruned_automatically() {
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        rt.devices.local_device_id = "cam-self".to_string();
        rt.devices.successor_order = vec!["cam-self".to_string(), "cam-pinned".to_string()];
        let mut corpse = PeerDevice {
            custom_name: false,
            id: "cam-corpse".to_string(),
            name: "Old duplicate".to_string(),
            role: crate::devices::DeviceRole::Camera,
            zone: String::new(),
            address: None,
            public_key: "k".to_string(),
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
        };
        let mut fresh = corpse.clone();
        fresh.id = "cam-fresh".to_string();
        fresh.last_seen_ms = 299_950_000;
        fresh.online = true;
        corpse.id = "cam-corpse".to_string();
        rt.devices.devices = vec![corpse, fresh];
        // First tick starts the throttle clock; the second tick (>= 1 h later) prunes.
        // Timestamps are large so the corpse is well beyond the 72 h offline limit.
        assert!(rt.tick(300_000_000).is_empty());
        rt.tick(300_000_000 + REGISTRY_PRUNE_INTERVAL_MS + 1);
        let ids: Vec<&str> = rt.devices.devices.iter().map(|d| d.id.as_str()).collect();
        assert!(ids.contains(&"cam-fresh"), "fresh peer must stay");
        assert!(
            !ids.contains(&"cam-corpse"),
            "corpse offline for days must be pruned"
        );
    }

    #[test]
    fn arming_survives_process_restart_and_expired_deadline_arms_immediately() {
        let tmp = TempDir::new().unwrap();
        {
            let mut rt = CoreRuntime::open(tmp.path()).unwrap();
            rt.request_arm(10_000, 60).unwrap();
            assert_eq!(rt.tick(69_999), vec![]);
        }
        // The process was "killed" at second 30 and restarted at second 75: the countdown must finish immediately.
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        assert_eq!(rt.tick(75_000), vec![RuntimeEvent::GuardArmed]);
        assert_eq!(rt.guard, GuardMode::Armed { since_ms: 70_000 });
    }

    #[test]
    fn cancel_arm_and_double_request_do_not_trap_user() {
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        rt.request_arm(1_000, 60).unwrap();
        rt.request_arm(2_000, 60).unwrap();
        assert_eq!(rt.cancel_arm().unwrap(), Some(RuntimeEvent::ArmCancelled));
        assert_eq!(rt.tick(500_000), vec![]);
        assert_eq!(rt.guard, GuardMode::Off);
        assert_eq!(rt.cancel_arm().unwrap(), None);
    }

    #[test]
    fn unlock_pin_does_not_disarm_and_disarm_survives_restart() {
        let tmp = TempDir::new().unwrap();
        {
            let mut rt = CoreRuntime::open(tmp.path()).unwrap();
            rt.arm_now(1_000).unwrap();
            // Correct PIN unlocks management, but guard stays active.
            assert_eq!(
                rt.verify_pin("1234", true, 2_000, |p| p == "1234"),
                PinAttempt::Unlocked
            );
            assert_eq!(rt.guard, GuardMode::Armed { since_ms: 1_000 });
            rt.verify_pin_and_disarm("1234", true, 3_000, |p| p == "1234")
                .unwrap();
            assert_eq!(rt.guard, GuardMode::Off);
        }
        let rt = CoreRuntime::open(tmp.path()).unwrap();
        assert_eq!(rt.guard, GuardMode::Off);
    }

    #[test]
    fn zone_guard_persists_disarmed_zone_across_reopen() {
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        assert!(rt.is_zone_armed("Гостиная"));
        rt.set_zone_armed("Гостиная", false).unwrap();
        assert!(!rt.is_zone_armed("Гостиная"));
        assert!(rt.is_zone_armed("Прихожая"));
        drop(rt);

        let mut reopened = CoreRuntime::open(tmp.path()).unwrap();
        assert!(!reopened.is_zone_armed("Гостиная"));
        reopened.set_zone_armed("Гостиная", true).unwrap();
        assert!(reopened.is_zone_armed("Гостиная"));
    }

    #[test]
    fn unanswered_alert_switches_to_emergency_recording_after_timeout() {
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        rt.arm_now(0).unwrap();
        rt.process_frame(&gray_frame(100, None), 160, 90, 14, 1_000);
        rt.process_frame(&gray_frame(100, Some((60, 20, 40, 50))), 160, 90, 14, 1_500);
        let alert = rt
            .process_frame(&gray_frame(100, Some((60, 20, 40, 50))), 160, 90, 14, 2_000)
            .unwrap();
        assert_eq!(rt.tick(181_999), vec![]);
        assert!(!rt.alerts[0].emergency_recording);
        assert_eq!(
            rt.tick(182_000),
            vec![RuntimeEvent::AlertUpdated(alert.id.clone())]
        );
        assert!(rt.alerts[0].emergency_recording);
        // A repeated tick does not duplicate the event, and "All clear" stops recording.
        assert_eq!(rt.tick(190_000), vec![]);
        rt.mark_false_alarm(&alert.id, 195_000).unwrap();
        assert!(!rt.alerts[0].emergency_recording);
    }

    #[test]
    fn unconfirmed_emergency_recording_auto_stops_after_fifteen_minutes() {
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        rt.arm_now(0).unwrap();
        rt.process_frame(&gray_frame(100, None), 160, 90, 14, 1_000);
        rt.process_frame(&gray_frame(100, Some((60, 20, 40, 50))), 160, 90, 14, 1_500);
        let alert = rt
            .process_frame(&gray_frame(100, Some((60, 20, 40, 50))), 160, 90, 14, 2_000)
            .unwrap();
        assert!(
            rt.tick(182_000)
                .contains(&RuntimeEvent::AlertUpdated(alert.id.clone()))
        );
        assert!(rt.alerts[0].emergency_recording);
        assert_eq!(rt.tick(182_000 + 15 * 60_000 - 1), vec![]);
        assert!(rt.alerts[0].emergency_recording);
        assert_eq!(
            rt.tick(182_000 + 15 * 60_000),
            vec![RuntimeEvent::AlertUpdated(alert.id.clone())]
        );
        assert!(!rt.alerts[0].emergency_recording);
        assert!(rt.alerts.iter().all(|a| !a.emergency_recording));
        // The alert stays Active in history, but subsequent ticks must not restart emergency recording.
        assert_eq!(rt.tick(182_000 + 15 * 60_000 + 2_000), vec![]);
        assert!(!rt.alerts[0].emergency_recording);
        assert_eq!(rt.tick(182_000 + 60 * 60_000), vec![]);
        assert!(!rt.alerts[0].emergency_recording);
    }

    #[test]
    fn unconfirmed_emergency_recording_ignores_rolling_last_seen() {
        // Continuous motion keeps refreshing last_seen; the unconfirmed clip must still
        // stop 15 minutes after the emergency started (owner decision 21.12).
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        rt.arm_now(0).unwrap();
        rt.process_frame(&gray_frame(100, None), 160, 90, 14, 1_000);
        rt.process_frame(&gray_frame(100, Some((60, 20, 40, 50))), 160, 90, 14, 1_500);
        rt.process_frame(&gray_frame(100, Some((20, 50, 40, 40))), 160, 90, 14, 2_000);
        // Continuous motion afterwards: alternating position so each pair re-confirms,
        // every frame merges into the single active alert (30 s gaps stay inside the window).
        let mut t = 32_000;
        let mut flip = false;
        while t < 182_000 {
            let rect = if flip {
                (60, 20, 40, 50)
            } else {
                (20, 50, 40, 40)
            };
            rt.process_frame(&gray_frame(100, Some(rect)), 160, 90, 14, t);
            flip = !flip;
            t += 30_000;
        }
        let alert = rt.alerts[0].clone();
        assert!(
            rt.tick(182_000)
                .contains(&RuntimeEvent::AlertUpdated(alert.id.clone()))
        );
        assert!(rt.alerts[0].emergency_recording);
        // Motion keeps arriving after the emergency started, pushing last_seen to +10 minutes.
        for i in 1..=20 {
            let rect = if i % 2 == 0 {
                (60, 20, 40, 50)
            } else {
                (20, 50, 40, 40)
            };
            rt.process_frame(
                &gray_frame(100, Some(rect)),
                160,
                90,
                14,
                182_000 + i * 30_000,
            );
        }
        assert_eq!(rt.alerts[0].last_seen_ms, 182_000 + 600_000);
        // The stop still fires at 15 minutes from the emergency start, not from last motion.
        assert_eq!(
            rt.tick(182_000 + 15 * 60_000),
            vec![RuntimeEvent::AlertUpdated(alert.id.clone())]
        );
        assert!(!rt.alerts[0].emergency_recording);
        assert!(rt.alerts[0].auto_emergency_done);
    }

    #[test]
    fn confirmed_emergency_recording_stops_thirty_minutes_after_last_motion() {
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        rt.arm_now(0).unwrap();
        rt.process_frame(&gray_frame(100, None), 160, 90, 14, 1_000);
        rt.process_frame(&gray_frame(100, Some((60, 20, 40, 50))), 160, 90, 14, 1_500);
        let alert = rt
            .process_frame(&gray_frame(100, Some((60, 20, 40, 50))), 160, 90, 14, 2_000)
            .unwrap();
        rt.confirm_alert(&alert.id).unwrap();
        assert_eq!(rt.tick(2_000 + 30 * 60_000 - 1), vec![]);
        assert!(rt.alerts[0].emergency_recording);
        assert_eq!(
            rt.tick(2_000 + 30 * 60_000),
            vec![RuntimeEvent::AlertUpdated(alert.id.clone())]
        );
        assert!(!rt.alerts[0].emergency_recording);
        assert_eq!(rt.alerts[0].status, AlertStatus::Confirmed);
    }

    #[test]
    fn false_alarm_cap_undo_and_merge_window() {
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        rt.arm_now(0).unwrap();
        let empty = gray_frame(100, None);
        let person = gray_frame(100, Some((60, 20, 40, 50)));
        rt.process_frame(&empty, 160, 90, 14, 1_000);
        rt.process_frame(&person, 160, 90, 14, 1_500);
        let first = rt.process_frame(&person, 160, 90, 14, 2_000).unwrap();
        // Repeated motion 10 s later belongs to the same event.
        let merged = rt.process_frame(&person, 160, 90, 14, 12_000).unwrap();
        assert_eq!(first.id, merged.id);
        assert_eq!(rt.alerts.len(), 1);

        for _ in 0..15 {
            let _ = rt.mark_false_alarm(&first.id, 13_000);
            let _ = rt.undo_false_alarm(&first.id);
        }
        // Alternating mark/undo does not accumulate the threshold.
        assert!(rt.adaptive.extra_for_hour(14, 13_000) < 0.0051);
        let tuning = rt.mark_false_alarm(&first.id, 13_000).unwrap();
        assert!(!tuning.reached_cap);

        // New motion after dismissal creates a new event linked to the false alarm.
        rt.process_frame(&empty, 160, 90, 14, 75_000);
        rt.process_frame(&person, 160, 90, 14, 79_500);
        let next = rt.process_frame(&person, 160, 90, 14, 80_000).unwrap();
        assert_ne!(next.id, first.id);
        assert_eq!(next.previous_false_id, Some(first.id));
        assert!((rt.adaptive.effective_ratio(14, 80_000, 0.07) - 0.075).abs() < 1e-5);
    }

    #[test]
    fn guard_intent_and_disarm_reasons_are_persisted() {
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        assert!(!rt.devices.guard_intent_armed);

        rt.arm_now_with_reason(1_000, "owner_pin").unwrap();
        assert!(rt.devices.guard_intent_armed);
        assert!(matches!(rt.guard, GuardMode::Armed { .. }));

        rt.note_unauthorized_disarm("cam-1", 2_000);
        rt.disarm_with_reason(3_000, "telegram").unwrap();
        assert!(!rt.devices.guard_intent_armed);
        assert!(matches!(rt.guard, GuardMode::Off));

        let reopened = CoreRuntime::open(tmp.path()).unwrap();
        assert!(!reopened.devices.guard_intent_armed);
        let journal = crate::journal::EventJournal::new(tmp.path(), 2_000).unwrap();
        let entries = journal.recent(5).unwrap();
        assert_eq!(entries[0].reason.as_deref(), Some("telegram"));
        assert!(
            entries
                .iter()
                .any(|e| e.reason.as_deref() == Some("unauthorized_disarm:cam-1"))
        );
        assert!(
            entries
                .iter()
                .any(|e| e.reason.as_deref() == Some("owner_pin"))
        );
    }

    #[test]
    fn delayed_arm_sets_guard_intent_and_cancel_clears_it() {
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();

        rt.request_arm(1_000, 60).unwrap();
        assert!(rt.devices.guard_intent_armed);
        rt.cancel_arm().unwrap();
        assert!(!rt.devices.guard_intent_armed);

        rt.request_arm(2_000, 60).unwrap();
        let reopened = CoreRuntime::open(tmp.path()).unwrap();
        assert!(reopened.devices.guard_intent_armed);

        rt.tick(62_000);
        assert!(matches!(rt.guard, GuardMode::Armed { .. }));
        assert!(rt.devices.guard_intent_armed);

        rt.note_unauthorized_disarm("cam-1", 63_000);
        let journal = crate::journal::EventJournal::new(tmp.path(), 2_000).unwrap();
        let entries = journal.recent(5).unwrap();
        assert!(
            entries
                .iter()
                .any(|e| e.reason.as_deref() == Some("arm_delay_elapsed"))
        );
        assert!(
            entries
                .iter()
                .any(|e| e.reason.as_deref() == Some("unauthorized_disarm:cam-1"))
        );
    }

    #[test]
    fn wrong_pin_backoff_blocks_even_correct_pin_temporarily() {
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        rt.arm_now(0).unwrap();
        for i in 0..4 {
            let res = rt
                .verify_pin_and_disarm("0000", true, i * 10, |p| p == "1234")
                .unwrap();
            if i < 3 {
                assert_eq!(res, PinAttempt::Wrong { pause_ms: 0 });
            } else {
                assert_eq!(res, PinAttempt::Wrong { pause_ms: 1_000 });
            }
        }
        // During the cooldown even the correct PIN is rejected with an honest timer (locked from 30 ms to 1030 ms).
        let res = rt
            .verify_pin_and_disarm("1234", true, 40, |p| p == "1234")
            .unwrap();
        assert_eq!(res, PinAttempt::Wait { remaining_ms: 990 });
        let res = rt
            .verify_pin_and_disarm("1234", true, 1_030, |p| p == "1234")
            .unwrap();
        assert_eq!(res, PinAttempt::Disarmed);
        assert_eq!(rt.guard, GuardMode::Off);
    }

    #[test]
    fn night_hearing_and_dark_light_follow_schedule() {
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        let cfg = DeviceSettings {
            night_hearing: true,
            night_schedule: crate::night::NightSchedule {
                start_min: 0,
                end_min: 24 * 60 - 1,
            },
            ..DeviceSettings::default()
        };
        rt.update_settings(cfg).unwrap();
        assert!(!rt.process_sound_level(40.0, 2, 10_000)); // guard is off
        rt.arm_now(0).unwrap();
        for i in 0..15 {
            assert!(!rt.process_sound_level(35.0, 2, 20_000 + i * 1_000));
        }
        assert!(rt.process_sound_level(65.0, 2, 40_000)); // sudden rustle in the dark

        // Sudden light turning on in a dark room — dark_light_on alert.
        let dark = gray_frame(8, None);
        rt.process_frame(&dark, 160, 90, 2, 50_000);
        let lit = gray_frame(180, None);
        let ev = rt.process_frame(&lit, 160, 90, 2, 51_000);
        assert!(ev.is_some());
        assert_eq!(ev.unwrap().kind, "dark_light_on");
    }

    #[test]
    fn all_cells_masked_is_rejected_and_90_percent_warns() {
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        let all = DeviceSettings {
            masked_cells: [u64::MAX; 3],
            ..DeviceSettings::default()
        };
        assert!(rt.update_settings(all).is_err());

        let most = DeviceSettings {
            masked_cells: [u64::MAX, u64::MAX, 0x1FFF],
            ..DeviceSettings::default()
        };
        let (_, warn) = rt.update_settings(most).unwrap();
        assert!(warn);
        assert_eq!(rt.grid.masked_count(), 141);
    }
}
