//! Email-уведомления о критических тревогах и периодические дайджесты через SMTP (Ветвь 2, задача Н3).
//! Отправка идёт с VPS-хаба независимо от того, какой телефон сейчас выполняет роль головного.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use lettre::message::header::ContentType;
use lettre::transport::smtp::authentication::{Credentials, Mechanism};
use lettre::{Message, SmtpTransport, Transport};
use serde::{Deserialize, Serialize};

const STATE_FILE: &str = "email_state.json";
pub const DAILY_DIGEST_INTERVAL_MS: i64 = 24 * 60 * 60 * 1000;
pub const WEEKLY_DIGEST_INTERVAL_MS: i64 = 7 * DAILY_DIGEST_INTERVAL_MS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_smtp_host")]
    pub smtp_host: String,
    #[serde(default = "default_smtp_port")]
    pub smtp_port: u16,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub from_addr: String,
    #[serde(default)]
    pub to_addrs: Vec<String>,
    #[serde(default = "default_true")]
    pub alerts_enabled: bool,
    #[serde(default = "default_true")]
    pub daily_digest_enabled: bool,
    #[serde(default)]
    pub weekly_digest_enabled: bool,
    /// Разрешить незашифрованный SMTP для локальных релеев (например, Mailpit в Docker).
    #[serde(default)]
    pub allow_plaintext: bool,
}

fn default_smtp_host() -> String {
    "smtp.gmail.com".into()
}
fn default_smtp_port() -> u16 {
    465
}
fn default_true() -> bool {
    true
}

impl Default for EmailConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            smtp_host: default_smtp_host(),
            smtp_port: default_smtp_port(),
            username: String::new(),
            password: String::new(),
            from_addr: String::new(),
            to_addrs: Vec::new(),
            alerts_enabled: true,
            daily_digest_enabled: true,
            weekly_digest_enabled: false,
            allow_plaintext: false,
        }
    }
}

impl EmailConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.smtp_host.trim().is_empty() || self.smtp_port == 0 {
            return Err("Не задан SMTP-сервер или порт".into());
        }
        if !self.allow_plaintext
            && (self.username.trim().is_empty() || self.password.trim().is_empty())
        {
            return Err("Не заданы логин или пароль приложения SMTP".into());
        }
        let from = self.effective_from();
        if !from.contains('@') {
            return Err("Некорректный адрес отправителя".into());
        }
        if self.to_addrs.is_empty() || !self.to_addrs.iter().all(|a| a.contains('@')) {
            return Err("Укажите хотя бы один корректный адрес получателя".into());
        }
        Ok(())
    }

    pub fn effective_from(&self) -> String {
        let f = self.from_addr.trim();
        if !f.is_empty() {
            f.to_string()
        } else if !self.username.trim().is_empty() {
            self.username.trim().to_string()
        } else {
            "noreply@nokcam.local".into()
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct EmailPublicStatus {
    pub enabled: bool,
    pub smtp_host: String,
    pub smtp_port: u16,
    pub username: String,
    pub has_password: bool,
    pub from_addr: String,
    pub to_addrs: Vec<String>,
    pub alerts_enabled: bool,
    pub daily_digest_enabled: bool,
    pub weekly_digest_enabled: bool,
    pub last_error: Option<String>,
    pub total_sent: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EmailState {
    #[serde(default)]
    pub config: EmailConfig,
    #[serde(default)]
    pub last_daily_digest_ms: i64,
    #[serde(default)]
    pub last_weekly_digest_ms: i64,
    #[serde(default)]
    pub retry_after_ms: i64,
    #[serde(default)]
    pub consecutive_failures: u32,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub total_sent: u64,
}

pub struct EmailStore {
    path: PathBuf,
}

impl EmailStore {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            path: root.as_ref().join(STATE_FILE),
        }
    }

    pub fn load(&self) -> EmailState {
        fs::read_to_string(&self.path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, state: &EmailState) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Не удалось создать папку email: {e}"))?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let data = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
        fs::write(&tmp, data).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, &self.path).map_err(|e| e.to_string())
    }

    pub fn public_status(&self, state: &EmailState) -> EmailPublicStatus {
        let c = &state.config;
        EmailPublicStatus {
            enabled: c.enabled,
            smtp_host: c.smtp_host.clone(),
            smtp_port: c.smtp_port,
            username: c.username.clone(),
            has_password: !c.password.trim().is_empty(),
            from_addr: c.effective_from(),
            to_addrs: c.to_addrs.clone(),
            alerts_enabled: c.alerts_enabled,
            daily_digest_enabled: c.daily_digest_enabled,
            weekly_digest_enabled: c.weekly_digest_enabled,
            last_error: state.last_error.clone(),
            total_sent: state.total_sent,
        }
    }
}

