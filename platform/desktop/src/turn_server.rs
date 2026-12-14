//! Встроенный STUN/TURN-сервер на чистом Rust (webrtc-rs/turn) для запуска узла на Windows без Docker.

use std::any::Any;
use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use turn::Error;
use turn::auth::{AuthHandler, generate_auth_key};
use turn::relay::RelayAddressGenerator;
use turn::server::Server;
use turn::server::config::{ConnConfig, ServerConfig};
use util::Conn;

struct StaticAuth {
    keys: HashMap<String, Vec<u8>>,
}

impl AuthHandler for StaticAuth {
    fn auth_handle(
        &self,
        username: &str,
        _realm: &str,
        _src_addr: SocketAddr,
    ) -> Result<Vec<u8>, Error> {
        self.keys.get(username).cloned().ok_or(Error::ErrFakeErr)
    }
}

/// UDP-сокет, игнорирующий WSAECONNRESET (ICMP «порт недоступен») на Windows,
/// чтобы одиночный отклик ОС не завершал цикл чтения TURN-сервера.
struct ResilientUdpConn {
    socket: tokio::net::UdpSocket,
    closed: AtomicBool,
}

impl ResilientUdpConn {
    fn new(socket: tokio::net::UdpSocket) -> Self {
        Self {
            socket,
            closed: AtomicBool::new(false),
        }
    }
}

#[async_trait]
impl Conn for ResilientUdpConn {
    async fn connect(&self, addr: SocketAddr) -> util::Result<()> {
        self.socket.connect(addr).await.map_err(Into::into)
    }

    async fn recv(&self, buf: &mut [u8]) -> util::Result<usize> {
        loop {
            match self.socket.recv(buf).await {
                Ok(n) => return Ok(n),
                Err(e)
                    if e.kind() == ErrorKind::ConnectionReset
                        && !self.closed.load(Ordering::Relaxed) =>
                {
                    continue;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    async fn recv_from(&self, buf: &mut [u8]) -> util::Result<(usize, SocketAddr)> {
        loop {
            match self.socket.recv_from(buf).await {
                Ok(pair) => return Ok(pair),
                Err(e)
                    if e.kind() == ErrorKind::ConnectionReset
                        && !self.closed.load(Ordering::Relaxed) =>
                {
                    continue;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    async fn send(&self, buf: &[u8]) -> util::Result<usize> {
        self.socket.send(buf).await.map_err(Into::into)
    }

    async fn send_to(&self, buf: &[u8], target: SocketAddr) -> util::Result<usize> {
        match self.socket.send_to(buf, target).await {
            Ok(n) => Ok(n),
            Err(e) if e.kind() == ErrorKind::ConnectionReset => Ok(buf.len()),
            Err(e) => Err(e.into()),
        }
    }

    fn local_addr(&self) -> util::Result<SocketAddr> {
        self.socket.local_addr().map_err(Into::into)
    }

    fn remote_addr(&self) -> Option<SocketAddr> {
        self.socket.peer_addr().ok()
    }

    async fn close(&self) -> util::Result<()> {
        self.closed.store(true, Ordering::Relaxed);
        Ok(())
    }

    fn as_any(&self) -> &(dyn Any + Send + Sync) {
        self
    }
}

/// Генератор релейных адресов с тем же устойчивым сокетом для каждой аллокации.
struct ResilientRelayGenerator {
    public_ip: IpAddr,
}

#[async_trait]
impl RelayAddressGenerator for ResilientRelayGenerator {
    fn validate(&self) -> std::result::Result<(), turn::Error> {
        Ok(())
    }

    fn supports_family(&self, use_ipv4: bool) -> bool {
        self.public_ip.is_ipv4() == use_ipv4
    }

    async fn allocate_conn(
        &self,
        use_ipv4: bool,
        requested_port: u16,
    ) -> std::result::Result<(Arc<dyn Conn + Send + Sync>, SocketAddr), turn::Error> {
        let bind_ip: IpAddr = if use_ipv4 {
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        } else {
            IpAddr::V6(Ipv6Addr::UNSPECIFIED)
        };
        let socket = tokio::net::UdpSocket::bind((bind_ip, requested_port)).await?;
        let conn = Arc::new(ResilientUdpConn::new(socket));
        let mut relay_addr = conn.local_addr()?;
        relay_addr.set_ip(self.public_ip);
        Ok((conn, relay_addr))
    }
}

/// Запускает UDP TURN-сервер. Возвращает дескриптор, который нужно держать открытым.
pub async fn start_turn_server(
    port: u16,
    public_ip: IpAddr,
    username: String,
    secret: String,
) -> Result<Server, String> {
    let realm = "nokcam.local".to_string();
    let mut keys = HashMap::new();
    keys.insert(
        username.clone(),
        generate_auth_key(&username, &realm, &secret),
    );

    let socket = tokio::net::UdpSocket::bind(("0.0.0.0", port))
        .await
        .map_err(|e| format!("не удалось открыть UDP {port}: {e}"))?;
    let conn = Arc::new(ResilientUdpConn::new(socket));

    let server = Server::new(ServerConfig {
        conn_configs: vec![ConnConfig {
            conn,
            relay_addr_generator: Box::new(ResilientRelayGenerator { public_ip }),
        }],
        realm,
        auth_handler: Arc::new(StaticAuth { keys }),
        channel_bind_timeout: std::time::Duration::from_secs(0),
        alloc_close_notify: None,
    })
    .await
    .map_err(|e| format!("ошибка инициализации TURN: {e}"))?;

    println!(
        "Встроенный TURN/STUN слушает 0.0.0.0:{port} (внешний адрес {public_ip}, пользователь {username})"
    );
    Ok(server)
}
