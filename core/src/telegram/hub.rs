//! Headless Telegram loop for a hub node (VPS / NAS / Docker): status, guard, camera snapshots, and siren.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::devices::{DeviceRole, PeerDevice};
use crate::runtime::{AlertStatus, CoreRuntime, GuardMode};
use crate::telegram::{
    BotAction, BotConfig, BotEngine, Role, TargetAction, Transport, control_keyboard,
};

/// Snapshot of the head Android node transferred over SSH during VPS deployment (B7).
/// Carries the same `system_id` and `shared_secret` so paired cameras do not need to re-pair.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubSnapshot {
    pub system_id: String,
    pub shared_secret: String,
    #[serde(default)]
    pub epoch: u64,
    #[serde(default)]
    pub successor_order: Vec<String>,
    #[serde(default)]
    pub peers: Vec<PeerDevice>,
    #[serde(default)]
    pub place_name: String,
}

/// Adopts the Android head node identity and camera directory on the server node.
pub fn import_hub_snapshot(
    rt: &mut CoreRuntime,
    snap: &HubSnapshot,
    now_ms: i64,
) -> Result<usize, String> {
    if snap.system_id.trim().is_empty() || snap.shared_secret.trim().is_empty() {
        return Err("Snapshot is missing system_id or shared_secret".to_string());
    }
    let epoch = snap.epoch.max(rt.devices.current_epoch);
    rt.devices.adopt_ticket(
        DeviceRole::Hub,
        snap.system_id.clone(),
        snap.shared_secret.clone(),
        epoch,
        snap.successor_order.clone(),
        now_ms,
    );
    let count = rt.devices.import_peer_directory(snap.peers.clone());
    if !snap.place_name.trim().is_empty() {
        rt.set_place_name(&snap.place_name)?;
    }
    rt.persist()
        .map_err(|e| format!("Failed to persist imported hub snapshot: {e}"))?;
    Ok(count)
}

/// Server node resources shown to the owner in `/status`.
#[derive(Debug, Clone)]
pub struct HostMetrics {
    pub model: String,
    pub uptime_secs: u64,
    pub ram_available_mb: u64,
    pub disk_free_mb: u64,
    pub load_avg: String,
}

pub fn format_hub_status(rt: &CoreRuntime, host: &HostMetrics) -> String {
    let state = match rt.guard {
        GuardMode::Off => "Выключена",
        GuardMode::Arming { .. } => "Выход на охрану",
        GuardMode::Armed { .. } => "Активна",
    };
    let conn = if rt.connection_online {
        "на связи"
    } else {
        "нет связи, копим локально"
    };
    let active = rt
        .alerts
        .iter()
        .filter(|a| matches!(a.status, AlertStatus::Active | AlertStatus::Confirmed))
        .count();
    let hub_icon = match rt.guard {
        GuardMode::Armed { .. } => "🟢",
        GuardMode::Arming { .. } => "🟡",
        GuardMode::Off => "⚪",
    };
    let hub_disk = if host.disk_free_mb > 0 {
        format!(" · 💾 {} ГБ свободно", host.disk_free_mb / 1024)
    } else {
        String::new()
    };
    let mut text = format!(
        "📊 Статус · {}\nАктивных тревог: {active}\n\n{hub_icon} {} (головной VPS)\nОхрана: {state} · Связь: {conn}\n⏱ Аптайм: {} ч · 🧠 ОЗУ свободно: {} МБ · Нагрузка: {}{hub_disk}",
        rt.settings.place_name,
        host.model,
        host.uptime_secs / 3600,
        host.ram_available_mb,
        host.load_avg,
    );
    for d in rt
        .devices
        .devices
        .iter()
        .filter(|d| d.role != DeviceRole::Console)
    {
        let icon = if !d.online {
            "⚫"
        } else if !d.guard_known {
            "❔"
        } else if d.guard_armed {
            "🟢"
        } else {
            "⚪"
        };
        let guard_label = if !d.online {
            "нет связи"
        } else if d.guard_armed {
            "охрана активна"
        } else {
            "снята"
        };
        let zone = if d.zone.is_empty() || d.zone == "Основная" {
            String::new()
        } else {
            format!(" · {}", d.zone)
        };
        let role_label = if d.role == crate::devices::DeviceRole::Hub {
            " (Android-хаб)"
        } else {
            ""
        };
        let model_label = match &d.telemetry {
            Some(t) if !t.model.is_empty() && t.model != d.name => format!(" · {}", t.model),
            _ => String::new(),
        };
        let short_id: String =
            d.id.chars()
                .rev()
                .take(8)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
        let mut extra = String::new();
        // Only show live telemetry for online nodes: a cached battery reading from before a crash is misleading.
        if d.online
            && let Some(t) = &d.telemetry
        {
            if let Some(pct) = t.battery_pct {
                extra.push_str(&format!(" · 🔋 {pct} %"));
            }
            if let Some(temp) = t.temp_c {
                extra.push_str(&format!(" · 🌡 {temp:.1} °C"));
            }
        }
        text.push_str(&format!(
            "\n{icon} {}{model_label} · #{short_id}{role_label}{zone} — {guard_label}{extra}",
            d.name
        ));
    }
    text
}

