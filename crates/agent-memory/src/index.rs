//! Derived SQLite FTS5 search index backed by the Markdown store.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use indoc::indoc;
use jiff::Timestamp;
use rusqlite::types::Value;
use rusqlite::{
    Connection, ErrorCode, Row, Transaction, TransactionBehavior, params, params_from_iter,
};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::fs_util::{list_markdown_files, mtime_ns, sha256_hex};
use crate::markdown::parse_memory;
use crate::model::{Memory, MemoryKind, MemoryScope, MemoryStatus};
use crate::paths::StorePaths;

const SCHEMA_VERSION: i32 = 1;
const DEFAULT_SEARCH_LIMIT: usize = 20;

const PRAGMAS_SQL: &str = indoc! {"
    PRAGMA journal_mode = WAL;
    PRAGMA synchronous = NORMAL;
    PRAGMA busy_timeout = 5000;
    "
};

const DROP_SCHEMA_SQL: &str = indoc! {"
    DROP TRIGGER IF EXISTS memories_ai;
    DROP TRIGGER IF EXISTS memories_ad;
    DROP TRIGGER IF EXISTS memories_au;
    DROP TABLE IF EXISTS memories_fts;
    DROP TABLE IF EXISTS memories;
    "
};

const SCHEMA_SQL: &str = indoc! {"
    CREATE TABLE memories (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        memory_id TEXT NOT NULL,
        scope TEXT NOT NULL,
        slug TEXT NOT NULL,
        name TEXT NOT NULL,
        description TEXT NOT NULL,
        kind TEXT NOT NULL,
        status TEXT NOT NULL,
        tags TEXT NOT NULL,
        tags_json TEXT NOT NULL,
        verify_symbols TEXT NOT NULL,
        body TEXT NOT NULL,
        created_at TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        expires TEXT,
        expires_ms INTEGER,
        file_mtime_ns INTEGER NOT NULL,
        file_size INTEGER NOT NULL,
        content_sha256 TEXT NOT NULL,
        UNIQUE(scope, slug)
    );

    CREATE VIRTUAL TABLE memories_fts USING fts5(
        name,
        description,
        tags,
        verify_symbols,
        body,
        content='memories',
        content_rowid='id',
        tokenize='unicode61 remove_diacritics 2'
    );

    CREATE TRIGGER memories_ai AFTER INSERT ON memories BEGIN
        INSERT INTO memories_fts(rowid, name, description, tags, verify_symbols, body)
        VALUES (new.id, new.name, new.description, new.tags, new.verify_symbols, new.body);
    END;

    CREATE TRIGGER memories_ad AFTER DELETE ON memories BEGIN
        INSERT INTO memories_fts(
            memories_fts, rowid, name, description, tags, verify_symbols, body
        ) VALUES (
            'delete', old.id, old.name, old.description, old.tags, old.verify_symbols, old.body
        );
    END;

    CREATE TRIGGER memories_au AFTER UPDATE ON memories BEGIN
        INSERT INTO memories_fts(
            memories_fts, rowid, name, description, tags, verify_symbols, body
        ) VALUES (
            'delete', old.id, old.name, old.description, old.tags, old.verify_symbols, old.body
        );
        INSERT INTO memories_fts(rowid, name, description, tags, verify_symbols, body)
        VALUES (new.id, new.name, new.description, new.tags, new.verify_symbols, new.body);
    END;
    "
};

const UPSERT_ROW_SQL: &str = indoc! {"
    INSERT INTO memories (
        memory_id, scope, slug, name, description, kind, status,
        tags, tags_json, verify_symbols, body,
        created_at, updated_at, updated_at_ms, expires, expires_ms,
        file_mtime_ns, file_size, content_sha256
    ) VALUES (
        ?1, ?2, ?3, ?4, ?5, ?6, ?7,
        ?8, ?9, ?10, ?11,
        ?12, ?13, ?14, ?15, ?16,
        ?17, ?18, ?19
    )
    ON CONFLICT(scope, slug) DO UPDATE SET
        memory_id = excluded.memory_id,
        name = excluded.name,
        description = excluded.description,
        kind = excluded.kind,
        status = excluded.status,
        tags = excluded.tags,
        tags_json = excluded.tags_json,
        verify_symbols = excluded.verify_symbols,
        body = excluded.body,
        created_at = excluded.created_at,
        updated_at = excluded.updated_at,
        updated_at_ms = excluded.updated_at_ms,
        expires = excluded.expires,
        expires_ms = excluded.expires_ms,
        file_mtime_ns = excluded.file_mtime_ns,
        file_size = excluded.file_size,
        content_sha256 = excluded.content_sha256"
};

