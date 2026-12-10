//! Ночной режим и «ночной слух» (ТЗ, п. 5.4).
//! Расписание ночи, адаптивный порог уровня звука по часам суток и детекция света в темноте.

use serde::{Deserialize, Serialize};

/// Расписание ночного режима в минутах от полуночи (поддерживает переход через полночь).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NightSchedule {
    pub start_min: u16,
    pub end_min: u16,
}

impl NightSchedule {
    pub fn new(
        start_hour: u8,
        start_min: u8,
        end_hour: u8,
        end_min: u8,
    ) -> Result<Self, &'static str> {
        if start_hour > 23 || end_hour > 23 || start_min > 59 || end_min > 59 {
            return Err("некорректное время");
        }
        let start = u16::from(start_hour) * 60 + u16::from(start_min);
        let end = u16::from(end_hour) * 60 + u16::from(end_min);
        if start == end {
            return Err("начало и конец ночного режима совпадают");
        }
        Ok(Self {
            start_min: start,
            end_min: end,
        })
    }

    pub fn is_night(&self, minutes_since_midnight: u16) -> bool {
        let t = minutes_since_midnight % 1440;
        if self.start_min < self.end_min {
            t >= self.start_min && t < self.end_min
        } else {
            t >= self.start_min || t < self.end_min
        }
    }
}

/// Настраиваемые параметры ночи (ТЗ, п. 5.4 — регуляторы в «Дополнительно»).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NightConfig {
    /// Длительность свечения фонарика при срабатывании, миллисекунды (по умолчанию 7 с).
    pub torch_duration_ms: i64,
    /// Длительность записи видео во время свечения, миллисекунды.
    pub torch_recording_ms: i64,
    /// На сколько децибел выше фона считается скачок (чувствительность слуха).
    pub sound_spike_db: f32,
    /// Минимальная пауза между срабатываниями слуха, миллисекунды (антидиско).
    pub min_trigger_interval_ms: i64,
    /// Порог средней яркости кадра, ниже которого сцена считается тёмной (0..255).
    pub dark_luma_threshold: f32,
}

impl Default for NightConfig {
    fn default() -> Self {
        Self {
            torch_duration_ms: 7_000,
            torch_recording_ms: 10_000,
            sound_spike_db: 12.0,
            min_trigger_interval_ms: 120_000,
            dark_luma_threshold: 30.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HearingResult {
    pub is_spike: bool,
    pub baseline_db: f32,
    pub level_db: f32,
}

/// «Ночной слух»: учит фоновый уровень по часам суток (0..23) и ловит скачки без записи звука.
pub struct NightHearing {
    config: NightConfig,
    hourly_baseline: [Option<f32>; 24],
    last_trigger_ms: Option<i64>,
    alpha: f32,
}

impl NightHearing {
    pub fn new(config: NightConfig) -> Self {
        Self {
            config,
            hourly_baseline: [None; 24],
            last_trigger_ms: None,
            alpha: 0.05,
        }
    }

    /// Принять текущий уровень микрофона (дБ) для часа суток и момента времени.
    pub fn process_level(&mut self, hour: u8, level_db: f32, now_ms: i64) -> HearingResult {
        let idx = usize::from(hour % 24);
        let baseline = self.hourly_baseline[idx].unwrap_or(level_db);
        let cooled_down = self
            .last_trigger_ms
            .map(|last| now_ms - last >= self.config.min_trigger_interval_ms)
            .unwrap_or(true);
        let is_spike = level_db >= baseline + self.config.sound_spike_db && cooled_down;

        if is_spike {
            self.last_trigger_ms = Some(now_ms);
            // Во время скачка фон не перетягиваем вверх, чтобы повторный шум не «приучал» порог.
        } else {
            let next = baseline + (level_db - baseline) * self.alpha;
            self.hourly_baseline[idx] = Some(next);
        }

        HearingResult {
            is_spike,
            baseline_db: baseline,
            level_db,
        }
    }
}

/// Событие освещения в темноте на основе результата детектора движения.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DarkLightEvent {
    /// Сцена была тёмной и резко стала светлой (включили свет).
    LightTurnedOn,
    /// На тёмном фоне движется светлое пятно (чужой фонарик или фары).
    MovingLightSpot,
}

pub fn detect_dark_light(
    config: &NightConfig,
    prev_mean_luma: Option<f32>,
    mean_luma: f32,
    illumination_shift: bool,
    is_motion: bool,
) -> Option<DarkLightEvent> {
    let prev = prev_mean_luma?;
    if illumination_shift
        && prev < config.dark_luma_threshold
        && mean_luma >= config.dark_luma_threshold
    {
        return Some(DarkLightEvent::LightTurnedOn);
    }
    if is_motion
        && prev < config.dark_luma_threshold
        && mean_luma < config.dark_luma_threshold * 1.5
    {
        return Some(DarkLightEvent::MovingLightSpot);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_handles_overnight_window() {
        let night = NightSchedule::new(22, 0, 7, 0).unwrap();
        assert!(night.is_night(23 * 60));
        assert!(night.is_night(3 * 60));
        assert!(!night.is_night(12 * 60));
        assert!(!night.is_night(8 * 60));
        assert!(NightSchedule::new(10, 0, 10, 0).is_err());
    }

    #[test]
    fn hearing_learns_baseline_and_rate_limits_spikes() {
        let mut hearing = NightHearing::new(NightConfig {
            sound_spike_db: 10.0,
            min_trigger_interval_ms: 60_000,
            ..NightConfig::default()
        });
        for i in 0..20 {
            let res = hearing.process_level(2, 30.0, i * 1000);
            assert!(!res.is_spike);
        }
        // Шорох +25 дБ — тревога.
        let spike = hearing.process_level(2, 55.0, 30_000);
        assert!(spike.is_spike);
        // Повторный шум через 10 с — подавлен антидиско.
        let repeat = hearing.process_level(2, 58.0, 40_000);
        assert!(!repeat.is_spike);
        // После паузы — снова реагирует.
        let later = hearing.process_level(2, 58.0, 95_000);
        assert!(later.is_spike);
    }

    #[test]
    fn detects_light_in_dark_and_foreign_flashlight() {
        let cfg = NightConfig::default();
        assert_eq!(
            detect_dark_light(&cfg, Some(10.0), 120.0, true, false),
            Some(DarkLightEvent::LightTurnedOn)
        );
        assert_eq!(
            detect_dark_light(&cfg, Some(12.0), 20.0, false, true),
            Some(DarkLightEvent::MovingLightSpot)
        );
        assert_eq!(
            detect_dark_light(&cfg, Some(100.0), 115.0, true, false),
            None
        );
    }
}
