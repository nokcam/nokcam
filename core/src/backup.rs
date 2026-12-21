//! Copies recordings to external storage without requiring a cloud (SRS, 5.6 and `05-storage-logic.md`).
//! Supports WebDAV (Yandex.Disk, Nextcloud, NAS), SMB2/3 shares, and S3-compatible storage.
//! The queue survives process restarts; local cleanup on the device does not delete external copies.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use smb2::{ClientConfig, ErrorKind as SmbErrorKind, SmbClient, Tree};

const STATE_FILE: &str = "backup_state.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BackupKind {
    WebDav,
    Smb,
    S3,
    OAuth2,
    TelegramChannel,
    VpsBuffer,
}

/// Forwards media to a configurable buffer on a self-hosted VPS (`/api/buffer/ingest`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VpsBufferConfig {
    pub host: String,
    #[serde(default = "default_vps_port")]
    pub port: u16,
    /// System secret (`shared_secret`), passed in the `X-Nokcam-Token` header.
    pub token: String,
}

fn default_vps_port() -> u16 {
    8080
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelegramChannelConfig {
    pub bot_token: String,
    pub chat_id: i64,
    #[serde(default)]
    pub api_root: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebDavConfig {
    pub url: String,
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub root_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmbConfig {
    pub host: String,
    #[serde(default = "default_smb_port")]
    pub port: u16,
    pub share: String,
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub root_path: String,
}

fn default_smb_port() -> u16 {
    445
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct S3Config {
    pub endpoint: String,
    #[serde(default = "default_s3_region")]
    pub region: String,
    pub bucket: String,
    pub access_key: String,
    pub secret_key: String,
    #[serde(default)]
    pub prefix: String,
}

fn default_s3_region() -> String {
    "us-east-1".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "config", rename_all = "snake_case")]
pub enum BackupTargetConfig {
    WebDav(WebDavConfig),
    Smb(SmbConfig),
    S3(S3Config),
    OAuth2(crate::oauth::OAuth2Config),
    TelegramChannel(TelegramChannelConfig),
    VpsBuffer(VpsBufferConfig),
}

impl BackupTargetConfig {
    pub fn kind(&self) -> BackupKind {
        match self {
            Self::WebDav(_) => BackupKind::WebDav,
            Self::Smb(_) => BackupKind::Smb,
            Self::S3(_) => BackupKind::S3,
            Self::OAuth2(_) => BackupKind::OAuth2,
            Self::TelegramChannel(_) => BackupKind::TelegramChannel,
            Self::VpsBuffer(_) => BackupKind::VpsBuffer,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupTarget {
    pub id: String,
    pub name: String,
    pub config: BackupTargetConfig,
    /// Retention period for external copies in days (0 = unlimited).
    #[serde(default)]
    pub retention_days: u32,
    #[serde(default = "default_true")]
    pub copy_videos: bool,
    #[serde(default = "default_true")]
    pub copy_snapshots: bool,
    #[serde(default)]
    pub wifi_only: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Encrypt external copies (XChaCha20-Poly1305, NKENC01 container).
    #[serde(default)]
    pub encrypt: bool,
    /// 32-byte key in hex; never exposed in UI status.
    #[serde(default)]
    pub encryption_key: Option<String>,
    /// Storage pool ID (e.g., multiple storage accounts under one Google account).
    #[serde(default)]
    pub pool_id: Option<String>,
    /// Spill tasks to a healthy target in the same pool when a storage becomes full or fails.
    #[serde(default)]
    pub spillover: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HealthStatus {
    Unknown,
    Healthy,
    Degraded,
    Full,
    AuthError,
}

impl HealthStatus {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Unknown => "не проверено",
            Self::Healthy => "работает",
            Self::Degraded => "нестабильно",
            Self::Full => "переполнено",
            Self::AuthError => "ошибка входа",
        }
    }
}

/// External storage health status based on probe and upload results.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetHealth {
    pub status: HealthStatus,
    pub consecutive_failures: u32,
    pub last_checked_ms: i64,
    #[serde(default)]
    pub free_bytes: Option<u64>,
    #[serde(default)]
    pub quota_bytes: Option<u64>,
}

impl Default for TargetHealth {
    fn default() -> Self {
        Self {
            status: HealthStatus::Unknown,
            consecutive_failures: 0,
            last_checked_ms: 0,
            free_bytes: None,
            quota_bytes: None,
        }
    }
}

/// Notification of a storage health state change in the pool (for the Android/VPS watchdog).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PoolHealthAlert {
    pub target_id: String,
    pub target_name: String,
    pub status: HealthStatus,
    pub message: String,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupTask {
    pub id: String,
    pub target_id: String,
    pub local_path: String,
    pub remote_name: String,
    pub is_video: bool,
    /// 0 = event snapshot, 1 = video clip, 2 = manual snapshot.
    pub priority: u8,
    pub size_bytes: u64,
    pub attempts: u32,
    pub next_retry_ms: i64,
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadedCopy {
    pub target_id: String,
    pub remote_name: String,
    pub size_bytes: u64,
    pub uploaded_at_ms: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BackupState {
    #[serde(default)]
    pub targets: Vec<BackupTarget>,
    #[serde(default)]
    pub queue: Vec<BackupTask>,
    #[serde(default)]
    pub copies: Vec<UploadedCopy>,
    #[serde(default)]
    pub last_success_ms: HashMap<String, i64>,
    #[serde(default)]
    pub last_error: HashMap<String, String>,
    #[serde(default)]
    pub health: HashMap<String, TargetHealth>,
}

/// UI-safe representation of a target — without passwords or keys.
#[derive(Debug, Clone, Serialize)]
pub struct BackupTargetStatus {
    pub id: String,
    pub name: String,
    pub kind: BackupKind,
    pub enabled: bool,
    pub encrypted: bool,
    pub queue_count: usize,
    pub queue_bytes: u64,
    pub copies_count: usize,
    pub copies_bytes: u64,
    pub last_success_ms: Option<i64>,
    pub last_error: Option<String>,
    #[serde(default)]
    pub pool_id: Option<String>,
    #[serde(default)]
    pub health: TargetHealth,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupError {
    pub code: &'static str,
    pub message: String,
    /// Whether to retry the task later (pointless for a wrong password until settings change).
    pub retryable: bool,
}

impl BackupError {
    fn auth(msg: impl Into<String>) -> Self {
        Self {
            code: "BD-01",
            message: format!("Хранилище отклонило вход: {}", msg.into()),
            retryable: false,
        }
    }

    fn full(msg: impl Into<String>) -> Self {
        Self {
            code: "BD-04",
            message: format!("Закончилось место в хранилище: {}", msg.into()),
            retryable: false,
        }
    }

    fn network(msg: impl Into<String>) -> Self {
        Self {
            code: "BD-02",
            message: format!("Нет связи с хранилищем: {}", msg.into()),
            retryable: true,
        }
    }

    fn config(msg: impl Into<String>) -> Self {
        Self {
            code: "BD-03",
            message: format!("Ошибка пути или доступа: {}", msg.into()),
            retryable: false,
        }
    }
}

pub struct BackupStore {
    path: PathBuf,
}

impl BackupStore {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            path: root.as_ref().join(STATE_FILE),
        }
    }

    pub fn load(&self) -> BackupState {
        fs::read_to_string(&self.path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, state: &BackupState) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("Не удалось создать папку: {e}"))?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let data = serde_json::to_string_pretty(state)
            .map_err(|e| format!("Ошибка сериализации очереди: {e}"))?;
        fs::write(&tmp, data).map_err(|e| format!("Ошибка записи очереди: {e}"))?;
        fs::rename(&tmp, &self.path).map_err(|e| format!("Ошибка сохранения очереди: {e}"))
    }

    pub fn status(&self, state: &BackupState) -> Vec<BackupTargetStatus> {
        state
            .targets
            .iter()
            .map(|t| {
                let tasks: Vec<_> = state.queue.iter().filter(|q| q.target_id == t.id).collect();
                let copies: Vec<_> = state
                    .copies
                    .iter()
                    .filter(|c| c.target_id == t.id)
                    .collect();
                BackupTargetStatus {
                    id: t.id.clone(),
                    name: t.name.clone(),
                    kind: t.config.kind(),
                    enabled: t.enabled,
                    encrypted: t.encrypt,
                    queue_count: tasks.len(),
                    queue_bytes: tasks.iter().map(|q| q.size_bytes).sum(),
                    copies_count: copies.len(),
                    copies_bytes: copies.iter().map(|c| c.size_bytes).sum(),
                    last_success_ms: state.last_success_ms.get(&t.id).copied(),
                    last_error: state.last_error.get(&t.id).cloned(),
                    pool_id: t.pool_id.clone(),
                    health: state.health.get(&t.id).cloned().unwrap_or_default(),
                }
            })
            .collect()
    }
}

fn smb_runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_io()
            .enable_time()
            .build()
            .expect("tokio runtime для SMB")
    })
}

fn clean_rel_path(parts: &[&str]) -> String {
    parts
        .iter()
        .map(|p| p.trim_matches('/').trim())
        .filter(|p| !p.is_empty() && *p != "." && *p != "..")
        .collect::<Vec<_>>()
        .join("/")
}

fn http_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .into()
}

