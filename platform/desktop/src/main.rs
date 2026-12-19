//! Серверный узел nokcam без экрана (VPS / NAS / Docker) и настольный стенд ядра (ТЗ, п. 4.4, 5.2).
//! Полноценный головной узел на CoreRuntime: реестр, сопряжение, журнал и Telegram-бот со статусом VPS.

mod turn_server;

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use nokcam_core::devices::{DeviceRole, IceServerConfig, PairingRequest, PeerDevice};
use nokcam_core::mediabuffer::{MediaBufferStore, MediaKind};
use nokcam_core::p2p::{P2pNode, P2pRelayOptions};
use nokcam_core::runtime::{CoreRuntime, GuardMode};
use nokcam_core::telegram::hub::{HostMetrics, HubBot, HubSnapshot, import_hub_snapshot};
use nokcam_core::telegram::{HttpTransport, Transport as _};
use nokcam_core::webhook::{
    WebhookKind, WebhookStore, WebhookTarget, enqueue_alert, process_webhooks, test_webhook,
};
use serde::{Deserialize, Serialize};
use tower_http::services::ServeDir;

static P2P_ADDR_JSON: OnceLock<String> = OnceLock::new();
static TURN_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static BOT_STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static BOT_PAUSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct AppState {
    rt: Arc<Mutex<CoreRuntime>>,
    data_dir: PathBuf,
    http_port: u16,
    started_at: Instant,
    seen_events: Mutex<HashSet<String>>,
    pair_failures: Mutex<HashMap<String, (u32, i64)>>,
    p2p: Mutex<Option<Arc<P2pNode>>>,
    bot_credentials: Mutex<Option<(String, i64)>>,
    site_offline: Mutex<bool>,
    health_alerted: Mutex<HashSet<String>>,
    previously_offline: Mutex<HashSet<String>>,
}

#[derive(Serialize)]
struct StatusResponse {
    ok: bool,
    system_id: String,
    epoch: u64,
    device_count: usize,
    pairing_active: bool,
    p2p_running: bool,
    p2p_relay_connected: bool,
    p2p_relay_error: Option<String>,
    p2p_home_relay: Option<String>,
    turn_running: bool,
    bot_running: bool,
    bot_paused: bool,
}

fn vps_relay_options() -> P2pRelayOptions {
    let clean = |key: &str| {
        std::env::var(key)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    P2pRelayOptions {
        relay_url: clean("NOKCAM_RELAY_URL"),
        relay_token: clean("NOKCAM_RELAY_TOKEN"),
    }
}

fn vps_ice_servers() -> Vec<IceServerConfig> {
    let Ok(ip) = std::env::var("NOKCAM_TURN_EXTERNAL_IP") else {
        return Vec::new();
    };
    let ip = ip.trim();
    let secret = std::env::var("NOKCAM_TURN_SECRET").unwrap_or_default();
    if ip.is_empty() || secret.trim().is_empty() {
        return Vec::new();
    }
    let user = std::env::var("NOKCAM_TURN_USER").unwrap_or_else(|_| "nokcam".into());
    vec![IceServerConfig {
        urls: vec![format!("stun:{ip}:3478"), format!("turn:{ip}:3478")],
        username: user,
        credential: secret,
    }]
}

#[derive(Deserialize)]
struct PairRequest {
    code: String,
    name: String,
    public_key: String,
    #[serde(default)]
    p2p_addr: Option<String>,
    #[serde(default)]
    role: Option<DeviceRole>,
    #[serde(default)]
    zone: Option<String>,
    #[serde(default)]
    profile: Option<String>,
}

#[derive(Deserialize)]
struct EventRequest {
    device_id: String,
    #[serde(default)]
    event_seq: u64,
    kind: String,
    #[serde(default)]
    thumb_b64: String,
}

#[derive(Deserialize)]
struct BotConfigRequest {
    token: String,
    owner_chat_id: i64,
    #[serde(default)]
    place: Option<String>,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn persist_rt(state: &AppState) {
    if let Ok(rt) = state.rt.lock() {
        if let Err(e) = rt.persist() {
            eprintln!("Ошибка сохранения состояния ядра: {e}");
        }
    }
}

fn load_runtime(data_dir: &Path) -> CoreRuntime {
    let root = data_dir.join("events");
    match CoreRuntime::open(&root) {
        Ok(mut rt) => {
            rt.devices.local_model = "VPS (Docker)".to_string();
            rt.devices.local_free_storage_mb = free_disk_mb(data_dir);
            let _ = rt.persist();
            rt
        }
        Err(e) => {
            eprintln!("Не удалось открыть CoreRuntime в {}: {e}", root.display());
            CoreRuntime::open(&root).expect("каталог данных доступен")
        }
    }
}

fn free_disk_mb(path: &Path) -> u64 {
    std::process::Command::new("df")
        .arg("-k")
        .arg(path)
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .and_then(|s| {
            s.lines()
                .nth(1)
                .and_then(|l| l.split_whitespace().nth(3).map(str::to_string))
        })
        .and_then(|kb| kb.parse::<u64>().ok())
        .map(|kb| kb / 1024)
        .unwrap_or(0)
}

fn host_metrics(data_dir: &Path, started_at: Instant) -> HostMetrics {
    let uptime_secs = std::fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split_whitespace().next().map(str::to_string))
        .and_then(|v| v.parse::<f64>().ok())
        .map(|v| v as u64)
        .unwrap_or_else(|| started_at.elapsed().as_secs());
    let ram_available_mb = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("MemAvailable:"))
                .and_then(|l| l.split_whitespace().nth(1).map(str::to_string))
        })
        .and_then(|kb| kb.parse::<u64>().ok())
        .map(|kb| kb / 1024)
        .unwrap_or(0);
    let load_avg = std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|s| s.split_whitespace().next().map(str::to_string))
        .unwrap_or_else(|| "—".to_string());
    HostMetrics {
        model: "VPS (Docker)".to_string(),
        uptime_secs,
        ram_available_mb,
        disk_free_mb: free_disk_mb(data_dir),
        load_avg,
    }
}

