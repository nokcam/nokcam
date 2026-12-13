//! Реестр устройств системы, сопряжение по одноразовому коду и очередь преемников «мозга» (ТЗ, 4.5 и 5.5).

use serde::{Deserialize, Serialize};

pub const PAIRING_TTL_MS: i64 = 5 * 60 * 1_000;
pub const HUB_SILENCE_TIMEOUT_MS: i64 = 45_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceRole {
    /// Головное устройство («мозг»): хранит реестр, принимает события камер.
    Hub,
    /// Камера («глаза»): снимает, детектирует движение, шлёт события на «мозг».
    Camera,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerDevice {
    pub id: String,
    pub name: String,
    pub role: DeviceRole,
    pub address: Option<String>,
    pub public_key: String,
    #[serde(default)]
    pub p2p_addr: Option<String>,
    pub last_seen_ms: i64,
    pub online: bool,
    pub epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingOffer {
    pub code: String,
    pub expires_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemTicket {
    pub system_id: String,
    pub shared_secret: String,
    pub epoch: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceRegistry {
    pub system_id: String,
    pub shared_secret: String,
    pub local_role: DeviceRole,
    pub devices: Vec<PeerDevice>,
    pub successor_order: Vec<String>,
    pub current_epoch: u64,
    pairing: Option<PairingOffer>,
    pub hub_last_seen_ms: i64,
}

impl Default for DeviceRegistry {
    fn default() -> Self {
        let now_seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(42);
        Self {
            system_id: format!("sys-{now_seed:x}"),
            shared_secret: format!("sec-{:x}-{:x}", now_seed, now_seed.rotate_left(17)),
            local_role: DeviceRole::Hub,
            devices: Vec::new(),
            successor_order: Vec::new(),
            current_epoch: 1,
            pairing: None,
            hub_last_seen_ms: 0,
        }
    }
}

impl DeviceRegistry {
    /// Создать одноразовый код сопряжения на 5 минут (показывается в QR или вводится вручную).
    pub fn create_pairing_offer(&mut self, now_ms: i64) -> PairingOffer {
        let seed = now_ms as u64 ^ (self.system_id.len() as u64).wrapping_mul(0x9E3779B97F4A7C15);
        let code = format!("{:06}", seed % 1_000_000);
        let offer = PairingOffer {
            code,
            expires_at_ms: now_ms + PAIRING_TTL_MS,
        };
        self.pairing = Some(offer.clone());
        offer
    }

    /// Принять камеру по одноразовому коду. Возвращает билет системы для зашифрованного канала.
    pub fn accept_pairing(
        &mut self,
        code: &str,
        device_name: &str,
        public_key: &str,
        address: Option<String>,
        p2p_addr: Option<String>,
        now_ms: i64,
    ) -> Result<(PeerDevice, SystemTicket), String> {
        let valid = self
            .pairing
            .as_ref()
            .map(|o| o.code == code.trim() && o.expires_at_ms > now_ms)
            .unwrap_or(false);
        if !valid {
            return Err("Код сопряжения неверен или истёк".to_string());
        }
        self.pairing = None; // код сгорает после первого использования
        let peer = PeerDevice {
            id: format!("cam-{:x}", now_ms as u64),
            name: if device_name.trim().is_empty() {
                "Новая камера".to_string()
            } else {
                device_name.trim().to_string()
            },
            role: DeviceRole::Camera,
            address,
            public_key: public_key.to_string(),
            p2p_addr: p2p_addr.filter(|s| !s.trim().is_empty()),
            last_seen_ms: now_ms,
            online: true,
            epoch: self.current_epoch,
        };
        self.devices.retain(|d| d.id != peer.id);
        self.devices.push(peer.clone());
        Ok((
            peer,
            SystemTicket {
                system_id: self.system_id.clone(),
                shared_secret: self.shared_secret.clone(),
                epoch: self.current_epoch,
            },
        ))
    }

    pub fn mark_seen(&mut self, device_id: &str, now_ms: i64) {
        if let Some(d) = self.devices.iter_mut().find(|d| d.id == device_id) {
            d.last_seen_ms = now_ms;
            d.online = true;
        }
    }

    pub fn mark_offline(&mut self, device_id: &str) {
        if let Some(d) = self.devices.iter_mut().find(|d| d.id == device_id) {
            d.online = false;
        }
    }

    /// Удалить камеру из системы (отвязка с головного устройства).
    pub fn remove_device(&mut self, device_id: &str) -> bool {
        let before = self.devices.len();
        self.devices.retain(|d| d.id != device_id);
        self.successor_order.retain(|id| id != device_id);
        self.devices.len() != before
    }

    /// Открыто ли окно сопряжения (одноразовый код ещё не использован и не истёк).
    pub fn pairing_active(&self, now_ms: i64) -> bool {
        self.pairing
            .as_ref()
            .map(|o| o.expires_at_ms > now_ms)
            .unwrap_or(false)
    }

    /// Камера получила сигнал от текущего «мозга».
    pub fn note_hub_alive(&mut self, epoch: u64, now_ms: i64) -> bool {
        if epoch < self.current_epoch {
            // Старый «мозг» вернулся с устаревшей эпохой — не признаём его главным.
            return false;
        }
        if epoch > self.current_epoch {
            self.current_epoch = epoch;
            self.local_role = DeviceRole::Camera;
        }
        self.hub_last_seen_ms = now_ms;
        true
    }

    /// Проверка цепного переключения: если «мозг» молчит >45 с и это устройство следующее в очереди,
    /// оно принимает управление с увеличением эпохи (защита от split-brain).
    pub fn check_hub_failover(&mut self, local_device_id: &str, now_ms: i64) -> bool {
        if self.local_role == DeviceRole::Hub {
            return false;
        }
        let is_next = self
            .successor_order
            .first()
            .map(|id| id == local_device_id)
            .unwrap_or(false);
        let silent =
            self.hub_last_seen_ms > 0 && now_ms - self.hub_last_seen_ms > HUB_SILENCE_TIMEOUT_MS;
        if is_next && silent {
            self.current_epoch += 1;
            self.local_role = DeviceRole::Hub;
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_code_is_single_use_and_expires() {
        let mut reg = DeviceRegistry::default();
        let offer = reg.create_pairing_offer(10_000);
        assert!(
            reg.accept_pairing("000000", "Чужой", "pk", None, None, 10_100)
                .is_err()
        );
        let (peer, ticket) = reg
            .accept_pairing(
                &offer.code,
                "Гараж",
                "pk-garage",
                Some("192.168.1.5".into()),
                Some("{\"id\":\"pk-garage\"}".into()),
                10_200,
            )
            .unwrap();
        assert_eq!(peer.name, "Гараж");
        assert_eq!(peer.p2p_addr.as_deref(), Some("{\"id\":\"pk-garage\"}"));
        assert_eq!(ticket.system_id, reg.system_id);
        assert!(
            reg.accept_pairing(&offer.code, "Повтор", "pk2", None, None, 10_300)
                .is_err()
        );

        let offer2 = reg.create_pairing_offer(20_000);
        assert!(
            reg.accept_pairing(
                &offer2.code,
                "Поздний",
                "pk3",
                None,
                None,
                20_000 + PAIRING_TTL_MS + 1
            )
            .is_err()
        );
    }

    #[test]
    fn remove_device_unpairs_camera_and_successor() {
        let mut reg = DeviceRegistry::default();
        let offer = reg.create_pairing_offer(1_000);
        let (peer, _) = reg
            .accept_pairing(&offer.code, "Крыльцо", "pk", None, None, 1_100)
            .unwrap();
        reg.successor_order.push(peer.id.clone());
        assert!(reg.remove_device(&peer.id));
        assert!(reg.devices.is_empty());
        assert!(reg.successor_order.is_empty());
        assert!(!reg.remove_device(&peer.id));
    }

    #[test]
    fn successor_takes_over_only_after_silence_and_old_hub_yields() {
        let mut reg = DeviceRegistry {
            local_role: DeviceRole::Camera,
            successor_order: vec!["tab-1".to_string()],
            hub_last_seen_ms: 10_000,
            ..DeviceRegistry::default()
        };
        assert!(!reg.check_hub_failover("tab-1", 10_000 + HUB_SILENCE_TIMEOUT_MS));
        assert!(reg.check_hub_failover("tab-1", 10_000 + HUB_SILENCE_TIMEOUT_MS + 1));
        assert_eq!(reg.current_epoch, 2);
        // Вернувшийся старый «мозг» с эпохой 1 отклоняется.
        assert!(!reg.note_hub_alive(1, 60_000));
        assert!(reg.note_hub_alive(2, 61_000));
    }
}
