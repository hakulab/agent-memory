//! Read-only transcript scanners across coding-agent harnesses.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::env;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use jiff::Timestamp;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::paths::PathEnv;

const DEFAULT_MAX_TRANSCRIPTS: usize = 20;
const DEFAULT_MAX_EXCERPT_CHARS: usize = 280;
const MAX_WALK_DEPTH: usize = 6;
const MAX_JSONL_LINES_PER_FILE: usize = 4_096;
const MAX_JSONL_LINE_BYTES: usize = 1024 * 1024;
const MAX_OX_EXCERPT_ROWS: usize = 32;

/// Coding-agent harness that produced a session transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptSource {
    Ox,
    Claude,
    Codex,
    Omp,
}

impl TranscriptSource {
    /// Returns the canonical snake-case string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ox => "ox",
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Omp => "omp",
        }
    }
}

impl fmt::Display for TranscriptSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Environment locations consulted when discovering session transcripts.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TranscriptEnv {
    pub home: Option<PathBuf>,
    pub xdg_data_home: Option<PathBuf>,
    pub ox_session_db: Option<PathBuf>,
}

impl TranscriptEnv {
    /// Captures transcript discovery paths from the current process environment.
    pub fn from_process() -> Self {
        let path_env = PathEnv::from_process();
        Self::from_path_env_with_process_ox(&path_env)
    }

    /// Builds a [`TranscriptEnv`] from an existing [`PathEnv`] without reading process variables.
    pub fn from_path_env(env: &PathEnv) -> Self {
        Self {
            home: env.home.clone(),
            xdg_data_home: env.data_home(),
            ox_session_db: None,
        }
    }

    /// Builds a [`TranscriptEnv`] from an existing [`PathEnv`] while honoring `OX_SESSION_DB`.
    pub fn from_path_env_with_process_ox(env: &PathEnv) -> Self {
        let mut transcript_env = Self::from_path_env(env);
        transcript_env.ox_session_db = env::var_os("OX_SESSION_DB")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        transcript_env
    }

    fn data_home(&self) -> Option<PathBuf> {
        PathEnv {
            home: self.home.clone(),
            xdg_data_home: self.xdg_data_home.clone(),
            ..PathEnv::default()
        }
        .data_home()
    }
}

/// Filtering and truncation options for [`scan_transcripts`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TranscriptScanOptions {
    pub since: Option<Timestamp>,
    pub max_transcripts: usize,
    pub max_excerpt_chars: usize,
    pub cwd: Option<PathBuf>,
}

impl Default for TranscriptScanOptions {
    fn default() -> Self {
        Self {
            since: None,
            max_transcripts: DEFAULT_MAX_TRANSCRIPTS,
            max_excerpt_chars: DEFAULT_MAX_EXCERPT_CHARS,
            cwd: None,
        }
    }
}

/// Summary of a single discovered session transcript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TranscriptSummary {
    pub source: TranscriptSource,
    pub session_id: String,
    pub path: PathBuf,
    pub modified_at: Timestamp,
    pub message_count: usize,
    pub excerpt: String,
}

/// Reason a transcript source was skipped during a best-effort scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkippedSource {
    pub source: TranscriptSource,
    pub reason: String,
}

/// Aggregate result returned by [`scan_transcripts`].
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct TranscriptScanReport {
    pub transcripts: Vec<TranscriptSummary>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub skipped_sources: Vec<SkippedSource>,
}

/// Scans supported harness transcript stores in read-only mode, returning recent summaries sorted
/// by `modified_at DESC, session_id ASC`.
pub fn scan_transcripts(env: &TranscriptEnv, opts: &TranscriptScanOptions) -> TranscriptScanReport {
    let mut report = TranscriptScanReport::default();

    scan_ox(env, opts, &mut report);
    scan_claude(env, opts, &mut report);
    scan_codex(env, opts, &mut report);
    scan_omp(env, opts, &mut report);

    report.transcripts.sort_by(cmp_transcripts);
    if report.transcripts.len() > opts.max_transcripts {
        report.transcripts.truncate(opts.max_transcripts);
    }

    report
}

fn scan_ox(env: &TranscriptEnv, opts: &TranscriptScanOptions, report: &mut TranscriptScanReport) {
    let Some(db_path) = env.ox_session_db.clone().or_else(|| {
        env.data_home()
            .map(|dir| dir.join("ox").join("sessions.db"))
    }) else {
        report.skipped_sources.push(SkippedSource {
            source: TranscriptSource::Ox,
            reason: "OX_SESSION_DB and data directory are unset".to_owned(),
        });
        return;
    };

    if !db_path.is_file() {
        report.skipped_sources.push(SkippedSource {
            source: TranscriptSource::Ox,
            reason: format!("session database not found at {}", db_path.display()),
        });
        return;
    }

    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = match Connection::open_with_flags(&db_path, flags) {
        Ok(conn) => conn,
        Err(err) => {
            report.skipped_sources.push(SkippedSource {
                source: TranscriptSource::Ox,
                reason: format!("failed to open {}: {err}", db_path.display()),
            });
            return;
        }
    };

    if let Err(reason) = read_ox_sessions(&conn, &db_path, opts, &mut report.transcripts) {
        report.skipped_sources.push(SkippedSource {
            source: TranscriptSource::Ox,
            reason,
        });
    }
}