fn err_json(code: StatusCode, msg: &str) -> Response {
    (code, Json(serde_json::json!({"ok": false, "error": msg}))).into_response()
}

/// Sends a service alert to the owner from the server watchdog (no-op if no bot is configured).
fn send_owner_telegram(state: &AppState, text: &str) {
    let creds = state.bot_credentials.lock().ok().and_then(|c| c.clone());
    if let Some((token, chat_id)) = creds {
        let transport = HttpTransport::new(token);
        if let Err(e) = transport.call(
            "sendMessage",
            &serde_json::json!({"chat_id": chat_id, "text": text}),
        ) {
            eprintln!("Не удалось отправить сервисное уведомление в Telegram: {e}");
        }
    }
}

fn spawn_bot(state: &Arc<AppState>, token: String, owner_chat_id: i64, place: String) -> bool {
    if BOT_STARTED.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return true;
    }
    if let Ok(mut creds) = state.bot_credentials.lock() {
        *creds = Some((token.clone(), owner_chat_id));
    }
    let rt = Arc::clone(&state.rt);
    let bot_state = Arc::clone(state);
    let data_dir = state.data_dir.clone();
    let started_at = state.started_at;
    std::thread::Builder::new()
        .name("nokcam-hub-bot".into())
        .spawn(move || {
            let metrics_dir = data_dir.clone();
            let metrics = Arc::new(move || host_metrics(&metrics_dir, started_at));
            let dialer = Arc::new(move |device_id: &str, p2p_addr: &str| {
                bot_state.p2p.lock().ok().and_then(|slot| {
                    slot.as_ref()
                        .and_then(|node| node.dial_peer(device_id, p2p_addr).ok())
                })
            });
            let mut hub = HubBot::new(
                HttpTransport::new(token),
                rt,
                owner_chat_id,
                &place,
                metrics,
            )
            .with_peer_dialer(dialer);
            let _ = hub.bot().transport().configure_menu();
            let mut offset = 0i64;
            loop {
                if BOT_PAUSED.load(std::sync::atomic::Ordering::Relaxed) {
                    // A newer epoch on the Android head node took over while the VPS was unreachable.
                    std::thread::sleep(Duration::from_secs(2));
                    continue;
                }
                match hub.bot().transport().get_updates(offset) {
                    Ok(updates) => {
                        if let Some(last) = updates.last() {
                            offset = last.update_id + 1;
                        }
                        hub.handle_updates(&updates, now_ms());
                    }
                    Err(e) => {
                        eprintln!("Ошибка опроса Telegram на VPS: {e}");
                        std::thread::sleep(Duration::from_secs(5));
                    }
                }
            }
        })
        .is_ok()
}

async fn get_status(State(state): State<Arc<AppState>>) -> Json<StatusResponse> {
    let rt = state.rt.lock().expect("ядро не отравлено");
    let reg = &rt.devices;
    let p2p_status = state
        .p2p
        .lock()
        .ok()
        .and_then(|slot| slot.as_ref().map(|node| node.status()));
    Json(StatusResponse {
        ok: true,
        system_id: reg.system_id.clone(),
        epoch: reg.current_epoch,
        device_count: reg.devices.len(),
        pairing_active: reg.pairing_active(now_ms()),
        p2p_running: P2P_ADDR_JSON.get().is_some(),
        p2p_relay_connected: p2p_status
            .as_ref()
            .map(|s| s.relay_connected)
            .unwrap_or(false),
        p2p_relay_error: p2p_status.as_ref().and_then(|s| s.relay_error.clone()),
        p2p_home_relay: p2p_status.and_then(|s| s.home_relay),
        turn_running: TURN_RUNNING.load(std::sync::atomic::Ordering::Relaxed),
        bot_running: BOT_STARTED.load(std::sync::atomic::Ordering::Relaxed),
        bot_paused: BOT_PAUSED.load(std::sync::atomic::Ordering::Relaxed),
    })
}

async fn get_devices(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let rt = state.rt.lock().expect("ядро не отравлено");
    Json(
        serde_json::json!({"ok": true, "devices": rt.devices.devices, "epoch": rt.devices.current_epoch}),
    )
}

fn live_p2p_addr(state: &AppState) -> String {
    state
        .p2p
        .lock()
        .ok()
        .and_then(|slot| {
            slot.as_ref()
                .and_then(|node| node.endpoint_addr_json().ok())
        })
        .or_else(|| P2P_ADDR_JSON.get().cloned())
        .unwrap_or_default()
}

