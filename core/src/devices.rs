//! Реестр устройств системы, сопряжение по одноразовому коду и очередь преемников «мозга» (ТЗ, 4.5 и 5.5).

use serde::{Deserialize, Serialize};

pub const PAIRING_TTL_MS: i64 = 5 * 60 * 1_000;
pub const HUB_SILENCE_TIMEOUT_MS: i64 = 45_000;
/// Окно возобновления сессии: если прежний хаб вернулся в течение 15 минут после последнего
/// контакта, временный хаб уступает ему роль, а не заставляет проходить ручное пересопряжение.
pub const SESSION_RESUME_WINDOW_MS: i64 = 15 * 60_000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DeviceRole {
    /// Головное устройство («мозг»): хранит реестр, принимает события камер.
    Hub,
    /// Камера («глаза»): снимает, детектирует движение, шлёт события на «мозг».
    #[default]
    Camera,
    /// Пульт управления без камеры: получает события и управляет системой из приложения.
    Console,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerDevice {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub role: DeviceRole,
    /// Зона/группа камеры (например, «Крыльцо», «Гараж»).
    #[serde(default)]
    pub zone: String,
    pub address: Option<String>,
    pub public_key: String,
    #[serde(default)]
    pub p2p_addr: Option<String>,
    pub last_seen_ms: i64,
    pub online: bool,
    /// Сторож уже отправил тревогу о молчании этой камеры (сбрасывается при восстановлении).
    #[serde(default)]
    pub watchdog_alerted: bool,
    /// Последнее известное хабу состояние охраны на камере (обновляется по /ping и командам охраны).
    #[serde(default)]
    pub guard_armed: bool,
    #[serde(default)]
    pub guard_known: bool,
    /// Камера снята с охраны точечной командой владельца — не ставить её обратно автоматически при /ping.
    #[serde(default)]
    pub manual_disarmed: bool,
    pub epoch: u64,
    /// Телеметрия камеры по последнему /ping (заряд, температура, свободное место, модель).
    #[serde(default)]
    pub telemetry: Option<PeerTelemetry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeerTelemetry {
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub battery_pct: Option<u8>,
    #[serde(default)]
    pub temp_c: Option<f32>,
    #[serde(default)]
    pub plugged: bool,
    #[serde(default)]
    pub free_storage_mb: Option<u64>,
    /// Доступные объективы камеры: "back", "front", "other".
    #[serde(default)]
    pub lenses: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingOffer {
    pub code: String,
    pub expires_at_ms: i64,
}

/// Параметры входящего запроса сопряжения от камеры.
#[derive(Debug, Clone)]
pub struct PairingRequest<'a> {
    pub code: &'a str,
    pub device_name: &'a str,
    pub public_key: &'a str,
    pub address: Option<String>,
    pub p2p_addr: Option<String>,
    pub profile: Option<DeviceProfile>,
    pub role: DeviceRole,
    pub zone: String,
    /// Желаемый ID при переносе между объектами (применяется только если свободен или принадлежит тому же ключу).
    pub preferred_device_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SystemTicket {
    pub system_id: String,
    pub shared_secret: String,
    pub epoch: u64,
    #[serde(default)]
    pub config: Option<SystemConfig>,
    /// Список уже сопряжённых камер системы (без пультов), чтобы новое устройство
    /// могло связываться с ними напрямую по P2P, минуя центральный хаб.
    #[serde(default)]
    pub peers: Vec<PeerDevice>,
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
    /// Желаемое состояние охраны по последней команде владельца (для детекта несанкционированного снятия камеры).
    #[serde(default)]
    pub guard_intent_armed: bool,
    /// До какого момента действует возобновление прежней сессии, если этот узел принял роль временного хаба.
    #[serde(default)]
    pub resumable_hub_until_ms: i64,
    /// Модель локального устройства (для отображения в статусе системы).
    #[serde(default)]
    pub local_model: String,
    /// Свободное место на локальном устройстве в МБ.
    #[serde(default)]
    pub local_free_storage_mb: u64,
}

/// Профиль возможностей устройства, которое сканирует QR (аудит п. 5 и 11).
/// Неизвестные поля игнорируются для совместимости разных версий ядра.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DeviceProfile {
    #[serde(default)]
    pub sdk_int: u32,
    #[serde(default)]
    pub webview_version: String,
    #[serde(default)]
    pub ram_mb: u32,
    #[serde(default)]
    pub abi: String,
    #[serde(default)]
    pub cameras: Vec<String>,
    #[serde(default)]
    pub codecs: Vec<String>,
    #[serde(default)]
    pub free_storage_mb: u64,
    #[serde(default)]
    pub timezone: String,
}

/// Персональная конфигурация узла, которую координатор возвращает после сопряжения.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemConfig {
    pub epoch: u64,
    #[serde(default)]
    pub successor_order: Vec<String>,
    /// Частота анализа кадров в секунду.
    #[serde(default = "default_analysis_fps")]
    pub analysis_fps: u8,
    /// Использовать WebRTC H.264 (false — запасной MJPEG).
    #[serde(default = "default_true")]
    pub prefer_webrtc: bool,
    /// Длительность ролика события в секундах.
    #[serde(default = "default_clip_secs")]
    pub clip_secs: u16,
    #[serde(default)]
    pub timezone: String,
    /// STUN/TURN-серверы для WebRTC; пустой список — только прямые кандидаты в локальной сети.
    #[serde(default)]
    pub ice_servers: Vec<IceServerConfig>,
    /// Адрес собственного релея iroh (`http(s)://...`), если настроен на VPS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    /// Общий токен доступа к собственному релею iroh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_token: Option<String>,
}

/// Описание ICE-сервера для WebRTC (STUN или TURN).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IceServerConfig {
    pub urls: Vec<String>,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub credential: String,
}

