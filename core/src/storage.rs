//! Local recording storage with ring-buffer cleanup (spec, section 5.6).
//! Oldest video clips are deleted first, then old standalone snapshots; event snapshots are deleted last.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// File categories in order of eviction priority when space runs low.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum FileClass {
    /// Old video segments — free the most space.
    Video = 0,
    /// Standalone snapshots on request ("Snapshot" in the bot).
    Snapshot = 1,
    /// Event snapshots — kept until the very end.
    EventSnapshot = 2,
    /// Event journal — not removed by automatic cleanup.
    Journal = 3,
}

#[derive(Debug, Clone)]
pub struct StoredFile {
    pub path: PathBuf,
    pub class: FileClass,
    pub size_bytes: u64,
    pub modified_ms: i64,
}

#[derive(Debug, Clone)]
pub struct CleanupReport {
    pub removed: Vec<PathBuf>,
    pub freed_bytes: u64,
    pub remaining_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct StorageQuota {
    pub quota_bytes: u64,
    /// Threshold after which cleanup starts (e.g., 95% of the quota).
    pub high_watermark_percent: u8,
}

impl Default for StorageQuota {
    fn default() -> Self {
        Self {
            quota_bytes: 512 * 1024 * 1024,
            high_watermark_percent: 95,
        }
    }
}

#[derive(Debug, Clone)]
pub struct EventStorage {
    root: PathBuf,
    quota: StorageQuota,
}

impl EventStorage {
    pub fn new(root: impl Into<PathBuf>, quota: StorageQuota) -> io::Result<Self> {
        let root = root.into();
        fs::create_dir_all(root.join("videos"))?;
        fs::create_dir_all(root.join("snapshots"))?;
        fs::create_dir_all(root.join("events"))?;
        Ok(Self { root, quota })
    }

    pub fn videos_dir(&self) -> PathBuf {
        self.root.join("videos")
    }

    pub fn snapshots_dir(&self) -> PathBuf {
        self.root.join("snapshots")
    }

    pub fn events_dir(&self) -> PathBuf {
        self.root.join("events")
    }

    /// Iterate over files and delete the oldest in ring order until usage drops
    /// to the target level (default: 85% of quota after exceeding 95%).
    pub fn enforce_quota(&self) -> io::Result<CleanupReport> {
        self.enforce_quota_with_protection(self.quota.quota_bytes, i64::MAX, 0, &HashSet::new())
    }

    /// Ring cleanup that never deletes files currently being written (`now_ms - modified_ms < min_age_ms`)
    /// or files waiting in the cloud backup queue (`protected_paths`).
    pub fn enforce_quota_with_protection(
        &self,
        quota_bytes: u64,
        now_ms: i64,
        min_age_ms: i64,
        protected_paths: &HashSet<PathBuf>,
    ) -> io::Result<CleanupReport> {
        let target = quota_bytes * 85 / 100;
        let high = quota_bytes * u64::from(self.quota.high_watermark_percent) / 100;
        let mut files = self.list_files()?;
        let mut total: u64 = files.iter().map(|f| f.size_bytes).sum();
        let mut report = CleanupReport {
            removed: Vec::new(),
            freed_bytes: 0,
            remaining_bytes: total,
        };

        if total <= high {
            return Ok(report);
        }

        files.sort_by_key(|f| (f.class, f.modified_ms));
        for file in files {
            if total <= target {
                break;
            }
            if file.class == FileClass::Journal {
                continue;
            }
            if min_age_ms > 0 && now_ms.saturating_sub(file.modified_ms) < min_age_ms {
                continue;
            }
            if protected_paths.contains(&file.path) {
                continue;
            }
            if fs::remove_file(&file.path).is_ok() {
                total = total.saturating_sub(file.size_bytes);
                report.freed_bytes += file.size_bytes;
                report.removed.push(file.path);
            }
        }
        report.remaining_bytes = total;
        Ok(report)
    }

    /// Find recording files that may have been left unfinished after a crash.
    pub fn find_unfinished(&self) -> io::Result<Vec<PathBuf>> {
        let mut result = Vec::new();
        for entry in fs::read_dir(self.videos_dir())? {
            let path = entry?.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.ends_with(".tmp")
                || name.ends_with(".part")
                || name.ends_with(".mp4") && !has_mp4_moov(&path)
            {
                result.push(path);
            }
        }
        Ok(result)
    }

    pub fn used_bytes(&self) -> io::Result<u64> {
        Ok(self.list_files()?.iter().map(|f| f.size_bytes).sum())
    }

    /// Estimate days until automatic cleanup at the current average byte/day rate.
    pub fn days_until_cleanup(&self, daily_bytes: u64) -> Option<f64> {
        if daily_bytes == 0 {
            return None;
        }
        let used = self.used_bytes().ok()?;
        let high = self.quota.quota_bytes * u64::from(self.quota.high_watermark_percent) / 100;
        let available = high.saturating_sub(used);
        Some(available as f64 / daily_bytes as f64)
    }

    fn list_files(&self) -> io::Result<Vec<StoredFile>> {
        let mut out = Vec::new();
        for (sub, class) in [
            ("videos", FileClass::Video),
            ("snapshots", FileClass::Snapshot),
            ("events", FileClass::EventSnapshot),
        ] {
            for entry in fs::read_dir(self.root.join(sub))? {
                let entry = entry?;
                let path = entry.path();
                let meta = entry.metadata()?;
                if !meta.is_file() {
                    continue;
                }
                let modified_ms = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                out.push(StoredFile {
                    path,
                    class,
                    size_bytes: meta.len(),
                    modified_ms,
                });
            }
        }
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let path = entry.path();
            let meta = entry.metadata()?;
            if meta.is_file() && path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                out.push(StoredFile {
                    path,
                    class: FileClass::Journal,
                    size_bytes: meta.len(),
                    modified_ms: 0,
                });
            }
        }
        Ok(out)
    }
}

