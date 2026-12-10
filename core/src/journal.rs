//! Журнал событий в формате JSON Lines (ТЗ, п. 5.6 и 5.9).
//! Хранится дольше роликов; ограничен по числу записей, читается для экрана «События» и сводок.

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
}

pub struct EventJournal {
    path: PathBuf,
    max_entries: usize,
}

impl EventJournal {
    pub fn new(root: impl Into<PathBuf>, max_entries: usize) -> io::Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root)?;
        Ok(Self {
            path: root.join("journal.jsonl"),
            max_entries,
        })
    }

    pub fn append(&self, entry: &JournalEntry) -> io::Result<()> {
        let mut line = serde_json::to_string(entry)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        line.push('\n');
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)?;
        file.write_all(line.as_bytes())?;
        file.sync_data()?;
        self.trim_if_needed()
    }

    /// Последние `limit` записей, свежие первыми; повреждённые строки пропускаются.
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
        entries.sort_by(|a, b| b.timestamp_ms.cmp(&a.timestamp_ms));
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
                })
                .unwrap();
        }
        let recent = journal.recent(10).unwrap();
        assert_eq!(recent.len(), 3);
        assert_eq!(recent[0].event_id, "e5");
        assert_eq!(journal.count_since(400).unwrap(), 2);
    }
}
