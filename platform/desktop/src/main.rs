//! Headless nokcam server node (VPS / NAS / Docker) and desktop core testbed (spec sections 4.4, 5.2).
//! Full-featured hub node on CoreRuntime: device registry, pairing, event log, and Telegram bot with VPS status.

mod turn_server;

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use nokcam_core::archive::{ArchiveConfig, ArchiveEntry, ArchiveStore};
use nokcam_core::devices::{DeviceRole, IceServerConfig, PairingRequest, PeerDevice};
use nokcam_core::email::{
    DAILY_DIGEST_INTERVAL_MS, EmailConfig, EmailStore, due_digest, note_email_result, send_email,
};
use nokcam_core::guest::{DEFAULT_GUEST_TTL_SECS, GuestLiveStore, GuestSession};
use nokcam_core::mediabuffer::{MediaBufferStore, MediaKind};
use nokcam_core::p2p::{P2pNode, P2pRelayOptions};
use nokcam_core::runtime::{AlertStatus, CoreRuntime, GuardMode};
use nokcam_core::telegram::hub::{HostMetrics, HubBot, HubSnapshot, import_hub_snapshot};
use nokcam_core::telegram::{HttpTransport, Transport as _};
use nokcam_core::webhook::{
    WebhookKind, WebhookStore, WebhookTarget, enqueue_alert, process_webhooks, test_webhook,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_stream::wrappers::ReceiverStream;
use tower_http::services::ServeDir;

static P2P_ADDR_JSON: OnceLock<String> = OnceLock::new();
static TURN_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static BOT_STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static BOT_PAUSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Maximum silence from the Android head node after a bot takeover before the VPS resumes polling.
const ANDROID_HUB_SYNC_TIMEOUT_MS: i64 = 90_000;

/// Returns true when the VPS paused its bot for a newer Android epoch but the head node went silent.
/// During a planned head-node update (`maintenance_until_ms`), orphan recovery is suppressed until the deadline.
fn android_hub_sync_timed_out(
    bot_paused: bool,
    last_hub_sync_ms: i64,
    maintenance_until_ms: i64,
    now_ms: i64,
) -> bool {
    bot_paused
        && now_ms >= maintenance_until_ms
        && last_hub_sync_ms > 0
        && now_ms.saturating_sub(last_hub_sync_ms) > ANDROID_HUB_SYNC_TIMEOUT_MS
}

struct AppState {
    rt: Arc<Mutex<CoreRuntime>>,
    data_dir: PathBuf,
    http_port: u16,
    started_at: Instant,
    last_hub_sync_ms: std::sync::atomic::AtomicI64,
    maintenance_until_ms: std::sync::atomic::AtomicI64,
    seen_events: Mutex<HashSet<String>>,
    pair_failures: Mutex<HashMap<String, (u32, i64)>>,
    p2p: Mutex<Option<Arc<P2pNode>>>,
    bot_credentials: Mutex<Option<(String, i64)>>,
    site_offline: Mutex<bool>,
    health_alerted: Mutex<HashSet<String>>,
    /// Anti-noise notification engine: camera offline/online transitions pass through it,
    /// so short blips stay in the journal and only persistent outages become one T2 alarm.
    notify: Mutex<nokcam_core::notify::NotifyEngine>,
    guest_live: Mutex<GuestLiveStore>,
}

#[derive(Serialize)]
struct StatusResponse {
    ok: bool,
    version: &'static str,
    protocol_version: u32,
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
    maintenance_until_ms: i64,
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
    #[serde(default)]
    preferred_device_id: Option<String>,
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

fn load_runtime(data_dir: &FsPath) -> CoreRuntime {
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

fn free_disk_mb(path: &FsPath) -> u64 {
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

fn host_metrics(data_dir: &FsPath, started_at: Instant) -> HostMetrics {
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
/// `quiet_reduced` renders the message without sound during quiet hours.
fn send_owner_telegram(state: &AppState, text: &str, quiet_reduced: bool) {
    let creds = state.bot_credentials.lock().ok().and_then(|c| c.clone());
    if let Some((token, chat_id)) = creds {
        let transport = HttpTransport::new(token);
        if let Err(e) = transport.call(
            "sendMessage",
            &serde_json::json!({"chat_id": chat_id, "text": text, "disable_notification": quiet_reduced}),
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
                        for u in &updates {
                            if let Some(cb) = &u.callback_query {
                                eprintln!(
                                    "[hub-bot] callback_query from={} data={}",
                                    cb.from.id, cb.data
                                );
                            }
                        }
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
        version: env!("CARGO_PKG_VERSION"),
        protocol_version: 1,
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
        maintenance_until_ms: state
            .maintenance_until_ms
            .load(std::sync::atomic::Ordering::Relaxed),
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

fn vps_public_host(headers: &HeaderMap) -> Option<String> {
    for key in ["NOKCAM_PUBLIC_HOST", "NOKCAM_TURN_EXTERNAL_IP"] {
        if let Ok(raw) = std::env::var(key) {
            let host = raw.trim().trim_matches(['[', ']']).to_string();
            if !host.is_empty() && host != "127.0.0.1" && host != "localhost" && host != "::1" {
                return Some(host);
            }
        }
    }
    let authority = headers.get(axum::http::header::HOST)?.to_str().ok()?;
    let host = if let Some(rest) = authority.strip_prefix('[') {
        rest.split(']').next()?.to_string()
    } else {
        authority.split(':').next()?.trim().to_string()
    };
    if host.is_empty() || host == "127.0.0.1" || host == "localhost" || host == "::1" {
        None
    } else {
        Some(host)
    }
}

async fn pair(
    State(state): State<Arc<AppState>>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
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
    let parsed_profile = req
        .profile
        .as_deref()
        .and_then(|p| serde_json::from_str::<serde_json::Value>(p).ok());
    let preferred_id = req.preferred_device_id.clone().or_else(|| {
        parsed_profile
            .as_ref()
            .and_then(|v| v.get("preferred_device_id"))
            .and_then(|p| p.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_owned)
    });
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
                    preferred_device_id: preferred_id,
                },
                now,
            )
            .map(|(peer, mut ticket)| {
                if let Some(cfg) = ticket.config.as_mut() {
                    let relay = vps_relay_options();
                    cfg.ice_servers = vps_ice_servers();
                    cfg.relay_url = relay.relay_url;
                    cfg.relay_token = relay.relay_token;
                    cfg.vps_host = vps_public_host(&headers);
                    cfg.vps_active = !BOT_PAUSED.load(std::sync::atomic::Ordering::Relaxed);
                    if let Ok(creds) = state.bot_credentials.lock() {
                        if let Some((token, chat_id)) = creds.as_ref() {
                            cfg.bot_token = Some(token.clone());
                            cfg.owner_chat_id = Some(*chat_id);
                        }
                    }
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
        "peer_health": rt.devices.peer_health,
    }))
}

/// POST /ping from an Android camera: telemetry, guard state, and P2P address.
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
        if let Some(health) = req.get("health") {
            if let Ok(h) =
                serde_json::from_value::<nokcam_core::devices::NodeHealth>(health.clone())
            {
                rt.devices.update_node_health(h);
            }
        }
        if let Some(health_list) = req.get("peer_health") {
            if let Ok(list) =
                serde_json::from_value::<Vec<nokcam_core::devices::NodeHealth>>(health_list.clone())
            {
                for h in list {
                    rt.devices.update_node_health(h);
                }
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
    /// True only when the Android node explicitly reclaims Telegram bot polling after VPS silence.
    #[serde(default)]
    claim_bot: bool,
    #[serde(default)]
    snapshot: Option<HubSnapshot>,
    #[serde(default)]
    peer_health: Vec<nokcam_core::devices::NodeHealth>,
    #[serde(default)]
    active_alerts: Vec<SyncedAlertState>,
}

#[derive(Deserialize)]
struct SyncedAlertState {
    id: String,
    kind: String,
    started_at_ms: i64,
    status: String,
    #[serde(default)]
    message_ids: Vec<(i64, i64)>,
}

/// Only an explicit bot takeover with a strictly newer epoch pauses the VPS poller.
fn should_pause_for_android(claim_bot: bool, incoming_epoch: u64, current_epoch: u64) -> bool {
    claim_bot && incoming_epoch > current_epoch
}

/// A delegation with an older snapshot than the VPS's active claim must not wake a second poller.
fn should_resume_bot_on_delegate(incoming_epoch: u64, current_epoch: u64) -> bool {
    incoming_epoch >= current_epoch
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
    // Calculate the actual size of files on disk (including incomplete .part files).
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

async fn get_email_status(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_token(&state, &headers) {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let store = EmailStore::new(&state.data_dir);
    let est = store.load();
    Json(serde_json::json!({"ok": true, "email": store.public_status(&est)})).into_response()
}

#[derive(Deserialize)]
struct ArchiveSyncRequest {
    entries: Vec<ArchiveEntry>,
}

async fn get_archive_status(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_token(&state, &headers) {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    match ArchiveStore::open(&state.data_dir) {
        Ok(store) => {
            Json(serde_json::json!({"ok": true, "status": store.status()})).into_response()
        }
        Err(e) => err_json(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn set_archive_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(cfg): Json<ArchiveConfig>,
) -> Response {
    if !check_token(&state, &headers) {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if !(10..=10_240).contains(&cfg.max_bytes.div_ceil(1_048_576))
        || !(1..=365).contains(&cfg.ttl_days)
    {
        return err_json(
            StatusCode::BAD_REQUEST,
            "Квота архива 10..10240 МБ, TTL 1..365 дней",
        );
    }
    let store = match ArchiveStore::open(&state.data_dir) {
        Ok(s) => s,
        Err(e) => return err_json(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    };
    if let Err(e) = store.save_config(&cfg) {
        return err_json(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
    }
    Json(serde_json::json!({"ok": true, "status": store.status()})).into_response()
}

async fn sync_archive(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<ArchiveSyncRequest>,
) -> Response {
    if !check_token(&state, &headers) {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    if req.entries.len() > 100 {
        return err_json(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Максимум 100 событий за синхронизацию",
        );
    }
    let now = now_ms();
    let data_dir = state.data_dir.clone();
    let result = tokio::task::spawn_blocking(move || {
        let mut store = ArchiveStore::open(&data_dir)?;
        let cfg = store.load_config();
        if !cfg.enabled {
            return Ok::<_, std::io::Error>(serde_json::json!({"ok": true, "enabled": false, "added": 0}));
        }
        let added = store.append_batch(&req.entries, &cfg, now)?;
        Ok(serde_json::json!({"ok": true, "enabled": true, "added": added, "used_bytes": store.used_bytes}))
    })
    .await;
    match result {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => err_json(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        Err(e) => err_json(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn list_archive(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    axum::extract::Query(params): axum::extract::Query<HashMap<String, String>>,
) -> Response {
    if !check_token(&state, &headers) {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let limit = params
        .get("limit")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(50)
        .min(200);
    match ArchiveStore::open(&state.data_dir) {
        Ok(store) => {
            let items: Vec<_> = store.recent(limit).into_iter().map(|mut e| {
                e.thumb_b64 = if e.thumb_b64.is_empty() { String::new() } else { "/api/archive/thumb/<id>".into() };
                serde_json::json!({
                    "event_id": e.event_id, "device_id": e.device_id, "ts_ms": e.ts_ms,
                    "kind": e.kind, "place": e.place, "reason": e.reason, "has_thumb": !e.thumb_b64.is_empty(),
                })
            }).collect();
            Json(serde_json::json!({"ok": true, "entries": items})).into_response()
        }
        Err(e) => err_json(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

async fn set_email_config(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(mut cfg): Json<EmailConfig>,
) -> Response {
    if !check_token(&state, &headers) {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let store = EmailStore::new(&state.data_dir);
    let mut est = store.load();
    if cfg.password.trim().is_empty() && !est.config.password.is_empty() {
        cfg.password = est.config.password.clone();
    }
    if let Err(e) = cfg.validate() {
        return err_json(StatusCode::BAD_REQUEST, &e);
    }
    est.config = cfg;
    est.retry_after_ms = 0;
    if let Err(e) = store.save(&est) {
        return err_json(StatusCode::INTERNAL_SERVER_ERROR, &e);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(
            state.data_dir.join("email_state.json"),
            std::fs::Permissions::from_mode(0o600),
        );
    }
    Json(serde_json::json!({"ok": true, "email": store.public_status(&est)})).into_response()
}

async fn test_email(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_token(&state, &headers) {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let store = EmailStore::new(&state.data_dir);
    let est = store.load();
    let place = state
        .rt
        .lock()
        .map(|rt| rt.settings.place_name.clone())
        .unwrap_or_else(|_| "Объект".into());
    let result = tokio::task::spawn_blocking(move || {
        send_email(
            &est.config,
            &format!("nokcam: тест почты ({place})"),
            "Почтовые уведомления nokcam настроены и работают.",
        )
    })
    .await;
    let send_res = match result {
        Ok(r) => r,
        Err(e) => Err(format!("Задача SMTP прервана: {e}")),
    };
    let mut est = store.load();
    note_email_result(&mut est, send_res.clone(), now_ms());
    let _ = store.save(&est);
    match send_res {
        Ok(()) => Json(serde_json::json!({"ok": true, "email": store.public_status(&est)}))
            .into_response(),
        Err(e) => err_json(StatusCode::BAD_GATEWAY, &e),
    }
}

fn build_email_digest(state: &AppState, kind: &str, now: i64) -> (String, String) {
    let (place, total, online, offline_names) = {
        let rt = state.rt.lock().expect("ядро не отравлено");
        let cams: Vec<_> = rt
            .devices
            .devices
            .iter()
            .filter(|d| d.role != DeviceRole::Console)
            .collect();
        let online = cams.iter().filter(|d| d.online).count();
        let offline: Vec<String> = cams
            .iter()
            .filter(|d| !d.online)
            .map(|d| d.name.clone())
            .collect();
        (rt.settings.place_name.clone(), cams.len(), online, offline)
    };
    let since = now - DAILY_DIGEST_INTERVAL_MS;
    let events_24h = std::fs::read_to_string(state.data_dir.join("events.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v.get("ts").and_then(|t| t.as_i64()).unwrap_or(0) >= since)
        .count();
    let bstate = nokcam_core::backup::BackupStore::new(&state.data_dir).load();
    let cloud_issues: Vec<String> = bstate
        .targets
        .iter()
        .filter_map(|t| {
            let h = bstate.health.get(&t.id)?;
            if matches!(
                h.status,
                nokcam_core::backup::HealthStatus::Full
                    | nokcam_core::backup::HealthStatus::AuthError
            ) {
                Some(format!("{}: {}", t.name, h.status.label()))
            } else {
                None
            }
        })
        .collect();
    let period = if kind == "weekly" {
        "неделю"
    } else {
        "сутки"
    };
    let subject = format!("nokcam: дайджест за {period} — {place}");
    let mut body = format!(
        "Объект: {place}\nПериод: {period}\nКамер на связи: {online} из {total}\nСобытий за сутки: {events_24h}\n"
    );
    if !offline_names.is_empty() {
        body.push_str(&format!("Нет связи: {}\n", offline_names.join(", ")));
    }
    if !cloud_issues.is_empty() {
        body.push_str(&format!("Проблемы облаков: {}\n", cloud_issues.join(", ")));
    }
    body.push_str(&format!("Время формирования: {} мс", now));
    (subject, body)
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
    let safe_ext = FsPath::new(&fname)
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
        state
            .last_hub_sync_ms
            .store(now, std::sync::atomic::Ordering::Relaxed);
        // If the Android head node reclaimed the bot while this VPS was asleep/unreachable,
        // its epoch is strictly newer: adopt the fresh snapshot and step down as bot poller.
        if req.claim_bot
            && let (Some(epoch), Some(snap)) = (req.leader_epoch, req.snapshot)
            && should_pause_for_android(true, epoch, rt.devices.current_epoch)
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
        if !req.peers.is_empty() {
            let incoming: std::collections::HashSet<&str> =
                req.peers.iter().map(|p| p.id.as_str()).collect();
            // A peer list is authoritative only within a freshness grace: a node that wrongly
            // believes it is the hub (stale role prefs) may push a 1-device snapshot and must
            // not wipe devices that were alive recently. Truly stale duplicates (days old) die.
            let grace_ms = 6 * 3_600_000;
            // Corpses are never re-adopted and never kept: an entry offline for days is a stale
            // duplicate (reinstalled device, old pairing) that some peer keeps resurrecting.
            let corpse_ms = 72 * 3_600_000;
            let before = rt.devices.devices.len();
            rt.devices.devices.retain(|d| {
                let corpse = !d.online && now.saturating_sub(d.last_seen_ms) >= corpse_ms;
                !corpse
                    && (incoming.contains(d.id.as_str())
                        || d.online
                        || now.saturating_sub(d.last_seen_ms) < grace_ms)
            });
            let pruned = before - rt.devices.devices.len();
            if pruned > 0 {
                println!(
                    "Реестр синхронизирован с Android-хабом: удалено устаревших узлов {pruned}"
                );
            }
        }
        for peer in req.peers {
            // Do not re-import registry corpses from a peer that still lists them.
            if !peer.online && now.saturating_sub(peer.last_seen_ms) >= 72 * 3_600_000 {
                continue;
            }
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
        for h in req.peer_health {
            rt.devices.update_node_health(h);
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
        // Merge active alerts from the Android hub so the VPS bot can dismiss camera alerts
        // (including alerts raised before a VPS restart or container update).
        for sa in req.active_alerts {
            let status = match sa.status.as_str() {
                "confirmed" => AlertStatus::Confirmed,
                "false_alarm" => AlertStatus::FalseAlarm,
                "disarmed" => AlertStatus::Disarmed,
                _ => AlertStatus::Active,
            };
            if let Some(existing) = rt.alerts.iter_mut().find(|a| a.id == sa.id) {
                if existing.status != AlertStatus::FalseAlarm {
                    existing.status = status;
                }
                existing.last_seen_ms = existing.last_seen_ms.max(sa.started_at_ms);
                if !sa.message_ids.is_empty() {
                    existing.telegram_messages = sa.message_ids;
                }
            } else {
                rt.alerts.push(nokcam_core::runtime::ActiveAlert {
                    id: sa.id,
                    kind: sa.kind,
                    started_at_ms: sa.started_at_ms,
                    last_seen_ms: sa.started_at_ms,
                    status,
                    snapshot: None,
                    videos: Vec::new(),
                    emergency_recording: false,
                    emergency_since_ms: None,
                    auto_emergency_done: true,
                    changed_cells: [0, 0, 0],
                    hour: 0,
                    base_ratio: 0.0,
                    previous_false_id: None,
                    telegram_messages: sa.message_ids,
                });
            }
        }
        let _ = rt.persist();
    }
    let relay = vps_relay_options();
    let (peer_health, false_alarm_ids) = state
        .rt
        .lock()
        .map(|rt| {
            let ids = rt
                .alerts
                .iter()
                .filter(|a| {
                    a.status == AlertStatus::FalseAlarm && now - a.started_at_ms < 24 * 3_600_000
                })
                .map(|a| a.id.clone())
                .collect::<Vec<_>>();
            (rt.devices.peer_health.clone(), ids)
        })
        .unwrap_or_default();
    Json(serde_json::json!({
        "ok": true,
        "relay_url": relay.relay_url,
        "relay_token": relay.relay_token,
        "ice_servers": vps_ice_servers(),
        "peer_health": peer_health,
        "false_alarm_ids": false_alarm_ids,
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
    state
        .last_hub_sync_ms
        .store(now, std::sync::atomic::Ordering::Relaxed);
    let incoming_epoch = req.snapshot.epoch;
    let current_epoch = rt.devices.current_epoch;
    match import_hub_snapshot(&mut rt, &req.snapshot, now) {
        Ok(count) => {
            let resume = should_resume_bot_on_delegate(incoming_epoch, current_epoch);
            if resume {
                BOT_PAUSED.store(false, std::sync::atomic::Ordering::Relaxed);
                println!("Управление ботом возвращено на VPS ({count} камер)");
            } else {
                println!(
                    "Отклонён возврат бота со старой эпохой {incoming_epoch} (на VPS уже эпоха {current_epoch}) — пауза сохранена"
                );
            }
            Json(serde_json::json!({
                "ok": true,
                "resumed": resume,
                "current_epoch": rt.devices.current_epoch,
            }))
            .into_response()
        }
        Err(e) => err_json(StatusCode::BAD_REQUEST, &e),
    }
}

#[derive(Deserialize)]
struct HubMaintenanceRequest {
    enabled: bool,
    ttl_secs: Option<i64>,
}

/// Opens or closes a planned-update window: the bot is paused cleanly while the Android hub
/// updates the server container over SSH, and the window auto-expires if the updater crashes.
async fn hub_maintenance(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<HubMaintenanceRequest>,
) -> Response {
    let token = headers
        .get("x-nokcam-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let rt = state.rt.lock().expect("ядро не отравлено");
    if rt.devices.shared_secret.is_empty() || token != rt.devices.shared_secret {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    drop(rt);
    let now = now_ms();
    if req.enabled {
        let ttl = req.ttl_secs.unwrap_or(600).clamp(30, 900);
        let until = now + ttl * 1_000;
        state
            .maintenance_until_ms
            .store(until, std::sync::atomic::Ordering::Relaxed);
        BOT_PAUSED.store(true, std::sync::atomic::Ordering::Relaxed);
        state
            .last_hub_sync_ms
            .store(now, std::sync::atomic::Ordering::Relaxed);
        println!("Режим обновления сервера: бот на паузе на {ttl} с");
        Json(serde_json::json!({"ok": true, "maintenance_until_ms": until})).into_response()
    } else {
        state
            .maintenance_until_ms
            .store(0, std::sync::atomic::Ordering::Relaxed);
        BOT_PAUSED.store(false, std::sync::atomic::Ordering::Relaxed);
        println!("Режим обновления сервера завершён — опрос бота возобновлён");
        Json(serde_json::json!({"ok": true, "maintenance_until_ms": 0})).into_response()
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

#[derive(Deserialize)]
struct GuestLiveRequest {
    device_id: String,
    #[serde(default = "default_guest_ttl")]
    ttl_secs: u32,
}

fn default_guest_ttl() -> u32 {
    DEFAULT_GUEST_TTL_SECS
}

#[derive(Deserialize)]
struct GuestRevokeRequest {
    token: String,
}

/// Sends a short HTTP request to the camera's local P2P tunnel and reads the full response.
async fn camera_tunnel_request(
    port: u16,
    method: &str,
    path: &str,
    token: &str,
    body: &str,
) -> Result<(u16, Vec<u8>), String> {
    let stream = tokio::time::timeout(
        Duration::from_secs(6),
        tokio::net::TcpStream::connect(("127.0.0.1", port)),
    )
    .await
    .map_err(|_| "Таймаут подключения к P2P-туннелю камеры".to_string())?
    .map_err(|e| format!("Нет связи с туннелем камеры: {e}"))?;
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Nokcam-Token: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut stream = stream;
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| format!("Ошибка отправки в туннель: {e}"))?;
    let mut raw = Vec::with_capacity(16 * 1024);
    let mut buf = [0u8; 8192];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let n = tokio::time::timeout_at(deadline, stream.read(&mut buf))
            .await
            .map_err(|_| "Таймаут ответа камеры".to_string())?
            .map_err(|e| format!("Ошибка чтения ответа камеры: {e}"))?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
        if raw.len() > 8 * 1024 * 1024 {
            return Err("Ответ камеры превышает 8 МБ".to_string());
        }
        if let Some(header_end) = find_subslice(&raw, b"\r\n\r\n") {
            let headers = String::from_utf8_lossy(&raw[..header_end]);
            if let Some(len) = content_length_of(&headers)
                && raw.len() >= header_end + 4 + len
            {
                break;
            }
        }
    }
    let header_end = find_subslice(&raw, b"\r\n\r\n").ok_or("Некорректный HTTP-ответ камеры")?;
    let headers = String::from_utf8_lossy(&raw[..header_end]);
    let status = headers
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(502);
    Ok((status, raw[header_end + 4..].to_vec()))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn content_length_of(headers: &str) -> Option<usize> {
    headers.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        if k.eq_ignore_ascii_case("content-length") {
            v.trim().parse().ok()
        } else {
            None
        }
    })
}

async fn resolve_camera_tunnel(
    state: &AppState,
    device_id: &str,
) -> Result<(u16, String, String), String> {
    let (name, p2p_addr, shared_secret) = {
        let rt = state.rt.lock().map_err(|_| "Ядро заблокировано")?;
        let dev = rt
            .devices
            .devices
            .iter()
            .find(|d| d.id == device_id && d.role != DeviceRole::Console)
            .ok_or_else(|| "Камера не найдена".to_string())?;
        let addr = dev
            .p2p_addr
            .clone()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| "У камеры нет P2P-адреса (дождитесь синхронизации)".to_string())?;
        (dev.name.clone(), addr, rt.devices.shared_secret.clone())
    };
    let node = state
        .p2p
        .lock()
        .map_err(|_| "P2P заблокирован")?
        .as_ref()
        .cloned()
        .ok_or_else(|| "P2P-узел VPS ещё не запущен".to_string())?;
    // dial_peer internally calls block_on on its own runtime, so invoke it from the blocking pool.
    let device_id = device_id.to_string();
    let port = tokio::task::spawn_blocking(move || node.dial_peer(&device_id, &p2p_addr))
        .await
        .map_err(|e| format!("Ошибка задачи P2P-туннеля: {e}"))??;
    Ok((port, name, shared_secret))
}

async fn create_guest_live(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<GuestLiveRequest>,
) -> Response {
    if !check_token(&state, &headers) {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let (port, name, secret) = match resolve_camera_tunnel(&state, req.device_id.trim()).await {
        Ok(v) => v,
        Err(e) => return err_json(StatusCode::BAD_GATEWAY, &e),
    };
    let (status, body) =
        match camera_tunnel_request(port, "POST", "/remote/live", &secret, "{}").await {
            Ok(v) => v,
            Err(e) => return err_json(StatusCode::BAD_GATEWAY, &e),
        };
    if status != 200 {
        return err_json(StatusCode::BAD_GATEWAY, "Камера не открыла сеанс просмотра");
    }
    let parsed: serde_json::Value = match serde_json::from_slice::<serde_json::Value>(&body) {
        Ok(v) if v.get("ok").and_then(|b| b.as_bool()) == Some(true) => v,
        _ => return err_json(StatusCode::BAD_GATEWAY, "Камера отклонила запрос эфира"),
    };
    let Some(upstream_token) = parsed
        .get("token")
        .and_then(|t| t.as_str())
        .filter(|s| !s.is_empty())
    else {
        return err_json(StatusCode::BAD_GATEWAY, "Камера не вернула токен эфира");
    };
    let now = now_ms();
    let ttl = req.ttl_secs;
    let (guest_token, session) = match state.guest_live.lock() {
        Ok(mut store) => store.create(&req.device_id, port, upstream_token, ttl, now),
        Err(_) => {
            return err_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Хранилище сеансов заблокировано",
            );
        }
    };
    let expires_in = ((session.expires_at_ms - now) / 1000) as u32;
    Json(serde_json::json!({
        "ok": true,
        "token": guest_token,
        "url": format!("/guest/{guest_token}"),
        "device_name": name,
        "expires_in_secs": expires_in,
        "expires_at_ms": session.expires_at_ms,
    }))
    .into_response()
}

async fn revoke_guest_live(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<GuestRevokeRequest>,
) -> Response {
    if !check_token(&state, &headers) {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let revoked = state
        .guest_live
        .lock()
        .map(|mut s| s.revoke(&req.token))
        .unwrap_or(false);
    Json(serde_json::json!({"ok": revoked})).into_response()
}

fn lookup_guest(state: &AppState, token: &str) -> Option<GuestSession> {
    state.guest_live.lock().ok()?.get(token, now_ms())
}

fn guest_expired_html() -> Html<&'static str> {
    Html(
        "<!doctype html><html><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>nokcam</title></head><body style=\"background:#0b1220;color:#e2e8f0;font-family:system-ui;display:flex;align-items:center;justify-content:center;height:100vh;margin:0\"><p>Срок действия ссылки просмотра истёк.</p></body></html>",
    )
}

async fn guest_live_page(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
) -> Response {
    let Some(session) = lookup_guest(&state, &token) else {
        return (StatusCode::FORBIDDEN, guest_expired_html()).into_response();
    };
    let title = {
        let rt = state.rt.lock().expect("ядро не отравлено");
        rt.devices
            .devices
            .iter()
            .find(|d| d.id == session.device_id)
            .map(|d| d.name.clone())
            .unwrap_or_else(|| "Камера".to_string())
    };
    let ttl_left = ((session.expires_at_ms - now_ms()).max(0) / 1000) as u32;
    Html(guest_watch_html(&token, &title, ttl_left)).into_response()
}

fn guest_watch_html(token: &str, title: &str, ttl_secs: u32) -> String {
    let safe_title: String = title
        .chars()
        .filter(|c| !matches!(c, '<' | '>' | '&' | '"' | '\''))
        .collect();
    format!(
        r#"<!doctype html><html><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1,viewport-fit=cover">
<title>nokcam · {safe_title}</title>
<style>
*{{box-sizing:border-box}}html,body{{margin:0;height:100%;background:#0b1220;color:#e2e8f0;font-family:system-ui,-apple-system,sans-serif;overflow:hidden}}
.wrap{{display:flex;height:100%}}.stage{{flex:1;position:relative;display:flex;align-items:center;justify-content:center;background:#000;min-width:0}}
img{{width:100%;height:100%;object-fit:contain;display:block}}
.badge{{position:absolute;top:12px;left:14px;background:rgba(15,23,42,.82);padding:6px 12px;border-radius:999px;font-size:13px;display:flex;align-items:center;gap:8px}}
.dot{{width:8px;height:8px;border-radius:50%;background:#4ade80;box-shadow:0 0 8px #4ade80}}
.panel{{width:190px;background:#111a2e;border-left:1px solid #1e293b;padding:16px 12px;display:flex;flex-direction:column;gap:10px}}
.panel h2{{margin:0 0 4px;font-size:13px;font-weight:600;color:#94a3b8;text-transform:uppercase;letter-spacing:.06em}}
button,.snap{{background:#1e293b;color:#e2e8f0;border:1px solid #334155;border-radius:10px;padding:11px 10px;font-size:14px;cursor:pointer;text-align:center;text-decoration:none}}
button:hover,.snap:hover{{background:#334155}}button.on{{background:#0f766e;border-color:#14b8a6}}
.zoom{{display:flex;align-items:center;justify-content:space-between;gap:6px}}.zoom button{{padding:9px 12px;flex:0 0 auto}}
.hint{{margin-top:auto;font-size:12px;color:#64748b;line-height:1.5}}#err{{color:#fca5a5;font-size:13px;display:none}}
@media(max-width:700px){{.wrap{{flex-direction:column}}.panel{{width:100%;border-left:0;border-top:1px solid #1e293b;padding:10px;display:grid;grid-template-columns:repeat(3,1fr);gap:8px}}.panel h2{{display:none}}button,.snap{{padding:10px 6px;font-size:13px}}.hint{{grid-column:span 3;margin:0}}}}
</style></head>
<body><div class="wrap">
<div class="stage"><div class="badge"><span class="dot"></span>{safe_title}</div><img id="v" src="/guest/{token}/stream" alt="live"></div>
<div class="panel">
  <h2>nokcam live</h2>
  <a class="snap" href="/guest/{token}/snapshot" target="_blank">📸 Снимок</a>
  <button id="torch" type="button">🔦 Фонарик</button>
  <div class="zoom"><button id="zin" type="button">🔍+</button><span id="zr">1.0×</span><button id="zout" type="button">🔍−</button></div>
  <button id="reload" type="button">↻ Переподключить</button>
  <div id="err"></div>
  <div class="hint">Временный доступ гостя<br>Осталось: <span id="ttl">{ttl_secs}</span> с</div>
</div></div>
<script>
(function(){{
  var zoom=1.0,torch=false,left={ttl_secs},base='/guest/{token}';
  var timer=setInterval(function(){{left--;document.getElementById('ttl').textContent=Math.max(0,left);if(left<=0){{clearInterval(timer);document.getElementById('v').removeAttribute('src');document.getElementById('err').style.display='block';document.getElementById('err').textContent='Сеанс завершён';}}}},1000);
  function post(path,body){{return fetch(base+path,{{method:'POST',headers:{{'Content-Type':'application/json'}},body:JSON.stringify(body||{{}})}}).then(function(r){{return r.json()}}).catch(function(){{return null}})}}
  document.getElementById('torch').onclick=function(){{var b=this;torch=!torch;post('/torch',{{on:torch}}).then(function(r){{if(r&&r.ok)b.className=torch?'on':''}})}};
  document.getElementById('zin').onclick=function(){{zoom=Math.min(4,Math.round((zoom+0.5)*10)/10);post('/zoom',{{ratio:zoom}}).then(function(){{document.getElementById('zr').textContent=zoom.toFixed(1)+'×'}})}};
  document.getElementById('zout').onclick=function(){{zoom=Math.max(1,Math.round((zoom-0.5)*10)/10);post('/zoom',{{ratio:zoom}}).then(function(){{document.getElementById('zr').textContent=zoom.toFixed(1)+'×'}})}};
  document.getElementById('reload').onclick=function(){{document.getElementById('v').src=base+'/stream&t='+Date.now()}};
}})();
</script></body></html>"#
    )
}

async fn guest_live_stream(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
) -> Response {
    let Some(session) = lookup_guest(&state, &token) else {
        return err_json(StatusCode::FORBIDDEN, "Сеанс просмотра истёк");
    };
    let path = format!("/live/{}/stream", session.upstream_token);
    let mut upstream = match tokio::time::timeout(
        Duration::from_secs(6),
        tokio::net::TcpStream::connect(("127.0.0.1", session.upstream_port)),
    )
    .await
    {
        Ok(Ok(s)) => s,
        _ => return err_json(StatusCode::BAD_GATEWAY, "Камера не отвечает"),
    };
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
        session.upstream_port
    );
    if upstream.write_all(req.as_bytes()).await.is_err() {
        return err_json(StatusCode::BAD_GATEWAY, "Не удалось открыть поток камеры");
    }
    let mut header_buf = Vec::with_capacity(1024);
    let mut byte = [0u8; 1];
    let header_deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while !header_buf.ends_with(b"\r\n\r\n") {
        match tokio::time::timeout_at(header_deadline, upstream.read(&mut byte)).await {
            Ok(Ok(1)) => {
                header_buf.push(byte[0]);
                if header_buf.len() > 8192 {
                    return err_json(
                        StatusCode::BAD_GATEWAY,
                        "Слишком большой HTTP-заголовок камеры",
                    );
                }
            }
            _ => return err_json(StatusCode::BAD_GATEWAY, "Камера не начала MJPEG-поток"),
        }
    }
    let header_text = String::from_utf8_lossy(&header_buf);
    let content_type = header_text
        .lines()
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            if k.eq_ignore_ascii_case("content-type") {
                Some(v.trim().to_string())
            } else {
                None
            }
        })
        .unwrap_or_else(|| "multipart/x-mixed-replace; boundary=nokcamframe".to_string());

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Vec<u8>, std::io::Error>>(8);
    let expires_at = session.expires_at_ms;
    tokio::spawn(async move {
        let mut buf = [0u8; 16 * 1024];
        loop {
            let remaining = expires_at - now_ms();
            if remaining <= 0 {
                break;
            }
            let read = tokio::time::timeout(
                Duration::from_millis(remaining.min(15_000) as u64),
                upstream.read(&mut buf),
            )
            .await;
            match read {
                Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break,
                Ok(Ok(n)) => {
                    if tx.send(Ok(buf[..n].to_vec())).await.is_err() {
                        break;
                    }
                }
            }
        }
    });
    let body = axum::body::Body::from_stream(ReceiverStream::new(rx));
    let mut resp = Response::new(body);
    if let Ok(val) = HeaderValue::from_str(&content_type) {
        resp.headers_mut().insert(header::CONTENT_TYPE, val);
    }
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache, no-store"),
    );
    resp
}

async fn guest_live_snapshot(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
) -> Response {
    let Some(session) = lookup_guest(&state, &token) else {
        return err_json(StatusCode::FORBIDDEN, "Сеанс просмотра истёк");
    };
    let path = format!("/live/{}/snapshot", session.upstream_token);
    match camera_tunnel_request(session.upstream_port, "GET", &path, "", "").await {
        Ok((200, bytes)) => (
            [
                (header::CONTENT_TYPE, "image/jpeg"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response(),
        Ok(_) => err_json(StatusCode::BAD_GATEWAY, "Камера не отдала снимок"),
        Err(e) => err_json(StatusCode::BAD_GATEWAY, &e),
    }
}

async fn guest_live_torch(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
    body: String,
) -> Response {
    guest_proxy_post(state, token, "torch", body).await
}

async fn guest_live_zoom(
    State(state): State<Arc<AppState>>,
    Path(token): Path<String>,
    body: String,
) -> Response {
    guest_proxy_post(state, token, "zoom", body).await
}

async fn guest_proxy_post(
    state: Arc<AppState>,
    token: String,
    action: &str,
    body: String,
) -> Response {
    let Some(session) = lookup_guest(&state, &token) else {
        return err_json(StatusCode::FORBIDDEN, "Сеанс просмотра истёк");
    };
    let path = format!("/live/{}/{action}", session.upstream_token);
    match camera_tunnel_request(session.upstream_port, "POST", &path, "", &body).await {
        Ok((200, bytes)) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/json")],
            bytes,
        )
            .into_response(),
        Ok(_) => err_json(StatusCode::BAD_GATEWAY, "Камера отклонила команду"),
        Err(e) => err_json(StatusCode::BAD_GATEWAY, &e),
    }
}

async fn remote_pairing_offer(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_token(&state, &headers) {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let (system_id, offer) = {
        let mut rt = state.rt.lock().expect("ядро не отравлено");
        let offer = rt.devices.create_pairing_offer(now_ms());
        (rt.devices.system_id.clone(), offer)
    };
    persist_rt(&state);
    Json(serde_json::json!({
        "ok": true,
        "code": offer.code,
        "system_id": system_id,
        "hub_p2p": live_p2p_addr(&state),
    }))
    .into_response()
}

async fn remote_hub_state(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if !check_token(&state, &headers) {
        return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
    }
    let rt = state.rt.lock().expect("ядро не отравлено");
    Json(serde_json::json!({
        "ok": true,
        "place_name": rt.settings.place_name,
        "devices": rt.devices.devices,
        "guard": match rt.guard {
            GuardMode::Off => "off",
            _ => "armed",
        },
        "epoch": rt.devices.current_epoch,
    }))
    .into_response()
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
    let notify_engine = {
        let guard = rt.lock().expect("ядро не отравлено");
        nokcam_core::notify::NotifyEngine::new(guard.settings.notify.clone())
    };
    let state = Arc::new(AppState {
        rt,
        data_dir: data_dir.clone(),
        http_port: port,
        started_at: Instant::now(),
        last_hub_sync_ms: std::sync::atomic::AtomicI64::new(now_ms()),
        maintenance_until_ms: std::sync::atomic::AtomicI64::new(0),
        seen_events: Mutex::new(HashSet::new()),
        pair_failures: Mutex::new(HashMap::new()),
        p2p: Mutex::new(None),
        bot_credentials: Mutex::new(None),
        site_offline: Mutex::new(false),
        health_alerted: Mutex::new(HashSet::new()),
        notify: Mutex::new(notify_engine),
        guest_live: Mutex::new(GuestLiveStore::default()),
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
            if android_hub_sync_timed_out(
                BOT_PAUSED.load(std::sync::atomic::Ordering::Relaxed),
                watchdog_state
                    .last_hub_sync_ms
                    .load(std::sync::atomic::Ordering::Relaxed),
                watchdog_state
                    .maintenance_until_ms
                    .load(std::sync::atomic::Ordering::Relaxed),
                now,
            ) {
                BOT_PAUSED.store(false, std::sync::atomic::Ordering::Relaxed);
                println!(
                    "Android-хаб молчит >90 с после перехвата — VPS возвращает себе опрос Telegram-бота"
                );
            }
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
                // Camera online/offline transitions pass through the anti-noise engine:
                // blips under the threshold stay journal-only, a persistent outage becomes
                // exactly one T2 alarm, recovery one restoral.
                let mut notify = watchdog_state.notify.lock().expect("ядро не отравлено");
                for d in &peers {
                    let key = format!("device_offline:{}", d.id);
                    let outs = notify.evaluate(
                        &key,
                        nokcam_core::notify::CheckGroup::Device,
                        d.online,
                        now,
                        &d.name,
                    );
                    for out in outs {
                        match out {
                            nokcam_core::notify::NotifyOut::Push {
                                text,
                                quiet_reduced,
                                ..
                            } => notices.push(if quiet_reduced {
                                format!("{text} 🔕")
                            } else {
                                text
                            }),
                            nokcam_core::notify::NotifyOut::Journal { key, note } => {
                                let place = rt.settings.place_name.clone();
                                let _ = rt.journal().append(&nokcam_core::journal::JournalEntry {
                                    event_id: format!("notify-{key}-{note}-{now}"),
                                    timestamp_ms: now,
                                    place,
                                    kind: "system".to_string(),
                                    snapshot: None,
                                    video: None,
                                    reason: Some(format!("{key}: {note}")),
                                });
                            }
                        }
                    }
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
            // Anti-noise digests: daily at the configured local time (skipped when empty),
            // weekly always. Fires at most once per period.
            {
                let mut notify = watchdog_state.notify.lock().expect("ядро не отравлено");
                if let Some(kind) = notify.digest_due(now) {
                    let skip = kind == "daily"
                        && notify.settings().digest.skip_empty_daily
                        && notify.daily_is_empty();
                    if !skip {
                        notices.push(notify.build_digest(kind, now));
                    }
                }
            }
            if !notices.is_empty() {
                send_owner_telegram(&watchdog_state, &notices.join("\n"), false);
            }
            // Deliver pending webhook notifications without blocking the async executor.
            let wh_dir = watchdog_state.data_dir.clone();
            let text = notices.join("\n");
            let digest_state = Arc::clone(&watchdog_state);
            let _ = tokio::task::spawn_blocking(move || {
                // Store-and-forward media buffer: route to pools, resume uploads, and clean up after confirmation.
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
                let store = WebhookStore::new(&wh_dir);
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

                // Email alerts and periodic digests via SMTP.
                let estore = EmailStore::new(&wh_dir);
                let mut est = estore.load();
                if est.config.enabled {
                    if !text.is_empty() && est.config.alerts_enabled && now >= est.retry_after_ms {
                        let res = send_email(&est.config, "nokcam: событие охраны", &text);
                        note_email_result(&mut est, res, now);
                    }
                    if let Some(kind) = due_digest(&est, now) {
                        let (subject, body) = build_email_digest(&digest_state, kind, now);
                        let res = send_email(&est.config, &subject, &body);
                        let ok = res.is_ok();
                        note_email_result(&mut est, res, now);
                        if ok {
                            if kind == "weekly" {
                                est.last_weekly_digest_ms = now;
                            } else {
                                est.last_daily_digest_ms = now;
                            }
                            println!("Email-дайджест ({kind}) отправлен");
                        }
                    }
                    let _ = estore.save(&est);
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
        .route("/api/hub/maintenance", post(hub_maintenance))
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
        .route(
            "/api/buffer/ingest",
            post(ingest_buffer_media).layer(DefaultBodyLimit::max(40 * 1024 * 1024)),
        )
        .route("/api/email/status", get(get_email_status))
        .route("/api/email/config", post(set_email_config))
        .route("/api/email/test", post(test_email))
        .route("/api/archive/status", get(get_archive_status))
        .route("/api/archive/config", post(set_archive_config))
        .route("/api/archive/sync", post(sync_archive))
        .route("/api/archive/list", get(list_archive))
        .route("/api/guest/live", post(create_guest_live))
        .route("/api/guest/revoke", post(revoke_guest_live))
        .route("/guest/{token}", get(guest_live_page))
        .route("/guest/{token}/stream", get(guest_live_stream))
        .route("/guest/{token}/snapshot", get(guest_live_snapshot))
        .route("/guest/{token}/torch", post(guest_live_torch))
        .route("/guest/{token}/zoom", post(guest_live_zoom))
        .route("/pair", post(pair))
        .route("/remote/pairing_offer", post(remote_pairing_offer))
        .route("/remote/hub_state", post(remote_hub_state))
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

#[cfg(test)]
mod tests {
    use super::{ANDROID_HUB_SYNC_TIMEOUT_MS, android_hub_sync_timed_out};

    #[test]
    fn active_bot_never_triggers_orphan_recovery() {
        assert!(!android_hub_sync_timed_out(false, 1_000, 0, 500_000));
    }

    #[test]
    fn paused_bot_without_any_sync_does_not_flap() {
        assert!(!android_hub_sync_timed_out(true, 0, 0, 500_000));
    }

    #[test]
    fn paused_bot_recovers_after_android_hub_goes_silent() {
        let last_sync = 10_000;
        assert!(!android_hub_sync_timed_out(
            true,
            last_sync,
            0,
            last_sync + 45_000
        ));
        assert!(!android_hub_sync_timed_out(
            true,
            last_sync,
            0,
            last_sync + ANDROID_HUB_SYNC_TIMEOUT_MS
        ));
        assert!(android_hub_sync_timed_out(
            true,
            last_sync,
            0,
            last_sync + ANDROID_HUB_SYNC_TIMEOUT_MS + 1
        ));
    }

    #[test]
    fn clock_skew_does_not_pause_polling() {
        assert!(!android_hub_sync_timed_out(true, 50_000, 0, 10_000));
    }

    #[test]
    fn maintenance_window_blocks_orphan_recovery_until_expiry() {
        let last_sync = 10_000;
        let maintenance_until = last_sync + 600_000;
        let after_timeout = last_sync + ANDROID_HUB_SYNC_TIMEOUT_MS + 60_000;
        assert!(!android_hub_sync_timed_out(
            true,
            last_sync,
            maintenance_until,
            after_timeout
        ));
        assert!(android_hub_sync_timed_out(
            true,
            last_sync,
            maintenance_until,
            maintenance_until
        ));
        // Closing maintenance early re-enables recovery immediately.
        assert!(android_hub_sync_timed_out(
            true,
            last_sync,
            0,
            after_timeout
        ));
    }

    #[test]
    fn routine_sync_with_newer_epoch_does_not_steal_bot() {
        use super::should_pause_for_android;
        assert!(!should_pause_for_android(false, 140, 139));
        assert!(should_pause_for_android(true, 140, 139));
        assert!(!should_pause_for_android(true, 139, 139));
    }

    #[test]
    fn stale_delegate_keeps_bot_paused_under_newer_claim() {
        use super::should_resume_bot_on_delegate;
        assert!(!should_resume_bot_on_delegate(11, 12));
        assert!(should_resume_bot_on_delegate(12, 12));
        assert!(should_resume_bot_on_delegate(13, 12));
    }
}
