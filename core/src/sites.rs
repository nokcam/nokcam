//! Профиль владельца, мультиобъектность и пул нераспределённых устройств.
//! Геолокация не собирается: совпадение сети определяется только локальным
//! отпечатком Wi-Fi (хеш BSSID) или адресом шлюза подсети.

use base64::Engine;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::devices::{DeviceRole, PeerDevice};

pub const PROFILE_TICKET_PREFIX: &str = "NOKACC1.";
pub const PROFILE_TICKET_TTL_MS: i64 = 15 * 60 * 1_000;

type HmacSha256 = Hmac<Sha256>;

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

/// Локальный сетевой отпечаток объекта или устройства (без координат).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteNetworkHint {
    /// SHA-256-хеш Wi-Fi BSSID (аппаратного адреса точки доступа).
    #[serde(default)]
    pub wifi_hash: String,
    /// IPv4-адрес основного шлюза локальной сети (например, 192.168.31.1).
    #[serde(default)]
    pub gateway_ip: String,
}

impl SiteNetworkHint {
    pub fn from_wifi(ssid: &str, bssid: &str, gateway_ip: &str) -> Self {
        let bssid_clean = bssid.trim().to_ascii_lowercase();
        let wifi_hash = if !bssid_clean.is_empty() && bssid_clean != "02:00:00:00:00:00" {
            let mut hasher = Sha256::new();
            hasher.update(b"nokcam-wifi:");
            hasher.update(ssid.trim().as_bytes());
            hasher.update(b":");
            hasher.update(bssid_clean.as_bytes());
            format!("{:x}", hasher.finalize())
        } else {
            String::new()
        };
        Self {
            wifi_hash,
            gateway_ip: gateway_ip.trim().to_string(),
        }
    }

    /// Совпадает ли устройство с сетью объекта. Пустые отпечатки не совпадают никогда.
    pub fn matches(&self, other: &SiteNetworkHint) -> bool {
        if !self.wifi_hash.is_empty() && !other.wifi_hash.is_empty() {
            return self.wifi_hash == other.wifi_hash;
        }
        !self.gateway_ip.is_empty() && self.gateway_ip == other.gateway_ip
    }
}

/// Устройство, добавленное в профиль, но ещё не назначенное ни одному объекту.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnassignedDevice {
    pub device_id: String,
    pub name: String,
    pub public_key: String,
    #[serde(default)]
    pub p2p_addr: Option<String>,
    #[serde(default)]
    pub network_hint: Option<SiteNetworkHint>,
    pub last_seen_ms: i64,
}

/// Сохранённый объект (точка охраны) в профиле владельца.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Site {
    pub id: String,
    pub name: String,
    pub system_id: String,
    pub shared_secret: String,
    pub epoch: u64,
    #[serde(default)]
    pub successor_order: Vec<String>,
    #[serde(default)]
    pub peers: Vec<PeerDevice>,
    #[serde(default)]
    pub place_name: String,
    #[serde(default)]
    pub network_hint: Option<SiteNetworkHint>,
    #[serde(default)]
    pub hub_ip: Option<String>,
    #[serde(default)]
    pub hub_p2p: Option<String>,
    #[serde(default)]
    pub vps_host: Option<String>,
    #[serde(default)]
    pub guard_armed: bool,
    #[serde(default)]
    pub last_seen_ms: i64,
}

/// Запись об объекте, передаваемая в QR-токене входа на новом устройстве.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteTicketEntry {
    pub site_id: String,
    pub name: String,
    pub system_id: String,
    pub shared_secret: String,
    pub epoch: u64,
    #[serde(default)]
    pub hub_ip: Option<String>,
    #[serde(default)]
    pub hub_p2p: Option<String>,
    #[serde(default)]
    pub network_hint: Option<SiteNetworkHint>,
}

/// Содержимое QR-токена входа в профиль владельца (`NOKACC1.<base64url>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileTicket {
    pub v: u8,
    pub account_id: String,
    pub display_name: String,
    #[serde(default)]
    pub email: Option<String>,
    pub expires_at_ms: i64,
    #[serde(default)]
    pub pairing_code: String,
    #[serde(default)]
    pub sites: Vec<SiteTicketEntry>,
}

