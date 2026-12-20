//! Outgoing webhooks to smart home platforms and messengers (Home Assistant, Discord, Slack, Mattermost, ntfy, Apprise).
//! The queue is persisted to disk and survives restarts; URL secrets are never exposed in UI status.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

const STATE_FILE: &str = "webhook_state.json";
const MAX_ATTEMPTS: u32 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebhookKind {
    /// Arbitrary HTTP/HTTPS endpoint: JSON + optional X-Nokcam-Signature header.
    GenericJson,
    Discord,
    Slack,
    Mattermost,
    Ntfy,
    Apprise,
}

impl WebhookKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::GenericJson => "HTTP JSON (HA / свой сервис)",
            Self::Discord => "Discord",
            Self::Slack => "Slack",
            Self::Mattermost => "Mattermost",
            Self::Ntfy => "ntfy",
            Self::Apprise => "Apprise",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookTarget {
    pub id: String,
    pub name: String,
    pub url: String,
    pub kind: WebhookKind,
    /// Optional secret for HMAC-SHA256 signing of the request body (hex in the header).
    #[serde(default)]
    pub signing_secret: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookTask {
    pub id: String,
    pub target_id: String,
    pub title: String,
    pub body: String,
    pub priority: String,
    pub attempts: u32,
    pub next_retry_ms: i64,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WebhookState {
    #[serde(default)]
    pub targets: Vec<WebhookTarget>,
    #[serde(default)]
    pub queue: Vec<WebhookTask>,
}

#[derive(Debug, Clone, Serialize)]
pub struct WebhookTargetStatus {
    pub id: String,
    pub name: String,
    pub kind: WebhookKind,
    pub enabled: bool,
    pub queue_count: usize,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct WebhookTickReport {
    pub sent: usize,
    pub failed: usize,
    pub remaining: usize,
}

pub struct WebhookStore {
    path: PathBuf,
}

impl WebhookStore {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            path: root.as_ref().join(STATE_FILE),
        }
    }

    pub fn load(&self) -> WebhookState {
        fs::read_to_string(&self.path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, state: &WebhookState) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Не удалось создать папку вебхуков: {e}"))?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let data = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
        fs::write(&tmp, data).map_err(|e| e.to_string())?;
        fs::rename(&tmp, &self.path).map_err(|e| e.to_string())
    }

    pub fn status(
        &self,
        state: &WebhookState,
        last_error: Option<&str>,
    ) -> Vec<WebhookTargetStatus> {
        state
            .targets
            .iter()
            .map(|t| WebhookTargetStatus {
                id: t.id.clone(),
                name: t.name.clone(),
                kind: t.kind,
                enabled: t.enabled,
                queue_count: state.queue.iter().filter(|q| q.target_id == t.id).count(),
                last_error: last_error.map(str::to_string),
            })
            .collect()
    }
}

/// Build the request body and headers for a specific messenger's format.
pub fn build_request(
    target: &WebhookTarget,
    title: &str,
    body: &str,
    priority: &str,
) -> Result<(String, Vec<(String, String)>), String> {
    let text = format!("{title}\n{body}");
    let (payload, mut headers) = match target.kind {
        WebhookKind::GenericJson => {
            let payload = serde_json::json!({
                "event": "nokcam_alert",
                "title": title,
                "message": body,
                "priority": priority,
            })
            .to_string();
            let mut h = vec![("Content-Type".to_string(), "application/json".to_string())];
            if let Some(secret) = target
                .signing_secret
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(secret.as_bytes())
                    .map_err(|e| e.to_string())?;
                mac.update(payload.as_bytes());
                h.push((
                    "X-Nokcam-Signature".to_string(),
                    format!("sha256={:x}", mac.finalize().into_bytes()),
                ));
            }
            (payload, h)
        }
        WebhookKind::Discord | WebhookKind::Mattermost => (
            serde_json::json!({ "content": text }).to_string(),
            vec![("Content-Type".to_string(), "application/json".to_string())],
        ),
        WebhookKind::Slack => (
            serde_json::json!({ "text": text }).to_string(),
            vec![("Content-Type".to_string(), "application/json".to_string())],
        ),
        WebhookKind::Ntfy => (
            body.to_string(),
            vec![
                ("Title".to_string(), title.to_string()),
                (
                    "Priority".to_string(),
                    if priority == "urgent" {
                        "5".into()
                    } else {
                        "3".into()
                    },
                ),
            ],
        ),
        WebhookKind::Apprise => (
            serde_json::json!({
                "title": title,
                "body": body,
                "type": if priority == "urgent" { "failure" } else { "info" }
            })
            .to_string(),
            vec![("Content-Type".to_string(), "application/json".to_string())],
        ),
    };
    headers.push(("User-Agent".to_string(), "nokcam-webhook/0.1".to_string()));
    Ok((payload, headers))
}

