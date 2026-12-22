//! JNI bridge between the Android platform layer (Kotlin) and the core.
//! Compiled only for Android; desktop builds do not include it.

use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use jni::JNIEnv;
use jni::objects::{JByteArray, JClass, JObject, JString};
use jni::sys::{jboolean, jint, jlong, jstring};
use serde::Serialize;

use crate::devices::NodeHealth;
use crate::motion::{MotionConfig, MotionGrid};
use crate::power;
use crate::runtime::{AlertStatus, CoreRuntime, GuardMode, PinAttempt};
use crate::sites::{OwnerProfile, SiteNetworkHint, UnassignedDevice};
use crate::tamper::TamperProfile;
use crate::telegram::{BotConfig, BotEngine, HttpTransport, Transport};

/// IPv4 address of api.telegram.org resolved via the Android system resolver (updated on network changes).
static TELEGRAM_IPS: std::sync::RwLock<Vec<std::net::IpAddr>> = std::sync::RwLock::new(Vec::new());

/// Until when the camera accepts incoming P2P from a new key of the head unit (B14).
/// The HTTP layer still requires shared_secret and a matching system_id.
static HUB_RECOVERY_UNTIL_MS: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_allowHubRecoveryWindow(
    _env: JNIEnv,
    _class: JClass,
    duration_ms: jlong,
) {
    HUB_RECOVERY_UNTIL_MS.store(
        now_ms() + duration_ms.max(0),
        std::sync::atomic::Ordering::Relaxed,
    );
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_evaluateLowBatterySleep(
    _env: JNIEnv,
    _class: JClass,
    has_battery: jboolean,
    level_pct: jint,
    plugged: jboolean,
    insufficient: jboolean,
    sleeping: jboolean,
) -> jboolean {
    let level = level_pct.clamp(0, 100) as u8;
    jboolean::from(power::evaluate_low_battery_sleep(
        has_battery != 0,
        level,
        plugged != 0,
        insufficient != 0,
        sleeping != 0,
    ))
}

/// Serializes engine outputs for the Kotlin side: pushes carry tier/text/quiet_reduced,
/// journals carry key/note (the Kotlin side writes those to DiagLog).
fn notify_outs_json(outs: Vec<crate::notify::NotifyOut>) -> String {
    let arr: Vec<serde_json::Value> = outs
        .into_iter()
        .map(|o| match o {
            crate::notify::NotifyOut::Push {
                tier,
                key,
                text,
                quiet_reduced,
            } => serde_json::json!({
                "type": "push",
                "tier": tier.as_str(),
                "key": key,
                "text": text,
                "quiet_reduced": quiet_reduced,
            }),
            crate::notify::NotifyOut::Journal { key, note } => serde_json::json!({
                "type": "journal",
                "key": key,
                "note": note,
            }),
        })
        .collect();
    serde_json::json!({"ok": true, "outs": arr}).to_string()
}

/// Feeds one check result into the anti-noise engine and returns the decisions as JSON.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_notifyEvaluate(
    mut env: JNIEnv,
    _class: JClass,
    key: JString,
    group: JString,
    ok: jboolean,
    label: JString,
) -> jstring {
    let mut to_string =
        |s: &JString| -> Option<String> { env.get_string(s).ok().map(|v| v.into()) };
    let (Some(key), Some(group), Some(label)) =
        (to_string(&key), to_string(&group), to_string(&label))
    else {
        return to_jstring(env, r#"{"ok":false}"#.to_string());
    };
    let Some(cell) = runtime().get() else {
        return to_jstring(env, r#"{"ok":false}"#.to_string());
    };
    let Ok(mut rt) = cell.lock() else {
        return to_jstring(env, r#"{"ok":false}"#.to_string());
    };
    let group = if group == "server" {
        crate::notify::CheckGroup::Server
    } else {
        crate::notify::CheckGroup::Device
    };
    let outs = rt.notify.evaluate(&key, group, ok != 0, now_ms(), &label);
    to_jstring(env, notify_outs_json(outs))
}

/// Sets or clears the owner "never auto-arm" flag on a peer device (excluded from mass arming).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_setPeerNeverAutoArm(
    mut env: JNIEnv,
    _class: JClass,
    device_id: JString,
    value: jboolean,
) -> jboolean {
    let Ok(raw) = env.get_string(&device_id) else {
        return jboolean::from(false);
    };
    let id: String = raw.into();
    let Some(cell) = runtime().get() else {
        return jboolean::from(false);
    };
    let Ok(mut rt) = cell.lock() else {
        return jboolean::from(false);
    };
    let changed = rt.devices.set_never_auto_arm(&id, value != 0);
    if changed {
        let _ = rt.persist();
    }
    jboolean::from(changed)
}

/// Classifies an immediate event (T1-T4) through the engine and returns decisions as JSON.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_notifyEvent(
    mut env: JNIEnv,
    _class: JClass,
    tier: jint,
    key: JString,
    text: JString,
) -> jstring {
    let mut to_string =
        |s: &JString| -> Option<String> { env.get_string(s).ok().map(|v| v.into()) };
    let (Some(key), Some(text)) = (to_string(&key), to_string(&text)) else {
        return to_jstring(env, r#"{"ok":false}"#.to_string());
    };
    let Some(cell) = runtime().get() else {
        return to_jstring(env, r#"{"ok":false}"#.to_string());
    };
    let Ok(mut rt) = cell.lock() else {
        return to_jstring(env, r#"{"ok":false}"#.to_string());
    };
    let tier = match tier.clamp(1, 4) {
        1 => crate::notify::Tier::T1,
        2 => crate::notify::Tier::T2,
        3 => crate::notify::Tier::T3,
        _ => crate::notify::Tier::T4,
    };
    let outs = rt.notify.event(tier, &key, &text, now_ms());
    to_jstring(env, notify_outs_json(outs))
}

fn make_telegram_transport(token: String) -> HttpTransport {
    let ips = TELEGRAM_IPS.read().map(|g| g.clone()).unwrap_or_default();
    HttpTransport::with_api_root_and_ips("https://api.telegram.org", token, ips)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_configureTelegramMenu(
    mut env: JNIEnv,
    _class: JClass,
    token: JString,
) -> jstring {
    let Ok(raw) = env.get_string(&token) else {
        return to_jstring(env, r#"{"ok":false}"#.to_string());
    };
    let transport = make_telegram_transport(raw.into());
    match transport.configure_menu() {
        Ok(()) => to_jstring(env, r#"{"ok":true}"#.to_string()),
        Err(e) => {
            let msg = format!("{e:?}").replace('"', "'");
            to_jstring(env, format!(r#"{{"ok":false,"error":"{msg}"}}"#))
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_editTelegramGuardPanel(
    mut env: JNIEnv,
    _class: JClass,
    token: JString,
    chat_id: jlong,
    message_id: jlong,
) -> jstring {
    let Ok(raw) = env.get_string(&token) else {
        return to_jstring(env, r#"{"ok":false}"#.to_string());
    };
    let Some(cell) = runtime().get() else {
        return to_jstring(env, r#"{"ok":false}"#.to_string());
    };
    let transport = make_telegram_transport(raw.into());
    let Ok(rt) = cell.lock() else {
        return to_jstring(env, r#"{"ok":false}"#.to_string());
    };
    let (text, markup) = build_guard_panel(&rt, crate::telegram::Role::Full);
    match transport.call(
        "editMessageText",
        &serde_json::json!({
            "chat_id": chat_id,
            "message_id": message_id,
            "text": text,
            "reply_markup": markup,
        }),
    ) {
        Ok(_) => to_jstring(env, r#"{"ok":true}"#.to_string()),
        Err(e) => {
            let msg = format!("{e:?}").replace('"', "'");
            to_jstring(env, format!(r#"{{"ok":false,"error":"{msg}"}}"#))
        }
    }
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
            last_mean_luma: -1.0,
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
    /// 144-character string of '0'/'1' — which cells of the 16×9 grid changed.
    changed_map: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_rejection: Option<String>,
    last_residual_ratio: f32,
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
    devices: &'a [crate::devices::PeerDevice],
    disarmed_zones: &'a [String],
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
        AlertStatus::Expired => "expired",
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

fn bot_cell() -> &'static Mutex<Option<BotEngine<HttpTransport>>> {
    static BOT: OnceLock<Mutex<Option<BotEngine<HttpTransport>>>> = OnceLock::new();
    BOT.get_or_init(|| Mutex::new(None))
}

fn bot_state_path() -> &'static Mutex<Option<std::path::PathBuf>> {
    static PATH: OnceLock<Mutex<Option<std::path::PathBuf>>> = OnceLock::new();
    PATH.get_or_init(|| Mutex::new(None))
}

fn power_json() -> &'static std::sync::RwLock<String> {
    static PWR: OnceLock<std::sync::RwLock<String>> = OnceLock::new();
    PWR.get_or_init(|| std::sync::RwLock::new("{}".to_string()))
}

fn update_json() -> &'static std::sync::RwLock<String> {
    static UPD: OnceLock<std::sync::RwLock<String>> = OnceLock::new();
    UPD.get_or_init(|| std::sync::RwLock::new("{}".to_string()))
}

fn core_root() -> &'static std::sync::RwLock<Option<std::path::PathBuf>> {
    static ROOT: OnceLock<std::sync::RwLock<Option<std::path::PathBuf>>> = OnceLock::new();
    ROOT.get_or_init(|| std::sync::RwLock::new(None))
}

fn p2p_hub_cell() -> &'static Mutex<Option<crate::p2p::P2pNode>> {
    static P2P_HUB: OnceLock<Mutex<Option<crate::p2p::P2pNode>>> = OnceLock::new();
    P2P_HUB.get_or_init(|| Mutex::new(None))
}

fn p2p_client_cell() -> &'static Mutex<Option<crate::p2p::P2pNode>> {
    static P2P_CLIENT: OnceLock<Mutex<Option<crate::p2p::P2pNode>>> = OnceLock::new();
    P2P_CLIENT.get_or_init(|| Mutex::new(None))
}

fn p2p_client_target() -> &'static std::sync::RwLock<String> {
    static TARGET: OnceLock<std::sync::RwLock<String>> = OnceLock::new();
    TARGET.get_or_init(|| std::sync::RwLock::new(String::new()))
}

fn p2p_relay_options() -> &'static std::sync::RwLock<crate::p2p::P2pRelayOptions> {
    static RELAY: OnceLock<std::sync::RwLock<crate::p2p::P2pRelayOptions>> = OnceLock::new();
    RELAY.get_or_init(|| std::sync::RwLock::new(crate::p2p::P2pRelayOptions::default()))
}

fn current_relay_options() -> crate::p2p::P2pRelayOptions {
    p2p_relay_options()
        .read()
        .map(|g| g.clone())
        .unwrap_or_default()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_configureP2pRelay(
    mut env: JNIEnv,
    _class: JClass,
    relay_url: JString,
    relay_token: JString,
) -> jboolean {
    let mut clean = |s: &JString| -> Option<String> {
        env.get_string(s)
            .ok()
            .map(String::from)
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    };
    let opts = crate::p2p::P2pRelayOptions {
        relay_url: clean(&relay_url),
        relay_token: clean(&relay_token),
    };
    let Ok(mut guard) = p2p_relay_options().write() else {
        return 0;
    };
    if *guard == opts {
        return 1;
    }
    *guard = opts;
    2
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_exportArchiveBatch(
    env: JNIEnv,
    _class: JClass,
    limit: jint,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return to_jstring(env, "[]".into());
    };
    let Ok(rt) = cell.lock() else {
        return to_jstring(env, "[]".into());
    };
    let entries = rt
        .journal()
        .recent(limit.clamp(1, 100) as usize)
        .unwrap_or_default();
    let batch: Vec<crate::archive::ArchiveEntry> = entries
        .into_iter()
        .map(|e| {
            let mut thumb_b64 = String::new();
            if let Some(path) = e.snapshot.as_deref().filter(|p| !p.is_empty()) {
                if let Ok(meta) = std::fs::metadata(path)
                    && meta.len() > 0
                    && meta.len() <= 64 * 1024
                    && let Ok(bytes) = std::fs::read(path)
                {
                    use base64::Engine;
                    thumb_b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
                }
            }
            crate::archive::ArchiveEntry {
                event_id: e.event_id,
                device_id: "local".into(),
                ts_ms: e.timestamp_ms,
                kind: e.kind,
                place: e.place,
                reason: e.reason,
                thumb_b64,
            }
        })
        .collect();
    to_jstring(
        env,
        serde_json::to_string(&batch).unwrap_or_else(|_| "[]".into()),
    )
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_checkUpdateJson(
    mut env: JNIEnv,
    _class: JClass,
    github_json: JString,
) -> jstring {
    let Ok(raw) = env.get_string(&github_json) else {
        return std::ptr::null_mut();
    };
    let raw: String = raw.into();
    let result = match crate::update::parse_latest_release(&raw, crate::version()) {
        Ok(crate::update::UpdateCheck::UpToDate) => r#"{"available":false}"#.to_string(),
        Ok(crate::update::UpdateCheck::Available(info)) => {
            let notes: String = info.notes.chars().take(300).collect();
            serde_json::json!({
                "available": true,
                "version": info.version,
                "url": info.apk_url,
                "notes": notes,
            })
            .to_string()
        }
        Err(_) => r#"{"available":false}"#.to_string(),
    };
    if let Ok(mut slot) = update_json().write() {
        *slot = result.clone();
    }
    to_jstring(env, result)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_getAvailableUpdate(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    let val = update_json()
        .read()
        .map(|s| s.clone())
        .unwrap_or_else(|_| "{}".into());
    to_jstring(env, val)
}

/// Single bot instance per process: users, invites, and message IDs survive polling cycles and restarts.
fn with_bot<R>(
    transport: HttpTransport,
    place: &str,
    owner_chat_id: i64,
    f: impl FnOnce(&mut BotEngine<HttpTransport>) -> R,
) -> R {
    let mut slot = bot_cell().lock().unwrap_or_else(|e| e.into_inner());
    if slot.is_none() {
        let restored = bot_state_path()
            .lock()
            .ok()
            .and_then(|p| p.clone())
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|raw| serde_json::from_str::<crate::telegram::BotSnapshot>(&raw).ok())
            .filter(|snap| snap.owner_chat_id == owner_chat_id);
        *slot = Some(match restored {
            Some(snap) => BotEngine::from_snapshot(
                transport.clone(),
                BotConfig {
                    place: place.to_string(),
                    ..BotConfig::default()
                },
                snap,
            ),
            None => BotEngine::new(
                transport.clone(),
                BotConfig {
                    place: place.to_string(),
                    ..BotConfig::default()
                },
                owner_chat_id,
            ),
        });
    }
    let bot = slot.as_mut().expect("бот инициализирован");
    bot.set_transport(transport);
    let result = f(bot);
    if let Ok(path_guard) = bot_state_path().lock() {
        if let Some(path) = path_guard.as_ref() {
            if let Ok(json) = serde_json::to_string(&bot.snapshot()) {
                let tmp = path.with_extension("json.tmp");
                if std::fs::write(&tmp, json).is_ok() {
                    let _ = std::fs::rename(&tmp, path);
                }
            }
        }
    }
    result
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
    if let Ok(mut slot) = core_root().write() {
        *slot = Some(std::path::PathBuf::from(&path_str));
    }
    if let Ok(mut slot) = bot_state_path().lock() {
        *slot = Some(std::path::PathBuf::from(&path_str).join("bot_state.json"));
    }
    let Ok(rt) = CoreRuntime::open(&path_str) else {
        return 0;
    };
    if runtime().set(Mutex::new(rt)).is_err() {
        // Re-initialization within the same process — reload state from disk.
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
    // Background state polling finishes the 60 s countdown even if there is no motion in the frame.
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
        devices: &rt.devices.devices,
        disarmed_zones: &rt.disarmed_zones,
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
    // In the Android bridge the hash is already verified in SecretStore before the call; the result is passed here.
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
    for (dst, src) in pixels.iter_mut().zip(signed) {
        *dst = src as u8;
    }

    let now = now_ms();
    let hour = local_hour.clamp(0, 23) as u8;

    if let Some(cell) = runtime().get() {
        if let Ok(mut rt) = cell.lock() {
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
                Some(a) => {
                    // A brand-new alert is always pushed last, but the 100-entry cap in
                    // process_frame/record_event evicts the oldest entry on push, so
                    // alerts.len() does NOT grow once the vec is full. Detect "new" by
                    // identity + start time instead: the merge path returns an existing
                    // alert whose started_at_ms is far in the past. Without this, a
                    // saturated hub reports new alerts as "motion continues" and the app
                    // silently skips the snapshot/notification pipeline (seen on POCO F3).
                    let is_new = rt.alerts.last().is_some_and(|last| {
                        last.id == a.id && now.saturating_sub(a.started_at_ms) < 1_500
                    });
                    if is_new {
                        // Save the new alert ID so the platform layer can attach the snapshot and video.
                        let mut st = state().lock().ok();
                        if let Some(s) = st.as_mut() {
                            s.last_changed_map = changed_map_string(a.changed_cells);
                        }
                        drop(st);
                        LAST_ALERT_ID.with(|slot| *slot.borrow_mut() = Some(a.id));
                        2
                    } else {
                        1
                    }
                }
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

/// Sends an alert with a snapshot to the owner in Telegram (called by the background service on a new event).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_createPairingOffer(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return std::ptr::null_mut();
    };
    let Ok(mut rt) = cell.lock() else {
        return std::ptr::null_mut();
    };
    let offer = rt.devices.create_pairing_offer(now_ms());
    let _ = rt.persist();
    let json = serde_json::json!({
        "code": offer.code,
        "expires_at_ms": offer.expires_at_ms,
        "system_id": rt.devices.system_id,
        "secret": rt.devices.shared_secret,
    });
    to_jstring(env, json.to_string())
}

/// State of the owner profile, sites, and unassigned devices for the UI.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_profileStateJson(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return to_jstring(env, r#"{"initialized":false}"#.to_string());
    };
    let Ok(rt) = cell.lock() else {
        return to_jstring(env, r#"{"initialized":false}"#.to_string());
    };
    let current_sys = &rt.devices.system_id;
    let sites: Vec<serde_json::Value> = rt
        .profile
        .sites
        .iter()
        .map(|s| {
            let online = s.peers.iter().filter(|p| p.online).count();
            serde_json::json!({
                "id": s.id,
                "name": s.name,
                "system_id": s.system_id,
                "place_name": s.place_name,
                "peer_count": s.peers.len(),
                "online_count": online,
                "guard_armed": s.guard_armed,
                "is_current": &s.system_id == current_sys,
                "active": rt.profile.active_site_id.as_deref() == Some(s.id.as_str()),
                "last_seen_ms": s.last_seen_ms,
                "vps_host": s.vps_host,
                "peers": s.peers,
            })
        })
        .collect();
    let unassigned: Vec<serde_json::Value> = rt
        .profile
        .unassigned
        .iter()
        .map(|d| {
            let suggested = rt.profile.suggest_site_for_unassigned(&d.device_id);
            serde_json::json!({
                "device_id": d.device_id,
                "name": d.name,
                "p2p_addr": d.p2p_addr,
                "last_seen_ms": d.last_seen_ms,
                "suggested_site_id": suggested.map(|s| &s.id),
                "suggested_site_name": suggested.map(|s| &s.name),
            })
        })
        .collect();
    to_jstring(
        env,
        serde_json::json!({
            "initialized": true,
            "account_id": rt.profile.account_id,
            "email": rt.profile.email,
            "display_name": rt.profile.display_name,
            "active_site_id": rt.profile.active_site_id,
            "sites": sites,
            "unassigned": unassigned,
        })
        .to_string(),
    )
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_saveOwnerProfile(
    mut env: JNIEnv,
    _class: JClass,
    display_name: JString,
    email: JString,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let Ok(name) = env.get_string(&display_name).map(String::from) else {
        return 0;
    };
    let Ok(mail) = env.get_string(&email).map(String::from) else {
        return 0;
    };
    let mail = mail.trim();
    if !mail.is_empty() && !mail.contains('@') {
        return 0;
    }
    rt.profile.display_name = name.trim().to_string();
    rt.profile.set_email(if mail.is_empty() {
        None
    } else {
        Some(mail.to_string())
    });
    let _ = rt.persist();
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_syncProfileSite(
    mut env: JNIEnv,
    _class: JClass,
    default_name: JString,
    ssid: JString,
    bssid: JString,
    gateway_ip: JString,
    hub_ip: JString,
    hub_p2p: JString,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let name = env
        .get_string(&default_name)
        .map(String::from)
        .unwrap_or_default();
    let ssid: String = env.get_string(&ssid).map(Into::into).unwrap_or_default();
    let bssid: String = env.get_string(&bssid).map(Into::into).unwrap_or_default();
    let gw: String = env
        .get_string(&gateway_ip)
        .map(Into::into)
        .unwrap_or_default();
    let ip: String = env.get_string(&hub_ip).map(Into::into).unwrap_or_default();
    let p2p: String = env.get_string(&hub_p2p).map(Into::into).unwrap_or_default();
    let hint = if !bssid.is_empty() || !gw.is_empty() {
        Some(SiteNetworkHint::from_wifi(&ssid, &bssid, &gw))
    } else {
        None
    };
    let changed = rt.sync_profile_site(
        &name,
        hint,
        if ip.is_empty() { None } else { Some(ip) },
        if p2p.is_empty() { None } else { Some(p2p) },
        now_ms(),
    );
    if changed {
        let _ = rt.persist();
    }
    if changed { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_updateRemoteSitePeers(
    mut env: JNIEnv,
    _class: JClass,
    system_id: JString,
    peers_json: JString,
    place_name: JString,
    guard_armed: jboolean,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let sys: String = env
        .get_string(&system_id)
        .map(String::from)
        .unwrap_or_default();
    let peers_raw: String = env
        .get_string(&peers_json)
        .map(String::from)
        .unwrap_or_default();
    let place: String = env
        .get_string(&place_name)
        .map(String::from)
        .unwrap_or_default();
    let Ok(peers) = serde_json::from_str::<Vec<crate::devices::PeerDevice>>(&peers_raw) else {
        return 0;
    };
    if !rt
        .profile
        .update_remote_site(&sys, peers, &place, guard_armed != 0, now_ms())
    {
        return 0;
    }
    let _ = rt.persist();
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_movePeerBetweenSites(
    mut env: JNIEnv,
    _class: JClass,
    device_id: JString,
    from_site_id: JString,
    to_site_id: JString,
    zone: JString,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return std::ptr::null_mut();
    };
    let Ok(mut rt) = cell.lock() else {
        return std::ptr::null_mut();
    };
    let Ok(did) = env.get_string(&device_id).map(String::from) else {
        return std::ptr::null_mut();
    };
    let Ok(from) = env.get_string(&from_site_id).map(String::from) else {
        return std::ptr::null_mut();
    };
    let Ok(to) = env.get_string(&to_site_id).map(String::from) else {
        return std::ptr::null_mut();
    };
    let zone_str: String = env.get_string(&zone).map(String::from).unwrap_or_default();
    match rt.profile.move_peer_to_site(&did, &from, &to, &zone_str) {
        Ok(peer) => {
            let _ = rt.persist();
            to_jstring(
                env,
                serde_json::json!({"ok": true, "peer": peer}).to_string(),
            )
        }
        Err(e) => to_jstring(
            env,
            serde_json::json!({"ok": false, "error": e}).to_string(),
        ),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_importProfileSites(
    mut env: JNIEnv,
    _class: JClass,
    sites_json: JString,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let Ok(raw) = env.get_string(&sites_json).map(String::from) else {
        return 0;
    };
    let Ok(entries) = serde_json::from_str::<Vec<crate::sites::SiteTicketEntry>>(&raw) else {
        return 0;
    };
    for entry in &entries {
        let _ = rt.profile.upsert_site_from_ticket(entry);
    }
    let _ = rt.persist();
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_switchActiveSiteHub(
    mut env: JNIEnv,
    _class: JClass,
    site_id: JString,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return std::ptr::null_mut();
    };
    let Ok(mut rt) = cell.lock() else {
        return std::ptr::null_mut();
    };
    let Ok(sid) = env.get_string(&site_id).map(String::from) else {
        return std::ptr::null_mut();
    };
    if !rt.profile.set_active_site(&sid) {
        return to_jstring(env, r#"{"ok":false,"error":"Объект не найден"}"#.into());
    }
    let local_sys = rt.devices.system_id.clone();
    let Some(site) = rt.profile.active_site().cloned() else {
        return to_jstring(env, r#"{"ok":false,"error":"Объект не найден"}"#.into());
    };
    let _ = rt.persist();
    to_jstring(
        env,
        serde_json::json!({
            "ok": true,
            "is_local": site.system_id == local_sys,
            "system_id": site.system_id,
            "shared_secret": site.shared_secret,
            "hub_ip": site.hub_ip,
            "hub_p2p": site.hub_p2p,
            "peers": site.peers,
        })
        .to_string(),
    )
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_activeSitePeersJson(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return to_jstring(env, "[]".into());
    };
    let Ok(rt) = cell.lock() else {
        return to_jstring(env, "[]".into());
    };
    let peers = rt.profile.active_site().map(|s| &s.peers);
    to_jstring(
        env,
        serde_json::to_string(&peers).unwrap_or_else(|_| "[]".into()),
    )
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_createSite(
    mut env: JNIEnv,
    _class: JClass,
    name: JString,
    system_id: JString,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return std::ptr::null_mut();
    };
    let Ok(mut rt) = cell.lock() else {
        return std::ptr::null_mut();
    };
    let Ok(name) = env.get_string(&name).map(String::from) else {
        return std::ptr::null_mut();
    };
    let Ok(sys_id) = env.get_string(&system_id).map(String::from) else {
        return std::ptr::null_mut();
    };
    let sys_id = if sys_id.trim().is_empty() {
        format!("pending-{}", rt.profile.sites.len() + 1)
    } else {
        sys_id
    };
    let res = rt.profile.create_site(&name, &sys_id, "");
    match res {
        Ok(site) => {
            let _ = rt.persist();
            to_jstring(
                env,
                serde_json::json!({"ok": true, "site": site}).to_string(),
            )
        }
        Err(e) => to_jstring(
            env,
            serde_json::json!({"ok": false, "error": e}).to_string(),
        ),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_renameSite(
    mut env: JNIEnv,
    _class: JClass,
    site_id: JString,
    name: JString,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let Ok(sid) = env.get_string(&site_id).map(String::from) else {
        return 0;
    };
    let Ok(name) = env.get_string(&name).map(String::from) else {
        return 0;
    };
    let ok = rt.profile.rename_site(&sid, &name);
    if ok {
        let _ = rt.persist();
    }
    if ok { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_deleteSite(
    mut env: JNIEnv,
    _class: JClass,
    site_id: JString,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let Ok(sid) = env.get_string(&site_id).map(String::from) else {
        return 0;
    };
    let ok = rt.profile.remove_site(&sid);
    if ok {
        let _ = rt.persist();
    }
    if ok { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_setActiveSite(
    mut env: JNIEnv,
    _class: JClass,
    site_id: JString,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let Ok(sid) = env.get_string(&site_id).map(String::from) else {
        return 0;
    };
    let ok = rt.profile.set_active_site(&sid);
    if ok {
        let _ = rt.persist();
    }
    if ok { 1 } else { 0 }
}

/// Generates a signed profile login QR token (`NOKACC1`) with a one-time pairing code.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_createProfileTicket(
    mut env: JNIEnv,
    _class: JClass,
    hub_ip: JString,
    hub_p2p: JString,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return std::ptr::null_mut();
    };
    let Ok(mut rt) = cell.lock() else {
        return std::ptr::null_mut();
    };
    let Ok(ip) = env.get_string(&hub_ip).map(String::from) else {
        return std::ptr::null_mut();
    };
    let Ok(p2p) = env.get_string(&hub_p2p).map(String::from) else {
        return std::ptr::null_mut();
    };
    let now = now_ms();
    let offer = rt.devices.create_pairing_offer(now);
    if let Some(site) = rt.profile.active_site_mut() {
        if !ip.trim().is_empty() {
            site.hub_ip = Some(ip.trim().to_string());
        }
        if !p2p.trim().is_empty() {
            site.hub_p2p = Some(p2p.trim().to_string());
        }
    }
    let mut profile_copy = rt.profile.clone();
    if let Some(active) = profile_copy.active_site_mut() {
        active.shared_secret = rt.devices.shared_secret.clone();
    }
    match profile_copy.create_profile_ticket_with_code(
        now,
        crate::sites::PROFILE_TICKET_TTL_MS,
        &offer.code,
    ) {
        Ok(token) => {
            let _ = rt.persist();
            to_jstring(
                env,
                serde_json::json!({
                    "ok": true,
                    "token": token,
                    "code": offer.code,
                    "expires_at_ms": offer.expires_at_ms,
                })
                .to_string(),
            )
        }
        Err(e) => to_jstring(
            env,
            serde_json::json!({"ok": false, "error": e}).to_string(),
        ),
    }
}

/// Parses a profile QR token on a new device (before connecting to the hub).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_parseProfileTicket(
    mut env: JNIEnv,
    _class: JClass,
    token: JString,
) -> jstring {
    let Ok(raw) = env.get_string(&token).map(String::from) else {
        return std::ptr::null_mut();
    };
    match OwnerProfile::parse_profile_ticket(&raw, now_ms()) {
        Ok(ticket) => to_jstring(
            env,
            serde_json::json!({"ok": true, "ticket": ticket}).to_string(),
        ),
        Err(e) => to_jstring(
            env,
            serde_json::json!({"ok": false, "error": e}).to_string(),
        ),
    }
}

/// Assign an unassigned device to a site (on the current hub).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_assignUnassigned(
    mut env: JNIEnv,
    _class: JClass,
    device_id: JString,
    site_id: JString,
    name: JString,
    zone: JString,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return std::ptr::null_mut();
    };
    let Ok(mut rt) = cell.lock() else {
        return std::ptr::null_mut();
    };
    let Ok(did) = env.get_string(&device_id).map(String::from) else {
        return std::ptr::null_mut();
    };
    let Ok(sid) = env.get_string(&site_id).map(String::from) else {
        return std::ptr::null_mut();
    };
    let Ok(name) = env.get_string(&name).map(String::from) else {
        return std::ptr::null_mut();
    };
    let Ok(zone) = env.get_string(&zone).map(String::from) else {
        return std::ptr::null_mut();
    };
    match rt
        .profile
        .assign_unassigned(&did, &sid, &name, &zone, now_ms())
    {
        Ok(peer) => {
            let belongs_to_current = rt
                .profile
                .sites
                .iter()
                .any(|s| s.id == sid && s.system_id == rt.devices.system_id);
            if belongs_to_current {
                let _ = rt.devices.accept_paired_peer(peer.clone());
            }
            let _ = rt.persist();
            to_jstring(
                env,
                serde_json::json!({"ok": true, "device": peer, "local_site": belongs_to_current})
                    .to_string(),
            )
        }
        Err(e) => to_jstring(
            env,
            serde_json::json!({"ok": false, "error": e}).to_string(),
        ),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_removeUnassigned(
    mut env: JNIEnv,
    _class: JClass,
    device_id: JString,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let Ok(did) = env.get_string(&device_id).map(String::from) else {
        return 0;
    };
    let before = rt.profile.unassigned.len();
    rt.profile.unassigned.retain(|d| d.device_id != did);
    let ok = rt.profile.unassigned.len() != before;
    if ok {
        let _ = rt.persist();
    }
    if ok { 1 } else { 0 }
}

/// Epoch and successor order for syncing cameras on every ping/event.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_getHubSyncJson(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return std::ptr::null_mut();
    };
    let Ok(rt) = cell.lock() else {
        return std::ptr::null_mut();
    };
    let json = serde_json::json!({
        "system_id": rt.devices.system_id,
        "epoch": rt.devices.current_epoch,
        "successor_order": rt.devices.successor_order,
    });
    to_jstring(env, json.to_string())
}

/// Camera reported to the core that the hub answered a ping/event (with stale-epoch protection).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_noteHubAlive(
    _env: JNIEnv,
    _class: JClass,
    epoch: jlong,
    now_ms: jlong,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else {
        return 0;
    };
    if rt.devices.note_hub_alive(epoch as u64, now_ms) {
        1
    } else {
        0
    }
}

/// Hub records the actual guard state of a camera (from /ping or a guard command response).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_notePeerGuard(
    mut env: JNIEnv,
    _class: JClass,
    device_id: JString,
    armed: jboolean,
    now_ms: jlong,
) -> jint {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(id) = env.get_string(&device_id).map(String::from) else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else {
        return 0;
    };
    if rt.devices.update_peer_guard(&id, armed != 0, now_ms) {
        if armed != 0 && matches!(rt.guard, GuardMode::Armed { .. }) {
            // The owner armed the camera (e.g., from Telegram) while the hub was already armed.
            rt.devices.guard_intent_armed = true;
        }
        let manually_disarmed = rt
            .devices
            .devices
            .iter()
            .any(|d| d.id == id && d.manual_disarmed);
        let unauthorized = armed == 0
            && !manually_disarmed
            && rt.devices.guard_intent_armed
            && matches!(rt.guard, GuardMode::Armed { .. });
        if unauthorized {
            rt.note_unauthorized_disarm(&id, now_ms);
        }
        let _ = rt.persist();
        if unauthorized { 2 } else { 1 }
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_armNowWithReason(
    mut env: JNIEnv,
    _class: JClass,
    reason: JString,
) -> jboolean {
    let Ok(reason) = env.get_string(&reason).map(String::from) else {
        return 0;
    };
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let now = now_ms();
    if rt.arm_now_with_reason(now, &reason).is_ok() {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_disarmWithReason(
    mut env: JNIEnv,
    _class: JClass,
    reason: JString,
) -> jboolean {
    let Ok(reason) = env.get_string(&reason).map(String::from) else {
        return 0;
    };
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let now = now_ms();
    if rt.disarm_with_reason(now, &reason).is_ok() {
        1
    } else {
        0
    }
}

/// Check chain failover: if the hub is silent for >45 s and this node is the next available one, it becomes the hub.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_checkHubFailover(
    mut env: JNIEnv,
    _class: JClass,
    local_device_id: JString,
    reachable_json: JString,
    now_ms: jlong,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else {
        return 0;
    };
    let (Ok(local_id), Ok(raw_reachable)) = (
        env.get_string(&local_device_id).map(String::from),
        env.get_string(&reachable_json).map(String::from),
    ) else {
        return 0;
    };
    let reachable: Vec<String> = serde_json::from_str(&raw_reachable).unwrap_or_default();
    if rt
        .devices
        .check_hub_failover_reachable(&local_id, &reachable, now_ms)
    {
        let _ = rt.persist();
        return 1;
    }
    0
}

/// Camera watchdog on the hub: returns JSON with lists of newly offline and recovered cameras.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_checkCameraWatchdog(
    env: JNIEnv,
    _class: JClass,
    now_ms: jlong,
    timeout_ms: jlong,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return std::ptr::null_mut();
    };
    let Ok(mut rt) = cell.lock() else {
        return std::ptr::null_mut();
    };
    let (offline, recovered) = rt.devices.check_camera_watchdog(now_ms, timeout_ms);
    if !offline.is_empty() || !recovered.is_empty() {
        let _ = rt.persist();
    }
    to_jstring(
        env,
        serde_json::json!({"offline": offline, "recovered": recovered}).to_string(),
    )
}

/// Accept a pairing ticket from the hub: records node role, system, epoch, and successor order.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_adoptSystemTicket(
    mut env: JNIEnv,
    _class: JClass,
    role_str: JString,
    system_id: JString,
    shared_secret: JString,
    epoch: jlong,
    successor_json: JString,
    now_ms: jlong,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else {
        return 0;
    };
    let (Ok(role_s), Ok(sys_id), Ok(secret), Ok(succ_raw)) = (
        env.get_string(&role_str).map(String::from),
        env.get_string(&system_id).map(String::from),
        env.get_string(&shared_secret).map(String::from),
        env.get_string(&successor_json).map(String::from),
    ) else {
        return 0;
    };
    let role = match role_s.as_str() {
        "Hub" => crate::devices::DeviceRole::Hub,
        "Console" => crate::devices::DeviceRole::Console,
        _ => crate::devices::DeviceRole::Camera,
    };
    let order: Vec<String> = serde_json::from_str(&succ_raw).unwrap_or_default();
    rt.devices
        .adopt_ticket(role, sys_id, secret, epoch as u64, order, now_ms);
    let _ = rt.persist();
    1
}

/// Import the camera registry from the previous hub when handing over the head role.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_importHubDevices(
    mut env: JNIEnv,
    _class: JClass,
    peers_json: JString,
) -> jint {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let Ok(raw) = env.get_string(&peers_json).map(String::from) else {
        return 0;
    };
    let peers: Vec<crate::devices::PeerDevice> = serde_json::from_str(&raw).unwrap_or_default();
    let count = rt.devices.import_peer_directory(peers);
    let _ = rt.persist();
    count as jint
}

/// Sync from a higher-priority hub: returns true if this node should yield the coordinator role.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_syncFromHub(
    mut env: JNIEnv,
    _class: JClass,
    local_device_id: JString,
    from_device_id: JString,
    epoch: jlong,
    order_json: JString,
    now_ms: jlong,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else {
        return 0;
    };
    let (Ok(local_id), Ok(from_id), Ok(order_raw)) = (
        env.get_string(&local_device_id).map(String::from),
        env.get_string(&from_device_id).map(String::from),
        env.get_string(&order_json).map(String::from),
    ) else {
        return 0;
    };
    let order: Vec<String> = serde_json::from_str(&order_raw).unwrap_or_default();
    if rt
        .devices
        .sync_from_hub(&local_id, &from_id, epoch as u64, order, now_ms)
    {
        let _ = rt.persist();
        return 1;
    }
    0
}

/// Record a targeted owner guard command for a camera (so it is not automatically re-armed).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_setPeerManualGuard(
    mut env: JNIEnv,
    _class: JClass,
    device_id: JString,
    armed: jboolean,
) {
    let (Some(cell), Ok(device_id)) = (
        runtime().get(),
        env.get_string(&device_id).map(String::from),
    ) else {
        return;
    };
    if let Ok(mut rt) = cell.lock() {
        rt.devices.set_peer_manual_guard(&device_id, armed != 0);
        let _ = rt.persist();
    }
}

/// Whether the camera should be armed on its /ping (coming back online while overall guard is active).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_shouldAutoArmPeer(
    mut env: JNIEnv,
    _class: JClass,
    device_id: JString,
) -> jboolean {
    let (Some(cell), Ok(device_id)) = (
        runtime().get(),
        env.get_string(&device_id).map(String::from),
    ) else {
        return 0;
    };
    let Ok(rt) = cell.lock() else { return 0 };
    let zone = rt
        .devices
        .devices
        .iter()
        .find(|d| d.id == device_id)
        .map(|d| d.zone.as_str())
        .unwrap_or("");
    if rt
        .devices
        .should_auto_arm_peer(&device_id, rt.is_zone_armed(zone))
    {
        1
    } else {
        0
    }
}

/// Update the local node model for the aggregate status.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_setLocalModel(
    mut env: JNIEnv,
    _class: JClass,
    model: JString,
    free_storage_mb: jlong,
) {
    let (Some(cell), Ok(model)) = (runtime().get(), env.get_string(&model).map(String::from))
    else {
        return;
    };
    if let Ok(mut rt) = cell.lock() {
        rt.devices.local_model = model;
        rt.devices.local_free_storage_mb = free_storage_mb.max(0) as u64;
        let _ = rt.persist();
    }
}

/// Update paired camera telemetry from its /ping.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_updatePeerTelemetry(
    mut env: JNIEnv,
    _class: JClass,
    device_id: JString,
    telemetry_json: JString,
) {
    let (Some(cell), Ok(device_id), Ok(raw)) = (
        runtime().get(),
        env.get_string(&device_id).map(String::from),
        env.get_string(&telemetry_json).map(String::from),
    ) else {
        return;
    };
    let Ok(telemetry) = serde_json::from_str::<crate::devices::PeerTelemetry>(&raw) else {
        return;
    };
    if let Ok(mut rt) = cell.lock() {
        if rt.devices.update_peer_telemetry(&device_id, telemetry) {
            let _ = rt.persist();
        }
    }
}

/// Temporary hub yields the role back to the returning previous hub within the session-resume window.
/// Returns the new epoch, or 0 if the window has expired.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_resumePreviousHub(
    _env: JNIEnv,
    _class: JClass,
    remote_epoch: jlong,
    now_ms: jlong,
) -> jlong {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else {
        return 0;
    };
    let epoch = rt
        .devices
        .resume_previous_hub(remote_epoch.max(0) as u64, now_ms);
    if epoch > 0 {
        let _ = rt.persist();
    }
    epoch as jlong
}

/// Returning primary hub adopts the epoch after yielding from the temporary hub, remaining coordinator.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_adoptRemoteEpoch(
    _env: JNIEnv,
    _class: JClass,
    epoch: jlong,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else {
        return 0;
    };
    if rt.devices.adopt_remote_epoch(epoch.max(0) as u64) {
        let _ = rt.persist();
        return 1;
    }
    0
}

fn replace_p2p_node(
    cell: &'static Mutex<Option<crate::p2p::P2pNode>>,
    node: crate::p2p::P2pNode,
) -> Result<(), String> {
    let mut guard = cell
        .lock()
        .map_err(|_| "P2P-узел временно заблокирован".to_string())?;
    if let Some(old) = guard.take() {
        old.shutdown();
    }
    *guard = Some(node);
    Ok(())
}

/// Passes the JVM and a global reference to the application Context to iroh-dns:
/// without this, reading system DNS via ConnectivityManager crashes the process.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_initP2pContext(
    env: JNIEnv,
    _class: JClass,
    app_context: JObject,
) {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        let Ok(vm) = env.get_java_vm() else { return };
        let Ok(global_ctx) = env.new_global_ref(app_context) else {
            return;
        };
        let vm_ptr = vm.get_java_vm_pointer() as *mut std::ffi::c_void;
        let ctx_ptr = global_ctx.as_raw() as *mut std::ffi::c_void;
        // The reference lives for the lifetime of the process — an ndk-context requirement.
        std::mem::forget(global_ctx);
        unsafe {
            iroh::dns::install_android_jni_context(vm_ptr, ctx_ptr);
        }
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_startP2pHub(
    env: JNIEnv,
    _class: JClass,
    local_port: jint,
) -> jstring {
    let root = core_root().read().ok().and_then(|g| g.clone());
    let Some(root) = root else {
        return to_jstring(
            env,
            r#"{"ok":false,"error":"Ядро ещё не инициализировано"}"#.to_string(),
        );
    };
    if let Ok(guard) = p2p_hub_cell().lock() {
        if let Some(existing) = guard.as_ref() {
            let json = match existing.endpoint_addr_json() {
                Ok(addr) => {
                    serde_json::json!({"ok": true, "id": existing.endpoint_id(), "addr": addr, "port": 0})
                }
                Err(err) => serde_json::json!({"ok": false, "error": err}),
            };
            return to_jstring(env, json.to_string());
        }
    }
    let allow: crate::p2p::PeerAllowlist = std::sync::Arc::new(|peer_id| {
        let Some(cell) = runtime().get() else {
            return false;
        };
        let Ok(rt) = cell.lock() else { return false };
        // During active pairing, admit a new node via a one-time code;
        // after pairing, only registered cameras.
        rt.devices.pairing_active(now_ms())
            || rt.devices.devices.iter().any(|d| d.public_key == peer_id)
    });
    match crate::p2p::P2pNode::start_with_relays(
        &root,
        None,
        local_port.max(0) as u16,
        allow,
        current_relay_options(),
    ) {
        Ok(node) => {
            let addr = node.endpoint_addr_json();
            let id = node.endpoint_id();
            let res = replace_p2p_node(p2p_hub_cell(), node);
            match (addr, res) {
                (Ok(addr), Ok(())) => to_jstring(
                    env,
                    serde_json::json!({"ok": true, "id": id, "addr": addr, "port": 0}).to_string(),
                ),
                (Err(err), _) | (_, Err(err)) => to_jstring(
                    env,
                    serde_json::json!({"ok": false, "error": err}).to_string(),
                ),
            }
        }
        Err(err) => to_jstring(
            env,
            serde_json::json!({"ok": false, "error": err}).to_string(),
        ),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_startP2pClient(
    mut env: JNIEnv,
    _class: JClass,
    hub_addr_json: JString,
) -> jstring {
    let Ok(raw) = env.get_string(&hub_addr_json) else {
        return to_jstring(
            env,
            r#"{"ok":false,"error":"Пустой адрес «мозга»"}"#.to_string(),
        );
    };
    let addr_str: String = raw.into();
    let root = core_root().read().ok().and_then(|g| g.clone());
    let Some(root) = root else {
        return to_jstring(
            env,
            r#"{"ok":false,"error":"Ядро ещё не инициализировано"}"#.to_string(),
        );
    };
    let same_target = p2p_client_target()
        .read()
        .map(|t| t.as_str() == addr_str)
        .unwrap_or(false);
    if same_target {
        if let Ok(guard) = p2p_client_cell().lock() {
            if let Some(existing) = guard.as_ref() {
                return to_jstring(
                    env,
                    serde_json::json!({
                        "ok": true,
                        "id": existing.endpoint_id(),
                        "port": existing.local_port(),
                    })
                    .to_string(),
                );
            }
        }
    }
    let hub_id = serde_json::from_str::<iroh::EndpointAddr>(&addr_str)
        .map(|a| a.id.to_string())
        .unwrap_or_default();
    let allow: crate::p2p::PeerAllowlist = std::sync::Arc::new(move |peer_id| {
        (!hub_id.is_empty() && peer_id == hub_id)
            || HUB_RECOVERY_UNTIL_MS.load(std::sync::atomic::Ordering::Relaxed) > now_ms()
    });
    // The client tunnel always uses a persistent key from p2p_client_key.bin: the hub recognizes the camera
    // by its public key even after a hung tunnel is reset on a network change.
    // First shut down the previous node with this same key: otherwise the n0 relay sees two concurrent
    // EndpointIds and drops both sessions ("Another endpoint connected with the same endpoint id").
    if let Ok(mut guard) = p2p_client_cell().lock() {
        if let Some(old) = guard.take() {
            old.shutdown();
            std::thread::sleep(std::time::Duration::from_millis(350));
        }
    }
    let key_res = crate::p2p::load_or_create_client_key(&root);
    let started = key_res.and_then(|key| {
        crate::p2p::P2pNode::start_with_key_and_relays(
            key,
            Some(&addr_str),
            47833,
            allow,
            current_relay_options(),
        )
    });
    match started {
        Ok(node) => {
            let id = node.endpoint_id();
            let port = node.local_port();
            match replace_p2p_node(p2p_client_cell(), node) {
                Ok(()) => {
                    if let Ok(mut target) = p2p_client_target().write() {
                        *target = addr_str;
                    }
                    to_jstring(
                        env,
                        serde_json::json!({"ok": true, "id": id, "port": port}).to_string(),
                    )
                }
                Err(err) => to_jstring(
                    env,
                    serde_json::json!({"ok": false, "error": err}).to_string(),
                ),
            }
        }
        Err(err) => to_jstring(
            env,
            serde_json::json!({"ok": false, "error": err}).to_string(),
        ),
    }
}

fn p2p_addr_of(cell: &Mutex<Option<crate::p2p::P2pNode>>) -> Option<String> {
    cell.lock().ok().and_then(|guard| {
        guard.as_ref().map(|node| match node.endpoint_addr_json() {
            Ok(addr) => addr,
            Err(e) => format!("{{\"error\":\"{e}\"}}"),
        })
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_getP2pAddr(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    for cell in [p2p_hub_cell(), p2p_client_cell()] {
        if let Some(addr) = p2p_addr_of(cell) {
            return to_jstring(env, addr);
        }
    }
    to_jstring(env, String::new())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_getP2pClientAddr(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    // For pairing, the key of the client node matters, not the hub running alongside it.
    to_jstring(env, p2p_addr_of(p2p_client_cell()).unwrap_or_default())
}

fn peer_tunnels_cell()
-> &'static Mutex<std::collections::HashMap<String, (String, crate::p2p::P2pNode)>> {
    static TUNNELS: OnceLock<
        Mutex<std::collections::HashMap<String, (String, crate::p2p::P2pNode)>>,
    > = OnceLock::new();
    TUNNELS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_startPeerTunnel(
    mut env: JNIEnv,
    _class: JClass,
    device_id: JString,
    peer_addr_json: JString,
) -> jstring {
    let Some(root) = core_root().read().ok().and_then(|g| g.clone()) else {
        return to_jstring(
            env,
            r#"{"ok":false,"error":"Ядро не инициализировано"}"#.to_string(),
        );
    };
    let (Ok(id), Ok(addr)) = (env.get_string(&device_id), env.get_string(&peer_addr_json)) else {
        return to_jstring(
            env,
            r#"{"ok":false,"error":"Пустые параметры"}"#.to_string(),
        );
    };
    let id: String = id.into();
    let addr: String = addr.into();
    // If the primary hub is running on this device — reuse its QUIC node for the outgoing
    // tunnel. A separate node with the same hub key broke routing on the relay.
    if let Ok(guard) = p2p_hub_cell().lock() {
        if let Some(hub) = guard.as_ref() {
            if let Some(port) = hub.peer_dialer_port(&id, &addr) {
                if hub.status().last_error.is_none() {
                    return to_jstring(
                        env,
                        serde_json::json!({"ok": true, "port": port}).to_string(),
                    );
                }
            }
            return match hub.dial_peer(&id, &addr) {
                Ok(port) => to_jstring(
                    env,
                    serde_json::json!({"ok": true, "port": port}).to_string(),
                ),
                Err(e) => to_jstring(
                    env,
                    serde_json::json!({"ok": false, "error": e}).to_string(),
                ),
            };
        }
    }
    if let Ok(mut tunnels) = peer_tunnels_cell().lock() {
        if let Some((cached_addr, existing)) = tunnels.get(&id) {
            let healthy = existing.status().last_error.is_none();
            if healthy && cached_addr == &addr {
                return to_jstring(
                    env,
                    serde_json::json!({"ok": true, "port": existing.local_port()}).to_string(),
                );
            }
            // The camera restarted, changed its key, or the connection dropped — recreate the tunnel.
            if let Some((_, stale)) = tunnels.remove(&id) {
                stale.shutdown();
            }
        }
        // Fallback path without a running hub: a separate key so a later hub start
        // does not create a second node with the same key.
        let key_res = crate::p2p::load_or_create_peer_key(&root);
        let started = key_res.and_then(|key| {
            crate::p2p::P2pNode::start_with_key_and_relays(
                key,
                Some(&addr),
                0,
                std::sync::Arc::new(|_| true),
                current_relay_options(),
            )
        });
        match started {
            Ok(node) => {
                let port = node.local_port();
                tunnels.insert(id, (addr, node));
                to_jstring(
                    env,
                    serde_json::json!({"ok": true, "port": port}).to_string(),
                )
            }
            Err(e) => to_jstring(
                env,
                serde_json::json!({"ok": false, "error": e}).to_string(),
            ),
        }
    } else {
        to_jstring(
            env,
            r#"{"ok":false,"error":"Ошибка блокировки"}"#.to_string(),
        )
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_stopPeerTunnel(
    mut env: JNIEnv,
    _class: JClass,
    device_id: JString,
) {
    if let Ok(id) = env.get_string(&device_id) {
        let id: String = id.into();
        if let Ok(guard) = p2p_hub_cell().lock() {
            if let Some(hub) = guard.as_ref() {
                hub.close_peer_dialer(&id);
            }
        }
        if let Ok(mut tunnels) = peer_tunnels_cell().lock() {
            if let Some((_, node)) = tunnels.remove(&id) {
                node.shutdown();
            }
        }
    }
}

fn p2p_status_json(cell: &Mutex<Option<crate::p2p::P2pNode>>) -> String {
    if let Ok(guard) = cell.lock() {
        if let Some(node) = guard.as_ref() {
            let mut status = node.status();
            if status.mode == "hub" {
                status.local_port = 0;
            }
            return serde_json::to_string(&status)
                .unwrap_or_else(|_| r#"{"running":false}"#.into());
        }
    }
    r#"{"running":false,"mode":"stopped","endpoint_id":"","local_port":0}"#.to_string()
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_getP2pStatus(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    for cell in [p2p_hub_cell(), p2p_client_cell()] {
        let json = p2p_status_json(cell);
        if !json.contains(r#""running":false"#) {
            return to_jstring(env, json);
        }
    }
    to_jstring(
        env,
        r#"{"running":false,"mode":"stopped","endpoint_id":"","local_port":0}"#.to_string(),
    )
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_getP2pClientStatus(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    to_jstring(env, p2p_status_json(p2p_client_cell()))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_notifyP2pNetworkChange(
    _env: JNIEnv,
    _class: JClass,
) {
    // On Android, native netwatch does not receive ConnectivityManager events itself:
    // call network_change() on all live QUIC nodes (without recreating keys and ports).
    for cell in [p2p_hub_cell(), p2p_client_cell()] {
        if let Ok(guard) = cell.lock() {
            if let Some(node) = guard.as_ref() {
                node.notify_network_change();
            }
        }
    }
    if let Ok(tunnels) = peer_tunnels_cell().lock() {
        for (_, (_, node)) in tunnels.iter() {
            node.notify_network_change();
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_stopP2pClient(
    _env: JNIEnv,
    _class: JClass,
) {
    if let Ok(mut guard) = p2p_client_cell().lock() {
        if let Some(node) = guard.take() {
            node.shutdown();
        }
    }
    if let Ok(mut target) = p2p_client_target().write() {
        target.clear();
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_stopP2p(_env: JNIEnv, _class: JClass) {
    for cell in [p2p_hub_cell(), p2p_client_cell()] {
        if let Ok(mut guard) = cell.lock() {
            if let Some(node) = guard.take() {
                node.shutdown();
            }
        }
    }
    if let Ok(mut target) = p2p_client_target().write() {
        target.clear();
    }
    if let Ok(mut tunnels) = peer_tunnels_cell().lock() {
        for (_, (_, node)) in tunnels.drain() {
            node.shutdown();
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_acceptPairing(
    mut env: JNIEnv,
    _class: JClass,
    code: JString,
    name: JString,
    public_key: JString,
    address: JString,
    p2p_addr: JString,
    profile_json: JString,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return std::ptr::null_mut();
    };
    let Ok(mut rt) = cell.lock() else {
        return std::ptr::null_mut();
    };
    let (Ok(c), Ok(n), Ok(k), Ok(a), Ok(pa)) = (
        env.get_string(&code),
        env.get_string(&name),
        env.get_string(&public_key),
        env.get_string(&address),
        env.get_string(&p2p_addr),
    ) else {
        return std::ptr::null_mut();
    };
    let profile_raw: String = env
        .get_string(&profile_json)
        .map(Into::into)
        .unwrap_or_default();
    let profile_val = serde_json::from_str::<serde_json::Value>(&profile_raw).ok();
    let profile = serde_json::from_str::<crate::devices::DeviceProfile>(&profile_raw).ok();
    let unassigned_pool = profile_val
        .as_ref()
        .and_then(|v| v.get("pool"))
        .and_then(|p| p.as_str())
        == Some("unassigned");
    let net_hint = profile_val
        .as_ref()
        .and_then(|v| v.get("network_hint"))
        .cloned()
        .and_then(|h| serde_json::from_value::<crate::sites::SiteNetworkHint>(h).ok());
    let role = profile_val
        .as_ref()
        .and_then(|v| v.get("role"))
        .and_then(|r| r.as_str())
        .map(str::to_owned)
        .filter(|r| r == "Console")
        .map(|_| crate::devices::DeviceRole::Console)
        .unwrap_or_default();
    let zone = profile_val
        .as_ref()
        .and_then(|v| v.get("zone"))
        .and_then(|z| z.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| "Основная".to_string());
    let addr: String = a.into();
    let p2p: String = pa.into();
    let code_str: String = c.into();
    let name_str: String = n.into();
    let key_str: String = k.into();
    let res = rt.devices.accept_pairing(
        crate::devices::PairingRequest {
            code: &code_str,
            device_name: &name_str,
            public_key: &key_str,
            address: if addr.is_empty() { None } else { Some(addr) },
            p2p_addr: if p2p.is_empty() { None } else { Some(p2p) },
            profile,
            role,
            zone,
            preferred_device_id: profile_val
                .as_ref()
                .and_then(|v| v.get("preferred_device_id"))
                .and_then(|p| p.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned),
        },
        now_ms(),
    );
    match res {
        Ok((peer, ticket)) => {
            let unassigned_json = if unassigned_pool {
                let dev = UnassignedDevice {
                    device_id: peer.id.clone(),
                    name: peer.name.clone(),
                    public_key: peer.public_key.clone(),
                    p2p_addr: peer.p2p_addr.clone(),
                    network_hint: net_hint,
                    last_seen_ms: peer.last_seen_ms,
                };
                if let Some(h) = &dev.network_hint {
                    if let Some(active) = rt.profile.active_site_mut() {
                        if active.network_hint.is_none() {
                            active.network_hint = Some(h.clone());
                        }
                    }
                }
                rt.profile.add_unassigned(dev.clone());
                rt.devices.remove_device(&dev.device_id);
                serde_json::to_value(&dev).ok()
            } else {
                None
            };
            let _ = rt.persist();
            to_jstring(
                env,
                serde_json::json!({
                    "ok": true,
                    "device": peer,
                    "ticket": ticket,
                    "unassigned": unassigned_json,
                })
                .to_string(),
            )
        }
        Err(err) => to_jstring(
            env,
            serde_json::json!({"ok": false, "error": err}).to_string(),
        ),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_removeDevice(
    mut env: JNIEnv,
    _class: JClass,
    device_id: JString,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let Ok(id) = env.get_string(&device_id) else {
        return 0;
    };
    let id: String = id.into();
    if rt.devices.remove_device(&id) {
        let _ = rt.persist();
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_disarm(
    _env: JNIEnv,
    _class: JClass,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    if rt.disarm(now_ms()).is_ok() { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_ingestPeerEvent(
    mut env: JNIEnv,
    _class: JClass,
    device_id: JString,
    kind: JString,
    thumb_path: JString,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let (Ok(d), Ok(k), Ok(t)) = (
        env.get_string(&device_id),
        env.get_string(&kind),
        env.get_string(&thumb_path),
    ) else {
        return 0;
    };
    let (device_id, kind, thumb): (String, String, String) = (d.into(), k.into(), t.into());
    let now = now_ms();
    rt.devices.mark_seen(&device_id, now);
    if !thumb.is_empty() {
        rt.peer_thumbs.insert(device_id.clone(), thumb);
    }
    if kind == "cover" || kind == "snapshot" {
        // Standby tile cover or a snapshot requested from Telegram: update last-seen and frame,
        // but do not create a journal event or raise a false alert.
        return 1;
    }
    // Zone-based guard (spec 5.11): a camera from a disarmed zone updates status but does not raise an alert.
    let zone = rt
        .devices
        .devices
        .iter()
        .find(|d| d.id == device_id)
        .map(|d| d.zone.as_str())
        .unwrap_or("");
    if !rt.is_zone_armed(zone) {
        return 1;
    }
    let _ = rt.record_event(&format!("peer:{device_id}:{kind}"), 0, now, [0; 3], 0.0);
    1
}

/// Arm or disarm a zone (zone-based guard).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_setZoneGuard(
    mut env: JNIEnv,
    _class: JClass,
    zone: JString,
    armed: jboolean,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let Ok(zone) = env.get_string(&zone).map(String::from) else {
        return 0;
    };
    match rt.set_zone_armed(&zone, armed != 0) {
        Ok(()) => 1,
        Err(e) => {
            eprintln!("Не удалось сохранить охрану зоны: {e}");
            0
        }
    }
}

/// Camera reports its current P2P address on ping (with the relay if one appeared after pairing).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_notePeerAddress(
    mut env: JNIEnv,
    _class: JClass,
    device_id: JString,
    p2p_addr: JString,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let (Ok(d), Ok(p)) = (env.get_string(&device_id), env.get_string(&p2p_addr)) else {
        return 0;
    };
    let (device_id, p2p_addr): (String, String) = (d.into(), p.into());
    if rt
        .devices
        .update_peer_p2p_addr(&device_id, &p2p_addr, now_ms())
    {
        let _ = rt.persist();
        return 1;
    }
    if let Some(dev) = rt
        .profile
        .unassigned
        .iter_mut()
        .find(|d| d.device_id == device_id)
    {
        dev.last_seen_ms = now_ms();
        if !p2p_addr.trim().is_empty() {
            dev.p2p_addr = Some(p2p_addr);
        }
        let _ = rt.persist();
        return 1;
    }
    0
}

/// Rename a camera and change its zone from the head unit.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_renameDevice(
    mut env: JNIEnv,
    _class: JClass,
    device_id: JString,
    name: JString,
    zone: JString,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let (Ok(d), Ok(n), Ok(z)) = (
        env.get_string(&device_id),
        env.get_string(&name),
        env.get_string(&zone),
    ) else {
        return 0;
    };
    let (device_id, name, zone): (String, String, String) = (d.into(), n.into(), z.into());
    if rt.devices.rename_device(&device_id, &name, &zone) {
        let _ = rt.persist();
        return 1;
    }
    0
}

/// Sign an alert packet for offline relay over Bluetooth.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_sealRelayPacket(
    mut env: JNIEnv,
    _class: JClass,
    origin: JString,
    seq: jlong,
    kind: JString,
    thumb_b64: JString,
    hop: jint,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return std::ptr::null_mut();
    };
    let Ok(rt) = cell.lock() else {
        return std::ptr::null_mut();
    };
    let (Ok(o), Ok(k), Ok(t)) = (
        env.get_string(&origin),
        env.get_string(&kind),
        env.get_string(&thumb_b64),
    ) else {
        return std::ptr::null_mut();
    };
    let (origin, kind, thumb): (String, String, String) = (o.into(), k.into(), t.into());
    match crate::relay::seal(
        &rt.devices,
        &origin,
        seq.max(0) as u64,
        &kind,
        &thumb,
        hop.clamp(0, crate::relay::MAX_HOPS as i32) as u8,
        now_ms(),
    ) {
        Ok(json) => to_jstring(env, json),
        Err(e) => to_jstring(env, serde_json::json!({"error": e}).to_string()),
    }
}

/// Verify a Bluetooth packet signature with the system key and return its contents.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_verifyRelayPacket(
    mut env: JNIEnv,
    _class: JClass,
    raw: JString,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return std::ptr::null_mut();
    };
    let Ok(rt) = cell.lock() else {
        return std::ptr::null_mut();
    };
    let Ok(r) = env.get_string(&raw) else {
        return std::ptr::null_mut();
    };
    let raw_str: String = r.into();
    match crate::relay::verify_and_decode(
        &rt.devices.shared_secret,
        &rt.devices.system_id,
        &raw_str,
    ) {
        Ok(packet) => to_jstring(
            env,
            serde_json::to_string(&packet).unwrap_or_else(|_| "{}".into()),
        ),
        Err(e) => to_jstring(env, serde_json::json!({"error": e}).to_string()),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_setPowerState(
    mut env: JNIEnv,
    _class: JClass,
    json: JString,
) {
    if let Ok(raw) = env.get_string(&json) {
        if let Ok(mut slot) = power_json().write() {
            *slot = raw.into();
        }
    }
}

/// Send an alert: first a lightweight instant frame, then replace it with a sharp snapshot via `editMessageMedia`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_sendTelegramAlert(
    mut env: JNIEnv,
    _class: JClass,
    token: JString,
    owner_chat_id: jlong,
    alert_id: JString,
    caption: JString,
    thumb_path: JString,
    full_path: JString,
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
    let thumb_path: String = match env.get_string(&thumb_path) {
        Ok(s) => s.into(),
        Err(_) => return 0,
    };
    let full_path: String = match env.get_string(&full_path) {
        Ok(s) => s.into(),
        Err(_) => return 0,
    };
    let Ok(thumb) = std::fs::read(&thumb_path) else {
        return 0;
    };
    let transport = make_telegram_transport(token);
    let sent = with_bot(transport, &caption, owner_chat_id, |bot| {
        bot.send_alert(&alert_id, &caption, thumb, now_ms()).is_ok()
    });
    if !sent {
        return 0;
    }
    // In the background, replace the lightweight frame with the full 1280×960 image without new chat messages.
    if let Ok(full) = std::fs::read(&full_path) {
        let targets = with_bot(
            make_telegram_transport(String::new()),
            &caption,
            owner_chat_id,
            |bot| {
                bot.alerts()
                    .iter()
                    .find(|a| a.id == alert_id)
                    .map(|a| a.message_ids.clone())
                    .unwrap_or_default()
            },
        );
        for (chat_id, message_id) in targets {
            let _ = with_bot(
                make_telegram_transport(String::new()),
                &caption,
                owner_chat_id,
                |bot| bot.transport().edit_photo_media(chat_id, message_id, &full),
            );
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_sendTelegramMessage(
    mut env: JNIEnv,
    _class: JClass,
    token: JString,
    chat_id: jlong,
    text: JString,
    silent: jboolean,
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
        &serde_json::json!({
            "chat_id": chat_id,
            "text": text,
            "disable_notification": silent != 0,
        }),
    );
    if res.is_ok() { 1 } else { 0 }
}

/// Send a message with a URL button for live viewing over a temporary HTTPS tunnel (B17).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_sendTelegramUrlButton(
    mut env: JNIEnv,
    _class: JClass,
    token: JString,
    chat_id: jlong,
    text: JString,
    url: JString,
    button_text: JString,
) -> jboolean {
    let (Ok(token), Ok(text), Ok(url), Ok(button_text)) = (
        env.get_string(&token),
        env.get_string(&text),
        env.get_string(&url),
        env.get_string(&button_text),
    ) else {
        return 0;
    };
    let res = make_telegram_transport(token.into()).call(
        "sendMessage",
        &serde_json::json!({
            "chat_id": chat_id,
            "text": String::from(text),
            "reply_markup": {
                "inline_keyboard": [[{
                    "text": String::from(button_text),
                    "url": String::from(url),
                }]]
            },
        }),
    );
    if res.is_ok() { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_sendTelegramPhoto(
    mut env: JNIEnv,
    _class: JClass,
    token: JString,
    chat_id: jlong,
    caption: JString,
    path: JString,
) -> jboolean {
    let (Ok(token), Ok(caption), Ok(path)) = (
        env.get_string(&token),
        env.get_string(&caption),
        env.get_string(&path),
    ) else {
        return 0;
    };
    let (token, caption, path): (String, String, String) =
        (token.into(), caption.into(), path.into());
    let Ok(bytes) = std::fs::read(path) else {
        return 0;
    };
    if make_telegram_transport(token)
        .send_photo(
            chat_id,
            &caption,
            &bytes,
            &serde_json::json!({"inline_keyboard": []}),
        )
        .is_ok()
    {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_sendTelegramVideo(
    mut env: JNIEnv,
    _class: JClass,
    token: JString,
    chat_id: jlong,
    caption: JString,
    path: JString,
) -> jboolean {
    let (Ok(token), Ok(caption), Ok(path)) = (
        env.get_string(&token),
        env.get_string(&caption),
        env.get_string(&path),
    ) else {
        return 0;
    };
    let (token, caption, path): (String, String, String) =
        (token.into(), caption.into(), path.into());
    let Ok(bytes) = std::fs::read(path) else {
        return 0;
    };
    if make_telegram_transport(token)
        .send_video(chat_id, &caption, &bytes)
        .is_ok()
    {
        1
    } else {
        0
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_downloadTelegramVoice(
    mut env: JNIEnv,
    _class: JClass,
    token: JString,
    file_id: JString,
    out_dir: JString,
) -> jstring {
    let (Ok(token), Ok(file_id), Ok(out_dir)) = (
        env.get_string(&token),
        env.get_string(&file_id),
        env.get_string(&out_dir),
    ) else {
        return std::ptr::null_mut();
    };
    let (token, file_id, out_dir): (String, String, String) =
        (token.into(), file_id.into(), out_dir.into());
    match make_telegram_transport(token).download_voice(&file_id) {
        Ok(bytes) => {
            let safe_id: String = file_id
                .chars()
                .filter(|c| c.is_alphanumeric())
                .take(40)
                .collect();
            let path = std::path::PathBuf::from(out_dir).join(format!("voice_{safe_id}.ogg"));
            if std::fs::write(&path, bytes).is_ok() {
                to_jstring(env, path.to_string_lossy().to_string())
            } else {
                std::ptr::null_mut()
            }
        }
        Err(_) => std::ptr::null_mut(),
    }
}

/// Preflight check of Telegram availability: distinguishes a revoked token, a blocked bot, and a network outage.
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

/// Builds the text and inline keyboard of the guard panel across all system nodes.
fn build_guard_panel(rt: &CoreRuntime, role: crate::telegram::Role) -> (String, serde_json::Value) {
    let local_state = match rt.guard {
        GuardMode::Off => "⚪ снята",
        GuardMode::Arming { .. } => "🟡 выход…",
        GuardMode::Armed { .. } => "🟢 активна",
    };
    let mut text = format!(
        "🛡 Управление охраной · {}\nЭтот узел: {local_state}\nНажмите на камеру, чтобы переключить только её.",
        rt.settings.place_name
    );
    if role != crate::telegram::Role::Full {
        return (text, serde_json::json!({"inline_keyboard": []}));
    }
    let mut rows = Vec::new();
    // The first button is the head unit's own camera — it can also be toggled independently.
    let hub_icon = match rt.guard {
        GuardMode::Armed { .. } => "🟢",
        GuardMode::Arming { .. } => "🟡",
        GuardMode::Off => "⚪",
    };
    let hub_label = if rt.devices.local_model.is_empty() {
        format!("{hub_icon} {} (головное)", rt.settings.place_name)
    } else {
        format!(
            "{hub_icon} {} · {} (головное)",
            rt.devices.local_model, rt.settings.place_name
        )
    };
    rows.push(serde_json::json!([{
        "text": hub_label,
        "callback_data": "g:hub:toggle",
    }]));
    for d in &rt.devices.devices {
        if d.role == crate::devices::DeviceRole::Console {
            continue;
        }
        let icon = if !d.online {
            "⚫"
        } else if !d.guard_known {
            "❔"
        } else if d.guard_armed {
            "🟢"
        } else {
            "⚪"
        };
        let label = if d.zone.is_empty() || d.zone == "Основная" {
            format!("{icon} {}", d.name)
        } else {
            format!("{icon} {} · {}", d.name, d.zone)
        };
        text.push_str(&format!("\n{label}"));
        rows.push(serde_json::json!([{
            "text": label,
            "callback_data": format!("g:dev:{}", d.id),
        }]));
    }
    rows.push(serde_json::json!([
        {"text": "🛡 Включить все", "callback_data": "g:all:on"},
        {"text": "🔓 Снять все", "callback_data": "g:all:off"},
    ]));
    (text, serde_json::json!({"inline_keyboard": rows}))
}

/// Builds a target camera picker for snapshot, live view, siren, and voice intercom commands (B15).
fn build_target_picker(
    rt: &CoreRuntime,
    action: crate::telegram::TargetAction,
    role: crate::telegram::Role,
) -> (String, serde_json::Value) {
    crate::telegram::build_target_picker(rt, action, role)
}

/// Head unit settings panel with current values (B18).
fn build_hub_settings_panel(rt: &CoreRuntime) -> (String, serde_json::Value) {
    let s = &rt.settings;
    let on_off = |v: bool| if v { "вкл" } else { "выкл" };
    let text = format!(
        "⚙️ Настройки · {} (головное)\nЧувствительность: {} %\nКрупные объекты: {} · Ночной режим: {}\nЗапись звука: {} · Авто-сирена: {}",
        s.place_name,
        s.sensitivity,
        on_off(s.large_only),
        on_off(s.night_enabled),
        on_off(s.record_audio),
        on_off(s.siren_auto),
    );
    let markup = serde_json::json!({"inline_keyboard": [
        [{"text": "🔽 −10 %", "callback_data": "n:sens:-10:hub"}, {"text": "🔼 +10 %", "callback_data": "n:sens:+10:hub"}],
        [{"text": format!("👤 Только крупные: {}", on_off(s.large_only)), "callback_data": "n:toggle:large_only:hub"}],
        [{"text": format!("🌙 Ночной режим: {}", on_off(s.night_enabled)), "callback_data": "n:toggle:night_enabled:hub"}],
        [{"text": format!("🎙 Запись звука: {}", on_off(s.record_audio)), "callback_data": "n:toggle:record_audio:hub"}],
        [{"text": format!("🚨 Авто-сирена: {}", on_off(s.siren_auto)), "callback_data": "n:toggle:siren_auto:hub"}],
        [{"text": "🔄 Сменить камеру (передняя/задняя)", "callback_data": "n:switch:hub"}],
        [{"text": "✅ Готово", "callback_data": "n:close"}],
    ]});
    (text, markup)
}

/// Remote camera settings panel: changes apply on the camera, confirmation arrives in chat (B18).
fn build_remote_settings_panel(label: &str, target: &str) -> (String, serde_json::Value) {
    let text = format!(
        "⚙️ Настройки · {label}\nИзменения применяются на камере сразу, подтверждение придёт сообщением."
    );
    let markup = serde_json::json!({"inline_keyboard": [
        [{"text": "🔽 Чувствительность −10 %", "callback_data": format!("n:sens:-10:{target}")}, {"text": "🔼 +10 %", "callback_data": format!("n:sens:+10:{target}")}],
        [{"text": "👤 Переключить: только крупные объекты", "callback_data": format!("n:toggle:large_only:{target}")}],
        [{"text": "🌙 Переключить: ночной режим", "callback_data": format!("n:toggle:night_enabled:{target}")}],
        [{"text": "🎙 Переключить: запись звука", "callback_data": format!("n:toggle:record_audio:{target}")}],
        [{"text": "🚨 Переключить: авто-сирена", "callback_data": format!("n:toggle:siren_auto:{target}")}],
        [{"text": "🔄 Сменить камеру (передняя/задняя)", "callback_data": format!("n:switch:{target}")}],
        [{"text": "✅ Готово", "callback_data": "n:close"}],
    ]});
    (text, markup)
}

/// Background `getUpdates` polling: the first `/start` becomes the owner, alert buttons are applied to the core.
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
            let fatal = matches!(e, crate::telegram::TelegramError::Fatal { .. });
            let msg = format!("{e:?}").replace('"', "'");
            return to_jstring(
                env,
                format!(r#"{{"ok":false,"fatal":{fatal},"error":"{msg}"}}"#),
            );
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
        // Short lock only to read the place name and active alerts.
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

        with_bot(transport, &place, new_owner, |bot| {
            for (id, started) in &active_alerts {
                bot.track_alert(id, &place, *started);
            }

            // Network and command handling — without holding the core lock, to avoid freezing the Android main thread.
            let actions = bot.handle_updates(&updates, now_ms());

            // Short lock to apply decisions and collect file paths.
            if let Ok(mut rt) = cell.lock() {
                for action in &actions {
                    match action {
                        crate::telegram::BotAction::StartEmergencyRecording { alert_id } => {
                            let _ = rt.confirm_alert(alert_id);
                        }
                        crate::telegram::BotAction::MarkFalseAlarm { alert_id } => {
                            let _ = rt.mark_false_alarm(alert_id, now_ms());
                        }
                        crate::telegram::BotAction::EditAlertButtons {
                            alert_id, status, ..
                        } => {
                            if matches!(status, crate::telegram::EventStatus::FalseAlarm) {
                                let _ = rt.mark_false_alarm(alert_id, now_ms());
                            }
                        }
                        crate::telegram::BotAction::SetGuard { arm, .. } => {
                            if *arm {
                                let _ = rt.arm_now_with_reason(now_ms(), "telegram");
                            } else {
                                let _ = rt.disarm_with_reason(now_ms(), "telegram");
                            }
                        }
                        crate::telegram::BotAction::ToggleGuard { .. } => {
                            if matches!(rt.guard, GuardMode::Off) {
                                let _ = rt.arm_now_with_reason(now_ms(), "telegram");
                            } else {
                                let _ = rt.disarm_with_reason(now_ms(), "telegram");
                            }
                        }
                        _ => {}
                    }
                }
            }

            // Telegram replies and file read/send — again without holding the lock.
            for action in actions {
                match action {
                    crate::telegram::BotAction::StartEmergencyRecording { alert_id } => {
                        actions_json.push(format!(r#"{{"emergency":"{alert_id}"}}"#));
                    }
                    crate::telegram::BotAction::MarkFalseAlarm { alert_id } => {
                        let peer_owner = cell.lock().ok().and_then(|rt| {
                            rt.alerts.iter().find(|a| a.id == alert_id).and_then(|a| {
                                a.kind
                                    .strip_prefix("peer:")
                                    .and_then(|rest| rest.split(':').next())
                                    .map(str::to_string)
                            })
                        });
                        if let Some(dev_id) = peer_owner {
                            actions_json
                                .push(serde_json::json!({"dismiss_peer": dev_id}).to_string());
                        }
                    }
                    crate::telegram::BotAction::EditAlertButtons {
                        chat_id,
                        message_id,
                        ..
                    } => {
                        let _ = bot.transport().call(
                            "editMessageReplyMarkup",
                            &serde_json::json!({
                                "chat_id": chat_id,
                                "message_id": message_id,
                                "reply_markup": {"inline_keyboard": []}
                            }),
                        );
                    }
                    crate::telegram::BotAction::SendPhoto { .. } => {}
                    crate::telegram::BotAction::AnswerCallback { callback_id, text } => {
                        let _ = bot.transport().call(
                            "answerCallbackQuery",
                            &serde_json::json!({"callback_query_id": callback_id, "text": text}),
                        );
                    }
                    crate::telegram::BotAction::SendMessage {
                        chat_id,
                        text,
                        role,
                        ..
                    } => {
                        let _ = bot.transport().call(
                            "sendMessage",
                            &serde_json::json!({
                                "chat_id": chat_id,
                                "text": text,
                                "reply_markup": crate::telegram::control_keyboard(role)
                            }),
                        );
                    }
                    crate::telegram::BotAction::SendStatus { chat_id, role } => {
                        let text = cell
                            .lock()
                            .map(|rt| {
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
                                    .filter(|a| {
                                        matches!(a.status, AlertStatus::Active | AlertStatus::Confirmed)
                                    })
                                    .count();
                                let power = power_json()
                                    .read()
                                    .ok()
                                    .map(|s| crate::power::format_power_text(&s))
                                    .unwrap_or_else(|| "неизвестно".to_string());
                                let hub_icon = match rt.guard {
                                    GuardMode::Armed { .. } => "🟢",
                                    GuardMode::Arming { .. } => "🟡",
                                    GuardMode::Off => "⚪",
                                };
                                let hub_name = if rt.devices.local_model.is_empty() {
                                    rt.settings.place_name.clone()
                                } else {
                                    format!("{} · {}", rt.devices.local_model, rt.settings.place_name)
                                };
                                let hub_storage = if rt.devices.local_free_storage_mb > 0 {
                                    format!(" · 💾 {} ГБ", rt.devices.local_free_storage_mb / 1024)
                                } else {
                                    String::new()
                                };
                                let mut text = format!(
                                    "📊 Статус · {}\nАктивных тревог: {active}\n\n{hub_icon} {hub_name} (головное)\nОхрана: {state} · Связь: {conn} · 🔋 {power}{hub_storage}",
                                    rt.settings.place_name,
                                );
                                for d in rt.devices.devices.iter().filter(|d| d.role != crate::devices::DeviceRole::Console) {
                                    let icon = if !d.online {
                                        "⚫"
                                    } else if !d.guard_known {
                                        "❔"
                                    } else if d.guard_armed {
                                        "🟢"
                                    } else {
                                        "⚪"
                                    };
                                    let label = if d.zone.is_empty() || d.zone == "Основная" {
                                        format!("{icon} {}", d.name)
                                    } else {
                                        format!("{icon} {} · {}", d.name, d.zone)
                                    };
                                    text.push_str(&format!("\n\n{label}"));
                                    if !d.online {
                                        text.push_str("\nНе в сети — команда охраны будет доставлена при подключении");
                                    } else {
                                        let g = if !d.guard_known {
                                            "статус уточняется"
                                        } else if d.guard_armed {
                                            "активна"
                                        } else {
                                            "снята"
                                        };
                                        let mut details = format!("Охрана: {g}");
                                        if let Some(t) = &d.telemetry {
                                            if let Some(pct) = t.battery_pct {
                                                details.push_str(&format!(" · 🔋 {pct} %"));
                                            }
                                            if let Some(temp) = t.temp_c {
                                                details.push_str(&format!(" ({temp:.0} °C)"));
                                            }
                                            if let Some(free) = t.free_storage_mb {
                                                details.push_str(&format!(" · 💾 {} ГБ", free / 1024));
                                            }
                                        }
                                        text.push_str(&format!("\n{details}"));
                                    }
                                }
                                text
                            })
                            .unwrap_or_else(|_| "Статус временно недоступен".to_string());
                        let _ = bot.transport().call(
                            "sendMessage",
                            &serde_json::json!({
                                "chat_id": chat_id,
                                "text": text,
                                "reply_markup": crate::telegram::control_keyboard(role)
                            }),
                        );
                    }
                    crate::telegram::BotAction::TakeSnapshot { chat_id, .. } => {
                        actions_json.push(format!(r#"{{"snapshot":{chat_id}}}"#));
                    }
                    crate::telegram::BotAction::SetGuard { arm, .. } => {
                        actions_json.push(format!(
                            r#"{{"guard_sync":true,"broadcast":true,"arm":{arm}}}"#
                        ));
                    }
                    crate::telegram::BotAction::ToggleGuard { .. } => {
                        let armed_now = cell
                            .lock()
                            .ok()
                            .map(|rt| !matches!(rt.guard, GuardMode::Off))
                            .unwrap_or(false);
                        actions_json.push(format!(
                            r#"{{"guard_sync":true,"broadcast":true,"arm":{armed_now}}}"#
                        ));
                    }
                    crate::telegram::BotAction::ControlSiren { chat_id, start } => {
                        let cmd = if start { "start" } else { "stop" };
                        actions_json.push(format!(r#"{{"siren":"{cmd}","chat_id":{chat_id}}}"#));
                    }
                    crate::telegram::BotAction::SendGuardPanel { chat_id, role } => {
                        if let Ok(rt) = cell.lock() {
                            let (text, markup) = build_guard_panel(&rt, role);
                            let _ = bot.transport().call(
                                "sendMessage",
                                &serde_json::json!({
                                    "chat_id": chat_id,
                                    "text": text,
                                    "reply_markup": markup,
                                }),
                            );
                        }
                    }
                    crate::telegram::BotAction::RefreshGuardPanel {
                        chat_id,
                        message_id,
                        role,
                    } => {
                        if let Ok(rt) = cell.lock() {
                            let (text, markup) = build_guard_panel(&rt, role);
                            let _ = bot.transport().call(
                                "editMessageText",
                                &serde_json::json!({
                                    "chat_id": chat_id,
                                    "message_id": message_id,
                                    "text": text,
                                    "reply_markup": markup,
                                }),
                            );
                        }
                    }
                    crate::telegram::BotAction::SetDeviceGuard {
                        chat_id,
                        device_id,
                        message_id,
                    } => {
                        let target_armed = cell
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
                        actions_json.push(format!(
                            r#"{{"device_guard":{{"device_id":{},"armed":{target_armed},"chat_id":{chat_id},"message_id":{}}}}}"#,
                            serde_json::to_string(&device_id).unwrap_or_else(|_| "\"\"".into()),
                            message_id.unwrap_or(0),
                        ));
                    }
                    crate::telegram::BotAction::ToggleLocalGuard {
                        chat_id,
                        message_id,
                    } => {
                        let arm = cell
                            .lock()
                            .map(|rt| !matches!(rt.guard, GuardMode::Armed { .. }))
                            .unwrap_or(true);
                        actions_json.push(format!(
                            r#"{{"local_guard":{{"arm":{arm},"chat_id":{chat_id},"message_id":{}}}}}"#,
                            message_id.unwrap_or(0),
                        ));
                    }
                    crate::telegram::BotAction::SendInvite { chat_id, code } => {
                        let bot_name = bot.transport().ping().unwrap_or_default();
                        let link = format!("https://t.me/{bot_name}?start={code}");
                        let _ = bot.transport().call(
                            "sendMessage",
                            &serde_json::json!({
                                "chat_id": chat_id,
                                "text": format!("Одноразовая ссылка для семьи (действует 24 ч, роль «просмотр»):\n{link}")
                            }),
                        );
                    }
                    crate::telegram::BotAction::PlayVoice { chat_id, file_id } => {
                        actions_json
                            .push(format!(r#"{{"voice":"{file_id}","chat_id":{chat_id}}}"#));
                    }
                    crate::telegram::BotAction::RequestTarget {
                        chat_id,
                        action,
                        role,
                    } => {
                        if let Ok(rt) = cell.lock() {
                            let (text, markup) = build_target_picker(&rt, action, role);
                            let _ = bot.transport().call(
                                "sendMessage",
                                &serde_json::json!({
                                    "chat_id": chat_id,
                                    "text": text,
                                    "reply_markup": markup,
                                }),
                            );
                        }
                    }
                    crate::telegram::BotAction::CloseTargetPanel {
                        chat_id,
                        message_id,
                        text,
                    } => {
                        let _ = bot.transport().call(
                            "editMessageText",
                            &serde_json::json!({
                                "chat_id": chat_id,
                                "message_id": message_id,
                                "text": text,
                                "reply_markup": {"inline_keyboard": []},
                            }),
                        );
                    }
                    crate::telegram::BotAction::TargetCommand {
                        chat_id,
                        action,
                        target,
                        start,
                        file_id,
                        lens,
                    } => {
                        if target == "hub" {
                            match action {
                                crate::telegram::TargetAction::Snapshot => {
                                    actions_json.push(format!(r#"{{"snapshot":{chat_id}}}"#));
                                }
                                crate::telegram::TargetAction::Live => {
                                    actions_json.push(format!(
                                        r#"{{"live_tunnel":{{"target":"hub","chat_id":{chat_id}}}}}"#
                                    ));
                                }
                                crate::telegram::TargetAction::Siren => {
                                    let cmd = if start { "start" } else { "stop" };
                                    actions_json.push(format!(
                                        r#"{{"siren":"{cmd}","chat_id":{chat_id}}}"#
                                    ));
                                    if start {
                                        let hub_name = cell
                                            .lock()
                                            .ok()
                                            .map(|rt| rt.settings.place_name.clone())
                                            .unwrap_or_default();
                                        let _ = bot.transport().call(
                                            "sendMessage",
                                            &serde_json::json!({
                                                "chat_id": chat_id,
                                                "text": format!("🚨 Включаю сирену на 30 с · {hub_name}"),
                                                "reply_markup": {"inline_keyboard": [[{"text": "🔇 Выключить сирену", "callback_data": "t:stop_siren:hub"}]]},
                                            }),
                                        );
                                    }
                                }
                                crate::telegram::TargetAction::Voice => {
                                    if let Some(fid) = file_id {
                                        actions_json.push(format!(
                                            r#"{{"voice":"{fid}","chat_id":{chat_id}}}"#
                                        ));
                                    }
                                }
                                crate::telegram::TargetAction::Settings => {}
                            }
                        } else {
                            let (label, online) = cell
                                .lock()
                                .ok()
                                .and_then(|rt| {
                                    rt.devices.devices.iter().find(|d| d.id == target).map(|d| {
                                        let lbl = if d.zone.is_empty() || d.zone == "Основная"
                                        {
                                            d.name.clone()
                                        } else {
                                            format!("{} · {}", d.name, d.zone)
                                        };
                                        (lbl, d.online)
                                    })
                                })
                                .unwrap_or_else(|| (target.clone(), false));
                            if !online {
                                let _ = bot.transport().call(
                                    "sendMessage",
                                    &serde_json::json!({
                                        "chat_id": chat_id,
                                        "text": format!("⚫ Камера {label} не в сети — команда не доставлена."),
                                    }),
                                );
                            } else {
                                let action_key = match action {
                                    crate::telegram::TargetAction::Snapshot => "snapshot",
                                    crate::telegram::TargetAction::Live => "live",
                                    crate::telegram::TargetAction::Siren => "siren",
                                    crate::telegram::TargetAction::Voice => "voice",
                                    crate::telegram::TargetAction::Settings => "settings",
                                };
                                let fid_json = file_id
                                    .as_deref()
                                    .and_then(|s| serde_json::to_string(s).ok())
                                    .unwrap_or_else(|| "null".into());
                                let lens_json = lens
                                    .as_deref()
                                    .and_then(|s| serde_json::to_string(s).ok())
                                    .unwrap_or_else(|| "null".into());
                                if action == crate::telegram::TargetAction::Live {
                                    actions_json.push(format!(
                                        r#"{{"live_tunnel":{{"target":{},"chat_id":{chat_id}}}}}"#,
                                        serde_json::to_string(&target)
                                            .unwrap_or_else(|_| "\"\"".into()),
                                    ));
                                } else {
                                    actions_json.push(format!(
                                        r#"{{"remote_cmd":{{"device_id":{},"action":"{action_key}","start":{start},"file_id":{fid_json},"lens":{lens_json},"chat_id":{chat_id}}}}}"#,
                                        serde_json::to_string(&target)
                                            .unwrap_or_else(|_| "\"\"".into()),
                                    ));
                                }
                                if action == crate::telegram::TargetAction::Siren && start {
                                    let _ = bot.transport().call(
                                        "sendMessage",
                                        &serde_json::json!({
                                            "chat_id": chat_id,
                                            "text": format!("🚨 Включаю сирену на 30 с · {label}"),
                                            "reply_markup": {"inline_keyboard": [[{"text": "🔇 Выключить сирену", "callback_data": format!("t:stop_siren:{target}")}]]},
                                        }),
                                    );
                                }
                            }
                        }
                    }
                    crate::telegram::BotAction::RequestLensPicker {
                        chat_id,
                        device_id,
                        message_id,
                    } => {
                        let label = cell
                            .lock()
                            .ok()
                            .and_then(|rt| {
                                rt.devices
                                    .devices
                                    .iter()
                                    .find(|d| d.id == device_id)
                                    .map(|d| {
                                        let mut lenses = Vec::new();
                                        if let Some(t) = &d.telemetry {
                                            if t.lenses.iter().any(|l| l == "back") {
                                                lenses.push("back");
                                            }
                                            if t.lenses.iter().any(|l| l == "front") {
                                                lenses.push("front");
                                            }
                                        }
                                        (d.name.clone(), lenses)
                                    })
                            })
                            .unwrap_or_else(|| (device_id.clone(), vec!["back", "front"]));
                        let mut rows = Vec::new();
                        for lens in label.1 {
                            let text = if lens == "front" {
                                "🤳 Фронтальная камера"
                            } else {
                                "📷 Задняя камера"
                            };
                            rows.push(serde_json::json!([{
                                "text": text,
                                "callback_data": format!("t:snap:{lens}:{}", device_id),
                            }]));
                        }
                        rows.push(serde_json::json!([{
                            "text": "❌ Отмена",
                            "callback_data": "t:cancel",
                        }]));
                        if let Some(mid) = message_id {
                            let _ = bot.transport().call(
                                "editMessageText",
                                &serde_json::json!({
                                    "chat_id": chat_id,
                                    "message_id": mid,
                                    "text": format!("📸 Снимок · {}\nВыберите камеру для снимка:", label.0),
                                    "reply_markup": {"inline_keyboard": rows},
                                }),
                            );
                        }
                    }
                    crate::telegram::BotAction::OpenSettings {
                        chat_id,
                        target,
                        message_id,
                    } => {
                        if target == "hub" {
                            if let Ok(rt) = cell.lock() {
                                let (text, markup) = build_hub_settings_panel(&rt);
                                if let Some(mid) = message_id {
                                    let _ = bot.transport().call(
                                        "editMessageText",
                                        &serde_json::json!({"chat_id": chat_id, "message_id": mid, "text": text, "reply_markup": markup}),
                                    );
                                }
                            }
                        } else {
                            let (label, online) = cell
                                .lock()
                                .ok()
                                .and_then(|rt| {
                                    rt.devices.devices.iter().find(|d| d.id == target).map(|d| {
                                        let lbl = if d.zone.is_empty() || d.zone == "Основная"
                                        {
                                            d.name.clone()
                                        } else {
                                            format!("{} · {}", d.name, d.zone)
                                        };
                                        (lbl, d.online)
                                    })
                                })
                                .unwrap_or_else(|| (target.clone(), false));
                            if !online {
                                let _ = bot.transport().call(
                                    "sendMessage",
                                    &serde_json::json!({"chat_id": chat_id, "text": format!("⚫ Камера {label} не в сети — настройки недоступны.")}),
                                );
                            } else if let Some(mid) = message_id {
                                let (text, markup) = build_remote_settings_panel(&label, &target);
                                let _ = bot.transport().call(
                                    "editMessageText",
                                    &serde_json::json!({"chat_id": chat_id, "message_id": mid, "text": text, "reply_markup": markup}),
                                );
                            }
                        }
                    }
                    crate::telegram::BotAction::ChangeSetting {
                        chat_id,
                        target,
                        key,
                        value,
                        message_id,
                    } => {
                        if target == "hub" {
                            let mut updated_panel = None;
                            if let Ok(mut rt) = cell.lock() {
                                let mut next = rt.settings.clone();
                                match key.as_str() {
                                    "sensitivity" => {
                                        let delta = value.as_i64().unwrap_or(0) as i32;
                                        next.sensitivity =
                                            (next.sensitivity as i32 + delta).clamp(0, 100) as u8;
                                    }
                                    "large_only" => next.large_only = !next.large_only,
                                    "night_enabled" => next.night_enabled = !next.night_enabled,
                                    "record_audio" => next.record_audio = !next.record_audio,
                                    "siren_auto" => next.siren_auto = !next.siren_auto,
                                    "switch_camera" => {
                                        actions_json.push(r#"{"local_switch_camera":true}"#.into());
                                    }
                                    _ => {}
                                }
                                if key != "switch_camera" {
                                    let _ = rt.update_settings(next);
                                }
                                updated_panel = Some(build_hub_settings_panel(&rt));
                            }
                            if let (Some(mid), Some((text, markup))) = (message_id, updated_panel) {
                                let _ = bot.transport().call(
                                    "editMessageText",
                                    &serde_json::json!({"chat_id": chat_id, "message_id": mid, "text": text, "reply_markup": markup}),
                                );
                            }
                        } else {
                            let key_json =
                                serde_json::to_string(&key).unwrap_or_else(|_| "\"\"".into());
                            let val_json = value.to_string();
                            actions_json.push(format!(
                                r#"{{"remote_cmd":{{"device_id":{},"action":"settings","key":{key_json},"value":{val_json},"chat_id":{chat_id}}}}}"#,
                                serde_json::to_string(&target).unwrap_or_else(|_| "\"\"".into()),
                            ));
                        }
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
                                let caption = format!(
                                    "Ролик события · часть {} из {}",
                                    idx + 1,
                                    videos.len()
                                );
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
                        // Live tunnel is not up — gracefully fall back to the latest clip/snapshot instead of a dead end (spec, section 5.5).
                        let fallback = cell.lock().ok().and_then(|rt| {
                            rt.alerts.iter().find(|a| a.id == alert_id).and_then(|a| {
                                a.snapshot.clone().or_else(|| a.videos.last().cloned())
                            })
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
        });
    }

    if let Some(chat_id) = start_chat {
        let welcome = "nokcam подключён. Теперь тревоги с этой камеры будут приходить сюда. Ниже — кнопки управления.";
        let _ = make_telegram_transport(token).call(
            "sendMessage",
            &serde_json::json!({
                "chat_id": chat_id,
                "text": welcome,
                "reply_markup": crate::telegram::control_keyboard(crate::telegram::Role::Full)
            }),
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
pub extern "system" fn Java_com_nokcam_app_NativeBridge_configureTamperProfile(
    _env: JNIEnv,
    _class: JClass,
    profile: jint,
) {
    let Some(cell) = runtime().get() else { return };
    let Ok(mut rt) = cell.lock() else { return };
    let p = match profile {
        1 => TamperProfile::RigidMount,
        2 => TamperProfile::VibratingSurface,
        _ => TamperProfile::Standard,
    };
    rt.tamper.set_profile(p);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_updateLocalHealth(
    mut env: JNIEnv,
    _class: JClass,
    device_id: JString,
    level_pct: jint,
    plugged: jboolean,
    insufficient: jboolean,
    network: JString,
    guard_armed: jboolean,
    camera_ok: jboolean,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return to_jstring(env, "[]".to_string());
    };
    let Ok(id) = env.get_string(&device_id).map(String::from) else {
        return to_jstring(env, "[]".to_string());
    };
    let Ok(net) = env.get_string(&network).map(String::from) else {
        return to_jstring(env, "[]".to_string());
    };
    let Ok(mut rt) = cell.lock() else {
        return to_jstring(env, "[]".to_string());
    };
    let now = now_ms();
    if !id.trim().is_empty() {
        rt.devices.local_device_id = id.clone();
    }
    let local_id = if rt.devices.local_device_id.is_empty() {
        "hub".to_string()
    } else {
        rt.devices.local_device_id.clone()
    };
    let mut health = rt
        .devices
        .peer_health
        .iter()
        .find(|h| h.device_id == local_id)
        .cloned()
        .unwrap_or(NodeHealth {
            device_id: local_id,
            updated_at_ms: now,
            level_pct,
            plugged: plugged != 0,
            insufficient: insufficient != 0,
            network: net.clone(),
            guard_armed: guard_armed != 0,
            camera_ok: camera_ok != 0,
            internet_validated: false,
            wifi_rssi_dbm: 0,
            ram_mb: 0,
            hosting_ap: false,
            direct_to_hub: false,
            via_device_id: String::new(),
            recent_events: Vec::new(),
        });
    health.updated_at_ms = now;
    health.level_pct = level_pct;
    health.plugged = plugged != 0;
    health.insufficient = insufficient != 0;
    health.network = net;
    health.guard_armed = guard_armed != 0;
    health.camera_ok = camera_ok != 0;
    rt.devices.update_node_health(health);
    let json = serde_json::to_string(&rt.devices.peer_health).unwrap_or_else(|_| "[]".into());
    to_jstring(env, json)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_updateNodeHealth(
    mut env: JNIEnv,
    _class: JClass,
    health_json: JString,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let Ok(raw) = env.get_string(&health_json).map(String::from) else {
        return 0;
    };
    match serde_json::from_str::<NodeHealth>(&raw) {
        Ok(health) => {
            rt.devices.update_node_health(health);
            let _ = rt.persist();
            1
        }
        Err(e) => {
            eprintln!("Invalid node health payload: {e}");
            0
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_recordPeerHealth(
    mut env: JNIEnv,
    _class: JClass,
    peer_health_json: JString,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let Ok(raw) = env.get_string(&peer_health_json).map(String::from) else {
        return 0;
    };
    match serde_json::from_str::<Vec<NodeHealth>>(&raw) {
        Ok(list) => {
            for h in list {
                rt.devices.update_node_health(h);
            }
            1
        }
        Err(e) => {
            eprintln!("Invalid peer health list: {e}");
            0
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_listPeerHealthJson(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return to_jstring(env, "[]".to_string());
    };
    let Ok(rt) = cell.lock() else {
        return to_jstring(env, "[]".to_string());
    };
    let json = serde_json::to_string(&rt.devices.peer_health).unwrap_or_else(|_| "[]".into());
    to_jstring(env, json)
}

/// Recompute automatic successor order from replicated node health (block Г11).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_autoRankSuccessors(
    mut env: JNIEnv,
    _class: JClass,
    manual_hub_id: JString,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return to_jstring(env, "[]".to_string());
    };
    let Ok(mut rt) = cell.lock() else {
        return to_jstring(env, "[]".to_string());
    };
    let manual = env
        .get_string(&manual_hub_id)
        .map(String::from)
        .unwrap_or_default();
    let manual_ref = if manual.trim().is_empty() {
        None
    } else {
        Some(manual.as_str())
    };
    if rt.devices.auto_rank_successors(now_ms(), manual_ref) {
        let _ = rt.persist();
    }
    let json = serde_json::to_string(&rt.devices.successor_order).unwrap_or_else(|_| "[]".into());
    to_jstring(env, json)
}

/// Apply an updated successor order received from the hub's `/ping` or `/hub_sync`.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_setSuccessorOrder(
    mut env: JNIEnv,
    _class: JClass,
    order_json: JString,
) -> jboolean {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else {
        return 0;
    };
    let Ok(raw) = env.get_string(&order_json).map(String::from) else {
        return 0;
    };
    match serde_json::from_str::<Vec<String>>(&raw) {
        Ok(order) if !order.is_empty() => {
            rt.devices.set_successor_order(order);
            let _ = rt.persist();
            1
        }
        _ => 0,
    }
}

/// Rank successor candidates using the core's Г11 scoring (used by proactive power handover).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_rankSuccessorCandidates(
    mut env: JNIEnv,
    _class: JClass,
    candidates_json: JString,
    incumbent: JString,
) -> jstring {
    let (Ok(c), Ok(i)) = (
        env.get_string(&candidates_json).map(String::from),
        env.get_string(&incumbent).map(String::from),
    ) else {
        return to_jstring(env, "[]".to_string());
    };
    let ranked = crate::devices::rank_successor_json(&c, &i);
    to_jstring(
        env,
        serde_json::to_string(&ranked).unwrap_or_else(|_| "[]".into()),
    )
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_processMotionSensor(
    _env: JNIEnv,
    _class: JClass,
    x: jni::sys::jfloat,
    y: jni::sys::jfloat,
    z: jni::sys::jfloat,
) -> jint {
    let Some(cell) = runtime().get() else {
        return 0;
    };
    let Ok(mut rt) = cell.lock() else { return 0 };
    let now = now_ms();
    let before = rt.alerts.len();
    let alert = rt.process_motion_sample(x, y, z, now);
    if let Some(a) = alert {
        if rt.alerts.len() > before {
            LAST_ALERT_ID.with(|slot| *slot.borrow_mut() = Some(a.id));
            return match a.kind.as_str() {
                "tamper_freefall" => 3,
                "tamper_moved" => 4,
                _ => 2,
            };
        }
        return 1;
    }
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_storageInfoJson(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return std::ptr::null_mut();
    };
    let (storage, quota_mb) = {
        let Ok(rt) = cell.lock() else {
            return std::ptr::null_mut();
        };
        (rt.storage().clone(), rt.settings.quota_mb)
    };
    // Scanning the archive can take hundreds of milliseconds on flash storage; never hold the runtime mutex.
    let used = storage.used_bytes().unwrap_or(0);
    let unfinished = storage.find_unfinished().map(|v| v.len()).unwrap_or(0);
    let json = format!(
        r#"{{"ok":true,"used_bytes":{used},"quota_mb":{quota_mb},"unfinished":{unfinished}}}"#
    );
    to_jstring(env, json)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_telegramAlertMessagesJson(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    let map = bot_cell()
        .lock()
        .ok()
        .and_then(|slot| {
            slot.as_ref().map(|bot| {
                let mut m = serde_json::Map::new();
                for a in bot.alerts() {
                    if !a.message_ids.is_empty() {
                        m.insert(
                            a.id.clone(),
                            serde_json::json!(
                                a.message_ids
                                    .iter()
                                    .map(|(c, mid)| serde_json::json!([c, mid]))
                                    .collect::<Vec<_>>()
                            ),
                        );
                    }
                }
                serde_json::Value::Object(m)
            })
        })
        .unwrap_or_else(|| serde_json::json!({}));
    to_jstring(env, map.to_string())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_enforceStorageQuota(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    let Some(cell) = runtime().get() else {
        return std::ptr::null_mut();
    };
    let (root, quota_mb) = {
        let Ok(rt) = cell.lock() else {
            return std::ptr::null_mut();
        };
        (rt.root().to_path_buf(), rt.settings.quota_mb)
    };
    // Scanning and deleting clips can take hundreds of milliseconds on flash storage;
    // run outside the runtime mutex so UI polls and frame analysis never stall.
    let json = match crate::runtime::enforce_quota_for_root(&root, quota_mb, now_ms()) {
        Ok(rep) => serde_json::json!({
            "ok": true,
            "removed": rep.removed.len(),
            "freed_bytes": rep.freed_bytes,
            "remaining_bytes": rep.remaining_bytes,
        })
        .to_string(),
        Err(e) => serde_json::json!({"ok": false, "error": e.to_string()}).to_string(),
    };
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
    if rt.attach_snapshot(&id, p.clone()).is_ok() {
        enqueue_backup_for_file(&p, "events", false);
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
    if rt.attach_video(&id, p.clone()).is_ok() {
        enqueue_backup_for_file(&p, "videos", true);
        1
    } else {
        0
    }
}

fn enqueue_backup_for_file(path: &str, category: &str, is_video: bool) {
    let Some(root) = core_root().read().ok().and_then(|g| g.clone()) else {
        return;
    };
    let store = crate::backup::BackupStore::new(&root);
    let mut state = store.load();
    if state.targets.is_empty() {
        return;
    }
    let added = crate::backup::enqueue_copies(
        &mut state,
        std::path::Path::new(path),
        category,
        is_video,
        !is_video,
        now_ms(),
    );
    if added > 0 {
        let _ = store.save(&state);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_testBackupTarget(
    mut env: JNIEnv,
    _class: JClass,
    target_json: JString,
) -> jstring {
    let Ok(raw) = env.get_string(&target_json) else {
        return to_jstring(
            env,
            r#"{"ok":false,"error":"Пустая конфигурация"}"#.to_string(),
        );
    };
    let raw: String = raw.into();
    let target: crate::backup::BackupTarget = match serde_json::from_str(&raw) {
        Ok(t) => t,
        Err(e) => {
            return to_jstring(
                env,
                serde_json::json!({"ok": false, "error": format!("Ошибка конфигурации: {e}")})
                    .to_string(),
            );
        }
    };
    match crate::backup::test_target(&target, now_ms()) {
        Ok(msg) => to_jstring(
            env,
            serde_json::json!({"ok": true, "message": msg}).to_string(),
        ),
        Err(err) => to_jstring(
            env,
            serde_json::json!({"ok": false, "code": err.code, "error": err.message}).to_string(),
        ),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_addBackupTarget(
    mut env: JNIEnv,
    _class: JClass,
    target_json: JString,
    test_first: jboolean,
) -> jstring {
    let Some(root) = core_root().read().ok().and_then(|g| g.clone()) else {
        return to_jstring(
            env,
            r#"{"ok":false,"error":"Ядро не инициализировано"}"#.to_string(),
        );
    };
    let Ok(raw) = env.get_string(&target_json) else {
        return to_jstring(
            env,
            r#"{"ok":false,"error":"Пустая конфигурация"}"#.to_string(),
        );
    };
    let raw: String = raw.into();
    let mut target: crate::backup::BackupTarget = match serde_json::from_str(&raw) {
        Ok(t) => t,
        Err(e) => {
            return to_jstring(
                env,
                serde_json::json!({"ok": false, "error": format!("Ошибка конфигурации: {e}")})
                    .to_string(),
            );
        }
    };
    if target.id.trim().is_empty() {
        target.id = format!("bt-{:x}", now_ms() as u64);
    }
    if target.encrypt && target.encryption_key.is_none() {
        target.encryption_key = Some(crate::vault::key_to_hex(&crate::vault::generate_key()));
    }
    if test_first != 0 {
        if let Err(err) = crate::backup::test_target(&target, now_ms()) {
            return to_jstring(
                env,
                serde_json::json!({"ok": false, "code": err.code, "error": err.message})
                    .to_string(),
            );
        }
    }
    let store = crate::backup::BackupStore::new(&root);
    let mut state = store.load();
    state.targets.retain(|t| t.id != target.id);
    state.targets.push(target);
    match store.save(&state) {
        Ok(()) => to_jstring(env, r#"{"ok":true}"#.to_string()),
        Err(err) => to_jstring(
            env,
            serde_json::json!({"ok": false, "error": err}).to_string(),
        ),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_getBackupRecoveryPhrase(
    mut env: JNIEnv,
    _class: JClass,
    target_id: JString,
) -> jstring {
    let Some(root) = core_root().read().ok().and_then(|g| g.clone()) else {
        return std::ptr::null_mut();
    };
    let Ok(id) = env.get_string(&target_id) else {
        return std::ptr::null_mut();
    };
    let id: String = id.into();
    let state = crate::backup::BackupStore::new(&root).load();
    let Some(target) = state.targets.iter().find(|t| t.id == id) else {
        return std::ptr::null_mut();
    };
    let Some(hex) = target.encryption_key.as_deref() else {
        return std::ptr::null_mut();
    };
    let Ok(key) = crate::vault::key_from_hex(hex) else {
        return std::ptr::null_mut();
    };
    to_jstring(env, crate::vault::key_to_mnemonic(&key))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_restoreBackupKey(
    mut env: JNIEnv,
    _class: JClass,
    target_id: JString,
    words: JString,
) -> jstring {
    let Some(root) = core_root().read().ok().and_then(|g| g.clone()) else {
        return to_jstring(
            env,
            r#"{"ok":false,"error":"Ядро не инициализировано"}"#.to_string(),
        );
    };
    let (Ok(id), Ok(w)) = (env.get_string(&target_id), env.get_string(&words)) else {
        return to_jstring(env, r#"{"ok":false,"error":"Пустой ввод"}"#.to_string());
    };
    let id: String = id.into();
    let w: String = w.into();
    let key = match crate::vault::mnemonic_to_key(&w) {
        Ok(k) => k,
        Err(e) => {
            return to_jstring(
                env,
                serde_json::json!({"ok": false, "error": e}).to_string(),
            );
        }
    };
    let store = crate::backup::BackupStore::new(&root);
    let mut state = store.load();
    let Some(target) = state.targets.iter_mut().find(|t| t.id == id) else {
        return to_jstring(
            env,
            r#"{"ok":false,"error":"Хранилище не найдено"}"#.to_string(),
        );
    };
    target.encryption_key = Some(crate::vault::key_to_hex(&key));
    target.encrypt = true;
    match store.save(&state) {
        Ok(()) => to_jstring(env, r#"{"ok":true}"#.to_string()),
        Err(e) => to_jstring(
            env,
            serde_json::json!({"ok": false, "error": e}).to_string(),
        ),
    }
}

struct PendingOAuth {
    provider: crate::oauth::OAuthProvider,
    client_id: String,
    client_secret: String,
    redirect_uri: String,
    pkce: crate::oauth::PkcePair,
}

fn pending_oauth_cell() -> &'static Mutex<Option<PendingOAuth>> {
    static PENDING: OnceLock<Mutex<Option<PendingOAuth>>> = OnceLock::new();
    PENDING.get_or_init(|| Mutex::new(None))
}

fn live_sessions_cell() -> &'static Mutex<crate::live::LiveSessions> {
    static LIVE: OnceLock<Mutex<crate::live::LiveSessions>> = OnceLock::new();
    LIVE.get_or_init(|| Mutex::new(crate::live::LiveSessions::new(1800)))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_startLiveSession(
    mut env: JNIEnv,
    _class: JClass,
    viewer: JString,
) -> jstring {
    let viewer: String = env
        .get_string(&viewer)
        .map(|s| s.into())
        .unwrap_or_else(|_| "ui".to_string());
    use base64::Engine;
    use sha2::Digest;
    let seed = iroh::SecretKey::generate().to_bytes();
    let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&seed[..16]);
    let digest = sha2::Sha256::digest(viewer.as_bytes());
    let chat_id = i64::from_le_bytes(digest[..8].try_into().unwrap_or([0; 8]));
    let secs = match live_sessions_cell().lock() {
        Ok(mut mgr) => mgr.issue(&token, chat_id, now_ms()),
        Err(_) => return to_jstring(env, r#"{"ok":false,"error":"Сеанс занят"}"#.to_string()),
    };
    to_jstring(
        env,
        serde_json::json!({"ok": true, "token": token, "expires_in_secs": secs}).to_string(),
    )
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_validateLiveToken(
    mut env: JNIEnv,
    _class: JClass,
    token: JString,
) -> jboolean {
    let Ok(t) = env.get_string(&token) else {
        return 0;
    };
    let t: String = t.into();
    let valid = live_sessions_cell()
        .lock()
        .map(|mgr| mgr.is_valid(&t, now_ms()))
        .unwrap_or(false);
    if valid { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_stopLiveSession(
    mut env: JNIEnv,
    _class: JClass,
    token: JString,
) {
    if let Ok(t) = env.get_string(&token) {
        let t: String = t.into();
        if let Ok(mut mgr) = live_sessions_cell().lock() {
            mgr.revoke(&t);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_startOAuthFlow(
    mut env: JNIEnv,
    _class: JClass,
    provider_name: JString,
    client_id: JString,
    client_secret: JString,
    redirect_uri: JString,
) -> jstring {
    let (Ok(p), Ok(cid), Ok(cs), Ok(ru)) = (
        env.get_string(&provider_name),
        env.get_string(&client_id),
        env.get_string(&client_secret),
        env.get_string(&redirect_uri),
    ) else {
        return to_jstring(
            env,
            r#"{"ok":false,"error":"Пустые параметры"}"#.to_string(),
        );
    };
    let p: String = p.into();
    let cid: String = cid.into();
    let cs: String = cs.into();
    let ru: String = ru.into();
    if cid.trim().is_empty() {
        return to_jstring(
            env,
            r#"{"ok":false,"error":"Введите Client ID приложения облака"}"#.to_string(),
        );
    }
    let provider = match p.as_str() {
        "google_drive" => crate::oauth::OAuthProvider::GoogleDrive,
        "dropbox" => crate::oauth::OAuthProvider::Dropbox,
        "onedrive" => crate::oauth::OAuthProvider::OneDrive,
        "yandex_disk" => crate::oauth::OAuthProvider::YandexDisk,
        _ => {
            return to_jstring(
                env,
                r#"{"ok":false,"error":"Неизвестный сервис"}"#.to_string(),
            );
        }
    };
    let pkce = crate::oauth::generate_pkce();
    let url = crate::oauth::authorize_url(provider, &cid, &ru, &pkce);
    let state = pkce.state.clone();
    if let Ok(mut slot) = pending_oauth_cell().lock() {
        *slot = Some(PendingOAuth {
            provider,
            client_id: cid,
            client_secret: cs,
            redirect_uri: ru,
            pkce,
        });
    }
    to_jstring(
        env,
        serde_json::json!({"ok": true, "url": url, "state": state}).to_string(),
    )
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_completeOAuthFlow(
    mut env: JNIEnv,
    _class: JClass,
    name: JString,
    code: JString,
    state: JString,
    encrypt: jboolean,
) -> jstring {
    let Some(root) = core_root().read().ok().and_then(|g| g.clone()) else {
        return to_jstring(
            env,
            r#"{"ok":false,"error":"Ядро не инициализировано"}"#.to_string(),
        );
    };
    let (Ok(n), Ok(c), Ok(s)) = (
        env.get_string(&name),
        env.get_string(&code),
        env.get_string(&state),
    ) else {
        return to_jstring(
            env,
            r#"{"ok":false,"error":"Пустой ответ облака"}"#.to_string(),
        );
    };
    let name: String = n.into();
    let code: String = c.into();
    let state: String = s.into();
    let pending = pending_oauth_cell()
        .lock()
        .ok()
        .and_then(|mut slot| slot.take());
    let Some(pending) = pending else {
        return to_jstring(
            env,
            r#"{"ok":false,"error":"Сеанс входа истёк — повторите подключение"}"#.to_string(),
        );
    };
    if pending.pkce.state != state {
        return to_jstring(
            env,
            r#"{"ok":false,"error":"Несовпадение state в ответе облака"}"#.to_string(),
        );
    }
    let now = now_ms();
    let tokens = match crate::oauth::exchange_code(
        pending.provider,
        &pending.client_id,
        &pending.client_secret,
        &code,
        &pending.pkce.verifier,
        &pending.redirect_uri,
    ) {
        Ok(t) => t,
        Err(e) => {
            return to_jstring(
                env,
                serde_json::json!({"ok": false, "error": e}).to_string(),
            );
        }
    };
    let target = crate::backup::BackupTarget {
        id: format!("bt-{:x}", now as u64),
        name: if name.trim().is_empty() {
            pending.provider.label().to_string()
        } else {
            name.trim().to_string()
        },
        config: crate::backup::BackupTargetConfig::OAuth2(crate::oauth::OAuth2Config {
            provider: pending.provider,
            client_id: pending.client_id,
            client_secret: pending.client_secret,
            access_token: tokens.access_token,
            refresh_token: tokens.refresh_token,
            expires_at_ms: now + tokens.expires_in * 1000,
            root_folder: "nokcam".to_string(),
        }),
        retention_days: 0,
        copy_videos: true,
        copy_snapshots: true,
        wifi_only: false,
        enabled: true,
        encrypt: encrypt != 0,
        encryption_key: if encrypt != 0 {
            Some(crate::vault::key_to_hex(&crate::vault::generate_key()))
        } else {
            None
        },
        pool_id: None,
        spillover: false,
    };
    if let Err(err) = crate::backup::test_target(&target, now) {
        return to_jstring(
            env,
            serde_json::json!({"ok": false, "code": err.code, "error": err.message}).to_string(),
        );
    }
    let store = crate::backup::BackupStore::new(&root);
    let mut state_data = store.load();
    state_data.targets.push(target.clone());
    match store.save(&state_data) {
        Ok(()) => to_jstring(
            env,
            serde_json::json!({"ok": true, "id": target.id}).to_string(),
        ),
        Err(e) => to_jstring(
            env,
            serde_json::json!({"ok": false, "error": e}).to_string(),
        ),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_removeBackupTarget(
    mut env: JNIEnv,
    _class: JClass,
    target_id: JString,
) -> jboolean {
    let Some(root) = core_root().read().ok().and_then(|g| g.clone()) else {
        return 0;
    };
    let Ok(id) = env.get_string(&target_id) else {
        return 0;
    };
    let id: String = id.into();
    let store = crate::backup::BackupStore::new(&root);
    let mut state = store.load();
    state.targets.retain(|t| t.id != id);
    state.queue.retain(|q| q.target_id != id);
    match store.save(&state) {
        Ok(()) => 1,
        Err(_) => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_listBackupTargets(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    let Some(root) = core_root().read().ok().and_then(|g| g.clone()) else {
        return to_jstring(env, r#"{"targets":[],"pending_bytes":0}"#.to_string());
    };
    let store = crate::backup::BackupStore::new(&root);
    let state = store.load();
    let statuses = store.status(&state);
    let pending = crate::backup::pending_bytes(&state);
    to_jstring(
        env,
        serde_json::json!({"targets": statuses, "pending_bytes": pending}).to_string(),
    )
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_setBackupPool(
    mut env: JNIEnv,
    _class: JClass,
    target_id: JString,
    pool_id: JString,
    spillover: jboolean,
) -> jboolean {
    let Some(root) = core_root().read().ok().and_then(|g| g.clone()) else {
        return 0;
    };
    let Ok(tid) = env.get_string(&target_id).map(String::from) else {
        return 0;
    };
    let Ok(pid) = env.get_string(&pool_id).map(String::from) else {
        return 0;
    };
    let store = crate::backup::BackupStore::new(&root);
    let mut state = store.load();
    let Some(t) = state.targets.iter_mut().find(|t| t.id == tid) else {
        return 0;
    };
    t.pool_id = if pid.trim().is_empty() {
        None
    } else {
        Some(pid.trim().to_string())
    };
    t.spillover = spillover != 0;
    if store.save(&state).is_ok() { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_checkBackupHealth(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    let Some(root) = core_root().read().ok().and_then(|g| g.clone()) else {
        return to_jstring(env, r#"{"alerts":[]}"#.to_string());
    };
    let mut state = crate::backup::BackupStore::new(&root).load();
    let alerts = crate::backup::check_pool_health(&mut state, now_ms(), 15 * 60_000);
    to_jstring(env, serde_json::json!({"alerts": alerts}).to_string())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_listWebhooks(
    env: JNIEnv,
    _class: JClass,
) -> jstring {
    let Some(root) = core_root().read().ok().and_then(|g| g.clone()) else {
        return to_jstring(env, r#"{"webhooks":[]}"#.to_string());
    };
    let store = crate::webhook::WebhookStore::new(&root);
    let state = store.load();
    to_jstring(
        env,
        serde_json::json!({"webhooks": store.status(&state, None)}).to_string(),
    )
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_addWebhook(
    mut env: JNIEnv,
    _class: JClass,
    name: JString,
    url: JString,
    kind: JString,
    secret: JString,
) -> jstring {
    let Some(root) = core_root().read().ok().and_then(|g| g.clone()) else {
        return to_jstring(env, r#"{"ok":false,"error":"no root"}"#.to_string());
    };
    let (Ok(n), Ok(u), Ok(k), Ok(s)) = (
        env.get_string(&name).map(String::from),
        env.get_string(&url).map(String::from),
        env.get_string(&kind).map(String::from),
        env.get_string(&secret).map(String::from),
    ) else {
        return to_jstring(env, r#"{"ok":false,"error":"bad args"}"#.to_string());
    };
    let kind = match k.as_str() {
        "discord" => crate::webhook::WebhookKind::Discord,
        "slack" => crate::webhook::WebhookKind::Slack,
        "mattermost" => crate::webhook::WebhookKind::Mattermost,
        "ntfy" => crate::webhook::WebhookKind::Ntfy,
        "apprise" => crate::webhook::WebhookKind::Apprise,
        _ => crate::webhook::WebhookKind::GenericJson,
    };
    let target = crate::webhook::WebhookTarget {
        id: format!("wh-{}", now_ms()),
        name: n.trim().to_string(),
        url: u.trim().to_string(),
        kind,
        signing_secret: if s.trim().is_empty() {
            None
        } else {
            Some(s.trim().to_string())
        },
        enabled: true,
    };
    if let Err(e) = crate::webhook::test_webhook(&target) {
        return to_jstring(
            env,
            serde_json::json!({"ok": false, "error": e}).to_string(),
        );
    }
    let store = crate::webhook::WebhookStore::new(&root);
    let mut state = store.load();
    state.targets.retain(|t| t.url != target.url);
    state.targets.push(target);
    let ok = store.save(&state).is_ok();
    to_jstring(env, serde_json::json!({"ok": ok}).to_string())
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_removeWebhook(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
) -> jboolean {
    let Some(root) = core_root().read().ok().and_then(|g| g.clone()) else {
        return 0;
    };
    let Ok(wid) = env.get_string(&id).map(String::from) else {
        return 0;
    };
    let store = crate::webhook::WebhookStore::new(&root);
    let mut state = store.load();
    state.targets.retain(|t| t.id != wid);
    state.queue.retain(|q| q.target_id != wid);
    if store.save(&state).is_ok() { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_enqueueWebhooks(
    mut env: JNIEnv,
    _class: JClass,
    title: JString,
    body: JString,
    priority: JString,
) -> jint {
    let Some(root) = core_root().read().ok().and_then(|g| g.clone()) else {
        return 0;
    };
    let (Ok(t), Ok(b), Ok(p)) = (
        env.get_string(&title).map(String::from),
        env.get_string(&body).map(String::from),
        env.get_string(&priority).map(String::from),
    ) else {
        return 0;
    };
    let store = crate::webhook::WebhookStore::new(&root);
    let mut state = store.load();
    if state.targets.is_empty() {
        return 0;
    }
    let added = crate::webhook::enqueue_alert(&mut state, &t, &b, &p, now_ms());
    let _ = store.save(&state);
    added as jint
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_processWebhooks(
    env: JNIEnv,
    _class: JClass,
    max_tasks: jint,
) -> jstring {
    let Some(root) = core_root().read().ok().and_then(|g| g.clone()) else {
        return to_jstring(env, r#"{"sent":0}"#.to_string());
    };
    let store = crate::webhook::WebhookStore::new(&root);
    let mut state = store.load();
    let (rep, err) = crate::webhook::process_webhooks(
        &store,
        &mut state,
        max_tasks.clamp(1, 10) as usize,
        now_ms(),
    );
    to_jstring(
        env,
        serde_json::json!({"sent": rep.sent, "failed": rep.failed, "remaining": rep.remaining, "error": err}).to_string(),
    )
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_nokcam_app_NativeBridge_processBackupQueue(
    env: JNIEnv,
    _class: JClass,
    on_wifi: jboolean,
    max_tasks: jint,
) -> jstring {
    let Some(root) = core_root().read().ok().and_then(|g| g.clone()) else {
        return to_jstring(
            env,
            r#"{"uploaded":0,"failed":0,"remaining":0}"#.to_string(),
        );
    };
    let store = crate::backup::BackupStore::new(&root);
    let mut state = store.load();
    let report = crate::backup::process_queue(
        &store,
        &mut state,
        on_wifi != 0,
        max_tasks.clamp(1, 10) as usize,
        now_ms(),
    );
    to_jstring(
        env,
        serde_json::to_string(&report).unwrap_or_else(|_| r#"{"uploaded":0}"#.into()),
    )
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
            last_rejection: guard.grid.last_rejection().map(str::to_string),
            last_residual_ratio: guard.grid.last_residual_ratio(),
        },
        Err(_) => StatusJson {
            version: crate::version(),
            abi: crate::nokcam_core_abi_version(),
            frames_processed: 0,
            last_frame_at_ms: 0,
            motion_active: false,
            changed_ratio: 0.0,
            mean_luma: -1.0,
            changed_map: "0".repeat(144),
            last_rejection: None,
            last_residual_ratio: 0.0,
        },
    };
    let Ok(json) = serde_json::to_string(&payload) else {
        return std::ptr::null_mut();
    };
    to_jstring(env, json)
}