const UPDATE_FILE_META_SQL: &str = indoc! {"
    UPDATE memories
    SET file_mtime_ns = ?1, file_size = ?2
    WHERE scope = ?3 AND slug = ?4"
};

const SEARCH_FTS_SELECT_SQL: &str = indoc! {"
    SELECT m.memory_id, m.slug, m.scope, m.kind, m.status, m.name, m.description,
           m.tags_json, m.updated_at, m.expires,
           -bm25(memories_fts, 10.0, 8.0, 5.0, 4.0, 1.0) AS score,
           snippet(memories_fts, -1, '[', ']', '...', 16) AS snippet
    FROM memories_fts
    JOIN memories m ON m.id = memories_fts.rowid
    WHERE memories_fts MATCH ?"
};

const SEARCH_BROWSE_SELECT_SQL: &str = indoc! {"
    SELECT m.memory_id, m.slug, m.scope, m.kind, m.status, m.name, m.description,
           m.tags_json, m.updated_at, m.expires,
           0.0 AS score, NULL AS snippet
    FROM memories m
    WHERE 1 = 1"
};

/// Filter and ranking options for [`MemoryIndex::search`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub text: String,
    pub scopes: Vec<MemoryScope>,
    pub kinds: Vec<MemoryKind>,
    pub tags: Vec<String>,
    pub include_stale: bool,
    pub include_superseded: bool,
    pub include_expired: bool,
    pub limit: Option<usize>,
    pub now: Option<Timestamp>,
}

/// Ranked search result returned by [`MemoryIndex::search`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SearchHit {
    pub id: String,
    pub slug: String,
    pub scope: MemoryScope,
    pub kind: MemoryKind,
    pub status: MemoryStatus,
    pub name: String,
    pub description: String,
    pub tags: Vec<String>,
    pub updated_at: Timestamp,
    pub expires: Option<Timestamp>,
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
        if let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }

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
        apply_pragmas(&conn)?;
        ensure_schema(&mut conn)?;
        Ok(Self { conn })
    }

    /// Incrementally synchronizes the index with Markdown files under `paths`.
    ///
    /// Uses `(mtime_ns, file_size)` as a fast path and verifies changed files with SHA-256.
    /// Corrupt Markdown files emit warnings and are excluded from the index, removing any
    /// previously indexed row for that file.
    pub fn sync(&mut self, paths: &StorePaths) -> Result<SyncReport> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let report = sync_in_tx(&tx, paths)?;
        tx.commit()?;
        Ok(report)
    }

    /// Drops and recreates the SQLite schema, then repopulates it from `paths` atomically.
    pub fn rebuild(&mut self, paths: &StorePaths) -> Result<SyncReport> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        recreate_schema_in_tx(&tx)?;
        let report = sync_in_tx(&tx, paths)?;
        tx.commit()?;
        Ok(report)
    }

    /// Searches the index with BM25 weighting (`name` > `description` > `tags` > `verify_symbols`
    /// > `body`) and read-time expiration filtering.
    pub fn search(&self, query: &SearchQuery) -> Result<Vec<SearchHit>> {
        let limit = query.limit.unwrap_or(DEFAULT_SEARCH_LIMIT);
        if limit == 0 {
            return Ok(Vec::new());
        }

        let now = query.now.unwrap_or_else(Timestamp::now);
        let (sql, values) = build_search_sql(query, now.as_millisecond(), limit);

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params_from_iter(values), read_raw_hit)?;

        let mut hits = Vec::new();
        for row in rows {
            let raw = row?;
            let Some(hit) = decode_search_hit(raw, &query.tags, query.include_expired, now)? else {
                continue;
            };
            hits.push(hit);
            if hits.len() >= limit {
                break;
            }
        }

        Ok(hits)
    }
}

fn open_and_init_file(path: &Path) -> Result<Connection> {
    let mut conn = Connection::open(path)?;
    apply_pragmas(&conn)?;
    let check: String = conn.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    if check != "ok" {
        return Err(Error::Sqlite(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
            Some(check),
        )));
    }
    ensure_schema(&mut conn)?;
    Ok(conn)
}

fn apply_pragmas(conn: &Connection) -> Result<()> {
    conn.execute_batch(PRAGMAS_SQL)?;
    Ok(())
}

fn ensure_schema(conn: &mut Connection) -> Result<()> {
    let version: i32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version != SCHEMA_VERSION {
        recreate_schema(conn)?;
    }
    Ok(())
}

fn recreate_schema(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    recreate_schema_in_tx(&tx)?;
    tx.commit()?;
    Ok(())
}

fn recreate_schema_in_tx(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(DROP_SCHEMA_SQL)?;
    tx.execute_batch(SCHEMA_SQL)?;
    tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
    Ok(())
}

