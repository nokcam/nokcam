//! Device settings in 0.1: atomic storage, hot vs restart application, export without secrets.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::motion::{CELL_COUNT, MotionConfig};
use crate::night::{NightConfig, NightSchedule};
use crate::notify::NotifySettings;

/// Current settings schema version (v1 → v2: missing fields backfilled from defaults).
pub const CURRENT_SCHEMA_VERSION: u32 = 2;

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
    /// Flashlight illumination for alerts in the dark.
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
    /// Exit delay before motion alerts start (seconds).
    #[serde(default = "default_exit_delay")]
    pub exit_delay_secs: u32,
    /// Duration of a regular motion event video clip (seconds).
    #[serde(default = "default_event_clip")]
    pub event_clip_secs: u32,
    /// Seconds without a response before switching to continuous recording (0 — off).
    #[serde(default = "default_auto_emergency")]
    pub auto_emergency_secs: u32,
    /// Notification tiering and anti-noise escalation (see `notify` module).
    #[serde(default)]
    pub notify: NotifySettings,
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
            schema_version: CURRENT_SCHEMA_VERSION,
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
            notify: NotifySettings::default(),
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

    /// Validation before saving: hours, quota, rotation, and protection against a fully blinded camera.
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
        self.notify.validate()?;
        Ok(())
    }

    /// Which changes require restarting capture and which apply on the fly.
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

    /// Export settings for transfer: by definition contains no bot token, PIN, chat_id, or recordings.
    pub fn export_public_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    pub fn import_public_json(json: &str) -> Result<Self, String> {
        let mut raw: serde_json::Value =
            serde_json::from_str(json).map_err(|e| format!("Файл настроек повреждён: {e}"))?;
        let obj = raw
            .as_object_mut()
            .ok_or_else(|| "Файл настроек должен быть JSON-объектом".to_string())?;
        let file_version = obj
            .get("schema_version")
            .and_then(|v| v.as_u64())
            .unwrap_or(1) as u32;
        if file_version > CURRENT_SCHEMA_VERSION {
            return Err(format!(
                "Файл настроек создан в более новой версии nokcam (схема {file_version} > {CURRENT_SCHEMA_VERSION})"
            ));
        }
        // Backfill missing fields (including nested night_schedule/night_config)
        // with defaults: older configs need no manual adjustment after an update.
        let defaults = serde_json::to_value(DeviceSettings::default())
            .map_err(|e| format!("Ошибка шаблона настроек: {e}"))?;
        fill_missing_fields(&mut raw, &defaults);
        if let Some(obj) = raw.as_object_mut() {
            obj.insert(
                "schema_version".to_string(),
                serde_json::Value::from(CURRENT_SCHEMA_VERSION),
            );
        }
        let mut parsed: Self =
            serde_json::from_value(raw).map_err(|e| format!("Файл настроек повреждён: {e}"))?;
        parsed.place_name = parsed.place_name.trim().to_string();
        parsed.validate()?;
        Ok(parsed)
    }
}

/// Recursively fills missing object fields with values from the default template.
fn fill_missing_fields(target: &mut serde_json::Value, defaults: &serde_json::Value) {
    if let (Some(t), Some(d)) = (target.as_object_mut(), defaults.as_object()) {
        for (key, def_val) in d {
            match t.get_mut(key) {
                Some(existing) if existing.is_object() && def_val.is_object() => {
                    fill_missing_fields(existing, def_val);
                }
                Some(_) => {}
                None => {
                    t.insert(key.clone(), def_val.clone());
                }
            }
        }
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

    /// Atomic write: write to a temporary file first, then rename.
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
    fn legacy_config_v1_gets_missing_fields_from_defaults() {
        // Legacy v1 export without flash_in_dark, clip timeouts, and nested night_config fields.
        let legacy = r#"{
            "schema_version": 1,
            "place_name": "  Дача  ",
            "sensitivity": 70,
            "night_config": {}
        }"#;
        let migrated = DeviceSettings::import_public_json(legacy).unwrap();
        assert_eq!(migrated.schema_version, CURRENT_SCHEMA_VERSION);
        assert_eq!(migrated.place_name, "Дача");
        assert_eq!(migrated.sensitivity, 70);
        assert_eq!(migrated.quota_mb, 512);
        assert_eq!(migrated.exit_delay_secs, 60);
        assert_eq!(migrated.event_clip_secs, 15);
        assert!(!migrated.flash_in_dark);
        assert_eq!(migrated.night_config, NightConfig::default());

        // Even if schema_version is missing entirely (earliest format), the file still loads.
        let ancient = DeviceSettings::import_public_json(r#"{"place_name":"Гараж"}"#).unwrap();
        assert_eq!(ancient.schema_version, CURRENT_SCHEMA_VERSION);
        assert_eq!(ancient.place_name, "Гараж");
        // The additive notify block is backfilled with defaults for older configs.
        assert_eq!(ancient.notify, NotifySettings::default());
        assert_eq!(ancient.notify.device.silent_after_sec, 600);
    }

    #[test]
    fn config_from_newer_app_version_is_rejected() {
        let future = format!(
            r#"{{"schema_version": {}, "place_name": "Дом"}}"#,
            CURRENT_SCHEMA_VERSION + 1
        );
        let err = DeviceSettings::import_public_json(&future).unwrap_err();
        assert!(err.contains("более новой версии"));
    }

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
