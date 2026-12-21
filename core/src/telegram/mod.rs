//! Telegram Bot API: roles, invites, alerts with buttons, and a simple queue (spec, section 5.5).
//! The core talks to Telegram only through the `Transport` trait; tests use a local server.

pub mod hub;
#[cfg(test)]
mod tests;
mod types;

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub use types::{AlertEvent, EventStatus, Invite, Person, Role, Update};

use types::CallbackQuery;

const CALLBACK_OK: &str = "ok";
const CALLBACK_CONFIRM: &str = "confirm";
const CALLBACK_CLIP: &str = "clip";
const CALLBACK_LIVE: &str = "live";

/// Persistent control keyboard below the input field (spec, section 5.5).
pub fn control_keyboard(role: Role) -> Value {
    let mut rows = vec![json!(["📸 Снимок", "📊 Статус", "🎥 Вживую"])];
    if role == Role::Full {
        rows.push(json!(["🛡 Охрана", "🚨 Сирена", "👥 Пригласить"]));
    }
    rows.push(json!(["⚙️ Настройки"]));
    json!({"keyboard": rows, "resize_keyboard": true})
}

/// Persisted bot state: survives polling cycles and process restarts.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotSnapshot {
    pub owner_chat_id: i64,
    pub people: Vec<Person>,
    pub invites: Vec<Invite>,
    pub alerts: Vec<AlertEvent>,
}

/// Bot API interaction errors (spec, sections 5.5 and 5.10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TelegramError {
    /// HTTP 400/401/403 — pointless to retry; log and report via a Telegram card.
    Fatal {
        status: u16,
        description: String,
    },
    /// Network failure or 429/5xx — retry with backoff is allowed.
    Retryable {
        description: String,
    },
    Protocol(String),
}

impl std::fmt::Display for TelegramError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Fatal {
                status,
                description,
            } => write!(f, "Telegram {status}: {description}"),
            Self::Retryable { description } => write!(f, "Telegram retryable: {description}"),
            Self::Protocol(msg) => write!(f, "Telegram protocol: {msg}"),
        }
    }
}

/// Bot API transport: takes a method name and JSON body, returns the `result` field.
pub trait Transport: Send + Sync {
    fn call(&self, method: &str, payload: &Value) -> Result<Value, TelegramError>;

    /// Send a photo with caption and keyboard in one message (multipart over HTTP, stubbed in mocks).
    fn send_photo(
        &self,
        chat_id: i64,
        caption: &str,
        jpeg: &[u8],
        reply_markup: &Value,
    ) -> Result<Value, TelegramError> {
        let _ = jpeg;
        self.call(
            "sendPhoto",
            &json!({"chat_id": chat_id, "caption": caption, "reply_markup": reply_markup}),
        )
    }
}

/// File parameters for multipart upload to the Bot API.
struct UploadFile<'a> {
    field_name: &'a str,
    file_name: &'a str,
    mime: &'a str,
    bytes: &'a [u8],
}

/// Production HTTP transport over `ureq` + `rustls` (no OpenSSL, suitable for Android 7).
#[derive(Clone)]
pub struct HttpTransport {
    agent: ureq::Agent,
    api_root: String,
    token: String,
}

/// Resolver using an address obtained via the OS's standard API; TLS SNI still uses the domain from the URL.
#[derive(Debug)]
struct PinnedResolver {
    ips: Vec<std::net::IpAddr>,
}

impl ureq::unversioned::resolver::Resolver for PinnedResolver {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        _config: &ureq::config::Config,
        _timeout: ureq::unversioned::transport::NextTimeout,
    ) -> Result<ureq::unversioned::resolver::ResolvedSocketAddrs, ureq::Error> {
        let port = uri.port_u16().unwrap_or(443);
        let mut list = <ureq::unversioned::resolver::DefaultResolver as ureq::unversioned::resolver::Resolver>::empty(
            &Default::default(),
        );
        for ip in self.ips.iter().take(16) {
            list.push(std::net::SocketAddr::new(*ip, port));
        }
        Ok(list)
    }
}

impl HttpTransport {
    pub fn new(token: impl Into<String>) -> Self {
        Self::with_api_root("https://api.telegram.org", token)
    }

    pub fn with_api_root(api_root: impl Into<String>, token: impl Into<String>) -> Self {
        Self::with_api_root_and_ip(api_root, token, None)
    }

    /// Variant with an OS-resolved IPv4 address (Android InetAddress avoids getaddrinfo failures after Wi-Fi switches).
    pub fn with_api_root_and_ip(
        api_root: impl Into<String>,
        token: impl Into<String>,
        resolved_ip: Option<std::net::IpAddr>,
    ) -> Self {
        Self::with_api_root_and_ips(api_root, token, resolved_ip.into_iter().collect())
    }

