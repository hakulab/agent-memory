//! Incremental Markdown-to-SQLite synchronization.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;

use jiff::Timestamp;
use rusqlite::{Connection, Transaction, params};

use super::SyncReport;
use super::schema::{UPDATE_FILE_META_SQL, UPSERT_ROW_SQL};
use crate::error::Result;
use crate::fs_util::{MarkdownEntry, list_markdown_files, mtime_ns, sha256_hex};
use crate::markdown::parse_memory;
use crate::model::{Memory, MemoryScope};
use crate::paths::StorePaths;

struct ExistingRow {
    mtime_ns: i64,
    file_size: i64,
    content_sha256: String,
}

pub(super) fn sync_in_tx(tx: &Transaction<'_>, paths: &StorePaths) -> Result<SyncReport> {
    let existing = load_existing_rows(tx)?;
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut report = SyncReport::default();

    for scope in [MemoryScope::Project, MemoryScope::User] {
        let dir = paths.memories_dir(scope);
        for entry in list_markdown_files(&dir)? {
            sync_file_entry(tx, scope, &entry, &existing, &mut seen, &mut report)?;
        }
    }

    report.removed = delete_removed_rows(tx, &existing, &seen)?;
    Ok(report)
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

fn sync_file_entry(
    tx: &Transaction<'_>,
    scope: MemoryScope,
    entry: &MarkdownEntry,
    existing: &HashMap<(String, String), ExistingRow>,
    seen: &mut HashSet<(String, String)>,
    report: &mut SyncReport,
) -> Result<()> {
    let key = (scope.as_str().to_owned(), entry.slug.clone());
    let file_mtime = mtime_ns(&entry.metadata)?;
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

    let memory = match parse_memory(&entry.slug, &raw) {
        Ok(parsed) => parsed,
        Err(err) => {
            let path_display = entry.path.display();
            report.warnings.push(format!("{path_display}: {err}"));
            return Ok(());
        }
    };

    upsert_row(tx, scope, &memory, file_mtime, file_size, &sha)?;
    seen.insert(key.clone());
    if existing.contains_key(&key) {
        report.updated += 1;
    } else {
        report.added += 1;
    }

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

fn delete_removed_rows(
    tx: &Transaction<'_>,
    existing: &HashMap<(String, String), ExistingRow>,
    seen: &HashSet<(String, String)>,
) -> Result<usize> {
    let mut removed = 0;
    for (scope_str, slug) in existing.keys() {
        if !seen.contains(&(scope_str.clone(), slug.clone())) {
            tx.execute(
                "DELETE FROM memories WHERE scope = ?1 AND slug = ?2",
                params![scope_str, slug],
            )?;
            removed += 1;
        }
    }
    Ok(removed)
}