/// Пакет свежего состояния хаба для обновления кэша объекта в профиле.
#[derive(Debug, Clone)]
pub struct SiteStateUpdate<'a> {
    pub system_id: &'a str,
    pub epoch: u64,
    pub peers: Vec<PeerDevice>,
    pub place_name: &'a str,
    pub guard_armed: bool,
    pub network_hint: Option<SiteNetworkHint>,
    pub now_ms: i64,
}

/// Профиль владельца: аккаунт, список объектов и нераспределённые устройства.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OwnerProfile {
    pub account_id: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub display_name: String,
    /// Ключ HMAC-SHA256 для подписи токенов входа (хранится только на устройствах владельца).
    pub profile_secret: String,
    #[serde(default)]
    pub sites: Vec<Site>,
    #[serde(default)]
    pub unassigned: Vec<UnassignedDevice>,
    #[serde(default)]
    pub active_site_id: Option<String>,
}

impl Default for OwnerProfile {
    fn default() -> Self {
        Self::new("", None)
    }
}

impl OwnerProfile {
    pub fn new(display_name: &str, email: Option<String>) -> Self {
        Self {
            account_id: format!("acc-{}", random_hex(8)),
            email: email
                .filter(|e| !e.trim().is_empty())
                .map(|e| e.trim().to_string()),
            display_name: display_name.trim().to_string(),
            profile_secret: format!("psec-{}", random_hex(24)),
            sites: Vec::new(),
            unassigned: Vec::new(),
            active_site_id: None,
        }
    }

    pub fn set_email(&mut self, email: Option<String>) {
        self.email = email
            .map(|e| e.trim().to_string())
            .filter(|e| !e.is_empty() && e.contains('@'));
    }

