//! Встроенный STUN/TURN-сервер на чистом Rust (webrtc-rs/turn) для запуска узла на Windows без Docker.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use turn::Error;
use turn::auth::{AuthHandler, generate_auth_key};
use turn::relay::relay_static::RelayAddressGeneratorStatic;
use turn::server::Server;
use turn::server::config::{ConnConfig, ServerConfig};
use util::vnet::net::Net;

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

    let conn = Arc::new(
        tokio::net::UdpSocket::bind(("0.0.0.0", port))
            .await
            .map_err(|e| format!("не удалось открыть UDP {port}: {e}"))?,
    );

    let server = Server::new(ServerConfig {
        conn_configs: vec![ConnConfig {
            conn,
            relay_addr_generator: Box::new(RelayAddressGeneratorStatic {
                relay_address: public_ip,
                address: "0.0.0.0".to_owned(),
                net: Arc::new(Net::new(None)),
            }),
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