/// Отправляет одно письмо через SMTP (порт 465 — TLS-сессия, остальные — STARTTLS).
pub fn send_email(cfg: &EmailConfig, subject: &str, text_body: &str) -> Result<(), String> {
    cfg.validate()?;
    let from = cfg.effective_from();
    let mut builder = Message::builder()
        .from(
            from.parse()
                .map_err(|e| format!("Адрес отправителя: {e}"))?,
        )
        .subject(subject)
        .header(ContentType::TEXT_PLAIN);
    for to in &cfg.to_addrs {
        builder = builder.to(to
            .trim()
            .parse()
            .map_err(|e| format!("Адрес получателя: {e}"))?);
    }
    let message = builder
        .body(text_body.to_string())
        .map_err(|e| format!("Ошибка формирования письма: {e}"))?;

    let creds = Credentials::new(cfg.username.trim().into(), cfg.password.trim().into());
    let transport = if cfg.allow_plaintext {
        let mut b = SmtpTransport::builder_dangerous(cfg.smtp_host.trim())
            .port(cfg.smtp_port)
            .timeout(Some(Duration::from_secs(12)));
        if !cfg.username.trim().is_empty() {
            b = b.credentials(creds);
        }
        b.build()
    } else if cfg.smtp_port == 465 {
        SmtpTransport::relay(cfg.smtp_host.trim())
            .map_err(|e| format!("Ошибка TLS SMTP: {e}"))?
            .port(465)
            .credentials(creds)
            .authentication(vec![Mechanism::Plain])
            .timeout(Some(Duration::from_secs(12)))
            .build()
    } else {
        SmtpTransport::starttls_relay(cfg.smtp_host.trim())
            .map_err(|e| format!("Ошибка STARTTLS SMTP: {e}"))?
            .port(cfg.smtp_port)
            .credentials(creds)
            .authentication(vec![Mechanism::Plain])
            .timeout(Some(Duration::from_secs(12)))
            .build()
    };
    transport
        .send(&message)
        .map_err(|e| format!("Ошибка отправки SMTP: {e}"))?;
    Ok(())
}

pub fn note_email_result(state: &mut EmailState, result: Result<(), String>, now_ms: i64) {
    match result {
        Ok(()) => {
            state.consecutive_failures = 0;
            state.last_error = None;
            state.retry_after_ms = 0;
            state.total_sent += 1;
        }
        Err(e) => {
            state.consecutive_failures += 1;
            let shift_ms = match state.consecutive_failures {
                1 => 5 * 60_000,
                2 => 30 * 60_000,
                _ => 60 * 60_000,
            };
            state.retry_after_ms = now_ms + shift_ms;
            state.last_error = Some(e);
        }
    }
}

/// Проверяет, наступило ли время ежедневного или недельного дайджеста.
pub fn due_digest(state: &EmailState, now_ms: i64) -> Option<&'static str> {
    if !state.config.enabled || now_ms < state.retry_after_ms {
        return None;
    }
    if state.config.weekly_digest_enabled
        && (state.last_weekly_digest_ms == 0
            || now_ms - state.last_weekly_digest_ms >= WEEKLY_DIGEST_INTERVAL_MS)
    {
        return Some("weekly");
    }
    if state.config.daily_digest_enabled
        && (state.last_daily_digest_ms == 0
            || now_ms - state.last_daily_digest_ms >= DAILY_DIGEST_INTERVAL_MS)
    {
        return Some("daily");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn email_state_masks_password_and_backs_off() {
        let dir = TempDir::new().unwrap();
        let store = EmailStore::new(dir.path());
        let mut st = EmailState {
            config: EmailConfig {
                enabled: true,
                username: "noreply@example.com".into(),
                password: "super-secret-app-password".into(),
                to_addrs: vec!["owner@example.com".into()],
                ..EmailConfig::default()
            },
            ..EmailState::default()
        };
        store.save(&st).unwrap();
        let pub_json = serde_json::to_string(&store.public_status(&st)).unwrap();
        assert!(!pub_json.contains("super-secret-app-password"));
        assert!(pub_json.contains("\"has_password\":true"));

        assert_eq!(due_digest(&st, 1_000), Some("daily"));
        note_email_result(&mut st, Err("535 auth failed".into()), 1_000);
        assert!(due_digest(&st, 10_000).is_none());
        assert!(due_digest(&st, 1_000 + 6 * 60_000).is_some());
        note_email_result(&mut st, Ok(()), 500_000);
        assert_eq!(st.total_sent, 1);
        assert!(st.last_error.is_none());
    }

    #[test]
    fn live_mailpit_delivery() {
        let Some(host) = std::env::var("NOKCAM_TEST_SMTP_HOST").ok() else {
            return;
        };
        let msg = Message::builder()
            .from("noreply@nokcam.local".parse().unwrap())
            .to("owner@example.com".parse().unwrap())
            .subject("nokcam Mailpit test")
            .header(ContentType::TEXT_PLAIN)
            .body("Тревога: движение у двери".to_string())
            .unwrap();
        let transport = SmtpTransport::builder_dangerous(&host)
            .port(11025)
            .timeout(Some(Duration::from_secs(5)))
            .build();
        transport.send(&msg).expect("Mailpit accepted message");
    }
}