fn default_analysis_fps() -> u8 {
    4
}
fn default_true() -> bool {
    true
}
fn default_clip_secs() -> u16 {
    15
}

impl SystemConfig {
    /// Подбирает параметры под возможности конкретного устройства и версии Android.
    pub fn for_device(epoch: u64, successor_order: Vec<String>, profile: &DeviceProfile) -> Self {
        let low_mem = profile.ram_mb > 0 && profile.ram_mb < 3_072;
        let old_os = profile.sdk_int > 0 && profile.sdk_int < 26;
        Self {
            epoch,
            successor_order,
            analysis_fps: if low_mem { 2 } else { 4 },
            prefer_webrtc: profile.codecs.iter().any(|c| c.contains("h264")) && !old_os,
            clip_secs: if low_mem { 10 } else { 15 },
            timezone: profile.timezone.clone(),
            ice_servers: Vec::new(),
            relay_url: None,
            relay_token: None,
        }
    }
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    if getrandom::fill(&mut buf).is_err() {
        // Запасной источник энтропии через ключ Ed25519 (внутри тот же OS CSPRNG).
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

impl Default for DeviceRegistry {
    fn default() -> Self {
        Self {
            system_id: format!("sys-{}", random_hex(8)),
            shared_secret: format!("sec-{}", random_hex(16)),
            local_role: DeviceRole::Hub,
            devices: Vec::new(),
            successor_order: Vec::new(),
            current_epoch: 1,
            pairing: None,
            hub_last_seen_ms: 0,
            guard_intent_armed: false,
            resumable_hub_until_ms: 0,
            local_model: String::new(),
            local_free_storage_mb: 0,
        }
    }
}

impl DeviceRegistry {
    /// Создать одноразовый код сопряжения на 5 минут (показывается в QR или вводится вручную).
    pub fn create_pairing_offer(&mut self, now_ms: i64) -> PairingOffer {
        let mut raw = [0u8; 4];
        let seed = if getrandom::fill(&mut raw).is_ok() {
            u32::from_le_bytes(raw) as u64
        } else {
            iroh::SecretKey::generate().to_bytes()[0] as u64
        };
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
        req: PairingRequest<'_>,
        now_ms: i64,
    ) -> Result<(PeerDevice, SystemTicket), String> {
        let valid = self
            .pairing
            .as_ref()
            .map(|o| o.code == req.code.trim() && o.expires_at_ms > now_ms)
            .unwrap_or(false);
        if !valid {
            return Err("Код сопряжения неверен или истёк".to_string());
        }
        self.pairing = None; // код сгорает после первого использования
        let is_console = req.role == DeviceRole::Console;
        // Повторное сопряжение того же устройства (например, после таймаута или смены сети)
        // обновляет существующую запись по ключу, а не плодит дубликаты плиток.
        let existing_idx = if req.public_key.trim().is_empty() {
            None
        } else {
            self.devices
                .iter()
                .position(|d| d.public_key == req.public_key && d.role == req.role)
        };
        let id = existing_idx
            .and_then(|i| self.devices.get(i).map(|d| d.id.clone()))
            .or_else(|| {
                let wanted = req.preferred_device_id.as_deref()?.trim();
                let valid_shape = wanted.len() >= 6
                    && wanted.len() <= 40
                    && wanted
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-');
                if valid_shape && !self.devices.iter().any(|d| d.id == wanted) {
                    Some(wanted.to_string())
                } else {
                    None
                }
            })
            .unwrap_or_else(|| {
                format!(
                    "{}-{}",
                    if is_console { "con" } else { "cam" },
                    random_hex(4)
                )
            });
        let name = existing_idx
            .and_then(|i| self.devices.get(i).map(|d| d.name.clone()))
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| {
                if req.device_name.trim().is_empty() {
                    if is_console {
                        "Пульт управления".to_string()
                    } else {
                        "Новая камера".to_string()
                    }
                } else {
                    req.device_name.trim().to_string()
                }
            });
        let peer = PeerDevice {
            id,
            name,
            role: req.role,
            zone: req.zone,
            address: req.address,
            public_key: req.public_key.to_string(),
            p2p_addr: req.p2p_addr.filter(|s| !s.trim().is_empty()),
            last_seen_ms: now_ms,
            online: true,
            watchdog_alerted: false,
            guard_armed: false,
            guard_known: false,
            manual_disarmed: false,
            epoch: self.current_epoch,
            telemetry: None,
        };
        self.devices.retain(|d| d.id != peer.id);
        self.devices.push(peer.clone());
        // Пульт не участвует в цепочке автозамены камер по умолчанию.
        if !is_console && !self.successor_order.contains(&peer.id) {
            self.successor_order.push(peer.id.clone());
        }
        let config = req.profile.map(|p| {
            SystemConfig::for_device(self.current_epoch, self.successor_order.clone(), &p)
        });
        let peers = self
            .devices
            .iter()
            .filter(|d| d.role != DeviceRole::Console && d.id != peer.id)
            .cloned()
            .collect();
        Ok((
            peer,
            SystemTicket {
                system_id: self.system_id.clone(),
                shared_secret: self.shared_secret.clone(),
                epoch: self.current_epoch,
                config,
                peers,
            },
        ))
    }

    pub fn mark_seen(&mut self, device_id: &str, now_ms: i64) {
        if let Some(d) = self.devices.iter_mut().find(|d| d.id == device_id) {
            d.last_seen_ms = now_ms;
            d.online = true;
        }
    }

    /// Камера сообщила актуальный P2P-адрес (например, когда появился релей после сопряжения).
    pub fn update_peer_p2p_addr(&mut self, device_id: &str, p2p_addr: &str, now_ms: i64) -> bool {
        if p2p_addr.trim().is_empty() {
            return false;
        }
        if let Some(d) = self.devices.iter_mut().find(|d| d.id == device_id) {
            d.last_seen_ms = now_ms;
            d.online = true;
            if d.p2p_addr.as_deref() != Some(p2p_addr) {
                d.p2p_addr = Some(p2p_addr.to_string());
            }
            return true;
        }
        false
    }

    /// Хаб узнал фактическое состояние охраны камеры (из /ping или ответа на команду).
    pub fn update_peer_guard(&mut self, device_id: &str, armed: bool, now_ms: i64) -> bool {
        if let Some(d) = self.devices.iter_mut().find(|d| d.id == device_id) {
            d.last_seen_ms = now_ms;
            d.online = true;
            d.guard_armed = armed;
            d.guard_known = true;
            return true;
        }
        false
    }

    /// Переименовать камеру и/или переназначить её зону на головном устройстве.
    pub fn rename_device(&mut self, device_id: &str, name: &str, zone: &str) -> bool {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 60 {
            return false;
        }
        if let Some(d) = self.devices.iter_mut().find(|d| d.id == device_id) {
            d.name = name.to_string();
            let zone = zone.trim();
            if !zone.is_empty() && zone.chars().count() <= 40 {
                d.zone = zone.to_string();
            }
            return true;
        }
        false
    }

    pub fn mark_offline(&mut self, device_id: &str) {
        if let Some(d) = self.devices.iter_mut().find(|d| d.id == device_id) {
            d.online = false;
        }
    }

    /// Сторож камер на хабе: помечает молчащих дольше `timeout_ms` офлайн и возвращает
    /// имена тех, кто только что пропал (`newly_offline`) и тех, кто только что вернулся (`recovered`).
    pub fn check_camera_watchdog(
        &mut self,
        now_ms: i64,
        timeout_ms: i64,
    ) -> (Vec<String>, Vec<String>) {
        let mut newly_offline = Vec::new();
        let mut recovered = Vec::new();
        for d in self.devices.iter_mut() {
            if d.role == DeviceRole::Console {
                continue;
            }
            let silent = d.last_seen_ms > 0 && now_ms - d.last_seen_ms > timeout_ms;
            if silent && !d.watchdog_alerted {
                d.watchdog_alerted = true;
                d.online = false;
                newly_offline.push(d.name.clone());
            } else if !silent && d.watchdog_alerted {
                d.watchdog_alerted = false;
                d.online = true;
                recovered.push(d.name.clone());
            }
        }
        (newly_offline, recovered)
    }

    /// Обновить телеметрию камеры по свежему /ping.
    pub fn update_peer_telemetry(&mut self, device_id: &str, telemetry: PeerTelemetry) -> bool {
        if let Some(d) = self.devices.iter_mut().find(|d| d.id == device_id) {
            d.telemetry = Some(telemetry);
            true
        } else {
            false
        }
    }

    /// Отметить точечное решение владельца по охране конкретной камеры.
    pub fn set_peer_manual_guard(&mut self, device_id: &str, armed: bool) {
        if let Some(d) = self.devices.iter_mut().find(|d| d.id == device_id) {
            d.manual_disarmed = !armed;
            d.guard_armed = armed;
            d.guard_known = true;
        }
    }

    /// Общая постановка/снятие охраны сбрасывает точечные исключения.
    pub fn reset_manual_guard_overrides(&mut self) {
        for d in &mut self.devices {
            d.manual_disarmed = false;
        }
    }

    /// Нужно ли автоматически поставить камеру на охрану при её /ping (общая охрана активна,
    /// зона не снята, владелец не снимал именно эту камеру вручную).
    pub fn should_auto_arm_peer(&self, device_id: &str, zone_armed: bool) -> bool {
        if !self.guard_intent_armed || !zone_armed {
            return false;
        }
        self.devices
            .iter()
            .find(|d| d.id == device_id)
            .map(|d| d.guard_known && !d.guard_armed && !d.manual_disarmed)
            .unwrap_or(false)
    }

    /// Удалить камеру из системы (отвязка с головного устройства).
    pub fn remove_device(&mut self, device_id: &str) -> bool {
        let before = self.devices.len();
        self.devices.retain(|d| d.id != device_id);
        self.successor_order.retain(|id| id != device_id);
        self.devices.len() != before
    }

    /// Принять ранее сопряжённое устройство из пула нераспределённых в активный реестр.
    pub fn accept_paired_peer(&mut self, peer: PeerDevice) {
        let is_console = peer.role == DeviceRole::Console;
        let id = peer.id.clone();
        self.devices.retain(|d| d.id != id);
        self.devices.push(peer);
        if !is_console && !self.successor_order.contains(&id) {
            self.successor_order.push(id);
        }
    }

    /// Открыто ли окно сопряжения (одноразовый код ещё не использован и не истёк).
    pub fn pairing_active(&self, now_ms: i64) -> bool {
        self.pairing
            .as_ref()
            .map(|o| o.expires_at_ms > now_ms)
            .unwrap_or(false)
    }

    /// Узел принимает тикет при сопряжении с головным устройством: переключает роль,
    /// привязывается к системе хаба и получает начальную очередь преемников.
    pub fn adopt_ticket(
        &mut self,
        role: DeviceRole,
        system_id: String,
        shared_secret: String,
        epoch: u64,
        successor_order: Vec<String>,
        now_ms: i64,
    ) {
        self.local_role = role;
        self.system_id = system_id;
        self.shared_secret = shared_secret;
        self.current_epoch = epoch;
        self.successor_order = successor_order;
        self.hub_last_seen_ms = now_ms;
        self.pairing = None;
    }

    /// Перенос реестра камер от предыдущего хаба при назначении нового головного:
    /// новый «мозг» сразу видит все камеры системы, не дожидаясь их повторного сопряжения.
    pub fn import_peer_directory(&mut self, peers: Vec<PeerDevice>) -> usize {
        let mut imported = 0;
        for peer in peers {
            if peer.id.trim().is_empty() || peer.role == DeviceRole::Console {
                continue;
            }
            if let Some(existing) = self.devices.iter_mut().find(|d| d.id == peer.id) {
                if peer.last_seen_ms >= existing.last_seen_ms {
                    existing.online = peer.online;
                    existing.last_seen_ms = peer.last_seen_ms;
                }
                if peer.p2p_addr.is_some() {
                    existing.p2p_addr = peer.p2p_addr;
                }
                if peer.address.is_some() {
                    existing.address = peer.address;
                }
                existing.name = peer.name;
                existing.zone = peer.zone;
                existing.epoch = peer.epoch;
            } else {
                self.devices.push(peer);
            }
            imported += 1;
        }
        imported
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

    /// Обновить очередь преемников от координатора.
    pub fn set_successor_order(&mut self, order: Vec<String>) {
        self.successor_order = order;
    }

    /// Синхронизация конфигурации от другого узла с защитой от split-brain.
    /// Возвращает `true`, если этот узел уступил роль координатора (`step_down`).
    pub fn sync_from_hub(
        &mut self,
        local_device_id: &str,
        from_device_id: &str,
        epoch: u64,
        order: Vec<String>,
        now_ms: i64,
    ) -> bool {
        if !order.is_empty() {
            self.successor_order = order;
        }
        if epoch > self.current_epoch {
            self.current_epoch = epoch;
            let was_hub = self.local_role == DeviceRole::Hub;
            self.local_role = DeviceRole::Camera;
            self.hub_last_seen_ms = now_ms;
            return was_hub;
        }
        if epoch == self.current_epoch && self.local_role == DeviceRole::Hub {
            // При равных эпохах главенствует узел выше в очереди преемников.
            let remote_rank = self
                .successor_order
                .iter()
                .position(|id| id == from_device_id);
            let local_rank = self
                .successor_order
                .iter()
                .position(|id| id == local_device_id);
            if let (Some(r), Some(l)) = (remote_rank, local_rank) {
                if r < l {
                    self.local_role = DeviceRole::Camera;
                    self.hub_last_seen_ms = now_ms;
                    return true;
                }
            }
        }
        false
    }

    /// Проверка цепного переключения: если «мозг» молчит >45 с и это устройство следующее в очереди,
    /// оно принимает управление с увеличением эпохи (защита от split-brain).
    pub fn check_hub_failover(&mut self, local_device_id: &str, now_ms: i64) -> bool {
        self.check_hub_failover_reachable(local_device_id, &[], now_ms)
    }

    /// Вариант с учётом доступности соседей: если первый в очереди преемник тоже офлайн,
    /// роль подхватывает первый доступный (`reachable_peer_ids`) узел, а не вся система встаёт.
    pub fn check_hub_failover_reachable(
        &mut self,
        local_device_id: &str,
        reachable_peer_ids: &[String],
        now_ms: i64,
    ) -> bool {
        if self.local_role == DeviceRole::Hub {
            return false;
        }
        let first_available = if reachable_peer_ids.is_empty() {
            self.successor_order.first()
        } else {
            self.successor_order
                .iter()
                .find(|id| reachable_peer_ids.contains(id))
        };
        let is_next_available = first_available
            .map(|id| id == local_device_id)
            .unwrap_or(false);
        let silent =
            self.hub_last_seen_ms > 0 && now_ms - self.hub_last_seen_ms > HUB_SILENCE_TIMEOUT_MS;
        if is_next_available && silent {
            // Запоминаем момент последнего контакта с прежним хабом: в течение 15 минут он может вернуться.
            self.resumable_hub_until_ms = self
                .hub_last_seen_ms
                .saturating_add(SESSION_RESUME_WINDOW_MS);
            self.current_epoch += 1;
            self.local_role = DeviceRole::Hub;
            return true;
        }
        false
    }

    /// Временный хаб уступает роль вернувшемуся старшему координатору той же системы.
    /// Вызывается только после проверки ключа iroh/ранга и `shared_secret` на транспортном уровне,
    /// поэтому длительность разрыва не ограничена: старший по иерархии всегда забирает командование назад.
    /// Возвращает новую эпоху (`max(текущая, входящая) + 1`) или 0, если узел не является временным хабом.
    pub fn resume_previous_hub(&mut self, remote_epoch: u64, now_ms: i64) -> u64 {
        if self.local_role != DeviceRole::Hub || self.resumable_hub_until_ms == 0 {
            return 0;
        }
        self.current_epoch = self.current_epoch.max(remote_epoch) + 1;
        self.local_role = DeviceRole::Camera;
        self.hub_last_seen_ms = now_ms;
        self.resumable_hub_until_ms = 0;
        self.current_epoch
    }

    /// Вернувшийся основной хаб принимает эпоху, выданную при уступке временным хабом, оставаясь главным.
    pub fn adopt_remote_epoch(&mut self, epoch: u64) -> bool {
        if self.local_role != DeviceRole::Hub || epoch <= self.current_epoch {
            return false;
        }
        self.current_epoch = epoch;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req<'a>(code: &'a str, name: &'a str, key: &'a str) -> PairingRequest<'a> {
        PairingRequest {
            code,
            device_name: name,
            public_key: key,
            address: None,
            p2p_addr: None,
            profile: None,
            role: DeviceRole::Camera,
            zone: "Основная".to_string(),
            preferred_device_id: None,
        }
    }

    #[test]
    fn pairing_respects_preferred_device_id() {
        let mut reg = DeviceRegistry::default();
        let offer = reg.create_pairing_offer(1_000);
        let mut r = req(&offer.code, "Door", "pk-1");
        r.preferred_device_id = Some("cam-keepme1".into());
        let (peer, _) = reg.accept_pairing(r, 2_000).unwrap();
        assert_eq!(peer.id, "cam-keepme1");
    }

    #[test]
    fn pairing_code_is_single_use_and_expires() {
        let mut reg = DeviceRegistry::default();
        let offer = reg.create_pairing_offer(10_000);
        assert!(
            reg.accept_pairing(req("000000", "Чужой", "pk"), 10_100)
                .is_err()
        );
        let mut garage = req(&offer.code, "Гараж", "pk-garage");
        garage.address = Some("192.168.1.5".into());
        garage.p2p_addr = Some("{\"id\":\"pk-garage\"}".into());
        garage.profile = Some(DeviceProfile {
            ram_mb: 2048,
            sdk_int: 24,
            ..DeviceProfile::default()
        });
        let (peer, ticket) = reg.accept_pairing(garage, 10_200).unwrap();
        assert_eq!(peer.name, "Гараж");
        assert_eq!(peer.p2p_addr.as_deref(), Some("{\"id\":\"pk-garage\"}"));
        assert_eq!(ticket.system_id, reg.system_id);
        assert!(ticket.config.is_some());
        assert!(
            reg.accept_pairing(req(&offer.code, "Повтор", "pk2"), 10_300)
                .is_err()
        );

        let offer2 = reg.create_pairing_offer(20_000);
        assert!(
            reg.accept_pairing(
                req(&offer2.code, "Поздний", "pk3"),
                20_000 + PAIRING_TTL_MS + 1
            )
            .is_err()
        );
    }

    #[test]
    fn re_pairing_same_key_reuses_device_id_and_custom_name() {
        let mut reg = DeviceRegistry::default();
        let offer1 = reg.create_pairing_offer(1_000);
        let (first, _) = reg
            .accept_pairing(req(&offer1.code, "M2012K11AG", "pk-same"), 1_100)
            .unwrap();
        if let Some(d) = reg.devices.iter_mut().find(|d| d.id == first.id) {
            d.name = "Гараж".to_string();
        }

        let offer2 = reg.create_pairing_offer(2_000);
        let (second, _) = reg
            .accept_pairing(req(&offer2.code, "M2012K11AG", "pk-same"), 2_100)
            .unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(second.name, "Гараж");
        assert_eq!(reg.devices.len(), 1);
        assert_eq!(reg.successor_order, vec![first.id]);
    }

    #[test]
    fn remove_device_unpairs_camera_and_successor() {
        let mut reg = DeviceRegistry::default();
        let offer = reg.create_pairing_offer(1_000);
        let (peer, _) = reg
            .accept_pairing(req(&offer.code, "Крыльцо", "pk"), 1_100)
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

    #[test]
    fn ticket_includes_existing_camera_peers_without_consoles() {
        let mut reg = DeviceRegistry::default();
        let o1 = reg.create_pairing_offer(1_000);
        let mut r1 = req(&o1.code, "Крыльцо", "pk-1");
        r1.p2p_addr = Some("{\"id\":\"pk-1\"}".into());
        let (cam1, ticket1) = reg.accept_pairing(r1, 1_100).unwrap();
        assert!(ticket1.peers.is_empty());

        let o2 = reg.create_pairing_offer(2_000);
        let (_, ticket2) = reg
            .accept_pairing(req(&o2.code, "Гараж", "pk-2"), 2_100)
            .unwrap();
        assert_eq!(ticket2.peers.len(), 1);
        assert_eq!(ticket2.peers[0].id, cam1.id);
        assert_eq!(
            ticket2.peers[0].p2p_addr.as_deref(),
            Some("{\"id\":\"pk-1\"}")
        );

        let o3 = reg.create_pairing_offer(3_000);
        let mut rc = req(&o3.code, "Пульт", "pk-c");
        rc.role = DeviceRole::Console;
        let (_, ticket_console) = reg.accept_pairing(rc, 3_100).unwrap();
        assert_eq!(ticket_console.peers.len(), 2);
        assert!(
            ticket_console
                .peers
                .iter()
                .all(|p| p.role != DeviceRole::Console)
        );

        // Старый JSON без поля peers десериализуется в пустой список.
        let legacy = r#"{"system_id":"sys-1","shared_secret":"sec-1","epoch":1}"#;
        let parsed: SystemTicket = serde_json::from_str(legacy).unwrap();
        assert!(parsed.peers.is_empty());
    }

    #[test]
    fn failover_skips_offline_first_successor() {
        let mut reg = DeviceRegistry {
            local_role: DeviceRole::Camera,
            successor_order: vec!["cam-1".into(), "cam-2".into()],
            hub_last_seen_ms: 10_000,
            ..DeviceRegistry::default()
        };
        // Первый в очереди офлайн, доступен только cam-2 — он и должен принять управление.
        let reachable = vec!["cam-2".to_string()];
        assert!(!reg.check_hub_failover_reachable(
            "cam-1",
            &reachable,
            10_000 + HUB_SILENCE_TIMEOUT_MS + 1
        ));
        assert!(reg.check_hub_failover_reachable(
            "cam-2",
            &reachable,
            10_000 + HUB_SILENCE_TIMEOUT_MS + 1
        ));
        assert_eq!(reg.current_epoch, 2);
        assert_eq!(reg.local_role, DeviceRole::Hub);
    }

    #[test]
    fn import_peer_directory_merges_hub_cameras() {
        let mut reg = DeviceRegistry::default();
        let peer = PeerDevice {
            id: "cam-garage".into(),
            name: "Гараж".into(),
            role: DeviceRole::Camera,
            zone: "Гараж".into(),
            address: Some("192.168.1.20".into()),
            public_key: "pk-garage".into(),
            p2p_addr: Some("{\"id\":\"abc\"}".into()),
            last_seen_ms: 1_000,
            online: true,
            watchdog_alerted: false,
            guard_armed: false,
            guard_known: false,
            manual_disarmed: false,
            epoch: 2,
            telemetry: None,
        };
        assert_eq!(reg.import_peer_directory(vec![peer.clone()]), 1);
        assert_eq!(reg.devices.len(), 1);
        assert_eq!(reg.devices[0].name, "Гараж");
        // Повторный импорт обновляет существующую запись, а не плодит дубли.
        let mut updated = peer;
        updated.name = "Гараж №2".into();
        assert_eq!(reg.import_peer_directory(vec![updated]), 1);
        assert_eq!(reg.devices.len(), 1);
        assert_eq!(reg.devices[0].name, "Гараж №2");
    }

    #[test]
    fn adopt_ticket_switches_hub_to_camera_and_enables_failover() {
        let mut reg = DeviceRegistry::default(); // по умолчанию узел считал себя хабом
        assert_eq!(reg.local_role, DeviceRole::Hub);
        reg.adopt_ticket(
            DeviceRole::Camera,
            "sys-hub".into(),
            "sec-hub".into(),
            1,
            vec!["cam-1".into()],
            10_000,
        );
        assert_eq!(reg.local_role, DeviceRole::Camera);
        assert_eq!(reg.system_id, "sys-hub");
        assert_eq!(reg.hub_last_seen_ms, 10_000);
        // При молчании хаба узел теперь может принять управление.
        assert!(reg.check_hub_failover("cam-1", 10_000 + HUB_SILENCE_TIMEOUT_MS + 1));
        assert_eq!(reg.local_role, DeviceRole::Hub);
        assert_eq!(reg.current_epoch, 2);
    }

    #[test]
    fn camera_watchdog_detects_silence_and_recovery_once() {
        let mut reg = DeviceRegistry::default();
        let offer = reg.create_pairing_offer(1_000);
        let (peer, _) = reg
            .accept_pairing(req(&offer.code, "Крыльцо", "pk-1"), 1_100)
            .unwrap();
        let t = peer.last_seen_ms + 300_001;
        let (off, rec) = reg.check_camera_watchdog(t, 300_000);
        assert_eq!(off, vec!["Крыльцо".to_string()]);
        assert!(rec.is_empty());
        // Повторная проверка не шлёт дубликат тревоги.
        let (off2, _) = reg.check_camera_watchdog(t + 1_000, 300_000);
        assert!(off2.is_empty());
        // Камера вышла на связь — хаб сообщает о восстановлении один раз.
        reg.mark_seen(&peer.id, t + 2_000);
        let (_, rec2) = reg.check_camera_watchdog(t + 3_000, 300_000);
        assert_eq!(rec2, vec!["Крыльцо".to_string()]);
    }

    #[test]
    fn secrets_and_codes_come_from_csprng() {
        let a = DeviceRegistry::default();
        let b = DeviceRegistry::default();
        assert_ne!(a.shared_secret, b.shared_secret);
        assert_ne!(a.system_id, b.system_id);
        assert_eq!(a.shared_secret.len(), 36); // "sec-" + 32 hex-символа (128 бит)
        assert!(
            a.shared_secret
                .chars()
                .skip(4)
                .all(|c| c.is_ascii_hexdigit())
        );

        let mut reg = a;
        let offer1 = reg.create_pairing_offer(1_000);
        let offer2 = reg.create_pairing_offer(1_000);
        assert_eq!(offer1.code.len(), 6);
        assert_ne!(offer1.code, offer2.code);
    }

    #[test]
    fn old_hub_steps_down_on_higher_epoch_and_config_adapts() {
        let mut old_hub = DeviceRegistry::default();
        let mut camera = DeviceRegistry {
            local_role: DeviceRole::Camera,
            current_epoch: 2,
            ..DeviceRegistry::default()
        };
        camera.set_successor_order(vec!["cam-2".into(), "cam-1".into()]);

        // Вернувшийся старый хаб с эпохой 1 уступает управление узлу с эпохой 2.
        assert!(old_hub.sync_from_hub(
            "cam-1",
            "cam-2",
            2,
            vec!["cam-2".into(), "cam-1".into()],
            50_000
        ));
        assert_eq!(old_hub.local_role, DeviceRole::Camera);
        assert_eq!(old_hub.current_epoch, 2);
        // При равной эпохе младший хаб уступает старшему по очереди, а старший младшему — нет.
        let mut junior = DeviceRegistry {
            local_role: DeviceRole::Hub,
            current_epoch: 2,
            successor_order: vec!["cam-1".into(), "cam-2".into()],
            ..DeviceRegistry::default()
        };
        assert!(junior.sync_from_hub(
            "cam-2",
            "cam-1",
            2,
            vec!["cam-1".into(), "cam-2".into()],
            51_000
        ));
        assert!(!old_hub.sync_from_hub(
            "cam-1",
            "cam-2",
            2,
            vec!["cam-1".into(), "cam-2".into()],
            52_000
        ));

        let weak = DeviceProfile {
            ram_mb: 2048,
            sdk_int: 24,
            codecs: vec!["h264".into()],
            timezone: "Europe/Minsk".into(),
            ..DeviceProfile::default()
        };
        let cfg = SystemConfig::for_device(2, vec!["cam-2".into()], &weak);
        assert_eq!(cfg.analysis_fps, 2);
        assert!(!cfg.prefer_webrtc);
        assert_eq!(cfg.clip_secs, 10);

        let strong = DeviceProfile {
            ram_mb: 8192,
            sdk_int: 33,
            codecs: vec!["h264".into(), "hevc".into()],
            ..DeviceProfile::default()
        };
        let cfg2 = SystemConfig::for_device(2, vec![], &strong);
        assert!(cfg2.prefer_webrtc);
        assert_eq!(cfg2.clip_secs, 15);
    }

    #[test]
    fn console_pairing_skips_camera_failover() {
        let mut reg = DeviceRegistry::default();
        let offer = reg.create_pairing_offer(1_000);
        let mut console_req = req(&offer.code, "Телефон владельца", "pk-console");
        console_req.role = DeviceRole::Console;
        let (peer, _) = reg.accept_pairing(console_req, 1_100).unwrap();
        assert_eq!(peer.role, DeviceRole::Console);
        assert!(peer.id.starts_with("con-"));
        assert!(reg.successor_order.is_empty());
    }

    #[test]
    fn three_node_failover_cascade_and_stale_hub_rejection() {
        let order = vec!["cam-1".to_string(), "cam-2".to_string()];
        let mut hub = DeviceRegistry::default();
        let mut cam1 = DeviceRegistry {
            local_role: DeviceRole::Camera,
            successor_order: order.clone(),
            hub_last_seen_ms: 1_000,
            ..DeviceRegistry::default()
        };
        let mut cam2 = DeviceRegistry {
            local_role: DeviceRole::Camera,
            successor_order: order.clone(),
            hub_last_seen_ms: 1_000,
            ..DeviceRegistry::default()
        };
        let reachable = vec!["cam-1".to_string(), "cam-2".to_string()];

        // Хаб молчит — cam-1 принимает управление с эпохой 2.
        assert!(cam1.check_hub_failover_reachable(
            "cam-1",
            &reachable,
            1_000 + HUB_SILENCE_TIMEOUT_MS + 1
        ));
        assert_eq!(cam1.current_epoch, 2);
        // cam-2 видит новую эпоху от cam-1 и не претендует на роль.
        assert!(cam2.note_hub_alive(2, 50_000));
        assert!(!cam2.check_hub_failover_reachable(
            "cam-2",
            &reachable,
            50_000 + HUB_SILENCE_TIMEOUT_MS + 1
        ));
        // Вышел из строя и cam-1: cam-2 подхватывает управление с эпохой 3.
        cam2.note_hub_alive(2, 100_000);
        assert!(cam2.check_hub_failover_reachable(
            "cam-2",
            &["cam-2".to_string()],
            100_000 + HUB_SILENCE_TIMEOUT_MS + 1
        ));
        assert_eq!(cam2.current_epoch, 3);
        // Старый хаб с эпохой 1 возвращается — cam-2 его отклоняет, cam-1 уступает cam-2 по эпохе 3.
        assert!(!cam2.note_hub_alive(1, 200_000));
        assert!(cam1.sync_from_hub("cam-1", "cam-2", 3, order.clone(), 201_000));
        assert_eq!(cam1.local_role, DeviceRole::Camera);
        assert_eq!(cam1.current_epoch, 3);
        hub.note_hub_alive(3, 202_000);
        assert_eq!(hub.local_role, DeviceRole::Camera);
    }

    #[test]
    fn returning_previous_hub_resumes_session_within_window() {
        let mut cam = DeviceRegistry {
            local_role: DeviceRole::Camera,
            successor_order: vec!["cam-1".to_string()],
            hub_last_seen_ms: 10_000,
            current_epoch: 4,
            ..DeviceRegistry::default()
        };
        assert!(cam.check_hub_failover("cam-1", 10_000 + HUB_SILENCE_TIMEOUT_MS + 1));
        assert_eq!(cam.current_epoch, 5);
        assert!(cam.resumable_hub_until_ms > 10_000);

        // Прежний хаб вернулся через 3 минуты с эпохой 4: камера уступает с эпохой 6.
        let now = 10_000 + 3 * 60_000;
        let adopted = cam.resume_previous_hub(4, now);
        assert_eq!(adopted, 6);
        assert_eq!(cam.local_role, DeviceRole::Camera);
        assert_eq!(cam.current_epoch, 6);
        assert_eq!(cam.resumable_hub_until_ms, 0);

        // Вернувшийся основной хаб принимает эпоху 6 и остаётся главным.
        let mut hub = DeviceRegistry {
            local_role: DeviceRole::Hub,
            current_epoch: 4,
            ..DeviceRegistry::default()
        };
        assert!(hub.adopt_remote_epoch(adopted));
        assert_eq!(hub.current_epoch, 6);
        assert_eq!(hub.local_role, DeviceRole::Hub);
        assert!(!hub.adopt_remote_epoch(5));

        // Даже спустя часы после разрыва возврат старшему хабу остаётся возможным (ключ проверен в Kotlin).
        let mut late_cam = DeviceRegistry {
            local_role: DeviceRole::Camera,
            successor_order: vec!["cam-1".to_string()],
            hub_last_seen_ms: 10_000,
            current_epoch: 1,
            ..DeviceRegistry::default()
        };
        assert!(late_cam.check_hub_failover("cam-1", 10_000 + HUB_SILENCE_TIMEOUT_MS + 1));
        assert!(late_cam.resume_previous_hub(1, 10_000 + SESSION_RESUME_WINDOW_MS + 3_600_000) > 0);
        assert_eq!(late_cam.local_role, DeviceRole::Camera);
    }

    #[test]
    fn auto_arm_on_return_respects_manual_disarm() {
        let mut reg = DeviceRegistry {
            guard_intent_armed: true,
            devices: vec![PeerDevice {
                id: "cam-1".into(),
                name: "Гараж".into(),
                role: DeviceRole::Camera,
                zone: "Основная".into(),
                address: None,
                public_key: "pk1".into(),
                p2p_addr: None,
                last_seen_ms: 1,
                online: false,
                watchdog_alerted: false,
                guard_armed: false,
                guard_known: true,
                manual_disarmed: false,
                epoch: 1,
                telemetry: None,
            }],
            ..DeviceRegistry::default()
        };
        // Общая охрана активна, камера не снималась вручную — ставим при возврате.
        assert!(reg.should_auto_arm_peer("cam-1", true));
        // Владелец точечно снял камеру — автоматически не включаем.
        reg.set_peer_manual_guard("cam-1", false);
        assert!(!reg.should_auto_arm_peer("cam-1", true));
        // Новая команда «Включить все» сбрасывает исключение.
        reg.reset_manual_guard_overrides();
        assert!(reg.should_auto_arm_peer("cam-1", true));
        // Снятая зона не ставится на охрану.
        assert!(!reg.should_auto_arm_peer("cam-1", false));
    }
}
