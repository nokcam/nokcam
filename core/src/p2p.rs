//! P2P communication between devices on different networks without a VPS (spec, 5.5).
//! Uses iroh (QUIC + NAT hole-punching + public n0 relays).
//! The existing local HTTP protocol (`/pair`, `/event`, `/ping`) is tunneled
//! through an encrypted QUIC channel without changes on the camera and hub sides.

use std::path::Path;
use std::sync::Arc;

use iroh::RelayMode;
use iroh::{Endpoint, EndpointAddr, SecretKey, Watcher as _, endpoint::presets};
use serde::Serialize;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Runtime;
use tokio::time::Duration;

const ALPN: &[u8] = b"nokcam-p2p/1";
const KEY_FILE: &str = "p2p_key.bin";
#[cfg(target_os = "android")]
const CLIENT_KEY_FILE: &str = "p2p_client_key.bin";
#[cfg(target_os = "android")]
const PEER_KEY_FILE: &str = "p2p_peer_key.bin";

/// QUIC loop diagnostics to Android logcat (silent on the host to avoid noise in tests).
#[cfg(target_os = "android")]
fn p2p_log(msg: &str) {
    use std::ffi::CString;
    #[link(name = "log")]
    unsafe extern "C" {
        fn __android_log_write(
            prio: i32,
            tag: *const std::os::raw::c_char,
            text: *const std::os::raw::c_char,
        ) -> i32;
    }
    if let (Ok(tag), Ok(text)) = (CString::new("nokcam-p2p"), CString::new(msg)) {
        unsafe {
            __android_log_write(5, tag.as_ptr(), text.as_ptr());
        }
    }
}

#[cfg(not(target_os = "android"))]
fn p2p_log(_msg: &str) {}

/// Forwards internal iroh/relay events to Android logcat (once per process).
/// Helps diagnose silent home relay loss and QUIC handshake errors.
#[cfg(target_os = "android")]
fn init_iroh_tracing() {
    use std::io::Write;
    use std::sync::Once;
    use tracing_subscriber::prelude::*;

    static INIT: Once = Once::new();
    INIT.call_once(|| {
        struct LogcatWriter;
        struct LogcatLine;

        impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogcatWriter {
            type Writer = LogcatLine;
            fn make_writer(&'a self) -> Self::Writer {
                LogcatLine
            }
        }

        impl Write for LogcatLine {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                let text = String::from_utf8_lossy(buf);
                let text = text.trim_end();
                if !text.is_empty() {
                    p2p_log(&format!("[iroh] {text}"));
                }
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let targets = tracing_subscriber::filter::Targets::new()
            .with_target("iroh", tracing::Level::DEBUG)
            .with_target("iroh_relay", tracing::Level::DEBUG)
            .with_target("iroh_dns", tracing::Level::INFO)
            .with_target("netwatch", tracing::Level::INFO)
            .with_default(tracing::Level::WARN);
        let fmt_layer = tracing_subscriber::fmt::layer()
            .with_writer(LogcatWriter)
            .with_ansi(false)
            .with_target(true)
            .without_time();
        let subscriber = tracing_subscriber::registry().with(targets).with(fmt_layer);
        let _ = tracing::subscriber::set_global_default(subscriber);
    });
}

#[cfg(not(target_os = "android"))]
fn init_iroh_tracing() {}

/// Checks whether an incoming P2P peer is allowed by its public key (EndpointId).
pub type PeerAllowlist = Arc<dyn Fn(&str) -> bool + Send + Sync>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum P2pMode {
    Hub,
    Client,
}

#[derive(Debug, Clone, Serialize)]
pub struct P2pStatus {
    pub running: bool,
    pub mode: &'static str,
    pub endpoint_id: String,
    pub local_port: u16,
    pub last_error: Option<String>,
    pub relay_connected: bool,
    pub relay_error: Option<String>,
    pub relay_switches: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub home_relay: Option<String>,
}

/// Custom iroh relay settings (`iroh-relay` on the owner's VPS).
/// If the custom relay fails, the watchdog switches the node to public n0 relays.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct P2pRelayOptions {
    pub relay_url: Option<String>,
    pub relay_token: Option<String>,
}

