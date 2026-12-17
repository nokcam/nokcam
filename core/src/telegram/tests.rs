use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

use super::types::{CallbackQuery, Chat, Update, User};
use super::{
    BotAction, BotConfig, BotEngine, EventStatus, HttpTransport, Role, TelegramError, Transport,
};

#[derive(Default)]
struct MockState {
    calls: Vec<(String, Value)>,
    fail_chat: Option<i64>,
}

struct MockTransport {
    state: Arc<Mutex<MockState>>,
}

impl MockTransport {
    fn new() -> (Self, Arc<Mutex<MockState>>) {
        let state = Arc::new(Mutex::new(MockState::default()));
        (
            Self {
                state: state.clone(),
            },
            state,
        )
    }
}

impl Transport for MockTransport {
    fn call(&self, method: &str, payload: &Value) -> Result<Value, TelegramError> {
        let mut state = self.state.lock().unwrap();
        state.calls.push((method.to_string(), payload.clone()));
        if method == "sendPhoto"
            && state.fail_chat == payload.get("chat_id").and_then(Value::as_i64)
        {
            return Err(TelegramError::Fatal {
                status: 403,
                description: "bot was blocked by the user".to_string(),
            });
        }
        let next_id = state.calls.len() as i64 + 100;
        Ok(json!({"message_id": next_id}))
    }
}

fn callback(id: &str, user_id: i64, data: &str) -> Update {
    Update {
        update_id: user_id,
        message: None,
        callback_query: Some(CallbackQuery {
            id: id.to_string(),
            from: User {
                id: user_id,
                first_name: Some("Гость".to_string()),
            },
            data: data.to_string(),
            message: None,
        }),
    }
}

fn start_message(user_id: i64, chat_kind: &str, text: &str) -> Update {
    Update {
        update_id: user_id,
        message: Some(super::types::IncomingMessage {
            chat: Chat {
                id: user_id,
                kind: chat_kind.to_string(),
            },
            from: User {
                id: user_id,
                first_name: Some("Анна".to_string()),
            },
            text: text.to_string(),
            voice: None,
        }),
        callback_query: None,
    }
}

fn voice_message(user_id: i64, file_id: &str) -> Update {
    Update {
        update_id: user_id,
        message: Some(super::types::IncomingMessage {
            chat: Chat {
                id: user_id,
                kind: "private".to_string(),
            },
            from: User {
                id: user_id,
                first_name: Some("Владелец".to_string()),
            },
            text: String::new(),
            voice: Some(super::types::Voice {
                file_id: file_id.to_string(),
            }),
        }),
        callback_query: None,
    }
}

fn engine_with_family() -> (BotEngine<MockTransport>, Arc<Mutex<MockState>>) {
    let (transport, state) = MockTransport::new();
    let mut bot = BotEngine::new(transport, BotConfig::default(), 1);
    bot.create_invite("view-code", Role::Viewer, 1_000).unwrap();
    bot.create_invite("notify-code", Role::NotifyOnly, 1_000)
        .unwrap();
    bot.handle_updates(
        &[
            start_message(2, "private", "/start view-code"),
            start_message(3, "private", "/start notify-code"),
        ],
        2_000,
    );
    (bot, state)
}

#[test]
fn invite_roles_and_single_use_code() {
    let (mut bot, _) = engine_with_family();
    assert_eq!(bot.people().len(), 3);

    // Повторное использование того же кода третьим человеком не срабатывает.
    let actions = bot.handle_updates(&[start_message(4, "private", "/start view-code")], 3_000);
    assert!(actions.is_empty());
    assert_eq!(bot.people().len(), 3);
}

#[test]
fn expired_invite_is_rejected() {
    let (transport, _) = MockTransport::new();
    let mut bot = BotEngine::new(transport, BotConfig::default(), 1);
    bot.create_invite("old", Role::Viewer, 1_000).unwrap();
    let day_ms = 24 * 60 * 60 * 1000;
    let actions = bot.handle_updates(
        &[start_message(2, "private", "/start old")],
        1_000 + day_ms + 1,
    );
    assert!(actions.is_empty());
    assert_eq!(bot.people().len(), 1);
}

#[test]
fn group_chats_are_ignored() {
    let (mut bot, _) = engine_with_family();
    let actions = bot.handle_updates(
        &[start_message(50, "supergroup", "/start view-code")],
        3_000,
    );
    assert!(actions.is_empty());
}