fn read_ox_sessions(
    conn: &Connection,
    db_path: &Path,
    opts: &TranscriptScanOptions,
    out: &mut Vec<TranscriptSummary>,
) -> std::result::Result<(), String> {
    let tables =
        list_sqlite_tables(conn).map_err(|err| format!("failed to inspect schema: {err}"))?;
    if !tables.contains("sessions") {
        return Err("sessions table not present in session database".to_owned());
    }

    let session_cols = list_table_columns(conn, "sessions")
        .map_err(|err| format!("failed to inspect sessions columns: {err}"))?;
    let id_col = pick_column(&session_cols, &["id", "session_id"])
        .ok_or_else(|| "sessions table lacks an id column".to_owned())?;
    let ts_col = pick_column(&session_cols, &["updated_at", "modified_at", "created_at"])
        .ok_or_else(|| "sessions table lacks a timestamp column".to_owned())?;
    let title_col = pick_column(&session_cols, &["title", "summary", "name"]);
    let working_dir_col = pick_column(&session_cols, &["working_dir", "cwd"]);

    let message_schema = if tables.contains("messages") {
        detect_message_schema(conn).ok().flatten()
    } else {
        None
    };

    let target_cwd = opts.cwd.as_deref().map(canonicalize_or_owned);
    let select_title = title_col.unwrap_or("''");
    let select_working_dir = working_dir_col.unwrap_or("''");
    let query = format!(
        "SELECT CAST({id_col} AS TEXT), CAST({ts_col} AS TEXT), \
         COALESCE(CAST({select_title} AS TEXT), ''), \
         COALESCE(CAST({select_working_dir} AS TEXT), '') FROM sessions"
    );

    let mut stmt = conn
        .prepare(&query)
        .map_err(|err| format!("failed to query sessions: {err}"))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(|err| format!("failed to read sessions: {err}"))?;

    for row in rows.flatten() {
        let (session_id, raw_ts, title, working_dir) = row;
        if let Some(target) = target_cwd.as_deref()
            && working_dir_col.is_some()
            && !paths_match_cwd(&working_dir, target)
        {
            continue;
        }
        let Some(modified_at) = parse_sqlite_timestamp(&raw_ts) else {
            continue;
        };
        if let Some(since) = opts.since
            && modified_at < since
        {
            continue;
        }

        let (message_count, message_excerpt) = match &message_schema {
            Some(schema) => query_ox_messages(conn, schema, &session_id).unwrap_or((0, None)),
            None => (0, None),
        };

        let raw_excerpt = message_excerpt
            .filter(|text| !text.trim().is_empty())
            .unwrap_or(title);
        let excerpt = truncate_excerpt(&raw_excerpt, opts.max_excerpt_chars);

        out.push(TranscriptSummary {
            source: TranscriptSource::Ox,
            session_id,
            path: db_path.to_path_buf(),
            modified_at,
            message_count,
            excerpt,
        });
    }

    Ok(())
}

struct OxMessageSchema {
    session: &'static str,
    content: &'static str,
    order: Option<&'static str>,
}

fn list_sqlite_tables(conn: &Connection) -> rusqlite::Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table'")?;
    let mut rows = stmt.query([])?;
    let mut tables = HashSet::new();
    while let Some(row) = rows.next()? {
        tables.insert(row.get::<_, String>(0)?);
    }
    Ok(tables)
}

fn list_table_columns(conn: &Connection, table: &str) -> rusqlite::Result<HashSet<String>> {
    let sql = format!("PRAGMA table_info({table})");
    let mut stmt = conn.prepare(&sql)?;
    let mut rows = stmt.query([])?;
    let mut columns = HashSet::new();
    while let Some(row) = rows.next()? {
        columns.insert(row.get::<_, String>(1)?);
    }
    Ok(columns)
}

fn pick_column<'a>(columns: &HashSet<String>, candidates: &[&'a str]) -> Option<&'a str> {
    candidates
        .iter()
        .copied()
        .find(|name| columns.contains(*name))
}

fn detect_message_schema(conn: &Connection) -> rusqlite::Result<Option<OxMessageSchema>> {
    let cols = list_table_columns(conn, "messages")?;
    let Some(session) = pick_column(&cols, &["session_id", "thread_id"]) else {
        return Ok(None);
    };
    let Some(content) = pick_column(&cols, &["content", "text", "body"]) else {
        return Ok(None);
    };
    let order = pick_column(&cols, &["seq", "id"]);
    Ok(Some(OxMessageSchema {
        session,
        content,
        order,
    }))
}