fn sync_in_tx(tx: &Transaction<'_>, paths: &StorePaths) -> Result<SyncReport> {
    let existing = load_existing_rows(tx)?;
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut report = SyncReport::default();

    for scope in [MemoryScope::Project, MemoryScope::User] {
        let dir = paths.memories_dir(scope);
        for entry in list_markdown_files(&dir)? {
            let key = (scope.as_str().to_owned(), entry.slug.clone());
            let file_mtime = mtime_ns(&entry.metadata)?;
            let file_size = i64::try_from(entry.metadata.len()).unwrap_or(i64::MAX);

            if let Some(prev) = existing.get(&key)
                && prev.mtime_ns == file_mtime
                && prev.file_size == file_size
            {
                seen.insert(key);
                report.unchanged += 1;
                continue;
            }

            let bytes = match fs::read(&entry.path) {
                Ok(bytes) => bytes,
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err.into()),
            };
            let sha = sha256_hex(&bytes);

            if let Some(prev) = existing.get(&key)
                && prev.content_sha256 == sha
            {
                tx.execute(
                    UPDATE_FILE_META_SQL,
                    params![file_mtime, file_size, &key.0, &key.1],
                )?;
                seen.insert(key);
                report.unchanged += 1;
                continue;
            }

            let raw = match String::from_utf8(bytes) {
                Ok(text) => text,
                Err(err) => {
                    let path_display = entry.path.display();
                    report
                        .warnings
                        .push(format!("{path_display}: invalid UTF-8: {err}"));
                    continue;
                }
            };

            let memory = match parse_memory(&entry.slug, &raw) {
                Ok(parsed) => parsed,
                Err(err) => {
                    let path_display = entry.path.display();
                    report.warnings.push(format!("{path_display}: {err}"));
                    continue;
                }
            };

            upsert_row(tx, scope, &memory, file_mtime, file_size, &sha)?;
            seen.insert(key.clone());
            if existing.contains_key(&key) {
                report.updated += 1;
            } else {
                report.added += 1;
            }
        }
    }

    for (scope_str, slug) in existing.keys() {
        if !seen.contains(&(scope_str.clone(), slug.clone())) {
            tx.execute(
                "DELETE FROM memories WHERE scope = ?1 AND slug = ?2",
                params![scope_str, slug],
            )?;
            report.removed += 1;
        }
    }

    Ok(report)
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
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        _ = fs::remove_file(PathBuf::from(sidecar));
    }
}

struct ExistingRow {
    mtime_ns: i64,
    file_size: i64,
    content_sha256: String,
}

fn load_existing_rows(conn: &Connection) -> Result<HashMap<(String, String), ExistingRow>> {
    let mut stmt =
        conn.prepare("SELECT scope, slug, file_mtime_ns, file_size, content_sha256 FROM memories")?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            ExistingRow {
                mtime_ns: row.get(2)?,
                file_size: row.get(3)?,
                content_sha256: row.get(4)?,
            },
        ))
    })?;

    let mut map = HashMap::new();
    for row in rows {
        let (scope, slug, info) = row?;
        map.insert((scope, slug), info);
    }
    Ok(map)
}

fn upsert_row(
    conn: &Connection,
    scope: MemoryScope,
    memory: &Memory,
    file_mtime_ns: i64,
    file_size: i64,
    content_sha256: &str,
) -> Result<()> {
    let fm = &memory.frontmatter;
    let tags_text = fm.tags.join(" ");
    let tags_json = serde_json::to_string(&fm.tags)?;
    let verify_symbols = fm.verify_symbols.join(" ");
    let created_at = fm.created_at.to_string();
    let updated_at = fm.updated_at.to_string();
    let updated_at_ms = fm.updated_at.as_millisecond();
    let expires = fm.expires.map(|ts| ts.to_string());
    let expires_ms = fm.expires.map(Timestamp::as_millisecond);

    conn.execute(
        UPSERT_ROW_SQL,
        params![
            fm.id,
            scope.as_str(),
            memory.slug,
            fm.name,
            fm.description,
            fm.kind.as_str(),
            fm.status.as_str(),
            tags_text,
            tags_json,
            verify_symbols,
            memory.body,
            created_at,
            updated_at,
            updated_at_ms,
            expires,
            expires_ms,
            file_mtime_ns,
            file_size,
            content_sha256,
        ],
    )?;
    Ok(())
}

