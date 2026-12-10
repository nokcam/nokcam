//! Договор прослойки (ТЗ, п. 4.2): единственный способ ядра общаться с ОС.
//! Ядро не обращается к Android, Windows, Linux или macOS напрямую — только через эти трейты.

use std::path::{Path, PathBuf};

/// Группы неполадок 0.1 (ТЗ, п. 5.10). Тексты карточек приходят из пакетов RAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    Net,
    Tg,
    Pwr,
    Perm,
    Cam,
    Mem,
    Time,
    Spk,
    Boot,
    Aud,
    Tun,
    Sec,
    Upd,
}

impl ErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Net => "NET",
            Self::Tg => "TG",
            Self::Pwr => "PWR",
            Self::Perm => "PERM",
            Self::Cam => "CAM",
            Self::Mem => "MEM",
            Self::Time => "TIME",
            Self::Spk => "SPK",
            Self::Boot => "BOOT",
            Self::Aud => "AUD",
            Self::Tun => "TUN",
            Self::Sec => "SEC",
            Self::Upd => "UPD",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Info,
    Moderate,
    Urgent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformError {
    PermissionDenied,
    Busy,
    Unsupported,
    Unavailable,
    Io(String),
}

pub type PlatformResult<T> = Result<T, PlatformError>;

/// События, которые ОС присылает ядру сама, без опроса (ТЗ, п. 4.2).
#[derive(Debug, Clone, PartialEq)]
pub enum PlatformEvent {
    ChargingChanged { charging: bool },
    BatteryLow { percent: u8 },
    ThermalChanged { hot: bool },
    PermissionRevoked { permission: Permission },
    NetworkChanged { online: bool },
    BluetoothSpeakerChanged { connected: bool },
    CameraFailed { code: ErrorCode },
    StorageLow { free_bytes: u64 },
    BootCompleted { direct_boot: bool },
}

/// Маленький чёрно-белый кадр для детектора движения (ТЗ, п. 5.4).
#[derive(Debug, Clone, Copy)]
pub struct GrayFrame<'a> {
    pub width: u32,
    pub height: u32,
    pub pixels: &'a [u8],
}

/// Честный список возможностей конкретной прослойки (ТЗ, п. 4.2 `Capabilities`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Capabilities {
    pub background_camera: bool,
    pub direct_boot: bool,
    pub exact_alarms: bool,
    pub fullscreen_wake: bool,
    pub bluetooth_audio: bool,
    pub secure_key_store: bool,
    pub device_auth: bool,
    pub wifi_rssi: bool,
    pub torch: bool,
    pub audio_level_meter: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceSnapshot {
    pub manufacturer: String,
    pub model: String,
    pub os_name: String,
    pub os_version: String,
    pub security_patch: Option<String>,
    pub locale: String,
    pub timezone: String,
    pub total_ram_bytes: u64,
    pub free_storage_bytes: u64,
    pub battery_percent: Option<u8>,
    pub is_charging: bool,
    pub thermal_hot: bool,
}

pub type EventCallback = Box<dyn Fn(PlatformEvent) + Send + Sync>;

/// 1. Сведения об устройстве и события питания/температуры.
pub trait DeviceInfo {
    fn snapshot(&self) -> DeviceSnapshot;
    fn set_event_callback(&mut self, callback: EventCallback);
    fn capabilities(&self) -> Capabilities;
}

/// 2. Камера: кадры для анализа, JPEG-снимок и фонарик.
pub trait Camera {
    fn open(&mut self, camera_id: &str) -> PlatformResult<()>;
    fn latest_gray_frame(&self) -> PlatformResult<Option<GrayFrame<'_>>>;
    fn capture_jpeg(&self) -> PlatformResult<Vec<u8>>;
    fn set_torch(&self, on: bool) -> PlatformResult<()>;
    fn close(&mut self);
}

/// 3. Аппаратная запись H.264 в MP4 с кольцевым буфером и восстановлением после сбоя.
pub trait VideoEncoder {
    fn start_segment(&mut self, path: &Path) -> PlatformResult<()>;
    fn finish_segment(&mut self) -> PlatformResult<()>;
    fn recover_unfinished(&self, dir: &Path) -> PlatformResult<Vec<PathBuf>>;
}