/// Opens a local TCP→QUIC tunnel to a camera and returns its loopback port.
pub type PeerDialer = Arc<dyn Fn(&str, &str) -> Option<u16> + Send + Sync>;

/// Executes `BotEngine` decisions on top of `CoreRuntime` and HTTP calls to cameras.
pub struct HubBot<T: Transport> {
    bot: BotEngine<T>,
    rt: Arc<Mutex<CoreRuntime>>,
    shared_secret: String,
    host_metrics: Arc<dyn Fn() -> HostMetrics + Send + Sync>,
    peer_dialer: Option<PeerDialer>,
}

impl<T: Transport> HubBot<T> {
    pub fn new(
        transport: T,
        rt: Arc<Mutex<CoreRuntime>>,
        owner_chat_id: i64,
        place: &str,
        host_metrics: Arc<dyn Fn() -> HostMetrics + Send + Sync>,
    ) -> Self {
        let shared_secret = rt
            .lock()
            .map(|r| r.devices.shared_secret.clone())
            .unwrap_or_default();
        Self {
            bot: BotEngine::new(
                transport,
                BotConfig {
                    place: place.to_string(),
                    ..BotConfig::default()
                },
                owner_chat_id,
            ),
            rt,
            shared_secret,
            host_metrics,
            peer_dialer: None,
        }
    }

    /// Attaches a P2P dialer so cameras behind mobile CGNAT are reachable by their `p2p_addr`.
    pub fn with_peer_dialer(mut self, dialer: PeerDialer) -> Self {
        self.peer_dialer = Some(dialer);
        self
    }

    pub fn bot(&self) -> &BotEngine<T> {
        &self.bot
    }

    pub fn handle_updates(&mut self, updates: &[crate::telegram::Update], now_ms: i64) {
        // Sync active alerts from the core so callback buttons (e.g. "All clear") work for
        // alerts reported by Android cameras, not only alerts sent by this process.
        let place = if let Ok(rt) = self.rt.lock() {
            let place = rt.settings.place_name.clone();
            for a in rt
                .alerts
                .iter()
                .filter(|a| matches!(a.status, AlertStatus::Active | AlertStatus::Confirmed))
            {
                self.bot.track_alert_with_messages(
                    &a.id,
                    &place,
                    a.started_at_ms,
                    a.telegram_messages.clone(),
                );
            }
            place
        } else {
            "Система".to_string()
        };
        // Cameras can send Telegram alerts directly during a hub outage using their local alert IDs.
        // Accept those buttons too: register the ID so the tap is processed and dismissed on the cameras.
        for u in updates {
            if let Some(cb) = &u.callback_query
                && let Some((cmd @ ("ok" | "confirm"), alert_id)) = cb.data.split_once(':')
                && !alert_id.is_empty()
                && !self.bot.alerts().iter().any(|a| a.id == alert_id)
            {
                eprintln!(
                    "[hub-bot] {cmd} for camera-local alert {alert_id} — registering for dismissal"
                );
                self.bot.track_alert(alert_id, &place, now_ms);
            }
        }
        let actions = self.bot.handle_updates(updates, now_ms);
        // Acknowledge Telegram callback buttons first so slow camera calls never leave the spinner hanging.
        for action in actions
            .iter()
            .filter(|a| matches!(a, BotAction::AnswerCallback { .. }))
        {
            self.execute(action.clone(), now_ms);
        }
        for action in actions {
            if matches!(action, BotAction::AnswerCallback { .. }) {
                continue;
            }
            if let BotAction::MarkFalseAlarm { alert_id } = &action {
                let (res, peer_owner) = self
                    .rt
                    .lock()
                    .map(|mut rt| {
                        let res = rt.mark_false_alarm(alert_id, now_ms);
                        let owner = rt.alerts.iter().find(|a| &a.id == alert_id).and_then(|a| {
                            a.kind
                                .strip_prefix("peer:")
                                .and_then(|rest| rest.split(':').next())
                                .map(str::to_string)
                        });
                        (res, owner)
                    })
                    .unwrap_or_else(|_| (Err("runtime lock poisoned".into()), None));
                eprintln!("[hub-bot] mark_false_alarm {alert_id}: {res:?}");
                if let Some(dev_id) = peer_owner {
                    self.call_camera(&dev_id, "/remote/dismiss_alert", json!({}));
                } else if res.is_err() {
                    // Unknown camera-local alert ID: dismiss on all reachable nodes to stop emergency recording.
                    let targets: Vec<String> = self
                        .rt
                        .lock()
                        .map(|rt| {
                            rt.devices
                                .devices
                                .iter()
                                .filter(|d| d.online && d.role != DeviceRole::Console)
                                .map(|d| d.id.clone())
                                .collect()
                        })
                        .unwrap_or_default();
                    for dev_id in targets {
                        self.call_camera(&dev_id, "/remote/dismiss_alert", json!({}));
                    }
                }
            }
            self.execute(action, now_ms);
        }
    }