impl P2pRelayOptions {
    pub fn custom_config(&self) -> Option<iroh::RelayConfig> {
        let raw = self.relay_url.as_deref()?.trim().trim_end_matches('/');
        let url = raw.parse::<iroh::RelayUrl>().ok()?;
        let mut cfg = iroh::RelayConfig::new(url, None);
        if let Some(token) = self
            .relay_token
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
        {
            cfg = cfg.with_auth_token(token);
        }
        Some(cfg)
    }

    pub fn is_enabled(&self) -> bool {
        self.custom_config().is_some()
    }
}

type PeerDialerMap =
    std::sync::Mutex<std::collections::HashMap<String, (String, u16, tokio::task::JoinHandle<()>)>>;

pub struct P2pNode {
    runtime: Runtime,
    endpoint: Endpoint,
    mode: P2pMode,
    local_port: u16,
    last_error: Arc<std::sync::Mutex<Option<String>>>,
    latest_addr: Arc<std::sync::Mutex<EndpointAddr>>,
    relay_switches: Arc<std::sync::atomic::AtomicU32>,
    relay_opts: P2pRelayOptions,
    peer_dialers: PeerDialerMap,
}

fn load_or_create_key(root: &Path) -> Result<SecretKey, String> {
    load_or_create_key_file(root, KEY_FILE)
}

/// Separate key for temporary P2P tunnels to neighboring cameras when the main hub
/// is not running on the device, so a later hub start does not get a duplicate key.
#[cfg(target_os = "android")]
pub(crate) fn load_or_create_peer_key(root: &Path) -> Result<SecretKey, String> {
    load_or_create_key_file(root, PEER_KEY_FILE)
}

/// Separate persistent key for the client tunnel: survives resetClient and does not conflict
/// with the local hub if it is running on the same device.
#[cfg(target_os = "android")]
pub(crate) fn load_or_create_client_key(root: &Path) -> Result<SecretKey, String> {
    load_or_create_key_file(root, CLIENT_KEY_FILE)
}

