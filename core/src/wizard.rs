//! First 5 minutes wizard in 0.1 (spec, section 5.3 and first-5-minutes-logic.md map).
//! Pure step logic with no UI coupling: web screens render the state and send commands.

use serde::{Deserialize, Serialize};

/// Wizard steps in 0.1 (multiple devices and "To my phone" deferred to 0.2/0.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WizardStep {
    Welcome,
    Permissions,
    AlertDestination,
    TelegramSetup,
    NowhereConfirm,
    Placement,
    MotionTest,
    Summary,
    Completed,
}

impl WizardStep {
    pub const ORDER: [Self; 7] = [
        Self::Welcome,
        Self::Permissions,
        Self::AlertDestination,
        Self::Placement,
        Self::MotionTest,
        Self::Summary,
        Self::Completed,
    ];

    pub fn position(self) -> (usize, usize) {
        let idx = Self::ORDER.iter().position(|s| *s == self).unwrap_or(0);
        (idx + 1, Self::ORDER.len())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlertDestination {
    Telegram,
    Nowhere,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaceKind {
    Inside,
    Outside,
}

impl PlaceKind {
    pub fn presets(self) -> &'static [&'static str] {
        match self {
            Self::Inside => &[
                "Прихожая",
                "Входная дверь",
                "Гостиная",
                "Детская",
                "Кабинет",
            ],
            Self::Outside => &["Двор", "Крыльцо", "Балкон", "Ворота", "Гараж снаружи"],
        }
    }
}

/// Wi-Fi signal quality from dBm (spec, "Connection check" map).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiQuality {
    Excellent,
    Good,
    Weak,
    Poor,
}

impl WifiQuality {
    pub fn from_dbm(dbm: i32) -> Self {
        if dbm >= -60 {
            Self::Excellent
        } else if dbm >= -70 {
            Self::Good
        } else if dbm >= -80 {
            Self::Weak
        } else {
            Self::Poor
        }
    }

    pub fn advice(self) -> &'static str {
        match self {
            Self::Excellent => "Отлично — хватит для видео и живого просмотра",
            Self::Good => "Хорошо — видео и снимки будут работать",
            Self::Weak => "Слабый сигнал — лучше подвинуть устройство ближе к роутеру",
            Self::Poor => {
                "Плохой сигнал — видео будет тормозить, попробуйте другое место или LTE/кабель"
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum MotionTestState {
    Waiting,
    MotionSeen {
        elapsed_ms: i64,
    },
    JitterWarning,
    Passed {
        delivery_ms: Option<i64>,
    },
    /// The owner checked the on-site preview and continued without walking in front of the camera.
    Skipped,
    FailedTimeout,
}

/// Persisted wizard state — survives app restarts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WizardState {
    pub step: WizardStep,
    pub camera_granted: bool,
    pub notifications_granted: bool,
    pub battery_exempt: bool,
    pub destination: Option<AlertDestination>,
    pub telegram_connected: bool,
    pub place_kind: PlaceKind,
    pub place_name: String,
    pub wifi_dbm: Option<i32>,
    pub motion_test: MotionTestState,
    pub arm_countdown_remaining_secs: Option<u32>,
    pub pin_set: bool,
    pub pin_skipped_with_warning: bool,
}

impl Default for WizardState {
    fn default() -> Self {
        Self {
            step: WizardStep::Welcome,
            camera_granted: false,
            notifications_granted: false,
            battery_exempt: false,
            destination: None,
            telegram_connected: false,
            place_kind: PlaceKind::Inside,
            place_name: "Камера 1".to_string(),
            wifi_dbm: None,
            motion_test: MotionTestState::Waiting,
            arm_countdown_remaining_secs: None,
            pin_set: false,
            pin_skipped_with_warning: false,
        }
    }
}

pub struct Wizard {
    state: WizardState,
    motion_frames: Vec<f32>,
}

impl Wizard {
    pub fn new() -> Self {
        Self {
            state: WizardState::default(),
            motion_frames: Vec::new(),
        }
    }

    pub fn resume(saved_json: &str) -> Result<Self, serde_json::Error> {
        let state: WizardState = serde_json::from_str(saved_json)?;
        Ok(Self {
            state,
            motion_frames: Vec::new(),
        })
    }

    pub fn snapshot_json(&self) -> String {
        serde_json::to_string(&self.state).unwrap_or_default()
    }

    pub fn state(&self) -> &WizardState {
        &self.state
    }

    pub fn step_position(&self) -> (usize, usize) {
        self.state.step.position()
    }

    pub fn can_go_back(&self) -> bool {
        !matches!(self.state.step, WizardStep::Welcome | WizardStep::Completed)
    }

    pub fn go_back(&mut self) {
        self.state.step = match self.state.step {
            WizardStep::Permissions => WizardStep::Welcome,
            WizardStep::AlertDestination => WizardStep::Permissions,
            WizardStep::TelegramSetup | WizardStep::NowhereConfirm => WizardStep::AlertDestination,
            WizardStep::Placement => match self.state.destination {
                Some(AlertDestination::Telegram) => WizardStep::TelegramSetup,
                _ => WizardStep::NowhereConfirm,
            },
            WizardStep::MotionTest => WizardStep::Placement,
            WizardStep::Summary => WizardStep::MotionTest,
            WizardStep::Welcome | WizardStep::Completed => return,
        };
    }

    pub fn start(&mut self) {
        if self.state.step == WizardStep::Welcome {
            self.state.step = WizardStep::Permissions;
        }
    }

    /// Sync the actual Android permission state (including grants in system settings).
    pub fn set_camera_permission(&mut self, granted: bool) {
        self.state.camera_granted = granted;
    }

    /// K1: continuing is only possible with camera permission (spec, section 5.3).
    pub fn confirm_permissions(&mut self) -> Result<(), &'static str> {
        if !self.state.camera_granted {
            return Err("Без доступа к камере устройство не сможет охранять место");
        }
        self.state.step = WizardStep::AlertDestination;
        Ok(())
    }

    pub fn choose_destination(&mut self, dest: AlertDestination) {
        self.state.destination = Some(dest);
        self.state.step = match dest {
            AlertDestination::Telegram => WizardStep::TelegramSetup,
            AlertDestination::Nowhere => WizardStep::NowhereConfirm,
        };
    }

    pub fn confirm_telegram_connected(&mut self) -> Result<(), &'static str> {
        if !self.state.telegram_connected {
            return Err("Сначала подключите бота или выберите запись только на устройстве");
        }
        self.state.step = WizardStep::Placement;
        Ok(())
    }

