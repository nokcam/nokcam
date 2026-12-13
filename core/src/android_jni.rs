//! JNI-мост между Android-прослойкой (Kotlin) и ядром.
//! Собирается только под Android; настольные сборки его не видят.

use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use jni::JNIEnv;
use jni::objects::{JByteArray, JClass, JString};
use jni::sys::{jboolean, jint, jlong, jstring};
use serde::Serialize;

use crate::motion::{MotionConfig, MotionGrid};
use crate::runtime::{AlertStatus, CoreRuntime, GuardMode, PinAttempt};
use crate::telegram::{BotConfig, BotEngine, HttpTransport, Transport};

/// IPv4-адрес api.telegram.org, полученный через штатный резолвер Android (обновляется при смене сети).
static TELEGRAM_IPS: std::sync::RwLock<Vec<std::net::IpAddr>> = std::sync::RwLock::new(Vec::new());

fn make_telegram_transport(token: String) -> HttpTransport {
    let ips = TELEGRAM_IPS.read().map(|g| g.clone()).unwrap_or_default();
    HttpTransport::with_api_root_and_ips("https://api.telegram.org", token, ips)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_setTelegramResolvedIp(
    mut env: JNIEnv,
    _class: JClass,
    ip: JString,
) {
    let Ok(raw) = env.get_string(&ip) else { return };
    let raw: String = raw.into();
    let ips: Vec<std::net::IpAddr> = raw
        .split(',')
        .filter_map(|part| part.trim().parse::<std::net::Ipv4Addr>().ok())
        .map(std::net::IpAddr::V4)
        .collect();
    if !ips.is_empty() {
        if let Ok(mut slot) = TELEGRAM_IPS.write() {
            *slot = ips;
        }
    }
}

struct CoreState {
    grid: MotionGrid,
    frames_processed: u64,
    last_frame_at_ms: i64,
    motion_active: bool,
    last_changed_ratio: f32,
    last_mean_luma: f32,
    last_changed_map: String,
}

impl Default for CoreState {
    fn default() -> Self {
        Self {
            grid: MotionGrid::new(MotionConfig::default()),
            frames_processed: 0,
            last_frame_at_ms: 0,
            motion_active: false,
            last_changed_ratio: 0.0,
            last_mean_luma: 0.0,
            last_changed_map: "0".repeat(144),
        }
    }
}

#[derive(Serialize)]
struct StatusJson {
    version: &'static str,
    abi: u32,
    frames_processed: u64,
    last_frame_at_ms: i64,
    motion_active: bool,
    changed_ratio: f32,
    mean_luma: f32,
    /// Строка из 144 символов '0'/'1' — какие клетки сетки 16×9 изменились.
    changed_map: String,
}

#[derive(Serialize)]
struct AlertJson<'a> {
    id: &'a str,
    kind: &'a str,
    started_at_ms: i64,
    status: &'a str,
    snapshot: &'a Option<String>,
    videos: &'a [String],
    emergency_recording: bool,
    after_false_alarm: bool,
}

fn alert_to_json(a: &crate::runtime::ActiveAlert) -> AlertJson<'_> {
    AlertJson {
        id: &a.id,
        kind: &a.kind,
        started_at_ms: a.started_at_ms,
        status: alert_status_str(a.status),
        snapshot: &a.snapshot,
        videos: &a.videos,
        emergency_recording: a.emergency_recording,
        after_false_alarm: a.previous_false_id.is_some(),
    }
}

#[derive(Serialize)]
struct HomeStateJson<'a> {
    initialized: bool,
    now_ms: i64,
    guard: &'a str,
    armed_since_ms: Option<i64>,
    arming_remaining_ms: Option<i64>,
    place_name: &'a str,
    sensitivity: u8,
    masked_count: usize,
    has_flash: bool,
    active_alerts: Vec<AlertJson<'a>>,
    recent_events: Vec<AlertJson<'a>>,
    last_event: Option<AlertJson<'a>>,
    recording: bool,
    recording_since_ms: Option<i64>,
    connection_online: bool,
    pending_telegram_count: usize,
    settings: &'a crate::settings::DeviceSettings,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn alert_status_str(status: AlertStatus) -> &'static str {
    match status {
        AlertStatus::Active => "active",
        AlertStatus::Confirmed => "confirmed",
        AlertStatus::FalseAlarm => "false_alarm",
        AlertStatus::Disarmed => "disarmed",
    }
}