fn random_suffix() -> String {
    let mut b = [0u8; 4];
    let _ = getrandom::fill(&mut b);
    u32::from_le_bytes(b).to_string()
}

pub fn enqueue_alert(
    state: &mut WebhookState,
    title: &str,
    body: &str,
    priority: &str,
    now_ms: i64,
) -> usize {
    let mut added = 0;
    for t in state.targets.iter().filter(|t| t.enabled) {
        state.queue.push(WebhookTask {
            id: format!("wh-{now_ms}-{}", random_suffix()),
            target_id: t.id.clone(),
            title: title.to_string(),
            body: body.to_string(),
            priority: priority.to_string(),
            attempts: 0,
            next_retry_ms: now_ms,
            created_at_ms: now_ms,
        });
        added += 1;
    }
    added
}

fn backoff_ms(attempts: u32) -> i64 {
    match attempts {
        0 | 1 => 10_000,
        2 => 30_000,
        3 => 2 * 60_000,
        _ => 15 * 60_000,
    }
}

pub fn process_webhooks(
    store: &WebhookStore,
    state: &mut WebhookState,
    max_tasks: usize,
    now_ms: i64,
) -> (WebhookTickReport, Option<String>) {
    let mut due: Vec<(i64, String)> = state
        .queue
        .iter()
        .filter(|q| q.next_retry_ms <= now_ms)
        .map(|q| (q.created_at_ms, q.id.clone()))
        .collect();
    due.sort();
    let mut report = WebhookTickReport {
        remaining: state.queue.len(),
        ..Default::default()
    };
    let mut last_err: Option<String> = None;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();

    for (_, task_id) in due.into_iter().take(max_tasks) {
        let Some(pos) = state.queue.iter().position(|q| q.id == task_id) else {
            continue;
        };
        let task = state.queue[pos].clone();
        let Some(target) = state
            .targets
            .iter()
            .find(|t| t.id == task.target_id)
            .cloned()
        else {
            state.queue.remove(pos);
            continue;
        };
        let Ok((payload, headers)) =
            build_request(&target, &task.title, &task.body, &task.priority)
        else {
            state.queue.remove(pos);
            continue;
        };
        let mut req = agent.post(&target.url);
        for (k, v) in &headers {
            req = req.header(k.as_str(), v.as_str());
        }
        match req.send(payload.as_str()) {
            Ok(_) => {
                state.queue.retain(|q| q.id != task.id);
                report.sent += 1;
            }
            Err(e) => {
                report.failed += 1;
                let msg = format!("{}: {e}", target.name);
                last_err = Some(msg.clone());
                if let Some(q) = state.queue.iter_mut().find(|q| q.id == task.id) {
                    q.attempts += 1;
                    if q.attempts >= MAX_ATTEMPTS {
                        state.queue.retain(|x| x.id != task.id);
                    } else {
                        q.next_retry_ms = now_ms + backoff_ms(q.attempts);
                    }
                }
            }
        }
    }
    report.remaining = state.queue.len();
    let _ = store.save(state);
    (report, last_err)
}

