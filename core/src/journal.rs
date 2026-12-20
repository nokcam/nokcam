//! Event journal in JSON Lines format (spec, sections 5.6 and 5.9).
//! Retained longer than video clips; capped by entry count, read for the "Events" screen and summaries.

use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct JournalEntry {
    pub event_id: String,
    pub timestamp_ms: i64,
    pub place: String,
    /// `motion`, `dark_light`, `night_sound`, `confirmed`, `false_alarm`, `system`.
    pub kind: String,
    pub snapshot: Option<String>,
    pub video: Option<String>,
    /// Reason for the guard action: owner_pin, biometric, telegram, remote_guard, named_pin:<label>, schedule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

pub struct EventJournal {
    path: PathBuf,
    max_entries: usize,
    write_lock: std::sync::Mutex<()>,
}

impl EventJournal {
    pub fn new(root: impl Into<PathBuf>, max_entries: usize) -> io::Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        Ok(Self {
            path: root.join("journal.jsonl"),
            max_entries,
            write_lock: std::sync::Mutex::new(()),
        })
    }

    /// Idempotent write: resending the same `event_id` (camera_id + event_seq)
    /// after a disconnect or when merging isolated branches does not create a duplicate.
    /// Returns `true` if the entry was added, and `false` if `event_id` is already in the journal.
    pub fn append(&self, entry: &JournalEntry) -> io::Result<bool> {
        let _guard = self
            .write_lock
            .lock()
            .map_err(|_| io::Error::other("Журнал событий заблокирован после паники"))?;
        if !entry.event_id.is_empty() && self.contains_id(&entry.event_id)? {
            return Ok(false);
        }
        let mut line = serde_json::to_string(entry)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        line.push('\n');
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(line.as_bytes())?;
        file.sync_data()?;
        self.trim_if_needed()?;
        Ok(true)
    }

    fn contains_id(&self, event_id: &str) -> io::Result<bool> {
        if !self.path.exists() {
            return Ok(false);
        }
        let file = fs::File::open(&self.path)?;
        for line in io::BufReader::new(file).lines().map_while(Result::ok) {
            if let Ok(entry) = serde_json::from_str::<JournalEntry>(&line) {
                if entry.event_id == event_id {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Most recent `limit` entries, newest first; corrupted lines are skipped.
    pub fn recent(&self, limit: usize) -> io::Result<Vec<JournalEntry>> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        let file = fs::File::open(&self.path)?;
        let mut entries: Vec<JournalEntry> = io::BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .filter_map(|line| serde_json::from_str(&line).ok())
            .collect();
        entries.sort_by_key(|e| std::cmp::Reverse(e.timestamp_ms));
        entries.truncate(limit);
        Ok(entries)
    }

    pub fn count_since(&self, since_ms: i64) -> io::Result<usize> {
        Ok(self
            .recent(self.max_entries)?
            .into_iter()
            .filter(|e| e.timestamp_ms >= since_ms)
            .count())
    }

    fn trim_if_needed(&self) -> io::Result<()> {
        let all = self.recent(self.max_entries * 2)?;
        if all.len() > self.max_entries {
            let mut trimmed = all;
            trimmed.truncate(self.max_entries);
            trimmed.reverse();
            let mut content = String::new();
            for entry in trimmed {
                if let Ok(line) = serde_json::to_string(&entry) {
                    content.push_str(&line);
                    content.push('\n');
                }
            }
            let tmp = self.path.with_extension("tmp");
            fs::write(&tmp, content)?;
            fs::rename(tmp, &self.path)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn journal_appends_reads_desc_and_trims_oldest() {
        let tmp = TempDir::new().unwrap();
        let journal = EventJournal::new(tmp.path(), 3).unwrap();
        for i in 1..=5 {
            journal
                .append(&JournalEntry {
                    event_id: format!("e{i}"),
                    timestamp_ms: i * 100,
                    place: "Прихожая".to_string(),
                    kind: "motion".to_string(),
                    snapshot: None,
                    video: None,
                    reason: None,
                })
                .unwrap();
        }
        let recent = journal.recent(10).unwrap();
        assert_eq!(recent.len(), 3);
        assert_eq!(recent[0].event_id, "e5");
        assert_eq!(journal.count_since(400).unwrap(), 2);
    }

    #[test]
    fn duplicate_event_id_is_ignored_on_resend() {
        let tmp = TempDir::new().unwrap();
        let journal = EventJournal::new(tmp.path(), 10).unwrap();
        let entry = JournalEntry {
            event_id: "cam-1:42".to_string(),
            timestamp_ms: 1_000,
            place: "Прихожая".to_string(),
            kind: "motion".to_string(),
            snapshot: None,
            video: None,
            reason: None,
        };
        assert!(journal.append(&entry).unwrap());
        assert!(!journal.append(&entry).unwrap());
        // Resending after a node restart must not create a duplicate either.
        let reopened = EventJournal::new(tmp.path(), 10).unwrap();
        assert!(!reopened.append(&entry).unwrap());
        let recent = journal.recent(10).unwrap();
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].event_id, "cam-1:42");
    }
}