fn map_http_err(e: ureq::Error) -> BackupError {
    match e {
        ureq::Error::StatusCode(507) => BackupError::full("HTTP 507 Insufficient Storage"),
        ureq::Error::StatusCode(401 | 403) => BackupError::auth("проверьте логин и пароль"),
        ureq::Error::StatusCode(404 | 409) => {
            BackupError::config("папка или ресурс не найдены (HTTP 404/409)")
        }
        ureq::Error::StatusCode(code) => {
            if code >= 500 {
                BackupError::network(format!("HTTP {code}"))
            } else {
                BackupError::config(format!("HTTP {code}"))
            }
        }
        other => BackupError::network(other.to_string()),
    }
}

fn map_smb_err(e: smb2::Error) -> BackupError {
    match e.kind() {
        SmbErrorKind::AuthRequired | SmbErrorKind::AccessDenied | SmbErrorKind::SigningRequired => {
            BackupError::auth(e.to_string())
        }
        SmbErrorKind::NotFound | SmbErrorKind::NotADirectory | SmbErrorKind::IsADirectory => {
            BackupError::config(e.to_string())
        }
        _ => BackupError::network(e.to_string()),
    }
}

async fn connect_smb(cfg: &SmbConfig) -> Result<(SmbClient, Tree), BackupError> {
    let addr = format!("{}:{}", cfg.host.trim(), cfg.port);
    let client = SmbClient::connect(ClientConfig {
        addr,
        timeout: Duration::from_secs(5),
        username: cfg.username.clone(),
        password: cfg.password.clone(),
        ..Default::default()
    })
    .await
    .map_err(map_smb_err)?;
    let mut client = client;
    let share = cfg.share.trim_matches('/').to_string();
    let tree = client.connect_share(&share).await.map_err(map_smb_err)?;
    Ok((client, tree))
}

async fn smb_ensure_dirs(
    client: &mut SmbClient,
    tree: &Tree,
    rel_path: &str,
) -> Result<(), BackupError> {
    let parts: Vec<&str> = rel_path.split('/').filter(|p| !p.is_empty()).collect();
    let mut current = String::new();
    for dir in parts.iter().take(parts.len().saturating_sub(1)) {
        if !current.is_empty() {
            current.push('/');
        }
        current.push_str(dir);
        match client.create_directory(tree, &current).await {
            Ok(()) => {}
            Err(e) if e.kind() == SmbErrorKind::AlreadyExists => {}
            Err(e) => return Err(map_smb_err(e)),
        }
    }
    Ok(())
}

fn s3_signing_key(secret: &str, date: &str, region: &str) -> Vec<u8> {
    type HmacSha256 = Hmac<Sha256>;
    let k_date = HmacSha256::new_from_slice(format!("AWS4{secret}").as_bytes())
        .expect("hmac key")
        .chain_update(date.as_bytes())
        .finalize()
        .into_bytes();
    let k_region = HmacSha256::new_from_slice(&k_date)
        .expect("hmac key")
        .chain_update(region.as_bytes())
        .finalize()
        .into_bytes();
    let k_service = HmacSha256::new_from_slice(&k_region)
        .expect("hmac key")
        .chain_update(b"s3")
        .finalize()
        .into_bytes();
    HmacSha256::new_from_slice(&k_service)
        .expect("hmac key")
        .chain_update(b"aws4_request")
        .finalize()
        .into_bytes()
        .to_vec()
}

fn s3_authorization(
    cfg: &S3Config,
    method: &str,
    path: &str,
    payload_hash: &str,
    amz_date: &str,
    date: &str,
) -> String {
    type HmacSha256 = Hmac<Sha256>;
    let host = cfg
        .endpoint
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/');
    let canonical_headers =
        format!("host:{host}\nx-amz-content-sha256:{payload_hash}\nx-amz-date:{amz_date}\n");
    let signed_headers = "host;x-amz-content-sha256;x-amz-date";
    let canonical_request =
        format!("{method}\n{path}\n\n{canonical_headers}\n{signed_headers}\n{payload_hash}");
    let scope = format!("{date}/{}/s3/aws4_request", cfg.region);
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{:x}",
        Sha256::digest(canonical_request.as_bytes())
    );
    let signature = hex_lower(
        &HmacSha256::new_from_slice(&s3_signing_key(&cfg.secret_key, date, &cfg.region))
            .expect("hmac key")
            .chain_update(string_to_sign.as_bytes())
            .finalize()
            .into_bytes(),
    );
    format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
        cfg.access_key
    )
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn unix_amz_date(now_ms: i64) -> (String, String) {
    // YYYYMMDDTHHMMSSZ format without external dependencies: convert epoch days to a civil date.
    let secs = now_ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    (
        format!("{year:04}{month:02}{d:02}T{h:02}{m:02}{s:02}Z"),
        format!("{year:04}{month:02}{d:02}"),
    )
}

