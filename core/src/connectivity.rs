//! Автоматический выбор уровня работы по качеству связи (ТЗ, карта «Проверка связи»).
//! Полный → снимки → уведомления → без связи. Закономерности просадок — простая арифметика по часам.

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum LinkLevel {
    Offline,
    NotificationsOnly,
    Snapshots,
    Full,
}

impl LinkLevel {
    pub fn explanation(self) -> &'static str {
        match self {
            Self::Full => "Полный режим: видео, живой просмотр, рупор и снимки",
            Self::Snapshots => "Связь слабая для видео — отправляем снимки событий",
            Self::NotificationsOnly => "Связь очень медленная — только текстовые уведомления",
            Self::Offline => "Нет связи — записываем всё на устройство и доставим сводку позже",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct LinkThresholds {
    /// Минимум свободной скорости для полного режима (по умолчанию 5 Мбит/с).
    pub full_mbps: f32,
    /// Минимум для отправки снимков (по умолчанию 0.5 Мбит/с).
    pub snapshots_mbps: f32,
    /// Минимум для текста (по умолчанию 0.05 Мбит/с = 50 кбит/с).
    pub text_mbps: f32,
}

impl Default for LinkThresholds {
    fn default() -> Self {
        Self {
            full_mbps: 5.0,
            snapshots_mbps: 0.5,
            text_mbps: 0.05,
        }
    }
}

pub fn classify_link(online: bool, free_mbps: f32, thresholds: &LinkThresholds) -> LinkLevel {
    if !online {
        LinkLevel::Offline
    } else if free_mbps >= thresholds.full_mbps {
        LinkLevel::Full
    } else if free_mbps >= thresholds.snapshots_mbps {
        LinkLevel::Snapshots
    } else if free_mbps >= thresholds.text_mbps {
        LinkLevel::NotificationsOnly
    } else {
        LinkLevel::Offline
    }
}

/// Наблюдение за скоростью в конкретный час суток.
#[derive(Debug, Clone, Copy)]
pub struct SpeedSample {
    pub hour: u8,
    pub mbps: f32,
}

/// Ищет часы, когда скорость стабильно падает в 3+ раза относительно обычной для этого устройства.
pub fn detect_slow_hours(samples: &[SpeedSample]) -> Vec<u8> {
    if samples.len() < 12 {
        return Vec::new();
    }
    let mut hourly_sum = [0.0f32; 24];
    let mut hourly_count = [0u32; 24];
    for s in samples {
        let idx = usize::from(s.hour % 24);
        hourly_sum[idx] += s.mbps;
        hourly_count[idx] += 1;
    }
    let valid_hours: Vec<usize> = (0..24).filter(|&h| hourly_count[h] >= 2).collect();
    if valid_hours.len() < 4 {
        return Vec::new();
    }
    let median_of_hours = {
        let mut avgs: Vec<f32> = valid_hours
            .iter()
            .map(|&h| hourly_sum[h] / hourly_count[h] as f32)
            .collect();
        avgs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        avgs[avgs.len() / 2]
    };
    if median_of_hours <= 0.1 {
        return Vec::new();
    }
    valid_hours
        .into_iter()
        .filter(|&h| hourly_sum[h] / hourly_count[h] as f32 <= median_of_hours / 3.0)
        .map(|h| h as u8)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_switch_by_free_bandwidth() {
        let th = LinkThresholds::default();
        assert_eq!(classify_link(false, 100.0, &th), LinkLevel::Offline);
        assert_eq!(classify_link(true, 0.02, &th), LinkLevel::Offline);
        assert_eq!(classify_link(true, 0.1, &th), LinkLevel::NotificationsOnly);
        assert_eq!(classify_link(true, 1.2, &th), LinkLevel::Snapshots);
        assert_eq!(classify_link(true, 6.0, &th), LinkLevel::Full);
    }

    #[test]
    fn evening_congestion_detected_without_ai() {
        let mut samples = Vec::new();
        for _day in 0..4 {
            for hour in [8u8, 10, 12, 14, 16] {
                samples.push(SpeedSample { hour, mbps: 20.0 });
            }
            for hour in [20u8, 21, 22] {
                samples.push(SpeedSample { hour, mbps: 2.0 });
            }
        }
        assert_eq!(detect_slow_hours(&samples), vec![20, 21, 22]);
    }
}