    fn execute(&mut self, action: BotAction, now_ms: i64) {
        match action {
            BotAction::SetGuard { chat_id, arm } => {
                if let Ok(mut rt) = self.rt.lock() {
                    if arm {
                        let _ = rt.arm_now_with_reason(now_ms, "telegram");
                    } else {
                        let _ = rt.disarm_with_reason(now_ms, "telegram");
                    }
                }
                // Mass arming skips devices the owner marked "never auto-arm"; they stay
                // manually armable through the per-device button. Mass disarm reaches everyone.
                let results = self.call_cameras("/remote/guard", json!({"armed": arm}), arm);
                let ok = results.iter().filter(|r| r.1).count();
                self.send_text(
                    chat_id,
                    &format!(
                        "{} · камер обновлено: {ok}/{}",
                        if arm {
                            "🟢 Охрана включена"
                        } else {
                            "⚪ Охрана снята"
                        },
                        results.len()
                    ),
                );
            }
            BotAction::ToggleGuard { chat_id } => {
                let arm = self
                    .rt
                    .lock()
                    .map(|rt| matches!(rt.guard, GuardMode::Off))
                    .unwrap_or(false);
                self.execute(BotAction::SetGuard { chat_id, arm }, now_ms);
            }
            BotAction::SetDeviceGuard {
                chat_id, device_id, ..
            } => {
                let target_armed = self
                    .rt
                    .lock()
                    .ok()
                    .and_then(|rt| {
                        rt.devices
                            .devices
                            .iter()
                            .find(|d| d.id == device_id)
                            .map(|d| !d.guard_armed)
                    })
                    .unwrap_or(true);
                let ok =
                    self.call_camera(&device_id, "/remote/guard", json!({"armed": target_armed}));
                if let Ok(mut rt) = self.rt.lock() {
                    if ok {
                        let _ = rt
                            .devices
                            .update_peer_guard(&device_id, target_armed, now_ms);
                        let _ = rt.persist();
                    }
                }
                self.send_text(
                    chat_id,
                    if ok {
                        "Команда охраны отправлена камере"
                    } else {
                        "Камера недоступна по сети"
                    },
                );
            }
            BotAction::SendStatus { chat_id, role } => {
                let text = self
                    .rt
                    .lock()
                    .map(|rt| format_hub_status(&rt, &(self.host_metrics)()))
                    .unwrap_or_else(|_| "Ошибка чтения состояния".to_string());
                let _ = self.bot.transport().call(
                    "sendMessage",
                    &json!({"chat_id": chat_id, "text": text, "reply_markup": control_keyboard(role)}),
                );
            }
            BotAction::SendGuardPanel { chat_id, role } => {
                let text = self
                    .rt
                    .lock()
                    .map(|rt| format_hub_status(&rt, &(self.host_metrics)()))
                    .unwrap_or_default();
                let markup = self.guard_panel_markup(role);
                let _ = self.bot.transport().call(
                    "sendMessage",
                    &json!({"chat_id": chat_id, "text": text, "reply_markup": markup}),
                );
            }
            BotAction::ToggleLocalGuard { chat_id, .. } => {
                let android_hub = self.rt.lock().ok().and_then(|rt| {
                    rt.devices
                        .devices
                        .iter()
                        .find(|d| d.role == DeviceRole::Hub)
                        .map(|d| (d.id.clone(), !d.guard_armed))
                });
                if let Some((hub_id, arm)) = android_hub {
                    let ok = self.call_camera(&hub_id, "/remote/guard", json!({"armed": arm}));
                    if ok && let Ok(mut rt) = self.rt.lock() {
                        let _ = rt.devices.update_peer_guard(&hub_id, arm, now_ms);
                        let _ = rt.persist();
                    }
                    self.send_text(
                        chat_id,
                        if ok {
                            if arm {
                                "🟢 Охрана на Android-хабе включена"
                            } else {
                                "⚪ Охрана на Android-хабе снята"
                            }
                        } else {
                            "Android-хаб недоступен по сети"
                        },
                    );
                } else {
                    self.execute(BotAction::ToggleGuard { chat_id }, now_ms);
                }
            }
            BotAction::TakeSnapshot { chat_id, .. } => {
                let results = self.call_cameras("/remote/snapshot", json!({}), false);
                let ok = results.iter().filter(|r| r.1).count();
                self.send_text(
                    chat_id,
                    &format!("📸 Запрошен снимок с камер: {ok}/{}", results.len()),
                );
            }
            BotAction::ControlSiren { chat_id, start } => {
                let results = self.call_cameras("/remote/siren", json!({"start": start}), false);
                let ok = results.iter().filter(|r| r.1).count();
                self.send_text(
                    chat_id,
                    &format!(
                        "{} · камер: {ok}/{}",
                        if start {
                            "🚨 Сирена включена"
                        } else {
                            "Сирена выключена"
                        },
                        results.len()
                    ),
                );
            }
            BotAction::RequestTarget {
                chat_id,
                action,
                role,
            } => {
                let picker = self
                    .rt
                    .lock()
                    .map(|rt| crate::telegram::build_target_picker(&rt, action, role))
                    .unwrap_or_else(|_| {
                        (
                            "Реестр недоступен".to_string(),
                            json!({"inline_keyboard": []}),
                        )
                    });
                let _ = self.bot.transport().call(
                    "sendMessage",
                    &json!({"chat_id": chat_id, "text": picker.0, "reply_markup": picker.1}),
                );
            }
            BotAction::TargetCommand {
                chat_id,
                action,
                target,
                start,
                lens,
                ..
            } => {
                let (path, body) = match action {
                    TargetAction::Snapshot => (
                        "/remote/snapshot",
                        json!({"lens": lens.unwrap_or_default()}),
                    ),
                    TargetAction::Siren => ("/remote/siren", json!({"start": start})),
                    TargetAction::Live => ("/remote/live_clip", json!({})),
                    _ => {
                        self.send_text(
                            chat_id,
                            "Эта команда доступна в приложении на головном Android-узле.",
                        );
                        return;
                    }
                };
                let resolved_target = if target == "hub" {
                    self.rt
                        .lock()
                        .ok()
                        .and_then(|rt| {
                            rt.devices
                                .devices
                                .iter()
                                .find(|d| d.role == DeviceRole::Hub)
                                .map(|d| d.id.clone())
                        })
                        .unwrap_or(target)
                } else {
                    target
                };
                let ok = self.call_camera(&resolved_target, path, body);
                eprintln!("[hub-bot] {path} -> {resolved_target}: ok={ok}");
                self.send_text(
                    chat_id,
                    if ok {
                        "Команда выполнена камерой"
                    } else {
                        "Не удалось выполнить команду на камере"
                    },
                );
            }
            BotAction::SendMessage { chat_id, text, .. } => self.send_text(chat_id, &text),
            BotAction::AnswerCallback { callback_id, text } => {
                let res = self.bot.transport().call(
                    "answerCallbackQuery",
                    &json!({"callback_query_id": callback_id, "text": text}),
                );
                if let Err(e) = res {
                    eprintln!("[hub-bot] answerCallbackQuery failed: {e}");
                }
            }
            BotAction::EditAlertButtons {
                chat_id,
                message_id,
                ..
            } => {
                let _ = self.bot.transport().call(
                    "editMessageReplyMarkup",
                    &json!({"chat_id": chat_id, "message_id": message_id, "reply_markup": {"inline_keyboard": []}}),
                );
            }
            BotAction::StartEmergencyRecording { alert_id } => {
                if let Ok(mut rt) = self.rt.lock() {
                    let _ = rt.confirm_alert(&alert_id);
                }
            }
            BotAction::RefreshGuardPanel {
                chat_id,
                message_id,
                role,
            } => {
                let text = self
                    .rt
                    .lock()
                    .map(|rt| format_hub_status(&rt, &(self.host_metrics)()))
                    .unwrap_or_default();
                let markup = self.guard_panel_markup(role);
                let _ = self.bot.transport().call(
                    "editMessageText",
                    &json!({"chat_id": chat_id, "message_id": message_id, "text": text, "reply_markup": markup}),
                );
            }
            BotAction::CloseTargetPanel {
                chat_id,
                message_id,
                text,
            } => {
                let _ = self.bot.transport().call(
                    "editMessageText",
                    &json!({"chat_id": chat_id, "message_id": message_id, "text": text}),
                );
            }
            _ => {}
        }
    }

