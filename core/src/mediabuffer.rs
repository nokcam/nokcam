//! Настраиваемый буфер медиа на серверном узле (VPS): store-and-forward, маршрутизация по пулам и квоты.
//! Режим TransitOnly удаляет файлы сразу после подтверждённой доставки в облако — VPS не превращается в архив.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::backup::BackupState;

const STATE_FILE: &str = "media_buffer.json";
const DATA_DIR: &str = "media_buffer";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BufferMode {
    /// Только перевалка: удалить локальный файл, как только облако подтвердило приём.
    TransitOnly,
    /// VPS — единственное хранилище (облака не обязательны).
    PrimaryStorage,
    /// Отправить в облако и хранить копию на VPS в течение retention_days.
    Hybrid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    Snapshot,
    Video,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaBufferConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_mode")]
    pub mode: BufferMode,
    #[serde(default = "default_quota_mb")]
    pub max_buffer_mb: u64,
    #[serde(default = "default_max_disk_pct")]
    pub max_disk_pct: u8,
    #[serde(default)]
    pub retention_days: u32,
    #[serde(default = "default_transit_ttl")]
    pub transit_ttl_hours: u32,
    /// Пул облачных хранилищ для снимков (пусто — любой доступный пул).
    #[serde(default)]
    pub snapshot_pool: Option<String>,
    /// Пул облачных хранилищ для видеороликов.
    #[serde(default)]
    pub video_pool: Option<String>,
}

fn default_mode() -> BufferMode {
    BufferMode::TransitOnly
}
fn default_quota_mb() -> u64 {
    256
}
fn default_max_disk_pct() -> u8 {
    80
}
fn default_transit_ttl() -> u32 {
    72
}