fn build_search_sql(query: &SearchQuery, now_ms: i64, limit: usize) -> (String, Vec<Value>) {
    let fts_query = sanitize_fts5_query(&query.text);
    let has_text = !fts_query.is_empty();

    let mut sql = String::new();
    let mut values: Vec<Value> = Vec::new();

    if has_text {
        sql.push_str(SEARCH_FTS_SELECT_SQL);
        values.push(Value::Text(fts_query));
    } else {
        sql.push_str(SEARCH_BROWSE_SELECT_SQL);
    }

    let mut statuses = vec![MemoryStatus::Active.as_str()];
    if query.include_stale {
        statuses.push(MemoryStatus::Stale.as_str());
    }
    if query.include_superseded {
        statuses.push(MemoryStatus::Superseded.as_str());
    }
    if query.include_expired {
        statuses.push(MemoryStatus::Expired.as_str());
    }
    append_in_clause(&mut sql, &mut values, "m.status", &statuses);

    if !query.include_expired {
        sql.push_str(" AND (m.status != 'active' OR m.expires_ms IS NULL OR m.expires_ms >= ?)");
        values.push(Value::Integer(now_ms));
    }

    if !query.scopes.is_empty() {
        let scopes: Vec<&str> = query.scopes.iter().map(|s| s.as_str()).collect();
        append_in_clause(&mut sql, &mut values, "m.scope", &scopes);
    }

    if !query.kinds.is_empty() {
        let kinds: Vec<&str> = query.kinds.iter().map(|k| k.as_str()).collect();
        append_in_clause(&mut sql, &mut values, "m.kind", &kinds);
    }

    if has_text {
        sql.push_str(" ORDER BY score DESC, m.updated_at_ms DESC, m.slug ASC");
    } else {
        sql.push_str(" ORDER BY m.updated_at_ms DESC, m.slug ASC");
    }

    if query.tags.is_empty() && query.include_expired {
        sql.push_str(" LIMIT ?");
        values.push(Value::Integer(i64::try_from(limit).unwrap_or(i64::MAX)));
    }

    (sql, values)
}