/// Send a test notification to a specific webhook (for the UI test button).
pub fn test_webhook(target: &WebhookTarget) -> Result<(), String> {
    let (payload, headers) = build_request(
        target,
        "nokcam: проверка вебхука",
        "Канал оповещений работает",
        "normal",
    )?;
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into();
    let mut req = agent.post(&target.url);
    for (k, v) in &headers {
        req = req.header(k.as_str(), v.as_str());
    }
    req.send(payload.as_str())
        .map(|_| ())
        .map_err(|e| format!("Ошибка отправки в {}: {e}", target.kind.label()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use tempfile::TempDir;

    fn spawn_capture() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let c2 = captured.clone();
        std::thread::spawn(move || {
            for _ in 0..2 {
                if let Ok((mut s, _)) = listener.accept() {
                    let mut data = Vec::new();
                    let mut buf = [0u8; 4096];
                    let expected = loop {
                        let n = s.read(&mut buf).unwrap_or(0);
                        if n == 0 {
                            break 0;
                        }
                        data.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&data);
                        if let Some(idx) = text.find("\r\n\r\n") {
                            let len = text[..idx]
                                .lines()
                                .find_map(|l| {
                                    l.to_ascii_lowercase()
                                        .strip_prefix("content-length:")
                                        .and_then(|v| v.trim().parse::<usize>().ok())
                                })
                                .unwrap_or(0);
                            break idx + 4 + len;
                        }
                    };
                    while data.len() < expected {
                        let n = s.read(&mut buf).unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        data.extend_from_slice(&buf[..n]);
                    }
                    c2.lock()
                        .unwrap()
                        .push(String::from_utf8_lossy(&data).to_string());
                    let _ = s.write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                }
            }
        });
        (format!("http://{addr}/hook"), captured)
    }

    #[test]
    fn webhook_formats_and_hmac_signature_work_end_to_end() {
        let (url, captured) = spawn_capture();
        let mut state = WebhookState::default();
        state.targets.push(WebhookTarget {
            id: "wh-1".into(),
            name: "Discord".into(),
            url: url.clone(),
            kind: WebhookKind::Discord,
            signing_secret: None,
            enabled: true,
        });
        state.targets.push(WebhookTarget {
            id: "wh-2".into(),
            name: "HA".into(),
            url: url.clone(),
            kind: WebhookKind::GenericJson,
            signing_secret: Some("topsecret".into()),
            enabled: true,
        });
        assert_eq!(
            enqueue_alert(&mut state, "Тревога", "Движение у двери", "urgent", 1_000),
            2
        );
        let tmp = TempDir::new().unwrap();
        let store = WebhookStore::new(tmp.path());
        let (rep, err) = process_webhooks(&store, &mut state, 5, 1_100);
        assert_eq!(rep.sent, 2, "err={err:?}");
        assert_eq!(rep.remaining, 0);
        let reqs = captured.lock().unwrap();
        let joined = reqs.join("\n").to_ascii_lowercase();
        let raw = reqs.join("\n");
        assert!(
            raw.contains("\"content\":\"Тревога\\nДвижение у двери\""),
            "reqs={reqs:?}"
        );
        assert!(joined.contains("x-nokcam-signature: sha256="));
        assert!(raw.contains("\"event\":\"nokcam_alert\""));
    }

    #[test]
    fn webhook_retries_failed_delivery_and_drops_after_limit() {
        let tmp = TempDir::new().unwrap();
        let store = WebhookStore::new(tmp.path());
        let mut state = WebhookState::default();
        state.targets.push(WebhookTarget {
            id: "wh-dead".into(),
            name: "Offline".into(),
            url: "http://127.0.0.1:1/hook".into(),
            kind: WebhookKind::Slack,
            signing_secret: None,
            enabled: true,
        });
        enqueue_alert(&mut state, "Test", "Body", "normal", 1_000);
        for i in 0..6 {
            let (rep, _) = process_webhooks(&store, &mut state, 1, 1_000 + i * 1_000_000);
            assert_eq!(rep.failed, 1);
        }
        assert!(state.queue.is_empty());
    }
}
