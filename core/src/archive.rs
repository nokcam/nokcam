//! Long-term event log archive on the VPS (Branch 2, task N4).
//! Daily segmented JSONL + JPEG thumbnails with a strict disk quota and TTL.
//! Disabled by default on the production VPN VPS (`enabled: false`).

use std::collections::{HashSet, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use serde::{Deserialize, Serialize};

const MAX_THUMB_BYTES: usize = 96 * 1024;
const DAY_MS: i64 = 86_400_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_max_bytes")]
    pub max_bytes: u64,
    #[serde(default = "default_ttl_days")]
    pub ttl_days: u32,
    #[serde(default = "default_min_free_pct")]
    pub min_free_disk_pct: u8,
}

fn default_max_bytes() -> u64 {
    200 * 1024 * 1024
}
fn default_ttl_days() -> u32 {
    30
}
fn default_min_free_pct() -> u8 {
    10
}

impl Default for ArchiveConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            max_bytes: default_max_bytes(),
            ttl_days: default_ttl_days(),
            min_free_disk_pct: default_min_free_pct(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveEntry {
    pub event_id: String,
    pub device_id: String,
    pub ts_ms: i64,
    pub kind: String,
    #[serde(default)]
    pub place: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default)]
    pub thumb_b64: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArchiveStatus {
    pub enabled: bool,
    pub max_bytes: u64,
    pub ttl_days: u32,
    pub used_bytes: u64,
    pub segment_count: usize,
    pub total_entries: usize,
}

pub struct ArchiveStore {
    dir: PathBuf,
    known_ids: HashSet<String>,
    id_order: VecDeque<String>,
    pub used_bytes: u64,
}