    pub fn confirm_nowhere(&mut self) {
        self.state.step = WizardStep::Placement;
    }

    pub fn set_place(&mut self, kind: PlaceKind, name: &str) {
        self.state.place_kind = kind;
        let trimmed = name.trim();
        self.state.place_name = if trimmed.is_empty() {
            "Камера 1".to_string()
        } else {
            trimmed.to_string()
        };
    }

    pub fn update_wifi(&mut self, dbm: i32) -> WifiQuality {
        self.state.wifi_dbm = Some(dbm);
        WifiQuality::from_dbm(dbm)
    }

    pub fn placement_done(&mut self) {
        self.motion_frames.clear();
        self.state.motion_test = MotionTestState::Waiting;
        self.state.step = WizardStep::MotionTest;
    }

    /// K4: "wave your hand" test frames + camera shake detection (spec, section 5.3 K4).
    pub fn feed_motion_test_frame(
        &mut self,
        changed_ratio: f32,
        is_motion: bool,
        now_ms: i64,
        delivery_ms: Option<i64>,
    ) {
        if self.state.step != WizardStep::MotionTest {
            return;
        }
        self.motion_frames.push(changed_ratio);
        if self.motion_frames.len() > 30 {
            self.motion_frames.remove(0);
        }
        if is_motion {
            if let Some(ms) = delivery_ms {
                self.state.motion_test = MotionTestState::Passed {
                    delivery_ms: Some(ms),
                };
            } else {
                self.state.motion_test = MotionTestState::MotionSeen { elapsed_ms: now_ms };
            }
            return;
        }
        // Jitter: cells flicker constantly on ~5-20% of the frame without clear motion.
        let flickering = self.motion_frames.len() >= 20
            && self
                .motion_frames
                .iter()
                .filter(|&&r| (0.02..0.25).contains(&r))
                .count()
                >= 16;
        if flickering && !matches!(self.state.motion_test, MotionTestState::JitterWarning) {
            self.state.motion_test = MotionTestState::JitterWarning;
        }
    }

    pub fn motion_test_timed_out(&mut self) {
        if self.state.step == WizardStep::MotionTest
            && !matches!(self.state.motion_test, MotionTestState::Passed { .. })
        {
            self.state.motion_test = MotionTestState::FailedTimeout;
        }
    }

    pub fn can_finish_test(&self) -> bool {
        matches!(
            self.state.motion_test,
            MotionTestState::Passed { .. } | MotionTestState::Skipped
        )
    }

    /// K4: skip the live motion test — the owner checks framing via preview and continues.
    pub fn skip_motion_test(&mut self) {
        if self.state.step == WizardStep::MotionTest {
            self.state.motion_test = MotionTestState::Skipped;
            self.state.step = WizardStep::Summary;
        }
    }

    pub fn finish_test(&mut self) {
        if self.can_finish_test() {
            self.state.step = WizardStep::Summary;
        }
    }

    /// K5: honest notice for a single device without internet (spec, section 5.3 K5).
    pub fn honesty_note(&self) -> &'static str {
        match self.state.destination {
            Some(AlertDestination::Nowhere) => {
                "Тревоги никуда не отправляются: записи хранятся только на этом устройстве."
            }
            _ => {
                "Если устройство потеряет интернет, сообщить само оно не сможет — продолжит записывать у себя."
            }
        }
    }

