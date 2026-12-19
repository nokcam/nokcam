//! Временные гостевые ссылки живого просмотра через VPS-хаб (Ветвь 2, задача Н2).
//! Хранит активные сеансы в памяти процесса: при перезапуске VPS все гостевые ссылки истекают.

use std::collections::HashMap;

pub const MIN_GUEST_TTL_SECS: u32 = 60;
pub const MAX_GUEST_TTL_SECS: u32 = 1_800;
pub const DEFAULT_GUEST_TTL_SECS: u32 = 600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuestSession {
    pub device_id: String,
    pub upstream_port: u16,
    pub upstream_token: String,
    pub created_at_ms: i64,
    pub expires_at_ms: i64,
}

#[derive(Debug, Default)]
pub struct GuestLiveStore {
    sessions: HashMap<String, GuestSession>,
}

impl GuestLiveStore {
    pub fn create(
        &mut self,
        device_id: &str,
        upstream_port: u16,
        upstream_token: &str,
        ttl_secs: u32,
        now_ms: i64,
    ) -> (String, GuestSession) {
        self.sessions.retain(|_, s| s.expires_at_ms > now_ms);
        let ttl = ttl_secs.clamp(MIN_GUEST_TTL_SECS, MAX_GUEST_TTL_SECS);
        let token = format!("gst-{}{}", random_hex(8), random_hex(8));
        let session = GuestSession {
            device_id: device_id.to_string(),
            upstream_port,
            upstream_token: upstream_token.to_string(),
            created_at_ms: now_ms,
            expires_at_ms: now_ms + i64::from(ttl) * 1_000,
        };
        self.sessions.insert(token.clone(), session.clone());
        (token, session)
    }

    pub fn get(&mut self, token: &str, now_ms: i64) -> Option<GuestSession> {
        if token.len() != 36 || !token.starts_with("gst-") {
            return None;
        }
        if self
            .sessions
            .get(token)
            .map(|s| s.expires_at_ms <= now_ms)
            .unwrap_or(false)
        {
            self.sessions.remove(token);
            return None;
        }
        self.sessions.get(token).cloned()
    }

    pub fn revoke(&mut self, token: &str) -> bool {
        self.sessions.remove(token).is_some()
    }

    pub fn active_count(&mut self, now_ms: i64) -> usize {
        self.sessions.retain(|_, s| s.expires_at_ms > now_ms);
        self.sessions.len()
    }
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    if getrandom::fill(&mut buf).is_err() {
        let fallback = iroh::SecretKey::generate().to_bytes();
        let n = buf.len().min(fallback.len());
        buf[..n].copy_from_slice(&fallback[..n]);
    }
    let mut out = String::with_capacity(bytes * 2);
    for b in buf {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_ttl_is_clamped_and_expires() {
        let mut store = GuestLiveStore::default();
        let (token, session) = store.create("cam-1", 45001, "live-tok", 99_999, 1_000);
        assert_eq!(token.len(), 36);
        assert_eq!(session.expires_at_ms - session.created_at_ms, 1_800_000);
        assert!(store.get(&token, session.expires_at_ms - 1).is_some());
        assert!(store.get(&token, session.expires_at_ms).is_none());
        assert_eq!(store.active_count(session.expires_at_ms), 0);

        let (short, s2) = store.create("cam-2", 45002, "live-tok-2", 5, 10_000);
        assert_eq!(s2.expires_at_ms - s2.created_at_ms, 60_000);
        assert!(store.revoke(&short));
        assert!(store.get(&short, 10_001).is_none());
        assert!(store.get("../../etc/passwd", 10_001).is_none());
    }
}
