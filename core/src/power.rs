//! Device power policy (spec, 5.8 and "Camera Trap" mode).
//! Priority: event information matters more than battery savings; warn the user honestly on mode changes.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerMode {
    PluggedIn,
    BatterySaving,
    /// Camera trap: runs until 0%; restoring power is not required.
    CameraTrap,
}

#[derive(Debug, Clone, Copy)]
pub struct PowerEstimate {
    pub mode: PowerMode,
    /// How many frames per second to analyze in the background.
    pub analysis_fps: u8,
    /// How many hours the device will still run (None = charging).
    pub remaining_hours: Option<f32>,
}

pub fn evaluate_power(
    is_charging: bool,
    battery_percent: u8,
    drain_percent_per_hour: Option<f32>,
    camera_trap: bool,
) -> PowerEstimate {
    let mode = if camera_trap {
        PowerMode::CameraTrap
    } else if is_charging {
        PowerMode::PluggedIn
    } else {
        PowerMode::BatterySaving
    };
    let analysis_fps = match mode {
        PowerMode::PluggedIn => 4,
        PowerMode::BatterySaving => 1,
        PowerMode::CameraTrap => 1,
    };
    let remaining_hours = if is_charging {
        None
    } else {
        drain_percent_per_hour
            .filter(|&rate| rate > 0.0)
            .map(|rate| f32::from(battery_percent) / rate)
    };
    PowerEstimate {
        mode,
        analysis_fps,
        remaining_hours,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CableHealth {
    NotPlugged,
    /// Charge >95% — weak-cable check is uninformative (float charging).
    NearlyFull,
    /// Accumulating measurements (first 10 minutes after plugging in).
    Measuring,
    Ok,
    /// Cable or port cannot keep up: charge keeps dropping over 10+ minutes.
    InsufficientCable,
    Overheating,
}

#[derive(Debug, Clone, Copy)]
pub struct PowerSample {
    pub plugged: bool,
    pub level_pct: u8,
    /// Remaining charge in µAh (`BATTERY_PROPERTY_CHARGE_COUNTER`), if available.
    pub charge_uah: Option<i64>,
    pub temp_c: f32,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct CableTracker {
    window_start_ms: i64,
    start_pct: u8,
    start_uah: Option<i64>,
}

impl CableTracker {
    pub fn evaluate(&mut self, sample: PowerSample, now_ms: i64) -> CableHealth {
        if sample.temp_c >= 50.0 {
            return CableHealth::Overheating;
        }
        if !sample.plugged {
            self.window_start_ms = 0;
            return CableHealth::NotPlugged;
        }
        if sample.level_pct >= 95 {
            self.window_start_ms = 0;
            return CableHealth::NearlyFull;
        }
        if self.window_start_ms == 0 || now_ms < self.window_start_ms {
            self.window_start_ms = now_ms;
            self.start_pct = sample.level_pct;
            self.start_uah = sample.charge_uah;
            return CableHealth::Measuring;
        }
        let elapsed = now_ms - self.window_start_ms;
        if elapsed < 10 * 60_000 {
            return CableHealth::Measuring;
        }
        let pct_dropped = sample.level_pct.saturating_add(1) < self.start_pct;
        let uah_dropped = match (self.start_uah, sample.charge_uah) {
            (Some(start), Some(cur)) if start > 0 && cur > 0 => start - cur >= 25_000,
            _ => false,
        };
        if elapsed >= 15 * 60_000 {
            self.window_start_ms = now_ms;
            self.start_pct = sample.level_pct;
            self.start_uah = sample.charge_uah;
        }
        if pct_dropped || uah_dropped {
            CableHealth::InsufficientCable
        } else {
            CableHealth::Ok
        }
    }
}

pub fn is_overheating_warning(temp_c: f32) -> bool {
    temp_c >= 45.0
}

/// Enter deep sleep at or below 20% when not on healthy external power.
pub const LOW_BATTERY_SLEEP_PCT: u8 = 20;
/// Wake up only at or above 35%: a 15% buffer keeps worn batteries from flapping
/// or dying under camera load right after waking on a slow charger.
pub const LOW_BATTERY_WAKE_PCT: u8 = 35;

/// Battery-level-first deep sleep policy. Battery-less devices on direct USB power never sleep.
pub fn evaluate_low_battery_sleep(
    has_battery: bool,
    level_pct: u8,
    plugged: bool,
    insufficient: bool,
    sleeping: bool,
) -> bool {
    if !has_battery {
        return false;
    }
    if sleeping {
        level_pct < LOW_BATTERY_WAKE_PCT
    } else {
        (1..=LOW_BATTERY_SLEEP_PCT).contains(&level_pct) && (!plugged || insufficient)
    }
}

/// Extracts human-readable power text from the JSON written by GuardEngine.
pub fn format_power_text(raw: &str) -> String {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|v| v.get("text").and_then(|t| t.as_str()).map(str::to_string))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "неизвестно".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_text_extracts_human_readable_label() {
        let raw =
            r#"{"text":"На зарядке · 100 %","level":100,"plugged":true,"insufficient":false}"#;
        assert_eq!(format_power_text(raw), "На зарядке · 100 %");
    }

    #[test]
    fn power_text_handles_missing_or_empty_label() {
        assert_eq!(format_power_text("{}"), "неизвестно");
        assert_eq!(format_power_text(r#"{"text":""}"#), "неизвестно");
        assert_eq!(format_power_text("not json"), "неизвестно");
    }

    #[test]
    fn battery_mode_slows_analysis_and_estimates_lifetime() {
        let est = evaluate_power(false, 40, Some(10.0), false);
        assert_eq!(est.mode, PowerMode::BatterySaving);
        assert_eq!(est.analysis_fps, 1);
        assert_eq!(est.remaining_hours, Some(4.0));

        let plugged = evaluate_power(true, 40, None, false);
        assert_eq!(plugged.mode, PowerMode::PluggedIn);
        assert_eq!(plugged.remaining_hours, None);

        let trap = evaluate_power(true, 80, None, true);
        assert_eq!(trap.mode, PowerMode::CameraTrap);
    }

    #[test]
    fn cable_tracker_detects_weak_usb_port_and_ignores_healthy_or_full() {
        let mut tracker = CableTracker::default();
        // Weak laptop port: percentage barely changed, but the charge counter dropped by 40 mAh in 10 minutes.
        let t0 = 1_000_000;
        assert_eq!(
            tracker.evaluate(
                PowerSample {
                    plugged: true,
                    level_pct: 60,
                    charge_uah: Some(2_000_000),
                    temp_c: 32.0,
                },
                t0,
            ),
            CableHealth::Measuring
        );
        assert_eq!(
            tracker.evaluate(
                PowerSample {
                    plugged: true,
                    level_pct: 60,
                    charge_uah: Some(1_960_000),
                    temp_c: 33.0,
                },
                t0 + 10 * 60_000,
            ),
            CableHealth::InsufficientCable
        );

        // 2 A wall outlet: charge counter is rising.
        let mut wall = CableTracker::default();
        wall.evaluate(
            PowerSample {
                plugged: true,
                level_pct: 50,
                charge_uah: Some(2_000_000),
                temp_c: 30.0,
            },
            t0,
        );
        assert_eq!(
            wall.evaluate(
                PowerSample {
                    plugged: true,
                    level_pct: 53,
                    charge_uah: Some(2_150_000),
                    temp_c: 31.0,
                },
                t0 + 10 * 60_000,
            ),
            CableHealth::Ok
        );

        // Nearly full charge and overheating.
        assert_eq!(
            wall.evaluate(
                PowerSample {
                    plugged: true,
                    level_pct: 97,
                    charge_uah: Some(3_000_000),
                    temp_c: 30.0,
                },
                t0 + 20 * 60_000,
            ),
            CableHealth::NearlyFull
        );
        assert_eq!(
            wall.evaluate(
                PowerSample {
                    plugged: true,
                    level_pct: 70,
                    charge_uah: None,
                    temp_c: 51.0,
                },
                t0 + 21 * 60_000,
            ),
            CableHealth::Overheating
        );
    }

    #[test]
    fn low_battery_sleep_uses_level_hysteresis_and_spares_battery_less_devices() {
        // Awake at 21% on a weak cable; sleeps at 20%.
        assert!(!evaluate_low_battery_sleep(true, 21, true, true, false));
        assert!(evaluate_low_battery_sleep(true, 20, true, true, false));
        assert!(evaluate_low_battery_sleep(true, 15, false, false, false));
        // Healthy wall charger above 20% does not force sleep.
        assert!(!evaluate_low_battery_sleep(true, 15, true, false, false));
        // Once asleep, 26% (the old 3% gap) is NOT enough to wake — wait for 35%.
        assert!(evaluate_low_battery_sleep(true, 25, true, false, true));
        assert!(evaluate_low_battery_sleep(true, 34, true, false, true));
        assert!(!evaluate_low_battery_sleep(true, 35, true, false, true));
        // Battery-less device powered directly from a USB adapter never sleeps.
        assert!(!evaluate_low_battery_sleep(false, 5, false, false, false));
        assert!(!evaluate_low_battery_sleep(false, 1, true, true, true));
    }
}
