//! Настройки устройства в 0.1: атомарное хранение, горячее/перезапуск применение, экспорт без секретов.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::motion::{CELL_COUNT, MotionConfig};
use crate::night::{NightConfig, NightSchedule};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RestartReason {
    CameraChanged,
    RotationChanged,
    RecordAudioChanged,
    PowerModeChanged,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceSettings {
    pub schema_version: u32,
    pub place_name: String,
    pub place_outside: bool,
    pub camera_id: Option<String>,
    pub rotation_deg: u16,
    pub sensitivity: u8,
    pub large_only: bool,
    pub masked_cells: [u64; 3],
    pub night_enabled: bool,
    pub night_schedule: NightSchedule,
    pub night_config: NightConfig,
    pub night_hearing: bool,
    /// Подсвечивать тревогу в темноте фонариком.
    #[serde(default)]
    pub flash_in_dark: bool,
    pub record_audio: bool,
    pub siren_default_secs: u32,
    pub siren_auto: bool,
    pub quota_mb: u64,
    pub power_saving: bool,
    pub stealth_mode: bool,
    pub language: String,
    pub heartbeat_enabled: bool,
    /// Время на выход из помещения до начала тревог (секунды).
    #[serde(default = "default_exit_delay")]
    pub exit_delay_secs: u32,
    /// Длительность видеоролика обычного события движения (секунды).
    #[serde(default = "default_event_clip")]
    pub event_clip_secs: u32,
    /// Через сколько секунд без реакции включать непрерывную запись (0 — выкл.).
    #[serde(default = "default_auto_emergency")]
    pub auto_emergency_secs: u32,
}

fn default_exit_delay() -> u32 {
    60
}

fn default_event_clip() -> u32 {
    15
}

fn default_auto_emergency() -> u32 {
    180
}

impl Default for DeviceSettings {
    fn default() -> Self {
        Self {
            schema_version: 1,
            place_name: "Камера 1".to_string(),
            place_outside: false,
            camera_id: None,
            rotation_deg: 0,
            sensitivity: 50,
            large_only: false,
            masked_cells: [0; 3],
            night_enabled: true,
            night_schedule: NightSchedule {
                start_min: 22 * 60,
                end_min: 7 * 60,
            },
            night_config: NightConfig::default(),
            night_hearing: false,
            flash_in_dark: false,
            record_audio: false,
            siren_default_secs: 30,
            siren_auto: false,
            quota_mb: 512,
            power_saving: true,
            stealth_mode: false,
            language: "ru".to_string(),
            heartbeat_enabled: true,
            exit_delay_secs: 60,
            event_clip_secs: 15,
            auto_emergency_secs: 180,
        }
    }
}

impl DeviceSettings {
    pub fn motion_config(&self) -> MotionConfig {
        MotionConfig::from_sensitivity(self.sensitivity, self.large_only)
    }

    pub fn masked_count(&self) -> usize {
        (0..CELL_COUNT)
            .filter(|&i| (self.masked_cells[i / 64] >> (i % 64)) & 1 != 0)
            .count()
    }

    /// Валидация перед сохранением: часы, квота, поворот и защита от полностью слепой камеры.
    pub fn validate(&self) -> Result<(), String> {
        if self.place_name.trim().is_empty() {
            return Err("Название места не может быть пустым".to_string());
        }
        if self.sensitivity > 100 {
            return Err("Чувствительность должна быть от 0 до 100".to_string());
        }
        if !matches!(self.rotation_deg, 0 | 90 | 180 | 270) {
            return Err("Поворот камеры должно быть кратен 90°".to_string());
        }
        if !(64..=65_536).contains(&self.quota_mb) {
            return Err("Квота записей должна быть от 64 до 65536 МБ".to_string());
        }
        if !(5..=3600).contains(&self.siren_default_secs) {
            return Err("Длительность сирены должна быть от 5 с до 1 ч".to_string());
        }
        if self.exit_delay_secs > 300 {
            return Err("Задержка выхода должна быть от 0 до 300 с".to_string());
        }
        if !(5..=120).contains(&self.event_clip_secs) {
            return Err("Длительность ролика события должна быть от 5 до 120 с".to_string());
        }
        Ok(())
    }

    /// Какие изменения требуют перезапуска захвата, а какие применяются на лету.
    pub fn restart_reasons(&self, next: &Self) -> Vec<RestartReason> {
        let mut reasons = Vec::new();
        if self.camera_id != next.camera_id {
            reasons.push(RestartReason::CameraChanged);
        }
        if self.rotation_deg != next.rotation_deg {
            reasons.push(RestartReason::RotationChanged);
        }
        if self.record_audio != next.record_audio {
            reasons.push(RestartReason::RecordAudioChanged);
        }
        if self.power_saving != next.power_saving {
            reasons.push(RestartReason::PowerModeChanged);
        }
        reasons
    }

    /// Экспорт настроек для переноса: здесь по определению нет токена бота, PIN, chat_id и записей.
    pub fn export_public_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn import_public_json(json: &str) -> Result<Self, String> {
        let mut parsed: Self =
            serde_json::from_str(json).map_err(|e| format!("Файл настроек повреждён: {e}"))?;
        parsed.place_name = parsed.place_name.trim().to_string();
        parsed.validate()?;
        Ok(parsed)
    }
}

pub struct SettingsStore {
    path: PathBuf,
}

impl SettingsStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn load(&self) -> io::Result<DeviceSettings> {
        if !self.path.exists() {
            return Ok(DeviceSettings::default());
        }
        let raw = fs::read_to_string(&self.path)?;
        DeviceSettings::import_public_json(&raw)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// Атомарная запись: сначала во временный файл, затем переименование.
    pub fn save(&self, settings: &DeviceSettings) -> io::Result<()> {
        settings
            .validate()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let data = serde_json::to_string_pretty(settings)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        fs::write(&tmp, data)?;
        fs::rename(&tmp, &self.path)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn settings_roundtrip_and_hot_vs_restart() {
        let tmp = TempDir::new().unwrap();
        let store = SettingsStore::new(tmp.path().join("settings.json"));
        let base = store.load().unwrap();
        assert_eq!(base.sensitivity, 50);

        let mut next = base.clone();
        next.place_name = "Прихожая".to_string();
        next.sensitivity = 80;
        assert!(next.restart_reasons(&base).is_empty());

        next.record_audio = true;
        next.rotation_deg = 90;
        assert_eq!(
            next.restart_reasons(&base),
            vec![
                RestartReason::RotationChanged,
                RestartReason::RecordAudioChanged
            ]
        );

        store.save(&next).unwrap();
        let loaded = store.load().unwrap();
        assert_eq!(loaded, next);
    }

    #[test]
    fn validation_rejects_bad_values_and_export_has_no_secrets() {
        let mut s = DeviceSettings {
            sensitivity: 101,
            ..DeviceSettings::default()
        };
        assert!(s.validate().is_err());
        s.sensitivity = 50;
        s.quota_mb = 1;
        assert!(s.validate().is_err());
        s.quota_mb = 512;
        let json = s.export_public_json().unwrap();
        assert!(!json.contains("token"));
        assert!(!json.contains("pin"));
        assert!(!json.contains("chat_id"));
        assert_eq!(DeviceSettings::import_public_json(&json).unwrap(), s);
    }
}