    pub fn create_site(
        &mut self,
        name: &str,
        system_id: &str,
        shared_secret: &str,
    ) -> Result<Site, String> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 60 {
            return Err("Название объекта не может быть пустым или длиннее 60 символов".into());
        }
        if self
            .sites
            .iter()
            .any(|s| s.system_id == system_id && !system_id.is_empty())
        {
            return Err("Эта система уже привязана к объекту".into());
        }
        let site = Site {
            id: format!("site-{}", random_hex(4)),
            name: name.to_string(),
            system_id: system_id.to_string(),
            shared_secret: shared_secret.to_string(),
            epoch: 1,
            successor_order: Vec::new(),
            peers: Vec::new(),
            place_name: name.to_string(),
            network_hint: None,
            hub_ip: None,
            hub_p2p: None,
            vps_host: None,
            guard_armed: false,
            last_seen_ms: 0,
        };
        if self.active_site_id.is_none() {
            self.active_site_id = Some(site.id.clone());
        }
        self.sites.push(site.clone());
        Ok(site)
    }

    pub fn rename_site(&mut self, site_id: &str, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 60 {
            return false;
        }
        if let Some(s) = self.sites.iter_mut().find(|s| s.id == site_id) {
            s.name = name.to_string();
            return true;
        }
        false
    }

    pub fn remove_site(&mut self, site_id: &str) -> bool {
        let before = self.sites.len();
        self.sites.retain(|s| s.id != site_id);
        if self.active_site_id.as_deref() == Some(site_id) {
            self.active_site_id = self.sites.first().map(|s| s.id.clone());
        }
        self.sites.len() != before
    }

    pub fn set_active_site(&mut self, site_id: &str) -> bool {
        if self.sites.iter().any(|s| s.id == site_id) {
            self.active_site_id = Some(site_id.to_string());
            true
        } else {
            false
        }
    }

    pub fn active_site(&self) -> Option<&Site> {
        self.active_site_id
            .as_deref()
            .and_then(|id| self.sites.iter().find(|s| s.id == id))
    }

    pub fn active_site_mut(&mut self) -> Option<&mut Site> {
        let id = self.active_site_id.clone()?;
        self.sites.iter_mut().find(|s| s.id == id)
    }

    /// Обновить кэшированный реестр объекта по свежему состоянию хаба (для пульта владельца).
    pub fn update_site_state(&mut self, update: SiteStateUpdate) -> bool {
        if let Some(site) = self
            .sites
            .iter_mut()
            .find(|s| s.system_id == update.system_id)
        {
            site.epoch = site.epoch.max(update.epoch);
            site.peers = update.peers;
            if !update.place_name.trim().is_empty() {
                site.place_name = update.place_name.trim().to_string();
            }
            site.guard_armed = update.guard_armed;
            if update.network_hint.is_some() {
                site.network_hint = update.network_hint;
            }
            site.last_seen_ms = update.now_ms;
            return true;
        }
        false
    }

    /// Добавить или обновить устройство в пуле нераспределённых (без дублей по ключу).
    pub fn add_unassigned(&mut self, device: UnassignedDevice) {
        if let Some(existing) = self
            .unassigned
            .iter_mut()
            .find(|d| d.public_key == device.public_key || d.device_id == device.device_id)
        {
            if existing.name.trim().is_empty() {
                existing.name = device.name;
            }
            if device.p2p_addr.is_some() {
                existing.p2p_addr = device.p2p_addr;
            }
            if device.network_hint.is_some() {
                existing.network_hint = device.network_hint;
            }
            existing.last_seen_ms = device.last_seen_ms;
            return;
        }
        self.unassigned.push(device);
    }

    /// Найти нераспределённое устройство по ID.
    pub fn find_unassigned(&self, device_id: &str) -> Option<&UnassignedDevice> {
        self.unassigned.iter().find(|d| d.device_id == device_id)
    }

    /// Подсказать объект по совпадению Wi-Fi/шлюза без геолокации.
    pub fn suggest_site_for_unassigned(&self, device_id: &str) -> Option<&Site> {
        let dev = self.find_unassigned(device_id)?;
        let hint = dev.network_hint.as_ref()?;
        self.sites.iter().find(|s| {
            s.network_hint
                .as_ref()
                .map(|sh| hint.matches(sh))
                .unwrap_or(false)
        })
    }

    /// Назначить нераспределённое устройство в объект с указанием зоны.
    pub fn assign_unassigned(
        &mut self,
        device_id: &str,
        site_id: &str,
        name: &str,
        zone: &str,
        now_ms: i64,
    ) -> Result<PeerDevice, String> {
        if !self.sites.iter().any(|s| s.id == site_id) {
            return Err("Объект не найден".into());
        }
        let idx = self
            .unassigned
            .iter()
            .position(|d| d.device_id == device_id)
            .ok_or_else(|| "Нераспределённое устройство не найдено".to_string())?;
        let dev = self.unassigned.remove(idx);
        let site = self.sites.iter_mut().find(|s| s.id == site_id).unwrap();
        let peer = PeerDevice {
            id: dev.device_id,
            name: if name.trim().is_empty() {
                dev.name
            } else {
                name.trim().to_string()
            },
            role: DeviceRole::Camera,
            zone: if zone.trim().is_empty() {
                "Основная".into()
            } else {
                zone.trim().to_string()
            },
            address: None,
            public_key: dev.public_key,
            p2p_addr: dev.p2p_addr,
            last_seen_ms: now_ms,
            online: true,
            watchdog_alerted: false,
            guard_armed: false,
            guard_known: false,
            manual_disarmed: false,
            epoch: site.epoch,
            telemetry: None,
        };
        site.peers.retain(|p| p.id != peer.id);
        site.peers.push(peer.clone());
        Ok(peer)
    }

    /// Вернуть устройство из объекта обратно в нераспределённый пул.
    pub fn unassign_from_site(&mut self, site_id: &str, device_id: &str, now_ms: i64) -> bool {
        let Some(site) = self.sites.iter_mut().find(|s| s.id == site_id) else {
            return false;
        };
        let Some(idx) = site.peers.iter().position(|p| p.id == device_id) else {
            return false;
        };
        let network_hint = site.network_hint.clone();
        let peer = site.peers.remove(idx);
        site.successor_order.retain(|id| id != device_id);
        self.add_unassigned(UnassignedDevice {
            device_id: peer.id,
            name: peer.name,
            public_key: peer.public_key,
            p2p_addr: peer.p2p_addr,
            network_hint,
            last_seen_ms: now_ms,
        });
        true
    }

    /// Импортировать объект из токена профиля (обновляет ключ и адреса хаба без потери кэша камер).
    pub fn upsert_site_from_ticket(&mut self, entry: &SiteTicketEntry) -> Result<String, String> {
        if entry.name.trim().is_empty() || entry.system_id.trim().is_empty() {
            return Err("Некорректная запись объекта в токене".into());
        }
        if let Some(site) = self
            .sites
            .iter_mut()
            .find(|s| s.id == entry.site_id || s.system_id == entry.system_id)
        {
            site.name = entry.name.trim().to_string();
            site.system_id = entry.system_id.clone();
            if !entry.shared_secret.is_empty() {
                site.shared_secret = entry.shared_secret.clone();
            }
            site.epoch = site.epoch.max(entry.epoch);
            if entry.hub_ip.is_some() {
                site.hub_ip = entry.hub_ip.clone();
            }
            if entry.hub_p2p.is_some() {
                site.hub_p2p = entry.hub_p2p.clone();
            }
            if entry.network_hint.is_some() {
                site.network_hint = entry.network_hint.clone();
            }
            return Ok(site.id.clone());
        }
        let site = Site {
            id: entry.site_id.clone(),
            name: entry.name.trim().to_string(),
            system_id: entry.system_id.clone(),
            shared_secret: entry.shared_secret.clone(),
            epoch: entry.epoch,
            successor_order: Vec::new(),
            peers: Vec::new(),
            place_name: entry.name.trim().to_string(),
            network_hint: entry.network_hint.clone(),
            hub_ip: entry.hub_ip.clone(),
            hub_p2p: entry.hub_p2p.clone(),
            vps_host: None,
            guard_armed: false,
            last_seen_ms: 0,
        };
        self.sites.push(site.clone());
        Ok(site.id)
    }

    /// Обновить кэш удалённого объекта по данным его хаба (для пульта владельца).
    pub fn update_remote_site(
        &mut self,
        system_id: &str,
        peers: Vec<PeerDevice>,
        place_name: &str,
        guard_armed: bool,
        now_ms: i64,
    ) -> bool {
        let Some(site) = self.sites.iter_mut().find(|s| s.system_id == system_id) else {
            return false;
        };
        site.peers = peers;
        if !place_name.trim().is_empty() {
            site.place_name = place_name.trim().to_string();
        }
        site.guard_armed = guard_armed;
        site.last_seen_ms = now_ms;
        true
    }

    /// Перенести назначенную камеру из одного объекта профиля в другой без смены её `device_id`.
    pub fn move_peer_to_site(
        &mut self,
        device_id: &str,
        from_site_id: &str,
        to_site_id: &str,
        zone: &str,
    ) -> Result<PeerDevice, String> {
        if from_site_id == to_site_id {
            return Err("Камера уже находится в этом объекте".into());
        }
        if !self.sites.iter().any(|s| s.id == to_site_id) {
            return Err("Целевой объект не найден".into());
        }
        let from = self
            .sites
            .iter_mut()
            .find(|s| s.id == from_site_id)
            .ok_or_else(|| "Исходный объект не найден".to_string())?;
        let idx = from
            .peers
            .iter()
            .position(|p| p.id == device_id)
            .ok_or_else(|| "Камера не найдена в исходном объекте".to_string())?;
        let mut peer = from.peers.remove(idx);
        from.successor_order.retain(|id| id != device_id);
        peer.zone = if zone.trim().is_empty() {
            "Основная".into()
        } else {
            zone.trim().to_string()
        };
        peer.epoch = self
            .sites
            .iter()
            .find(|s| s.id == to_site_id)
            .map(|s| s.epoch)
            .unwrap_or(1);
        let target = self.sites.iter_mut().find(|s| s.id == to_site_id).unwrap();
        target.peers.retain(|p| p.id != peer.id);
        target.peers.push(peer.clone());
        Ok(peer)
    }

    /// Сформировать подписанный QR-токен входа в профиль (`NOKACC1.<base64url>`).
    pub fn create_profile_ticket_with_code(
        &self,
        now_ms: i64,
        ttl_ms: i64,
        pairing_code: &str,
    ) -> Result<String, String> {
        let ticket = ProfileTicket {
            v: 1,
            account_id: self.account_id.clone(),
            display_name: self.display_name.clone(),
            email: self.email.clone(),
            expires_at_ms: now_ms + ttl_ms.clamp(60_000, PROFILE_TICKET_TTL_MS),
            pairing_code: pairing_code.to_string(),
            sites: self
                .sites
                .iter()
                .filter(|s| !s.shared_secret.is_empty())
                .map(|s| SiteTicketEntry {
                    site_id: s.id.clone(),
                    name: s.name.clone(),
                    system_id: s.system_id.clone(),
                    shared_secret: s.shared_secret.clone(),
                    epoch: s.epoch,
                    hub_ip: s.hub_ip.clone(),
                    hub_p2p: s.hub_p2p.clone(),
                    network_hint: s.network_hint.clone(),
                })
                .collect(),
        };
        let payload = serde_json::to_vec(&ticket).map_err(|e| e.to_string())?;
        let mut mac = <HmacSha256 as Mac>::new_from_slice(self.profile_secret.as_bytes())
            .map_err(|e| e.to_string())?;
        mac.update(&payload);
        let sig = mac.finalize().into_bytes();
        let mut buf = Vec::with_capacity(payload.len() + sig.len() + 1);
        buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        buf.extend_from_slice(&payload);
        buf.extend_from_slice(&sig);
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf);
        Ok(format!("{PROFILE_TICKET_PREFIX}{b64}"))
    }

    /// Разобрать токен профиля на новом устройстве (без локального `profile_secret`).
    /// Подлинность канала подтверждается публичным ключом iroh хаба из токена
    /// и одноразовым кодом сопряжения при обращении к хабу.
    pub fn parse_profile_ticket(token: &str, now_ms: i64) -> Result<ProfileTicket, String> {
        let encoded = token
            .trim()
            .strip_prefix(PROFILE_TICKET_PREFIX)
            .ok_or_else(|| "Неверный формат токена профиля".to_string())?;
        let buf = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(encoded.trim())
            .map_err(|_| "Повреждённый токен профиля".to_string())?;
        if buf.len() < 4 + 32 {
            return Err("Слишком короткий токен профиля".into());
        }
        let len = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        if 4 + len + 32 != buf.len() {
            return Err("Некорректная длина токена профиля".into());
        }
        let payload = &buf[4..4 + len];
        let ticket: ProfileTicket = serde_json::from_slice(payload)
            .map_err(|e| format!("Нечитаемый токен профиля: {e}"))?;
        if ticket.v != 1 || ticket.expires_at_ms <= now_ms {
            return Err("QR-код входа истёк или не поддерживается".into());
        }
        Ok(ticket)
    }

    /// Проверить подпись и срок действия QR-токена входа.
    pub fn verify_profile_ticket(
        token: &str,
        profile_secret: &str,
        now_ms: i64,
    ) -> Result<ProfileTicket, String> {
        let encoded = token
            .trim()
            .strip_prefix(PROFILE_TICKET_PREFIX)
            .ok_or_else(|| "Неверный формат токена профиля".to_string())?;
        let buf = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(encoded.trim())
            .map_err(|_| "Повреждённый токен профиля".to_string())?;
        if buf.len() < 4 + 32 {
            return Err("Слишком короткий токен профиля".into());
        }
        let len = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        if 4 + len + 32 != buf.len() {
            return Err("Некорректная длина токена профиля".into());
        }
        let payload = &buf[4..4 + len];
        let sig = &buf[4 + len..];
        let mut mac = <HmacSha256 as Mac>::new_from_slice(profile_secret.as_bytes())
            .map_err(|e| e.to_string())?;
        mac.update(payload);
        mac.verify_slice(sig)
            .map_err(|_| "Подпись токена не совпала — вход отклонён".to_string())?;
        let ticket: ProfileTicket = serde_json::from_slice(payload)
            .map_err(|e| format!("Нечитаемый токен профиля: {e}"))?;
        if ticket.expires_at_ms <= now_ms {
            return Err("QR-код входа истёк — покажите новый на головном устройстве".into());
        }
        Ok(ticket)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn peer(id: &str, name: &str) -> PeerDevice {
        PeerDevice {
            id: id.into(),
            name: name.into(),
            role: DeviceRole::Camera,
            zone: "Основная".into(),
            address: None,
            public_key: format!("pk-{id}"),
            p2p_addr: None,
            last_seen_ms: 1_000,
            online: true,
            watchdog_alerted: false,
            guard_armed: false,
            guard_known: false,
            manual_disarmed: false,
            epoch: 1,
            telemetry: None,
        }
    }

    #[test]
    fn wifi_hint_matches_without_geolocation_and_ignores_empty() {
        let home = SiteNetworkHint::from_wifi("HomeWiFi", "AA:BB:CC:DD:EE:FF", "192.168.31.1");
        let same = SiteNetworkHint::from_wifi("HomeWiFi", "aa:bb:cc:dd:ee:ff", "192.168.31.1");
        let other = SiteNetworkHint::from_wifi("Dacha", "11:22:33:44:55:66", "192.168.1.1");
        assert!(home.matches(&same));
        assert!(!home.matches(&other));
        assert!(!SiteNetworkHint::default().matches(&SiteNetworkHint::default()));
        // Заглушка Android BSSID 02:00:00:00:00:00 не считается валидным хешем.
        let stub = SiteNetworkHint::from_wifi("HomeWiFi", "02:00:00:00:00:00", "192.168.31.1");
        assert!(stub.wifi_hash.is_empty());
        assert!(stub.matches(&SiteNetworkHint {
            wifi_hash: String::new(),
            gateway_ip: "192.168.31.1".into()
        }));
    }

    #[test]
    fn unassigned_pool_suggests_site_and_assigns_to_zone() {
        let mut profile = OwnerProfile::new("Владелец", Some("owner@example.com".into()));
        let site = profile.create_site("Квартира", "sys-1", "sec-1").unwrap();
        let hint = SiteNetworkHint::from_wifi("HomeWiFi", "AA:BB:CC:DD:EE:FF", "192.168.31.1");
        profile.sites[0].network_hint = Some(hint.clone());
        profile.sites.push(Site {
            id: "site-dacha".into(),
            name: "Дача".into(),
            ..site
        });

        profile.add_unassigned(UnassignedDevice {
            device_id: "cam-4g-1".into(),
            name: "POCO F3".into(),
            public_key: "pk-4g".into(),
            p2p_addr: Some("{\"id\":\"pk-4g\"}".into()),
            network_hint: Some(hint),
            last_seen_ms: 1_000,
        });
        profile.add_unassigned(UnassignedDevice {
            device_id: "cam-4g-1".into(),
            name: "POCO F3 дубль".into(),
            public_key: "pk-4g".into(),
            p2p_addr: None,
            network_hint: None,
            last_seen_ms: 2_000,
        });
        assert_eq!(profile.unassigned.len(), 1);
        assert_eq!(
            profile
                .suggest_site_for_unassigned("cam-4g-1")
                .unwrap()
                .name,
            "Квартира"
        );

        let assigned = profile
            .assign_unassigned("cam-4g-1", "site-dacha", "Крыльцо", "Двор", 3_000)
            .unwrap();
        assert_eq!(assigned.name, "Крыльцо");
        assert_eq!(assigned.zone, "Двор");
        assert!(profile.unassigned.is_empty());
        assert_eq!(profile.sites[1].peers.len(), 1);
        assert_eq!(profile.sites[0].peers.len(), 0);

        assert!(profile.unassign_from_site("site-dacha", "cam-4g-1", 4_000));
        assert_eq!(profile.unassigned.len(), 1);
    }

    #[test]
    fn move_peer_between_sites_preserves_id_and_zone() {
        let mut p = OwnerProfile::new("Owner", None);
        let a = p.create_site("Home", "sys-a", "sec-a").unwrap();
        let b = p.create_site("Shop", "sys-b", "sec-b").unwrap();
        p.sites[0].peers.push(peer("cam-9", "Door"));
        p.sites[0].successor_order.push("cam-9".into());
        let moved = p
            .move_peer_to_site("cam-9", &a.id, &b.id, "Warehouse")
            .unwrap();
        assert_eq!(moved.id, "cam-9");
        assert_eq!(moved.zone, "Warehouse");
        assert!(p.sites[0].peers.is_empty());
        assert!(p.sites[0].successor_order.is_empty());
        assert_eq!(p.sites[1].peers.len(), 1);
        assert!(
            p.move_peer_to_site("cam-9", &a.id, &b.id, "Warehouse")
                .is_err()
        );
        assert!(p.update_remote_site("sys-b", vec![moved], "Shop floor", true, 2_000));
        assert!(p.sites[1].guard_armed);
    }

    #[test]
    fn profile_ticket_roundtrip_rejects_tampering_and_expiry() {
        let mut profile = OwnerProfile::new("Владелец", Some("owner@example.com".into()));
        let mut site = profile
            .create_site("Дача", "sys-dacha", "sec-dacha")
            .unwrap();
        site.hub_p2p = Some("{\"id\":\"pk-hub\",\"addrs\":[]}".to_string());
        profile.sites[0] = site;

        let now = 1_000_000;
        let token = profile
            .create_profile_ticket_with_code(now, 60_000, "123456")
            .unwrap();
        assert!(token.starts_with(PROFILE_TICKET_PREFIX));
        let parsed =
            OwnerProfile::verify_profile_ticket(&token, &profile.profile_secret, now + 30_000)
                .unwrap();
        let parsed_local = OwnerProfile::parse_profile_ticket(&token, now + 30_000).unwrap();
        assert_eq!(parsed, parsed_local);
        assert_eq!(parsed.pairing_code, "123456");
        assert!(OwnerProfile::parse_profile_ticket(&token, now + 60_001).is_err());
        assert_eq!(parsed.account_id, profile.account_id);
        assert_eq!(parsed.sites.len(), 1);
        assert_eq!(parsed.sites[0].shared_secret, "sec-dacha");

        // Подмена полезной нагрузки ломает HMAC-подпись.
        let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(&token[PROFILE_TICKET_PREFIX.len()..])
            .unwrap();
        let mut tampered = raw.clone();
        let mid = tampered.len() / 2;
        tampered[mid] ^= 0x01;
        let bad = format!(
            "{PROFILE_TICKET_PREFIX}{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(tampered)
        );
        assert!(
            OwnerProfile::verify_profile_ticket(&bad, &profile.profile_secret, now + 30_000)
                .is_err()
        );

        // Чужой секрет профиля не принимает токен.
        assert!(OwnerProfile::verify_profile_ticket(&token, "wrong-secret", now + 30_000).is_err());
        // Истёкший токен отклоняется.
        assert!(
            OwnerProfile::verify_profile_ticket(&token, &profile.profile_secret, now + 60_001)
                .is_err()
        );
    }

    #[test]
    fn active_site_switch_and_state_sync() {
        let mut profile = OwnerProfile::new("Владелец", None);
        let a = profile.create_site("Квартира", "sys-a", "sec-a").unwrap();
        let b = profile.create_site("Магазин", "sys-b", "sec-b").unwrap();
        assert_eq!(profile.active_site().unwrap().id, a.id);
        assert!(profile.set_active_site(&b.id));
        assert_eq!(profile.active_site().unwrap().system_id, "sys-b");
        assert!(profile.update_site_state(SiteStateUpdate {
            system_id: "sys-b",
            epoch: 4,
            peers: vec![peer("cam-1", "Касса")],
            place_name: "Магазин",
            guard_armed: true,
            network_hint: None,
            now_ms: 9_000,
        }));
        assert_eq!(profile.active_site().unwrap().peers[0].name, "Касса");
        assert_eq!(profile.active_site().unwrap().epoch, 4);
        assert!(profile.remove_site(&b.id));
        assert_eq!(profile.active_site().unwrap().id, a.id);
    }
}
