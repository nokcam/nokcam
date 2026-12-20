//! Daily "heartbeat" and a weekly plain-language summary (spec, sections 5.4 and 5.5).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportKind {
    DailyHeartbeat,
    WeeklySummary,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReportConfig {
    /// Whether the daily heartbeat is enabled (default: true).
    pub daily_enabled: bool,
    /// Local hour for the daily heartbeat (0..23).
    pub daily_hour: u8,
    /// Whether the weekly summary is enabled (default: true).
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

/// Report scheduler: ensures each report is sent at most once per period.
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

    /// Check which report is due. `day_number` — whole days since the epoch,
    /// `week_number` — whole weeks, `hour` — local hour, `weekday` — 0=Mon..6=Sun.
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