    /// Variant with a list of OS-resolved IPv4 addresses: tries all Telegram addresses in turn.
    pub fn with_api_root_and_ips(
        api_root: impl Into<String>,
        token: impl Into<String>,
        resolved_ips: Vec<std::net::IpAddr>,
    ) -> Self {
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(40)))
            .ip_family(ureq::config::IpFamily::Ipv4Only)
            .build();
        let agent = if resolved_ips.is_empty() {
            config.into()
        } else {
            ureq::Agent::with_parts(
                config,
                ureq::unversioned::transport::DefaultConnector::default(),
                PinnedResolver { ips: resolved_ips },
            )
        };
        Self {
            agent,
            api_root: api_root.into().trim_end_matches('/').to_string(),
            token: token.into(),
        }
    }

    fn send_file(
        &self,
        method: &str,
        upload: UploadFile<'_>,
        chat_id: i64,
        caption: &str,
        reply_markup: Option<&Value>,
    ) -> Result<Value, TelegramError> {
        let boundary = format!("nokcam-{:x}", chat_id.unsigned_abs());
        let mut body = Vec::with_capacity(upload.bytes.len() + 1024);
        let mut add_field = |name: &str, value: &str| {
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
                )
                .as_bytes(),
            );
        };
        add_field("chat_id", &chat_id.to_string());
        add_field("caption", caption);
        if let Some(markup) = reply_markup {
            add_field("reply_markup", &markup.to_string());
        }
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: {}\r\n\r\n",
                upload.field_name, upload.file_name, upload.mime
            )
            .as_bytes(),
        );
        body.extend_from_slice(upload.bytes);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let url = format!("{}/bot{}/{}", self.api_root, self.token, method);
        let mut response = self
            .agent
            .post(&url)
            .header(
                "Content-Type",
                &format!("multipart/form-data; boundary={boundary}"),
            )
            .header("Connection", "close")
            .send(body.as_slice())
            .map_err(map_http_error)?;
        parse_api_response(&mut response)
    }

    /// Send a file as a document to a channel/chat as a backup (no Telegram re-encoding, up to 50 MB).
    pub fn send_document(
        &self,
        chat_id: i64,
        caption: &str,
        file_name: &str,
        bytes: &[u8],
    ) -> Result<Value, TelegramError> {
        self.send_file(
            "sendDocument",
            UploadFile {
                field_name: "document",
                file_name,
                mime: "application/octet-stream",
                bytes,
            },
            chat_id,
            caption,
            None,
        )
    }

    /// Delete a service or outdated message (if the bot has delete permissions).
    pub fn delete_message(&self, chat_id: i64, message_id: i64) -> Result<Value, TelegramError> {
        self.call(
            "deleteMessage",
            &json!({"chat_id": chat_id, "message_id": message_id}),
        )
    }

    /// Send a video clip with a caption (spec, section 5.5 "Send clip").
    pub fn send_video(
        &self,
        chat_id: i64,
        caption: &str,
        mp4: &[u8],
    ) -> Result<Value, TelegramError> {
        self.send_file(
            "sendVideo",
            UploadFile {
                field_name: "video",
                file_name: "event.mp4",
                mime: "video/mp4",
                bytes: mp4,
            },
            chat_id,
            caption,
            None,
        )
    }

    /// Replace the preview frame with a full-resolution photo in the same message (`editMessageMedia`).
    pub fn edit_photo_media(
        &self,
        chat_id: i64,
        message_id: i64,
        jpeg: &[u8],
    ) -> Result<Value, TelegramError> {
        let boundary = format!("nokcam-edit-{:x}", message_id);
        let media = json!({"type": "photo", "media": "attach://full"}).to_string();
        let mut body = Vec::with_capacity(jpeg.len() + 1024);
        let mut add_field = |name: &str, value: &str| {
            body.extend_from_slice(
                format!(
                    "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
                )
                .as_bytes(),
            );
        };
        add_field("chat_id", &chat_id.to_string());
        add_field("message_id", &message_id.to_string());
        add_field("media", &media);
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"full\"; filename=\"full.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n"
            )
            .as_bytes(),
        );
        body.extend_from_slice(jpeg);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let url = format!("{}/bot{}/editMessageMedia", self.api_root, self.token);
        let mut response = self
            .agent
            .post(&url)
            .header(
                "Content-Type",
                &format!("multipart/form-data; boundary={boundary}"),
            )
            .send(body.as_slice())
            .map_err(map_http_error)?;
        parse_api_response(&mut response)
    }

    /// Download a voice message via `getFile` + the Bot API file endpoint.
    pub fn download_voice(&self, file_id: &str) -> Result<Vec<u8>, TelegramError> {
        let info = self.call("getFile", &json!({"file_id": file_id}))?;
        let path = info
            .get("file_path")
            .and_then(Value::as_str)
            .ok_or_else(|| TelegramError::Protocol("no file_path".into()))?;
        let url = format!("{}/file/bot{}/{}", self.api_root, self.token, path);
        let mut response = self.agent.get(&url).call().map_err(map_http_error)?;
        response
            .body_mut()
            .read_to_vec()
            .map_err(|e| TelegramError::Retryable {
                description: e.to_string(),
            })
    }

    /// Quick token and connectivity check via `getMe` (for pre-flight diagnostics).
    pub fn ping(&self) -> Result<String, TelegramError> {
        let value = self.call("getMe", &json!({}))?;
        Ok(value
            .get("username")
            .and_then(Value::as_str)
            .unwrap_or("bot")
            .to_string())
    }

    /// Registers the command menu and short bot description in Telegram (idempotent).
    pub fn configure_menu(&self) -> Result<(), TelegramError> {
        self.call(
            "setMyCommands",
            &json!({
                "commands": [
                    {"command": "status", "description": "Статус охраны и питания"},
                    {"command": "guard", "description": "Панель охраны по камерам"},
                    {"command": "snapshot", "description": "Свежий снимок с камеры"},
                    {"command": "arm", "description": "Включить охрану"},
                    {"command": "disarm", "description": "Снять с охраны"},
                    {"command": "siren", "description": "Включить сирену"},
                    {"command": "invite", "description": "Пригласить семью (просмотр)"},
                    {"command": "help", "description": "Список команд пульта"}
                ]
            }),
        )?;
        self.call(
            "setMyShortDescription",
            &json!({
                "short_description": "Личный охранный пульт nokcam: тревоги, снимки и управление камерами."
            }),
        )?;
        Ok(())
    }

    /// Fetch a batch of updates via `getUpdates` (15s long polling: Telegram responds immediately on an event,
    /// and doesn't wake the modem with empty requests when idle; the 40s client HTTP timeout covers this).
    pub fn get_updates(&self, offset: i64) -> Result<Vec<Update>, TelegramError> {
        let value = self.call("getUpdates", &json!({"offset": offset, "timeout": 15}))?;
        let arr = value
            .as_array()
            .ok_or_else(|| TelegramError::Protocol("updates not array".into()))?;
        Ok(arr
            .iter()
            .filter_map(|v| serde_json::from_value(v.clone()).ok())
            .collect())
    }
}