async fn create_offer(State(state): State<Arc<AppState>>) -> Response {
    let (system_id, offer) = {
        let mut rt = state.rt.lock().expect("ядро не отравлено");
        let offer = rt.devices.create_pairing_offer(now_ms());
        (rt.devices.system_id.clone(), offer)
    };
    persist_rt(&state);
    let p2p_addr = live_p2p_addr(&state);
    Json(serde_json::json!({
        "ok": true,
        "v": 1,
        "sys": system_id,
        "port": state.http_port,
        "code": offer.code,
        "expires_at_ms": offer.expires_at_ms,
        "p2p": p2p_addr,
    }))
    .into_response()
}

async fn pair(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(req): Json<PairRequest>,
) -> Response {
    let ip = addr.ip().to_string();
    let now = now_ms();
    {
        let mut fails = state.pair_failures.lock().expect("счётчик не отравлен");
        if let Some((count, locked_until)) = fails.get(&ip) {
            if *locked_until > now {
                return err_json(
                    StatusCode::TOO_MANY_REQUESTS,
                    "SEC-01: Повторите через 5 минут",
                );
            }
            if *count >= 10 {
                fails.insert(ip.clone(), (0, now + 300_000));
                return err_json(
                    StatusCode::TOO_MANY_REQUESTS,
                    "SEC-01: Повторите через 5 минут",
                );
            }
        }
    }
    let zone = req.zone.unwrap_or_else(|| "Основная".to_string());
    let result = {
        let mut rt = state.rt.lock().expect("ядро не отравлено");
        rt.devices
            .accept_pairing(
                PairingRequest {
                    code: &req.code,
                    device_name: &req.name,
                    public_key: &req.public_key,
                    address: Some(ip.clone()),
                    p2p_addr: req.p2p_addr,
                    profile: req.profile.and_then(|p| serde_json::from_str(&p).ok()),
                    role: req.role.unwrap_or_default(),
                    zone,
                },
                now,
            )
            .map(|(peer, mut ticket)| {
                if let Some(cfg) = ticket.config.as_mut() {
                    cfg.ice_servers = vps_ice_servers();
                }
                (peer, ticket)
            })
    };
    match result {
        Ok((peer, ticket)) => {
            state.pair_failures.lock().expect("счётчик").remove(&ip);
            persist_rt(&state);
            Json(serde_json::json!({
                "ok": true,
                "device": peer,
                "ticket": ticket,
                "hub_p2p": live_p2p_addr(&state),
            }))
            .into_response()
        }
        Err(e) => {
            let mut fails = state.pair_failures.lock().expect("счётчик");
            let entry = fails.entry(ip).or_insert((0, 0));
            entry.0 += 1;
            err_json(StatusCode::FORBIDDEN, &e)
        }
    }
}

async fn ping(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let rt = state.rt.lock().expect("ядро не отравлено");
    Json(serde_json::json!({
        "ok": true,
        "epoch": rt.devices.current_epoch,
        "successor_order": rt.devices.successor_order,
    }))
}