fn parse_sqlite_timestamp(raw: &str) -> Option<Timestamp> {
    let trimmed = raw.trim();
    if let Ok(ts) = trimmed.parse::<Timestamp>() {
        return Some(ts);
    }
    if let Ok(num) = trimmed.parse::<i64>() {
        if num.abs() >= 1_000_000_000_000 {
            return Timestamp::from_millisecond(num).ok();
        }
        return Timestamp::from_second(num).ok();
    }
    None
}

fn query_ox_messages(
    conn: &Connection,
    schema: &OxMessageSchema,
    session_id: &str,
) -> rusqlite::Result<(usize, Option<String>)> {
    let session_col = schema.session;
    let content_col = schema.content;
    let count_sql = format!("SELECT COUNT(*) FROM messages WHERE {session_col} = ?1");
    let count_i64: i64 = conn.query_row(&count_sql, [session_id], |row| row.get(0))?;
    let count = usize::try_from(count_i64).unwrap_or(0);

    let order_clause = schema
        .order
        .map_or_else(String::new, |col| format!(" ORDER BY {col} ASC"));
    let excerpt_sql = format!(
        "SELECT CAST({content_col} AS TEXT) FROM messages WHERE {session_col} = ?1{order_clause} LIMIT {MAX_OX_EXCERPT_ROWS}"
    );
    let mut stmt = conn.prepare(&excerpt_sql)?;
    let mut rows = stmt.query([session_id])?;
    let mut excerpt = None;
    while let Some(row) = rows.next()? {
        let raw: String = row.get(0)?;
        if let Some(text) = extract_ox_message_text(&raw) {
            excerpt = Some(text);
            break;
        }
    }

    Ok((count, excerpt))
}

fn extract_ox_message_text(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        match value {
            Value::Array(_) | Value::Object(_) | Value::String(_) => {
                return extract_content_value(&value)
                    .map(|text| normalize_whitespace(&text))
                    .filter(|text| !text.is_empty());
            }
            _ => {}
        }
    }
    Some(normalize_whitespace(trimmed))
}

fn scan_claude(
    env: &TranscriptEnv,
    opts: &TranscriptScanOptions,
    report: &mut TranscriptScanReport,
) {
    let Some(home) = &env.home else {
        report.skipped_sources.push(SkippedSource {
            source: TranscriptSource::Claude,
            reason: "HOME is unset".to_owned(),
        });
        return;
    };

    let projects_root = home.join(".claude").join("projects");
    if !projects_root.is_dir() {
        report.skipped_sources.push(SkippedSource {
            source: TranscriptSource::Claude,
            reason: format!("directory not found at {}", projects_root.display()),
        });
        return;
    }

    let search_root = if let Some(cwd) = opts.cwd.as_deref() {
        let canonical = canonicalize_or_owned(cwd);
        let canonical_dir = projects_root.join(encode_claude_project_path(&canonical));
        if canonical_dir.is_dir() {
            canonical_dir
        } else {
            let raw_dir = projects_root.join(encode_claude_project_path(cwd));
            if raw_dir.is_dir() {
                raw_dir
            } else {
                report.skipped_sources.push(SkippedSource {
                    source: TranscriptSource::Claude,
                    reason: format!("project directory not found at {}", canonical_dir.display()),
                });
                return;
            }
        }
    } else {
        projects_root
    };

    let files = collect_jsonl_files(&search_root, 2);
    for path in files {
        if let Some(summary) = scan_jsonl_file(TranscriptSource::Claude, &path, opts, None) {
            report.transcripts.push(summary);
        }
    }
}

fn encode_claude_project_path(path: &Path) -> String {
    path.to_string_lossy()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' {
                ch
            } else {
                '-'
            }
        })
        .collect()
}

fn scan_codex(
    env: &TranscriptEnv,
    opts: &TranscriptScanOptions,
    report: &mut TranscriptScanReport,
) {
    let Some(home) = &env.home else {
        report.skipped_sources.push(SkippedSource {
            source: TranscriptSource::Codex,
            reason: "HOME is unset".to_owned(),
        });
        return;
    };

    let root = home.join(".codex").join("sessions");
    scan_jsonl_tree(TranscriptSource::Codex, &root, opts, report);
}

fn scan_omp(env: &TranscriptEnv, opts: &TranscriptScanOptions, report: &mut TranscriptScanReport) {
    let Some(home) = &env.home else {
        report.skipped_sources.push(SkippedSource {
            source: TranscriptSource::Omp,
            reason: "HOME is unset".to_owned(),
        });
        return;
    };

    let root = home.join(".omp").join("agent").join("sessions");
    scan_jsonl_tree(TranscriptSource::Omp, &root, opts, report);
}