impl ArchiveStore {
    pub fn open(root: impl AsRef<Path>) -> io::Result<Self> {
        let dir = root.as_ref().join("archive");
        fs::create_dir_all(dir.join("thumbs"))?;
        let mut known_ids = HashSet::new();
        let mut id_order = VecDeque::new();
        let mut used_bytes = 0u64;
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("events-") && name.ends_with(".jsonl") {
                used_bytes += entry.metadata()?.len();
                for line in io::BufReader::new(fs::File::open(entry.path())?)
                    .lines()
                    .map_while(Result::ok)
                {
                    if let Ok(e) = serde_json::from_str::<ArchiveEntry>(&line) {
                        if known_ids.insert(e.event_id.clone()) {
                            id_order.push_back(e.event_id);
                        }
                    }
                }
            } else if name.ends_with(".jpg") {
                used_bytes += entry.metadata()?.len();
            }
        }
        Ok(Self {
            dir,
            known_ids,
            id_order,
            used_bytes,
        })
    }

    pub fn config_path(&self) -> PathBuf {
        self.dir.join("config.json")
    }

    pub fn load_config(&self) -> ArchiveConfig {
        fs::read_to_string(self.config_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save_config(&self, cfg: &ArchiveConfig) -> io::Result<()> {
        let tmp = self.dir.join("config.json.tmp");
        fs::write(
            &tmp,
            serde_json::to_string_pretty(cfg).map_err(io::Error::other)?,
        )?;
        fs::rename(tmp, self.config_path())
    }

    /// Appends a batch of events (idempotent by `event_id`) and enforces the quota/TTL.
    pub fn append_batch(
        &mut self,
        entries: &[ArchiveEntry],
        cfg: &ArchiveConfig,
        now_ms: i64,
    ) -> io::Result<usize> {
        let mut by_day: Vec<(String, Vec<&ArchiveEntry>)> = Vec::new();
        let mut added = 0usize;
        for e in entries {
            if e.event_id.is_empty() || self.known_ids.contains(&e.event_id) {
                continue;
            }
            let day = day_stamp(e.ts_ms.max(0));
            if let Some((_, list)) = by_day.iter_mut().find(|(d, _)| d == &day) {
                list.push(e);
            } else {
                by_day.push((day, vec![e]));
            }
            self.known_ids.insert(e.event_id.clone());
            self.id_order.push_back(e.event_id.clone());
            added += 1;
        }
        for (day, list) in by_day {
            let seg_path = self.dir.join(format!("events-{day}.jsonl"));
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&seg_path)?;
            for e in list {
                let mut clean = e.clone();
                if clean.thumb_b64.len() > MAX_THUMB_BYTES {
                    clean.thumb_b64.clear();
                }
                if !clean.thumb_b64.is_empty() {
                    if let Ok(jpeg) = B64.decode(&clean.thumb_b64) {
                        if jpeg.len() <= MAX_THUMB_BYTES {
                            let thumb_path = self
                                .dir
                                .join("thumbs")
                                .join(format!("{}.jpg", safe_id(&clean.event_id)));
                            fs::write(thumb_path, &jpeg)?;
                            self.used_bytes += jpeg.len() as u64;
                        } else {
                            clean.thumb_b64.clear();
                        }
                    }
                }
                let mut line = serde_json::to_string(&clean).map_err(io::Error::other)?;
                line.push('\n');
                file.write_all(line.as_bytes())?;
                self.used_bytes += line.len() as u64;
            }
        }
        self.enforce_quota(cfg, now_ms)?;
        Ok(added)
    }

    fn enforce_quota(&mut self, cfg: &ArchiveConfig, now_ms: i64) -> io::Result<()> {
        let ttl_ms = i64::from(cfg.ttl_days.max(1)) * DAY_MS;
        let mut segments: Vec<(String, PathBuf)> = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("events-") && name.ends_with(".jsonl") {
                segments.push((
                    name.trim_start_matches("events-")
                        .trim_end_matches(".jsonl")
                        .to_string(),
                    entry.path(),
                ));
            }
        }
        segments.sort_by(|a, b| a.0.cmp(&b.0));
        while segments.len() > 1 {
            let oldest_day_ms = day_from_stamp(&segments[0].0);
            let expired = oldest_day_ms.map(|d| now_ms - d > ttl_ms).unwrap_or(false);
            if self.used_bytes <= cfg.max_bytes && !expired {
                break;
            }
            let removed = self.remove_segment(&segments[0].1)?;
            self.used_bytes = self.used_bytes.saturating_sub(removed);
            segments.remove(0);
        }
        if let Some((stamp, path)) = segments.first() {
            let expired = day_from_stamp(stamp)
                .map(|d| now_ms - d > ttl_ms)
                .unwrap_or(false);
            if expired {
                let removed = self.remove_segment(path)?;
                self.used_bytes = self.used_bytes.saturating_sub(removed);
            } else if self.used_bytes > cfg.max_bytes + (cfg.max_bytes / 10).max(64 * 1024) {
                // Hysteresis: trim when the quota is exceeded by 10% to avoid rewriting the file on every append.
                self.trim_single_segment(path, cfg.max_bytes)?;
            }
        }
        Ok(())
    }

    fn trim_single_segment(&mut self, path: &Path, budget: u64) -> io::Result<()> {
        let file = fs::File::open(path)?;
        let lines: Vec<String> = io::BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .collect();
        let mut kept: Vec<(u64, String)> = Vec::new();
        let mut total = 0u64;
        for line in lines.iter().rev() {
            let mut sz = line.len() as u64 + 1;
            if let Ok(e) = serde_json::from_str::<ArchiveEntry>(line) {
                let thumb = self
                    .dir
                    .join("thumbs")
                    .join(format!("{}.jpg", safe_id(&e.event_id)));
                if let Ok(meta) = fs::metadata(&thumb) {
                    sz += meta.len();
                }
            }
            if total + sz > budget && !kept.is_empty() {
                break;
            }
            total += sz;
            kept.push((total, line.clone()));
        }
        kept.reverse();
        let keep_from = kept
            .first()
            .map(|(_, _)| lines.len() - kept.len())
            .unwrap_or(0);
        let mut drop_bytes = 0u64;
        for line in &lines[..keep_from] {
            let sz = line.len() as u64 + 1;
            drop_bytes += sz;
            if let Ok(e) = serde_json::from_str::<ArchiveEntry>(line) {
                self.known_ids.remove(&e.event_id);
                let thumb = self
                    .dir
                    .join("thumbs")
                    .join(format!("{}.jpg", safe_id(&e.event_id)));
                if let Ok(meta) = fs::metadata(&thumb) {
                    drop_bytes += meta.len();
                    let _ = fs::remove_file(thumb);
                }
            }
        }
        let mut content = String::new();
        for line in &lines[keep_from..] {
            content.push_str(line);
            content.push('\n');
        }
        let tmp = path.with_extension("jsonl.tmp");
        fs::write(&tmp, content)?;
        fs::rename(tmp, path)?;
        self.used_bytes = self.used_bytes.saturating_sub(drop_bytes);
        Ok(())
    }

    fn remove_segment(&mut self, path: &Path) -> io::Result<u64> {
        let mut removed_bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
        if let Ok(file) = fs::File::open(path) {
            for line in io::BufReader::new(file).lines().map_while(Result::ok) {
                if let Ok(e) = serde_json::from_str::<ArchiveEntry>(&line) {
                    self.known_ids.remove(&e.event_id);
                    let thumb = self
                        .dir
                        .join("thumbs")
                        .join(format!("{}.jpg", safe_id(&e.event_id)));
                    if let Ok(meta) = fs::metadata(&thumb) {
                        removed_bytes += meta.len();
                        let _ = fs::remove_file(thumb);
                    }
                }
            }
        }
        if path.exists() {
            fs::remove_file(path)?;
        }
        Ok(removed_bytes)
    }

    pub fn status(&self) -> ArchiveStatus {
        let cfg = self.load_config();
        let segment_count = fs::read_dir(&self.dir)
            .map(|rd| {
                rd.filter_map(Result::ok)
                    .filter(|e| e.file_name().to_string_lossy().ends_with(".jsonl"))
                    .count()
            })
            .unwrap_or(0);
        ArchiveStatus {
            enabled: cfg.enabled,
            max_bytes: cfg.max_bytes,
            ttl_days: cfg.ttl_days,
            used_bytes: self.used_bytes,
            segment_count,
            total_entries: self.known_ids.len(),
        }
    }

    pub fn recent(&self, limit: usize) -> Vec<ArchiveEntry> {
        let mut segments: Vec<PathBuf> = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.extension().map(|x| x == "jsonl").unwrap_or(false))
            .collect();
        segments.sort_by(|a, b| b.cmp(a));
        let mut out = Vec::new();
        for seg in segments {
            if let Ok(file) = fs::File::open(seg) {
                let lines: Vec<String> = io::BufReader::new(file)
                    .lines()
                    .map_while(Result::ok)
                    .collect();
                for line in lines.into_iter().rev() {
                    if let Ok(e) = serde_json::from_str::<ArchiveEntry>(&line) {
                        out.push(e);
                        if out.len() >= limit {
                            return out;
                        }
                    }
                }
            }
        }
        out
    }
}