/// POST /ping от Android-камеры: телеметрия, состояние охраны и P2P-адрес.
async fn ping_post(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<serde_json::Value>,
) -> Response {
    let token = headers
        .get("x-nokcam-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let now = now_ms();
    let mut auto_arm = None;
    let mut unauthorized_name = None;
    {
        let mut rt = state.rt.lock().expect("ядро не отравлено");
        if rt.devices.shared_secret.is_empty() || token != rt.devices.shared_secret {
            return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
        }
        let dev_id = req.get("device_id").and_then(|v| v.as_str()).unwrap_or("");
        if dev_id.is_empty() {
            return err_json(StatusCode::BAD_REQUEST, "device_id обязателен");
        }
        if let Some(p2p) = req.get("p2p_addr").and_then(|v| v.as_str()) {
            rt.devices.update_peer_p2p_addr(dev_id, p2p, now);
        }
        if let Some(telemetry) = req.get("telemetry") {
            if let Ok(t) = serde_json::from_value(telemetry.clone()) {
                rt.devices.update_peer_telemetry(dev_id, t);
            }
        }
        if let Some(armed) = req.get("guard_armed").and_then(|v| v.as_bool()) {
            if !armed
                && req
                    .get("local_disarm_allowed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
            {
                rt.devices.set_peer_manual_guard(dev_id, true);
            }
            let changed = rt.devices.update_peer_guard(dev_id, armed, now);
            if changed
                && !armed
                && rt.devices.guard_intent_armed
                && matches!(rt.guard, nokcam_core::runtime::GuardMode::Armed { .. })
            {
                let manual = rt
                    .devices
                    .devices
                    .iter()
                    .any(|d| d.id == dev_id && d.manual_disarmed);
                if !manual {
                    rt.note_unauthorized_disarm(dev_id, now);
                    unauthorized_name = rt
                        .devices
                        .devices
                        .iter()
                        .find(|d| d.id == dev_id)
                        .map(|d| d.name.clone());
                }
            }
            if !armed && rt.devices.should_auto_arm_peer(dev_id, true) {
                auto_arm = rt
                    .devices
                    .devices
                    .iter()
                    .find(|d| d.id == dev_id)
                    .map(|d| (d.id.clone(), d.address.clone()));
            }
        }
        let _ = rt.persist();
    }
    if let Some((dev_id, Some(addr))) = auto_arm {
        let secret = state
            .rt
            .lock()
            .map(|rt| rt.devices.shared_secret.clone())
            .unwrap_or_default();
        std::thread::spawn(move || {
            let _ = ureq::post(&format!("http://{addr}:47833/remote/guard"))
                .header("X-Nokcam-Token", &secret)
                .header("Content-Type", "application/json")
                .send(
                    serde_json::json!({"armed": true, "device_id": dev_id})
                        .to_string()
                        .as_bytes(),
                );
        });
    }
    if let Some(name) = unauthorized_name {
        eprintln!("Предупреждение: камера «{name}» снята с охраны без команды владельца");
    }
    ping(State(state)).await.into_response()
}

async fn configure_bot(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<BotConfigRequest>,
) -> Response {
    let token = headers
        .get("x-nokcam-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let (secret, default_place) = {
        let rt = state.rt.lock().expect("ядро не отравлено");
        (
            rt.devices.shared_secret.clone(),
            rt.settings.place_name.clone(),
        )
    };
    if secret.is_empty() || token != secret {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if req.token.trim().is_empty() || req.owner_chat_id == 0 {
        return err_json(StatusCode::BAD_REQUEST, "Нужны token и owner_chat_id");
    }
    let place = req.place.unwrap_or(default_place);
    if spawn_bot(&state, req.token, req.owner_chat_id, place) {
        Json(serde_json::json!({"ok": true})).into_response()
    } else {
        err_json(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Не удалось запустить поток бота",
        )
    }
}

/// Periodic push from the Android head node so the VPS reflects live camera telemetry and guard state.
#[derive(Deserialize)]
struct HubSyncRequest {
    peers: Vec<PeerDevice>,
    #[serde(default)]
    guard_armed: Option<bool>,
    #[serde(default)]
    leader_epoch: Option<u64>,
    #[serde(default)]
    snapshot: Option<HubSnapshot>,
}

fn check_token(state: &AppState, headers: &HeaderMap) -> bool {
    let token = headers
        .get("x-nokcam-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    state
        .rt
        .lock()
        .map(|rt| !rt.devices.shared_secret.is_empty() && token == rt.devices.shared_secret)
        .unwrap_or(false)
}

async fn get_webhooks(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_token(&state, &headers) {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let store = WebhookStore::new(&state.data_dir);
    let wh = store.load();
    let statuses = store.status(&wh, None);
    Json(serde_json::json!({"ok": true, "webhooks": statuses})).into_response()
}

#[derive(Deserialize)]
struct WebhookUpsert {
    name: String,
    url: String,
    kind: WebhookKind,
    #[serde(default)]
    signing_secret: Option<String>,
}

async fn add_webhook(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<WebhookUpsert>,
) -> Response {
    if !check_token(&state, &headers) {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if !(req.url.starts_with("https://")
        || req.url.starts_with("http://127.0.0.1")
        || req.url.starts_with("http://192.168.")
        || req.url.starts_with("http://10."))
    {
        return err_json(
            StatusCode::BAD_REQUEST,
            "Webhook URL must be HTTPS or a private LAN address",
        );
    }
    let target = WebhookTarget {
        id: format!("wh-{}", now_ms()),
        name: if req.name.trim().is_empty() {
            req.kind.label().to_string()
        } else {
            req.name.trim().to_string()
        },
        url: req.url.trim().to_string(),
        kind: req.kind,
        signing_secret: req.signing_secret.filter(|s| !s.trim().is_empty()),
        enabled: true,
    };
    if let Err(e) = test_webhook(&target) {
        return err_json(StatusCode::BAD_GATEWAY, &e);
    }
    let store = WebhookStore::new(&state.data_dir);
    let mut wh = store.load();
    wh.targets.retain(|t| t.url != target.url);
    wh.targets.push(target);
    if let Err(e) = store.save(&wh) {
        return err_json(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    Json(serde_json::json!({"ok": true})).into_response()
}

#[derive(Deserialize)]
struct WebhookDelete {
    id: String,
}

async fn delete_webhook(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<WebhookDelete>,
) -> Response {
    if !check_token(&state, &headers) {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let store = WebhookStore::new(&state.data_dir);
    let mut wh = store.load();
    wh.targets.retain(|t| t.id != req.id);
    wh.queue.retain(|q| q.target_id != req.id);
    let _ = store.save(&wh);
    Json(serde_json::json!({"ok": true})).into_response()
}

async fn get_buffer_status(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_token(&state, &headers) {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let store = MediaBufferStore::new(&state.data_dir);
    let bstate = store.load();
    let status = store.status(&bstate);
    // Считаем фактический размер файлов на диске (включая недописанные .part).
    let mut disk_bytes = 0u64;
    if let Ok(rd) = std::fs::read_dir(store.files_dir()) {
        for entry in rd.flatten() {
            if let Ok(m) = entry.metadata() {
                if m.is_file() {
                    disk_bytes += m.len();
                }
            }
        }
    }
    Json(serde_json::json!({
        "ok": true,
        "buffer": status,
        "disk_bytes": disk_bytes,
    }))
    .into_response()
}

async fn get_buffer_config(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_token(&state, &headers) {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let bstate = MediaBufferStore::new(&state.data_dir).load();
    Json(serde_json::json!({"ok": true, "config": bstate.config})).into_response()
}

async fn set_buffer_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(cfg): Json<nokcam_core::mediabuffer::MediaBufferConfig>,
) -> Response {
    if !check_token(&state, &headers) {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if !(50..=20_480).contains(&cfg.max_buffer_mb) || !(50..=95).contains(&cfg.max_disk_pct) {
        return err_json(
            StatusCode::BAD_REQUEST,
            "Buffer quota must be 50..20480 MB and disk limit 50..95%",
        );
    }
    let store = MediaBufferStore::new(&state.data_dir);
    let mut bstate = store.load();
    bstate.config = cfg;
    if let Err(e) = store.save(&bstate) {
        return err_json(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    Json(serde_json::json!({"ok": true})).into_response()
}

async fn ingest_buffer_media(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    if !check_token(&state, &headers) {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if body.is_empty() || body.len() > 32 * 1024 * 1024 {
        return err_json(
            StatusCode::BAD_REQUEST,
            "Media payload must be 1 byte..32 MB",
        );
    }
    let kind = match headers
        .get("x-nokcam-media-kind")
        .and_then(|v| v.to_str().ok())
    {
        Some("video") => MediaKind::Video,
        _ => MediaKind::Snapshot,
    };
    let sha = headers
        .get("x-nokcam-sha256")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let fname = headers
        .get("x-nokcam-filename")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("upload.bin")
        .to_string();
    let root = state.data_dir.clone();
    let inbox = state.data_dir.join("media_inbox");
    if let Err(e) = std::fs::create_dir_all(&inbox) {
        return err_json(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
    }
    let safe_ext = Path::new(&fname)
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| {
            s.chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(8)
                .collect::<String>()
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "bin".to_string());
    let tmp = inbox.join(format!("{}.{}", now_ms(), safe_ext));
    if let Err(e) = std::fs::write(&tmp, &body) {
        return err_json(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
    }
    let res = tokio::task::spawn_blocking(move || {
        let store = MediaBufferStore::new(&root);
        let mut bstate = store.load();
        let r = store.ingest(&mut bstate, &tmp, kind, sha.as_deref(), now_ms());
        let _ = std::fs::remove_file(&tmp);
        r.inspect(|_| {
            let _ = store.save(&bstate);
        })
    })
    .await;
    match res {
        Ok(Ok(item)) => Json(serde_json::json!({"ok": true, "id": item.id, "sha256": item.sha256}))
            .into_response(),
        Ok(Err(e)) => err_json(StatusCode::BAD_REQUEST, &e),
        Err(e) => err_json(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn hub_sync(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<HubSyncRequest>,
) -> Response {
    let token = headers
        .get("x-nokcam-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let now = now_ms();
    {
        let mut rt = state.rt.lock().expect("ядро не отравлено");
        if rt.devices.shared_secret.is_empty() || token != rt.devices.shared_secret {
            return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
        }
        // If the Android head node reclaimed the bot while this VPS was asleep/unreachable,
        // its epoch is strictly newer: adopt the fresh snapshot and step down as bot poller.
        if let (Some(epoch), Some(snap)) = (req.leader_epoch, req.snapshot)
            && epoch > rt.devices.current_epoch
        {
            match import_hub_snapshot(&mut rt, &snap, now) {
                Ok(count) => {
                    BOT_PAUSED.store(true, std::sync::atomic::Ordering::Relaxed);
                    println!(
                        "Эпоха Android-хаба новее ({epoch}) — VPS переходит в резерв ({count} камер)"
                    );
                }
                Err(e) => eprintln!("Не удалось принять новую эпоху хаба: {e}"),
            }
        }
        for peer in req.peers {
            if rt.devices.import_peer_directory(vec![peer.clone()]) > 0 {
                if peer.guard_known {
                    rt.devices
                        .update_peer_guard(&peer.id, peer.guard_armed, now);
                }
                if let Some(telemetry) = peer.telemetry {
                    rt.devices.update_peer_telemetry(&peer.id, telemetry);
                }
            }
        }
        if let Some(armed) = req.guard_armed {
            let changed = match (armed, rt.guard) {
                (true, GuardMode::Off) => rt.arm_now_with_reason(now, "hub_sync").is_ok(),
                (false, GuardMode::Armed { .. } | GuardMode::Arming { .. }) => {
                    rt.disarm_with_reason(now, "hub_sync").is_ok()
                }
                _ => false,
            };
            if changed {
                rt.devices.guard_intent_armed = armed;
            }
        }
        let _ = rt.persist();
    }
    let relay = vps_relay_options();
    Json(serde_json::json!({
        "ok": true,
        "relay_url": relay.relay_url,
        "relay_token": relay.relay_token,
        "ice_servers": vps_ice_servers(),
    }))
    .into_response()
}

#[derive(Deserialize)]
struct HubDelegateRequest {
    snapshot: HubSnapshot,
}

/// Hands the bot back to the VPS once it is reachable again (VPS is the senior node in the chain).
async fn hub_delegate(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<HubDelegateRequest>,
) -> Response {
    let token = headers
        .get("x-nokcam-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let now = now_ms();
    let mut rt = state.rt.lock().expect("ядро не отравлено");
    if rt.devices.shared_secret.is_empty() || token != rt.devices.shared_secret {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    match import_hub_snapshot(&mut rt, &req.snapshot, now) {
        Ok(count) => {
            BOT_PAUSED.store(false, std::sync::atomic::Ordering::Relaxed);
            println!("Управление ботом возвращено на VPS ({count} камер)");
            Json(serde_json::json!({"ok": true})).into_response()
        }
        Err(e) => err_json(StatusCode::BAD_REQUEST, &e),
    }
}

async fn post_event(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<EventRequest>,
) -> Response {
    let token = headers
        .get("x-nokcam-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    {
        let mut rt = state.rt.lock().expect("ядро не отравлено");
        if rt.devices.shared_secret.is_empty() || token != rt.devices.shared_secret {
            return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
        }
        if !rt.devices.devices.iter().any(|d| d.id == req.device_id) {
            return err_json(StatusCode::FORBIDDEN, "Устройство отвязано от системы");
        }
        rt.devices.mark_seen(&req.device_id, now_ms());
    }
    if req.event_seq > 0 {
        let key = format!("{}:{}", req.device_id, req.event_seq);
        let mut seen = state.seen_events.lock().expect("dedup не отравлен");
        if !seen.insert(key) {
            return Json(serde_json::json!({"ok": true, "duplicate": true})).into_response();
        }
    }
    let now = now_ms();
    if !req.thumb_b64.is_empty() {
        if let Ok(bytes) = B64.decode(&req.thumb_b64) {
            let thumbs = state.data_dir.join("thumbs");
            let _ = std::fs::create_dir_all(&thumbs);
            let _ = std::fs::write(thumbs.join(format!("{}.jpg", req.device_id)), bytes);
        }
    }
    persist_rt(&state);
    let line = serde_json::json!({
        "device_id": req.device_id,
        "event_seq": req.event_seq,
        "kind": req.kind,
        "ts": now,
    });
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(state.data_dir.join("events.jsonl"))
    {
        let _ = writeln!(file, "{line}");
    }
    Json(serde_json::json!({"ok": true})).into_response()
}

async fn recent_events(State(state): State<Arc<AppState>>) -> Response {
    let raw = std::fs::read_to_string(state.data_dir.join("events.jsonl")).unwrap_or_default();
    let items: Vec<&str> = raw.lines().rev().take(50).collect();
    Json(serde_json::json!({"ok": true, "events": items})).into_response()
}

#[tokio::main]
async fn main() {
    let _ = env_logger::try_init();
    let args: Vec<String> = std::env::args().collect();
    let port: u16 = args
        .windows(2)
        .find(|w| w[0] == "--port")
        .and_then(|w| w[1].parse().ok())
        .unwrap_or(8080);
    let data_dir = PathBuf::from(
        args.windows(2)
            .find(|w| w[0] == "--data-dir")
            .map(|w| w[1].clone())
            .unwrap_or_else(|| "./nokcam_data".to_string()),
    );
    let ui_dir = PathBuf::from(
        args.windows(2)
            .find(|w| w[0] == "--ui-dir")
            .map(|w| w[1].clone())
            .unwrap_or_else(|| "../../ui".to_string()),
    );
    std::fs::create_dir_all(&data_dir).expect("каталог данных доступен для записи");

    let turn_secret = args
        .windows(2)
        .find(|w| w[0] == "--turn-secret")
        .map(|w| w[1].clone())
        .or_else(|| std::env::var("NOKCAM_TURN_SECRET").ok())
        .filter(|s| !s.trim().is_empty());
    let _turn_handle = if let Some(secret) = turn_secret {
        let turn_port = args
            .windows(2)
            .find(|w| w[0] == "--turn-port")
            .and_then(|w| w[1].parse().ok())
            .unwrap_or(3478);
        let public_ip = args
            .windows(2)
            .find(|w| w[0] == "--turn-public-ip")
            .and_then(|w| w[1].parse().ok())
            .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
        let turn_user = args
            .windows(2)
            .find(|w| w[0] == "--turn-user")
            .map(|w| w[1].clone())
            .unwrap_or_else(|| "nokcam".to_string());
        match turn_server::start_turn_server(turn_port, public_ip, turn_user, secret).await {
            Ok(server) => {
                TURN_RUNNING.store(true, std::sync::atomic::Ordering::Relaxed);
                Some(server)
            }
            Err(e) => {
                eprintln!("Встроенный TURN не запущен: {e}");
                None
            }
        }
    } else {
        None
    };

    let rt = Arc::new(Mutex::new(load_runtime(&data_dir)));
    let initial_offline: HashSet<String> = {
        let guard = rt.lock().expect("ядро не отравлено");
        guard
            .devices
            .devices
            .iter()
            .filter(|d| !d.online && d.role != DeviceRole::Console)
            .map(|d| d.id.clone())
            .collect()
    };
    let state = Arc::new(AppState {
        rt,
        data_dir: data_dir.clone(),
        http_port: port,
        started_at: Instant::now(),
        seen_events: Mutex::new(HashSet::new()),
        pair_failures: Mutex::new(HashMap::new()),
        p2p: Mutex::new(None),
        bot_credentials: Mutex::new(None),
        site_offline: Mutex::new(false),
        health_alerted: Mutex::new(HashSet::new()),
        previously_offline: Mutex::new(initial_offline),
    });

    // Import the Android head-node snapshot written by SshDeployer into .env over SSH (B7).
    if let Ok(raw_b64) = std::env::var("NOKCAM_HUB_IMPORT_B64") {
        if !raw_b64.trim().is_empty() {
            match B64.decode(raw_b64.trim()) {
                Ok(bytes) => match serde_json::from_slice::<HubSnapshot>(&bytes) {
                    Ok(snap) => {
                        let mut rt = state.rt.lock().expect("ядро не отравлено");
                        match import_hub_snapshot(&mut rt, &snap, now_ms()) {
                            Ok(count) => {
                                println!("Импортирован реестр головного узла: камер {count}")
                            }
                            Err(e) => eprintln!("Не удалось импортировать снимок хаба: {e}"),
                        }
                    }
                    Err(e) => eprintln!("Некорректный JSON снимка хаба: {e}"),
                },
                Err(e) => eprintln!("Некорректный Base64 снимка хаба: {e}"),
            }
        }
    }

    if let (Ok(tg_token), Ok(owner_id)) = (
        std::env::var("NOKCAM_TG_TOKEN"),
        std::env::var("NOKCAM_TG_OWNER_ID"),
    ) {
        if !tg_token.trim().is_empty() {
            if let Ok(owner_chat_id) = owner_id.parse::<i64>() {
                let place = state
                    .rt
                    .lock()
                    .map(|rt| rt.settings.place_name.clone())
                    .unwrap_or_default();
                spawn_bot(&state, tg_token, owner_chat_id, place);
            }
        }
    }

    let p2p_dir = data_dir.clone();
    let p2p_state = Arc::clone(&state);
    let allow_state = Arc::clone(&state);
    tokio::task::spawn_blocking(move || {
        let allow: nokcam_core::p2p::PeerAllowlist = Arc::new(move |peer_id| {
            let rt = allow_state.rt.lock().expect("ядро не отравлено");
            rt.devices.pairing_active(now_ms())
                || rt.devices.devices.iter().any(|d| d.public_key == peer_id)
        });
        // Incoming QUIC streams from Android cameras must reach the local HTTP API on `port`.
        match P2pNode::start_with_relays(&p2p_dir, None, port, allow, vps_relay_options()) {
            Ok(node) => {
                if let Ok(addr) = node.endpoint_addr_json() {
                    let _ = P2P_ADDR_JSON.set(addr);
                }
                println!("P2P-узел запущен: {}", node.endpoint_id());
                if let Ok(mut slot) = p2p_state.p2p.lock() {
                    *slot = Some(Arc::new(node));
                }
            }
            Err(e) => eprintln!("P2P-узел не запущен: {e}"),
        }
    });

    // Mark cameras offline when their periodic sync stops for more than 45 s,
    // and watch for site-wide outages (dead man's switch) and camera health.
    let watchdog_state = Arc::clone(&state);
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(10));
        let mut last_cloud_check_ms = 0i64;
        loop {
            ticker.tick().await;
            let now = now_ms();
            let mut notices: Vec<String> = Vec::new();
            {
                let mut rt = watchdog_state.rt.lock().expect("ядро не отравлено");
                let stale: Vec<String> = rt
                    .devices
                    .devices
                    .iter()
                    .filter(|d| {
                        d.online
                            && d.role != DeviceRole::Console
                            && d.last_seen_ms > 0
                            && now - d.last_seen_ms > 45_000
                    })
                    .map(|d| d.id.clone())
                    .collect();
                if !stale.is_empty() {
                    for id in &stale {
                        rt.devices.mark_offline(id);
                    }
                    let _ = rt.persist();
                    println!(
                        "Узлы без связи >45 с переведены в офлайн: {}",
                        stale.join(", ")
                    );
                }

                let peers: Vec<&nokcam_core::devices::PeerDevice> = rt
                    .devices
                    .devices
                    .iter()
                    .filter(|d| d.role != DeviceRole::Console)
                    .collect();
                let currently_offline: HashSet<String> = peers
                    .iter()
                    .filter(|d| !d.online)
                    .map(|d| d.id.clone())
                    .collect();
                if let Ok(mut prev) = watchdog_state.previously_offline.lock() {
                    for id in currently_offline.difference(&prev) {
                        if let Some(d) = peers.iter().find(|d| &d.id == id) {
                            notices.push(format!("⚠️ Камера «{}» потеряла связь.", d.name));
                        }
                    }
                    for id in prev.difference(&currently_offline) {
                        if let Some(d) = peers.iter().find(|d| &d.id == id) {
                            notices.push(format!("✅ Камера «{}» снова на связи.", d.name));
                        }
                    }
                    *prev = currently_offline;
                }
                let all_offline = !peers.is_empty() && peers.iter().all(|d| !d.online);
                let last_seen = peers.iter().map(|d| d.last_seen_ms).max().unwrap_or(0);
                if let Ok(mut offline) = watchdog_state.site_offline.lock() {
                    if all_offline && last_seen > 0 && now - last_seen > 60_000 && !*offline {
                        *offline = true;
                        notices.push(
                            "⚠️ Объект полностью потерял связь с VPS — возможен обрыв питания или интернета у провайдера.".to_string(),
                        );
                    } else if !all_offline && *offline {
                        *offline = false;
                        notices.push("✅ Связь с объектом восстановлена.".to_string());
                    }
                }

                if let Ok(mut alerted) = watchdog_state.health_alerted.lock() {
                    for d in &peers {
                        let Some(t) = &d.telemetry else { continue };
                        let disk_key = format!("disk:{}", d.id);
                        if d.online && t.free_storage_mb.is_some_and(|mb| mb < 500) {
                            if alerted.insert(disk_key) {
                                notices.push(format!(
                                    "💾 У камеры «{}» заканчивается место: {} МБ",
                                    d.name,
                                    t.free_storage_mb.unwrap_or(0)
                                ));
                            }
                        } else {
                            alerted.remove(&disk_key);
                        }
                        let temp_key = format!("temp:{}", d.id);
                        if d.online && t.temp_c.is_some_and(|c| c >= 45.0) {
                            if alerted.insert(temp_key) {
                                notices.push(format!(
                                    "🌡 Камера «{}» перегревается: {:.1} °C",
                                    d.name,
                                    t.temp_c.unwrap_or(0.0)
                                ));
                            }
                        } else if t.temp_c.is_none_or(|c| c < 42.0) {
                            alerted.remove(&temp_key);
                        }
                    }
                }
            }
            // Check cloud storage pool health every 15 minutes on the VPS.
            if now - last_cloud_check_ms >= 15 * 60_000 {
                last_cloud_check_ms = now;
                let bstore = nokcam_core::backup::BackupStore::new(&watchdog_state.data_dir);
                let mut bstate = bstore.load();
                for alert in nokcam_core::backup::check_pool_health(&mut bstate, now, 15 * 60_000) {
                    notices.push(format!("☁️ {}", alert.message));
                }
            }
            if !notices.is_empty() {
                send_owner_telegram(&watchdog_state, &notices.join("\n"));
            }
            // Deliver pending webhook notifications without blocking the async executor.
            let wh_dir = watchdog_state.data_dir.clone();
            let text = notices.join("\n");
            let _ = tokio::task::spawn_blocking(move || {
                // Store-and-forward буфер медиа: маршрутизация по пулам, догрузка и очистка после подтверждения.
                let mstore = MediaBufferStore::new(&wh_dir);
                let mut mstate = mstore.load();
                if mstate.config.enabled {
                    let bstore = nokcam_core::backup::BackupStore::new(&wh_dir);
                    let mut bstate = bstore.load();
                    let queued = mstore.route_to_cloud(&mut mstate, &mut bstate, now);
                    if queued > 0 {
                        println!("Буфер медиа: поставлено в облачную очередь {queued} файл(ов)");
                    }
                    if !bstate.queue.is_empty() {
                        nokcam_core::backup::process_queue(&bstore, &mut bstate, true, 4, now);
                    }
                    let removed = mstore.cleanup(&mut mstate, &bstate, now);
                    if removed > 0 {
                        let _ = mstore.save(&mstate);
                    }
                }
                let store = WebhookStore::new(wh_dir);
                let mut wh = store.load();
                if !text.is_empty() && !wh.targets.is_empty() {
                    enqueue_alert(&mut wh, "nokcam: событие объекта", &text, "urgent", now);
                }
                if !wh.queue.is_empty() {
                    let (rep, err) = process_webhooks(&store, &mut wh, 4, now);
                    if let Some(e) = err {
                        eprintln!("Вебхук не доставлен: {e}");
                    } else if rep.sent > 0 {
                        println!("Вебхуки: отправлено {}", rep.sent);
                    }
                }
            })
            .await;
        }
    });

    let app = Router::new()
        .route("/api/status", get(get_status))
        .route("/api/devices", get(get_devices))
        .route("/api/pairing/offer", post(create_offer))
        .route("/api/bot/configure", post(configure_bot))
        .route("/api/hub/sync", post(hub_sync))
        .route("/api/hub/delegate", post(hub_delegate))
        .route("/api/events", get(recent_events))
        .route(
            "/api/webhooks",
            get(get_webhooks).post(add_webhook).delete(delete_webhook),
        )
        .route("/api/buffer/status", get(get_buffer_status))
        .route(
            "/api/buffer/config",
            get(get_buffer_config).post(set_buffer_config),
        )
        .route("/api/buffer/ingest", post(ingest_buffer_media))
        .route("/pair", post(pair))
        .route("/event", post(post_event))
        .route("/ping", get(ping).post(ping_post))
        .fallback_service(ServeDir::new(ui_dir))
        .with_state(state);

    let addr = SocketAddr::from(([0, 0, 0, 0], port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .expect("порт свободен");
    println!("nokcam server слушает http://{addr}");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .expect("HTTP-сервер завершился без ошибок");
}
