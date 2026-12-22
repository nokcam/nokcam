//! Notification tiering and escalation state machine (anti-noise model).
//!
//! Industry model: Contact ID event classes (1xx alarm / 2xx supervisory / 3xx trouble with a
//! paired restoral) + Nagios soft/hard state machine and flap detection. Every check-based signal
//! passes through `evaluate`; only the soft->hard escalation produces one push, and recovery
//! produces exactly one restoral. Transient blips stay in the journal (T3). The engine is pure
//! state and works without Telegram: transports consume `NotifyOut::Push`, callers persist
//! `NotifyOut::Journal` rows locally.
//!
//! Defaults follow the acceptance checklist: a device silent for 3 minutes stays silent,
//! at ~10 minutes (silent_after) it escalates to exactly one T2 alarm, recovery sends one restoral.

use std::collections::{HashMap, VecDeque};

use serde::{Deserialize, Serialize};

/// Event criticality tier (Contact ID mapping: T1 ~ 1xx, T2 ~ 3xx, T3 ~ 2xx, T4 ~ debug).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tier {
    T1,
    T2,
    T3,
    T4,
}

impl Tier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::T1 => "T1",
            Self::T2 => "T2",
            Self::T3 => "T3",
            Self::T4 => "T4",
        }
    }
}

/// Which threshold group a check key belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckGroup {
    Device,
    Server,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Thresholds {
    /// Continuous failure time after which the key escalates to HARD (seconds).
    #[serde(default = "default_device_silent_after")]
    pub silent_after_sec: u32,
    /// Cadence of counted retry attempts while SOFT (seconds).
    #[serde(default = "default_retry_interval")]
    pub retry_interval_sec: u32,
    /// Number of failed retries that also triggers HARD (whichever comes first).
    #[serde(default = "default_device_max_attempts")]
    pub max_attempts: u32,
    /// Platform may attempt self-heal on SOFT failures (journal-only signal).
    #[serde(default = "default_true")]
    pub autoheal: bool,
}

const fn default_device_silent_after() -> u32 {
    600
}
const fn default_server_silent_after() -> u32 {
    1800
}
const fn default_retry_interval() -> u32 {
    60
}
const fn default_device_max_attempts() -> u32 {
    10
}
const fn default_server_max_attempts() -> u32 {
    15
}
const fn default_true() -> bool {
    true
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            silent_after_sec: default_device_silent_after(),
            retry_interval_sec: default_retry_interval(),
            max_attempts: default_device_max_attempts(),
            autoheal: true,
        }
    }
}

/// Nagios-compatible flap detection: percentage of state changes over the last `window` samples.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlapConfig {
    #[serde(default = "default_flap_window")]
    pub window: u32,
    #[serde(default = "default_flap_high")]
    pub high_pct: u32,
    #[serde(default = "default_flap_low")]
    pub low_pct: u32,
}

const fn default_flap_window() -> u32 {
    21
}
const fn default_flap_high() -> u32 {
    25
}
const fn default_flap_low() -> u32 {
    5
}

impl Default for FlapConfig {
    fn default() -> Self {
        Self {
            window: default_flap_window(),
            high_pct: default_flap_high(),
            low_pct: default_flap_low(),
        }
    }
}

/// Sliding-window push limit; T1 is exempt (security events always deliver).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RateLimitConfig {
    #[serde(default = "default_rate_tokens")]
    pub max_pushes: u32,
    #[serde(default = "default_rate_window")]
    pub window_sec: u32,
    #[serde(default = "default_true")]
    pub t1_exempt: bool,
}

const fn default_rate_tokens() -> u32 {
    10
}
const fn default_rate_window() -> u32 {
    600
}

impl Default for RateLimitConfig {
    fn default() -> Self {
        Self {
            max_pushes: default_rate_tokens(),
            window_sec: default_rate_window(),
            t1_exempt: true,
        }
    }
}

/// Quiet hours: T1 bypasses, T2 hard-fail pushes are flagged `quiet_reduced` (transport renders
/// them without sound / shorter), T3 never pushes. Restorals still deliver (good news, low volume).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuietHoursConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_quiet_from")]
    pub from_min: u32,
    #[serde(default = "default_quiet_to")]
    pub to_min: u32,
    #[serde(default = "default_true")]
    pub t2_reduced: bool,
    #[serde(default = "default_true")]
    pub restoral_in_quiet: bool,
}

const fn default_quiet_from() -> u32 {
    23 * 60
}
const fn default_quiet_to() -> u32 {
    7 * 60
}

