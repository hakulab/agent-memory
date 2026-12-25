//! Incremental Markdown-to-SQLite synchronization.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;

use rusqlite::{Connection, Transaction, params};

use super::SyncReport;
use super::schema::{DELETE_FTS_ROW_SQL, INSERT_FTS_ROW_SQL, UPDATE_FILE_META_SQL, UPSERT_ROW_SQL};
use super::tokenize;
use crate::error::{Result, storage_error};
use crate::fs_util::{MarkdownEntry, list_markdown_files, mtime_ns, sha256_hex};
use crate::markdown::parse_memory;
use crate::model::{Memory, MemoryScope};
use crate::paths::StorePaths;

struct ExistingRow {
    id: i64,
    mtime_ns: i64,
    file_size: i64,
    content_sha256: String,
}

pub(super) fn sync_in_tx(
    tx: &Transaction<'_>,
    paths: &StorePaths,
    scopes: &[MemoryScope],
) -> Result<SyncReport> {
    let existing = load_existing_rows(tx, scopes)?;
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut report = SyncReport::default();

    for &scope in scopes {
        let dir = paths.memories_dir(scope)?;
        for entry in list_markdown_files(&dir, scope)? {
            sync_file_entry(tx, scope, &entry, &existing, &mut seen, &mut report)?;
        }
    }

    report.removed = delete_removed_rows(tx, &existing, &seen)?;
    Ok(report)
}

fn load_existing_rows(
    conn: &Connection,
    scopes: &[MemoryScope],
) -> Result<HashMap<(String, String), ExistingRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, scope, slug, file_mtime_ns, file_size, content_sha256 FROM memories",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
            ExistingRow {
                id: row.get(0)?,
                mtime_ns: row.get(3)?,
                file_size: row.get(4)?,
                content_sha256: row.get(5)?,
            },
        ))
    })?;

    let mut map = HashMap::new();
    for row in rows {
        let (scope, slug, info) = row?;
        if scopes.iter().any(|target| target.as_str() == scope) {
            map.insert((scope, slug), info);
        }
    }
    Ok(map)
}

fn sync_file_entry(
    tx: &Transaction<'_>,
    scope: MemoryScope,
    entry: &MarkdownEntry,
    existing: &HashMap<(String, String), ExistingRow>,
    seen: &mut HashSet<(String, String)>,
    report: &mut SyncReport,
) -> Result<()> {
    let key = (scope.as_str().to_owned(), entry.slug.clone());
    let file_mtime = mtime_ns(&entry.metadata).map_err(|err| {
        storage_error(
            "inspect memory",
            &entry.path,
            scope.directory_override(),
            err,
        )
    })?;
    let file_size = i64::try_from(entry.metadata.len()).unwrap_or(i64::MAX);

    if let Some(prev) = existing.get(&key)
        && prev.mtime_ns == file_mtime
        && prev.file_size == file_size
    {
        seen.insert(key);
        report.unchanged += 1;
        return Ok(());
    }

    let bytes = match fs::read(&entry.path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(storage_error(
                "read memory",
                &entry.path,
                scope.directory_override(),
                err,
            ));
        }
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
        return Ok(());
    }

    let raw = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) => {
            let path_display = entry.path.display();
            report
                .warnings
                .push(format!("{path_display}: invalid UTF-8: {err}"));
            return Ok(());
        }
    };

    let memory = match parse_memory(scope, &entry.slug, &raw) {
        Ok(parsed) => parsed,
        Err(err) => {
            let path_display = entry.path.display();
            report.warnings.push(format!("{path_display}: {err}"));
            return Ok(());
        }
    };

    upsert_row(tx, scope, &memory, file_mtime, file_size, &sha)?;
    if existing.contains_key(&key) {
        report.updated += 1;
    } else {
        report.added += 1;
    }
    seen.insert(key);

    Ok(())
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
    let updated_at = fm.updated_at.to_string();
    let updated_at_ms = fm.updated_at.as_millisecond();

    let row_id: i64 = conn.query_row(
        UPSERT_ROW_SQL,
        params![
            scope.as_str(),
            memory.slug,
            fm.name,
            fm.description,
            fm.kind.as_str(),
            tags_json,
            memory.body,
            updated_at,
            updated_at_ms,
            file_mtime_ns,
            file_size,
            content_sha256,
        ],
        |row| row.get(0),
    )?;

    let fts_name = tokenize::tokenize_for_index(&fm.name);
    let fts_description = tokenize::tokenize_for_index(&fm.description);
    let fts_tags = tokenize::tokenize_for_index(&tags_text);
    let fts_body = tokenize::tokenize_for_index(&memory.body);

    conn.execute(DELETE_FTS_ROW_SQL, params![row_id])?;
    conn.execute(
        INSERT_FTS_ROW_SQL,
        params![row_id, fts_name, fts_description, fts_tags, fts_body],
    )?;
    Ok(())
}

fn delete_removed_rows(
    tx: &Transaction<'_>,
    existing: &HashMap<(String, String), ExistingRow>,
    seen: &HashSet<(String, String)>,
) -> Result<usize> {
    let mut removed = 0;
    for (key, row) in existing {
        if !seen.contains(key) {
            tx.execute(DELETE_FTS_ROW_SQL, params![row.id])?;
            tx.execute("DELETE FROM memories WHERE id = ?1", params![row.id])?;
            removed += 1;
        }
    }
    Ok(removed)
}
