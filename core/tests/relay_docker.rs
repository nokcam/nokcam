//! Live integration test against a local Docker `iroh-relay` container.
//! Run with:
//! NOKCAM_TEST_RELAY_URL=http://127.0.0.1:13340 NOKCAM_TEST_RELAY_TOKEN=test-relay-token-123 NOKCAM_TEST_RELAY_METRICS=http://127.0.0.1:19090/metrics cargo test -p nokcam_core --test relay_docker -- --nocapture

use std::sync::Arc;
use std::time::Duration;

use nokcam_core::p2p::{P2pNode, P2pRelayOptions};

fn env_or_skip(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|s| !s.trim().is_empty())
}

#[test]
fn custom_docker_relay_auth_traffic_and_rotation() {
    let Some(url) = env_or_skip("NOKCAM_TEST_RELAY_URL") else {
        eprintln!("NOKCAM_TEST_RELAY_URL not set; skipping live Docker relay test");
        return;
    };
    let Some(token) = env_or_skip("NOKCAM_TEST_RELAY_TOKEN") else {
        eprintln!("NOKCAM_TEST_RELAY_TOKEN not set; skipping live Docker relay test");
        return;
    };
    let metrics_url = env_or_skip("NOKCAM_TEST_RELAY_METRICS");

    // 1. Wrong token must be rejected by the relay's shared_token access control.
    let bad = P2pNode::start_with_key_and_relays(
        iroh::SecretKey::generate(),
        None,
        0,
        Arc::new(|_| true),
        P2pRelayOptions {
            relay_url: Some(url.clone()),
            relay_token: Some("wrong-token".into()),
        },
    )
    .expect("start with bad token");
    std::thread::sleep(Duration::from_secs(2));
    let bad_status = bad.status();
    assert_ne!(
        bad_status
            .home_relay
            .as_deref()
            .map(|s| s.trim_end_matches('/')),
        Some(url.trim_end_matches('/')),
        "wrong token must not use the custom relay: {bad_status:?}"
    );
    bad.shutdown();

    // 2. Correct token connects and reports the custom relay as home relay.
    let hub = P2pNode::start_with_key_and_relays(
        iroh::SecretKey::generate(),
        None,
        0,
        Arc::new(|_| true),
        P2pRelayOptions {
            relay_url: Some(url.clone()),
            relay_token: Some(token.clone()),
        },
    )
    .expect("start hub with valid token");
    assert!(
        hub.wait_online(Duration::from_secs(10)),
        "hub did not connect to any relay"
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let hub_status = loop {
        let st = hub.status();
        if st.home_relay.as_deref() == Some(url.trim_end_matches('/')) {
            break st;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "expected custom relay as home relay, got: {st:?}"
        );
        std::thread::sleep(Duration::from_millis(200));
    };
    assert_eq!(
        hub_status.home_relay.as_deref(),
        Some(url.trim_end_matches('/')),
        "expected custom relay as home relay"
    );

    // 3. Rotation moves the endpoint from the custom relay to an n0 fallback relay.
    let rotated = hub.rotate_home_relay().expect("rotation target exists");
    assert_ne!(
        rotated.trim_end_matches('/'),
        url.trim_end_matches('/'),
        "rotation should leave the custom relay when requested"
    );
    assert!(
        hub.wait_online(Duration::from_secs(15)),
        "hub failed to fall back to n0 relay"
    );
    hub.shutdown();

    // 4. Pure relay transport check: force all QUIC traffic through the Docker relay only.
    if let Some(metrics) = metrics_url {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        runtime.block_on(async {
            let cfg: iroh::RelayConfig =
                iroh::RelayConfig::new(url.parse().unwrap(), None).with_auth_token(token.clone());
            let map: iroh::RelayMap = [cfg].into_iter().collect();
            let server = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
                .relay_mode(iroh::RelayMode::Custom(map.clone()))
                .bind_addr("127.0.0.1:0")
                .unwrap()
                .secret_key(iroh::SecretKey::generate())
                .alpns(vec![b"nokcam-relay-test/1".to_vec()])
                .bind()
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(10), server.online())
                .await
                .expect("server online via custom relay");

            let client = iroh::Endpoint::builder(iroh::endpoint::presets::Minimal)
                .relay_mode(iroh::RelayMode::Custom(map))
                .bind_addr("127.0.0.1:0")
                .unwrap()
                .secret_key(iroh::SecretKey::generate())
                .bind()
                .await
                .unwrap();
            tokio::time::timeout(Duration::from_secs(10), client.online())
                .await
                .expect("client online via custom relay");

            let payload = vec![0x5au8; 2 * 1024 * 1024];
            let server_task = tokio::spawn({
                let server = server.clone();
                async move {
                    let incoming = server.accept().await.expect("incoming connection");
                    let conn = incoming.await.expect("complete handshake");
                    let (mut send, mut recv) = conn.accept_bi().await.expect("bi stream");
                    let data = recv
                        .read_to_end(3 * 1024 * 1024)
                        .await
                        .expect("read payload");
                    send.write_all(&data).await.expect("echo payload");
                    send.finish().unwrap();
                    conn.closed().await;
                }
            });

            let addr = iroh::EndpointAddr::from_parts(
                server.id(),
                [iroh::TransportAddr::Relay(url.parse().unwrap())],
            );
            let conn = client.connect(addr, b"nokcam-relay-test/1").await.unwrap();
            let (mut send, mut recv) = conn.open_bi().await.unwrap();
            send.write_all(&payload).await.unwrap();
            send.finish().unwrap();
            let echoed = recv.read_to_end(3 * 1024 * 1024).await.unwrap();
            assert_eq!(echoed, payload);
            conn.close(0u32.into(), b"done");
            let _ = tokio::time::timeout(Duration::from_secs(5), server_task).await;

            let body = ureq::get(&metrics)
                .call()
                .expect("fetch metrics")
                .body_mut()
                .read_to_string()
                .expect("metrics body");
            let sent: u64 = body
                .lines()
                .find(|l| l.starts_with("relayserver_bytes_sent_total "))
                .and_then(|l| l.rsplit(' ').next())
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            // On a single host, iroh switches from the relay to a direct loopback path after the handshake,
            // so only hole-punching coordination messages (>64 KiB) pass through the container.
            assert!(
                sent >= 64 * 1024,
                "expected relay coordination traffic via Docker container, got {sent} bytes\n{body}"
            );
            eprintln!("Docker relay verified: {sent} bytes relayed through {url}");
            server.close().await;
            client.close().await;
        });
    }
}
