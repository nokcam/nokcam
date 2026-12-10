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

#[cfg(test)]
mod tests {
    use super::*;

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
}