    fn send_text(&self, chat_id: i64, text: &str) {
        let _ = self
            .bot
            .transport()
            .call("sendMessage", &json!({"chat_id": chat_id, "text": text}));
    }

    fn guard_panel_markup(&self, role: Role) -> Value {
        if role != Role::Full {
            return control_keyboard(role);
        }
        let Ok(rt) = self.rt.lock() else {
            return control_keyboard(role);
        };
        let mut rows = Vec::new();
        for d in rt
            .devices
            .devices
            .iter()
            .filter(|d| d.role != DeviceRole::Console)
        {
            let icon = if !d.online {
                "⚫"
            } else if !d.guard_known {
                "❔"
            } else if d.guard_armed {
                "🟢"
            } else {
                "⚪"
            };
            let suffix = if d.role == DeviceRole::Hub {
                " (Android-хаб)"
            } else {
                ""
            };
            let label = if d.zone.is_empty() || d.zone == "Основная" {
                format!("{icon} {}{suffix}", d.name)
            } else {
                format!("{icon} {} · {}{suffix}", d.name, d.zone)
            };
            let callback_data = if d.role == DeviceRole::Hub {
                "g:hub:toggle".to_string()
            } else {
                format!("g:dev:{}", d.id)
            };
            rows.push(json!([{"text": label, "callback_data": callback_data}]));
        }
        rows.push(json!([
            {"text": "🛡 Включить все", "callback_data": "g:all:on"},
            {"text": "🔓 Снять все", "callback_data": "g:all:off"},
        ]));
        json!({"inline_keyboard": rows})
    }

