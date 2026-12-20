//! Signed alarm packets for offline Bluetooth relay without Wi-Fi or a router (spec, 3.4).
//! Each packet is signed with HMAC-SHA256 using the system key so a foreign device
//! cannot inject a false alarm into the mesh chain.

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

pub const RELAY_VERSION: u8 = 1;
pub const MAX_HOPS: u8 = 4;
pub const MAX_PACKET_BYTES: usize = 96 * 1024;
pub const MAX_THUMB_B64_LEN: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayPacket {
    pub v: u8,
    pub system_id: String,
    pub origin: String,
    pub seq: u64,
    pub kind: String,
    pub ts: i64,
    #[serde(default)]
    pub thumb_b64: String,
    pub hop: u8,
    pub mac: String,
}

#[derive(Serialize)]
struct UnsignedPacket<'a> {
    v: u8,
    system_id: &'a str,
    origin: &'a str,
    seq: u64,
    kind: &'a str,
    ts: i64,
    thumb_b64: &'a str,
    hop: u8,
}

fn compute_mac(secret: &str, packet: &UnsignedPacket<'_>) -> Result<String, String> {
    let canonical =
        serde_json::to_vec(packet).map_err(|e| format!("Ошибка сериализации пакета: {e}"))?;
    let mut mac = <HmacSha256 as Mac>::new_from_slice(secret.as_bytes())
        .map_err(|e| format!("Ошибка ключа HMAC: {e}"))?;
    mac.update(&canonical);
    let mut out = String::with_capacity(64);
    for b in mac.finalize().into_bytes() {
        out.push_str(&format!("{b:02x}"));
    }
    Ok(out)
}

/// Creates a signed JSON alarm packet for sending over Bluetooth.
pub fn seal(
    registry: &crate::devices::DeviceRegistry,
    origin: &str,
    seq: u64,
    kind: &str,
    thumb_b64: &str,
    hop: u8,
    ts: i64,
) -> Result<String, String> {
    let secret = registry.shared_secret.as_str();
    let system_id = registry.system_id.as_str();
    if secret.is_empty() || system_id.is_empty() || origin.is_empty() {
        return Err("Не заданы ключ или идентификаторы системы".to_string());
    }
    if thumb_b64.len() > MAX_THUMB_B64_LEN {
        return Err("Миниатюра для Bluetooth-ретрансляции слишком велика".to_string());
    }
    if hop > MAX_HOPS {
        return Err("Превышен лимит ретрансляций".to_string());
    }
    let unsigned = UnsignedPacket {
        v: RELAY_VERSION,
        system_id,
        origin,
        seq,
        kind,
        ts,
        thumb_b64,
        hop,
    };
    let mac = compute_mac(secret, &unsigned)?;
    serde_json::to_string(&RelayPacket {
        v: RELAY_VERSION,
        system_id: system_id.to_string(),
        origin: origin.to_string(),
        seq,
        kind: kind.to_string(),
        ts,
        thumb_b64: thumb_b64.to_string(),
        hop,
        mac,
    })
    .map_err(|e| format!("Ошибка упаковки ретрансляции: {e}"))
}

/// Verifies the signature and integrity of a packet received over Bluetooth.
pub fn verify_and_decode(
    secret: &str,
    expected_system_id: &str,
    raw: &str,
) -> Result<RelayPacket, String> {
    if raw.len() > MAX_PACKET_BYTES {
        return Err("Пакет ретрансляции превышает лимит размера".to_string());
    }
    let packet: RelayPacket =
        serde_json::from_str(raw).map_err(|e| format!("Некорректный пакет ретрансляции: {e}"))?;
    if packet.v != RELAY_VERSION {
        return Err(format!("Неподдерживаемая версия пакета: {}", packet.v));
    }
    if packet.system_id != expected_system_id {
        return Err("Пакет адресован другой системе".to_string());
    }
    if packet.hop > MAX_HOPS {
        return Err("Превышен лимит ретрансляций".to_string());
    }
    if packet.thumb_b64.len() > MAX_THUMB_B64_LEN {
        return Err("Слишком большая миниатюра в пакете".to_string());
    }
    let unsigned = UnsignedPacket {
        v: packet.v,
        system_id: &packet.system_id,
        origin: &packet.origin,
        seq: packet.seq,
        kind: &packet.kind,
        ts: packet.ts,
        thumb_b64: &packet.thumb_b64,
        hop: packet.hop,
    };
    let expected = compute_mac(secret, &unsigned)?;
    let provided = hex_to_bytes(&packet.mac)?;
    let mut mac = <HmacSha256 as Mac>::new_from_slice(secret.as_bytes())
        .map_err(|e| format!("Ошибка ключа HMAC: {e}"))?;
    mac.update(&serde_json::to_vec(&unsigned).map_err(|e| format!("Ошибка сериализации: {e}"))?);
    mac.verify_slice(&provided)
        .map_err(|_| format!("Неверная подпись пакета (ожидалась {expected})"))?;
    Ok(packet)
}

