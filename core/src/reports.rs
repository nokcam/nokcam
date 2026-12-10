//! «Отметка жизни» раз в сутки и недельный отчёт простыми словами (ТЗ, п. 5.4 и 5.5).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportKind {
    DailyHeartbeat,
    WeeklySummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportConfig {
    /// Включена ли ежесуточная «отметка жизни» (по умолчанию да).
    pub daily_enabled: bool,
    /// Час локального времени для ежедневной отметки (0..23).
    pub daily_hour: u8,
    /// Включён ли недельный отчёт (по умолчанию да).
    pub weekly_enabled: bool,
}

impl Default for ReportConfig {
    fn default() -> Self {
        Self {
            daily_enabled: true,
            daily_hour: 9,
            weekly_enabled: true,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PeriodStats {
    pub events: u32,
    pub false_alarms: u32,
    pub confirmed: u32,
    pub offline_minutes: u32,
    pub camera_failures: u32,
}

/// Планировщик отчётов: следит, чтобы каждый отчёт уходил не чаще одного раза за период.
pub struct ReportScheduler {
    config: ReportConfig,
    last_daily_day: Option<i64>,
    last_weekly_week: Option<i64>,
}

impl ReportScheduler {
    pub fn new(config: ReportConfig) -> Self {
        Self {
            config,
            last_daily_day: None,
            last_weekly_week: None,
        }
    }

    /// Проверить, какой отчёт пора отправить. `day_number` — целые сутки от эпохи,
    /// `week_number` — целые недели, `hour` — локальный час, `weekday` — 0=пн..6=вс.
    pub fn poll(
        &mut self,
        day_number: i64,
        week_number: i64,
        hour: u8,
        weekday: u8,
    ) -> Option<ReportKind> {
        if self.config.weekly_enabled
            && weekday == 6
            && hour >= self.config.daily_hour
            && self.last_weekly_week != Some(week_number)
        {
            self.last_weekly_week = Some(week_number);
            return Some(ReportKind::WeeklySummary);
        }
        if self.config.daily_enabled
            && hour >= self.config.daily_hour
            && self.last_daily_day != Some(day_number)
        {
            self.last_daily_day = Some(day_number);
            return Some(ReportKind::DailyHeartbeat);
        }
        None
    }
}

pub fn daily_heartbeat_text(events_today: u32) -> String {
    format!("✅ Система работает, событий за сутки: {events_today}")
}

pub fn weekly_summary_text(stats: &PeriodStats, place: &str) -> String {
    let mut lines = vec![format!("📋 Что произошло за неделю — {place}")];
    if stats.events == 0 {
        lines.push("Срабатываний не было — всё спокойно.".to_string());
    } else {
        lines.push(format!("Срабатываний: {}.", stats.events));
        if stats.false_alarms > 0 {
            lines.push(format!(
                "Отмечено ложными: {} — детектор подстроился.",
                stats.false_alarms
            ));
        }
        if stats.confirmed > 0 {
            lines.push(format!("Подтверждено тревог: {}.", stats.confirmed));
        }
    }
    if stats.offline_minutes > 0 {
        lines.push(format!(
            "Связи не было суммарно {} мин — записи за это время сохранены на устройстве.",
            stats.offline_minutes
        ));
    } else {
        lines.push("Связь работала всю неделю без обрывов.".to_string());
    }
    if stats.camera_failures > 0 {
        lines.push(format!("Сбоев камеры: {}.", stats.camera_failures));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heartbeat_fires_once_per_day() {
        let mut sched = ReportScheduler::new(ReportConfig {
            daily_hour: 9,
            weekly_enabled: false,
            daily_enabled: true,
        });
        assert_eq!(sched.poll(100, 14, 8, 3), None);
        assert_eq!(sched.poll(100, 14, 9, 3), Some(ReportKind::DailyHeartbeat));
        assert_eq!(sched.poll(100, 14, 15, 3), None);
        assert_eq!(sched.poll(101, 14, 9, 4), Some(ReportKind::DailyHeartbeat));
    }

    #[test]
    fn weekly_summary_in_plain_words() {
        let text = weekly_summary_text(
            &PeriodStats {
                events: 7,
                false_alarms: 2,
                confirmed: 1,
                offline_minutes: 15,
                camera_failures: 0,
            },
            "Прихожая",
        );
        assert!(text.contains("Срабатываний: 7"));
        assert!(text.contains("ложными: 2"));
        assert!(text.contains("15 мин"));
    }
}