fn scan_jsonl_tree(
    source: TranscriptSource,
    root: &Path,
    opts: &TranscriptScanOptions,
    report: &mut TranscriptScanReport,
) {
    if !root.is_dir() {
        report.skipped_sources.push(SkippedSource {
            source,
            reason: format!("directory not found at {}", root.display()),
        });
        return;
    }

    let target_cwd = opts.cwd.as_deref().map(canonicalize_or_owned);
    for path in collect_jsonl_files(root, MAX_WALK_DEPTH) {
        if let Some(summary) = scan_jsonl_file(source, &path, opts, target_cwd.as_deref()) {
            report.transcripts.push(summary);
        }
    }
}

fn collect_jsonl_files(root: &Path, max_depth: usize) -> Vec<PathBuf> {
    let mut files = Vec::new();
    walk_jsonl_dir(root, max_depth, &mut files);
    files
}

fn walk_jsonl_dir(dir: &Path, remaining_depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            if remaining_depth > 0 {
                walk_jsonl_dir(&path, remaining_depth - 1, out);
            }
        } else if file_type.is_file()
            && path.extension().and_then(|ext| ext.to_str()) == Some("jsonl")
        {
            out.push(path);
        }
    }
}

enum LineRead {
    Eof,
    Line,
    Oversized,
}

fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<LineRead> {
    buf.clear();
    let mut oversized = false;
    let mut read_any = false;

    loop {
        let available = match reader.fill_buf() {
            Ok(slice) => slice,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        if available.is_empty() {
            return Ok(if !read_any {
                LineRead::Eof
            } else if oversized {
                LineRead::Oversized
            } else {
                LineRead::Line
            });
        }
        read_any = true;

        let newline_pos = available.iter().position(|&byte| byte == b'\n');
        let chunk_len = newline_pos.map_or(available.len(), |pos| pos + 1);
        if !oversized {
            if buf.len().saturating_add(chunk_len) <= max_bytes {
                buf.extend_from_slice(&available[..chunk_len]);
            } else {
                oversized = true;
                buf.clear();
            }
        }
        reader.consume(chunk_len);

        if newline_pos.is_some() {
            return Ok(if oversized {
                LineRead::Oversized
            } else {
                LineRead::Line
            });
        }
    }
}

fn scan_jsonl_file(
    source: TranscriptSource,
    path: &Path,
    opts: &TranscriptScanOptions,
    target_cwd: Option<&Path>,
) -> Option<TranscriptSummary> {
    let meta = fs::metadata(path).ok()?;
    let modified_at = system_time_to_timestamp(meta.modified().ok()?)?;

    if let Some(since) = opts.since
        && modified_at < since
    {
        return None;
    }

    let file = File::open(path).ok()?;
    let mut reader = BufReader::new(file);
    let mut message_count = 0usize;
    let mut first_excerpt: Option<String> = None;
    let mut matched_cwd = target_cwd.is_none();
    let mut buf = Vec::new();

    for _ in 0..MAX_JSONL_LINES_PER_FILE {
        match read_bounded_line(&mut reader, &mut buf, MAX_JSONL_LINE_BYTES) {
            Ok(LineRead::Eof) | Err(_) => break,
            Ok(LineRead::Oversized) => continue,
            Ok(LineRead::Line) => {}
        }
        let Ok(raw_line) = std::str::from_utf8(&buf) else {
            continue;
        };
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };

        if !matched_cwd
            && let Some(target) = target_cwd
            && let Some(recorded_cwd) = extract_jsonl_cwd(&value)
        {
            if !paths_match_cwd(recorded_cwd, target) {
                return None;
            }
            matched_cwd = true;
        }

        if let Some(text) = extract_jsonl_text(&value) {
            message_count += 1;
            if first_excerpt.is_none() {
                let normalized = normalize_whitespace(&text);
                if !normalized.is_empty() {
                    first_excerpt = Some(normalized);
                }
            }
        }
    }

    if !matched_cwd {
        return None;
    }

    let session_id = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("session")
        .to_owned();
    let excerpt = first_excerpt
        .map(|text| truncate_excerpt(&text, opts.max_excerpt_chars))
        .unwrap_or_default();

    Some(TranscriptSummary {
        source,
        session_id,
        path: path.to_path_buf(),
        modified_at,
        message_count,
        excerpt,
    })
}