impl Default for MediaBufferConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            mode: BufferMode::TransitOnly,
            max_buffer_mb: default_quota_mb(),
            max_disk_pct: default_max_disk_pct(),
            retention_days: 0,
            transit_ttl_hours: default_transit_ttl(),
            snapshot_pool: None,
            video_pool: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BufferedMedia {
    pub id: String,
    pub filename: String,
    pub kind: MediaKind,
    pub size_bytes: u64,
    pub sha256: String,
    pub received_at_ms: i64,
    /// Задача в очереди облачной копии поставлена (повторно не ставим).
    #[serde(default)]
    pub enqueued: bool,
    /// Подтверждённая копия уже есть в облаке (для TransitOnly подлежит удалению).
    #[serde(default)]
    pub confirmed_remote: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MediaBufferState {
    #[serde(default)]
    pub config: MediaBufferConfig,
    #[serde(default)]
    pub items: Vec<BufferedMedia>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MediaBufferStatus {
    pub enabled: bool,
    pub mode: BufferMode,
    pub item_count: usize,
    pub pending_count: usize,
    pub used_bytes: u64,
    pub quota_bytes: u64,
}

pub struct MediaBufferStore {
    root: PathBuf,
}

impl MediaBufferStore {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            root: root.as_ref().to_path_buf(),
        }
    }

    fn state_path(&self) -> PathBuf {
        self.root.join(STATE_FILE)
    }

    pub fn files_dir(&self) -> PathBuf {
        self.root.join(DATA_DIR)
    }

    pub fn load(&self) -> MediaBufferState {
        fs::read_to_string(self.state_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, state: &MediaBufferState) -> Result<(), String> {
        fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        let tmp = self.state_path().with_extension("json.tmp");
        let data = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
        fs::write(&tmp, data).map_err(|e| e.to_string())?;
        fs::rename(&tmp, self.state_path()).map_err(|e| e.to_string())
    }

    pub fn status(&self, state: &MediaBufferState) -> MediaBufferStatus {
        MediaBufferStatus {
            enabled: state.config.enabled,
            mode: state.config.mode,
            item_count: state.items.len(),
            pending_count: state.items.iter().filter(|i| !i.enqueued).count(),
            used_bytes: state.items.iter().map(|i| i.size_bytes).sum(),
            quota_bytes: state.config.max_buffer_mb * 1024 * 1024,
        }
    }

    /// Принять файл в буфер с проверкой SHA-256 и атомарной записью. Возвращает запись реестра.
    pub fn ingest(
        &self,
        state: &mut MediaBufferState,
        source: &Path,
        kind: MediaKind,
        expected_sha256: Option<&str>,
        now_ms: i64,
    ) -> Result<BufferedMedia, String> {
        if !state.config.enabled {
            return Err("Буфер медиа на этом узле выключен".into());
        }
        let size = fs::metadata(source)
            .map_err(|e| format!("Файл недоступен: {e}"))?
            .len();
        let used: u64 = state.items.iter().map(|i| i.size_bytes).sum();
        if used + size > state.config.max_buffer_mb * 1024 * 1024 {
            return Err("Буфер медиа заполнен до квоты — попробуйте позже".into());
        }
        let data = fs::read(source).map_err(|e| format!("Ошибка чтения: {e}"))?;
        let digest = format!("{:x}", Sha256::digest(&data));
        if let Some(expected) = expected_sha256.filter(|s| !s.trim().is_empty()) {
            if !expected.trim().eq_ignore_ascii_case(&digest) {
                return Err("Контрольная сумма файла не совпала — приём отклонён".into());
            }
        }
        let safe_name: String = source
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("media.bin")
            .chars()
            .filter(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))
            .collect();
        let id = format!("mb-{now_ms}-{}", state.items.len());
        fs::create_dir_all(self.files_dir()).map_err(|e| e.to_string())?;
        let dst = self.files_dir().join(format!("{id}-{safe_name}"));
        let part = dst.with_extension("part");
        fs::write(&part, &data).map_err(|e| format!("Ошибка записи буфера: {e}"))?;
        fs::rename(&part, &dst).map_err(|e| format!("Ошибка фиксации буфера: {e}"))?;
        let item = BufferedMedia {
            id,
            filename: safe_name,
            kind,
            size_bytes: size,
            sha256: digest,
            received_at_ms: now_ms,
            enqueued: false,
            confirmed_remote: false,
        };
        state.items.push(item.clone());
        Ok(item)
    }

    /// Поставить принятые файлы в очередь облачного копирования по выбранным пулам.
    /// Возвращает число новых задач. В режиме PrimaryStorage облачная очередь не нужна.
    pub fn route_to_cloud(
        &self,
        state: &mut MediaBufferState,
        backup: &mut BackupState,
        now_ms: i64,
    ) -> usize {
        if !state.config.enabled || state.config.mode == BufferMode::PrimaryStorage {
            return 0;
        }
        let mut added = 0;
        for item in state.items.iter_mut().filter(|i| !i.enqueued) {
            let path = self
                .files_dir()
                .join(format!("{}-{}", item.id, item.filename));
            if !path.is_file() {
                item.confirmed_remote = true;
                continue;
            }
            let is_video = item.kind == MediaKind::Video;
            let preferred_pool = if is_video {
                state.config.video_pool.as_deref()
            } else {
                state.config.snapshot_pool.as_deref()
            };
            let pool = preferred_pool.map(str::to_string).or_else(|| {
                backup
                    .targets
                    .iter()
                    .find(|t| t.enabled && t.pool_id.is_some())
                    .and_then(|t| t.pool_id.clone())
            });
            let chosen = pool
                .as_deref()
                .and_then(|p| crate::backup::select_pool_target(backup, p, None, is_video))
                .or_else(|| {
                    backup
                        .targets
                        .iter()
                        .find(|t| {
                            t.enabled
                                && (if is_video {
                                    t.copy_videos
                                } else {
                                    t.copy_snapshots
                                })
                        })
                        .cloned()
                });
            let Some(target) = chosen else { continue };
            let remote_name = format!(
                "{}/{}",
                if is_video { "videos" } else { "snapshots" },
                item.filename
            );
            if backup
                .queue
                .iter()
                .any(|q| q.remote_name == remote_name && q.target_id == target.id)
            {
                item.enqueued = true;
                continue;
            }
            backup.queue.push(crate::backup::BackupTask {
                id: format!("bt-buf-{}-{}", item.id, target.id),
                target_id: target.id,
                local_path: path.to_string_lossy().to_string(),
                remote_name,
                is_video,
                priority: if is_video { 1 } else { 0 },
                size_bytes: item.size_bytes,
                attempts: 0,
                next_retry_ms: now_ms,
                created_at_ms: item.received_at_ms,
            });
            item.enqueued = true;
            added += 1;
        }
        added
    }

    /// Очистка буфера: в TransitOnly удаляем сразу после подтверждённой копии в облаке;
    /// в Hybrid — по истечении retention_days; просроченные задачи удаляем по transit_ttl_hours.
    pub fn cleanup(
        &self,
        state: &mut MediaBufferState,
        backup: &BackupState,
        now_ms: i64,
    ) -> usize {
        let mut removed = 0;
        let transit_ttl_ms = i64::from(state.config.transit_ttl_hours) * 3_600_000;
        let retention_ms = i64::from(state.config.retention_days) * 86_400_000;
        state.items.retain(|item| {
            let path = self
                .files_dir()
                .join(format!("{}-{}", item.id, item.filename));
            let age = now_ms - item.received_at_ms;
            let confirmed = item.confirmed_remote
                || backup.copies.iter().any(|c| {
                    c.remote_name.ends_with(&item.filename) && c.size_bytes == item.size_bytes
                });
            let keep = match state.config.mode {
                BufferMode::PrimaryStorage => {
                    !path.exists() || retention_ms == 0 || age < retention_ms
                }
                BufferMode::TransitOnly => {
                    if confirmed {
                        false
                    } else {
                        age < transit_ttl_ms
                    }
                }
                BufferMode::Hybrid => {
                    if retention_ms == 0 {
                        !confirmed || age < transit_ttl_ms
                    } else {
                        age < retention_ms
                    }
                }
            };
            if !keep && path.exists() {
                let _ = fs::remove_file(&path);
                removed += 1;
            }
            keep
        });
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backup::{BackupTarget, BackupTargetConfig, WebDavConfig};
    use tempfile::TempDir;

    fn pool_target(id: &str, pool: &str) -> BackupTarget {
        BackupTarget {
            id: id.into(),
            name: pool.into(),
            config: BackupTargetConfig::WebDav(WebDavConfig {
                url: "http://127.0.0.1:1".into(),
                username: "u".into(),
                password: "p".into(),
                root_path: String::new(),
            }),
            retention_days: 0,
            copy_videos: true,
            copy_snapshots: true,
            wifi_only: false,
            enabled: true,
            encrypt: false,
            encryption_key: None,
            pool_id: Some(pool.into()),
            spillover: true,
        }
    }

    #[test]
    fn transit_buffer_deletes_only_after_confirmed_upload() {
        let tmp = TempDir::new().unwrap();
        let store = MediaBufferStore::new(tmp.path());
        let src = tmp.path().join("snap.jpg");
        fs::write(&src, b"jpeg-bytes").unwrap();
        let digest = format!("{:x}", Sha256::digest(b"jpeg-bytes"));

        let mut state = MediaBufferState {
            config: MediaBufferConfig {
                enabled: true,
                mode: BufferMode::TransitOnly,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(
            store
                .ingest(
                    &mut state,
                    &src,
                    MediaKind::Snapshot,
                    Some("bad-sum"),
                    1_000
                )
                .is_err()
        );
        let item = store
            .ingest(&mut state, &src, MediaKind::Snapshot, Some(&digest), 1_000)
            .unwrap();

        let mut backup = BackupState::default();
        assert_eq!(store.cleanup(&mut state, &backup, 2_000), 0);
        let fpath = store
            .files_dir()
            .join(format!("{}-{}", item.id, item.filename));
        assert!(fpath.exists());

        backup.copies.push(crate::backup::UploadedCopy {
            target_id: "g1".into(),
            remote_name: format!("snapshots/{}", item.filename),
            size_bytes: item.size_bytes,
            uploaded_at_ms: 2_500,
        });
        assert_eq!(store.cleanup(&mut state, &backup, 3_000), 1);
        assert!(!fpath.exists());
        assert!(state.items.is_empty());
    }

    #[test]
    fn routes_snapshots_and_videos_to_separate_pools() {
        let tmp = TempDir::new().unwrap();
        let store = MediaBufferStore::new(tmp.path());
        let s = tmp.path().join("a.jpg");
        let v = tmp.path().join("b.mp4");
        fs::write(&s, b"img").unwrap();
        fs::write(&v, b"vid").unwrap();
        let mut state = MediaBufferState {
            config: MediaBufferConfig {
                enabled: true,
                mode: BufferMode::TransitOnly,
                snapshot_pool: Some("photos-pool".into()),
                video_pool: Some("videos-pool".into()),
                ..Default::default()
            },
            ..Default::default()
        };
        store
            .ingest(&mut state, &s, MediaKind::Snapshot, None, 1_000)
            .unwrap();
        store
            .ingest(&mut state, &v, MediaKind::Video, None, 1_100)
            .unwrap();

        let mut backup = BackupState::default();
        backup.targets.push(pool_target("p1", "photos-pool"));
        backup.targets.push(pool_target("v1", "videos-pool"));
        assert_eq!(store.route_to_cloud(&mut state, &mut backup, 2_000), 2);
        assert!(
            backup
                .queue
                .iter()
                .any(|q| q.target_id == "p1" && q.remote_name.ends_with("a.jpg"))
        );
        assert!(
            backup
                .queue
                .iter()
                .any(|q| q.target_id == "v1" && q.remote_name.ends_with("b.mp4"))
        );

        // Режим единственного хранилища: облачная очередь не создаётся.
        state.config.mode = BufferMode::PrimaryStorage;
        assert_eq!(store.route_to_cloud(&mut state, &mut backup, 2_100), 0);
    }
}