fn safe_id(id: &str) -> String {
    id.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(80)
        .collect()
}

fn day_stamp(ts_ms: i64) -> String {
    let days = ts_ms / DAY_MS;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    format!("{year:04}-{m:02}-{d:02}")
}

fn day_from_stamp(stamp: &str) -> Option<i64> {
    let mut it = stamp.split('-');
    let y: i64 = it.next()?.parse().ok()?;
    let m: i64 = it.next()?.parse().ok()?;
    let d: i64 = it.next()?.parse().ok()?;
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = m + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some((era * 146_097 + doe - 719_468) * DAY_MS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;
    use tempfile::TempDir;

    #[test]
    fn archive_quota_evicts_oldest_and_handles_1000_events() {
        let dir = TempDir::new().unwrap();
        let mut store = ArchiveStore::open(dir.path()).unwrap();
        let cfg = ArchiveConfig {
            enabled: true,
            max_bytes: 256 * 1024,
            ttl_days: 30,
            min_free_disk_pct: 0,
        };
        let jpeg = B64.encode(vec![0xffu8; 8 * 1024]);
        let base = 1_700_000_000_000i64;
        let start = Instant::now();
        for chunk in (0..1_000).collect::<Vec<_>>().chunks(20) {
            let batch: Vec<ArchiveEntry> = chunk
                .iter()
                .map(|&i| ArchiveEntry {
                    event_id: format!("cam-1-{i}"),
                    device_id: "cam-1".into(),
                    ts_ms: base + i as i64 * 1_000,
                    kind: "motion".into(),
                    place: "Прихожая".into(),
                    reason: None,
                    thumb_b64: jpeg.clone(),
                })
                .collect();
            store.append_batch(&batch, &cfg, base + 1_000_000).unwrap();
        }
        let elapsed = start.elapsed();
        let st = store.status();
        assert!(
            st.used_bytes <= cfg.max_bytes,
            "used {} > {}",
            st.used_bytes,
            cfg.max_bytes
        );
        assert!(st.total_entries < 1_000 && st.total_entries > 0);
        assert!(store.known_ids.contains("cam-1-999"));
        assert!(!store.known_ids.contains("cam-1-0"));
        assert!(
            elapsed.as_secs() < 20,
            "1000 appends took too long: {elapsed:?}"
        );
        let recent = store.recent(10);
        assert_eq!(
            recent.first().map(|e| e.event_id.as_str()),
            Some("cam-1-999")
        );
    }

    #[test]
    fn civil_day_roundtrip() {
        for (y, m, d) in [(1970, 1, 1), (2026, 12, 20), (2000, 2, 29)] {
            let stamp = format!("{y:04}-{m:02}-{d:02}");
            assert_eq!(day_stamp(day_from_stamp(&stamp).unwrap()), stamp);
        }
    }
}
