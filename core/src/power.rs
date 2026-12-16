//! Энергетическая политика устройства (ТЗ, п. 5.8 и режим «Фотоловушка»).
//! Приоритет — информация о событии выше экономии батареи; при смене режима предупреждаем честно.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerMode {
    PluggedIn,
    BatterySaving,
    /// Фотоловушка: работаем до 0%, возврат питания ей не нужен.
    CameraTrap,
}

#[derive(Debug, Clone, Copy)]
pub struct PowerEstimate {
    pub mode: PowerMode,
    /// Сколько кадров в секунду анализировать в фоне.
    pub analysis_fps: u8,
    /// Сколько часов ещё проработает устройство (None — на зарядке).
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
    /// Заряд >95% — проверка слабого кабеля неинформативна (плавающий заряд).
    NearlyFull,
    /// Идёт накопление замера (первые 10 минут после подключения).
    Measuring,
    Ok,
    /// Кабель или порт не справляются: за 10+ минут заряд продолжает убывать.
    InsufficientCable,
    Overheating,
}

#[derive(Debug, Clone, Copy)]
pub struct PowerSample {
    pub plugged: bool,
    pub level_pct: u8,
    /// Остаток заряда в мкА·ч (`BATTERY_PROPERTY_CHARGE_COUNTER`), если доступен.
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

/// Извлекает человекочитаемый текст питания из JSON, который пишет GuardEngine.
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
        // Слабый порт ноутбука: проценты почти не изменились, но счётчик заряда упал на 40 мА·ч за 10 минут.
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

        // Розетка 2 А: счётчик заряда растёт.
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

        // Почти полный заряд и перегрев.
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
}
