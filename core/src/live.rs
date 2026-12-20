//! On-demand live viewing sessions (spec, section 5.5).
//! One-time key per session, limited link lifetime, auto-close, and a graceful fallback.

use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveTransportChoice {
    Tunnel,
    OwnServer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LiveStartResult {
    Ready {
        url: String,
        expires_in_secs: u32,
    },
    /// Tunnel is unavailable — automatic fallback to a short "current" clip (spec, section 5.5).
    FallbackToClip {
        reason: String,
        advice: String,
    },
}

struct LiveSession {
    viewer_chat_id: i64,
    expires_at_ms: i64,
    used: bool,
}

pub struct LiveSessions {
    ttl_ms: i64,
    sessions: HashMap<String, LiveSession>,
}

impl LiveSessions {
    pub fn new(ttl_secs: u32) -> Self {
        Self {
            ttl_ms: i64::from(ttl_secs) * 1000,
            sessions: HashMap::new(),
        }
    }

    pub fn open_session(&mut self, token: &str, viewer_chat_id: i64, now_ms: i64) -> String {
        self.sessions.retain(|_, s| s.expires_at_ms > now_ms);
        self.sessions.insert(
            token.to_string(),
            LiveSession {
                viewer_chat_id,
                expires_at_ms: now_ms + self.ttl_ms,
                used: false,
            },
        );
        format!("http://192.168.1.2/live/{token}")
    }

    /// One-time link entry: subsequent access with the same key is rejected.
    pub fn consume(&mut self, token: &str, now_ms: i64) -> Option<i64> {
        let session = self.sessions.get_mut(token)?;
        if session.used || session.expires_at_ms <= now_ms {
            return None;
        }
        session.used = true;
        Some(session.viewer_chat_id)
    }

    pub fn active_count(&self, now_ms: i64) -> usize {
        self.sessions
            .values()
            .filter(|s| s.expires_at_ms > now_ms)
            .count()
    }

    /// Open a viewing session on the device: only one active viewer at a time.
    pub fn issue(&mut self, token: &str, viewer_chat_id: i64, now_ms: i64) -> u32 {
        self.sessions.clear();
        self.sessions.insert(
            token.to_string(),
            LiveSession {
                viewer_chat_id,
                expires_at_ms: now_ms + self.ttl_ms,
                used: false,
            },
        );
        (self.ttl_ms / 1000) as u32
    }

    /// Validate the token when streaming frames (does not consume the session on the first frame).
    pub fn is_valid(&self, token: &str, now_ms: i64) -> bool {
        self.sessions
            .get(token)
            .map(|s| !s.used && s.expires_at_ms > now_ms)
            .unwrap_or(false)
    }

    pub fn revoke(&mut self, token: &str) {
        self.sessions.remove(token);
    }

    /// Graceful path selection: if the tunnel service failed to start, do not leave the user stuck.
    pub fn tunnel_unavailable(reason: &str, own_server_configured: bool) -> LiveStartResult {
        let advice = if own_server_configured {
            "Проверьте доступность вашего сервера или попробуйте позже.".to_string()
        } else {
            "Бесплатные туннели иногда недоступны. Стабильный просмотр без третьих лиц — через свой сервер (VPS): настроить самостоятельно или с нашей помощью.".to_string()
        };
        LiveStartResult::FallbackToClip {
            reason: format!("Туннель недоступен: {reason}. Отправлен короткий ролик «сейчас»."),
            advice,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_time_token_expires_and_cannot_be_reused() {
        let mut sessions = LiveSessions::new(300);
        sessions.open_session("abc", 42, 1_000);
        assert_eq!(sessions.active_count(1_000), 1);
        assert_eq!(sessions.consume("abc", 2_000), Some(42));
        assert_eq!(sessions.consume("abc", 3_000), None);
        sessions.open_session("def", 42, 1_000);
        assert_eq!(sessions.consume("def", 1_000 + 300_001), None);
    }

    #[test]
    fn issued_session_allows_stream_until_revoked_or_expired() {
        let mut sessions = LiveSessions::new(60);
        sessions.issue("first", 7, 1_000);
        assert!(sessions.is_valid("first", 2_000));
        sessions.issue("second", 8, 3_000);
        assert!(!sessions.is_valid("first", 3_000));
        assert!(sessions.is_valid("second", 3_000));
        sessions.revoke("second");
        assert!(!sessions.is_valid("second", 3_000));
        sessions.issue("third", 9, 3_000);
        assert!(!sessions.is_valid("third", 3_000 + 60_001));
    }

    #[test]
    fn tunnel_failure_falls_back_to_clip_with_vps_advice() {
        let res = LiveSessions::tunnel_unavailable("service offline", false);
        match res {
            LiveStartResult::FallbackToClip { reason, advice } => {
                assert!(reason.contains("ролик «сейчас»"));
                assert!(advice.contains("VPS"));
            }
            LiveStartResult::Ready { .. } => panic!("ожидался откат"),
        }
    }
}