    fn call_camera(&self, device_id: &str, path: &str, body: Value) -> bool {
        let peer = self.rt.lock().ok().and_then(|rt| {
            rt.devices
                .devices
                .iter()
                .find(|d| d.id == device_id)
                .map(|d| (d.address.clone(), d.p2p_addr.clone()))
        });
        let Some((addr, p2p_addr)) = peer else {
            return false;
        };
        if let Some(addr) = addr.filter(|a| !a.trim().is_empty()) {
            if self.post_to(&format!("http://{addr}:47833{path}"), &body) {
                return true;
            }
        }
        // LAN address may be unreachable from a VPS behind mobile CGNAT: fall back to the P2P tunnel.
        if let (Some(dialer), Some(p2p)) =
            (&self.peer_dialer, p2p_addr.filter(|p| p.starts_with('{')))
            && let Some(port) = dialer(device_id, &p2p)
        {
            return self.post_to(&format!("http://127.0.0.1:{port}{path}"), &body);
        }
        false
    }

    fn post_to(&self, url: &str, body: &Value) -> bool {
        match ureq::post(url)
            .header("X-Nokcam-Token", &self.shared_secret)
            .header("Content-Type", "application/json")
            .config()
            .timeout_global(Some(Duration::from_millis(2_500)))
            .build()
            .send(body.to_string().as_bytes())
        {
            Ok(mut resp) => {
                let status = resp.status();
                let parsed = resp
                    .body_mut()
                    .read_to_string()
                    .ok()
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .and_then(|v| v.get("ok").and_then(Value::as_bool))
                    .unwrap_or(false);
                if !parsed {
                    eprintln!("[hub-bot] POST {url} -> HTTP {status} without ok=true");
                }
                parsed
            }
            Err(e) => {
                eprintln!("[hub-bot] POST {url} failed: {e}");
                false
            }
        }
    }