#[test]
fn alert_keyboard_depends_on_role_and_merge_window_works() {
    let (mut bot, state) = engine_with_family();
    bot.send_alert("a1", "🚪 Движение Камера 1!", vec![1, 2, 3], 10_000)
        .unwrap();

    let guard = state.lock().unwrap();
    assert_eq!(guard.calls.len(), 3);
    let owner_markup = &guard.calls[0].1["reply_markup"]["inline_keyboard"];
    let viewer_markup = &guard.calls[1].1["reply_markup"]["inline_keyboard"];
    let notify_markup = &guard.calls[2].1["reply_markup"]["inline_keyboard"];
    assert_eq!(owner_markup.as_array().unwrap().len(), 2);
    assert_eq!(viewer_markup.as_array().unwrap().len(), 1);
    assert_eq!(notify_markup.as_array().unwrap().len(), 0);
    drop(guard);

    // Внутри 60-секундного окна повторное движение не шлёт новую тревогу.
    bot.send_alert("a1", "повтор", vec![], 40_000).unwrap();
    assert_eq!(state.lock().unwrap().calls.len(), 3);
}

#[test]
fn false_alarm_edits_all_chats_and_viewer_cannot_dismiss() {
    let (mut bot, state) = engine_with_family();
    bot.send_alert("a1", "Движение", vec![], 10_000).unwrap();

    // Роль «просмотр» не может отметить событие ложным.
    let denied = bot.handle_updates(&[callback("cb0", 2, "ok:a1")], 12_000);
    assert!(denied.is_empty());
    assert_eq!(bot.alerts()[0].status, EventStatus::Active);

    let actions = bot.handle_updates(&[callback("cb1", 1, "ok:a1")], 13_000);
    let edits = actions
        .iter()
        .filter(|a| matches!(a, BotAction::EditAlertButtons { .. }))
        .count();
    assert_eq!(edits, 3);
    assert_eq!(bot.alerts()[0].status, EventStatus::FalseAlarm);

    // Повторное нажатие сообщает «уже отмечено».
    let again = bot.handle_updates(&[callback("cb2", 1, "ok:a1")], 14_000);
    assert!(matches!(&again[0], BotAction::AnswerCallback { text, .. } if text == "Уже отмечено"));

    // Новое движение после ложного — новое событие и новая рассылка.
    let before = state.lock().unwrap().calls.len();
    bot.send_alert("a2", "Снова движение", vec![], 80_000)
        .unwrap();
    assert_eq!(state.lock().unwrap().calls.len(), before + 3);
}

#[test]
fn confirm_alarm_starts_recording_and_notifies_others() {
    let (mut bot, _) = engine_with_family();
    bot.send_alert("a1", "Движение", vec![], 10_000).unwrap();
    let actions = bot.handle_updates(&[callback("cb9", 1, "confirm:a1")], 11_000);

    assert!(
        actions.iter().any(
            |a| matches!(a, BotAction::StartEmergencyRecording { alert_id } if alert_id == "a1")
        )
    );
    assert_eq!(bot.alerts()[0].status, EventStatus::Confirmed);
    // По ТЗ 5.5 оповещение продолжается остальным участникам с кнопками (кроме NotifyOnly).
    let notices = actions
        .iter()
        .filter(
            |a| matches!(a, BotAction::SendMessage { text, .. } if text.contains("запись идёт")),
        )
        .count();
    assert_eq!(notices, 1);
}

#[test]
fn fatal_error_from_blocked_recipient_is_surfaced() {
    let (transport, state) = MockTransport::new();
    state.lock().unwrap().fail_chat = Some(1);
    let mut bot = BotEngine::new(transport, BotConfig::default(), 1);
    let err = bot
        .send_alert("a1", "Движение", vec![], 10_000)
        .unwrap_err();
    assert!(matches!(err, TelegramError::Fatal { status: 403, .. }));
}

#[test]
fn bot_state_survives_restart_and_remote_commands_work() {
    let (mut bot, _) = engine_with_family();
    bot.send_alert("a1", "Движение", vec![1], 10_000).unwrap();
    let snap = bot.snapshot();
    let (transport, _) = MockTransport::new();
    let mut restored = BotEngine::from_snapshot(transport, BotConfig::default(), snap);
    assert_eq!(restored.people().len(), 3);
    assert_eq!(restored.alerts()[0].message_ids.len(), 3);

    let actions = restored.handle_updates(&[start_message(1, "private", "📸 Снимок")], 11_000);
    assert!(matches!(
        &actions[0],
        BotAction::RequestTarget {
            chat_id: 1,
            action: super::TargetAction::Snapshot,
            ..
        }
    ));
    // Роль «просмотр» не может ставить на охрану.
    let denied = restored.handle_updates(&[start_message(2, "private", "/arm")], 11_500);
    assert!(denied.is_empty());
    let armed = restored.handle_updates(&[start_message(1, "private", "🛡 Охрана")], 12_000);
    assert!(matches!(
        &armed[0],
        BotAction::SendGuardPanel { chat_id: 1, .. }
    ));
}

