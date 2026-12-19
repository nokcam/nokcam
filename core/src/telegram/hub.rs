//! Головной Telegram-цикл для узла без экрана (VPS / NAS / Docker): статус, охрана, снимок и сирена камер.

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::devices::DeviceRole;
use crate::runtime::{AlertStatus, CoreRuntime, GuardMode};
use crate::telegram::{
    BotAction, BotConfig, BotEngine, Role, TargetAction, Transport, control_keyboard,
};

/// Ресурсы серверного узла, которые показываем владельцу в `/status`.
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
        let mut extra = String::new();
        if let Some(t) = &d.telemetry {
            if let Some(pct) = t.battery_pct {
                extra.push_str(&format!(" · 🔋 {pct} %"));
            }
            if let Some(temp) = t.temp_c {
                extra.push_str(&format!(" · 🌡 {temp:.1} °C"));
            }
        }
        text.push_str(&format!("\n{icon} {}{zone} — {guard_label}{extra}", d.name));
    }
    text
}

/// Выполняет решения `BotEngine` поверх `CoreRuntime` и HTTP-вызовов к камерам.
pub struct HubBot<T: Transport> {
    bot: BotEngine<T>,
    rt: Arc<Mutex<CoreRuntime>>,
    shared_secret: String,
    host_metrics: Arc<dyn Fn() -> HostMetrics + Send + Sync>,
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
        }
    }

    pub fn bot(&self) -> &BotEngine<T> {
        &self.bot
    }

    pub fn handle_updates(&mut self, updates: &[crate::telegram::Update], now_ms: i64) {
        let actions = self.bot.handle_updates(updates, now_ms);
        for action in actions {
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
                let results = self.call_cameras("/remote/guard", json!({"armed": arm}));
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
                let markup = json!({"inline_keyboard": [
                    [{"text": "🟢 Включить охрану", "callback_data": "g:arm"}, {"text": "⚪ Снять охрану", "callback_data": "g:disarm"}]
                ]});
                let _ = self.bot.transport().call(
                    "sendMessage",
                    &json!({"chat_id": chat_id, "text": text, "reply_markup": if role == Role::Full { markup } else { control_keyboard(role) }}),
                );
            }
            BotAction::TakeSnapshot { chat_id, .. } => {
                let results = self.call_cameras("/remote/snapshot", json!({}));
                let ok = results.iter().filter(|r| r.1).count();
                self.send_text(
                    chat_id,
                    &format!("📸 Запрошен снимок с камер: {ok}/{}", results.len()),
                );
            }
            BotAction::ControlSiren { chat_id, start } => {
                let results = self.call_cameras("/remote/siren", json!({"start": start}));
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
                let ok = if target == "hub" {
                    false
                } else {
                    self.call_camera(&target, path, body)
                };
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
                let _ = self.bot.transport().call(
                    "answerCallbackQuery",
                    &json!({"callback_query_id": callback_id, "text": text}),
                );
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
                ..
            } => {
                let text = self
                    .rt
                    .lock()
                    .map(|rt| format_hub_status(&rt, &(self.host_metrics)()))
                    .unwrap_or_default();
                let _ = self.bot.transport().call(
                    "editMessageText",
                    &json!({"chat_id": chat_id, "message_id": message_id, "text": text}),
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

    fn call_camera(&self, device_id: &str, path: &str, body: Value) -> bool {
        let addr = self.rt.lock().ok().and_then(|rt| {
            rt.devices
                .devices
                .iter()
                .find(|d| d.id == device_id)
                .and_then(|d| d.address.clone())
        });
        let Some(addr) = addr else { return false };
        let url = format!("http://{addr}:47833{path}");
        ureq::post(&url)
            .header("X-Nokcam-Token", &self.shared_secret)
            .header("Content-Type", "application/json")
            .send(body.to_string().as_bytes())
            .map(|mut resp| {
                resp.body_mut()
                    .read_to_string()
                    .ok()
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .and_then(|v| v.get("ok").and_then(Value::as_bool))
                    .unwrap_or(false)
            })
            .unwrap_or(false)
    }

    fn call_cameras(&self, path: &str, body: Value) -> Vec<(String, bool)> {
        let ids: Vec<String> = self
            .rt
            .lock()
            .map(|rt| {
                rt.devices
                    .devices
                    .iter()
                    .filter(|d| d.online && d.role == DeviceRole::Camera)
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
    fn status_includes_vps_hub_and_cameras() {
        let tmp = TempDir::new().unwrap();
        let mut rt = CoreRuntime::open(tmp.path()).unwrap();
        rt.settings.place_name = "Дача".into();
        rt.arm_now_with_reason(1_000, "telegram").unwrap();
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
    }
}