    fn call_cameras(
        &self,
        path: &str,
        body: Value,
        skip_never_auto_arm: bool,
    ) -> Vec<(String, bool)> {
        let ids: Vec<String> = self
            .rt
            .lock()
            .map(|rt| {
                rt.devices
                    .devices
                    .iter()
                    .filter(|d| {
                        d.online
                            && d.role == DeviceRole::Camera
                            && !(skip_never_auto_arm && d.never_auto_arm)
                    })
                    .map(|d| d.id.clone())
                    .collect()
            })
            .unwrap_or_default();
        ids.into_iter()
            .map(|id| {
                let ok = self.call_camera(&id, path, body.clone());
                (id, ok)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telegram::{TelegramError, Transport};
    use tempfile::TempDir;

    #[derive(Default)]
    struct MockState {
        calls: Vec<(String, Value)>,
    }

    struct MockTransport {
        state: Arc<Mutex<MockState>>,
    }

    impl Transport for MockTransport {
        fn call(&self, method: &str, payload: &Value) -> Result<Value, TelegramError> {
            self.state
                .lock()
                .unwrap()
                .calls
                .push((method.to_string(), payload.clone()));
            Ok(json!({"message_id": 1}))
        }
    }

    #[test]
    fn callback_ok_for_core_synced_alert_marks_false_alarm() {
        use crate::telegram::types::User;
        use crate::telegram::{CallbackQuery, Update};
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        rt.arm_now(0).unwrap();
        let empty = vec![100u8; 160 * 90];
        let mut person = empty.clone();
        for y in 20..70 {
            for x in 60..100 {
                person[y * 160 + x] = 235;
            }
        }
        rt.process_frame(&empty, 160, 90, 14, 1_000);
        rt.process_frame(&person, 160, 90, 14, 1_500);
        let alert = rt.process_frame(&person, 160, 90, 14, 2_000).unwrap();
        let rt = Arc::new(Mutex::new(rt));
        let state = Arc::new(Mutex::new(MockState::default()));
        let mut hub = HubBot::new(
            MockTransport {
                state: state.clone(),
            },
            rt.clone(),
            42,
            "Дом",
            Arc::new(|| HostMetrics {
                model: "VPS (Docker)".into(),
                uptime_secs: 0,
                ram_available_mb: 0,
                disk_free_mb: 0,
                load_avg: "0".into(),
            }),
        );
        let update = Update {
            update_id: 1,
            message: None,
            callback_query: Some(CallbackQuery {
                id: "cb-ok".into(),
                from: User {
                    id: 42,
                    first_name: Some("Owner".into()),
                },
                data: format!("ok:{}", alert.id),
                message: None,
            }),
        };
        hub.handle_updates(&[update], 10_000);
        assert_eq!(rt.lock().unwrap().alerts[0].status, AlertStatus::FalseAlarm);
        let calls = &state.lock().unwrap().calls;
        assert!(calls.iter().any(|(m, _)| m == "answerCallbackQuery"));
    }

    #[test]
    fn status_includes_vps_hub_and_cameras() {
        use crate::devices::{DeviceRole, PeerDevice, PeerTelemetry};
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        rt.settings.place_name = "Дача".into();
        rt.arm_now_with_reason(1_000, "telegram").unwrap();
        for (id, role, name, battery) in [
            ("cam-94e4f772", DeviceRole::Hub, "Дача", 74),
            ("cam-81e4b086", DeviceRole::Camera, "POCO F3", 85),
        ] {
            rt.devices.import_peer_directory(vec![PeerDevice {
                custom_name: false,
                id: id.into(),
                name: name.into(),
                role,
                zone: "Основная".into(),
                address: None,
                public_key: format!("pk-{id}"),
                p2p_addr: None,
                last_seen_ms: 2_000,
                online: true,
                watchdog_alerted: false,
                guard_armed: true,
                guard_known: true,
                manual_disarmed: false,
                never_auto_arm: false,
                epoch: 1,
                telemetry: Some(PeerTelemetry {
                    model: "M2012K11AG".into(),
                    battery_pct: Some(battery),
                    temp_c: Some(35.2),
                    plugged: true,
                    free_storage_mb: Some(50_000),
                    lenses: vec!["back".into()],
                }),
            }]);
        }
        let state = Arc::new(Mutex::new(MockState::default()));
        let transport = MockTransport {
            state: state.clone(),
        };
        let host = Arc::new(|| HostMetrics {
            model: "VPS (Docker)".into(),
            uptime_secs: 7_200,
            ram_available_mb: 512,
            disk_free_mb: 4_500,
            load_avg: "0.10".into(),
        });
        let mut hub = HubBot::new(transport, Arc::new(Mutex::new(rt)), 42, "Дача", host);
        hub.execute(
            BotAction::SendStatus {
                chat_id: 42,
                role: Role::Full,
            },
            2_000,
        );
        let calls = &state.lock().unwrap().calls;
        assert_eq!(calls.len(), 1);
        let text = calls[0].1.get("text").and_then(Value::as_str).unwrap();
        assert!(text.contains("головной VPS"));
        assert!(text.contains("ОЗУ свободно: 512 МБ"));
        assert!(text.contains("Активна"));
        assert!(
            text.contains("Дача · M2012K11AG · #94e4f772 (Android-хаб) — охрана активна · 🔋 74 %")
        );
        assert!(text.contains("POCO F3 · M2012K11AG · #81e4b086 — охрана активна · 🔋 85 %"));
    }

    #[test]
    fn guard_panel_lists_android_hub_and_each_camera() {
        use crate::devices::{DeviceRole, PeerDevice};
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        for (id, role, name) in [
            ("cam-94e4f772", DeviceRole::Hub, "POCO F3"),
            ("cam-077a7365", DeviceRole::Camera, "ASUS"),
        ] {
            rt.devices.import_peer_directory(vec![PeerDevice {
                custom_name: false,
                id: id.into(),
                name: name.into(),
                role,
                zone: "Основная".into(),
                address: None,
                public_key: format!("pk-{id}"),
                p2p_addr: None,
                last_seen_ms: 1_000,
                online: true,
                watchdog_alerted: false,
                guard_armed: true,
                guard_known: true,
                manual_disarmed: false,
                never_auto_arm: false,
                epoch: 1,
                telemetry: None,
            }]);
        }
        let state = Arc::new(Mutex::new(MockState::default()));
        let mut hub = HubBot::new(
            MockTransport {
                state: state.clone(),
            },
            Arc::new(Mutex::new(rt)),
            42,
            "Дом",
            Arc::new(|| HostMetrics {
                model: "VPS".into(),
                uptime_secs: 0,
                ram_available_mb: 0,
                disk_free_mb: 0,
                load_avg: "0".into(),
            }),
        );
        hub.execute(
            BotAction::SendGuardPanel {
                chat_id: 42,
                role: Role::Full,
            },
            2_000,
        );
        let calls = &state.lock().unwrap().calls;
        let markup = calls[0].1.get("reply_markup").unwrap().to_string();
        assert!(markup.contains("g:hub:toggle"));
        assert!(markup.contains("g:dev:cam-077a7365"));
        assert!(markup.contains("g:all:on"));
    }

    #[test]
    fn callback_ok_for_unknown_camera_local_alert_still_acknowledges() {
        use crate::telegram::types::User;
        use crate::telegram::{CallbackQuery, Update};
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        rt.arm_now(0).unwrap();
        let state = Arc::new(Mutex::new(MockState::default()));
        let mut hub = HubBot::new(
            MockTransport {
                state: state.clone(),
            },
            Arc::new(Mutex::new(rt)),
            42,
            "Дом",
            Arc::new(|| HostMetrics {
                model: "VPS".into(),
                uptime_secs: 0,
                ram_available_mb: 0,
                disk_free_mb: 0,
                load_avg: "0".into(),
            }),
        );
        let update = Update {
            update_id: 1,
            message: None,
            callback_query: Some(CallbackQuery {
                id: "cb-local".into(),
                from: User {
                    id: 42,
                    first_name: Some("Owner".into()),
                },
                data: "ok:a1797862576264-7".into(),
                message: None,
            }),
        };
        hub.handle_updates(&[update], 10_000);
        let calls = &state.lock().unwrap().calls;
        assert!(calls.iter().any(|(m, _)| m == "answerCallbackQuery"));
        assert!(
            calls
                .iter()
                .any(|(m, _)| m == "editMessageReplyMarkup" || m == "sendMessage")
        );
    }

    #[test]
    fn target_picker_tracks_registry_add_and_remove() {
        let tmp = TempDir::new().unwrap();
        let rt = CoreRuntime::open(tmp.path()).unwrap();
        let state = Arc::new(Mutex::new(MockState::default()));
        let mut hub = HubBot::new(
            MockTransport {
                state: state.clone(),
            },
            Arc::new(Mutex::new(rt)),
            42,
            "Дом",
            Arc::new(|| HostMetrics {
                model: "VPS (Docker)".into(),
                uptime_secs: 0,
                ram_available_mb: 0,
                disk_free_mb: 0,
                load_avg: "0".into(),
            }),
        );
        hub.execute(
            BotAction::RequestTarget {
                chat_id: 42,
                action: TargetAction::Snapshot,
                role: Role::Full,
            },
            1_000,
        );
        let row_count = |idx: usize| {
            let guard = state.lock().unwrap();
            guard.calls[idx].1["reply_markup"]["inline_keyboard"]
                .as_array()
                .unwrap()
                .clone()
        };
        assert_eq!(row_count(0).len(), 2, "only hub + cancel before pairing");

        let peer = PeerDevice {
            custom_name: false,
            id: "cam-live".into(),
            name: "Гараж".into(),
            role: DeviceRole::Camera,
            zone: "Двор".into(),
            address: None,
            public_key: "k".into(),
            p2p_addr: None,
            last_seen_ms: 1_000,
            online: true,
            watchdog_alerted: false,
            guard_armed: false,
            guard_known: true,
            manual_disarmed: false,
            never_auto_arm: false,
            epoch: 1,
            telemetry: None,
        };
        hub.rt.lock().unwrap().devices.devices.push(peer);
        hub.execute(
            BotAction::RequestTarget {
                chat_id: 42,
                action: TargetAction::Snapshot,
                role: Role::Full,
            },
            2_000,
        );
        let rows = row_count(1);
        assert_eq!(rows.len(), 3, "paired camera must appear in the picker");
        assert!(rows[1][0]["text"].as_str().unwrap().contains("Гараж"));

        hub.rt
            .lock()
            .unwrap()
            .devices
            .devices
            .retain(|d| d.id != "cam-live");
        hub.execute(
            BotAction::RequestTarget {
                chat_id: 42,
                action: TargetAction::Snapshot,
                role: Role::Full,
            },
            3_000,
        );
        assert_eq!(row_count(2).len(), 2, "unpaired camera must disappear");
    }

    #[test]
    fn import_hub_snapshot_adopts_system_and_peers() {
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        let original_system = rt.devices.system_id.clone();
        let peer = PeerDevice {
            custom_name: false,
            id: "cam-1".into(),
            name: "Порог".into(),
            role: DeviceRole::Camera,
            zone: "Крыльцо".into(),
            address: Some("192.168.1.50".into()),
            public_key: "key-1".into(),
            p2p_addr: Some(r#"{"id":"peer-key"}"#.into()),
            last_seen_ms: 1_000,
            online: true,
            watchdog_alerted: false,
            guard_armed: true,
            guard_known: true,
            manual_disarmed: false,
            never_auto_arm: false,
            epoch: 2,
            telemetry: None,
        };
        let snap = HubSnapshot {
            system_id: "sys-from-phone".into(),
            shared_secret: "secret-from-phone".into(),
            epoch: 3,
            successor_order: vec!["cam-1".into()],
            peers: vec![peer],
            place_name: "Дом".into(),
        };
        let imported = import_hub_snapshot(&mut rt, &snap, 5_000).unwrap();
        assert_eq!(imported, 1);
        assert_ne!(rt.devices.system_id, original_system);
        assert_eq!(rt.devices.system_id, "sys-from-phone");
        assert_eq!(rt.devices.shared_secret, "secret-from-phone");
        assert_eq!(rt.devices.current_epoch, 3);
        assert_eq!(rt.settings.place_name, "Дом");
        assert_eq!(rt.devices.devices.len(), 1);
        assert_eq!(rt.devices.devices[0].id, "cam-1");

        // Persisted settings and registry survive a reopen.
        drop(rt);
        let reopened = CoreRuntime::open(tmp.path()).unwrap();
        assert_eq!(reopened.settings.place_name, "Дом");
        assert_eq!(reopened.devices.devices.len(), 1);
    }

    #[test]
    fn call_camera_falls_back_to_p2p_dialer() {
        use std::io::{Read, Write};
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        rt.devices.shared_secret = "sec".into();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_srv = seen.clone();
        std::thread::spawn(move || {
            if let Ok((mut sock, _)) = listener.accept() {
                let mut data = Vec::new();
                let mut buf = [0u8; 2048];
                let expected = loop {
                    let n = sock.read(&mut buf).unwrap_or(0);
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
                    let n = sock.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    data.extend_from_slice(&buf[..n]);
                }
                seen_srv
                    .lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&data).into_owned());
                let _ = sock.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}",
                );
                let _ = sock.flush();
                let _ = sock.shutdown(std::net::Shutdown::Write);
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        let peer = PeerDevice {
            custom_name: false,
            id: "cam-cgnat".into(),
            name: "Улица".into(),
            role: DeviceRole::Camera,
            zone: String::new(),
            // Closed loopback port refuses the LAN attempt immediately, forcing the P2P fallback.
            address: Some("127.0.0.1".into()),
            public_key: "pub".into(),
            p2p_addr: Some(r#"{"id":"cam-cgnat-key"}"#.into()),
            last_seen_ms: 1_000,
            online: true,
            watchdog_alerted: false,
            guard_armed: false,
            guard_known: true,
            manual_disarmed: false,
            never_auto_arm: false,
            epoch: 1,
            telemetry: None,
        };
        rt.devices.devices.push(peer);
        let dialed = Arc::new(Mutex::new(Vec::new()));
        let dialed_cb = dialed.clone();
        let dialer: PeerDialer = Arc::new(move |id, p2p| {
            dialed_cb
                .lock()
                .unwrap()
                .push((id.to_string(), p2p.to_string()));
            Some(port)
        });
        let rt = Arc::new(Mutex::new(rt));
        let hub = HubBot::new(
            MockTransport {
                state: Arc::new(Mutex::new(MockState::default())),
            },
            rt.clone(),
            42,
            "Дом",
            Arc::new(|| HostMetrics {
                model: "VPS".into(),
                uptime_secs: 0,
                ram_available_mb: 0,
                disk_free_mb: 0,
                load_avg: "0".into(),
            }),
        )
        .with_peer_dialer(dialer);
        // Unreachable TEST-NET-1 address fails fast via connect timeout, then P2P dialer is used.
        let ok = hub.call_camera("cam-cgnat", "/remote/guard", json!({"armed": true}));
        assert!(ok);
        assert_eq!(dialed.lock().unwrap().len(), 1);
        let reqs = seen.lock().unwrap();
        assert!(reqs[0].starts_with("POST /remote/guard"));
        assert!(reqs[0].to_lowercase().contains("x-nokcam-token: sec"));
    }
}
