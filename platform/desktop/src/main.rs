//! Серверный узел nokcam без экрана (VPS / NAS / Docker) и настольный стенд ядра (ТЗ, п. 4.4, 5.2).
//! Хранит реестр системы, принимает сопряжение и события камер по LAN и P2P, отдаёт веб-интерфейс.

mod turn_server;

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use nokcam_core::devices::DeviceRegistry;
use serde::{Deserialize, Serialize};
use tower_http::services::ServeDir;

static P2P_ADDR_JSON: OnceLock<String> = OnceLock::new();
static TURN_RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct AppState {
    registry: Mutex<DeviceRegistry>,
    data_dir: PathBuf,
    seen_events: Mutex<HashSet<String>>,
    pair_failures: Mutex<HashMap<String, (u32, i64)>>,
}

#[derive(Serialize)]
struct StatusResponse {
    ok: bool,
    system_id: String,
    epoch: u64,
    device_count: usize,
    pairing_active: bool,
    p2p_running: bool,
    turn_running: bool,
}

#[derive(Deserialize)]
struct PairRequest {
    code: String,
    name: String,
    public_key: String,
    #[serde(default)]
    p2p_addr: Option<String>,
    #[serde(default)]
    role: Option<nokcam_core::devices::DeviceRole>,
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

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn persist_registry(state: &AppState) {
    let Ok(reg) = state.registry.lock() else {
        return;
    };
    if let Ok(json) = serde_json::to_string_pretty(&*reg) {
        let path = state.data_dir.join("registry.json");
        let tmp = state.data_dir.join("registry.json.tmp");
        if std::fs::write(&tmp, json).is_ok() {
            let _ = std::fs::rename(tmp, path);
        }
    }
}

fn load_registry(data_dir: &std::path::Path) -> DeviceRegistry {
    let path = data_dir.join("registry.json");
    if let Ok(raw) = std::fs::read_to_string(path) {
        if let Ok(reg) = serde_json::from_str(&raw) {
            return reg;
        }
        eprintln!("Повреждён registry.json — создаём новый реестр");
    }
    DeviceRegistry::default()
}

fn err_json(code: StatusCode, msg: &str) -> Response {
    (code, Json(serde_json::json!({"ok": false, "error": msg}))).into_response()
}

async fn get_status(State(state): State<Arc<AppState>>) -> Json<StatusResponse> {
    let reg = state.registry.lock().expect("реестр не отравлен");
    Json(StatusResponse {
        ok: true,
        system_id: reg.system_id.clone(),
        epoch: reg.current_epoch,
        device_count: reg.devices.len(),
        pairing_active: reg.pairing_active(now_ms()),
        p2p_running: P2P_ADDR_JSON.get().is_some(),
        turn_running: TURN_RUNNING.load(std::sync::atomic::Ordering::Relaxed),
    })
}

async fn get_devices(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let reg = state.registry.lock().expect("реестр не отравлен");
    Json(serde_json::json!({"ok": true, "devices": reg.devices, "epoch": reg.current_epoch}))
}

async fn create_offer(State(state): State<Arc<AppState>>) -> Response {
    let mut reg = state.registry.lock().expect("реестр не отравлен");
    let offer = reg.create_pairing_offer(now_ms());
    let system_id = reg.system_id.clone();
    drop(reg);
    persist_registry(&state);
    Json(serde_json::json!({
        "ok": true,
        "v": 1,
        "sys": system_id,
        "port": 47833,
        "code": offer.code,
        "expires_at_ms": offer.expires_at_ms,
        "p2p": P2P_ADDR_JSON.get().cloned().unwrap_or_default(),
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
    let mut reg = state.registry.lock().expect("реестр не отравлен");
    match reg.accept_pairing(
        nokcam_core::devices::PairingRequest {
            code: &req.code,
            device_name: &req.name,
            public_key: &req.public_key,
            address: Some(ip.clone()),
            p2p_addr: req.p2p_addr,
            profile: None,
            role: req.role.unwrap_or_default(),
            zone: "Основная".to_string(),
        },
        now,
    ) {
        Ok((peer, ticket)) => {
            state.pair_failures.lock().expect("счётчик").remove(&ip);
            drop(reg);
            persist_registry(&state);
            Json(serde_json::json!({"ok": true, "device": peer, "ticket": ticket})).into_response()
        }
        Err(e) => {
            drop(reg);
            let mut fails = state.pair_failures.lock().expect("счётчик");
            let entry = fails.entry(ip).or_insert((0, 0));
            entry.0 += 1;
            err_json(StatusCode::FORBIDDEN, &e)
        }
    }
}

async fn ping(State(state): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let reg = state.registry.lock().expect("реестр не отравлен");
    Json(serde_json::json!({
        "ok": true,
        "epoch": reg.current_epoch,
        "successor_order": reg.successor_order,
    }))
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
        let reg = state.registry.lock().expect("реестр не отравлен");
        if reg.shared_secret.is_empty() || token != reg.shared_secret {
            return err_json(StatusCode::UNAUTHORIZED, "unauthorized");
        }
        if !reg.devices.iter().any(|d| d.id == req.device_id) {
            return err_json(StatusCode::FORBIDDEN, "Устройство отвязано от системы");
        }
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
    {
        let mut reg = state.registry.lock().expect("реестр не отравлен");
        reg.mark_seen(&req.device_id, now);
    }
    persist_registry(&state);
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

    let state = Arc::new(AppState {
        registry: Mutex::new(load_registry(&data_dir)),
        data_dir: data_dir.clone(),
        seen_events: Mutex::new(HashSet::new()),
        pair_failures: Mutex::new(HashMap::new()),
    });

    let p2p_dir = data_dir.clone();
    let p2p_state = Arc::clone(&state);
    tokio::task::spawn_blocking(move || {
        let allow: nokcam_core::p2p::PeerAllowlist = Arc::new(move |peer_id| {
            let reg = p2p_state.registry.lock().expect("реестр не отравлен");
            reg.pairing_active(now_ms()) || reg.devices.iter().any(|d| d.public_key == peer_id)
        });
        match nokcam_core::p2p::P2pNode::start(&p2p_dir, None, 47833, allow) {
            Ok(node) => {
                if let Ok(addr) = node.endpoint_addr_json() {
                    let _ = P2P_ADDR_JSON.set(addr);
                }
                println!("P2P-узел запущен: {}", node.endpoint_id());
                std::mem::forget(node);
            }
            Err(e) => eprintln!("P2P-узел не запущен: {e}"),
        }
    });

    let app = Router::new()
        .route("/api/status", get(get_status))
        .route("/api/devices", get(get_devices))
        .route("/api/pairing/offer", post(create_offer))
        .route("/api/events", get(recent_events))
        .route("/pair", post(pair))
        .route("/event", post(post_event))
        .route("/ping", get(ping))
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
