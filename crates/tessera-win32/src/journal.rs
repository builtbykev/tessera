use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tessera_core::WindowId;
use thiserror::Error;

const JOURNAL_VERSION: u32 = 2;
const MAX_JOURNAL_BYTES: u64 = 128 * 1024;

#[derive(Debug, Error)]
pub enum JournalError {
    #[error("failed to access recovery journal `{path}`: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to serialize or parse recovery journal: {0}")]
    Json(#[from] serde_json::Error),
}

/// Identifies a hidden window together with its owning process start timestamp so
/// recycled `HWND` values after a crash or reboot can never restore unrelated windows.
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct HiddenWindowEntry {
    pub hwnd: isize,
    pub pid: u32,
    pub proc_created: u64,
}

impl HiddenWindowEntry {
    pub const fn window_id(self) -> WindowId {
        WindowId(self.hwnd)
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct JournalState {
    version: u32,
    hidden: Vec<HiddenWindowEntry>,
}

/// Crash-safe local recovery journal persisting currently hidden window handles.
///
/// Writes atomically via a sibling `.tmp` file + rename so a sudden crash or power loss
/// can never produce a half-written JSON file.
#[derive(Debug, Clone)]
pub struct RecoveryJournal {
    path: PathBuf,
    last_written: Vec<HiddenWindowEntry>,
}

impl RecoveryJournal {
    pub const fn new(path: PathBuf) -> Self {
        Self {
            path,
            last_written: Vec::new(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Persists `hidden` only if the hidden window set has changed since the last write.
    pub fn sync_hidden(&mut self, hidden: &[HiddenWindowEntry]) -> Result<(), JournalError> {
        let mut normalized: Vec<HiddenWindowEntry> = hidden.to_vec();
        normalized.sort_unstable();
        normalized.dedup();

        if normalized == self.last_written {
            return Ok(());
        }

        if normalized.is_empty() {
            self.clear()?;
            self.last_written.clear();
            return Ok(());
        }

        if let Some(parent) = self.path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|source| JournalError::Io {
                path: parent.display().to_string(),
                source,
            })?;
        }

        let state = JournalState {
            version: JOURNAL_VERSION,
            hidden: normalized.clone(),
        };
        let payload = serde_json::to_vec(&state)?;

        let tmp_path = self.tmp_path();
        let mut file = fs::File::create(&tmp_path).map_err(|source| JournalError::Io {
            path: tmp_path.display().to_string(),
            source,
        })?;
        file.write_all(&payload)
            .and_then(|()| file.sync_all())
            .map_err(|source| JournalError::Io {
                path: tmp_path.display().to_string(),
                source,
            })?;
        drop(file);

        fs::rename(&tmp_path, &self.path).map_err(|source| JournalError::Io {
            path: self.path.display().to_string(),
            source,
        })?;

        self.last_written = normalized;
        Ok(())
    }

    /// Loads any hidden window entries stored in the journal using a bounded read
    /// (prevents TOCTOU races and unbounded reads on special files).
    /// Returns an empty list if the file does not exist or is corrupted/oversized.
    pub fn load_hidden(&self) -> Result<Vec<HiddenWindowEntry>, JournalError> {
        let file = match fs::File::open(&self.path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(source) => {
                return Err(JournalError::Io {
                    path: self.path.display().to_string(),
                    source,
                });
            }
        };

        let mut data = Vec::new();
        file.take(MAX_JOURNAL_BYTES + 1)
            .read_to_end(&mut data)
            .map_err(|source| JournalError::Io {
                path: self.path.display().to_string(),
                source,
            })?;

        if (data.len() as u64) > MAX_JOURNAL_BYTES {
            return Ok(Vec::new());
        }

        let Ok(state) = serde_json::from_slice::<JournalState>(&data) else {
            return Ok(Vec::new());
        };
        if state.version != JOURNAL_VERSION {
            return Ok(Vec::new());
        }

        let mut entries = state.hidden;
        entries.sort_unstable();
        entries.dedup();
        Ok(entries)
    }

    /// Deletes the recovery journal file if present.
    pub fn clear(&self) -> Result<(), JournalError> {
        match fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(source) => Err(JournalError::Io {
                path: self.path.display().to_string(),
                source,
            }),
        }
    }

    fn tmp_path(&self) -> PathBuf {
        let mut p = self.path.as_os_str().to_os_string();
        p.push(".tmp");
        PathBuf::from(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_test_path(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        std::env::temp_dir()
            .join(format!("tessera_journal_test_{label}_{nanos}"))
            .join("state.json")
    }

    #[test]
    fn journal_sync_load_dedup_and_clear() {
        let path = unique_test_path("roundtrip");
        let mut journal = RecoveryJournal::new(path.clone());

        assert_eq!(journal.load_hidden().ok(), Some(Vec::new()));

        let a = HiddenWindowEntry {
            hwnd: 42,
            pid: 1001,
            proc_created: 123_456,
        };
        let b = HiddenWindowEntry {
            hwnd: 10,
            pid: 2002,
            proc_created: 789_012,
        };
        let res = journal.sync_hidden(&[a, b, a]);
        assert!(res.is_ok());
        assert_eq!(journal.load_hidden().ok(), Some(vec![b, a]));

        // Syncing empty removes the file cleanly
        assert!(journal.sync_hidden(&[]).is_ok());
        assert!(!path.exists());
        assert_eq!(journal.load_hidden().ok(), Some(Vec::new()));

        if let Some(parent) = path.parent() {
            let _ = fs::remove_dir_all(parent);
        }
    }

    #[test]
    fn journal_handles_corrupt_json_gracefully() {
        let path = unique_test_path("corrupt");
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&path, b"{not valid json");

        let journal = RecoveryJournal::new(path.clone());
        assert_eq!(journal.load_hidden().ok(), Some(Vec::new()));

        if let Some(parent) = path.parent() {
            let _ = fs::remove_dir_all(parent);
        }
    }
}
