//! Диагностический мост ПК → P2P-узел телефона через iroh (QUIC + релеи n0).
//! Запуск: cargo run -p nokcam_core --example lab_bridge -- "<EndpointAddr JSON>"

use std::sync::Arc;
use std::time::Duration;

use iroh::SecretKey;
use nokcam_core::p2p::{P2pNode, PeerAllowlist};

fn main() {
    let addr_json = std::env::args()
        .nth(1)
        .expect("Нужен JSON P2P-адреса телефона");
    let allow: PeerAllowlist = Arc::new(|_| true);
    let node = P2pNode::start_with_key(SecretKey::generate(), Some(&addr_json), 0, allow)
        .expect("Не удалось запустить P2P-мост");
    println!("LAB_BRIDGE_PORT={}", node.local_port());
    println!("LAB_BRIDGE_ID={}", node.endpoint_id());
    loop {
        std::thread::sleep(Duration::from_secs(30));
        let status = node.status();
        if let Some(err) = status.last_error {
            eprintln!("P2P last_error: {err}");
        }
    }
}