fn changed_map_string(bits: [u64; 3]) -> String {
    let mut out = String::with_capacity(144);
    for i in 0..144 {
        out.push(if (bits[i / 64] >> (i % 64)) & 1 != 0 {
            '1'
        } else {
            '0'
        });
    }
    out
}

fn state() -> &'static Mutex<CoreState> {
    static STATE: OnceLock<Mutex<CoreState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(CoreState::default()))
}

fn runtime() -> &'static OnceLock<Mutex<CoreRuntime>> {
    static RUNTIME: OnceLock<Mutex<CoreRuntime>> = OnceLock::new();
    &RUNTIME
}

fn has_flash() -> &'static std::sync::atomic::AtomicBool {
    static FLASH: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    &FLASH
}

fn to_jstring(env: JNIEnv, value: String) -> jstring {
    match env.new_string(value) {
        Ok(s) => s.into_raw(),
        Err(_) => std::ptr::null_mut(),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_abiVersion(
    _env: JNIEnv,
    _class: JClass,
) -> jint {
    crate::nokcam_core_abi_version() as jint
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_initRuntime(
    mut env: JNIEnv,
    _class: JClass,
    root_path: JString,
    device_has_flash: jboolean,
) -> jboolean {
    has_flash().store(device_has_flash != 0, std::sync::atomic::Ordering::Relaxed);
    let Ok(path) = env.get_string(&root_path) else {
        return 0;
    };
    let path_str: String = path.into();
    let Ok(rt) = CoreRuntime::open(&path_str) else {
        return 0;
    };
    if runtime().set(Mutex::new(rt)).is_err() {
        // Повторная инициализация в том же процессе — перечитываем состояние с диска.
        if let Some(cell) = runtime().get() {
            if let Ok(mut guard) = cell.lock() {
                if let Ok(fresh) = CoreRuntime::open(&path_str) {
                    *guard = fresh;
                }
            }
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_homeStateJson(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return to_jstring(env, r#"{"initialized":false}"#.to_string());
    };
    let Ok(mut rt) = cell.lock() else {
        return to_jstring(env, r#"{"initialized":false}"#.to_string());
    };
    let now = now_ms();
    // Фоновый опрос состояния завершает отсчёт 60 с, даже если в кадре нет движения.
    rt.tick(now);
    let (guard_str, armed_since, remaining) = match rt.guard {
        GuardMode::Off => ("off", None, None),
        GuardMode::Arming { until_ms } => ("arming", None, Some((until_ms - now).max(0))),
        GuardMode::Armed { since_ms } => ("armed", Some(since_ms), None),
    };
    let active: Vec<_> = rt
        .alerts
        .iter()
        .filter(|a| matches!(a.status, AlertStatus::Active | AlertStatus::Confirmed))
        .map(alert_to_json)
        .collect();
    let last = rt.alerts.last().map(alert_to_json);
    let recent: Vec<_> = rt.alerts.iter().rev().take(50).map(alert_to_json).collect();
    let payload = HomeStateJson {
        initialized: true,
        now_ms: now,
        guard: guard_str,
        armed_since_ms: armed_since,
        arming_remaining_ms: remaining,
        place_name: &rt.settings.place_name,
        sensitivity: rt.settings.sensitivity,
        masked_count: rt.settings.masked_count(),
        has_flash: has_flash().load(std::sync::atomic::Ordering::Relaxed),
        active_alerts: active,
        recent_events: recent,
        last_event: last,
        recording: rt.recording_started_at_ms.is_some(),
        recording_since_ms: rt.recording_started_at_ms,
        connection_online: rt.connection_online,
        pending_telegram_count: rt.pending_telegram_count,
        settings: &rt.settings,
    };
    let json =
        serde_json::to_string(&payload).unwrap_or_else(|_| r#"{"initialized":false}"#.into());
    to_jstring(env, json)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_setConnectionState(
    _env: JNIEnv,
    _class: JClass,
    online: jboolean,
    pending_count: jint,
) {
    if let Some(cell) = runtime().get() {
        if let Ok(mut rt) = cell.lock() {
            rt.connection_online = online != 0;
            rt.pending_telegram_count = pending_count.max(0) as usize;
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_verifyOwnerPin(
    mut env: JNIEnv,
    _class: JClass,
    pin: JString,
    has_pin: jboolean,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return std::ptr::null_mut();
    };
    let Ok(mut rt) = cell.lock() else {
        return std::ptr::null_mut();
    };
    let Ok(pin_str) = env.get_string(&pin) else {
        return std::ptr::null_mut();
    };
    let pin_str: String = pin_str.into();
    let verified = pin_str == "__verified__";
    let attempt = rt.verify_pin(&pin_str, has_pin != 0, now_ms(), |_| verified);
    let json = match attempt {
        PinAttempt::Unlocked | PinAttempt::NoPinConfigured => {
            r#"{"result":"unlocked"}"#.to_string()
        }
        PinAttempt::Wrong { pause_ms } => {
            format!(r#"{{"result":"wrong","pause_ms":{pause_ms}}}"#)
        }
        PinAttempt::Wait { remaining_ms } => {
            format!(r#"{{"result":"wait","remaining_ms":{remaining_ms}}}"#)
        }
        PinAttempt::Disarmed => r#"{"result":"error"}"#.to_string(),
    };
    to_jstring(env, json)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_setRecordingState(
    _env: JNIEnv,
    _class: JClass,
    active: jboolean,
    started_at_ms: jlong,
) {
    if let Some(cell) = runtime().get() {
        if let Ok(mut rt) = cell.lock() {
            rt.recording_started_at_ms = if active != 0 {
                Some(started_at_ms)
            } else {
                None
            };
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_requestArm(
    _env: JNIEnv,
    _class: JClass,
    exit_delay_secs: jint,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let delay = exit_delay_secs.max(0) as u32;
    if rt.request_arm(now_ms(), delay).is_ok() {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_armNow(
    _env: JNIEnv,
    _class: JClass,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    if rt.arm_now(now_ms()).is_ok() { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_cancelArm(
    _env: JNIEnv,
    _class: JClass,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    if rt.cancel_arm().is_ok() { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_verifyPinAndDisarm(
    mut env: JNIEnv,
    _class: JClass,
    pin: JString,
    has_pin: jboolean,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return std::ptr::null_mut();
    };
    let Ok(mut rt) = cell.lock() else {
        return std::ptr::null_mut();
    };
    let Ok(pin_str) = env.get_string(&pin) else {
        return std::ptr::null_mut();
    };
    let pin_str: String = pin_str.into();
    // В Android-мосте хеш уже сверяется в SecretStore до вызова; сюда приходит результат проверки.
    let verified = pin_str == "__verified__";
    let attempt = rt.verify_pin_and_disarm(&pin_str, has_pin != 0, now_ms(), |_| verified);
    let json = match attempt {
        Ok(PinAttempt::Disarmed | PinAttempt::NoPinConfigured) => {
            r#"{"result":"disarmed"}"#.to_string()
        }
        Ok(PinAttempt::Wrong { pause_ms }) => {
            format!(r#"{{"result":"wrong","pause_ms":{pause_ms}}}"#)
        }
        Ok(PinAttempt::Wait { remaining_ms }) => {
            format!(r#"{{"result":"wait","remaining_ms":{remaining_ms}}}"#)
        }
        Err(_) | Ok(PinAttempt::Unlocked) => r#"{"result":"error"}"#.to_string(),
    };
    to_jstring(env, json)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_markFalseAlarm(
    mut env: JNIEnv,
    _class: JClass,
    alert_id: JString,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return std::ptr::null_mut();
    };
    let Ok(mut rt) = cell.lock() else {
        return std::ptr::null_mut();
    };
    let Ok(id) = env.get_string(&alert_id) else {
        return std::ptr::null_mut();
    };
    let id: String = id.into();
    let json = match rt.mark_false_alarm(&id, now_ms()) {
        Ok(t) => format!(
            r#"{{"ok":true,"hour":{},"old_ratio":{:.4},"new_ratio":{:.4},"reached_cap":{}}}"#,
            t.hour, t.old_ratio, t.new_ratio, t.reached_cap
        ),
        Err(e) => format!(r#"{{"ok":false,"error":"{e}"}}"#),
    };
    to_jstring(env, json)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_markAllFalseAlarms(
    _env: JNIEnv,
    _class: JClass,
) -> jint {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    rt.mark_all_false_alarms(now_ms()) as jint
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_undoFalseAlarm(
    mut env: JNIEnv,
    _class: JClass,
    alert_id: JString,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let Ok(id) = env.get_string(&alert_id) else {
        return 0;
    };
    let id: String = id.into();
    if rt.undo_false_alarm(&id).is_ok() {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_confirmAlert(
    mut env: JNIEnv,
    _class: JClass,
    alert_id: JString,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let Ok(id) = env.get_string(&alert_id) else {
        return 0;
    };
    let id: String = id.into();
    if rt.confirm_alert(&id).is_ok() { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_setSensitivity(
    _env: JNIEnv,
    _class: JClass,
    percent: jint,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let mut next = rt.settings.clone();
    next.sensitivity = percent.clamp(0, 100) as u8;
    if rt.update_settings(next).is_ok() {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_setMaskedCells(
    mut env: JNIEnv,
    _class: JClass,
    mask_csv: JString,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return std::ptr::null_mut();
    };
    let Ok(mut rt) = cell.lock() else {
        return std::ptr::null_mut();
    };
    let Ok(raw) = env.get_string(&mask_csv) else {
        return std::ptr::null_mut();
    };
    let raw: String = raw.into();
    let values: Vec<u64> = raw
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    if values.len() != 3 {
        return to_jstring(
            env,
            r#"{"ok":false,"error":"Неверная маска зон"}"#.to_string(),
        );
    }
    let mut next = rt.settings.clone();
    next.masked_cells = [values[0], values[1], values[2]];
    let json = match rt.update_settings(next) {
        Ok((_, warn)) => format!(r#"{{"ok":true,"warn":{warn}}}"#),
        Err(e) => format!(r#"{{"ok":false,"error":"{e}"}}"#),
    };
    to_jstring(env, json)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_processGrayFrame(
    env: JNIEnv,
    _class: JClass,
    data: JByteArray,
    width: jint,
    height: jint,
    local_hour: jint,
) -> jint {
    if width <= 0 || height <= 0 {
        return -1;
    }
    let Ok(len) = env.get_array_length(&data) else {
        return -1;
    };
    if len < width * height {
        return -1;
    }
    let mut pixels = vec![0u8; len as usize];
    let mut signed = vec![0i8; len as usize];
    if env.get_byte_array_region(&data, 0, &mut signed).is_err() {
        return -1;
    }
    for (dst, src) in pixels.iter_mut().zip(signed.into_iter()) {
        *dst = src as u8;
    }

    let now = now_ms();
    let hour = local_hour.clamp(0, 23) as u8;

    if let Some(cell) = runtime().get() {
        if let Ok(mut rt) = cell.lock() {
            let before = rt.alerts.len();
            let alert = rt.process_frame(&pixels, width as usize, height as usize, hour, now);
            if let Ok(mut st) = state().lock() {
                st.frames_processed += 1;
                st.last_frame_at_ms = now;
                st.motion_active = alert.is_some();
                st.last_changed_ratio = rt.grid.last_changed_ratio();
                st.last_mean_luma = rt.grid.last_mean_luma();
                st.last_changed_map = changed_map_string(rt.grid.last_changed_cells());
            }
            return match alert {
                Some(a) if rt.alerts.len() > before => {
                    // Сохраняем id новой тревоги, чтобы прослойка привязала снимок и ролик.
                    let mut st = state().lock().ok();
                    if let Some(s) = st.as_mut() {
                        s.last_changed_map = changed_map_string(a.changed_cells);
                    }
                    drop(st);
                    LAST_ALERT_ID.with(|slot| *slot.borrow_mut() = Some(a.id));
                    2
                }
                Some(_) => 1,
                None => 0,
            };
        }
    }

    let Ok(mut guard) = state().lock() else {
        return -1;
    };
    let Some(result) = guard
        .grid
        .process_frame(&pixels, width as usize, height as usize)
    else {
        return -1;
    };
    guard.frames_processed += 1;
    guard.last_frame_at_ms = now;
    guard.motion_active = result.is_motion;
    guard.last_changed_ratio = result.changed_ratio;
    guard.last_mean_luma = result.mean_luma;
    guard.last_changed_map = changed_map_string(result.changed_cells);
    if result.is_motion { 1 } else { 0 }
}

thread_local! {
    static LAST_ALERT_ID: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_takeLastAlertId(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    let id = LAST_ALERT_ID.with(|slot| slot.borrow_mut().take());
    match id {
        Some(value) => to_jstring(env, value),
        None => std::ptr::null_mut(),
    }
}

/// Отправка тревоги со снимком владельцу в Telegram (вызывается фоновой службой при новом событии).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_sendTelegramAlert(
    mut env: JNIEnv,
    _class: JClass,
    token: JString,
    owner_chat_id: jlong,
    alert_id: JString,
    caption: JString,
    jpeg_path: JString,
) -> jboolean {
    if owner_chat_id == 0 {
        return 0;
    }
    let token: String = match env.get_string(&token) {
        Ok(s) => s.into(),
        Err(_) => return 0,
    };
    let alert_id: String = match env.get_string(&alert_id) {
        Ok(s) => s.into(),
        Err(_) => return 0,
    };
    let caption: String = match env.get_string(&caption) {
        Ok(s) => s.into(),
        Err(_) => return 0,
    };
    let jpeg_path: String = match env.get_string(&jpeg_path) {
        Ok(s) => s.into(),
        Err(_) => return 0,
    };
    let Ok(jpeg) = std::fs::read(jpeg_path) else {
        return 0;
    };
    let transport = make_telegram_transport(token);
    let mut bot = BotEngine::new(
        transport,
        BotConfig {
            place: caption.clone(),
            ..BotConfig::default()
        },
        owner_chat_id,
    );
    if bot.send_alert(&alert_id, &caption, jpeg, now_ms()).is_ok() {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_sendTelegramMessage(
    mut env: JNIEnv,
    _class: JClass,
    token: JString,
    chat_id: jlong,
    text: JString,
) -> jboolean {
    let Ok(token) = env.get_string(&token) else {
        return 0;
    };
    let Ok(text) = env.get_string(&text) else {
        return 0;
    };
    let token: String = token.into();
    let text: String = text.into();
    let res = make_telegram_transport(token).call(
        "sendMessage",
        &serde_json::json!({"chat_id": chat_id, "text": text}),
    );
    if res.is_ok() { 1 } else { 0 }
}

/// Предполётная проверка доступности Telegram: различает отозванный ключ, блокировку бота и обрыв сети.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_pingTelegram(
    mut env: JNIEnv,
    _class: JClass,
    token: JString,
) -> jstring {
    let Ok(token) = env.get_string(&token) else {
        return to_jstring(env, r#"{"ok":false,"code":"TG-03"}"#.to_string());
    };
    let token: String = token.into();
    match make_telegram_transport(token).ping() {
        Ok(username) => {
            let name = username.replace('"', "");
            to_jstring(env, format!(r#"{{"ok":true,"username":"{name}"}}"#))
        }
        Err(crate::telegram::TelegramError::Fatal { status, .. }) => {
            let code = if status == 403 { "TG-02" } else { "TG-03" };
            to_jstring(
                env,
                format!(r#"{{"ok":false,"kind":"fatal","code":"{code}","status":{status}}}"#),
            )
        }
        Err(_) => to_jstring(
            env,
            r#"{"ok":false,"kind":"retryable","code":"NET-02"}"#.to_string(),
        ),
    }
}

/// Опрос `getUpdates` в фоне: первый `/start` становится владельцем, кнопки тревог применяются к ядру.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_pollTelegram(
    mut env: JNIEnv,
    _class: JClass,
    token: JString,
    owner_chat_id: jlong,
    offset: jlong,
) -> jstring {
    let token: String = match env.get_string(&token) {
        Ok(s) => s.into(),
        Err(_) => return std::ptr::null_mut(),
    };
    let transport = make_telegram_transport(token.clone());
    let updates = match transport.get_updates(offset) {
        Ok(u) => u,
        Err(e) => {
            let msg = format!("{e:?}").replace('"', "'");
            return to_jstring(env, format!(r#"{{"ok":false,"error":"{msg}"}}"#));
        }
    };
    let mut next_offset = offset;
    let mut new_owner = owner_chat_id;
    let mut start_chat = None;

    for u in &updates {
        next_offset = next_offset.max(u.update_id + 1);
        if new_owner == 0 {
            if let Some(msg) = &u.message {
                if msg.chat.kind == "private" && msg.text.trim() == "/start" {
                    new_owner = msg.chat.id;
                    start_chat = Some(msg.chat.id);
                }
            }
        }
    }

    let Some(cell) = runtime().get() else {
        return to_jstring(env, r#"{"ok":true}"#.to_string());
    };
    let mut actions_json = Vec::new();
    if new_owner != 0 {
        // Короткая блокировка только для чтения места и активных тревог.
        let (place, active_alerts) = if let Ok(rt) = cell.lock() {
            (
                rt.settings.place_name.clone(),
                rt.alerts
                    .iter()
                    .filter(|a| matches!(a.status, AlertStatus::Active | AlertStatus::Confirmed))
                    .map(|a| (a.id.clone(), a.started_at_ms))
                    .collect::<Vec<_>>(),
            )
        } else {
            return to_jstring(env, r#"{"ok":true}"#.to_string());
        };

        let mut bot = BotEngine::new(
            transport,
            BotConfig {
                place: place.clone(),
                ..BotConfig::default()
            },
            new_owner,
        );
        for (id, started) in &active_alerts {
            let _ = bot.track_alert(id, &place, *started);
        }

        // Сеть и обработка команд — без блокировки ядра, чтобы не замораживать главный поток Android.
        let actions = bot.handle_updates(&updates, now_ms());

        // Короткая блокировка для применения решений и сбора путей к файлам.
        if let Ok(mut rt) = cell.lock() {
            for action in &actions {
                match action {
                    crate::telegram::BotAction::StartEmergencyRecording { alert_id } => {
                        let _ = rt.confirm_alert(alert_id);
                    }
                    crate::telegram::BotAction::EditAlertButtons {
                        alert_id, status, ..
                    } => {
                        if matches!(status, crate::telegram::EventStatus::FalseAlarm) {
                            let _ = rt.mark_false_alarm(alert_id, now_ms());
                        }
                    }
                    _ => {}
                }
            }
        }

        // Ответы в Telegram и чтение/отправка файлов — снова без блокировки.
        for action in actions {
            match action {
                crate::telegram::BotAction::StartEmergencyRecording { alert_id } => {
                    actions_json.push(format!(r#"{{"emergency":"{alert_id}"}}"#));
                }
                crate::telegram::BotAction::EditAlertButtons { .. } => {}
                crate::telegram::BotAction::SendPhoto { .. } => {
                    // Фото уже отправлено внутри send_alert; ветка нужна для исчерпывающего match.
                }
                crate::telegram::BotAction::AnswerCallback { callback_id, text } => {
                    let _ = bot.transport().call(
                        "answerCallbackQuery",
                        &serde_json::json!({"callback_query_id": callback_id, "text": text}),
                    );
                }
                crate::telegram::BotAction::SendMessage { chat_id, text, .. } => {
                    let _ = bot.transport().call(
                        "sendMessage",
                        &serde_json::json!({"chat_id": chat_id, "text": text}),
                    );
                }
                crate::telegram::BotAction::SendClip { chat_id, alert_id } => {
                    let videos = cell
                        .lock()
                        .ok()
                        .and_then(|rt| {
                            rt.alerts
                                .iter()
                                .find(|a| a.id == alert_id)
                                .map(|a| a.videos.clone())
                        })
                        .unwrap_or_default();
                    let mut sent_any = false;
                    for (idx, path) in videos.iter().enumerate() {
                        if let Ok(bytes) = std::fs::read(path) {
                            let caption =
                                format!("Ролик события · часть {} из {}", idx + 1, videos.len());
                            if bot
                                .transport()
                                .send_video(chat_id, &caption, &bytes)
                                .is_ok()
                            {
                                sent_any = true;
                            }
                        }
                    }
                    if !sent_any {
                        let _ = bot.transport().call(
                            "sendMessage",
                            &serde_json::json!({"chat_id": chat_id, "text": "Ролик ещё дописывается, удалён по кругу или не сохранился. Снимок события доступен в журнале."}),
                        );
                    }
                }
                crate::telegram::BotAction::OpenLive { chat_id, alert_id } => {
                    // Живой туннель не поднят — честно откатываемся на последний ролик/снимок без тупика (ТЗ, п. 5.5).
                    let fallback = cell.lock().ok().and_then(|rt| {
                        rt.alerts
                            .iter()
                            .find(|a| a.id == alert_id)
                            .and_then(|a| a.snapshot.clone().or_else(|| a.videos.last().cloned()))
                    });
                    if let Some(path) = fallback {
                        if let Ok(bytes) = std::fs::read(&path) {
                            if path.ends_with(".mp4") {
                                let _ = bot.transport().send_video(
                                    chat_id,
                                    "Живой просмотр недоступен — последний ролик с камеры:",
                                    &bytes,
                                );
                            } else {
                                let _ = bot.transport().send_photo(
                                    chat_id,
                                    "Живой просмотр недоступен — последний снимок с камеры:",
                                    &bytes,
                                    &serde_json::json!({"inline_keyboard": []}),
                                );
                            }
                        }
                    } else {
                        let _ = bot.transport().call(
                            "sendMessage",
                            &serde_json::json!({"chat_id": chat_id, "text": "Живой туннель пока не поднят, а свежих записей ещё нет. Локальная запись продолжает работать."}),
                        );
                    }
                }
            }
        }
    }

    if let Some(chat_id) = start_chat {
        let welcome = "nokcam подключён. Теперь тревоги с этой камеры будут приходить сюда.";
        let _ = make_telegram_transport(token).call(
            "sendMessage",
            &serde_json::json!({"chat_id": chat_id, "text": welcome}),
        );
    }

    to_jstring(
        env,
        format!(
            r#"{{"ok":true,"owner_chat_id":{new_owner},"next_offset":{next_offset},"actions":[{}]}}"#,
            actions_json.join(",")
        ),
    )
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_updateSettingsJson(
    mut env: JNIEnv,
    _class: JClass,
    json: JString,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return std::ptr::null_mut();
    };
    let Ok(mut rt) = cell.lock() else {
        return std::ptr::null_mut();
    };
    let Ok(raw) = env.get_string(&json) else {
        return std::ptr::null_mut();
    };
    let raw: String = raw.into();
    let mut next = rt.settings.clone();
    if let Err(e) = json_patch_settings(&mut next, &raw) {
        return to_jstring(env, format!(r#"{{"ok":false,"error":"{e}"}}"#));
    }
    let json = match rt.update_settings(next) {
        Ok((reasons, warn)) => {
            format!(r#"{{"ok":true,"warn":{warn},"restart":{}}}"#, reasons.len())
        }
        Err(e) => format!(r#"{{"ok":false,"error":"{e}"}}"#),
    };
    to_jstring(env, json)
}

fn json_patch_settings(
    settings: &mut crate::settings::DeviceSettings,
    patch: &str,
) -> Result<(), String> {
    let v: serde_json::Value = serde_json::from_str(patch).map_err(|e| e.to_string())?;
    let obj = v.as_object().ok_or("Ожидался JSON-объект")?;
    macro_rules! set_field {
        ($key:literal, $field:ident) => {
            if let Some(val) = obj.get($key) {
                settings.$field =
                    serde_json::from_value(val.clone()).map_err(|e| format!("{}: {e}", $key))?;
            }
        };
    }
    set_field!("place_name", place_name);
    set_field!("place_outside", place_outside);
    set_field!("sensitivity", sensitivity);
    set_field!("large_only", large_only);
    set_field!("night_enabled", night_enabled);
    set_field!("night_schedule", night_schedule);
    set_field!("night_config", night_config);
    set_field!("night_hearing", night_hearing);
    set_field!("flash_in_dark", flash_in_dark);
    set_field!("camera_id", camera_id);
    set_field!("masked_cells", masked_cells);
    set_field!("record_audio", record_audio);
    set_field!("siren_default_secs", siren_default_secs);
    set_field!("siren_auto", siren_auto);
    set_field!("quota_mb", quota_mb);
    set_field!("power_saving", power_saving);
    set_field!("stealth_mode", stealth_mode);
    set_field!("language", language);
    set_field!("heartbeat_enabled", heartbeat_enabled);
    set_field!("exit_delay_secs", exit_delay_secs);
    set_field!("event_clip_secs", event_clip_secs);
    Ok(())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_processSoundLevel(
    _env: JNIEnv,
    _class: JClass,
    level_db: jni::sys::jfloat,
    local_hour: jint,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let hour = local_hour.clamp(0, 23) as u8;
    if rt.process_sound_level(level_db, hour, now_ms()) {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_storageInfoJson(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return std::ptr::null_mut();
    };
    let Ok(rt) = cell.lock() else {
        return std::ptr::null_mut();
    };
    let used = rt.storage().used_bytes().unwrap_or(0);
    let unfinished = rt.storage().find_unfinished().map(|v| v.len()).unwrap_or(0);
    let json = format!(
        r#"{{"ok":true,"used_bytes":{used},"quota_mb":{},"unfinished":{unfinished}}}"#,
        rt.settings.quota_mb
    );
    to_jstring(env, json)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_markSnapshot(
    mut env: JNIEnv,
    _class: JClass,
    alert_id: JString,
    path: JString,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let Ok(id) = env.get_string(&alert_id) else {
        return 0;
    };
    let Ok(p) = env.get_string(&path) else {
        return 0;
    };
    let id: String = id.into();
    let p: String = p.into();
    if rt.attach_snapshot(&id, p).is_ok() {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_markVideo(
    mut env: JNIEnv,
    _class: JClass,
    alert_id: JString,
    path: JString,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let Ok(id) = env.get_string(&alert_id) else {
        return 0;
    };
    let Ok(p) = env.get_string(&path) else {
        return 0;
    };
    let id: String = id.into();
    let p: String = p.into();
    if rt.attach_video(&id, p).is_ok() {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_statusJson(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    let payload = match state().lock() {
        Ok(guard) => StatusJson {
            version: crate::version(),
            abi: crate::nokcam_core_abi_version(),
            frames_processed: guard.frames_processed,
            last_frame_at_ms: guard.last_frame_at_ms,
            motion_active: guard.motion_active,
            changed_ratio: guard.last_changed_ratio,
            mean_luma: guard.last_mean_luma,
            changed_map: guard.last_changed_map.clone(),
        },
        Err(_) => StatusJson {
            version: crate::version(),
            abi: crate::nokcam_core_abi_version(),
            frames_processed: 0,
            last_frame_at_ms: 0,
            motion_active: false,
            changed_ratio: 0.0,
            mean_luma: 0.0,
            changed_map: "0".repeat(144),
        },
    };
    let Ok(json) = serde_json::to_string(&payload) else {
        return std::ptr::null_mut();
    };
    to_jstring(env, json)
}