impl Transport for HttpTransport {
    fn send_photo(
        &self,
        chat_id: i64,
        caption: &str,
        jpeg: &[u8],
        reply_markup: &Value,
    ) -> Result<Value, TelegramError> {
        self.send_file(
            "sendPhoto",
            UploadFile {
                field_name: "photo",
                file_name: "event.jpg",
                mime: "image/jpeg",
                bytes: jpeg,
            },
            chat_id,
            caption,
            Some(reply_markup),
        )
    }

    fn call(&self, method: &str, payload: &Value) -> Result<Value, TelegramError> {
        let url = format!("{}/bot{}/{}", self.api_root, self.token, method);
        let body =
            serde_json::to_string(payload).map_err(|e| TelegramError::Protocol(e.to_string()))?;
        let mut response = self
            .agent
            .post(&url)
            .header("Content-Type", "application/json")
            .send(body.as_bytes())
            .map_err(map_http_error)?;
        parse_api_response(&mut response)
    }
}

fn map_http_error(e: ureq::Error) -> TelegramError {
    match e {
        ureq::Error::StatusCode(code @ (400..=499)) if code != 429 => TelegramError::Fatal {
            status: code,
            description: format!("HTTP {code}"),
        },
        other => TelegramError::Retryable {
            description: other.to_string(),
        },
    }
}

fn parse_api_response(
    response: &mut ureq::http::Response<ureq::Body>,
) -> Result<Value, TelegramError> {
    let text = response
        .body_mut()
        .read_to_string()
        .map_err(|e| TelegramError::Retryable {
            description: e.to_string(),
        })?;
    let parsed: Value =
        serde_json::from_str(&text).map_err(|e| TelegramError::Protocol(e.to_string()))?;
    if parsed.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(TelegramError::Protocol("ok != true".to_string()));
    }
    Ok(parsed.get("result").cloned().unwrap_or(Value::Null))
}

/// Action for which a target device is selected in Telegram (B15).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetAction {
    Snapshot,
    Live,
    Siren,
    Voice,
    Settings,
}

impl TargetAction {
    pub fn title(self) -> &'static str {
        match self {
            Self::Snapshot => "📸 Снимок",
            Self::Live => "🎥 Вживую",
            Self::Siren => "🚨 Сирена",
            Self::Voice => "🎤 Голосовое",
            Self::Settings => "⚙️ Настройки",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "snapshot" => Some(Self::Snapshot),
            "live" => Some(Self::Live),
            "siren" => Some(Self::Siren),
            "voice" => Some(Self::Voice),
            "settings" => Some(Self::Settings),
            _ => None,
        }
    }

    pub fn requires_full(self) -> bool {
        matches!(self, Self::Siren | Self::Voice | Self::Settings)
    }
}

/// Actions the engine asks the caller to execute (checked directly in tests).
#[derive(Debug, Clone, PartialEq)]
pub enum BotAction {
    SendMessage {
        chat_id: i64,
        text: String,
        alert_id: Option<String>,
        role: Role,
    },
    SendPhoto {
        chat_id: i64,
        caption: String,
        jpeg: Vec<u8>,
        alert_id: Option<String>,
        role: Role,
    },
    EditAlertButtons {
        chat_id: i64,
        message_id: i64,
        alert_id: String,
        status: EventStatus,
    },
    /// The owner marked an alert as a false alarm from any chat (even without stored message IDs).
    MarkFalseAlarm {
        alert_id: String,
    },
    AnswerCallback {
        callback_id: String,
        text: String,
    },
    StartEmergencyRecording {
        alert_id: String,
    },
    SendClip {
        chat_id: i64,
        alert_id: String,
    },
    OpenLive {
        chat_id: i64,
        alert_id: String,
    },
    SendStatus {
        chat_id: i64,
        role: Role,
    },
    TakeSnapshot {
        chat_id: i64,
        role: Role,
    },
    SetGuard {
        chat_id: i64,
        arm: bool,
    },
    ToggleGuard {
        chat_id: i64,
    },
    SendGuardPanel {
        chat_id: i64,
        role: Role,
    },
    RefreshGuardPanel {
        chat_id: i64,
        message_id: i64,
        role: Role,
    },
    SetDeviceGuard {
        chat_id: i64,
        device_id: String,
        message_id: Option<i64>,
    },
    ToggleLocalGuard {
        chat_id: i64,
        message_id: Option<i64>,
    },
    ControlSiren {
        chat_id: i64,
        start: bool,
    },
    SendInvite {
        chat_id: i64,
        code: String,
    },
    PlayVoice {
        chat_id: i64,
        file_id: String,
    },
    RequestTarget {
        chat_id: i64,
        action: TargetAction,
        role: Role,
    },
    TargetCommand {
        chat_id: i64,
        action: TargetAction,
        /// `"hub"` is the head unit; otherwise a camera ID in the registry.
        target: String,
        /// For the siren: `true` — turn on for 30s, `false` — turn off.
        start: bool,
        file_id: Option<String>,
        /// For a snapshot: `"back"` or `"front"` if the owner selected a specific lens.
        lens: Option<String>,
    },
    RequestLensPicker {
        chat_id: i64,
        device_id: String,
        message_id: Option<i64>,
    },
    OpenSettings {
        chat_id: i64,
        target: String,
        message_id: Option<i64>,
    },
    ChangeSetting {
        chat_id: i64,
        target: String,
        /// Setting name (`sensitivity`, `large_only`, `night_enabled`, `record_audio`, `siren_auto`, `tech_silent`, `switch_camera`).
        key: String,
        /// New value or step delta (e.g. `10` / `-10` for sensitivity).
        value: Value,
        message_id: Option<i64>,
    },
    CloseTargetPanel {
        chat_id: i64,
        message_id: i64,
        text: String,
    },
}

