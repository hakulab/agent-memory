//! Persistent consolidation state and advisory file locking.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::fs_util::atomic_write;

/// Current JSON schema version for [`DreamState`].
pub const DREAM_STATE_SCHEMA_VERSION: u32 = 1;

/// Persistent consolidation bookkeeping stored alongside a project's memories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DreamState {
    pub schema_version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_consolidated_at: Option<Timestamp>,
    pub sessions_since_last: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_verified_commit: Option<String>,
    pub consolidated_count: u64,
}

impl Default for DreamState {
    fn default() -> Self {
        Self {
            schema_version: DREAM_STATE_SCHEMA_VERSION,
            last_consolidated_at: None,
            sessions_since_last: 0,
            last_verified_commit: None,
            consolidated_count: 0,
        }
    }
}

#[derive(Deserialize)]
struct SchemaVersionHeader {
    schema_version: u32,
}

impl DreamState {
    /// Loads dream state from `path`, returning [`DreamState::default`] if the file is missing.
    pub fn load(path: &Path) -> Result<Self> {
        match fs::read(path) {
            Ok(bytes) => {
                let header: SchemaVersionHeader = serde_json::from_slice(&bytes)?;
                if header.schema_version != DREAM_STATE_SCHEMA_VERSION {
                    return Err(Error::UnsupportedSchemaVersion(header.schema_version));
                }
                let state: Self = serde_json::from_slice(&bytes)?;
                Ok(state)
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(err.into()),
        }
    }

    /// Writes dream state atomically to `path` as pretty-printed JSON.
    pub fn save(&self, path: &Path) -> Result<()> {
        let mut json = serde_json::to_vec_pretty(self)?;
        json.push(b'\n');
        atomic_write(path, &json)
    }
}

/// Exclusive advisory lock guarding concurrent consolidation runs.
///
/// The underlying OS file lock is unlocked and closed when dropped.
#[derive(Debug)]
pub struct ConsolidateLock {
    file: File,
    path: PathBuf,
}

impl ConsolidateLock {
    /// Attempts a non-blocking exclusive lock on `path`.
    pub fn try_acquire(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }

        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path)?;

        match file.try_lock() {
            Ok(()) => Ok(Self {
                file,
                path: path.to_path_buf(),
            }),
            Err(TryLockError::WouldBlock) => Err(Error::LockContended(path.to_path_buf())),
            Err(TryLockError::Error(err)) => Err(Error::Io(err)),
        }
    }

    /// Returns the lock file path.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ConsolidateLock {
    fn drop(&mut self) {
        // Explicitly unlock before closing so a concurrent `fork` before `exec` cannot keep the
        // open file description locked past drop.
        _ = self.file.unlock();
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn dream_state_defaults_when_missing_and_round_trips() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("dream-state.json");

        let missing = DreamState::load(&path).unwrap();
        assert_eq!(missing, DreamState::default());

        let saved = DreamState {
            schema_version: DREAM_STATE_SCHEMA_VERSION,
            last_consolidated_at: Some("2026-03-10T08:00:00Z".parse().unwrap()),
            sessions_since_last: 4,
            last_verified_commit: Some("deadbeef".to_owned()),
            consolidated_count: 12,
        };
        saved.save(&path).unwrap();
        let loaded = DreamState::load(&path).unwrap();

        assert_eq!(loaded, saved);
    }

    #[test]
    fn dream_state_load_rejects_unsupported_schema_version() {
        let temp = TempDir::new().unwrap();
        let path = temp.path().join("dream-state.json");
        fs::write(&path, r#"{"schema_version": 99, "future_field": true}"#).unwrap();

        let err = DreamState::load(&path);
        assert!(matches!(err, Err(Error::UnsupportedSchemaVersion(99))));
    }

    #[test]
    fn consolidate_lock_blocks_second_holder_until_dropped() {
        let temp = TempDir::new().unwrap();
        let lock_path = temp.path().join("consolidate.lock");

        let first = ConsolidateLock::try_acquire(&lock_path).unwrap();
        let second = ConsolidateLock::try_acquire(&lock_path);

        assert!(matches!(second, Err(Error::LockContended(path)) if path == lock_path));

        drop(first);
        let reacquired = ConsolidateLock::try_acquire(&lock_path);

        assert!(reacquired.is_ok());
    }
}