#[test]
fn guard_panel_callbacks_control_all_and_single_device() {
    let (transport, _) = MockTransport::new();
    let mut bot = BotEngine::new(transport, BotConfig::default(), 1);
    bot.handle_updates(&[start_message(1, "private", "/start")], 10_000);

    let mut all_on = callback("cb-all-on", 1, "g:all:on");
    if let Some(cb) = all_on.callback_query.as_mut() {
        cb.message = Some(crate::telegram::types::CallbackMessage {
            message_id: 77,
            chat: crate::telegram::types::Chat {
                id: 1,
                kind: "private".into(),
            },
        });
    }
    let actions = bot.handle_updates(&[all_on], 11_000);
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, BotAction::SetGuard { arm: true, .. }))
    );
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, BotAction::RefreshGuardPanel { message_id: 77, .. }))
    );

    let actions = bot.handle_updates(&[callback("cb-dev", 1, "g:dev:cam-42")], 12_000);
    assert!(actions.iter().any(
        |a| matches!(a, BotAction::SetDeviceGuard { device_id, .. } if device_id == "cam-42")
    ));

    let actions = bot.handle_updates(&[callback("cb-all-off", 1, "g:all:off")], 13_000);
    assert!(
        actions
            .iter()
            .any(|a| matches!(a, BotAction::SetGuard { arm: false, .. }))
    );
}

#[test]
fn target_picker_routes_snapshot_siren_and_voice_to_selected_device() {
    let (mut bot, _) = engine_with_family();

    // Кнопка «Снимок» открывает выбор устройства; роль «просмотр» тоже может снять кадр.
    let actions = bot.handle_updates(&[start_message(2, "private", "📸 Снимок")], 10_000);
    assert!(matches!(
        &actions[0],
        BotAction::RequestTarget {
            action: super::TargetAction::Snapshot,
            ..
        }
    ));
    let actions = bot.handle_updates(&[callback("cb-snap", 2, "t:snapshot:cam-42")], 10_500);
    assert!(actions.iter().any(|a| matches!(
        a,
        BotAction::TargetCommand {
            target,
            action: super::TargetAction::Snapshot,
            ..
        } if target == "cam-42"
    )));

    // Сирена доступна только полному доступу.
    let denied = bot.handle_updates(&[callback("cb-sir-denied", 2, "t:siren:cam-42")], 11_000);
    assert!(denied.is_empty());

    let actions = bot.handle_updates(&[start_message(1, "private", "🚨 Сирена")], 11_500);
    assert!(matches!(
        &actions[0],
        BotAction::RequestTarget {
            action: super::TargetAction::Siren,
            ..
        }
    ));
    let actions = bot.handle_updates(&[callback("cb-stop", 1, "t:stop_siren:cam-42")], 12_000);
    assert!(actions.iter().any(|a| matches!(
        a,
        BotAction::TargetCommand {
            target,
            action: super::TargetAction::Siren,
            start: false,
            ..
        } if target == "cam-42"
    )));

    // Голосовое сообщение ждёт выбора камеры и расходуется однократно.
    let actions = bot.handle_updates(&[voice_message(1, "tg-voice-1")], 13_000);
    assert!(matches!(
        &actions[0],
        BotAction::RequestTarget {
            action: super::TargetAction::Voice,
            ..
        }
    ));
    let actions = bot.handle_updates(&[callback("cb-voice", 1, "t:voice:cam-42")], 13_500);
    assert!(actions.iter().any(|a| matches!(
        a,
        BotAction::TargetCommand {
            target,
            action: super::TargetAction::Voice,
            file_id: Some(fid),
            ..
        } if target == "cam-42" && fid == "tg-voice-1"
    )));
    let replay = bot.handle_updates(&[callback("cb-voice-2", 1, "t:voice:cam-42")], 14_000);
    assert!(
        !replay
            .iter()
            .any(|a| matches!(a, BotAction::TargetCommand { .. }))
    );
    assert!(
        matches!(&replay[0], BotAction::AnswerCallback { text, .. } if text.contains("устарело"))
    );
}

#[test]
fn snapshot_lens_picker_routes_front_camera() {
    let (mut bot, _) = engine_with_family();
    let actions = bot.handle_updates(&[callback("cb-lens", 1, "t:snap_lens:cam-42")], 10_000);
    assert!(actions.iter().any(|a| matches!(
        a,
        BotAction::RequestLensPicker { device_id, .. } if device_id == "cam-42"
    )));

    let actions = bot.handle_updates(&[callback("cb-front", 1, "t:snap:front:cam-42")], 10_500);
    assert!(actions.iter().any(|a| matches!(
        a,
        BotAction::TargetCommand {
            target,
            action: super::TargetAction::Snapshot,
            lens: Some(lens),
            ..
        } if target == "cam-42" && lens == "front"
    )));
}