impl Default for QuietHoursConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            from_min: default_quiet_from(),
            to_min: default_quiet_to(),
            t2_reduced: true,
            restoral_in_quiet: true,
        }
    }
}

/// Digest schedule (local time of the object owner, see `tz_offset_min`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DigestConfig {
    /// Minutes after local midnight, e.g. 9*60 = 09:00.
    #[serde(default = "default_digest_daily")]
    pub daily_min: u32,
    /// Day of week: 1 = Monday .. 7 = Sunday.
    #[serde(default = "default_digest_weekly")]
    pub weekly_day: u32,
    /// Skip the daily digest when nothing notable happened (weekly always sends).
    #[serde(default = "default_true")]
    pub skip_empty_daily: bool,
    /// Timezone offset in minutes east of UTC for the digest schedule and quiet hours.
    #[serde(default = "default_digest_tz")]
    pub tz_offset_min: i32,
}

const fn default_digest_daily() -> u32 {
    9 * 60
}
const fn default_digest_weekly() -> u32 {
    1
}
const fn default_digest_tz() -> i32 {
    180
}

impl Default for DigestConfig {
    fn default() -> Self {
        Self {
            daily_min: default_digest_daily(),
            weekly_day: default_digest_weekly(),
            skip_empty_daily: true,
            tz_offset_min: default_digest_tz(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NotifySettings {
    #[serde(default)]
    pub device: Thresholds,
    #[serde(default)]
    pub server: Thresholds,
    #[serde(default)]
    pub flap: FlapConfig,
    #[serde(default)]
    pub rate_limit: RateLimitConfig,
    #[serde(default)]
    pub quiet_hours: QuietHoursConfig,
    #[serde(default)]
    pub digest: DigestConfig,
}

impl Default for NotifySettings {
    fn default() -> Self {
        Self {
            device: Thresholds::default(),
            server: Thresholds {
                silent_after_sec: default_server_silent_after(),
                retry_interval_sec: 120,
                max_attempts: default_server_max_attempts(),
                autoheal: false,
            },
            flap: FlapConfig::default(),
            rate_limit: RateLimitConfig::default(),
            quiet_hours: QuietHoursConfig::default(),
            digest: DigestConfig::default(),
        }
    }
}

impl NotifySettings {
    fn thresholds(&self, group: CheckGroup) -> &Thresholds {
        match group {
            CheckGroup::Device => &self.device,
            CheckGroup::Server => &self.server,
        }
    }

    /// Same validation policy as `DeviceSettings::validate`.
    pub fn validate(&self) -> Result<(), String> {
        for (name, t) in [("device", &self.device), ("server", &self.server)] {
            if t.retry_interval_sec == 0 || t.retry_interval_sec > 3600 {
                return Err(format!("Интервал повторов ({name}) должен быть 1..3600 с"));
            }
            if (t.silent_after_sec as u64) < u64::from(t.retry_interval_sec) {
                return Err(format!(
                    "Порог молчания ({name}) не может быть меньше интервала повторов"
                ));
            }
            if t.max_attempts == 0 || t.max_attempts > 1000 {
                return Err(format!("Число попыток ({name}) должно быть 1..1000"));
            }
        }
        if self.flap.window < 5 || self.flap.window > 200 {
            return Err("Окно флаппинга должно быть 5..200 замеров".to_string());
        }
        if self.flap.high_pct <= self.flap.low_pct || self.flap.high_pct > 100 {
            return Err("Пороги флаппинга: high_pct > low_pct, high_pct ≤ 100".to_string());
        }
        if self.rate_limit.max_pushes == 0 || self.rate_limit.window_sec == 0 {
            return Err("Ограничение частоты: max_pushes и window_sec > 0".to_string());
        }
        if !(1..=7).contains(&self.digest.weekly_day) {
            return Err("День недельной сводки: 1 (пн) .. 7 (вс)".to_string());
        }
        Ok(())
    }
}

/// What the caller must do with an engine decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotifyOut {
    /// Deliver a Telegram/push message now.
    Push {
        tier: Tier,
        key: String,
        text: String,
        /// True during quiet hours for non-T1 tiers: transport should send without sound.
        quiet_reduced: bool,
    },
    /// Persist a journal row locally (soft transitions, suppressed noise, autoheal requests).
    Journal { key: String, note: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyKind {
    Ok,
    Soft,
    Hard,
}

#[derive(Debug)]
struct KeyState {
    kind: KeyKind,
    attempts: u32,
    first_fail_ms: Option<i64>,
    last_attempt_ms: i64,
    /// A hard-state problem notification was actually delivered (restoral is owed).
    notified: bool,
    flapping: bool,
    /// Last `flap.window` check results (true = ok).
    samples: VecDeque<bool>,
}

impl KeyState {
    fn new() -> Self {
        Self {
            kind: KeyKind::Ok,
            attempts: 0,
            first_fail_ms: None,
            last_attempt_ms: 0,
            notified: false,
            flapping: false,
            samples: VecDeque::new(),
        }
    }
}

#[derive(Debug, Default, Clone)]
struct CounterBucket {
    t1: u32,
    t2_escalations: u32,
    t2_restoral: u32,
    suppressed_rate: u32,
    suppressed_flap: u32,
    soft_fail: u32,
    soft_recovery: u32,
    /// Reason -> count for T3 journal-only noise.
    t3: HashMap<String, u32>,
}

impl CounterBucket {
    fn is_empty(&self) -> bool {
        self.t1 == 0
            && self.t2_escalations == 0
            && self.t2_restoral == 0
            && self.suppressed_rate == 0
            && self.suppressed_flap == 0
            && self.soft_fail == 0
            && self.soft_recovery == 0
            && self.t3.is_empty()
    }
}

/// Per-dedupe-key escalation engine. State is in-memory: after a process restart the machine
/// re-evaluates from scratch (transitions are persisted by callers as journal rows).
#[derive(Debug)]
pub struct NotifyEngine {
    settings: NotifySettings,
    keys: HashMap<String, KeyState>,
    /// Timestamps of delivered pushes for the sliding-window rate limit.
    pushes: VecDeque<i64>,
    daily: CounterBucket,
    weekly: CounterBucket,
    last_daily_day: Option<i64>,
    last_weekly_week: Option<i64>,
}

impl NotifyEngine {
    pub fn new(settings: NotifySettings) -> Self {
        Self {
            settings,
            keys: HashMap::new(),
            pushes: VecDeque::new(),
            daily: CounterBucket::default(),
            weekly: CounterBucket::default(),
            last_daily_day: None,
            last_weekly_week: None,
        }
    }

    pub fn settings(&self) -> &NotifySettings {
        &self.settings
    }

    pub fn update_settings(&mut self, settings: NotifySettings) {
        self.settings = settings;
    }

    /// True when local time (per `tz_offset_min`) is inside quiet hours.
    pub fn in_quiet_hours(&self, now_ms: i64, tz_offset_min: i32) -> bool {
        let q = &self.settings.quiet_hours;
        if !q.enabled {
            return false;
        }
        let total_min = (now_ms.div_euclid(60_000) + i64::from(tz_offset_min)).rem_euclid(24 * 60);
        let from = i64::from(q.from_min);
        let to = i64::from(q.to_min);
        if from <= to {
            (from..to).contains(&total_min)
        } else {
            total_min >= from || total_min < to
        }
    }

    /// Feed one check result for `key`. `label` is the human-readable subject (device name).
    pub fn evaluate(
        &mut self,
        key: &str,
        group: CheckGroup,
        ok: bool,
        now_ms: i64,
        label: &str,
    ) -> Vec<NotifyOut> {
        let mut outs = Vec::new();
        let th = self.settings.thresholds(group).clone();
        let flap_cfg = self.settings.flap.clone();

        // Phase A: sample the flap window and read current state into locals (borrow released).
        let (prev_kind, mut attempts, first_fail_ms, mut last_attempt_ms, prev_notified, flapping) = {
            let state = self
                .keys
                .entry(key.to_string())
                .or_insert_with(KeyState::new);
            if state.samples.len() >= flap_cfg.window as usize {
                state.samples.pop_front();
            }
            state.samples.push_back(ok);
            let transitions_pct = {
                let n = state.samples.len();
                if n < 2 {
                    0
                } else {
                    let changes = state
                        .samples
                        .iter()
                        .zip(state.samples.iter().skip(1))
                        .filter(|(a, b)| a != b)
                        .count();
                    (changes * 100 / (n - 1)) as u32
                }
            };
            if !state.flapping && transitions_pct > flap_cfg.high_pct {
                state.flapping = true;
                outs.push(NotifyOut::Journal {
                    key: key.to_string(),
                    note: "flapping_start".to_string(),
                });
            } else if state.flapping && transitions_pct < flap_cfg.low_pct {
                state.flapping = false;
                outs.push(NotifyOut::Journal {
                    key: key.to_string(),
                    note: "flapping_end".to_string(),
                });
            }
            (
                state.kind,
                state.attempts,
                state.first_fail_ms,
                state.last_attempt_ms,
                state.notified,
                state.flapping,
            )
        };

        if ok {
            match prev_kind {
                KeyKind::Hard => {
                    // Nagios rule: recovery notification only if a problem notification was delivered.
                    if prev_notified && !flapping {
                        let downtime = now_ms.saturating_sub(first_fail_ms.unwrap_or(now_ms));
                        let text = format!(
                            "✅ {} снова на связи (недоступна {}).",
                            label,
                            format_duration(downtime)
                        );
                        outs.extend(self.push(Tier::T2, key, text, now_ms, true));
                        self.daily.t2_restoral += 1;
                        self.weekly.t2_restoral += 1;
                    } else if flapping {
                        outs.push(NotifyOut::Journal {
                            key: key.to_string(),
                            note: "recovery_suppressed_flapping".to_string(),
                        });
                    }
                }
                KeyKind::Soft => {
                    self.daily.soft_recovery += 1;
                    self.weekly.soft_recovery += 1;
                    outs.push(NotifyOut::Journal {
                        key: key.to_string(),
                        note: "soft_recovery".to_string(),
                    });
                }
                KeyKind::Ok => {}
            }
            let state = self
                .keys
                .entry(key.to_string())
                .or_insert_with(KeyState::new);
            state.kind = KeyKind::Ok;
            state.attempts = 0;
            state.first_fail_ms = None;
            state.notified = false;
            return outs;
        }

        // Failure path.
        let mut next_notified = prev_notified;
        match prev_kind {
            KeyKind::Ok => {
                attempts = 1;
                last_attempt_ms = now_ms;
                self.daily.soft_fail += 1;
                self.weekly.soft_fail += 1;
                outs.push(NotifyOut::Journal {
                    key: key.to_string(),
                    note: format!("soft_fail 1/{}", th.max_attempts),
                });
                if th.autoheal {
                    outs.push(NotifyOut::Journal {
                        key: key.to_string(),
                        note: "autoheal_retry".to_string(),
                    });
                }
            }
            KeyKind::Soft | KeyKind::Hard => {
                if prev_kind == KeyKind::Soft
                    && now_ms.saturating_sub(last_attempt_ms)
                        >= i64::from(th.retry_interval_sec) * 1000
                {
                    attempts += 1;
                    last_attempt_ms = now_ms;
                }
            }
        }
        let elapsed_ms = now_ms.saturating_sub(first_fail_ms.unwrap_or(now_ms));
        let escalate =
            attempts >= th.max_attempts || elapsed_ms >= i64::from(th.silent_after_sec) * 1000;
        let mut next_kind = if escalate {
            KeyKind::Hard
        } else {
            KeyKind::Soft
        };
        if escalate && prev_kind != KeyKind::Hard {
            if flapping {
                self.daily.suppressed_flap += 1;
                self.weekly.suppressed_flap += 1;
                outs.push(NotifyOut::Journal {
                    key: key.to_string(),
                    note: "hard_suppressed_flapping".to_string(),
                });
            } else {
                let minutes = elapsed_ms.div_euclid(60_000).max(1);
                let text = format!(
                    "⚠️ {} молчит дольше порога: {} проверок за {} мин.",
                    label, attempts, minutes
                );
                let delivered = self.push_pending(Tier::T2, key, text, now_ms, &mut outs);
                if delivered {
                    next_notified = true;
                    self.daily.t2_escalations += 1;
                    self.weekly.t2_escalations += 1;
                }
            }
        } else if prev_kind == KeyKind::Hard {
            // Still failing in hard state: no re-notification, keep the state.
            next_kind = KeyKind::Hard;
        }
        let state = self
            .keys
            .entry(key.to_string())
            .or_insert_with(KeyState::new);
        state.kind = next_kind;
        state.attempts = attempts;
        state.first_fail_ms = first_fail_ms.or(Some(now_ms));
        state.last_attempt_ms = last_attempt_ms;
        state.notified = next_notified;
        outs
    }

    /// Classify an immediate event (not check-based): T1 always pushes, T2 pushes with rate
    /// limiting, T3 is journal-only, T4 is dropped.
    pub fn event(&mut self, tier: Tier, key: &str, text: &str, now_ms: i64) -> Vec<NotifyOut> {
        match tier {
            Tier::T1 => {
                self.daily.t1 += 1;
                self.weekly.t1 += 1;
                self.push(Tier::T1, key, text.to_string(), now_ms, false)
            }
            Tier::T2 => {
                let mut outs = Vec::new();
                let delivered =
                    self.push_pending(Tier::T2, key, text.to_string(), now_ms, &mut outs);
                if delivered {
                    self.daily.t2_escalations += 1;
                    self.weekly.t2_escalations += 1;
                }
                outs
            }
            Tier::T3 => {
                *self.daily.t3.entry(key.to_string()).or_insert(0) += 1;
                *self.weekly.t3.entry(key.to_string()).or_insert(0) += 1;
                vec![NotifyOut::Journal {
                    key: key.to_string(),
                    note: text.to_string(),
                }]
            }
            Tier::T4 => Vec::new(),
        }
    }

    fn rate_limited(&mut self, tier: Tier, now_ms: i64) -> bool {
        let rl = &self.settings.rate_limit;
        if tier == Tier::T1 && rl.t1_exempt {
            return false;
        }
        let window_ms = i64::from(rl.window_sec) * 1000;
        while self
            .pushes
            .front()
            .is_some_and(|t| now_ms.saturating_sub(*t) > window_ms)
        {
            self.pushes.pop_front();
        }
        if (self.pushes.len() as u32) >= rl.max_pushes {
            return true;
        }
        self.pushes.push_back(now_ms);
        false
    }

    fn push(
        &mut self,
        tier: Tier,
        key: &str,
        text: String,
        now_ms: i64,
        restoral: bool,
    ) -> Vec<NotifyOut> {
        let mut outs = Vec::new();
        self.push_pending_marked(tier, key, text, now_ms, restoral, &mut outs);
        outs
    }

    fn push_pending(
        &mut self,
        tier: Tier,
        key: &str,
        text: String,
        now_ms: i64,
        outs: &mut Vec<NotifyOut>,
    ) -> bool {
        self.push_pending_marked(tier, key, text, now_ms, false, outs)
    }

    fn push_pending_marked(
        &mut self,
        tier: Tier,
        key: &str,
        text: String,
        now_ms: i64,
        restoral: bool,
        outs: &mut Vec<NotifyOut>,
    ) -> bool {
        if self.rate_limited(tier, now_ms) {
            self.daily.suppressed_rate += 1;
            self.weekly.suppressed_rate += 1;
            outs.push(NotifyOut::Journal {
                key: key.to_string(),
                note: "rate_limited".to_string(),
            });
            return false;
        }
        let quiet = self.in_quiet_hours(now_ms, self.settings.digest.tz_offset_min);
        let reduced = tier != Tier::T1
            && quiet
            && self.settings.quiet_hours.t2_reduced
            && (!restoral || !self.settings.quiet_hours.restoral_in_quiet);
        outs.push(NotifyOut::Push {
            tier,
            key: key.to_string(),
            text,
            quiet_reduced: reduced,
        });
        true
    }

    /// Returns "daily" or "weekly" when a digest is due in local time. Call about once a minute.
    pub fn digest_due(&mut self, now_ms: i64) -> Option<&'static str> {
        let tz = self.settings.digest.tz_offset_min;
        let total_min = (now_ms.div_euclid(60_000) + i64::from(tz)).rem_euclid(7 * 24 * 60);
        let day = now_ms.div_euclid(86_400_000) + i64::from(tz) / (24 * 60);
        // 1970-01-01 was a Thursday; dow here: 0 = Monday .. 6 = Sunday.
        let dow = {
            let days = (now_ms.div_euclid(86_400_000) + i64::from(tz) / (24 * 60)).rem_euclid(7);
            ((days + 3) % 7) as u32
        };
        let minutes_today = (total_min.rem_euclid(24 * 60)) as u32;
        let d = &self.settings.digest;
        let this_week = now_ms.div_euclid(7 * 86_400_000);
        if minutes_today >= d.daily_min && self.last_daily_day != Some(day) {
            self.last_daily_day = Some(day);
            return Some("daily");
        }
        if (dow + 1) == d.weekly_day
            && minutes_today >= d.daily_min
            && self.last_weekly_week != Some(this_week)
        {
            self.last_weekly_week = Some(this_week);
            return Some("weekly");
        }
        None
    }

    /// Build the digest text for the period and reset that counter bucket.
    pub fn build_digest(&mut self, kind: &str, now_ms: i64) -> String {
        let bucket = if kind == "weekly" {
            std::mem::take(&mut self.weekly)
        } else {
            std::mem::take(&mut self.daily)
        };
        let period = if kind == "weekly" {
            "неделю"
        } else {
            "сутки"
        };
        let mut lines = vec![format!("📋 Сводка nokcam за {period}.")];
        lines.push(format!(
            "Тревог T1: {} · эскалаций T2: {} · восстановлений: {} · мягких сбоев: {} (самолечений: {})",
            bucket.t1,
            bucket.t2_escalations,
            bucket.t2_restoral,
            bucket.soft_fail,
            bucket.soft_recovery
        ));
        if bucket.suppressed_rate > 0 || bucket.suppressed_flap > 0 {
            lines.push(format!(
                "Сдержано антишумом: флаппинг {}, лимит частоты {}.",
                bucket.suppressed_flap, bucket.suppressed_rate
            ));
        }
        let mut t3: Vec<(&String, &u32)> = bucket.t3.iter().collect();
        t3.sort_by(|a, b| b.1.cmp(a.1));
        if !t3.is_empty() {
            let top: Vec<String> = t3.iter().take(5).map(|(r, c)| format!("{r}×{c}")).collect();
            lines.push(format!("Фон (журнал): {}.", top.join(", ")));
        }
        let hard: Vec<String> = self
            .keys
            .iter()
            .filter(|(_, s)| s.kind == KeyKind::Hard)
            .map(|(k, _)| k.clone())
            .collect();
        if hard.is_empty() {
            lines.push("Открытых инцидентов нет.".to_string());
        } else {
            lines.push(format!("Открытые инциденты: {}.", hard.join(", ")));
        }
        let flapping: Vec<String> = self
            .keys
            .iter()
            .filter(|(_, s)| s.flapping)
            .map(|(k, _)| k.clone())
            .collect();
        if !flapping.is_empty() {
            lines.push(format!("Флаппинг (подавлено): {}.", flapping.join(", ")));
        }
        let _ = now_ms;
        lines.join("\n")
    }

    /// True when the daily bucket has nothing to report (used with `skip_empty_daily`).
    pub fn daily_is_empty(&self) -> bool {
        self.daily.is_empty()
    }
}

fn format_duration(ms: i64) -> String {
    let minutes = ms.div_euclid(60_000);
    if minutes < 60 {
        format!("{minutes} мин")
    } else {
        format!("{} ч {} мин", minutes / 60, minutes % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60_000;
    const T0: i64 = 1_767_225_600_000; // 2026-01-01 00:00 UTC

    fn quiet_settings() -> NotifySettings {
        NotifySettings::default()
    }

    /// 12:00 UTC = 15:00 UTC+3 — outside quiet hours (23:00–07:00).
    fn day_time() -> i64 {
        T0 + 12 * 60 * MIN
    }

    fn pushes(outs: &[NotifyOut]) -> Vec<&NotifyOut> {
        outs.iter()
            .filter(|o| matches!(o, NotifyOut::Push { .. }))
            .collect()
    }

    fn journals(outs: &[NotifyOut]) -> Vec<&NotifyOut> {
        outs.iter()
            .filter(|o| matches!(o, NotifyOut::Journal { .. }))
            .collect()
    }

    #[test]
    fn offline_three_minutes_stays_silent() {
        let mut eng = NotifyEngine::new(quiet_settings());
        let mut all = Vec::new();
        for i in 0..3 {
            all.extend(eng.evaluate(
                "device_offline:cam-1",
                CheckGroup::Device,
                false,
                day_time() + i * MIN,
                "Камера 1",
            ));
        }
        assert!(
            pushes(&all).is_empty(),
            "3 minutes offline must not push: {all:?}"
        );
        assert!(!journals(&all).is_empty());
    }

    #[test]
    fn offline_eleven_minutes_raises_exactly_one_t2() {
        let mut eng = NotifyEngine::new(quiet_settings());
        let mut all = Vec::new();
        for i in 0..=11 {
            all.extend(eng.evaluate(
                "device_offline:cam-1",
                CheckGroup::Device,
                false,
                day_time() + i * MIN,
                "Камера 1",
            ));
        }
        let p = pushes(&all);
        assert_eq!(p.len(), 1, "expected one T2 push, got {all:?}");
        let NotifyOut::Push { tier, text, .. } = p[0] else {
            panic!()
        };
        assert_eq!(*tier, Tier::T2);
        assert!(text.contains("Камера 1"));
        assert!(text.contains("мин"));
    }

    #[test]
    fn recovery_after_hard_sends_single_restoral_with_downtime() {
        let mut eng = NotifyEngine::new(quiet_settings());
        for i in 0..=11 {
            eng.evaluate(
                "device_offline:cam-1",
                CheckGroup::Device,
                false,
                day_time() + i * MIN,
                "Камера 1",
            );
        }
        let outs = eng.evaluate(
            "device_offline:cam-1",
            CheckGroup::Device,
            true,
            day_time() + 20 * MIN,
            "Камера 1",
        );
        let p = pushes(&outs);
        assert_eq!(p.len(), 1);
        let NotifyOut::Push { text, .. } = p[0] else {
            panic!()
        };
        assert!(text.contains('✅'), "restoral text: {text}");
        assert!(text.contains("20 мин"), "downtime in text: {text}");
        // Second ok is a no-op (state already OK).
        let again = eng.evaluate(
            "device_offline:cam-1",
            CheckGroup::Device,
            true,
            day_time() + 21 * MIN,
            "Камера 1",
        );
        assert!(pushes(&again).is_empty());
    }

    #[test]
    fn soft_recovery_is_journal_only() {
        let mut eng = NotifyEngine::new(quiet_settings());
        eng.evaluate(
            "device_offline:cam-1",
            CheckGroup::Device,
            false,
            day_time(),
            "Камера 1",
        );
        eng.evaluate(
            "device_offline:cam-1",
            CheckGroup::Device,
            false,
            day_time() + MIN,
            "Камера 1",
        );
        let outs = eng.evaluate(
            "device_offline:cam-1",
            CheckGroup::Device,
            true,
            day_time() + 2 * MIN,
            "Камера 1",
        );
        assert!(pushes(&outs).is_empty());
        assert!(
            journals(&outs)
                .iter()
                .any(|j| matches!(j, NotifyOut::Journal { note, .. } if note == "soft_recovery"))
        );
    }

    #[test]
    fn flapping_suppresses_t2_and_marks_flag_for_digest() {
        let mut eng = NotifyEngine::new(quiet_settings());
        // 60 fast oscillations: transitions >> 25% over the 21-sample window.
        let mut all = Vec::new();
        for i in 0..60 {
            let ok = i % 2 == 0;
            all.extend(eng.evaluate(
                "vps_buffer",
                CheckGroup::Server,
                ok,
                day_time() + i * 30_000,
                "Буфер VPS",
            ));
        }
        assert!(
            pushes(&all).is_empty(),
            "flapping must suppress all T2 pushes: {all:?}"
        );
        let digest = eng.build_digest("daily", day_time() + 60 * MIN);
        assert!(
            digest.contains("vps_buffer"),
            "flapping key in digest: {digest}"
        );
        assert!(
            digest.contains("Флаппинг"),
            "digest mentions flap suppression: {digest}"
        );
    }

    #[test]
    fn quiet_hours_marks_t2_reduced_but_t1_untouched() {
        // 23:30 UTC = 02:30 UTC+3 — inside quiet hours (23:00–07:00).
        let mut eng = NotifyEngine::new(quiet_settings());
        let night = T0 + 23 * 60 * MIN + 30 * MIN;
        assert!(eng.in_quiet_hours(night, 180));
        for i in 0..=10 {
            eng.evaluate(
                "device_offline:cam-1",
                CheckGroup::Device,
                false,
                night + i * MIN,
                "Камера 1",
            );
        }
        let outs = eng.evaluate(
            "device_offline:cam-1",
            CheckGroup::Device,
            true,
            night + 20 * MIN,
            "Камера 1",
        );
        let p = pushes(&outs);
        assert_eq!(p.len(), 1);
        let NotifyOut::Push {
            tier,
            quiet_reduced,
            ..
        } = p[0]
        else {
            panic!()
        };
        assert_eq!(*tier, Tier::T2);
        assert!(
            !*quiet_reduced,
            "restoral_in_quiet=true: restoral delivers normally during quiet hours"
        );

        // With restoral_in_quiet=false the restoral is flagged reduced instead.
        let mut strict = NotifyEngine::new(quiet_settings());
        strict.settings.quiet_hours.restoral_in_quiet = false;
        for i in 0..=10 {
            strict.evaluate(
                "device_offline:cam-1",
                CheckGroup::Device,
                false,
                night + i * MIN,
                "Камера 1",
            );
        }
        let outs2 = strict.evaluate(
            "device_offline:cam-1",
            CheckGroup::Device,
            true,
            night + 20 * MIN,
            "Камера 1",
        );
        let p2 = pushes(&outs2);
        assert_eq!(p2.len(), 1);
        let NotifyOut::Push {
            quiet_reduced: r2, ..
        } = p2[0]
        else {
            panic!()
        };
        assert!(*r2, "restoral_in_quiet=false: restoral flagged reduced");

        let t1 = eng.event(
            Tier::T1,
            "motion_detected",
            "Тревога: движение",
            night + 21 * MIN,
        );
        let p1 = pushes(&t1);
        assert_eq!(p1.len(), 1);
        let NotifyOut::Push {
            quiet_reduced: r1, ..
        } = p1[0]
        else {
            panic!()
        };
        assert!(!r1, "T1 must bypass quiet hours");
    }

    #[test]
    fn rate_limit_queues_excess_t2_but_t1_exempt() {
        let mut eng = NotifyEngine::new(quiet_settings());
        let base = day_time();
        let mut delivered = 0;
        for i in 0..12 {
            let outs = eng.event(Tier::T2, "low_battery", "Низкий заряд", base + i * 10_000);
            delivered += pushes(&outs).len();
        }
        assert_eq!(delivered, 10, "token bucket allows 10 pushes per 10 min");
        let t1 = eng.event(Tier::T1, "motion_detected", "Тревога", base + 12 * 10_000);
        assert_eq!(pushes(&t1).len(), 1, "T1 is exempt from the bucket");
    }

    #[test]
    fn digest_reports_counters_and_resets() {
        let mut eng = NotifyEngine::new(quiet_settings());
        let base = day_time();
        eng.event(Tier::T1, "motion_detected", "Тревога", base);
        eng.event(Tier::T3, "p2p_reconnect", "P2P переподключение", base);
        eng.event(Tier::T3, "p2p_reconnect", "P2P переподключение", base + MIN);
        let text = eng.build_digest("daily", base + 2 * MIN);
        assert!(text.contains("Тревог T1: 1"), "digest: {text}");
        assert!(text.contains("p2p_reconnect×2"), "digest: {text}");
        assert!(eng.daily_is_empty(), "bucket resets after build");
        let empty = eng.build_digest("daily", base + 3 * MIN);
        assert!(empty.contains("Тревог T1: 0"));
    }

    #[test]
    fn digest_due_fires_daily_and_weekly() {
        let mut eng = NotifyEngine::new(quiet_settings());
        // 2026-01-05 is a Monday. 06:00 UTC = 09:00 UTC+3 — digest time.
        let monday_0600_utc = T0 + 4 * 86_400_000 + 6 * 60 * MIN;
        assert_eq!(eng.digest_due(monday_0600_utc), Some("daily"));
        assert_eq!(eng.digest_due(monday_0600_utc + MIN), Some("weekly"));
        assert_eq!(eng.digest_due(monday_0600_utc + 2 * MIN), None);
        assert_eq!(eng.digest_due(monday_0600_utc + 86_400_000), Some("daily"));
    }

    #[test]
    fn settings_roundtrip_and_validation() {
        let s = NotifySettings::default();
        s.validate().unwrap();
        let json = serde_json::to_string(&s).unwrap();
        let back: NotifySettings = serde_json::from_str(&json).unwrap();
        assert_eq!(s, back);

        let mut bad = NotifySettings::default();
        bad.device.retry_interval_sec = 0;
        assert!(bad.validate().is_err());
        let mut bad2 = NotifySettings::default();
        bad2.flap.high_pct = bad2.flap.low_pct;
        assert!(bad2.validate().is_err());
    }

    #[test]
    fn server_group_uses_own_thresholds() {
        let mut eng = NotifyEngine::new(quiet_settings());
        let mut all = Vec::new();
        // 8 minutes of failures: below the server silent_after (30 min) — silent.
        for i in 0..=8 {
            all.extend(eng.evaluate(
                "vps_unreachable",
                CheckGroup::Server,
                false,
                day_time() + i * MIN,
                "VPS",
            ));
        }
        assert!(pushes(&all).is_empty());
        let outs = eng.evaluate(
            "vps_unreachable",
            CheckGroup::Server,
            false,
            day_time() + 31 * MIN,
            "VPS",
        );
        assert_eq!(pushes(&outs).len(), 1, "server hard after 30 min: {outs:?}");
    }

    #[test]
    fn hard_state_does_not_renotify_while_failing() {
        let mut eng = NotifyEngine::new(quiet_settings());
        let mut all = Vec::new();
        for i in 0..=20 {
            all.extend(eng.evaluate(
                "device_offline:cam-1",
                CheckGroup::Device,
                false,
                day_time() + i * MIN,
                "Камера 1",
            ));
        }
        assert_eq!(
            pushes(&all).len(),
            1,
            "one alarm for one persistent outage: {all:?}"
        );
    }
}