/// Quick MP4 check: whether the `moov` atom is present (without it, players cannot open the file).
/// We write metadata at the start of the file (faststart), so checking the file headers is sufficient.
pub fn has_mp4_moov(path: &Path) -> bool {
    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    let mut head = Vec::with_capacity(65_536);
    if file.take(65_536).read_to_end(&mut head).is_err() {
        return false;
    }
    head.windows(4).any(|w| w == b"moov")
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use tempfile::TempDir;

    use super::*;

    fn write_file(dir: &Path, name: &str, size: usize) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, vec![1u8; size]).unwrap();
        path
    }

    #[test]
    fn quota_evicts_videos_first_and_keeps_event_snapshots_and_journal() {
        let tmp = TempDir::new().unwrap();
        let storage = EventStorage::new(
            tmp.path(),
            StorageQuota {
                quota_bytes: 1_000,
                high_watermark_percent: 90,
            },
        )
        .unwrap();
        let v1 = write_file(&storage.videos_dir(), "old.mp4", 400);
        thread::sleep(Duration::from_millis(15));
        let v2 = write_file(&storage.videos_dir(), "new.mp4", 300);
        let snap = write_file(&storage.snapshots_dir(), "manual.jpg", 200);
        let ev = write_file(&storage.events_dir(), "event.jpg", 250);
        write_file(tmp.path(), "journal.jsonl", 50);

        let report = storage.enforce_quota().unwrap();
        assert!(report.freed_bytes >= 250);
        assert!(!v1.exists(), "самый старый ролик должен быть удалён");
        assert!(v2.exists(), "более новый ролик сохраняется");
        assert!(snap.exists(), "снимки важнее роликов");
        assert!(ev.exists(), "снимки событий важнее одиночных снимков");
        assert!(tmp.path().join("journal.jsonl").exists());
    }

    #[test]
    fn quota_cleanup_skips_active_and_backup_queued_files() {
        let tmp = TempDir::new().unwrap();
        let storage = EventStorage::new(
            tmp.path(),
            StorageQuota {
                quota_bytes: 1_000,
                high_watermark_percent: 90,
            },
        )
        .unwrap();
        let now_ms = 10_000_000_i64;
        let queued = write_file(&storage.videos_dir(), "queued.mp4", 500);
        let active = write_file(&storage.videos_dir(), "active.mp4", 500);
        let tail = write_file(&storage.videos_dir(), "tail.mp4", 300);
        let aged = std::time::SystemTime::UNIX_EPOCH + Duration::from_millis(1_000);
        for p in [&queued, &tail] {
            std::fs::File::options()
                .write(true)
                .open(p)
                .unwrap()
                .set_times(std::fs::FileTimes::new().set_modified(aged))
                .unwrap();
        }

        // `queued` is awaiting cloud upload and `active` was written <2 min ago: only `tail` can go.
        let queued_set = HashSet::from([queued.clone()]);
        let report = storage
            .enforce_quota_with_protection(1_000, now_ms, 120_000, &queued_set)
            .unwrap();
        assert!(report.freed_bytes >= 300);
        assert!(!tail.exists());
        assert!(queued.exists(), "файл в очереди облачной выгрузки защищён");
        assert!(active.exists(), "свежий активный сегмент не удаляется");

        // After the cloud upload completes, the aged queued file is evicted while the active one stays.
        let report2 = storage
            .enforce_quota_with_protection(1_000, now_ms, 120_000, &HashSet::new())
            .unwrap();
        assert!(report2.freed_bytes >= 500);
        assert!(!queued.exists());
        assert!(active.exists());
    }

    #[test]
    fn detects_unfinished_mp4_without_moov_and_tmp_files() {
        let tmp = TempDir::new().unwrap();
        let storage = EventStorage::new(tmp.path(), StorageQuota::default()).unwrap();
        write_file(&storage.videos_dir(), "broken.mp4", 128);
        write_file(&storage.videos_dir(), "crash.mp4.tmp", 64);
        let mut good = vec![0u8; 16];
        good[4..8].copy_from_slice(b"ftyp");
        good.extend_from_slice(b"\x00\x00\x00\x08moov");
        fs::write(storage.videos_dir().join("good.mp4"), good).unwrap();

        let unfinished = storage.find_unfinished().unwrap();
        assert_eq!(unfinished.len(), 2);
        assert!(unfinished.iter().any(|p| p.ends_with("broken.mp4")));
        assert!(unfinished.iter().any(|p| p.ends_with("crash.mp4.tmp")));
    }

    #[test]
    fn large_mp4_checks_only_header_and_not_whole_file() {
        let tmp = TempDir::new().unwrap();
        let storage = EventStorage::new(tmp.path(), StorageQuota::default()).unwrap();
        let mut large = Vec::with_capacity(4 * 1024 * 1024 + 12);
        large.extend_from_slice(b"\x00\x00\x00\x08moov");
        large.resize(4 * 1024 * 1024, 0xAB);
        fs::write(storage.videos_dir().join("large.mp4"), &large).unwrap();
        assert!(has_mp4_moov(&storage.videos_dir().join("large.mp4")));
        assert!(storage.find_unfinished().unwrap().is_empty());

        large[4..8].copy_from_slice(b"free");
        fs::write(storage.videos_dir().join("large_broken.mp4"), &large).unwrap();
        let unfinished = storage.find_unfinished().unwrap();
        assert_eq!(unfinished.len(), 1);
        assert!(unfinished[0].ends_with("large_broken.mp4"));
    }
}