#[test]
fn settings_panel_opens_and_routes_changes_by_role() {
    let (mut bot, _) = engine_with_family();
    let actions = bot.handle_updates(&[start_message(1, "private", "⚙️ Настройки")], 10_000);
    assert!(matches!(
        &actions[0],
        BotAction::RequestTarget {
            action: super::TargetAction::Settings,
            ..
        }
    ));

    // Роль «просмотр» не открывает настройки.
    let denied = bot.handle_updates(
        &[callback("cb-n-denied", 2, "n:toggle:night_enabled:cam-42")],
        10_500,
    );
    assert!(denied.is_empty());

    let actions = bot.handle_updates(&[callback("cb-n-open", 1, "t:settings:cam-42")], 11_000);
    assert!(actions.iter().any(|a| matches!(
        a,
        BotAction::OpenSettings { target, .. } if target == "cam-42"
    )));

    let actions = bot.handle_updates(&[callback("cb-n-sens", 1, "n:sens:+10:cam-42")], 11_500);
    assert!(actions.iter().any(|a| matches!(
        a,
        BotAction::ChangeSetting { target, key, value, .. }
            if target == "cam-42" && key == "sensitivity" && value.as_i64() == Some(10)
    )));

    let actions = bot.handle_updates(
        &[callback("cb-n-tog", 1, "n:toggle:record_audio:hub")],
        12_000,
    );
    assert!(actions.iter().any(|a| matches!(
        a,
        BotAction::ChangeSetting { target, key, .. }
            if target == "hub" && key == "record_audio"
    )));
}

/// Минимальный локальный HTTP-сервер Bot API на 127.0.0.1 для проверки реального HTTP-обмена.
fn spawn_local_bot_api(status_code: u16) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        for stream in listener.incoming().take(4).flatten() {
            handle_http(stream, status_code);
        }
    });
    format!("http://{addr}")
}

fn handle_http(mut stream: TcpStream, status_code: u16) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            content_length = v.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; content_length];
    let _ = reader.read_exact(&mut body);
    let (status_text, payload) = if status_code == 200 {
        ("200 OK", r#"{"ok":true,"result":{"message_id":777}}"#)
    } else {
        (
            "403 Forbidden",
            r#"{"ok":false,"description":"Forbidden: bot was blocked"}"#,
        )
    };
    let response = format!(
        "HTTP/1.1 {status_text}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

#[test]
fn http_transport_works_against_local_server() {
    let root = spawn_local_bot_api(200);
    let transport = HttpTransport::with_api_root(root, "test-token");
    let result = transport.call("sendPhoto", &json!({"chat_id": 1})).unwrap();
    assert_eq!(result["message_id"], 777);
}

#[test]
fn ping_verifies_token_via_local_server() {
    let root = spawn_local_bot_api(200);
    let transport = HttpTransport::with_api_root(root, "test-token");
    assert_eq!(transport.ping().unwrap(), "bot");
}

#[test]
fn http_transport_maps_403_to_fatal() {
    let root = spawn_local_bot_api(403);
    let transport = HttpTransport::with_api_root(root, "test-token");
    let err = transport
        .call("sendPhoto", &json!({"chat_id": 1}))
        .unwrap_err();
    assert!(matches!(err, TelegramError::Fatal { status: 403, .. }));
}

#[test]
fn configure_menu_registers_commands_and_description() {
    use std::sync::mpsc;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        for stream in listener.incoming().take(2).flatten() {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            let _ = reader.read_line(&mut request_line);
            let mut content_length = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    content_length = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; content_length];
            let _ = reader.read_exact(&mut body);
            let _ = tx.send((request_line, String::from_utf8_lossy(&body).to_string()));
            let payload = r#"{"ok":true,"result":true}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                payload.len()
            );
            let mut stream = stream;
            let _ = stream.write_all(response.as_bytes());
        }
    });

    let transport = HttpTransport::with_api_root(format!("http://{addr}"), "test-token");
    transport.configure_menu().unwrap();

    let (line1, body1) = rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
    let (line2, body2) = rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
    assert!(line1.starts_with("POST /bottest-token/setMyCommands"));
    let parsed: serde_json::Value = serde_json::from_str(&body1).unwrap();
    assert!(parsed["commands"].as_array().unwrap().len() >= 7);
    assert!(line2.starts_with("POST /bottest-token/setMyShortDescription"));
    assert!(body2.contains("nokcam"));
}
