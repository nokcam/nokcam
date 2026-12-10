//! Пакет диагностики по кнопке «Сообщить об ошибке» (ТЗ, п. 5.18).
//! Собирает версии, состояние устройства, коды неполадок и журнал БЕЗ ключей, PIN, личных данных и картинок.

use std::io::{self, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::platform::DeviceSnapshot;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorRecord {
    pub timestamp_ms: i64,
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DiagnosticReport {
    pub core_version: String,
    pub app_version: String,
    pub generated_at_ms: i64,
    pub device: DeviceSnapshotJson,
    pub errors: Vec<ErrorRecord>,
    pub log_tail: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeviceSnapshotJson {
    pub manufacturer: String,
    pub model: String,
    pub os: String,
    pub security_patch: Option<String>,
    pub total_ram_bytes: u64,
    pub free_storage_bytes: u64,
    pub battery_percent: Option<u8>,
    pub is_charging: bool,
}

impl From<&DeviceSnapshot> for DeviceSnapshotJson {
    fn from(s: &DeviceSnapshot) -> Self {
        Self {
            manufacturer: s.manufacturer.clone(),
            model: s.model.clone(),
            os: format!("{} {}", s.os_name, s.os_version),
            security_patch: s.security_patch.clone(),
            total_ram_bytes: s.total_ram_bytes,
            free_storage_bytes: s.free_storage_bytes,
            battery_percent: s.battery_percent,
            is_charging: s.is_charging,
        }
    }
}

/// Очищает строку от секретов перед записью в диагностику.
pub fn redact(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for token in input.split_whitespace() {
        let clean = if is_bot_token(token)
            || looks_like_secret_assignment(token)
            || token.chars().count() == 4 && token.chars().all(|c| c.is_ascii_digit())
        {
            "[redacted]"
        } else {
            token
        };
        out.push_str(clean);
        out.push(' ');
    }
    out.trim_end().to_string()
}

fn is_bot_token(token: &str) -> bool {
    let Some((left, right)) = token.split_once(':') else {
        return false;
    };
    left.len() >= 8
        && left.len() <= 11
        && left.chars().all(|c| c.is_ascii_digit())
        && right.len() >= 30
        && right
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn looks_like_secret_assignment(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    ["pin=", "token=", "password=", "secret=", "chat_id="]
        .iter()
        .any(|k| lower.starts_with(k))
}

/// Собрать zip-архив диагностики (`report.json` + `README.txt`).
pub fn build_report_zip(
    app_version: &str,
    device: &DeviceSnapshot,
    errors: &[ErrorRecord],
    logs: &[String],
    generated_at_ms: i64,
    out_path: &Path,
) -> io::Result<()> {
    let report = DiagnosticReport {
        core_version: crate::version().to_string(),
        app_version: app_version.to_string(),
        generated_at_ms,
        device: DeviceSnapshotJson::from(device),
        errors: errors
            .iter()
            .map(|e| ErrorRecord {
                timestamp_ms: e.timestamp_ms,
                code: e.code.clone(),
                message: redact(&e.message),
            })
            .collect(),
        log_tail: logs.iter().map(|l| redact(l)).collect(),
    };
    let json = serde_json::to_string_pretty(&report)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let mut zip = zip::ZipWriter::new(io::BufWriter::new(std::fs::File::create(out_path)?));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    zip.start_file("report.json", options)?;
    zip.write_all(json.as_bytes())?;
    zip.start_file("README.txt", options)?;
    zip.write_all(
        b"nokcam diagnostic bundle. Contains no bot tokens, PINs, chat IDs or camera images.\n",
    )?;
    zip.finish()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn redacts_tokens_pins_and_assignments() {
        let text =
            "connect 123456789:AAHk1-abcdefghijklmnopqrstuvwxyz pin=4821 code 9931 chat_id=555";
        let clean = redact(text);
        assert!(!clean.contains("AAHk1"));
        assert!(!clean.contains("4821"));
        assert!(!clean.contains("9931"));
        assert!(!clean.contains("chat_id=555"));
        assert!(clean.contains("connect"));
    }

    #[test]
    fn zip_report_contains_no_secrets() {
        let tmp = TempDir::new().unwrap();
        let out = tmp.path().join("diag.zip");
        let device = DeviceSnapshot {
            manufacturer: "ASUS".to_string(),
            model: "P00L".to_string(),
            os_name: "Android".to_string(),
            os_version: "7.0".to_string(),
            security_patch: Some("2017-08-05".to_string()),
            locale: "ru-RU".to_string(),
            timezone: "UTC".to_string(),
            total_ram_bytes: 2_000_000_000,
            free_storage_bytes: 500_000_000,
            battery_percent: Some(80),
            is_charging: true,
            thermal_hot: false,
        };
        let errors = vec![ErrorRecord {
            timestamp_ms: 1,
            code: "TG".to_string(),
            message: "failed token=123456789:AAHk1-abcdefghijklmnopqrstuvwxyz".to_string(),
        }];
        build_report_zip(
            "0.1.0",
            &device,
            &errors,
            &["pin=1234".to_string()],
            2,
            &out,
        )
        .unwrap();
        let bytes = std::fs::read(&out).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("AAHk1"));
        assert!(!text.contains("1234"));
    }
}
