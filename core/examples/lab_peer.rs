//! Лабораторный P2P-хаб на ПК: выступает полноценным устройством nokcam для проверки
//! сопряжения по коду, обратного просмотра H.264 и смены ролей без второго смартфона.
//! Запуск: cargo run -p nokcam_core --example lab_peer

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nokcam_core::p2p::{P2pNode, PeerAllowlist};
use serde_json::{Value, json};

const LOCAL_HTTP_PORT: u16 = 47990;

struct SharedVideo {
    header: Vec<u8>,
    queue: VecDeque<Vec<u8>>,
}

struct LabState {
    system_id: String,
    shared_secret: String,
    pair_code: String,
    epoch: u64,
    peers: Mutex<Vec<Value>>,
    video: Mutex<SharedVideo>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn respond_json(stream: &mut TcpStream, code: u16, value: &Value) {
    let body = value.to_string();
    let reason = if code == 200 { "OK" } else { "Error" };
    let _ = write!(
        stream,
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
}

fn read_body(reader: &mut BufReader<TcpStream>, len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; len.min(8 * 1024 * 1024)];
    let mut read = 0;
    while read < buf.len() {
        match reader.read(&mut buf[read..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => read += n,
        }
    }
    buf.truncate(read);
    buf
}

fn handle_h264_stream(stream: &mut TcpStream, state: &Arc<LabState>) {
    // Ждём заголовок NOKH до 3 с: зритель мог подключиться сразу после перезапуска узла.
    let header = {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            let h = state.video.lock().unwrap().header.clone();
            if !h.is_empty() || std::time::Instant::now() >= deadline {
                break h;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    };
    if header.is_empty() {
        respond_json(
            stream,
            503,
            &json!({"ok": false, "error": "Источник видео ещё не передал заголовок"}),
        );
        return;
    }
    let _ = write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
    );
    if stream
        .write_all(&header)
        .and_then(|_| stream.flush())
        .is_err()
    {
        return;
    }
    loop {
        let packet = {
            let mut v = state.video.lock().unwrap();
            v.queue.pop_front()
        };
        if let Some(p) = packet {
            if stream.write_all(&p).and_then(|_| stream.flush()).is_err() {
                break;
            }
        } else {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn handle_client(mut stream: TcpStream, state: Arc<LabState>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let cloned = match stream.try_clone() {
        Ok(c) => c,
        Err(_) => return,
    };
    let mut reader = BufReader::new(cloned);
    let mut first = String::new();
    if reader.read_line(&mut first).unwrap_or(0) == 0 {
        return;
    }
    let parts: Vec<&str> = first.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let method = parts[0];
    let path = parts[1].split('?').next().unwrap_or("/");
    let mut content_len = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            }
        }
    }
    let body = read_body(&mut reader, content_len);
    let _ = stream.set_read_timeout(None);

    match (method, path) {
        ("GET", "/status") => {
            let peers_count = state.peers.lock().unwrap().len();
            respond_json(
                &mut stream,
                200,
                &json!({
                    "ok": true,
                    "epoch": state.epoch,
                    "pair_code": state.pair_code,
                    "peers": peers_count,
                    "local_port": LOCAL_HTTP_PORT,
                }),
            );
        }
        ("GET", "/ping") => {
            let order: Vec<Value> = state
                .peers
                .lock()
                .unwrap()
                .iter()
                .filter_map(|p| p.get("id").cloned())
                .collect();
            respond_json(
                &mut stream,
                200,
                &json!({"ok": true, "guard": "off", "epoch": state.epoch, "successor_order": order}),
            );
        }
        ("POST", "/pair") => {
            let req: Value = serde_json::from_slice(&body).unwrap_or_default();
            if req.get("code").and_then(Value::as_str) != Some(state.pair_code.as_str()) {
                respond_json(
                    &mut stream,
                    403,
                    &json!({"ok": false, "error": "Неверный код сопряжения"}),
                );
                return;
            }
            let pub_key = req
                .get("public_key")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let id = format!(
                "cam-{:x}",
                pub_key
                    .as_bytes()
                    .iter()
                    .fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(*b as u32))
            );
            let peer = json!({
                "id": id,
                "name": req.get("name").and_then(Value::as_str).unwrap_or("Камера"),
                "role": "Camera",
                "zone": "Стенд",
                "public_key": pub_key,
                "p2p_addr": req.get("p2p_addr").and_then(Value::as_str).unwrap_or(""),
                "last_seen_ms": now_ms(),
                "online": true,
                "epoch": state.epoch,
            });
            let existing = {
                let mut peers = state.peers.lock().unwrap();
                let found = peers.iter().any(|p| p.get("id") == peer.get("id"));
                if !found {
                    peers.push(peer.clone());
                }
                found
            };
            let _ = existing;
            let other_peers: Vec<Value> = state
                .peers
                .lock()
                .unwrap()
                .iter()
                .filter(|p| p.get("id") != peer.get("id"))
                .cloned()
                .collect();
            let order: Vec<Value> = state
                .peers
                .lock()
                .unwrap()
                .iter()
                .filter_map(|p| p.get("id").cloned())
                .collect();
            respond_json(
                &mut stream,
                200,
                &json!({
                    "ok": true,
                    "device": peer,
                    "ticket": {
                        "system_id": state.system_id,
                        "shared_secret": state.shared_secret,
                        "epoch": state.epoch,
                        "peers": other_peers,
                        "config": { "epoch": state.epoch, "successor_order": order },
                    }
                }),
            );
        }
        ("POST", "/remote/hub_state") => {
            let peers = state.peers.lock().unwrap().clone();
            respond_json(
                &mut stream,
                200,
                &json!({
                    "ok": true,
                    "initialized": true,
                    "place_name": "ПК-стенд",
                    "guard": "off",
                    "connection_online": true,
                    "devices": peers,
                }),
            );
        }
        ("POST", "/remote/live") => {
            respond_json(
                &mut stream,
                200,
                &json!({"ok": true, "token": "lab-live-token", "port": LOCAL_HTTP_PORT}),
            );
        }
        ("GET", "/preview/h264") | ("GET", "/live/lab-live-token/h264") => {
            handle_h264_stream(&mut stream, &state);
        }
        ("POST", "/lab/push_header") => {
            let mut v = state.video.lock().unwrap();
            v.header = body;
            respond_json(&mut stream, 200, &json!({"ok": true}));
        }
        ("POST", "/lab/push_frame") => {
            let mut v = state.video.lock().unwrap();
            if v.queue.len() > 12 {
                v.queue.clear();
            }
            v.queue.push_back(body);
            respond_json(&mut stream, 200, &json!({"ok": true}));
        }
        _ => respond_json(
            &mut stream,
            404,
            &json!({"ok": false, "error": "not found"}),
        ),
    }
}

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tools-scratch")
        .join("lab_peer_data");
    let seed = now_ms();
    let pair_code = format!("{:06}", seed % 1_000_000);
    let state = Arc::new(LabState {
        system_id: "sys-pc-lab".into(),
        shared_secret: "sec-pc-lab-shared-key".into(),
        pair_code,
        epoch: 1,
        peers: Mutex::new(Vec::new()),
        video: Mutex::new(SharedVideo {
            header: Vec::new(),
            queue: VecDeque::new(),
        }),
    });

    let listener = TcpListener::bind(("127.0.0.1", LOCAL_HTTP_PORT)).expect("Порт 47990 занят");
    let http_state = Arc::clone(&state);
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let st = Arc::clone(&http_state);
            std::thread::spawn(move || handle_client(stream, st));
        }
    });

    let allow: PeerAllowlist = Arc::new(|_| true);
    let node =
        P2pNode::start(&root, None, LOCAL_HTTP_PORT, allow).expect("Не удалось запустить P2P-узел");
    let mut addr_json = node.endpoint_addr_json().expect("Нет P2P-адреса");
    for _ in 0..30 {
        if addr_json.contains("Relay") {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
        addr_json = node.endpoint_addr_json().unwrap_or_default();
    }
    println!("LAB_PEER_HTTP={LOCAL_HTTP_PORT}");
    println!("LAB_PEER_CODE={}", state.pair_code);
    println!("LAB_PEER_ADDR={addr_json}");
    loop {
        std::thread::sleep(Duration::from_secs(30));
        let st = node.status();
        if let Some(err) = st.last_error {
            eprintln!("P2P last_error: {err}");
        }
    }
}