fn canonicalize_or_owned(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn paths_match_cwd(recorded: &str, canonical_target: &Path) -> bool {
    let trimmed = recorded.trim();
    if trimmed.is_empty() {
        return false;
    }
    let recorded_path = Path::new(trimmed);
    canonicalize_or_owned(recorded_path) == canonical_target
}

fn extract_jsonl_cwd(value: &Value) -> Option<&str> {
    fn from_obj(obj: &Value) -> Option<&str> {
        obj.get("cwd")
            .or_else(|| obj.get("working_dir"))
            .or_else(|| obj.get("workspace"))
            .and_then(Value::as_str)
    }

    from_obj(value)
        .or_else(|| value.get("payload").and_then(from_obj))
        .or_else(|| value.get("session").and_then(from_obj))
        .or_else(|| value.get("metadata").and_then(from_obj))
}

fn system_time_to_timestamp(time: SystemTime) -> Option<Timestamp> {
    Timestamp::try_from(time).ok()
}

fn extract_jsonl_text(value: &Value) -> Option<String> {
    if let Some(content) = value
        .get("message")
        .and_then(|message| message.get("content"))
        && let Some(text) = extract_content_value(content)
    {
        return Some(text);
    }
    if let Some(payload) = value.get("payload") {
        if let Some(content) = payload.get("content")
            && let Some(text) = extract_content_value(content)
        {
            return Some(text);
        }
        if let Some(message) = payload.get("message")
            && let Some(text) = extract_content_value(message)
        {
            return Some(text);
        }
    }
    if let Some(content) = value.get("content")
        && let Some(text) = extract_content_value(content)
    {
        return Some(text);
    }
    if let Some(text) = value.get("text").and_then(Value::as_str) {
        return Some(text.to_owned());
    }
    None
}

fn extract_content_value(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Array(items) => {
            let mut parts = Vec::new();
            for item in items {
                if let Some(text) = item.as_str() {
                    parts.push(text.to_owned());
                } else if let Some(text) = item.get("text").and_then(Value::as_str) {
                    parts.push(text.to_owned());
                } else if let Some(text) = item.get("input_text").and_then(Value::as_str) {
                    parts.push(text.to_owned());
                }
            }
            (!parts.is_empty()).then(|| parts.join(" "))
        }
        Value::Object(map) => map.get("text").and_then(Value::as_str).map(str::to_owned),
        _ => None,
    }
}

fn normalize_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_excerpt(text: &str, max_chars: usize) -> String {
    let normalized = normalize_whitespace(text);
    if max_chars == 0 {
        return String::new();
    }
    let char_count = normalized.chars().count();
    if char_count <= max_chars {
        return normalized;
    }
    if max_chars <= 3 {
        return normalized.chars().take(max_chars).collect();
    }
    let prefix: String = normalized.chars().take(max_chars - 3).collect();
    format!("{prefix}...")
}

fn cmp_transcripts(left: &TranscriptSummary, right: &TranscriptSummary) -> Ordering {
    right
        .modified_at
        .cmp(&left.modified_at)
        .then_with(|| left.session_id.cmp(&right.session_id))
}

#[cfg(test)]
mod tests {
    use indoc::indoc;
    use jiff::SignedDuration;
    use rusqlite::params;
    use serde_json::json;
    use tempfile::TempDir;

    use super::*;