fn sanitize_fts5_query(raw: &str) -> String {
    raw.split_whitespace()
        .map(|token| {
            let escaped = token.replace('"', "\"\"");
            format!("\"{escaped}\"")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn append_in_clause(sql: &mut String, values: &mut Vec<Value>, column: &str, items: &[&str]) {
    sql.push_str(" AND ");
    sql.push_str(column);
    sql.push_str(" IN (");
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            sql.push_str(", ");
        }
        sql.push('?');
        values.push(Value::Text((*item).to_owned()));
    }
    sql.push(')');
}

struct RawHit {
    id: String,
    slug: String,
    scope: String,
    kind: String,
    status: String,
    name: String,
    description: String,
    tags_json: String,
    updated_at: String,
    expires: Option<String>,
    rank_score: f64,
    snippet: Option<String>,
}

fn read_raw_hit(row: &Row<'_>) -> rusqlite::Result<RawHit> {
    Ok(RawHit {
        id: row.get(0)?,
        slug: row.get(1)?,
        scope: row.get(2)?,
        kind: row.get(3)?,
        status: row.get(4)?,
        name: row.get(5)?,
        description: row.get(6)?,
        tags_json: row.get(7)?,
        updated_at: row.get(8)?,
        expires: row.get(9)?,
        rank_score: row.get(10)?,
        snippet: row.get(11)?,
    })
}

fn decode_search_hit(
    raw: RawHit,
    required_tags: &[String],
    include_expired: bool,
    now: Timestamp,
) -> Result<Option<SearchHit>> {
    let tags: Vec<String> = serde_json::from_str(&raw.tags_json)?;
    if !required_tags
        .iter()
        .all(|required| tags.iter().any(|tag| tag == required))
    {
        return Ok(None);
    }

    let scope: MemoryScope = raw.scope.parse()?;
    let kind: MemoryKind = raw.kind.parse()?;
    let mut status: MemoryStatus = raw.status.parse()?;
    let updated_at = parse_timestamp(&raw.updated_at)?;
    let expires = raw.expires.as_deref().map(parse_timestamp).transpose()?;

    if status == MemoryStatus::Active && expires.is_some_and(|exp| now >= exp) {
        if !include_expired {
            return Ok(None);
        }
        status = MemoryStatus::Expired;
    }

    Ok(Some(SearchHit {
        id: raw.id,
        slug: raw.slug,
        scope,
        kind,
        status,
        name: raw.name,
        description: raw.description,
        tags,
        updated_at,
        expires,
        score: raw.rank_score,
        snippet: raw.snippet,
    }))
}

fn parse_timestamp(raw: &str) -> Result<Timestamp> {
    raw.parse()
        .map_err(|err| Error::InvalidFrontmatter(format!("invalid timestamp `{raw}`: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MemoryPatch, NewMemory};
    use crate::store::Store;
    use crate::test_support::test_store;

    fn seed_memory(
        store: &Store,
        slug: &str,
        name: &str,
        description: &str,
        body: &str,
        ttl: Option<&str>,
    ) {
        store
            .create(NewMemory {
                slug: Some(slug.to_owned()),
                name: name.to_owned(),
                description: description.to_owned(),
                kind: MemoryKind::Semantic,
                scope: MemoryScope::Project,
                body: body.to_owned(),
                ttl: ttl.map(str::to_owned),
                tags: vec!["rust".to_owned()],
                sources: Vec::new(),
                verify_paths: Vec::new(),
                verify_symbols: Vec::new(),
                verified_commit: None,
            })
            .unwrap();
    }

    #[test]
    fn open_auto_rebuilds_on_schema_mismatch_and_corrupt_sqlite_file() {
        let (_temp, store) = test_store();
        seed_memory(
            &store,
            "durable",
            "Durable Entry",
            "Survives cache rebuild",
            "Markdown is the source of truth.\n",
            None,
        );

        let db_path = &store.paths().cache_db;
        fs::create_dir_all(db_path.parent().unwrap()).unwrap();
        fs::write(db_path, b"not a valid sqlite database").unwrap();

        let mut recovered = MemoryIndex::open(db_path).unwrap();
        let report = recovered.sync(store.paths()).unwrap();
        assert_eq!(report.added, 1);

        recovered
            .conn
            .execute_batch("PRAGMA user_version = 99;")
            .unwrap();
        drop(recovered);

        let mut migrated = MemoryIndex::open(db_path).unwrap();
        let report = migrated.sync(store.paths()).unwrap();
        assert_eq!(report.added, 1);
    }

    #[test]
    fn sync_tracks_add_unchanged_mtime_refresh_update_delete_and_corrupt_warning() {
        let (_temp, store) = test_store();
        seed_memory(
            &store,
            "alpha",
            "Alpha Note",
            "Initial description",
            "Alpha body\n",
            None,
        );
        let corrupt_path = store
            .paths()
            .memory_file(MemoryScope::Project, "broken-note");
        fs::write(
            &corrupt_path,
            indoc! {"
                ---
                not: valid: frontmatter
                ---
                "
            },
        )
        .unwrap();

        let mut index = MemoryIndex::open(&store.paths().cache_db).unwrap();
        let first = index.sync(store.paths()).unwrap();

        assert_eq!(first.added, 1);
        assert_eq!(first.updated, 0);
        assert_eq!(first.removed, 0);
        assert_eq!(first.warnings.len(), 1);
        assert!(first.warnings[0].contains("broken-note.md"));

        let second = index.sync(store.paths()).unwrap();
        assert_eq!(second.added, 0);
        assert_eq!(second.unchanged, 1);

        index
            .conn
            .execute(
                "UPDATE memories SET file_mtime_ns = 0 WHERE scope = 'project' AND slug = 'alpha'",
                [],
            )
            .unwrap();
        let refreshed = index.sync(store.paths()).unwrap();
        assert_eq!(refreshed.unchanged, 1);
        assert_eq!(refreshed.updated, 0);

        store
            .update(
                MemoryScope::Project,
                "alpha",
                MemoryPatch {
                    body: Some("Updated body content\n".to_owned()),
                    ..MemoryPatch::default()
                },
            )
            .unwrap();
        let third = index.sync(store.paths()).unwrap();
        assert_eq!(third.updated, 1);

        store.delete(MemoryScope::Project, "alpha").unwrap();
        let fourth = index.sync(store.paths()).unwrap();
        assert_eq!(fourth.removed, 1);
    }

    #[test]
    fn sync_removes_previously_indexed_row_when_file_becomes_corrupt() {
        let (_temp, store) = test_store();
        seed_memory(
            &store,
            "fragile",
            "Fragile Note",
            "Will be corrupted",
            "Searchable content\n",
            None,
        );

        let mut index = MemoryIndex::open_in_memory().unwrap();
        let initial = index.sync(store.paths()).unwrap();
        assert_eq!(initial.added, 1);

        let path = store.paths().memory_file(MemoryScope::Project, "fragile");
        fs::write(&path, "---\nnot: valid: yaml\n---\n").unwrap();

        let report = index.sync(store.paths()).unwrap();
        let hits = index
            .search(&SearchQuery {
                text: "Fragile".to_owned(),
                ..SearchQuery::default()
            })
            .unwrap();

        assert_eq!(report.removed, 1);
        assert_eq!(report.warnings.len(), 1);
        assert_eq!(hits, Vec::new());
    }

    #[test]
    fn rebuild_repopulates_index_from_markdown_files() {
        let (_temp, store) = test_store();
        seed_memory(
            &store,
            "rebuilt",
            "Rebuilt Entry",
            "Restored after drop",
            "Rebuilt body text.\n",
            None,
        );

        let mut index = MemoryIndex::open_in_memory().unwrap();
        index.sync(store.paths()).unwrap();

        let report = index.rebuild(store.paths()).unwrap();
        let hits = index
            .search(&SearchQuery {
                text: "Rebuilt".to_owned(),
                ..SearchQuery::default()
            })
            .unwrap();

        assert_eq!(report.added, 1);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].slug, "rebuilt");
    }

    #[test]
    fn search_weights_name_above_body_and_handles_fts5_special_chars() {
        let (_temp, store) = test_store();
        seed_memory(
            &store,
            "body-match",
            "General Notes",
            "Unrelated summary",
            "This body mentions wal_checkpoint once.\n",
            None,
        );
        seed_memory(
            &store,
            "name-match",
            "wal_checkpoint tuning",
            "SQLite checkpoint settings",
            "Keep WAL small.\n",
            None,
        );

        let mut index = MemoryIndex::open_in_memory().unwrap();
        index.sync(store.paths()).unwrap();

        let hits = index
            .search(&SearchQuery {
                text: "wal_checkpoint".to_owned(),
                ..SearchQuery::default()
            })
            .unwrap();

        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].slug, "name-match");
        assert!(hits[0].score > hits[1].score);
        assert!(hits[0].score > 0.0);

        let special = index.search(&SearchQuery {
            text: r#"OR "unclosed (parens) -negation :col*"#.to_owned(),
            ..SearchQuery::default()
        });
        assert!(special.is_ok());
    }

    #[test]
    fn search_applies_read_time_expiration_and_opt_in_status_filters() {
        let (_temp, store) = test_store();
        seed_memory(
            &store,
            "short-lived",
            "Short Lived Cache",
            "Expires in one hour",
            "Ephemeral token info.\n",
            Some("1h"),
        );
        seed_memory(
            &store,
            "stale-note",
            "Stale Cache",
            "Marked stale",
            "Old cache details.\n",
            None,
        );
        store
            .invalidate(MemoryScope::Project, "stale-note", MemoryStatus::Stale)
            .unwrap();

        let mut index = MemoryIndex::open_in_memory().unwrap();
        index.sync(store.paths()).unwrap();

        let future = Timestamp::now()
            .checked_add(jiff::SignedDuration::from_secs(7_200))
            .unwrap();

        let default_hits = index
            .search(&SearchQuery {
                text: "Cache".to_owned(),
                now: Some(future),
                ..SearchQuery::default()
            })
            .unwrap();
        assert_eq!(default_hits, Vec::new());

        let all_hits = index
            .search(&SearchQuery {
                text: "Cache".to_owned(),
                include_stale: true,
                include_expired: true,
                now: Some(future),
                ..SearchQuery::default()
            })
            .unwrap();
        assert_eq!(all_hits.len(), 2);
        let expired_hit = all_hits
            .iter()
            .find(|hit| hit.slug == "short-lived")
            .unwrap();
        assert_eq!(expired_hit.status, MemoryStatus::Expired);

        let short_lived = store.get(MemoryScope::Project, "short-lived").unwrap();
        let expires = short_lived.frontmatter.expires.unwrap();
        let sub_ms_before = expires
            .checked_sub(jiff::SignedDuration::from_nanos(500))
            .unwrap();

        let sub_ms_active = index
            .search(&SearchQuery {
                text: "Cache".to_owned(),
                now: Some(sub_ms_before),
                ..SearchQuery::default()
            })
            .unwrap();
        assert_eq!(sub_ms_active.len(), 1);
        assert_eq!(sub_ms_active[0].slug, "short-lived");

        let at_expiry = index
            .search(&SearchQuery {
                text: "Cache".to_owned(),
                now: Some(expires),
                ..SearchQuery::default()
            })
            .unwrap();
        assert_eq!(at_expiry, Vec::new());
    }

    #[test]
    fn search_limit_does_not_under_return_when_same_ms_expired_row_ranks_first() {
        let (_temp, store) = test_store();
        seed_memory(
            &store,
            "z-active",
            "Active Entry",
            "Still valid",
            "Active body.\n",
            None,
        );
        seed_memory(
            &store,
            "a-expiring",
            "Expiring Entry",
            "Expires at exact timestamp",
            "Expiring body.\n",
            Some("1h"),
        );

        let mut index = MemoryIndex::open_in_memory().unwrap();
        index.sync(store.paths()).unwrap();

        let expiring = store.get(MemoryScope::Project, "a-expiring").unwrap();
        let expires = expiring.frontmatter.expires.unwrap();

        let hits = index
            .search(&SearchQuery {
                limit: Some(1),
                now: Some(expires),
                ..SearchQuery::default()
            })
            .unwrap();

        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].slug, "z-active");
    }

    #[test]
    fn search_filters_by_scope_kind_tags_browse_mode_and_zero_limit() {
        let (_temp, store) = test_store();
        store
            .create(NewMemory {
                slug: Some("proj-feedback".to_owned()),
                name: "Project Feedback".to_owned(),
                description: "Prefer small PRs".to_owned(),
                kind: MemoryKind::Feedback,
                scope: MemoryScope::Project,
                body: "Keep changes focused.\n".to_owned(),
                ttl: None,
                tags: vec!["workflow".to_owned(), "git".to_owned()],
                sources: Vec::new(),
                verify_paths: Vec::new(),
                verify_symbols: Vec::new(),
                verified_commit: None,
            })
            .unwrap();
        store
            .create(NewMemory {
                slug: Some("user-ref".to_owned()),
                name: "User Reference".to_owned(),
                description: "CLI docs".to_owned(),
                kind: MemoryKind::Reference,
                scope: MemoryScope::User,
                body: "Reference manual.\n".to_owned(),
                ttl: None,
                tags: vec!["docs".to_owned()],
                sources: Vec::new(),
                verify_paths: Vec::new(),
                verify_symbols: Vec::new(),
                verified_commit: None,
            })
            .unwrap();

        let mut index = MemoryIndex::open_in_memory().unwrap();
        index.sync(store.paths()).unwrap();

        let filtered = index
            .search(&SearchQuery {
                scopes: vec![MemoryScope::Project],
                kinds: vec![MemoryKind::Feedback],
                tags: vec!["workflow".to_owned(), "git".to_owned()],
                ..SearchQuery::default()
            })
            .unwrap();
        let zero_limit = index
            .search(&SearchQuery {
                limit: Some(0),
                ..SearchQuery::default()
            })
            .unwrap();

        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].slug, "proj-feedback");
        assert_eq!(zero_limit, Vec::new());
    }

    #[test]
    fn search_keeps_stale_and_superseded_with_past_expiry_when_expired_excluded() {
        let (_temp, store) = test_store();
        seed_memory(
            &store,
            "active-expired",
            "Active Token",
            "Active with past ttl",
            "Shared token keyword.\n",
            Some("1h"),
        );
        seed_memory(
            &store,
            "stale-with-past-ttl",
            "Stale Token",
            "Stale with past ttl",
            "Shared token keyword.\n",
            Some("1h"),
        );
        store
            .invalidate(
                MemoryScope::Project,
                "stale-with-past-ttl",
                MemoryStatus::Stale,
            )
            .unwrap();
        seed_memory(
            &store,
            "superseded-with-past-ttl",
            "Superseded Token",
            "Superseded with past ttl",
            "Shared token keyword.\n",
            Some("1h"),
        );
        store
            .supersede(
                MemoryScope::Project,
                "superseded-with-past-ttl",
                NewMemory {
                    slug: Some("replacement-token".to_owned()),
                    name: "Replacement Token".to_owned(),
                    description: "Durable replacement".to_owned(),
                    kind: MemoryKind::Semantic,
                    scope: MemoryScope::Project,
                    body: "Shared token keyword.\n".to_owned(),
                    ttl: None,
                    tags: vec!["rust".to_owned()],
                    sources: Vec::new(),
                    verify_paths: Vec::new(),
                    verify_symbols: Vec::new(),
                    verified_commit: None,
                },
            )
            .unwrap();

        let mut index = MemoryIndex::open_in_memory().unwrap();
        index.sync(store.paths()).unwrap();

        let future = Timestamp::now()
            .checked_add(jiff::SignedDuration::from_secs(7_200))
            .unwrap();

        let stale_hits = index
            .search(&SearchQuery {
                text: "token".to_owned(),
                include_stale: true,
                include_superseded: false,
                include_expired: false,
                now: Some(future),
                ..SearchQuery::default()
            })
            .unwrap();
        let stale_slugs: Vec<&str> = stale_hits.iter().map(|h| h.slug.as_str()).collect();
        assert!(stale_slugs.contains(&"stale-with-past-ttl"));
        assert!(stale_slugs.contains(&"replacement-token"));
        assert!(!stale_slugs.contains(&"active-expired"));
        assert!(!stale_slugs.contains(&"superseded-with-past-ttl"));

        let superseded_hits = index
            .search(&SearchQuery {
                text: "token".to_owned(),
                include_stale: false,
                include_superseded: true,
                include_expired: false,
                now: Some(future),
                ..SearchQuery::default()
            })
            .unwrap();
        let superseded_slugs: Vec<&str> = superseded_hits.iter().map(|h| h.slug.as_str()).collect();
        assert!(superseded_slugs.contains(&"superseded-with-past-ttl"));
        assert!(superseded_slugs.contains(&"replacement-token"));
        assert!(!superseded_slugs.contains(&"active-expired"));
        assert!(!superseded_slugs.contains(&"stale-with-past-ttl"));
    }

    #[test]
    fn rebuild_atomically_replaces_rows_on_wal_database() {
        let (_temp, store) = test_store();
        seed_memory(
            &store,
            "first-entry",
            "First Entry",
            "Initial seeded entry",
            "Alpha body.\n",
            None,
        );

        let db_path = &store.paths().cache_db;
        let mut writer = MemoryIndex::open(db_path).unwrap();
        writer.sync(store.paths()).unwrap();

        let reader = MemoryIndex::open(db_path).unwrap();
        assert_eq!(reader.search(&SearchQuery::default()).unwrap().len(), 1);

        store.delete(MemoryScope::Project, "first-entry").unwrap();
        seed_memory(
            &store,
            "second-entry",
            "Second Entry",
            "Replacement entry",
            "Beta body.\n",
            None,
        );

        let report = writer.rebuild(store.paths()).unwrap();
        assert_eq!(report.added, 1);
        assert_eq!(report.removed, 0);

        let hits = reader.search(&SearchQuery::default()).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].slug, "second-entry");
    }

    #[test]
    fn search_snippet_matches_across_name_description_and_body_columns() {
        let (_temp, store) = test_store();
        seed_memory(
            &store,
            "name-only",
            "Quasar Title",
            "Plain summary",
            "Plain body text.\n",
            None,
        );
        seed_memory(
            &store,
            "desc-only",
            "Plain Title",
            "Nebula summary",
            "Plain body text.\n",
            None,
        );
        seed_memory(
            &store,
            "body-only",
            "Plain Title",
            "Plain summary",
            "Pulsar details in body.\n",
            None,
        );

        let mut index = MemoryIndex::open_in_memory().unwrap();
        index.sync(store.paths()).unwrap();

        for (query_text, expected_slug, expected_highlight) in [
            ("Quasar", "name-only", "[Quasar]"),
            ("Nebula", "desc-only", "[Nebula]"),
            ("Pulsar", "body-only", "[Pulsar]"),
        ] {
            let hits = index
                .search(&SearchQuery {
                    text: query_text.to_owned(),
                    ..SearchQuery::default()
                })
                .unwrap();

            assert_eq!(hits.len(), 1, "expected one hit for `{query_text}`");
            assert_eq!(hits[0].slug, expected_slug);
            assert!(
                hits[0]
                    .snippet
                    .as_deref()
                    .is_some_and(|snippet| snippet.contains(expected_highlight)),
                "expected snippet for `{query_text}` to contain `{expected_highlight}`, got {:?}",
                hits[0].snippet
            );
        }
    }

    #[test]
    fn search_tag_filter_requires_all_tags_across_multiple_memories() {
        let (_temp, store) = test_store();
        for (slug, tags) in [
            ("only-rust", vec!["rust"]),
            ("only-sqlite", vec!["sqlite"]),
            ("rust-sqlite", vec!["rust", "sqlite"]),
            ("rust-sqlite-fts", vec!["rust", "sqlite", "fts5"]),
        ] {
            store
                .create(NewMemory {
                    slug: Some(slug.to_owned()),
                    name: format!("Note {slug}"),
                    description: "Tag filtering test".to_owned(),
                    kind: MemoryKind::Semantic,
                    scope: MemoryScope::Project,
                    body: "Body.\n".to_owned(),
                    ttl: None,
                    tags: tags.into_iter().map(str::to_owned).collect(),
                    sources: Vec::new(),
                    verify_paths: Vec::new(),
                    verify_symbols: Vec::new(),
                    verified_commit: None,
                })
                .unwrap();
        }

        let mut index = MemoryIndex::open_in_memory().unwrap();
        index.sync(store.paths()).unwrap();

        let both = index
            .search(&SearchQuery {
                tags: vec!["rust".to_owned(), "sqlite".to_owned()],
                ..SearchQuery::default()
            })
            .unwrap();
        let both_slugs: HashSet<&str> = both.iter().map(|h| h.slug.as_str()).collect();
        assert_eq!(
            both_slugs,
            HashSet::from(["rust-sqlite", "rust-sqlite-fts"])
        );

        let limited = index
            .search(&SearchQuery {
                tags: vec!["rust".to_owned(), "sqlite".to_owned()],
                limit: Some(1),
                ..SearchQuery::default()
            })
            .unwrap();
        assert_eq!(limited.len(), 1);
        assert!(both_slugs.contains(limited[0].slug.as_str()));
    }
}
