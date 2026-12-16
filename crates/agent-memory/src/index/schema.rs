//! SQLite schema, pragmas, and DML statements for the derived search index.

use indoc::indoc;
use rusqlite::{Connection, Transaction, TransactionBehavior};

use crate::error::Result;

pub(super) const SCHEMA_VERSION: i32 = 3;

const PRAGMAS_SQL: &str = indoc! {"
    PRAGMA busy_timeout = 5000;
    PRAGMA journal_mode = WAL;
    PRAGMA synchronous = NORMAL;
    PRAGMA foreign_keys = ON;
"};

const DROP_SCHEMA_SQL: &str = indoc! {"
    DROP TRIGGER IF EXISTS memories_ai;
    DROP TRIGGER IF EXISTS memories_ad;
    DROP TRIGGER IF EXISTS memories_au;
    DROP TABLE IF EXISTS memories_fts;
    DROP TABLE IF EXISTS memories;
"};

const SCHEMA_SQL: &str = indoc! {"
    CREATE TABLE memories (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        scope TEXT NOT NULL,
        slug TEXT NOT NULL,
        name TEXT NOT NULL,
        description TEXT NOT NULL,
        kind TEXT NOT NULL,
        tags_json TEXT NOT NULL,
        body TEXT NOT NULL,
        updated_at TEXT NOT NULL,
        updated_at_ms INTEGER NOT NULL,
        file_mtime_ns INTEGER NOT NULL,
        file_size INTEGER NOT NULL,
        content_sha256 TEXT NOT NULL,
        UNIQUE(scope, slug)
    );

    CREATE VIRTUAL TABLE memories_fts USING fts5(
        name,
        description,
        tags,
        body,
        tokenize='unicode61'
    );
"};

pub(super) const UPSERT_ROW_SQL: &str = indoc! {"
    INSERT INTO memories (
        scope, slug, name, description, kind,
        tags_json, body,
        updated_at, updated_at_ms,
        file_mtime_ns, file_size, content_sha256
    ) VALUES (
        ?1, ?2, ?3, ?4, ?5,
        ?6, ?7,
        ?8, ?9,
        ?10, ?11, ?12
    )
    ON CONFLICT(scope, slug) DO UPDATE SET
        name = excluded.name,
        description = excluded.description,
        kind = excluded.kind,
        tags_json = excluded.tags_json,
        body = excluded.body,
        updated_at = excluded.updated_at,
        updated_at_ms = excluded.updated_at_ms,
        file_mtime_ns = excluded.file_mtime_ns,
        file_size = excluded.file_size,
        content_sha256 = excluded.content_sha256
    RETURNING id
"};

pub(super) const DELETE_FTS_ROW_SQL: &str = "DELETE FROM memories_fts WHERE rowid = ?1";

pub(super) const INSERT_FTS_ROW_SQL: &str = indoc! {"
    INSERT INTO memories_fts(rowid, name, description, tags, body)
    VALUES (?1, ?2, ?3, ?4, ?5)
"};

pub(super) const UPDATE_FILE_META_SQL: &str = indoc! {"
    UPDATE memories
    SET file_mtime_ns = ?1, file_size = ?2
    WHERE scope = ?3 AND slug = ?4
"};

pub(super) fn apply_pragmas(conn: &Connection) -> Result<()> {
    conn.execute_batch(PRAGMAS_SQL)?;
    Ok(())
}

pub(super) fn ensure_schema(conn: &mut Connection) -> Result<()> {
    if read_user_version(conn)? != SCHEMA_VERSION {
        recreate_schema(conn)?;
    }
    Ok(())
}

pub(super) fn recreate_schema(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if read_user_version(&tx)? == SCHEMA_VERSION {
        return Ok(());
    }
    recreate_schema_in_tx(&tx)?;
    tx.commit()?;
    Ok(())
}

fn read_user_version(conn: &Connection) -> Result<i32> {
    Ok(conn.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

pub(super) fn recreate_schema_in_tx(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(DROP_SCHEMA_SQL)?;
    tx.execute_batch(SCHEMA_SQL)?;
    tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
    Ok(())
}