fn hex_to_bytes(s: &str) -> Result<Vec<u8>, String> {
    if s.len() != 64 {
        return Err("Некорректная длина подписи".to_string());
    }
    (0..32)
        .map(|i| {
            u8::from_str_radix(&s[i * 2..i * 2 + 2], 16)
                .map_err(|_| "Повреждённая подпись".to_string())
        })
        .collect()
}

/// Encodes a base64 thumbnail for relay, checking the Bluetooth packet size limit.
pub fn thumbnail_to_b64(jpeg: &[u8]) -> Result<String, String> {
    let encoded = B64.encode(jpeg);
    if encoded.len() > MAX_THUMB_B64_LEN {
        return Err("Снимок не помещается в лимит Bluetooth-пакета даже после сжатия".to_string());
    }
    Ok(encoded)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_packet_roundtrip_and_tamper_rejection() {
        let secret = "sec-test-128bit";
        let mut registry = crate::devices::DeviceRegistry::default();
        registry.system_id = "sys-1".into();
        registry.shared_secret = secret.into();
        let thumb = B64.encode(b"\xff\xd8fake-jpeg\xff\xd9");
        let sealed = seal(&registry, "cam-1", 7, "motion", &thumb, 0, 1_000).unwrap();
        let decoded = verify_and_decode(secret, "sys-1", &sealed).unwrap();
        assert_eq!(decoded.seq, 7);
        assert_eq!(decoded.origin, "cam-1");

        let mut tampered: serde_json::Value = serde_json::from_str(&sealed).unwrap();
        tampered["thumb_b64"] = serde_json::Value::String(B64.encode(b"evil"));
        assert!(verify_and_decode(secret, "sys-1", &tampered.to_string()).is_err());
        assert!(verify_and_decode("wrong-secret", "sys-1", &sealed).is_err());
        assert!(verify_and_decode(secret, "sys-2", &sealed).is_err());

        let too_far = seal(&registry, "cam-1", 8, "motion", "", MAX_HOPS + 1, 1_000);
        assert!(too_far.is_err());
    }

    #[test]
    fn forwarded_packet_keeps_origin_and_seq_across_hops() {
        let secret = "sec-test-128bit";
        let mut registry = crate::devices::DeviceRegistry::default();
        registry.system_id = "sys-1".into();
        registry.shared_secret = secret.into();
        let cfg = B64.encode(br#"{"ssid":"NOKCAM-ABCD","password":"secret-pass-123"}"#);
        let original = seal(&registry, "cam-hub", 99, "hotspot_cfg", &cfg, 0, 1_000).unwrap();
        let hop1 = seal(&registry, "cam-hub", 99, "hotspot_cfg", &cfg, 1, 1_000).unwrap();
        let decoded = verify_and_decode(secret, "sys-1", &hop1).unwrap();
        let first = verify_and_decode(secret, "sys-1", &original).unwrap();
        assert_eq!(decoded.hop, 1);
        assert_eq!(decoded.origin, first.origin);
        assert_eq!(decoded.seq, first.seq);
        assert!(
            seal(
                &registry,
                "cam-hub",
                99,
                "hotspot_cfg",
                &cfg,
                MAX_HOPS,
                1_000
            )
            .is_ok()
        );
        assert!(
            seal(
                &registry,
                "cam-hub",
                99,
                "hotspot_cfg",
                &cfg,
                MAX_HOPS + 1,
                1_000
            )
            .is_err()
        );
    }
}