    fn create_ox_db(path: &Path, working_dir: &Path, updated_at_ms: i64) -> Connection {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(indoc! {"
            CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                model TEXT NOT NULL,
                working_dir TEXT NOT NULL,
                parent_session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
                forked_from_seq INTEGER,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS messages (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                seq INTEGER NOT NULL,
                role TEXT NOT NULL,
                content TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                UNIQUE (session_id, seq)
            );

            PRAGMA user_version = 1;
        "})
            .unwrap();
        conn.execute(
            indoc! {"
                INSERT INTO sessions (id, title, model, working_dir, created_at, updated_at)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            "},
            params![
                "ox-session-1",
                "Refactor parser",
                "test-model",
                working_dir.display().to_string(),
                updated_at_ms,
                updated_at_ms,
            ],
        )
        .unwrap();
        let first_blocks = json!([
            {"type": "text", "text": "Tighten frontmatter validation rules."}
        ])
        .to_string();
        let second_blocks = json!([
            {"type": "text", "text": "Verified with cargo test."}
        ])
        .to_string();
        conn.execute(
            indoc! {"
                INSERT INTO messages (session_id, seq, role, content, created_at)
                VALUES (?1, ?2, ?3, ?4, ?5)
            "},
            params!["ox-session-1", 1, "user", first_blocks, updated_at_ms],
        )
        .unwrap();
        conn.execute(
            indoc! {"
                INSERT INTO messages (session_id, seq, role, content, created_at)
                VALUES (?1, ?2, ?3, ?4, ?5)
            "},
            params!["ox-session-1", 2, "assistant", second_blocks, updated_at_ms],
        )
        .unwrap();
        conn
    }

    #[test]
    fn scan_transcripts_discovers_ox_claude_codex_and_omp_sources() {
        let temp = TempDir::new().unwrap();
        let home = temp.path().join("home");
        let work = temp.path().join("work");
        fs::create_dir_all(&work).unwrap();

        let ox_db = temp.path().join("data/ox/sessions.db");
        let now_ms = Timestamp::now().as_millisecond();
        drop(create_ox_db(&ox_db, &work, now_ms));

        let claude_dir = home
            .join(".claude/projects")
            .join(encode_claude_project_path(&work));
        fs::create_dir_all(&claude_dir).unwrap();
        fs::write(
            claude_dir.join("claude-1.jsonl"),
            concat!(
                "not-valid-json\n",
                r#"{"message":{"role":"user","content":"Check verify drift rules"}}"#,
                "\n",
                r#"{"message":{"role":"assistant","content":[{"type":"text","text":"All paths verified."}]}}"#,
                "\n"
            ),
        )
        .unwrap();

        let codex_dir = home.join(".codex/sessions/2026/04");
        fs::create_dir_all(&codex_dir).unwrap();
        let codex_meta = json!({
            "type": "session_meta",
            "payload": { "cwd": work.display().to_string() }
        });
        fs::write(
            codex_dir.join("codex-1.jsonl"),
            format!(
                "{codex_meta}\n{}\n",
                r#"{"payload":{"content":[{"type":"input_text","text":"Investigate FTS5 ranking"}]}}"#,
            ),
        )
        .unwrap();

        let omp_dir = home.join(".omp/agent/sessions/workspace");
        fs::create_dir_all(&omp_dir).unwrap();
        let omp_header = json!({
            "type": "session",
            "cwd": work.display().to_string()
        });
        fs::write(
            omp_dir.join("omp-1.jsonl"),
            format!(
                "{omp_header}\n{}\n",
                r#"{"content":"Review graduation config defaults"}"#,
            ),
        )
        .unwrap();

        let env = TranscriptEnv {
            home: Some(home),
            xdg_data_home: Some(temp.path().join("data")),
            ox_session_db: None,
        };
        let opts = TranscriptScanOptions {
            since: None,
            max_transcripts: 10,
            max_excerpt_chars: 120,
            cwd: Some(work),
        };

        let report = scan_transcripts(&env, &opts);

        assert_eq!(report.skipped_sources, []);
        assert_eq!(report.transcripts.len(), 4);

        let ox = report
            .transcripts
            .iter()
            .find(|t| t.source == TranscriptSource::Ox)
            .unwrap();
        assert_eq!(ox.session_id, "ox-session-1");
        assert_eq!(ox.message_count, 2);
        assert!(ox.excerpt.contains("Tighten frontmatter validation"));

        let claude = report
            .transcripts
            .iter()
            .find(|t| t.source == TranscriptSource::Claude)
            .unwrap();
        assert_eq!(claude.message_count, 2);
        assert!(claude.excerpt.contains("Check verify drift rules"));

        let codex = report
            .transcripts
            .iter()
            .find(|t| t.source == TranscriptSource::Codex)
            .unwrap();
        assert_eq!(codex.message_count, 1);
        assert!(codex.excerpt.contains("Investigate FTS5 ranking"));

        let omp = report
            .transcripts
            .iter()
            .find(|t| t.source == TranscriptSource::Omp)
            .unwrap();
        assert_eq!(omp.message_count, 1);
        assert!(omp.excerpt.contains("Review graduation config"));
    }

    #[test]
    fn scan_ox_supports_override_path_working_dir_filter_seq_order_and_plain_text_fallback() {
        let temp = TempDir::new().unwrap();
        let work_a = temp.path().join("work-a");
        let work_b = temp.path().join("work-b");
        fs::create_dir_all(&work_a).unwrap();
        fs::create_dir_all(&work_b).unwrap();

        let custom_db = temp.path().join("custom/ox-sessions.db");
        let now_ms = Timestamp::now().as_millisecond();
        let conn = create_ox_db(&custom_db, &work_a, now_ms);

        conn.execute(
            indoc! {"
                INSERT INTO sessions (id, title, model, working_dir, created_at, updated_at)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            "},
            params![
                "ox-session-plain",
                "Plain fallback",
                "test-model",
                work_a.display().to_string(),
                now_ms - 1_000,
                now_ms - 1_000,
            ],
        )
        .unwrap();
        conn.execute(
            indoc! {"
                INSERT INTO messages (session_id, seq, role, content, created_at)
                VALUES (?1, ?2, ?3, ?4, ?5)
            "},
            params![
                "ox-session-plain",
                1,
                "assistant",
                r#"[{"type":"tool_call","name":"read"}]"#,
                now_ms - 1_000,
            ],
        )
        .unwrap();
        conn.execute(
            indoc! {"
                INSERT INTO messages (session_id, seq, role, content, created_at)
                VALUES (?1, ?2, ?3, ?4, ?5)
            "},
            params![
                "ox-session-plain",
                2,
                "user",
                "Plain text fallback excerpt",
                now_ms - 1_000,
            ],
        )
        .unwrap();

        conn.execute(
            indoc! {"
                INSERT INTO sessions (id, title, model, working_dir, created_at, updated_at)
                VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            "},
            params![
                "ox-session-other",
                "Other workspace",
                "test-model",
                work_b.display().to_string(),
                now_ms,
                now_ms,
            ],
        )
        .unwrap();
        drop(conn);

        let env = TranscriptEnv {
            home: None,
            xdg_data_home: None,
            ox_session_db: Some(custom_db),
        };
        let opts = TranscriptScanOptions {
            cwd: Some(work_a),
            ..TranscriptScanOptions::default()
        };

        let report = scan_transcripts(&env, &opts);

        let ox_ids: Vec<&str> = report
            .transcripts
            .iter()
            .filter(|t| t.source == TranscriptSource::Ox)
            .map(|t| t.session_id.as_str())
            .collect();
        assert_eq!(ox_ids, vec!["ox-session-1", "ox-session-plain"]);

        let plain = report
            .transcripts
            .iter()
            .find(|t| t.session_id == "ox-session-plain")
            .unwrap();
        assert_eq!(plain.message_count, 2);
        assert_eq!(plain.excerpt, "Plain text fallback excerpt");
    }

    #[test]
    fn scan_claude_skips_instead_of_leaking_other_projects_when_project_dir_missing() {
        let temp = TempDir::new().unwrap();
        let home = temp.path().join("home");
        let work_a = temp.path().join("work-a");
        let work_b = temp.path().join("work-b");
        fs::create_dir_all(&work_a).unwrap();
        fs::create_dir_all(&work_b).unwrap();

        let other_claude_dir = home
            .join(".claude/projects")
            .join(encode_claude_project_path(&work_b));
        fs::create_dir_all(&other_claude_dir).unwrap();
        fs::write(
            other_claude_dir.join("leaked.jsonl"),
            r#"{"message":{"role":"user","content":"Secret from another repo"}}"#,
        )
        .unwrap();

        let env = TranscriptEnv {
            home: Some(home),
            xdg_data_home: None,
            ox_session_db: None,
        };
        let opts = TranscriptScanOptions {
            cwd: Some(work_a),
            ..TranscriptScanOptions::default()
        };

        let report = scan_transcripts(&env, &opts);

        assert!(
            report
                .transcripts
                .iter()
                .all(|t| t.source != TranscriptSource::Claude)
        );
        assert!(report.skipped_sources.iter().any(|skip| {
            skip.source == TranscriptSource::Claude && skip.reason.contains("project directory")
        }));
    }

    #[test]
    fn scan_codex_and_omp_filter_sessions_by_recorded_cwd() {
        let temp = TempDir::new().unwrap();
        let home = temp.path().join("home");
        let work_a = temp.path().join("work-a");
        let work_b = temp.path().join("work-b");
        fs::create_dir_all(&work_a).unwrap();
        fs::create_dir_all(&work_b).unwrap();

        let codex_dir = home.join(".codex/sessions");
        fs::create_dir_all(&codex_dir).unwrap();
        let sub_dir = work_a.join("crates/sub");
        fs::write(
            codex_dir.join("match.jsonl"),
            format!(
                "{}\n{}\n{}\n",
                json!({"type": "session_meta", "payload": {"cwd": work_a.display().to_string()}}),
                json!({"type": "turn_context", "payload": {"cwd": sub_dir.display().to_string()}}),
                r#"{"content":"Matching codex session"}"#,
            ),
        )
        .unwrap();
        fs::write(
            codex_dir.join("other.jsonl"),
            format!(
                "{}\n{}\n",
                json!({"type": "session_meta", "payload": {"cwd": work_b.display().to_string()}}),
                r#"{"content":"Other project codex session"}"#,
            ),
        )
        .unwrap();
        fs::write(
            codex_dir.join("no-cwd.jsonl"),
            r#"{"content":"Codex session without cwd"}"#,
        )
        .unwrap();

        let omp_dir = home.join(".omp/agent/sessions");
        fs::create_dir_all(&omp_dir).unwrap();
        fs::write(
            omp_dir.join("match.jsonl"),
            format!(
                "{}\n{}\n",
                json!({"type": "session", "workspace": work_a.display().to_string()}),
                r#"{"content":"Matching omp session"}"#,
            ),
        )
        .unwrap();
        fs::write(
            omp_dir.join("other.jsonl"),
            format!(
                "{}\n{}\n",
                json!({"type": "session", "workspace": work_b.display().to_string()}),
                r#"{"content":"Other project omp session"}"#,
            ),
        )
        .unwrap();

        let env = TranscriptEnv {
            home: Some(home),
            xdg_data_home: None,
            ox_session_db: None,
        };
        let opts = TranscriptScanOptions {
            cwd: Some(work_a),
            ..TranscriptScanOptions::default()
        };

        let report = scan_transcripts(&env, &opts);

        assert_eq!(report.transcripts.len(), 2);
        assert!(
            report
                .transcripts
                .iter()
                .any(|t| t.source == TranscriptSource::Codex && t.session_id == "match")
        );
        assert!(
            report
                .transcripts
                .iter()
                .any(|t| t.source == TranscriptSource::Omp && t.session_id == "match")
        );
    }

    #[test]
    fn scan_jsonl_skips_oversized_lines_without_dropping_subsequent_messages() {
        let temp = TempDir::new().unwrap();
        let home = temp.path().join("home");
        let codex_dir = home.join(".codex/sessions");
        fs::create_dir_all(&codex_dir).unwrap();

        let huge_payload = "x".repeat(MAX_JSONL_LINE_BYTES + 1_024);
        let content = format!(
            "{{\"content\":\"{huge_payload}\"}}\n{{\"content\":\"Normal follow-up line\"}}\n"
        );
        fs::write(codex_dir.join("huge.jsonl"), content).unwrap();

        let env = TranscriptEnv {
            home: Some(home),
            xdg_data_home: None,
            ox_session_db: None,
        };

        let report = scan_transcripts(&env, &TranscriptScanOptions::default());

        assert_eq!(report.transcripts.len(), 1);
        assert_eq!(report.transcripts[0].message_count, 1);
        assert_eq!(report.transcripts[0].excerpt, "Normal follow-up line");
    }

    #[test]
    fn scan_transcripts_skips_missing_and_incompatible_ox_schemas_gracefully() {
        let temp = TempDir::new().unwrap();
        let bad_db = temp.path().join("other.sqlite");
        let conn = Connection::open(&bad_db).unwrap();
        conn.execute_batch("CREATE TABLE unrelated (id INTEGER PRIMARY KEY);")
            .unwrap();
        drop(conn);

        let env = TranscriptEnv {
            home: Some(temp.path().join("empty-home")),
            xdg_data_home: None,
            ox_session_db: Some(bad_db),
        };

        let report = scan_transcripts(&env, &TranscriptScanOptions::default());

        assert_eq!(report.transcripts, []);
        assert_eq!(report.skipped_sources.len(), 4);
        assert!(report.skipped_sources.iter().any(|skip| {
            skip.source == TranscriptSource::Ox && skip.reason.contains("sessions table")
        }));
    }

    #[test]
    fn scan_transcripts_respects_since_filter_max_limit_and_utf8_truncation() {
        let temp = TempDir::new().unwrap();
        let home = temp.path().join("home");
        let codex_dir = home.join(".codex/sessions");
        fs::create_dir_all(&codex_dir).unwrap();
        fs::write(
            codex_dir.join("a.jsonl"),
            r#"{"text":"你好世界这是一段很长的多字节字符测试消息"}"#,
        )
        .unwrap();
        fs::write(codex_dir.join("b.jsonl"), r#"{"text":"Second session"}"#).unwrap();

        let env = TranscriptEnv {
            home: Some(home),
            xdg_data_home: None,
            ox_session_db: None,
        };

        let limited = scan_transcripts(
            &env,
            &TranscriptScanOptions {
                since: None,
                max_transcripts: 1,
                max_excerpt_chars: 8,
                cwd: None,
            },
        );

        assert_eq!(limited.transcripts.len(), 1);
        assert!(limited.transcripts[0].excerpt.chars().count() <= 8);

        let future = Timestamp::now()
            .checked_add(SignedDuration::from_secs(3_600))
            .unwrap();
        let filtered = scan_transcripts(
            &env,
            &TranscriptScanOptions {
                since: Some(future),
                max_transcripts: 10,
                max_excerpt_chars: 80,
                cwd: None,
            },
        );

        assert_eq!(filtered.transcripts, []);
    }

    #[test]
    fn scan_jsonl_skips_invalid_utf8_lines_and_falls_through_message_without_content() {
        let temp = TempDir::new().unwrap();
        let home = temp.path().join("home");
        let codex_dir = home.join(".codex/sessions");
        fs::create_dir_all(&codex_dir).unwrap();

        let mut raw = Vec::new();
        raw.extend_from_slice(b"\xff\xfe invalid utf8 line\n");
        raw.extend_from_slice(
            br#"{"message":{"role":"system"},"text":"Fallback text after message"}"#,
        );
        raw.push(b'\n');
        raw.extend_from_slice(br#"{"content":"Second valid line"}"#);
        raw.push(b'\n');
        fs::write(codex_dir.join("mixed.jsonl"), raw).unwrap();

        let env = TranscriptEnv {
            home: Some(home),
            xdg_data_home: None,
            ox_session_db: None,
        };

        let report = scan_transcripts(&env, &TranscriptScanOptions::default());

        assert_eq!(report.transcripts.len(), 1);
        assert_eq!(report.transcripts[0].message_count, 2);
        assert_eq!(report.transcripts[0].excerpt, "Fallback text after message");
    }

    #[test]
    fn encode_claude_project_path_normalizes_separators_and_punctuation() {
        let cases = [
            ("/home/u/src/my_app", "-home-u-src-my-app"),
            ("/Users/dev/work.dir/foo-bar", "-Users-dev-work-dir-foo-bar"),
            ("/tmp/with space/v1.0", "-tmp-with-space-v1-0"),
            ("", ""),
        ];

        for (input, expected) in cases {
            assert_eq!(
                encode_claude_project_path(Path::new(input)),
                expected,
                "unexpected encoding for `{input}`"
            );
        }
    }
}