    pub fn set_pin(&mut self, pin: &str) -> Result<(), &'static str> {
        if pin.len() != 4 || !pin.chars().all(|c| c.is_ascii_digit()) {
            return Err("PIN должен состоять из 4 цифр");
        }
        self.state.pin_set = true;
        Ok(())
    }

    pub fn skip_pin(&mut self) {
        self.state.pin_set = false;
        self.state.pin_skipped_with_warning = true;
    }

    pub fn start_arm_countdown(&mut self, secs: u32) {
        self.state.arm_countdown_remaining_secs = Some(secs);
    }

    pub fn tick_arm_countdown(&mut self) -> bool {
        if let Some(rem) = self.state.arm_countdown_remaining_secs.as_mut() {
            if *rem > 0 {
                *rem -= 1;
            }
            if *rem == 0 {
                self.state.arm_countdown_remaining_secs = None;
                self.state.step = WizardStep::Completed;
                return true;
            }
        }
        false
    }

    /// Cancelling the countdown returns to the summary without arming the guard.
    pub fn cancel_arm_countdown(&mut self) {
        if self.state.arm_countdown_remaining_secs.is_some() {
            self.state.arm_countdown_remaining_secs = None;
            self.state.step = WizardStep::Summary;
        }
    }
}

impl Default for Wizard {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn advance_to_summary(dest: AlertDestination) -> Wizard {
        let mut w = Wizard::new();
        w.start();
        w.state.camera_granted = true;
        w.confirm_permissions().unwrap();
        w.choose_destination(dest);
        match dest {
            AlertDestination::Telegram => {
                w.state.telegram_connected = true;
                w.confirm_telegram_connected().unwrap();
            }
            AlertDestination::Nowhere => w.confirm_nowhere(),
        }
        w.set_place(PlaceKind::Inside, "Прихожая");
        w.placement_done();
        w.feed_motion_test_frame(0.2, true, 1_000, Some(1_800));
        w.finish_test();
        w
    }

    #[test]
    fn full_telegram_path_and_60s_arm() {
        let mut w = advance_to_summary(AlertDestination::Telegram);
        assert_eq!(w.state().step, WizardStep::Summary);
        assert!(w.honesty_note().contains("потеряет интернет"));
        w.start_arm_countdown(60);
        for _ in 0..59 {
            assert!(!w.tick_arm_countdown());
        }
        assert!(w.tick_arm_countdown());
        assert_eq!(w.state().step, WizardStep::Completed);
    }

    #[test]
    fn camera_permission_is_mandatory() {
        let mut w = Wizard::new();
        w.start();
        assert!(w.confirm_permissions().is_err());
    }

    #[test]
    fn resume_from_snapshot_keeps_step_and_place() {
        let w = advance_to_summary(AlertDestination::Nowhere);
        let restored = Wizard::resume(&w.snapshot_json()).unwrap();
        assert_eq!(restored.state().step, WizardStep::Summary);
        assert_eq!(restored.state().place_name, "Прихожая");
        assert_eq!(restored.step_position(), (6, 7));
    }

    #[test]
    fn wifi_scale_and_jitter_warning() {
        assert_eq!(WifiQuality::from_dbm(-58), WifiQuality::Excellent);
        assert_eq!(WifiQuality::from_dbm(-65), WifiQuality::Good);
        assert_eq!(WifiQuality::from_dbm(-75), WifiQuality::Weak);
        assert_eq!(WifiQuality::from_dbm(-85), WifiQuality::Poor);

        let mut w = Wizard::new();
        w.start();
        w.state.camera_granted = true;
        w.confirm_permissions().unwrap();
        w.choose_destination(AlertDestination::Nowhere);
        w.confirm_nowhere();
        w.placement_done();
        for _ in 0..22 {
            w.feed_motion_test_frame(0.08, false, 1_000, None);
        }
        assert_eq!(w.state().motion_test, MotionTestState::JitterWarning);
    }

    #[test]
    fn skip_motion_test_and_cancel_countdown() {
        let mut w = Wizard::new();
        w.start();
        w.set_camera_permission(true);
        w.confirm_permissions().unwrap();
        w.choose_destination(AlertDestination::Nowhere);
        w.confirm_nowhere();
        w.placement_done();
        assert!(!w.can_finish_test());
        w.skip_motion_test();
        assert_eq!(w.state().step, WizardStep::Summary);
        w.start_arm_countdown(60);
        w.cancel_arm_countdown();
        assert_eq!(w.state().arm_countdown_remaining_secs, None);
        assert_eq!(w.state().step, WizardStep::Summary);
    }

    #[test]
    fn pin_validation() {
        let mut w = Wizard::new();
        assert!(w.set_pin("12a4").is_err());
        assert!(w.set_pin("123").is_err());
        assert!(w.set_pin("4821").is_ok());
    }
}
