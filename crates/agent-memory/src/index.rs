//! Derived SQLite FTS5 search index backed by the Markdown store.

mod schema;
mod search;
mod sync;
#[cfg(test)]
mod tests;
mod tokenize;

use std::fs;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use rusqlite::{Connection, ErrorCode, TransactionBehavior};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::fs_util::FileLock;
use crate::model::{MemoryKind, MemoryScope};
use crate::paths::StorePaths;

/// Filter and ranking options for [`MemoryIndex::search`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub text: String,
    pub scopes: Vec<MemoryScope>,
    pub kinds: Vec<MemoryKind>,
    pub tags: Vec<String>,
    pub limit: Option<usize>,
}

/// Ranked search result returned by [`MemoryIndex::search`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchHit {
    pub slug: String,
    pub scope: MemoryScope,
    pub kind: MemoryKind,
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub updated_at: Timestamp,
    pub score: f64,
    pub snippet: Option<String>,
}

/// Summary of changes applied during [`MemoryIndex::sync`] or [`MemoryIndex::rebuild`].
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct SyncReport {
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
    pub unchanged: usize,
    pub warnings: Vec<String>,
}

/// Derived SQLite FTS5 search cache backed by the Markdown store.
#[derive(Debug)]
pub struct MemoryIndex {
    conn: Connection,
}

impl MemoryIndex {
    /// Opens or creates the SQLite cache at `path`, auto-rebuilding on schema version mismatch
    /// or database corruption.
    pub fn open(path: &Path) -> Result<Self> {
        let _lock = FileLock::acquire_blocking(&index_lock_path(path))?;

        match open_and_init_file(path) {
            Ok(conn) => Ok(Self { conn }),
            Err(err) if is_corrupt_sqlite_error(&err) => {
                remove_sqlite_files(path);
                let conn = open_and_init_file(path)?;
                Ok(Self { conn })
            }
            Err(err) => Err(err),
        }
    }

    /// Opens an ephemeral in-memory SQLite FTS5 index.
    pub fn open_in_memory() -> Result<Self> {
        let mut conn = Connection::open_in_memory()?;
        schema::apply_pragmas(&conn)?;
        schema::ensure_schema(&mut conn)?;
        Ok(Self { conn })
    }

    /// Opens the appropriate SQLite cache for `trusted` and incrementally synchronizes it.
    pub fn open_and_sync(paths: &StorePaths, trusted: bool) -> Result<Self> {
        if trusted && paths.project.is_some() {
            let mut index = Self::open(&paths.cache_db)?;
            index.sync(paths)?;
            Ok(index)
        } else {
            let mut index = Self::open(&paths.user_cache_db())?;
            index.sync_scopes(paths, &[MemoryScope::User])?;
            Ok(index)
        }
    }

    /// Incrementally synchronizes the index with Markdown files under `paths`.
    ///
    /// Uses `(mtime_ns, file_size)` as a fast path and verifies changed files with SHA-256.
    /// Corrupt Markdown files emit warnings and are excluded from the index, removing any
    /// previously indexed row for that file.
    pub fn sync(&mut self, paths: &StorePaths) -> Result<SyncReport> {
        let scopes: &[MemoryScope] = if paths.project.is_some() {
            &[MemoryScope::Project, MemoryScope::User]
        } else {
            &[MemoryScope::User]
        };
        self.sync_scopes(paths, scopes)
    }

    /// Incrementally synchronizes the index with Markdown files for the selected `scopes`.
    pub fn sync_scopes(
        &mut self,
        paths: &StorePaths,
        scopes: &[MemoryScope],
    ) -> Result<SyncReport> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let report = sync::sync_in_tx(&tx, paths, scopes)?;
        tx.commit()?;
        Ok(report)
    }

    /// Drops and recreates the SQLite schema, then repopulates it from `paths` atomically.
    pub fn rebuild(&mut self, paths: &StorePaths) -> Result<SyncReport> {
        let scopes: &[MemoryScope] = if paths.project.is_some() {
            &[MemoryScope::Project, MemoryScope::User]
        } else {
            &[MemoryScope::User]
        };
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        schema::recreate_schema_in_tx(&tx)?;
        let report = sync::sync_in_tx(&tx, paths, scopes)?;
        tx.commit()?;
        Ok(report)
    }

    /// Searches the index with weighted relevance (`name` > `description` > `tags` > `body`).
    pub fn search(&self, query: &SearchQuery) -> Result<Vec<SearchHit>> {
        search::search(&self.conn, query)
    }
}

fn index_lock_path(path: &Path) -> PathBuf {
    match path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        Some(parent) => parent.join(".index.lock"),
        None => PathBuf::from(".index.lock"),
    }
}

fn open_and_init_file(path: &Path) -> Result<Connection> {
    let mut conn = Connection::open(path)?;
    schema::apply_pragmas(&conn)?;
    let check: String = conn.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    if check != "ok" {
        return Err(Error::Sqlite(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
            Some(check),
        )));
    }
    schema::ensure_schema(&mut conn)?;
    Ok(conn)
}

fn is_corrupt_sqlite_error(err: &Error) -> bool {
    matches!(
        err,
        Error::Sqlite(rusqlite::Error::SqliteFailure(ffi_err, _))
            if matches!(
                ffi_err.code,
                ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase
            )
    )
}

fn remove_sqlite_files(path: &Path) {
    _ = fs::remove_file(path);
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        _ = fs::remove_file(PathBuf::from(sidecar));
    }
}