fn sha256_file(path: &Path) -> Result<String, BackupError> {
    use std::io::Read;
    let mut file = fs::File::open(path).map_err(|e| BackupError::config(e.to_string()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| BackupError::network(e.to_string()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

/// Execute a write/read/delete operation for a target.
fn execute_remote(
    cfg: &BackupTargetConfig,
    op: RemoteOp<'_>,
    now_ms: i64,
) -> Result<Vec<u8>, BackupError> {
    match cfg {
        BackupTargetConfig::VpsBuffer(v) => match op {
            RemoteOp::Upload { rel, data } => upload_to_vps_buffer(v, rel, data),
            RemoteOp::UploadFile { rel, path } => {
                let data = fs::read(path).map_err(|e| BackupError::config(e.to_string()))?;
                upload_to_vps_buffer(v, rel, &data)
            }
            // The VPS server itself handles buffer retention and cleanup (TransitOnly mode / quotas).
            RemoteOp::Read { .. } | RemoteOp::Delete { .. } => Ok(Vec::new()),
        },
        BackupTargetConfig::WebDav(w) => {
            let base = w.url.trim_end_matches('/');
            let rel = clean_rel_path(&[w.root_path.as_str(), op.rel_name()]);
            let url = format!("{base}/{rel}");
            let auth = format!(
                "Basic {}",
                B64.encode(format!("{}:{}", w.username, w.password))
            );
            let agent = http_agent();
            match op {
                RemoteOp::Upload { data, .. } => {
                    let put = |agent: &ureq::Agent| {
                        agent
                            .put(&url)
                            .header("Authorization", &auth)
                            .header("Content-Type", "application/octet-stream")
                            .send(data)
                    };
                    match put(&agent) {
                        Ok(_) => Ok(Vec::new()),
                        Err(ureq::Error::StatusCode(409)) => {
                            // Create parent directories via MKCOL and retry the PUT.
                            let mut prefix = base.to_string();
                            let dirs: Vec<&str> = rel.split('/').collect();
                            for dir in dirs.iter().take(dirs.len().saturating_sub(1)) {
                                prefix.push('/');
                                prefix.push_str(dir);
                                if let Ok(mkcol) = ureq::http::Request::builder()
                                    .method("MKCOL")
                                    .uri(&prefix)
                                    .header("Authorization", &auth)
                                    .body(&[][..])
                                {
                                    let _ = agent.run(mkcol);
                                }
                            }
                            put(&agent).map(|_| Vec::new()).map_err(map_http_err)
                        }
                        Err(e) => Err(map_http_err(e)),
                    }
                }
                RemoteOp::UploadFile { path, .. } => {
                    let put = |agent: &ureq::Agent| {
                        let file =
                            fs::File::open(path).map_err(|e| BackupError::config(e.to_string()))?;
                        agent
                            .put(&url)
                            .header("Authorization", &auth)
                            .header("Content-Type", "application/octet-stream")
                            .send(file)
                            .map_err(map_http_err)
                    };
                    match put(&agent) {
                        Ok(_) => Ok(Vec::new()),
                        Err(err) if err.message.contains("409") => {
                            let mut prefix = base.to_string();
                            let dirs: Vec<&str> = rel.split('/').collect();
                            for dir in dirs.iter().take(dirs.len().saturating_sub(1)) {
                                prefix.push('/');
                                prefix.push_str(dir);
                                if let Ok(mkcol) = ureq::http::Request::builder()
                                    .method("MKCOL")
                                    .uri(&prefix)
                                    .header("Authorization", &auth)
                                    .body(&[][..])
                                {
                                    let _ = agent.run(mkcol);
                                }
                            }
                            put(&agent).map(|_| Vec::new())
                        }
                        Err(err) => Err(err),
                    }
                }
                RemoteOp::Read { .. } => agent
                    .get(&url)
                    .header("Authorization", &auth)
                    .call()
                    .map_err(map_http_err)?
                    .body_mut()
                    .read_to_vec()
                    .map_err(|e| BackupError::network(e.to_string())),
                RemoteOp::Delete { .. } => {
                    agent
                        .delete(&url)
                        .header("Authorization", &auth)
                        .call()
                        .map_err(map_http_err)?;
                    Ok(Vec::new())
                }
            }
        }
        BackupTargetConfig::Smb(s) => smb_runtime().block_on(async {
            let (mut client, tree) = connect_smb(s).await?;
            let rel = clean_rel_path(&[s.root_path.as_str(), op.rel_name()]).replace('/', "\\");
            match op {
                RemoteOp::Upload { data, .. } => {
                    smb_ensure_dirs(&mut client, &tree, &rel).await?;
                    client
                        .write_file(&tree, &rel, data)
                        .await
                        .map_err(map_smb_err)?;
                    Ok(Vec::new())
                }
                RemoteOp::UploadFile { path, .. } => {
                    smb_ensure_dirs(&mut client, &tree, &rel).await?;
                    let data = fs::read(path).map_err(|e| BackupError::config(e.to_string()))?;
                    client
                        .write_file(&tree, &rel, &data)
                        .await
                        .map_err(map_smb_err)?;
                    Ok(Vec::new())
                }
                RemoteOp::Read { .. } => client
                    .read_file(&mut { tree }, &rel)
                    .await
                    .map_err(map_smb_err),
                RemoteOp::Delete { .. } => match client.delete_file(&tree, &rel).await {
                    Ok(()) => Ok(Vec::new()),
                    Err(e) if e.kind() == SmbErrorKind::NotFound => Ok(Vec::new()),
                    Err(e) => Err(map_smb_err(e)),
                },
            }
        }),
        BackupTargetConfig::S3(s) => {
            let endpoint = s.endpoint.trim_end_matches('/');
            let rel = clean_rel_path(&[s.prefix.as_str(), op.rel_name()]);
            let path = format!("/{}/{}", s.bucket.trim_matches('/'), rel);
            let url = format!("{endpoint}{path}");
            let (amz_date, date) = unix_amz_date(now_ms);
            let payload = match &op {
                RemoteOp::Upload { data, .. } => *data,
                _ => &[],
            };
            let payload_hash = match &op {
                RemoteOp::UploadFile { path, .. } => sha256_file(path)?,
                _ => hex_lower(&Sha256::digest(payload)),
            };
            let auth = s3_authorization(s, op.method(), &path, &payload_hash, &amz_date, &date);
            let agent = http_agent();
            match op {
                RemoteOp::UploadFile { path, .. } => {
                    let file =
                        fs::File::open(path).map_err(|e| BackupError::config(e.to_string()))?;
                    agent
                        .put(&url)
                        .header("Authorization", &auth)
                        .header("x-amz-date", &amz_date)
                        .header("x-amz-content-sha256", &payload_hash)
                        .send(file)
                        .map_err(map_http_err)?;
                    Ok(Vec::new())
                }
                RemoteOp::Upload { .. } => {
                    agent
                        .put(&url)
                        .header("Authorization", &auth)
                        .header("x-amz-date", &amz_date)
                        .header("x-amz-content-sha256", &payload_hash)
                        .send(payload)
                        .map_err(map_http_err)?;
                    Ok(Vec::new())
                }
                RemoteOp::Read { .. } => agent
                    .get(&url)
                    .header("Authorization", &auth)
                    .header("x-amz-date", &amz_date)
                    .header("x-amz-content-sha256", &payload_hash)
                    .call()
                    .map_err(map_http_err)?
                    .body_mut()
                    .read_to_vec()
                    .map_err(|e| BackupError::network(e.to_string())),
                RemoteOp::Delete { .. } => {
                    agent
                        .delete(&url)
                        .header("Authorization", &auth)
                        .header("x-amz-date", &amz_date)
                        .header("x-amz-content-sha256", &payload_hash)
                        .call()
                        .map_err(map_http_err)?;
                    Ok(Vec::new())
                }
            }
        }
        BackupTargetConfig::OAuth2(o) => {
            let data: &[u8] = match &op {
                RemoteOp::Upload { data, .. } => data,
                RemoteOp::UploadFile { path, .. } => {
                    return fs::read(path)
                        .map_err(|e| BackupError::config(e.to_string()))
                        .and_then(|bytes| {
                            crate::oauth::upload_bytes(o, op.rel_name(), &bytes)
                                .map(|_| Vec::new())
                                .map_err(BackupError::network)
                        });
                }
                RemoteOp::Read { rel } => {
                    return crate::oauth::download_bytes(o, rel).map_err(|msg| {
                        if msg.contains("401") || msg.contains("403") {
                            BackupError::auth(msg)
                        } else {
                            BackupError::network(msg)
                        }
                    });
                }
                RemoteOp::Delete { rel } => {
                    return crate::oauth::delete_file(o, rel)
                        .map(|_| Vec::new())
                        .map_err(|msg| {
                            if msg.contains("401") || msg.contains("403") {
                                BackupError::auth(msg)
                            } else {
                                BackupError::network(msg)
                            }
                        });
                }
            };
            crate::oauth::upload_bytes(o, op.rel_name(), data)
                .map(|_| Vec::new())
                .map_err(|msg| {
                    if msg.contains("401") || msg.contains("403") {
                        BackupError::auth(msg)
                    } else {
                        BackupError::network(msg)
                    }
                })
        }
        BackupTargetConfig::TelegramChannel(tg) => {
            let http = crate::telegram::HttpTransport::with_api_root(
                tg.api_root.as_deref().unwrap_or("https://api.telegram.org"),
                &tg.bot_token,
            );
            match op {
                RemoteOp::Upload { rel, data } => {
                    if data.len() > 49_500_000 {
                        return Err(BackupError::config(
                            "Telegram Bot API принимает резервные копии до 50 МБ",
                        ));
                    }
                    let file_name = rel.rsplit('/').next().unwrap_or("backup.bin");
                    let resp = http
                        .send_document(tg.chat_id, "nokcam backup", file_name, data)
                        .map_err(|e| BackupError::network(e.to_string()))?;
                    let msg_id = resp.get("message_id").and_then(|v| v.as_i64()).unwrap_or(0);
                    if rel.starts_with(".nokcam_probe_") && msg_id > 0 {
                        let _ = http.delete_message(tg.chat_id, msg_id);
                    }
                    Ok(Vec::new())
                }
                RemoteOp::UploadFile { rel, path } => {
                    let bytes = fs::read(path).map_err(|e| BackupError::config(e.to_string()))?;
                    execute_remote(cfg, RemoteOp::Upload { rel, data: &bytes }, now_ms)
                }
                RemoteOp::Delete { .. } | RemoteOp::Read { .. } => Ok(Vec::new()),
            }
        }
    }
}

fn upload_to_vps_buffer(
    v: &VpsBufferConfig,
    rel: &str,
    data: &[u8],
) -> Result<Vec<u8>, BackupError> {
    let filename = rel.rsplit('/').next().unwrap_or("media.bin");
    let kind = if filename.ends_with(".mp4") || filename.ends_with(".mkv") {
        "video"
    } else {
        "snapshot"
    };
    let sha = hex_lower(&Sha256::digest(data));
    let url = format!("http://{}:{}/api/buffer/ingest", v.host.trim(), v.port);
    let resp = http_agent()
        .post(&url)
        .header("X-Nokcam-Token", &v.token)
        .header("X-Nokcam-Media-Kind", kind)
        .header("X-Nokcam-Filename", filename)
        .header("X-Nokcam-Sha256", &sha)
        .header("Content-Type", "application/octet-stream")
        .send(data)
        .map_err(map_http_err)?;
    let mut body = resp.into_body();
    let text = body
        .read_to_string()
        .map_err(|e| BackupError::network(e.to_string()))?;
    let ok = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|val| val.get("ok").and_then(serde_json::Value::as_bool))
        .unwrap_or(false);
    if !ok {
        return Err(BackupError::config(format!(
            "VPS отклонил приём буфера: {text}"
        )));
    }
    Ok(Vec::new())
}

enum RemoteOp<'a> {
    Upload { rel: &'a str, data: &'a [u8] },
    UploadFile { rel: &'a str, path: &'a Path },
    Read { rel: &'a str },
    Delete { rel: &'a str },
}

impl RemoteOp<'_> {
    fn rel_name(&self) -> &str {
        match self {
            Self::Upload { rel, .. }
            | Self::UploadFile { rel, .. }
            | Self::Read { rel }
            | Self::Delete { rel } => rel,
        }
    }

    fn method(&self) -> &'static str {
        match self {
            Self::Upload { .. } | Self::UploadFile { .. } => "PUT",
            Self::Read { .. } => "GET",
            Self::Delete { .. } => "DELETE",
        }
    }
}

/// Probe write, read, and delete of a temporary file — verifies "written and read back".
pub fn test_target(target: &BackupTarget, now_ms: i64) -> Result<String, BackupError> {
    let rel = format!(".nokcam_probe_{now_ms}.txt");
    let payload = b"nokcam storage probe";
    if target.encrypt {
        let key = target
            .encryption_key
            .as_deref()
            .ok_or_else(|| BackupError::config("не задан ключ шифрования"))
            .and_then(|hex| crate::vault::key_from_hex(hex).map_err(BackupError::config))?;
        let mut enc = Vec::new();
        crate::vault::encrypt_stream(&mut &payload[..], &mut enc, &key)
            .map_err(|e| BackupError::config(e.to_string()))?;
        let enc_rel = format!("{rel}.nke");
        execute_remote(
            &target.config,
            RemoteOp::Upload {
                rel: &enc_rel,
                data: &enc,
            },
            now_ms,
        )?;
        let read_back = execute_remote(&target.config, RemoteOp::Read { rel: &enc_rel }, now_ms)?;
        let _ = execute_remote(&target.config, RemoteOp::Delete { rel: &enc_rel }, now_ms);
        let mut plain = Vec::new();
        crate::vault::decrypt_stream(&mut &read_back[..], &mut plain, &key)
            .map_err(|e| BackupError::config(e.to_string()))?;
        if plain != payload {
            return Err(BackupError::config("зашифрованная проба не совпала"));
        }
        return Ok("Зашифровано, записано и прочитано".to_string());
    }

    if matches!(
        target.config,
        BackupTargetConfig::TelegramChannel(_) | BackupTargetConfig::VpsBuffer(_)
    ) {
        execute_remote(
            &target.config,
            RemoteOp::Upload {
                rel: &rel,
                data: payload,
            },
            now_ms,
        )?;
        return Ok("Записано и проверено".to_string());
    }

    execute_remote(
        &target.config,
        RemoteOp::Upload {
            rel: &rel,
            data: payload,
        },
        now_ms,
    )?;
    let read_back = execute_remote(&target.config, RemoteOp::Read { rel: &rel }, now_ms)?;
    let _ = execute_remote(&target.config, RemoteOp::Delete { rel: &rel }, now_ms);
    if read_back != payload {
        return Err(BackupError::config(
            "пробный файл прочитался с ошибкой или пустым",
        ));
    }
    Ok(format!("Записано и прочитано ({} Б)", payload.len()))
}

/// Enqueue a file for copying to all matching enabled targets.
pub fn enqueue_copies(
    state: &mut BackupState,
    local_path: &Path,
    category_dir: &str,
    is_video: bool,
    is_event_snapshot: bool,
    now_ms: i64,
) -> usize {
    let size = fs::metadata(local_path).map(|m| m.len()).unwrap_or(0);
    let Some(file_name) = local_path.file_name().and_then(|n| n.to_str()) else {
        return 0;
    };
    let priority = if is_video {
        1
    } else if is_event_snapshot {
        0
    } else {
        2
    };
    let remote_name = clean_rel_path(&[category_dir, file_name]);
    let mut added = 0;
    // For pool targets with spillover, pick the single healthiest storage;
    // for regular targets, keep the existing behavior — copy to every enabled target.
    let mut pooled_seen = Vec::new();
    for target in state.targets.iter().filter(|t| t.enabled) {
        if (is_video && !target.copy_videos) || (!is_video && !target.copy_snapshots) {
            continue;
        }
        let chosen = if let Some(pool) = target.pool_id.as_deref().filter(|p| !p.trim().is_empty())
        {
            if !target.spillover {
                None
            } else if pooled_seen.iter().any(|p| p == pool) {
                Some(false)
            } else {
                select_pool_target(state, pool, None, is_video).map(|best| best.id == target.id)
            }
        } else {
            Some(true)
        };
        let Some(wanted) = chosen else { continue };
        if !wanted {
            continue;
        }
        if let Some(pool) = target.pool_id.as_deref().filter(|p| !p.trim().is_empty()) {
            if target.spillover {
                pooled_seen.push(pool.to_string());
            }
        }
        let duplicate = state
            .queue
            .iter()
            .any(|q| q.target_id == target.id && q.local_path == local_path.to_string_lossy());
        if duplicate {
            continue;
        }
        let seq = state.queue.len() as u64;
        state.queue.push(BackupTask {
            id: format!("bt-{now_ms}-{seq}"),
            target_id: target.id.clone(),
            local_path: local_path.to_string_lossy().to_string(),
            remote_name: remote_name.clone(),
            is_video,
            priority,
            size_bytes: size,
            attempts: 0,
            next_retry_ms: now_ms,
            created_at_ms: now_ms,
        });
        added += 1;
    }
    added
}

/// Select the healthiest enabled storage in a pool (not Full/AuthError, with the fewest failures).
pub fn select_pool_target(
    state: &BackupState,
    pool_id: &str,
    exclude_id: Option<&str>,
    is_video: bool,
) -> Option<BackupTarget> {
    state
        .targets
        .iter()
        .filter(|t| {
            t.enabled
                && t.pool_id.as_deref() == Some(pool_id)
                && Some(t.id.as_str()) != exclude_id
                && (if is_video {
                    t.copy_videos
                } else {
                    t.copy_snapshots
                })
        })
        .min_by_key(|t| {
            let h = state.health.get(&t.id);
            let rank = match h.map(|x| x.status) {
                None | Some(HealthStatus::Unknown) | Some(HealthStatus::Healthy) => 0u8,
                Some(HealthStatus::Degraded) => 1,
                Some(HealthStatus::Full) | Some(HealthStatus::AuthError) => 2,
            };
            let failures = h.map(|x| x.consecutive_failures).unwrap_or(0);
            let queued: u64 = state
                .queue
                .iter()
                .filter(|q| q.target_id == t.id)
                .map(|q| q.size_bytes)
                .sum();
            (rank, failures, queued)
        })
        .cloned()
        .filter(|t| {
            // If the pool has at least one healthy/unchecked storage, do not pick a full one.
            !matches!(
                state.health.get(&t.id).map(|h| h.status),
                Some(HealthStatus::Full | HealthStatus::AuthError)
            )
        })
}

/// Record the outcome of a storage operation in its health state.
pub fn record_health(
    state: &mut BackupState,
    target_id: &str,
    err: Option<&BackupError>,
    now_ms: i64,
) {
    let h = state.health.entry(target_id.to_string()).or_default();
    h.last_checked_ms = now_ms;
    match err {
        None => {
            h.status = HealthStatus::Healthy;
            h.consecutive_failures = 0;
        }
        Some(e) if e.code == "BD-01" => {
            h.status = HealthStatus::AuthError;
            h.consecutive_failures += 1;
        }
        Some(e) if e.code == "BD-04" => {
            h.status = HealthStatus::Full;
            h.consecutive_failures += 1;
        }
        Some(_) => {
            h.consecutive_failures += 1;
            if h.consecutive_failures >= 3 {
                h.status = HealthStatus::Degraded;
            }
        }
    }
}

/// Check the health of enabled storages (at most once per `min_interval_ms` per target)
/// and return alerts only for those whose status degraded or recovered.
pub fn check_pool_health(
    state: &mut BackupState,
    now_ms: i64,
    min_interval_ms: i64,
) -> Vec<PoolHealthAlert> {
    let mut alerts = Vec::new();
    let targets: Vec<BackupTarget> = state
        .targets
        .iter()
        .filter(|t| t.enabled)
        .cloned()
        .collect();
    for target in targets {
        let prev = state.health.get(&target.id).cloned().unwrap_or_default();
        if prev.last_checked_ms > 0 && now_ms - prev.last_checked_ms < min_interval_ms {
            continue;
        }
        let res = test_target(&target, now_ms);
        record_health(state, &target.id, res.as_ref().err(), now_ms);
        let cur = state.health.get(&target.id).unwrap();
        if res.is_ok()
            && prev.status != HealthStatus::Healthy
            && prev.status != HealthStatus::Unknown
        {
            alerts.push(PoolHealthAlert {
                target_id: target.id.clone(),
                target_name: target.name.clone(),
                status: HealthStatus::Healthy,
                message: format!("Хранилище «{}» снова доступно", target.name),
            });
        } else if let Err(e) = &res {
            if prev.status != cur.status
                || prev.consecutive_failures < 3 && cur.consecutive_failures >= 3
            {
                alerts.push(PoolHealthAlert {
                    target_id: target.id.clone(),
                    target_name: target.name.clone(),
                    status: cur.status,
                    message: format!(
                        "Хранилище «{}»: {} ({})",
                        target.name,
                        cur.status.label(),
                        e.message
                    ),
                });
            }
        }
    }
    alerts
}

fn remote_name_for_task(task: &BackupTask, target: &BackupTarget) -> String {
    if target.encrypt {
        format!("{}.nke", task.remote_name)
    } else {
        task.remote_name.clone()
    }
}

fn backoff_ms(attempts: u32) -> i64 {
    match attempts {
        0 | 1 => 5_000,
        2 => 15_000,
        3 => 60_000,
        4 => 5 * 60_000,
        5 => 15 * 60_000,
        _ => 60 * 60_000,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct BackupTickReport {
    pub uploaded: usize,
    pub failed: usize,
    pub remaining: usize,
}

/// Process up to `max_tasks` due queue tasks (event snapshots first).
pub fn process_queue(
    store: &BackupStore,
    state: &mut BackupState,
    on_wifi: bool,
    max_tasks: usize,
    now_ms: i64,
) -> BackupTickReport {
    // Track task IDs rather than indices: removing a completed task
    // shifts the vector and invalidates pre-collected indices.
    let mut due: Vec<(u8, i64, String)> = state
        .queue
        .iter()
        .filter(|q| q.next_retry_ms <= now_ms)
        .map(|q| (q.priority, q.created_at_ms, q.id.clone()))
        .collect();
    due.sort();

    let mut report = BackupTickReport {
        remaining: state.queue.len(),
        ..Default::default()
    };

    for (_, _, task_id) in due.into_iter().take(max_tasks) {
        let Some(pos) = state.queue.iter().position(|q| q.id == task_id) else {
            continue;
        };
        let task = state.queue[pos].clone();
        let Some(mut target) = state
            .targets
            .iter()
            .find(|t| t.id == task.target_id)
            .cloned()
        else {
            state.queue.remove(pos);
            continue;
        };
        if !target.enabled || (target.wifi_only && !on_wifi) {
            continue;
        }
        // Refresh an expired cloud OAuth token in advance and persist the new one in state.
        if let BackupTargetConfig::OAuth2(o) = &mut target.config {
            if o.expires_at_ms > 0 && o.expires_at_ms <= now_ms + 60_000 {
                match crate::oauth::refresh(
                    o.provider,
                    &o.client_id,
                    &o.client_secret,
                    &o.refresh_token,
                ) {
                    Ok(tokens) => {
                        o.access_token = tokens.access_token;
                        o.refresh_token = tokens.refresh_token;
                        o.expires_at_ms = now_ms + tokens.expires_in * 1000;
                        if let Some(stored) = state.targets.iter_mut().find(|t| t.id == target.id) {
                            stored.config = target.config.clone();
                        }
                        let _ = store.save(state);
                    }
                    Err(e) => {
                        state.last_error.insert(
                            target.id.clone(),
                            format!("BD-01: сессия облака истекла — войдите снова ({e})"),
                        );
                        report.failed += 1;
                        continue;
                    }
                }
            }
        }
        let path = PathBuf::from(&task.local_path);
        if !path.is_file() {
            // The file was already deleted by device circular cleanup — drop the task.
            state.queue.retain(|q| q.id != task.id);
            continue;
        }

        let upload_result = if target.encrypt {
            let key_hex = target.encryption_key.clone().unwrap_or_default();
            match crate::vault::key_from_hex(&key_hex) {
                Err(e) => Err(BackupError::config(e)),
                Ok(key) => {
                    let tmp_dir = store.path.parent().unwrap_or_else(|| Path::new("."));
                    let tmp_path = tmp_dir.join(format!(".upload-{}.nke", task.id));
                    let enc_res = crate::vault::encrypt_file(&path, &tmp_path, &key);
                    let res = match enc_res {
                        Ok(_) => {
                            let remote_name = format!("{}.nke", task.remote_name);
                            execute_remote(
                                &target.config,
                                RemoteOp::UploadFile {
                                    rel: &remote_name,
                                    path: &tmp_path,
                                },
                                now_ms,
                            )
                        }
                        Err(e) => Err(BackupError::network(e.to_string())),
                    };
                    let _ = fs::remove_file(&tmp_path);
                    res.map(|_| remote_name_for_task(&task, &target))
                }
            }
        } else if task.is_video {
            execute_remote(
                &target.config,
                RemoteOp::UploadFile {
                    rel: &task.remote_name,
                    path: &path,
                },
                now_ms,
            )
            .map(|_| task.remote_name.clone())
        } else {
            fs::read(&path)
                .map_err(|e| BackupError::config(e.to_string()))
                .and_then(|data| {
                    execute_remote(
                        &target.config,
                        RemoteOp::Upload {
                            rel: &task.remote_name,
                            data: &data,
                        },
                        now_ms,
                    )
                })
                .map(|_| task.remote_name.clone())
        };

        match upload_result {
            Ok(final_remote_name) => {
                state.queue.retain(|q| q.id != task.id);
                state.last_success_ms.insert(target.id.clone(), now_ms);
                state.last_error.remove(&target.id);
                record_health(state, &target.id, None, now_ms);
                state.copies.push(UploadedCopy {
                    target_id: target.id.clone(),
                    remote_name: final_remote_name,
                    size_bytes: task.size_bytes,
                    uploaded_at_ms: now_ms,
                });
                report.uploaded += 1;
            }
            Err(err) => {
                report.failed += 1;
                state
                    .last_error
                    .insert(target.id.clone(), format!("{}: {}", err.code, err.message));
                record_health(state, &target.id, Some(&err), now_ms);
                // Spill over to another healthy storage in the same pool on full or failure.
                if let Some(pool) = target.pool_id.as_deref().filter(|p| !p.trim().is_empty()) {
                    if target.spillover && matches!(err.code, "BD-01" | "BD-02" | "BD-03" | "BD-04")
                    {
                        if let Some(fallback) =
                            select_pool_target(state, pool, Some(&target.id), task.is_video)
                        {
                            if let Some(q) = state.queue.iter_mut().find(|q| q.id == task.id) {
                                q.target_id = fallback.id.clone();
                                q.next_retry_ms = now_ms;
                                q.attempts = 0;
                            }
                            continue;
                        }
                    }
                }
                let mut drop_dead_task = false;
                if let Some(q) = state.queue.iter_mut().find(|q| q.id == task.id) {
                    q.attempts += 1;
                    if !err.retryable && q.attempts >= 3 {
                        drop_dead_task = true;
                    } else {
                        q.next_retry_ms = if err.retryable {
                            now_ms + backoff_ms(q.attempts)
                        } else {
                            // Do not retry in a loop on wrong credentials: wait for target reconfiguration.
                            now_ms + 24 * 60 * 60_000
                        };
                    }
                }
                // A permanently failing target (bad path, HTTP 413, revoked access) must not
                // pin gigabytes of clips on the camera disk forever.
                if drop_dead_task {
                    state.queue.retain(|item| item.id != task.id);
                }
            }
        }
    }

    // Independent copy retention: delete only what we previously uploaded ourselves.
    let expired: Vec<UploadedCopy> = state
        .copies
        .iter()
        .filter(|c| {
            state
                .targets
                .iter()
                .find(|t| t.id == c.target_id)
                .map(|t| {
                    t.retention_days > 0
                        && now_ms - c.uploaded_at_ms > i64::from(t.retention_days) * 86_400_000
                })
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    for copy in expired {
        if let Some(target) = state.targets.iter().find(|t| t.id == copy.target_id) {
            if execute_remote(
                &target.config,
                RemoteOp::Delete {
                    rel: &copy.remote_name,
                },
                now_ms,
            )
            .is_ok()
            {
                state.copies.retain(|c| {
                    !(c.target_id == copy.target_id && c.remote_name == copy.remote_name)
                });
            }
        }
    }

    report.remaining = state.queue.len();
    let _ = store.save(state);
    report
}

/// Total size in bytes of pending copies.
pub fn pending_bytes(state: &BackupState) -> u64 {
    state.queue.iter().map(|q| q.size_bytes).sum()
}

/// Map of "target -> pending task count" for diagnostics.
pub fn pending_by_target(state: &BackupState) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for q in &state.queue {
        *out.entry(q.target_id.clone()).or_insert(0) += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    use tempfile::TempDir;

    use super::*;

    type MockDavFiles = Arc<Mutex<HashMap<String, Vec<u8>>>>;

    /// Minimal in-memory WebDAV server for testing real core HTTP requests.
    fn spawn_webdav_server(
        password: &'static str,
    ) -> (
        String,
        MockDavFiles,
        std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) {
        let full_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let full_clone = full_flag.clone();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let files = Arc::new(Mutex::new(HashMap::new()));
        let store = Arc::clone(&files);
        std::thread::spawn(move || {
            let expected_auth = format!("Basic {}", B64.encode(format!("user:{password}")));
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { break };
                let store = Arc::clone(&store);
                let expected_auth = expected_auth.clone();
                let full_flag = full_clone.clone();
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(s.try_clone().unwrap());
                    let mut first = String::new();
                    if reader.read_line(&mut first).unwrap_or(0) == 0 {
                        return;
                    }
                    let parts: Vec<&str> = first.split_whitespace().collect();
                    let (method, path) = (parts[0].to_string(), parts[1].to_string());
                    let mut auth = String::new();
                    let mut len = 0usize;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                        let lower = line.to_lowercase();
                        if lower.starts_with("authorization:") {
                            auth = line.split(':').nth(1).unwrap_or("").trim().to_string();
                        }
                        if lower.starts_with("content-length:") {
                            len = line
                                .split(':')
                                .nth(1)
                                .unwrap_or("0")
                                .trim()
                                .parse()
                                .unwrap_or(0);
                        }
                    }
                    let mut body = vec![0u8; len];
                    if len > 0 {
                        let _ = reader.read_exact(&mut body);
                    }
                    let status = if auth != expected_auth {
                        "401 Unauthorized"
                    } else {
                        match method.as_str() {
                            "MKCOL" => "201 Created",
                            "PUT" => {
                                if full_flag.load(std::sync::atomic::Ordering::Relaxed) {
                                    "507 Insufficient Storage"
                                } else {
                                    store.lock().unwrap().insert(path.clone(), body);
                                    "201 Created"
                                }
                            }
                            "GET" => {
                                if store.lock().unwrap().contains_key(&path) {
                                    "200 OK"
                                } else {
                                    "404 Not Found"
                                }
                            }
                            "DELETE" => {
                                store.lock().unwrap().remove(&path);
                                "204 No Content"
                            }
                            _ => "405 Method Not Allowed",
                        }
                    };
                    let payload = if method == "GET" {
                        store
                            .lock()
                            .unwrap()
                            .get(&path)
                            .cloned()
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = s.write_all(resp.as_bytes());
                    let _ = s.write_all(&payload);
                });
            }
        });
        (format!("http://{addr}"), files, full_flag)
    }

    fn webdav_target(url: &str, pass: &str) -> BackupTarget {
        BackupTarget {
            id: "nas-1".to_string(),
            name: "Домашний NAS".to_string(),
            config: BackupTargetConfig::WebDav(WebDavConfig {
                url: url.to_string(),
                username: "user".to_string(),
                password: pass.to_string(),
                root_path: "/nokcam".to_string(),
            }),
            retention_days: 1,
            copy_videos: true,
            copy_snapshots: true,
            wifi_only: false,
            enabled: true,
            encrypt: false,
            encryption_key: None,
            pool_id: None,
            spillover: false,
        }
    }

    #[test]
    fn webdav_probe_queue_and_retention_work_end_to_end() {
        let (url, remote) = {
            let (u, r, _) = spawn_webdav_server("secret");
            (u, r)
        };
        let tmp = TempDir::new().unwrap();
        let store = BackupStore::new(tmp.path());
        let target = webdav_target(&url, "secret");

        assert!(test_target(&target, 1_000).is_ok());
        let wrong = webdav_target(&url, "bad");
        assert_eq!(test_target(&wrong, 1_000).unwrap_err().code, "BD-01");

        let clip = tmp.path().join("клип_001.mp4");
        fs::write(&clip, b"video-bytes").unwrap();
        let mut state = store.load();
        state.targets.push(target);
        assert_eq!(
            enqueue_copies(&mut state, &clip, "videos", true, false, 2_000),
            1
        );

        let report = process_queue(&store, &mut state, true, 5, 2_100);
        assert_eq!(report.uploaded, 1);
        assert_eq!(report.remaining, 0);
        assert!(
            remote
                .lock()
                .unwrap()
                .get("/nokcam/videos/клип_001.mp4")
                .is_some()
        );
        assert!(state.last_error.is_empty());
        let json = serde_json::to_string(&store.status(&state)).unwrap();
        assert!(
            !json.contains("secret"),
            "пароль не должен попадать в статус UI"
        );

        // After 2 days the copy exceeds the retention period (1 day) and is deleted remotely.
        let report2 = process_queue(&store, &mut state, true, 5, 2_100 + 2 * 86_400_000);
        assert_eq!(report2.uploaded, 0);
        assert!(state.copies.is_empty());
        assert!(
            remote
                .lock()
                .unwrap()
                .get("/nokcam/videos/клип_001.mp4")
                .is_none()
        );
    }

    #[test]
    fn queue_survives_restart_and_backs_off_when_offline() {
        let tmp = TempDir::new().unwrap();
        let store = BackupStore::new(tmp.path());
        let target = webdav_target("http://127.0.0.1:1", "secret");
        let snap = tmp.path().join("event.jpg");
        fs::write(&snap, b"jpeg").unwrap();
        let mut state = store.load();
        state.targets.push(target);
        enqueue_copies(&mut state, &snap, "events", false, true, 10_000);
        store.save(&state).unwrap();

        let mut reloaded = store.load();
        let report = process_queue(&store, &mut reloaded, true, 5, 10_100);
        assert_eq!(report.failed, 1);
        assert_eq!(report.remaining, 1);
        assert!(reloaded.queue[0].next_retry_ms > 10_100);
        assert!(reloaded.last_error["nas-1"].contains("BD-02"));

        // On the next run after the backoff expires, the task is ready to send again.
        let due_ms = reloaded.queue[0].next_retry_ms;
        let report2 = process_queue(&store, &mut reloaded, true, 5, due_ms);
        assert_eq!(report2.failed, 1);
        assert_eq!(reloaded.queue[0].attempts, 2);
    }

    #[test]
    fn encrypted_copy_uploads_nke_and_restores_via_mnemonic() {
        let (url, remote) = {
            let (u, r, _) = spawn_webdav_server("secret");
            (u, r)
        };
        let tmp = TempDir::new().unwrap();
        let store = BackupStore::new(tmp.path());
        let mut target = webdav_target(&url, "secret");
        let key = crate::vault::generate_key();
        let words = crate::vault::key_to_mnemonic(&key);
        target.encrypt = true;
        target.encryption_key = Some(crate::vault::key_to_hex(&key));

        assert!(test_target(&target, 1_000).is_ok());
        let clip = tmp.path().join("secret_clip.mp4");
        fs::write(&clip, b"private-video-content").unwrap();
        let mut state = store.load();
        state.targets.push(target);
        enqueue_copies(&mut state, &clip, "videos", true, false, 2_000);

        let report = process_queue(&store, &mut state, true, 5, 2_100);
        assert_eq!(report.uploaded, 1);
        let files = remote.lock().unwrap();
        let stored = files
            .get("/nokcam/videos/secret_clip.mp4.nke")
            .cloned()
            .expect("зашифрованная копия .nke");
        assert!(!stored.windows(6).any(|w| w == b"private"));
        drop(files);

        // Restore access from the 24 words after a simulated phone loss.
        let restored_key = crate::vault::mnemonic_to_key(&words).unwrap();
        let mut plain = Vec::new();
        crate::vault::decrypt_stream(&mut &stored[..], &mut plain, &restored_key).unwrap();
        assert_eq!(plain, b"private-video-content");
    }

    #[test]
    fn process_queue_removes_stale_targets_without_index_panic() {
        // Regression for a crash on POCO F5 (16.12): removing tasks in a loop shifted
        // the vector, and the next pre-collected index went out of bounds.
        let tmp = TempDir::new().unwrap();
        let store = BackupStore::new(tmp.path());
        let mut state = store.load();
        for i in 0..4 {
            state.queue.push(BackupTask {
                id: format!("orphan-{i}"),
                target_id: "missing-target".to_string(),
                local_path: tmp
                    .path()
                    .join(format!("{i}.jpg"))
                    .to_string_lossy()
                    .into_owned(),
                remote_name: format!("events/{i}.jpg"),
                is_video: false,
                priority: 0,
                size_bytes: 10,
                attempts: 0,
                next_retry_ms: 1_000,
                created_at_ms: 1_000 + i as i64,
            });
        }
        let report = process_queue(&store, &mut state, false, 4, 2_000);
        assert_eq!(report.uploaded, 0);
        assert_eq!(report.failed, 0);
        assert!(state.queue.is_empty());
    }

    #[test]
    fn telegram_channel_probe_and_upload_work() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let calls = Arc::new(Mutex::new(Vec::<String>::new()));
        let log = Arc::clone(&calls);
        std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while std::time::Instant::now() < deadline {
                let Ok((mut s, _)) = listener.accept() else {
                    break;
                };
                let log = Arc::clone(&log);
                std::thread::spawn(move || {
                    let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(1)));
                    fn read_line_raw(stream: &mut std::net::TcpStream) -> String {
                        let mut out = Vec::new();
                        let mut b = [0u8; 1];
                        while stream.read(&mut b).unwrap_or(0) == 1 {
                            if b[0] == b'\n' {
                                break;
                            }
                            if b[0] != b'\r' {
                                out.push(b[0]);
                            }
                        }
                        String::from_utf8_lossy(&out).into_owned()
                    }
                    let req_line = read_line_raw(&mut s);
                    let mut req = String::new();
                    let mut content_len = 0usize;
                    loop {
                        let line = read_line_raw(&mut s);
                        if line.is_empty() {
                            break;
                        }
                        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            content_len = v.trim().parse().ok().unwrap_or(0);
                        }
                    }
                    let mut body = vec![0u8; content_len];
                    let _ = s.read_exact(&mut body);
                    req.push_str(&String::from_utf8_lossy(&body));
                    let is_delete = req_line.contains("deleteMessage");
                    log.lock()
                        .unwrap()
                        .push(if is_delete { "delete" } else { "upload" }.to_string());
                    let resp = if is_delete {
                        r#"{"ok":true,"result":true}"#
                    } else {
                        r#"{"ok":true,"result":{"message_id":777}}"#
                    };
                    let _ = write!(
                        s,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        resp.len(),
                        resp
                    );
                    let _ = s.flush();
                });
            }
        });

        let tmp = TempDir::new().unwrap();
        let target = BackupTarget {
            id: "tg-1".into(),
            name: "Telegram".into(),
            config: BackupTargetConfig::TelegramChannel(TelegramChannelConfig {
                bot_token: "test-token".into(),
                chat_id: -1001234567890,
                api_root: Some(url),
            }),
            retention_days: 0,
            copy_videos: true,
            copy_snapshots: true,
            wifi_only: false,
            enabled: true,
            encrypt: false,
            encryption_key: None,
            pool_id: None,
            spillover: false,
        };
        let probe_res = test_target(&target, 1_000);
        assert!(
            probe_res.is_ok(),
            "probe err={probe_res:?} calls={:?}",
            calls.lock().unwrap()
        );
        let clip = tmp.path().join("clip.mp4");
        fs::write(&clip, b"mp4-data").unwrap();
        let store = BackupStore::new(tmp.path());
        let mut state = store.load();
        state.targets.push(target);
        enqueue_copies(&mut state, &clip, "videos", true, false, 2_000);
        let report = process_queue(&store, &mut state, true, 5, 2_100);
        assert_eq!(
            report.uploaded,
            1,
            "report={report:?} err={:?} calls={:?}",
            state.last_error,
            calls.lock().unwrap()
        );
    }

    #[test]
    fn pool_enqueue_selects_best_and_spills_over_on_full() {
        let tmp = TempDir::new().unwrap();
        let clip = tmp.path().join("pool_clip.mp4");
        fs::write(&clip, b"pool-video").unwrap();
        let mut state = BackupState::default();

        let mut full = webdav_target("http://127.0.0.1:1/full", "x");
        full.id = "g1".into();
        full.name = "Google #1".into();
        full.pool_id = Some("google".into());
        full.spillover = true;
        let mut spare = webdav_target("http://127.0.0.1:1/spare", "x");
        spare.id = "g2".into();
        spare.name = "Google #2".into();
        spare.pool_id = Some("google".into());
        spare.spillover = true;
        state.targets.push(full);
        state.targets.push(spare);
        state.health.insert(
            "g1".into(),
            TargetHealth {
                status: HealthStatus::Full,
                consecutive_failures: 1,
                last_checked_ms: 100,
                free_bytes: Some(0),
                quota_bytes: Some(100),
            },
        );
        state.health.insert(
            "g2".into(),
            TargetHealth {
                status: HealthStatus::Healthy,
                consecutive_failures: 0,
                last_checked_ms: 100,
                free_bytes: Some(50),
                quota_bytes: Some(100),
            },
        );

        // A new task in the pool is queued directly to healthy g2, not full g1.
        assert_eq!(
            enqueue_copies(&mut state, &clip, "videos", true, false, 2_000),
            1
        );
        assert_eq!(state.queue[0].target_id, "g2");

        // If g2 fails due to network/quota, do we spill to free g1? No, g1 is Full,
        // so test the reverse scenario: g1 was healthy at enqueue time, then returned 507,
        // and the task spills over to healthy g2.
        state.health.get_mut("g1").unwrap().status = HealthStatus::Healthy;
        state.health.get_mut("g2").unwrap().status = HealthStatus::Full;
        state.queue[0].target_id = "g1".into();
        let store = BackupStore::new(tmp.path());
        let rep = process_queue(&store, &mut state, true, 1, 3_000);
        assert_eq!(rep.uploaded, 0);
        assert_eq!(state.health.get("g1").unwrap().consecutive_failures, 2);
        // Repeat the failure up to 3 times to verify counter accumulation, or verify spillover on 507.
        state.health.get_mut("g1").unwrap().status = HealthStatus::Healthy;
        state.health.get_mut("g2").unwrap().status = HealthStatus::Healthy;
        record_health(&mut state, "g1", Some(&BackupError::full("507")), 4_000);
        assert_eq!(state.health.get("g1").unwrap().status, HealthStatus::Full);
        let fallback = select_pool_target(&state, "google", Some("g1"), true).unwrap();
        assert_eq!(fallback.id, "g2");

        // Test the actual spillover in process_queue using a test WebDAV server returning 507.
        let (url507, _, full_flag) = spawn_webdav_server("secret");
        full_flag.store(true, std::sync::atomic::Ordering::Relaxed);
        state.targets[0].config = BackupTargetConfig::WebDav(WebDavConfig {
            url: url507,
            username: "user".into(),
            password: "secret".into(),
            root_path: String::new(),
        });
        state.health.get_mut("g2").unwrap().status = HealthStatus::Healthy;
        state.queue[0].target_id = "g1".into();
        let rep2 = process_queue(&store, &mut state, true, 1, 10_000);
        assert_eq!(
            rep2.failed, 1,
            "rep2={rep2:?} queue={:?} err={:?}",
            state.queue, state.last_error
        );
        assert_eq!(state.health.get("g1").unwrap().status, HealthStatus::Full);
        assert_eq!(state.queue[0].target_id, "g2");
        assert_eq!(state.queue[0].next_retry_ms, 10_000);
    }
}