/// Builds the target-device picker from the live registry so added/removed cameras appear immediately.
pub fn build_target_picker(
    rt: &crate::runtime::CoreRuntime,
    action: TargetAction,
    role: Role,
) -> (String, Value) {
    let text = format!(
        "{} · {}\nВыберите устройство — команда выполнится только на нём.",
        action.title(),
        rt.settings.place_name
    );
    if role == Role::NotifyOnly {
        return (text, json!({"inline_keyboard": []}));
    }
    let action_key = match action {
        TargetAction::Snapshot => "snapshot",
        TargetAction::Live => "live",
        TargetAction::Siren => "siren",
        TargetAction::Voice => "voice",
        TargetAction::Settings => "settings",
    };
    let hub_label = if rt.devices.local_model.is_empty() {
        format!("{} (головное)", rt.settings.place_name)
    } else {
        format!(
            "{} · {} (головное)",
            rt.devices.local_model, rt.settings.place_name
        )
    };
    let mut rows = vec![json!([{
        "text": hub_label,
        "callback_data": format!("t:{action_key}:hub"),
    }])];
    for d in &rt.devices.devices {
        if d.role == crate::devices::DeviceRole::Console {
            continue;
        }
        let icon = if d.online { "🟢" } else { "⚫" };
        let label = if d.zone.is_empty() || d.zone == "Основная" {
            format!("{icon} {}", d.name)
        } else {
            format!("{icon} {} · {}", d.name, d.zone)
        };
        let callback = if action == TargetAction::Snapshot
            && d.online
            && d.telemetry
                .as_ref()
                .map(|t| t.lenses.len() > 1)
                .unwrap_or(false)
        {
            format!("t:snap_lens:{}", d.id)
        } else {
            format!("t:{action_key}:{}", d.id)
        };
        rows.push(json!([{
            "text": label,
            "callback_data": callback,
        }]));
    }
    rows.push(json!([{
        "text": "❌ Отмена",
        "callback_data": "t:cancel",
    }]));
    (text, json!({"inline_keyboard": rows}))
}

/// Telegram engine configuration.
#[derive(Debug, Clone)]
pub struct BotConfig {
    pub place: String,
    /// Merge window for repeated events into one alert, in milliseconds (default 60s).
    pub merge_window_ms: i64,
    /// Simple queue delay before the next recipient, in milliseconds.
    pub queue_step_ms: i64,
}

impl Default for BotConfig {
    fn default() -> Self {
        Self {
            place: "Камера 1".to_string(),
            merge_window_ms: 60_000,
            queue_step_ms: 180_000,
        }
    }
}

/// Bot engine: stores people, invites, and active events.
pub struct BotEngine<T: Transport> {
    transport: T,
    config: BotConfig,
    owner_chat_id: i64,
    people: Vec<Person>,
    invites: Vec<Invite>,
    alerts: Vec<AlertEvent>,
    /// Voice messages awaiting camera selection: chat_id -> (file_id, received_at_ms).
    pending_voices: std::collections::HashMap<i64, (String, i64)>,
}

impl<T: Transport> BotEngine<T> {
    pub fn new(transport: T, config: BotConfig, owner_chat_id: i64) -> Self {
        Self {
            transport,
            config,
            owner_chat_id,
            people: vec![Person {
                chat_id: owner_chat_id,
                user_id: owner_chat_id,
                display_name: "Владелец".to_string(),
                role: Role::Full,
                expires_at_ms: None,
            }],
            invites: Vec::new(),
            alerts: Vec::new(),
            pending_voices: std::collections::HashMap::new(),
        }
    }

    pub fn people(&self) -> &[Person] {
        &self.people
    }

    pub fn snapshot(&self) -> BotSnapshot {
        BotSnapshot {
            owner_chat_id: self.owner_chat_id,
            people: self.people.clone(),
            invites: self.invites.clone(),
            alerts: self.alerts.clone(),
        }
    }

