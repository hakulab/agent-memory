//! SQLite schema, pragmas, and DML statements for the derived search index.

use indoc::indoc;
use rusqlite::{Connection, Transaction, TransactionBehavior};

use crate::error::Result;

pub(super) const SCHEMA_VERSION: i32 = 2;

pub(super) const PRAGMAS_SQL: &str = indoc! {"
    PRAGMA journal_mode = WAL;
    PRAGMA synchronous = NORMAL;
    PRAGMA busy_timeout = 5000;
"};

pub(super) const DROP_SCHEMA_SQL: &str = indoc! {"
    DROP TRIGGER IF EXISTS memories_ai;
    DROP TRIGGER IF EXISTS memories_ad;
    DROP TRIGGER IF EXISTS memories_au;
    DROP TABLE IF EXISTS memories_fts;
    DROP TABLE IF EXISTS memories;
"};

pub(super) const SCHEMA_SQL: &str = indoc! {"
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
        tokenize='trigram'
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
"};

pub(super) const UPSERT_ROW_SQL: &str = indoc! {"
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

pub(super) const UPDATE_FILE_META_SQL: &str = indoc! {"
    UPDATE memories
    SET file_mtime_ns = ?1, file_size = ?2
    WHERE scope = ?3 AND slug = ?4"
};

pub(super) fn apply_pragmas(conn: &Connection) -> Result<()> {
    conn.execute_batch(PRAGMAS_SQL)?;
    Ok(())
}

pub(super) fn ensure_schema(conn: &mut Connection) -> Result<()> {
    let version: i32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version != SCHEMA_VERSION {
        recreate_schema(conn)?;
    }
    Ok(())
}

pub(super) fn recreate_schema(conn: &mut Connection) -> Result<()> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    recreate_schema_in_tx(&tx)?;
    tx.commit()?;
    Ok(())
}

pub(super) fn recreate_schema_in_tx(tx: &Transaction<'_>) -> Result<()> {
    tx.execute_batch(DROP_SCHEMA_SQL)?;
    tx.execute_batch(SCHEMA_SQL)?;
    tx.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
    Ok(())
}