/// 4. Звук: вход (только уровень микрофона, без записи) и выход с возвратом громкости.
pub trait Audio {
    fn mic_level_db(&self) -> PlatformResult<Option<f32>>;
    fn play(&self, sound_id: &str, volume: f32) -> PlatformResult<()>;
    fn stop(&self) -> PlatformResult<()>;
    fn bluetooth_speaker_connected(&self) -> bool;
}

/// 5. Уведомления, вибрация и аварийное пробуждение экрана.
pub trait Notify {
    fn set_persistent(&self, text: &str) -> PlatformResult<()>;
    fn notify(&self, title: &str, body: &str, severity: Severity) -> PlatformResult<()>;
    fn vibrate(&self, duration_ms: u64) -> PlatformResult<()>;
    fn emergency_wake(&self, reason: &str) -> PlatformResult<()>;
}

/// 6. Фоновая работа, сторож, запуск после перезагрузки и удержание экрана/Wi-Fi.
pub trait Background {
    fn start_guard(&self) -> PlatformResult<()>;
    fn schedule_watchdog(&self, delay_secs: u64) -> PlatformResult<()>;
    fn set_keep_screen_on(&self, on: bool) -> PlatformResult<()>;
    fn set_keep_wifi_awake(&self, on: bool) -> PlatformResult<()>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    Camera,
    Microphone,
    Notifications,
    BatteryOptimization,
    FullscreenWake,
    Bluetooth,
    InstallPackages,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionStatus {
    Granted,
    Denied,
    PermanentlyDenied,
}

/// 7. Разрешения строго в момент надобности (just-in-time). Геолокация не запрашивается.
pub trait Permissions {
    fn status(&self, permission: Permission) -> PermissionStatus;
    fn request(&self, permission: Permission) -> PlatformResult<()>;
    fn open_settings(&self, permission: Permission) -> PlatformResult<()>;
}

/// 8. Сведения о сети; сами соединения и шифрование живут в ядре.
pub trait Network {
    fn wifi_rssi_dbm(&self) -> PlatformResult<Option<i32>>;
    fn set_multicast_lock(&self, on: bool) -> PlatformResult<()>;
}

/// 9. Пути для записей, свободное место и карта памяти.
pub trait Storage {
    fn recordings_dir(&self) -> PathBuf;
    fn free_bytes(&self) -> PlatformResult<u64>;
}

/// 10. Защищённое хранилище секретов ОС (Android Keystore / системный сейф).
pub trait KeyStore {
    fn put_secret(&self, key: &str, value: &[u8]) -> PlatformResult<()>;
    fn get_secret(&self, key: &str) -> PlatformResult<Option<Vec<u8>>>;
    fn delete_secret(&self, key: &str) -> PlatformResult<()>;
}

/// 11. Системное время и часовой пояс; сверку с сетью выполняет ядро.
pub trait Clock {
    fn now_unix_ms(&self) -> i64;
    fn timezone(&self) -> String;
}

/// 12. Подтверждение личности блокировкой телефона при снятии охраны.
pub trait Auth {
    fn confirm_device_credential(&self, reason: &str) -> PlatformResult<bool>;
}

/// 13. Буфер обмена (ключ бота при настройке на одном устройстве).
pub trait Clipboard {
    fn read_text(&self) -> PlatformResult<Option<String>>;
}

/// 14. Окно веб-интерфейса, внешние ссылки, «Поделиться» и установка обновления APK.
pub trait UiHost {
    fn show_ui(&self, url: &str) -> PlatformResult<()>;
    fn open_external(&self, url: &str) -> PlatformResult<()>;
    fn share_file(&self, path: &Path, mime_type: &str) -> PlatformResult<()>;
    fn install_update(&self, apk_path: &Path) -> PlatformResult<()>;
}

/// Полный набор прослоек одного устройства.
pub trait Platform:
    DeviceInfo
    + Camera
    + VideoEncoder
    + Audio
    + Notify
    + Background
    + Permissions
    + Network
    + Storage
    + KeyStore
    + Clock
    + Auth
    + Clipboard
    + UiHost
{
}