    pub fn from_snapshot(transport: T, config: BotConfig, snap: BotSnapshot) -> Self {
        Self {
            transport,
            config,
            owner_chat_id: snap.owner_chat_id,
            people: snap.people,
            invites: snap.invites,
            alerts: snap.alerts,
            pending_voices: std::collections::HashMap::new(),
        }
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    /// Update the transport (fresh bot token and addresses after a network change).
    pub fn set_transport(&mut self, transport: T) {
        self.transport = transport;
    }

    pub fn alerts(&self) -> &[AlertEvent] {
        &self.alerts
    }

    /// Register an active alert from restored core state without resending the photo.
    pub fn track_alert(&mut self, alert_id: &str, place: &str, started_at_ms: i64) {
        self.track_alert_with_messages(alert_id, place, started_at_ms, Vec::new());
    }

    /// Registers an alert together with the Telegram messages that carry its action buttons.
    pub fn track_alert_with_messages(
        &mut self,
        alert_id: &str,
        place: &str,
        started_at_ms: i64,
        message_ids: Vec<(i64, i64)>,
    ) {
        if let Some(existing) = self.alerts.iter_mut().find(|a| a.id == alert_id) {
            if existing.message_ids.is_empty() && !message_ids.is_empty() {
                existing.message_ids = message_ids;
            }
            return;
        }
        self.alerts.push(AlertEvent {
            id: alert_id.to_string(),
            place: place.to_string(),
            started_at_ms,
            status: EventStatus::Active,
            message_ids,
        });
    }

    pub fn create_invite(&mut self, code: &str, role: Role, now_ms: i64) -> Result<(), String> {
        if self.invites.iter().any(|i| i.code == code) {
            return Err("код уже существует".to_string());
        }
        self.invites.push(Invite {
            code: code.to_string(),
            role,
            expires_at_ms: now_ms + 24 * 60 * 60 * 1000,
            used: false,
        });
        Ok(())
    }

    pub fn send_alert(
        &mut self,
        alert_id: &str,
        caption: &str,
        jpeg: Vec<u8>,
        now_ms: i64,
    ) -> Result<Vec<BotAction>, TelegramError> {
        if let Some(existing) = self.alerts.iter_mut().find(|a| a.id == alert_id) {
            if existing.started_at_ms + self.config.merge_window_ms > now_ms
                && existing.status == EventStatus::Active
            {
                return Ok(Vec::new());
            }
        }

        let mut alert = AlertEvent {
            id: alert_id.to_string(),
            place: self.config.place.clone(),
            started_at_ms: now_ms,
            status: EventStatus::Active,
            message_ids: Vec::new(),
        };
        let mut actions = Vec::new();
        for person in self.active_people(now_ms) {
            let result = self.transport.send_photo(
                person.chat_id,
                caption,
                &jpeg,
                &reply_markup(alert_id, person.role),
            );
            match result {
                Ok(value) => {
                    if let Some(msg_id) = value.get("message_id").and_then(Value::as_i64) {
                        alert.message_ids.push((person.chat_id, msg_id));
                    }
                }
                Err(e @ TelegramError::Fatal { .. }) => {
                    return Err(e);
                }
                Err(TelegramError::Retryable { .. }) | Err(TelegramError::Protocol(_)) => {}
            }
            actions.push(BotAction::SendPhoto {
                chat_id: person.chat_id,
                caption: caption.to_string(),
                jpeg: jpeg.clone(),
                alert_id: Some(alert_id.to_string()),
                role: person.role,
            });
        }
        self.alerts.push(alert);
        Ok(actions)
    }

    /// Process a batch of `getUpdates` updates and return the resulting actions.
    pub fn handle_updates(&mut self, updates: &[Update], now_ms: i64) -> Vec<BotAction> {
        let mut actions = Vec::new();
        for update in updates {
            if let Some(msg) = &update.message {
                // Only handle private chats; ignore groups (spec, section 5.5).
                if msg.chat.kind != "private" {
                    continue;
                }
                let text = msg.text.trim();
                if let Some(code) = text.strip_prefix("/start ") {
                    let code = code.trim();
                    if let Some(invite) = self
                        .invites
                        .iter_mut()
                        .find(|i| i.code == code && !i.used && i.expires_at_ms > now_ms)
                    {
                        invite.used = true;
                        let role = invite.role;
                        let name = msg
                            .from
                            .first_name
                            .clone()
                            .unwrap_or_else(|| "Гость".to_string());
                        self.people.push(Person {
                            chat_id: msg.chat.id,
                            user_id: msg.from.id,
                            display_name: name.clone(),
                            role,
                            expires_at_ms: None,
                        });
                        actions.push(BotAction::SendMessage {
                            chat_id: msg.chat.id,
                            text: format!("Вы подключены как {role}"),
                            alert_id: None,
                            role,
                        });
                        actions.push(BotAction::SendMessage {
                            chat_id: self.owner_chat_id,
                            text: format!("{name} присоединился к системе"),
                            alert_id: None,
                            role: Role::Full,
                        });
                    }
                } else if let Some(name) = text.strip_prefix("/name ") {
                    if let Some(person) = self.people.iter_mut().find(|p| p.chat_id == msg.chat.id)
                    {
                        person.display_name = name.trim().to_string();
                    }
                } else {
                    self.handle_command(
                        msg.chat.id,
                        msg.from.id,
                        text,
                        msg.voice.as_ref(),
                        now_ms,
                        &mut actions,
                    );
                }
            } else if let Some(cb) = &update.callback_query {
                self.handle_callback(cb, now_ms, &mut actions);
            }
        }
        actions
    }

    fn handle_command(
        &mut self,
        chat_id: i64,
        user_id: i64,
        text: &str,
        voice: Option<&types::Voice>,
        now_ms: i64,
        actions: &mut Vec<BotAction>,
    ) {
        let person = self
            .active_people(now_ms)
            .find(|p| p.chat_id == chat_id && p.user_id == user_id)
            .cloned();
        let is_owner = chat_id == self.owner_chat_id;
        let Some(person) = person else {
            if is_owner {
                actions.push(BotAction::SendMessage {
                    chat_id,
                    text: "Откройте пульт: /menu".to_string(),
                    alert_id: None,
                    role: Role::Full,
                });
            }
            return;
        };
        let role = person.role;
        if let Some(v) = voice {
            if role == Role::Full {
                self.pending_voices
                    .insert(chat_id, (v.file_id.clone(), now_ms));
                actions.push(BotAction::RequestTarget {
                    chat_id,
                    action: TargetAction::Voice,
                    role,
                });
            }
            return;
        }
        let lower = text.to_lowercase();
        let cmd = lower.split_whitespace().next().unwrap_or("");
        match lower.as_str() {
            "📸 снимок" if role != Role::NotifyOnly => {
                actions.push(BotAction::RequestTarget {
                    chat_id,
                    action: TargetAction::Snapshot,
                    role,
                })
            }
            "📊 статус" => actions.push(BotAction::SendStatus { chat_id, role }),
            "🎥 вживую" if role != Role::NotifyOnly => {
                actions.push(BotAction::RequestTarget {
                    chat_id,
                    action: TargetAction::Live,
                    role,
                })
            }
            "⚙️ настройки" if role == Role::Full => {
                actions.push(BotAction::RequestTarget {
                    chat_id,
                    action: TargetAction::Settings,
                    role,
                })
            }
            "🛡 охрана" if role == Role::Full => {
                actions.push(BotAction::SendGuardPanel { chat_id, role })
            }
            "🚨 сирена" if role == Role::Full => actions.push(BotAction::RequestTarget {
                chat_id,
                action: TargetAction::Siren,
                role,
            }),
            "👥 пригласить" if role == Role::Full => {
                let code = format!("{:x}{:x}", now_ms as u64, user_id.unsigned_abs() % 65536);
                let _ = self.create_invite(&code, Role::Viewer, now_ms);
                actions.push(BotAction::SendInvite { chat_id, code });
            }
            _ => match cmd {
                "/start" | "/menu" | "/help" => {
                    actions.push(BotAction::SendMessage {
                        chat_id,
                        text: "Пульт nokcam: снимок, статус и управление охраной.".to_string(),
                        alert_id: None,
                        role,
                    });
                }
                "/snapshot" if role != Role::NotifyOnly => actions.push(BotAction::RequestTarget {
                    chat_id,
                    action: TargetAction::Snapshot,
                    role,
                }),
                "/status" => actions.push(BotAction::SendStatus { chat_id, role }),
                "/arm" if role == Role::Full => {
                    actions.push(BotAction::SetGuard { chat_id, arm: true })
                }
                "/guard" if role == Role::Full => {
                    actions.push(BotAction::SendGuardPanel { chat_id, role })
                }
                "/disarm" if role == Role::Full => actions.push(BotAction::SetGuard {
                    chat_id,
                    arm: false,
                }),
                "/siren" if role == Role::Full => actions.push(BotAction::RequestTarget {
                    chat_id,
                    action: TargetAction::Siren,
                    role,
                }),
                "/stopsiren" if role == Role::Full => actions.push(BotAction::TargetCommand {
                    chat_id,
                    action: TargetAction::Siren,
                    target: "hub".to_string(),
                    start: false,
                    file_id: None,
                    lens: None,
                }),
                "/invite" if role == Role::Full => {
                    let code = format!("{:x}{:x}", now_ms as u64, user_id.unsigned_abs() % 65536);
                    let _ = self.create_invite(&code, Role::Viewer, now_ms);
                    actions.push(BotAction::SendInvite { chat_id, code });
                }
                _ => {}
            },
        }
    }

    fn handle_callback(&mut self, cb: &CallbackQuery, now_ms: i64, actions: &mut Vec<BotAction>) {
        let Some((command, alert_id)) = cb.data.split_once(':') else {
            return;
        };
        let Some(person) = self.active_people(now_ms).find(|p| p.user_id == cb.from.id) else {
            return;
        };
        let person_chat_id = person.chat_id;
        let role = person.role;
        let name = person.display_name.clone();

        // Settings panel for the selected device: "n:sens:<delta>:<target>", "n:toggle:<key>:<target>", "n:switch:<target>".
        if let Some(rest) = cb.data.strip_prefix("n:") {
            if role != Role::Full {
                return;
            }
            let message_id = cb.message.as_ref().map(|m| m.message_id);
            if rest == "close" {
                if let Some(mid) = message_id {
                    actions.push(BotAction::CloseTargetPanel {
                        chat_id: person_chat_id,
                        message_id: mid,
                        text: "Настройки закрыты.".to_string(),
                    });
                }
                actions.push(BotAction::AnswerCallback {
                    callback_id: cb.id.clone(),
                    text: "Готово".to_string(),
                });
                return;
            }
            let Some((op, tail)) = rest.split_once(':') else {
                return;
            };
            match op {
                "sens" => {
                    let Some((delta_raw, target)) = tail.split_once(':') else {
                        return;
                    };
                    let Ok(delta) = delta_raw.parse::<i64>() else {
                        return;
                    };
                    actions.push(BotAction::ChangeSetting {
                        chat_id: person_chat_id,
                        target: target.to_string(),
                        key: "sensitivity".to_string(),
                        value: json!(delta),
                        message_id,
                    });
                    actions.push(BotAction::AnswerCallback {
                        callback_id: cb.id.clone(),
                        text: "Сохраняю…".to_string(),
                    });
                }
                "toggle" => {
                    let Some((key, target)) = tail.split_once(':') else {
                        return;
                    };
                    if !matches!(
                        key,
                        "large_only"
                            | "night_enabled"
                            | "record_audio"
                            | "siren_auto"
                            | "tech_silent"
                    ) {
                        return;
                    }
                    actions.push(BotAction::ChangeSetting {
                        chat_id: person_chat_id,
                        target: target.to_string(),
                        key: key.to_string(),
                        value: json!("toggle"),
                        message_id,
                    });
                    actions.push(BotAction::AnswerCallback {
                        callback_id: cb.id.clone(),
                        text: "Переключаю…".to_string(),
                    });
                }
                "switch" => {
                    actions.push(BotAction::ChangeSetting {
                        chat_id: person_chat_id,
                        target: tail.to_string(),
                        key: "switch_camera".to_string(),
                        value: json!(true),
                        message_id,
                    });
                    actions.push(BotAction::AnswerCallback {
                        callback_id: cb.id.clone(),
                        text: "Переключаю камеру…".to_string(),
                    });
                }
                _ => {}
            }
            return;
        }

        // Target camera selection for console commands: "t:<action>:<hub|device_id>", "t:stop_siren:<target>", "t:cancel".
        if let Some(rest) = cb.data.strip_prefix("t:") {
            let message_id = cb.message.as_ref().map(|m| m.message_id);
            if rest == "cancel" {
                if let Some(mid) = message_id {
                    actions.push(BotAction::CloseTargetPanel {
                        chat_id: person_chat_id,
                        message_id: mid,
                        text: "Отменено.".to_string(),
                    });
                }
                actions.push(BotAction::AnswerCallback {
                    callback_id: cb.id.clone(),
                    text: "Отменено".to_string(),
                });
                return;
            }
            let Some((action_raw, target)) = rest.split_once(':') else {
                return;
            };
            if action_raw == "snap_lens" {
                if role == Role::NotifyOnly || target.is_empty() {
                    return;
                }
                actions.push(BotAction::RequestLensPicker {
                    chat_id: person_chat_id,
                    device_id: target.to_string(),
                    message_id,
                });
                actions.push(BotAction::AnswerCallback {
                    callback_id: cb.id.clone(),
                    text: String::new(),
                });
                return;
            }
            if action_raw == "snap" {
                if role == Role::NotifyOnly || target.is_empty() {
                    return;
                }
                let Some((lens, device_id)) = target.split_once(':') else {
                    return;
                };
                if lens != "back" && lens != "front" || device_id.is_empty() {
                    return;
                }
                actions.push(BotAction::TargetCommand {
                    chat_id: person_chat_id,
                    action: TargetAction::Snapshot,
                    target: device_id.to_string(),
                    start: true,
                    file_id: None,
                    lens: Some(lens.to_string()),
                });
                if let Some(mid) = message_id {
                    actions.push(BotAction::CloseTargetPanel {
                        chat_id: person_chat_id,
                        message_id: mid,
                        text: format!("📸 Снимок · {device_id}"),
                    });
                }
                actions.push(BotAction::AnswerCallback {
                    callback_id: cb.id.clone(),
                    text: "Делаю снимок…".to_string(),
                });
                return;
            }
            if target.is_empty() {
                return;
            }
            if action_raw == "stop_siren" {
                if role != Role::Full {
                    return;
                }
                actions.push(BotAction::TargetCommand {
                    chat_id: person_chat_id,
                    action: TargetAction::Siren,
                    target: target.to_string(),
                    start: false,
                    file_id: None,
                    lens: None,
                });
                if let Some(mid) = message_id {
                    actions.push(BotAction::CloseTargetPanel {
                        chat_id: person_chat_id,
                        message_id: mid,
                        text: "🔇 Сирена выключена.".to_string(),
                    });
                }
                actions.push(BotAction::AnswerCallback {
                    callback_id: cb.id.clone(),
                    text: "Выключаю сирену…".to_string(),
                });
                return;
            }
            let Some(action) = TargetAction::parse(action_raw) else {
                return;
            };
            if role == Role::NotifyOnly || (action.requires_full() && role != Role::Full) {
                return;
            }
            if action == TargetAction::Settings {
                actions.push(BotAction::OpenSettings {
                    chat_id: person_chat_id,
                    target: target.to_string(),
                    message_id,
                });
                actions.push(BotAction::AnswerCallback {
                    callback_id: cb.id.clone(),
                    text: String::new(),
                });
                return;
            }
            let file_id = if action == TargetAction::Voice {
                match self.pending_voices.get(&person_chat_id) {
                    Some((fid, received_at)) if now_ms - *received_at < 5 * 60_000 => {
                        let fid = fid.clone();
                        self.pending_voices.remove(&person_chat_id);
                        Some(fid)
                    }
                    _ => {
                        actions.push(BotAction::AnswerCallback {
                            callback_id: cb.id.clone(),
                            text: "Голосовое устарело — отправьте его ещё раз.".to_string(),
                        });
                        return;
                    }
                }
            } else {
                None
            };
            let target_label = if target == "hub" {
                self.config.place.clone()
            } else {
                target.to_string()
            };
            actions.push(BotAction::TargetCommand {
                chat_id: person_chat_id,
                action,
                target: target.to_string(),
                start: true,
                file_id,
                lens: None,
            });
            if let Some(mid) = message_id {
                actions.push(BotAction::CloseTargetPanel {
                    chat_id: person_chat_id,
                    message_id: mid,
                    text: format!("{} · {}", action.title(), target_label),
                });
            }
            actions.push(BotAction::AnswerCallback {
                callback_id: cb.id.clone(),
                text: "Выполняю…".to_string(),
            });
            return;
        }

        // Inline guard toggles per device: "g:all:on", "g:all:off", "g:dev:<device_id>", "g:hub:toggle".
        if let Some(rest) = cb.data.strip_prefix("g:") {
            if role != Role::Full {
                return;
            }
            let message_id = cb.message.as_ref().map(|m| m.message_id);
            if let Some(device_id) = rest.strip_prefix("dev:") {
                if !device_id.is_empty() {
                    actions.push(BotAction::SetDeviceGuard {
                        chat_id: person_chat_id,
                        device_id: device_id.to_string(),
                        message_id,
                    });
                    if let Some(mid) = message_id {
                        actions.push(BotAction::RefreshGuardPanel {
                            chat_id: person_chat_id,
                            message_id: mid,
                            role,
                        });
                    }
                    actions.push(BotAction::AnswerCallback {
                        callback_id: cb.id.clone(),
                        text: "Переключаю охрану на камере…".to_string(),
                    });
                }
                return;
            }
            if rest == "hub:toggle" {
                actions.push(BotAction::ToggleLocalGuard {
                    chat_id: person_chat_id,
                    message_id,
                });
                if let Some(mid) = message_id {
                    actions.push(BotAction::RefreshGuardPanel {
                        chat_id: person_chat_id,
                        message_id: mid,
                        role,
                    });
                }
                actions.push(BotAction::AnswerCallback {
                    callback_id: cb.id.clone(),
                    text: "Переключаю охрану на головном устройстве…".to_string(),
                });
                return;
            }
            match rest {
                "all:on" | "all:off" | "arm" | "disarm" => {
                    let arm = matches!(rest, "all:on" | "arm");
                    actions.push(BotAction::SetGuard {
                        chat_id: person_chat_id,
                        arm,
                    });
                    if let Some(mid) = message_id {
                        actions.push(BotAction::RefreshGuardPanel {
                            chat_id: person_chat_id,
                            message_id: mid,
                            role,
                        });
                    }
                    actions.push(BotAction::AnswerCallback {
                        callback_id: cb.id.clone(),
                        text: if arm {
                            "Ставлю все на охрану…"
                        } else {
                            "Снимаю все с охраны…"
                        }
                        .to_string(),
                    });
                }
                _ => {}
            }
            return;
        }

        let Some(alert) = self.alerts.iter_mut().find(|a| a.id == alert_id) else {
            return;
        };

        match command {
            CALLBACK_OK if role == Role::Full => {
                if alert.status == EventStatus::FalseAlarm {
                    actions.push(BotAction::AnswerCallback {
                        callback_id: cb.id.clone(),
                        text: "Уже отмечено".to_string(),
                    });
                    return;
                }
                alert.status = EventStatus::FalseAlarm;
                actions.push(BotAction::MarkFalseAlarm {
                    alert_id: alert_id.to_string(),
                });
                for (chat_id, message_id) in &alert.message_ids {
                    actions.push(BotAction::EditAlertButtons {
                        chat_id: *chat_id,
                        message_id: *message_id,
                        alert_id: alert_id.to_string(),
                        status: EventStatus::FalseAlarm,
                    });
                }
                actions.push(BotAction::AnswerCallback {
                    callback_id: cb.id.clone(),
                    text: "👍 Отмечено: ложное срабатывание".to_string(),
                });
                actions.push(BotAction::SendMessage {
                    chat_id: self.owner_chat_id,
                    text: format!("👍 {name}: ложное срабатывание ({alert_id})"),
                    alert_id: None,
                    role: Role::Full,
                });
            }
            CALLBACK_CONFIRM if role == Role::Full => {
                alert.status = EventStatus::Confirmed;
                actions.push(BotAction::StartEmergencyRecording {
                    alert_id: alert_id.to_string(),
                });
                actions.push(BotAction::AnswerCallback {
                    callback_id: cb.id.clone(),
                    text: "Тревога подтверждена — запись идёт".to_string(),
                });
                // The alert doesn't stop with one person: others get the confirmation too (spec, section 5.5).
                for other in self.active_people(now_ms) {
                    if other.chat_id != person_chat_id && other.role != Role::NotifyOnly {
                        actions.push(BotAction::SendMessage {
                            chat_id: other.chat_id,
                            text: format!("{name} подтвердил(а) тревогу — запись идёт"),
                            alert_id: Some(alert_id.to_string()),
                            role: other.role,
                        });
                    }
                }
            }
            CALLBACK_CLIP if role != Role::NotifyOnly => {
                actions.push(BotAction::AnswerCallback {
                    callback_id: cb.id.clone(),
                    text: "Готовлю ролик события…".to_string(),
                });
                actions.push(BotAction::SendClip {
                    chat_id: person_chat_id,
                    alert_id: alert_id.to_string(),
                });
            }
            CALLBACK_LIVE if role != Role::NotifyOnly => {
                actions.push(BotAction::AnswerCallback {
                    callback_id: cb.id.clone(),
                    text: "Открываю просмотр…".to_string(),
                });
                actions.push(BotAction::OpenLive {
                    chat_id: person_chat_id,
                    alert_id: alert_id.to_string(),
                });
            }
            _ => {}
        }
    }

    fn active_people(&self, now_ms: i64) -> impl Iterator<Item = &Person> {
        self.people
            .iter()
            .filter(move |p| p.expires_at_ms.map(|exp| exp > now_ms).unwrap_or(true))
    }
}

fn reply_markup(alert_id: &str, role: Role) -> Value {
    if role == Role::NotifyOnly {
        return json!({"inline_keyboard": []});
    }
    let mut rows = vec![json!([
        {"text": "Прислать ролик", "callback_data": format!("{CALLBACK_CLIP}:{alert_id}")},
        {"text": "Вживую", "callback_data": format!("{CALLBACK_LIVE}:{alert_id}")},
    ])];
    if role == Role::Full {
        rows.insert(0, json!([
            {"text": "Всё в порядке", "callback_data": format!("{CALLBACK_OK}:{alert_id}")},
            {"text": "Подтвердить тревогу", "callback_data": format!("{CALLBACK_CONFIRM}:{alert_id}")},
        ]));
    }
    json!({"inline_keyboard": rows})
}