fn load_or_create_key_file(root: &Path, filename: &str) -> Result<SecretKey, String> {
    let path = root.join(filename);
    match std::fs::read(&path) {
        Ok(bytes) => {
            if bytes.len() == 32 {
                let mut arr = [0u8; 32];
                arr.copy_from_slice(&bytes);
                Ok(SecretKey::from_bytes(&arr))
            } else {
                Err(format!(
                    "Повреждён файл ключа P2P ({} байт): {}",
                    bytes.len(),
                    path.display()
                ))
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let key = SecretKey::generate();
            std::fs::create_dir_all(root)
                .map_err(|err| format!("Не удалось создать папку P2P: {err}"))?;
            std::fs::write(&path, key.to_bytes())
                .map_err(|err| format!("Не удалось сохранить ключ P2P: {err}"))?;
            Ok(key)
        }
        Err(e) => Err(format!("Ошибка чтения ключа P2P: {e}")),
    }
}

/// Forwards bytes between a single QUIC bidirectional stream and a local TCP connection.
async fn pipe_quic_tcp(
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
    tcp: TcpStream,
) -> std::io::Result<()> {
    fn benign(e: &std::io::Error) -> bool {
        // The HTTP client closes the local socket right after the response, while iroh reports
        // the QUIC connection closure as ConnectionAborted or "connection lost".
        matches!(
            e.kind(),
            std::io::ErrorKind::ConnectionReset
                | std::io::ErrorKind::ConnectionAborted
                | std::io::ErrorKind::NotConnected
                | std::io::ErrorKind::BrokenPipe
                | std::io::ErrorKind::UnexpectedEof
        ) || (e.kind() == std::io::ErrorKind::Other && e.to_string().contains("connection lost"))
    }

    let (mut tr, mut tw) = tcp.into_split();
    let up = tokio::spawn(async move {
        let res = tokio::io::copy(&mut recv, &mut tw).await;
        let _ = tw.shutdown().await;
        res
    });
    let down = tokio::spawn(async move {
        let res = tokio::io::copy(&mut tr, &mut send).await;
        let _ = send.shutdown().await;
        res
    });
    if let Err(e) = up.await.map_err(std::io::Error::other)? {
        if !benign(&e) {
            return Err(e);
        }
    }
    if let Err(e) = down.await.map_err(std::io::Error::other)? {
        if !benign(&e) {
            return Err(e);
        }
    }
    Ok(())
}

impl P2pNode {
    /// Starts a P2P node with public n0 relays (production Android mode).
    /// If `hub_addr_json` is None, the node acts as a hub and proxies incoming
    /// connections to the local HTTP server at `127.0.0.1:local_tcp_port`.
    /// Otherwise, it acts as a camera client: listens on `127.0.0.1:<local_port>` and forwards to the tunnel.
    pub fn start(
        root_dir: &Path,
        hub_addr_json: Option<&str>,
        local_tcp_port: u16,
        allow: PeerAllowlist,
    ) -> Result<Self, String> {
        Self::start_with_relays(
            root_dir,
            hub_addr_json,
            local_tcp_port,
            allow,
            P2pRelayOptions::default(),
        )
    }

    /// Starts with a custom VPS relay as the primary relay (falling back to n0).
    pub fn start_with_relays(
        root_dir: &Path,
        hub_addr_json: Option<&str>,
        local_tcp_port: u16,
        allow: PeerAllowlist,
        relay_opts: P2pRelayOptions,
    ) -> Result<Self, String> {
        let key = load_or_create_key(root_dir)?;
        Self::start_with_key_and_relays(key, hub_addr_json, local_tcp_port, allow, relay_opts)
    }

    /// Starts with an explicit node key (e.g., a temporary client key when testing locally on one device).
    pub fn start_with_key(
        key: SecretKey,
        hub_addr_json: Option<&str>,
        local_tcp_port: u16,
        allow: PeerAllowlist,
    ) -> Result<Self, String> {
        Self::start_with_key_and_relays(
            key,
            hub_addr_json,
            local_tcp_port,
            allow,
            P2pRelayOptions::default(),
        )
    }

    pub fn start_with_key_and_relays(
        key: SecretKey,
        hub_addr_json: Option<&str>,
        local_tcp_port: u16,
        allow: PeerAllowlist,
        relay_opts: P2pRelayOptions,
    ) -> Result<Self, String> {
        let builder = if let Some(custom) = relay_opts.custom_config() {
            // Public n0 relays with QAD enabled would otherwise win over the HTTP relay on the VPS
            // during net_report measurement. While a custom relay is set, it is the only home relay;
            // if it fails, the watchdog rotates the node through n0 regions from relay_candidates().
            Endpoint::builder(presets::N0)
                .relay_mode(RelayMode::Custom([custom].into_iter().collect()))
        } else {
            Endpoint::builder(presets::N0)
        };
        Self::build(
            Path::new("."),
            key,
            builder,
            hub_addr_json,
            local_tcp_port,
            allow,
            relay_opts,
        )
    }

    /// Local mode without public relays, for automated tests on a single machine.
    #[cfg(test)]
    fn start_local(
        root_dir: &Path,
        hub_addr_json: Option<&str>,
        local_tcp_port: u16,
        allow: PeerAllowlist,
    ) -> Result<Self, String> {
        let key = load_or_create_key(root_dir)?;
        let builder = Endpoint::builder(presets::Minimal)
            .relay_mode(RelayMode::Disabled)
            .bind_addr("127.0.0.1:0")
            .map_err(|e| format!("Ошибка локального bind P2P: {e}"))?;
        Self::build(
            root_dir,
            key,
            builder,
            hub_addr_json,
            local_tcp_port,
            allow,
            P2pRelayOptions::default(),
        )
    }

    fn build(
        _root_dir: &Path,
        key: SecretKey,
        builder: iroh::endpoint::Builder,
        hub_addr_json: Option<&str>,
        local_tcp_port: u16,
        allow: PeerAllowlist,
        relay_opts: P2pRelayOptions,
    ) -> Result<Self, String> {
        init_iroh_tracing();
        let runtime = Runtime::new().map_err(|e| format!("Ошибка tokio runtime: {e}"))?;
        let last_error = Arc::new(std::sync::Mutex::new(None));
        let relay_switches = Arc::new(std::sync::atomic::AtomicU32::new(0));

        // On Android, modems and Wi-Fi drivers silently drop segmented GSO datagrams
        // without a sendmsg error (n0-computer/iroh#4647), killing the channel under video load.
        #[cfg(target_os = "android")]
        let builder = builder.transport_config(
            iroh::endpoint::QuicTransportConfig::builder()
                .enable_segmentation_offload(false)
                .build(),
        );

        let (mode, endpoint, local_port) = if let Some(raw_addr) = hub_addr_json {
            let hub_addr: EndpointAddr = serde_json::from_str(raw_addr)
                .map_err(|e| format!("Некорректный P2P-адрес «мозга»: {e}"))?;
            let (ep, port) = runtime.block_on(async {
                let ep = builder
                    .secret_key(key)
                    .alpns(vec![ALPN.to_vec()])
                    .bind()
                    .await
                    .map_err(|e| format!("Не удалось запустить P2P-клиент: {e}"))?;
                let listener = TcpListener::bind("127.0.0.1:0")
                    .await
                    .map_err(|e| format!("Не удалось открыть локальный P2P-порт: {e}"))?;
                let port = listener
                    .local_addr()
                    .map_err(|e| format!("Ошибка локального адреса: {e}"))?
                    .port();
                let err_slot = Arc::clone(&last_error);
                tokio::spawn(run_client_loop(
                    listener,
                    ep.clone(),
                    hub_addr,
                    err_slot.clone(),
                    Arc::clone(&relay_switches),
                    relay_opts.clone(),
                ));
                spawn_relay_watchdog(
                    &ep,
                    &runtime,
                    Arc::clone(&relay_switches),
                    relay_opts.clone(),
                );
                // The camera also accepts incoming tunnels from its hub (live view and commands).
                if local_tcp_port > 0 {
                    tokio::spawn(run_hub_loop(ep.clone(), local_tcp_port, allow, err_slot));
                }
                Ok::<_, String>((ep, port))
            })?;
            (P2pMode::Client, ep, port)
        } else {
            let ep = runtime.block_on(async {
                builder
                    .secret_key(key)
                    .alpns(vec![ALPN.to_vec()])
                    .bind()
                    .await
                    .map_err(|e| format!("Не удалось запустить P2P-«мозг»: {e}"))
            })?;
            let err_slot = Arc::clone(&last_error);
            let hub_ep = ep.clone();
            runtime.spawn(async move {
                run_hub_loop(hub_ep, local_tcp_port, allow, err_slot).await;
            });
            spawn_relay_watchdog(
                &ep,
                &runtime,
                Arc::clone(&relay_switches),
                relay_opts.clone(),
            );
            (P2pMode::Hub, ep, 0)
        };

        let latest_addr = spawn_addr_tracker(&endpoint, &runtime);

        Ok(Self {
            runtime,
            endpoint,
            mode,
            local_port,
            last_error,
            latest_addr,
            relay_switches,
            relay_opts,
            peer_dialers: std::sync::Mutex::new(std::collections::HashMap::new()),
        })
    }

    pub fn mode(&self) -> P2pMode {
        self.mode
    }

    pub fn local_port(&self) -> u16 {
        self.local_port
    }

    pub fn endpoint_id(&self) -> String {
        self.endpoint.id().to_string()
    }

    pub fn endpoint_addr_json(&self) -> Result<String, String> {
        let guard = self
            .latest_addr
            .lock()
            .map_err(|_| "Кэш P2P-адреса временно заблокирован".to_string())?;
        serde_json::to_string(&*guard).map_err(|e| format!("Ошибка сериализации P2P-адреса: {e}"))
    }

    /// Notifies iroh of an OS network change (Wi-Fi ↔ 4G): netwatch re-reads interfaces and the relay.
    pub fn notify_network_change(&self) {
        self.runtime.block_on(self.endpoint.network_change());
    }

    /// Waits for a connection to the home relay (so the QR code address includes a Relay).
    pub fn wait_online(&self, timeout: Duration) -> bool {
        self.runtime.block_on(async {
            tokio::time::timeout(timeout, self.endpoint.online())
                .await
                .is_ok()
        })
    }

    pub fn status(&self) -> P2pStatus {
        let relays = self.endpoint.home_relay_status().get();
        let custom_url = self
            .relay_opts
            .custom_config()
            .map(|c| c.url.to_string().trim_end_matches('/').to_string());
        let home_relay = custom_url
            .as_ref()
            .filter(|u| {
                relays.iter().any(|r| {
                    r.is_connected() && r.url().as_str().trim_end_matches('/') == u.as_str()
                })
            })
            .cloned()
            .or_else(|| {
                relays
                    .iter()
                    .find(|r| r.is_connected())
                    .map(|r| r.url().to_string())
            });
        P2pStatus {
            running: true,
            mode: match self.mode {
                P2pMode::Hub => "hub",
                P2pMode::Client => "client",
            },
            endpoint_id: self.endpoint_id(),
            local_port: self.local_port,
            last_error: self.last_error.lock().ok().and_then(|g| g.clone()),
            relay_connected: relays.iter().any(|r| r.is_connected()),
            relay_error: relays
                .iter()
                .find_map(|r| r.last_error().map(|e| e.to_string())),
            relay_switches: self
                .relay_switches
                .load(std::sync::atomic::Ordering::Relaxed),
            home_relay,
        }
    }

    /// Opens an outgoing TCP→QUIC tunnel to a camera via the ALREADY running hub node.
    /// Do not create a second P2pNode with the same key: two nodes with one EndpointId
    /// conflict on the relay and overwrite each other's address in the address book.
    pub fn dial_peer(&self, peer_id: &str, peer_addr_json: &str) -> Result<u16, String> {
        if let Ok(mut map) = self.peer_dialers.lock() {
            if let Some((cached_addr, port, handle)) = map.get(peer_id) {
                if cached_addr == peer_addr_json && !handle.is_finished() {
                    return Ok(*port);
                }
                if let Some((_, _, old_handle)) = map.remove(peer_id) {
                    old_handle.abort();
                }
            }
            let peer_addr: EndpointAddr = serde_json::from_str(peer_addr_json)
                .map_err(|e| format!("Некорректный P2P-адрес камеры: {e}"))?;
            let listener = self
                .runtime
                .block_on(TcpListener::bind("127.0.0.1:0"))
                .map_err(|e| format!("Не удалось открыть локальный порт туннеля: {e}"))?;
            let port = listener
                .local_addr()
                .map_err(|e| format!("Ошибка локального адреса: {e}"))?
                .port();
            let handle = self.runtime.spawn(run_client_loop(
                listener,
                self.endpoint.clone(),
                peer_addr,
                Arc::clone(&self.last_error),
                Arc::clone(&self.relay_switches),
                self.relay_opts.clone(),
            ));
            map.insert(
                peer_id.to_string(),
                (peer_addr_json.to_string(), port, handle),
            );
            p2p_log(&format!(
                "Исходящий туннель к камере {peer_id} открыт на основном узле (порт {port})"
            ));
            Ok(port)
        } else {
            Err("Ошибка блокировки реестра туннелей".to_string())
        }
    }

    pub fn peer_dialer_port(&self, peer_id: &str, peer_addr_json: &str) -> Option<u16> {
        let map = self.peer_dialers.lock().ok()?;
        let (cached_addr, port, handle) = map.get(peer_id)?;
        if cached_addr == peer_addr_json && !handle.is_finished() {
            Some(*port)
        } else {
            None
        }
    }

    pub fn close_peer_dialer(&self, peer_id: &str) {
        if let Ok(mut map) = self.peer_dialers.lock() {
            if let Some((_, _, handle)) = map.remove(peer_id) {
                handle.abort();
            }
        }
    }

    /// Forces the home relay to switch to the next n0 region without recreating the node.
    pub fn rotate_home_relay(&self) -> Option<String> {
        self.runtime.block_on(rotate_home_relay(
            &self.endpoint,
            &self.relay_switches,
            &self.relay_opts,
        ))
    }

    /// Gracefully closes the QUIC node before stopping guard mode or switching roles.
    pub fn shutdown(self) {
        if let Ok(mut map) = self.peer_dialers.lock() {
            for (_, (_, _, handle)) in map.drain() {
                handle.abort();
            }
        }
        self.runtime.block_on(self.endpoint.close());
    }
}

/// Watches `endpoint.watch_addr()` and updates the cached address when the relay or network changes.
fn spawn_addr_tracker(
    endpoint: &Endpoint,
    runtime: &Runtime,
) -> Arc<std::sync::Mutex<EndpointAddr>> {
    let latest = Arc::new(std::sync::Mutex::new(endpoint.addr()));
    let slot = Arc::clone(&latest);
    let mut watcher = endpoint.watch_addr();
    let closed = endpoint.closed();
    runtime.spawn(async move {
        closed
            .run_until(async move {
                while let Ok(addr) = watcher.updated().await {
                    if let Ok(mut guard) = slot.lock() {
                        *guard = addr;
                    }
                }
            })
            .await;
    });
    latest
}

async fn run_hub_loop(
    endpoint: Endpoint,
    local_tcp_port: u16,
    allow: PeerAllowlist,
    last_error: Arc<std::sync::Mutex<Option<String>>>,
) {
    while let Some(incoming) = endpoint.accept().await {
        let allow = Arc::clone(&allow);
        let err_slot = Arc::clone(&last_error);
        tokio::spawn(async move {
            let conn = match incoming.await {
                Ok(c) => {
                    // A successful connection clears the previous handshake failure error.
                    if let Ok(mut slot) = err_slot.lock() {
                        *slot = None;
                    }
                    c
                }
                Err(_) => {
                    // An aborted incoming handshake (e.g., a cancelled direct-path probe
                    // when switching to a relay) is a normal remote event, not a node failure.
                    return;
                }
            };
            let remote = conn.remote_id().to_string();
            if !allow(&remote) {
                p2p_log(&format!(
                    "Отклонён входящий P2P-узел {remote}: нет в списке допущенных"
                ));
                conn.close(1u32.into(), b"peer not registered");
                return;
            }
            loop {
                let (send, recv) = match conn.accept_bi().await {
                    Ok(streams) => streams,
                    Err(_) => break, // connection closed by the remote side
                };
                let err_slot = Arc::clone(&err_slot);
                tokio::spawn(async move {
                    match TcpStream::connect(("127.0.0.1", local_tcp_port)).await {
                        Ok(tcp) => {
                            if let Err(e) = pipe_quic_tcp(send, recv, tcp).await {
                                if let Ok(mut slot) = err_slot.lock() {
                                    *slot = Some(format!("Ошибка пересылки P2P: {e}"));
                                }
                            }
                        }
                        Err(e) => {
                            if let Ok(mut slot) = err_slot.lock() {
                                *slot = Some(format!("Локальный сервер «мозга» недоступен: {e}"));
                            }
                        }
                    }
                });
            }
        });
    }
}

/// Home relay rotation candidates: custom VPS relay first, then n0 regions.
fn relay_candidates(opts: &P2pRelayOptions) -> Vec<iroh::RelayConfig> {
    let mut list: Vec<iroh::RelayConfig> = Vec::with_capacity(5);
    if let Some(custom) = opts.custom_config() {
        list.push(custom);
    }
    list.extend(prod_relays());
    list
}

/// Production n0 relays for hot-switching when the current region degrades.
fn prod_relays() -> Vec<iroh::RelayConfig> {
    vec![
        iroh::defaults::prod::default_eu_relay(),
        iroh::defaults::prod::default_na_east_relay(),
        iroh::defaults::prod::default_na_west_relay(),
        iroh::defaults::prod::default_ap_relay(),
    ]
}

/// Hot-swaps the home relay: the key and open QUIC connections are preserved,
/// while `watch_addr()` publishes the new node address to peers.
async fn rotate_home_relay(
    endpoint: &Endpoint,
    switches: &Arc<std::sync::atomic::AtomicU32>,
    opts: &P2pRelayOptions,
) -> Option<String> {
    let current = endpoint.home_relay_status().get();
    let current_url = current.first().map(|r| r.url().clone())?;
    let candidates = relay_candidates(opts);
    let idx = candidates
        .iter()
        .position(|c| c.url == current_url)
        .unwrap_or(0);
    let next = &candidates[(idx + 1) % candidates.len()];
    if next.url == current_url {
        return None;
    }
    endpoint
        .insert_relay(next.url.clone(), Arc::new(next.clone()))
        .await;
    endpoint.remove_relay(&current_url).await;
    switches.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    p2p_log(&format!(
        "Домашний релей переключён на лету: {current_url} -> {}",
        next.url
    ));
    Some(next.url.to_string())
}

/// Checks whether our own link to the relay is broken (rather than the remote peer just being offline).
fn local_relay_unhealthy(endpoint: &Endpoint) -> bool {
    let relays = endpoint.home_relay_status().get();
    if relays.iter().any(|r| r.is_connected()) {
        return false;
    }
    endpoint.addr().relay_urls().next().is_none() || relays.iter().any(|r| r.last_error().is_some())
}

/// Relay watchdog: switches regions on an explicit error or silent loss of the home relay.
fn spawn_relay_watchdog(
    endpoint: &Endpoint,
    runtime: &Runtime,
    switches: Arc<std::sync::atomic::AtomicU32>,
    relay_opts: P2pRelayOptions,
) {
    let ep = endpoint.clone();
    let closed = endpoint.closed();
    runtime.spawn(async move {
        closed
            .run_until(async move {
                let mut ticker = tokio::time::interval(std::time::Duration::from_secs(30));
                let mut ever_online = false;
                let mut silent_ticks = 0u32;
                loop {
                    ticker.tick().await;
                    let relays = ep.home_relay_status().get();
                    let connected = relays.iter().any(|r| r.is_connected());
                    let has_relay_addr = ep.addr().relay_urls().next().is_some();
                    if connected && has_relay_addr {
                        ever_online = true;
                        silent_ticks = 0;
                        continue;
                    }
                    let explicit_error = relays
                        .iter()
                        .any(|r| !r.is_connected() && r.last_error().is_some());
                    if ever_online && !connected {
                        silent_ticks += 1;
                    } else {
                        silent_ticks = 0;
                    }
                    // Silent relay loss without last_error: two consecutive ticks (~60 s) after being online.
                    if (explicit_error || silent_ticks >= 2)
                        && rotate_home_relay(&ep, &switches, &relay_opts)
                            .await
                            .is_some()
                    {
                        p2p_log("Сторож восстановил потерянное соединение с релеем");
                        silent_ticks = 0;
                    }
                }
            })
            .await;
    });
}

async fn run_client_loop(
    listener: TcpListener,
    endpoint: Endpoint,
    hub_addr: EndpointAddr,
    last_error: Arc<std::sync::Mutex<Option<String>>>,
    relay_switches: Arc<std::sync::atomic::AtomicU32>,
    relay_opts: P2pRelayOptions,
) {
    while let Ok((tcp, _)) = listener.accept().await {
        let ep = endpoint.clone();
        let addr = hub_addr.clone();
        let err_slot = Arc::clone(&last_error);
        let switches = Arc::clone(&relay_switches);
        let opts = relay_opts.clone();
        tokio::spawn(async move {
            // Up to three attempts per local HTTP request: a brief hub restart
            // or Wi-Fi ↔ 4G route change should not immediately drop the viewer connection.
            for attempt in 0..3 {
                if attempt > 0 {
                    tokio::time::sleep(std::time::Duration::from_millis(400)).await;
                }
                let conn = match ep.connect(addr.clone(), ALPN).await {
                    Ok(c) => c,
                    Err(e) => {
                        p2p_log(&format!(
                            "Ошибка подключения к «мозгу» (попытка {}): {e}",
                            attempt + 1
                        ));
                        if attempt == 0 && local_relay_unhealthy(&ep) {
                            // Rotate our relay only when our link to it is broken,
                            // not when the remote camera is offline or its address is stale.
                            if rotate_home_relay(&ep, &switches, &opts).await.is_some() {
                                let _ = tokio::time::timeout(
                                    std::time::Duration::from_millis(2_500),
                                    ep.online(),
                                )
                                .await;
                            }
                        }
                        if let Ok(mut slot) = err_slot.lock() {
                            *slot = Some(format!("Не удалось подключиться к P2P-«мозгу»: {e}"));
                        }
                        continue;
                    }
                };
                let (send, recv) = match conn.open_bi().await {
                    Ok(streams) => streams,
                    Err(e) => {
                        p2p_log(&format!(
                            "Ошибка открытия P2P-потока (попытка {}): {e}",
                            attempt + 1
                        ));
                        if let Ok(mut slot) = err_slot.lock() {
                            *slot = Some(format!("Ошибка открытия P2P-потока: {e}"));
                        }
                        continue;
                    }
                };
                // A successful connection clears the error from the previous dropped session;
                // otherwise Kotlin would still treat the recovered tunnel as broken.
                if let Ok(mut slot) = err_slot.lock() {
                    *slot = None;
                }
                if let Err(e) = pipe_quic_tcp(send, recv, tcp).await {
                    p2p_log(&format!("Ошибка пересылки P2P: {e}"));
                    if let Ok(mut slot) = err_slot.lock() {
                        *slot = Some(format!("Ошибка пересылки P2P: {e}"));
                    }
                }
                return;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::time::Duration;

    #[test]
    fn local_relay_check_reports_no_relay_when_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let allow: PeerAllowlist = Arc::new(|_| true);
        let node = P2pNode::start_local(dir.path(), None, 0, allow).unwrap();
        // Without a relay (local test mode) the node's address contains no Relay,
        // so the watchdog must treat the relay link as broken on an outgoing connection attempt.
        assert!(local_relay_unhealthy(&node.endpoint));
        node.shutdown();
    }

    #[test]
    fn identity_persists_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let allow: PeerAllowlist = Arc::new(|_| true);
        let first = P2pNode::start_local(dir.path(), None, 0, allow.clone()).unwrap();
        let id1 = first.endpoint_id();
        assert!(dir.path().join(KEY_FILE).is_file());
        first.shutdown();

        let second = P2pNode::start_local(dir.path(), None, 0, allow).unwrap();
        assert_eq!(id1, second.endpoint_id());
    }

    #[test]
    fn network_change_keeps_endpoint_id_and_cached_addr() {
        let dir = tempfile::tempdir().unwrap();
        let allow: PeerAllowlist = Arc::new(|_| true);
        let node = P2pNode::start_local(dir.path(), None, 0, allow).unwrap();
        let before_id = node.endpoint_id();
        let before_addr = node.endpoint_addr_json().unwrap();

        // Simulate an Android ConnectivityManager signal: the node stays the same,
        // and the cached address remains a valid EndpointAddr with the same key.
        node.notify_network_change();
        let parsed: EndpointAddr =
            serde_json::from_str(&node.endpoint_addr_json().unwrap()).unwrap();
        assert_eq!(node.endpoint_id(), before_id);
        assert_eq!(parsed.id.to_string(), before_id);
        assert!(before_addr.contains(&before_id));
        assert!(!node.wait_online(Duration::from_millis(100)));
    }

    #[test]
    fn camera_talks_to_hub_over_quic_tunnel() {
        // Local HTTP server of the hub
        let http = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let http_port = http.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((mut s, _)) = http.accept() {
                let mut buf = [0u8; 256];
                let mut total = 0;
                while total < 120 {
                    let n = s.read(&mut buf[total..]).unwrap();
                    if n == 0 {
                        break;
                    }
                    total += n;
                    if buf[..total].windows(4).any(|w| w == b"\r\n\r\n") && total >= 65 {
                        break;
                    }
                }
                assert!(String::from_utf8_lossy(&buf[..total]).starts_with("POST /pair"));
                s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                    .unwrap();
            }
        });

        let hub_dir = tempfile::tempdir().unwrap();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen_clone = Arc::clone(&seen);
        let hub = P2pNode::start_local(
            hub_dir.path(),
            None,
            http_port,
            Arc::new(move |id| {
                seen_clone.lock().unwrap().push(id.to_string());
                true
            }),
        )
        .unwrap();
        let hub_json = hub.endpoint_addr_json().unwrap();

        let cam_dir = tempfile::tempdir().unwrap();
        let cam =
            P2pNode::start_local(cam_dir.path(), Some(&hub_json), 0, Arc::new(|_| true)).unwrap();
        let cam_id = cam.endpoint_id();

        let mut sock = std::net::TcpStream::connect(("127.0.0.1", cam.local_port())).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        // Simulate HttpURLConnection: headers first, a pause, then the body without closing the stream.
        sock.write_all(b"POST /pair HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 13\r\n\r\n")
            .unwrap();
        sock.flush().unwrap();
        std::thread::sleep(Duration::from_millis(100));
        sock.write_all(b"{\"code\":123}").unwrap();
        let mut out = Vec::new();
        sock.read_to_end(&mut out).unwrap();
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("200 OK"), "неожиданный ответ: {text}");
        assert_eq!(seen.lock().unwrap().as_slice(), &[cam_id]);
        assert_eq!(hub.status().last_error, None);
        assert_eq!(cam.status().last_error, None);
    }

    #[test]
    fn unauthorized_peer_is_rejected() {
        let hub_dir = tempfile::tempdir().unwrap();
        let hub = P2pNode::start_local(
            hub_dir.path(),
            None,
            0,
            Arc::new(|_| false), // deny everyone
        )
        .unwrap();
        let hub_json = hub.endpoint_addr_json().unwrap();

        let cam_dir = tempfile::tempdir().unwrap();
        let cam =
            P2pNode::start_local(cam_dir.path(), Some(&hub_json), 0, Arc::new(|_| true)).unwrap();
        let mut sock = std::net::TcpStream::connect(("127.0.0.1", cam.local_port())).unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        sock.write_all(b"GET /ping HTTP/1.0\r\n\r\n").unwrap();
        let mut buf = [0u8; 64];
        let n = sock.read(&mut buf).unwrap_or(0);
        assert_eq!(n, 0, "неавторизованный узел не должен получить ответ");
    }
}
