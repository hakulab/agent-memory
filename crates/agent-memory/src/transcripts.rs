//! Read-only transcript scanners across coding-agent harnesses.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::env;
use std::fmt;
use std::fs::{self, File};
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use jiff::Timestamp;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::migrate::encode_claude_project_path;
use crate::paths::PathEnv;

const DEFAULT_MAX_TRANSCRIPTS: usize = 20;
const DEFAULT_MAX_EXCERPT_CHARS: usize = 280;
const MAX_WALK_DEPTH: usize = 6;
const MAX_JSONL_LINES_PER_FILE: usize = 4_096;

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
    pub ox_state_db: Option<PathBuf>,
}

impl TranscriptEnv {
    /// Captures transcript discovery paths from the current process environment.
    pub fn from_process() -> Self {
        let path_env = PathEnv::from_process();
        let ox_state_db = env::var_os("OX_STATE_DB")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from);
        Self {
            home: path_env.home.clone(),
            xdg_data_home: path_env.data_home(),
            ox_state_db,
        }
    }

    /// Builds a [`TranscriptEnv`] from an existing [`PathEnv`] without reading process variables.
    pub fn from_path_env(env: &PathEnv) -> Self {
        Self {
            home: env.home.clone(),
            xdg_data_home: env.data_home(),
            ox_state_db: None,
        }
    }

    fn data_home(&self) -> Option<PathBuf> {
        if let Some(xdg) = &self.xdg_data_home {
            return Some(xdg.clone());
        }
        self.home
            .as_ref()
            .map(|home| home.join(".local").join("share"))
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
    let Some(db_path) = env.ox_state_db.clone().or_else(|| {
        env.data_home()
            .map(|dir| dir.join("oxide-code").join("state.sqlite"))
    }) else {
        report.skipped_sources.push(SkippedSource {
            source: TranscriptSource::Ox,
            reason: "OX_STATE_DB and data directory are unset".to_owned(),
        });
        return;
    };

    if !db_path.is_file() {
        report.skipped_sources.push(SkippedSource {
            source: TranscriptSource::Ox,
            reason: format!("state database not found at {}", db_path.display()),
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
        return Err("sessions table not present in state database".to_owned());
    }

    let session_cols = list_table_columns(conn, "sessions")
        .map_err(|err| format!("failed to inspect sessions columns: {err}"))?;
    let id_col = pick_column(&session_cols, &["id", "session_id"])
        .ok_or_else(|| "sessions table lacks an id column".to_owned())?;
    let ts_col = pick_column(&session_cols, &["updated_at", "modified_at", "created_at"])
        .ok_or_else(|| "sessions table lacks a timestamp column".to_owned())?;
    let title_col = pick_column(&session_cols, &["title", "summary", "name"]);

    let message_schema = if tables.contains("messages") {
        detect_message_schema(conn).ok().flatten()
    } else {
        None
    };

    let select_title = title_col.unwrap_or("''");
    let query = format!(
        "SELECT CAST({id_col} AS TEXT), CAST({ts_col} AS TEXT), \
         COALESCE(CAST({select_title} AS TEXT), '') FROM sessions"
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
            ))
        })
        .map_err(|err| format!("failed to read sessions: {err}"))?;

    for row in rows.flatten() {
        let (session_id, raw_ts, title) = row;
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
    session_col: &'static str,
    content_col: &'static str,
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
    let Some(session_col) = pick_column(&cols, &["session_id", "thread_id"]) else {
        return Ok(None);
    };
    let Some(content_col) = pick_column(&cols, &["content", "text", "body"]) else {
        return Ok(None);
    };
    Ok(Some(OxMessageSchema {
        session_col,
        content_col,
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
    let count_sql = format!(
        "SELECT COUNT(*) FROM messages WHERE CAST({} AS TEXT) = ?1",
        schema.session_col
    );
    let count_i64: i64 = conn.query_row(&count_sql, [session_id], |row| row.get(0))?;
    let count = usize::try_from(count_i64).unwrap_or(0);

    let excerpt_sql = format!(
        "SELECT CAST({} AS TEXT) FROM messages WHERE CAST({} AS TEXT) = ?1 \
         AND COALESCE(TRIM(CAST({} AS TEXT)), '') != '' LIMIT 1",
        schema.content_col, schema.session_col, schema.content_col
    );
    let excerpt = match conn.query_row(&excerpt_sql, [session_id], |row| row.get::<_, String>(0)) {
        Ok(text) => Some(text),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(err) => return Err(err),
    };

    Ok((count, excerpt))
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

    let search_root = opts
        .cwd
        .as_deref()
        .map(|cwd| {
            let canonical = fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
            projects_root.join(encode_claude_project_path(&canonical))
        })
        .filter(|dir| dir.is_dir())
        .unwrap_or(projects_root);

    let files = collect_jsonl_files(&search_root, 2);
    for path in files {
        if let Some(summary) = scan_jsonl_file(TranscriptSource::Claude, &path, opts) {
            report.transcripts.push(summary);
        }
    }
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

    for path in collect_jsonl_files(root, MAX_WALK_DEPTH) {
        if let Some(summary) = scan_jsonl_file(source, &path, opts) {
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

fn scan_jsonl_file(
    source: TranscriptSource,
    path: &Path,
    opts: &TranscriptScanOptions,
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
    let mut buf = Vec::new();

    for _ in 0..MAX_JSONL_LINES_PER_FILE {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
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
    use jiff::SignedDuration;
    use tempfile::TempDir;

    use super::*;

    fn create_ox_db(path: &Path, ts: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (id TEXT PRIMARY KEY, updated_at TEXT, title TEXT);
             CREATE TABLE messages (id INTEGER PRIMARY KEY, session_id TEXT, content TEXT);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO sessions (id, updated_at, title) VALUES (?1, ?2, ?3)",
            ["ox-session-1", ts, "Refactor parser"],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (session_id, content) VALUES (?1, ?2)",
            ["ox-session-1", "Tighten frontmatter validation rules."],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO messages (session_id, content) VALUES (?1, ?2)",
            ["ox-session-1", "Verified with cargo test."],
        )
        .unwrap();
    }

    #[test]
    fn scan_transcripts_discovers_ox_claude_codex_and_omp_sources() {
        let temp = TempDir::new().unwrap();
        let home = temp.path().join("home");
        let work = temp.path().join("work");
        fs::create_dir_all(&work).unwrap();

        let ox_db = temp.path().join("data/oxide-code/state.sqlite");
        create_ox_db(&ox_db, &Timestamp::now().to_string());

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
        fs::write(
            codex_dir.join("codex-1.jsonl"),
            concat!(
                r#"{"payload":{"content":[{"type":"input_text","text":"Investigate FTS5 ranking"}]}}"#,
                "\n"
            ),
        )
        .unwrap();

        let omp_dir = home.join(".omp/agent/sessions/workspace");
        fs::create_dir_all(&omp_dir).unwrap();
        fs::write(
            omp_dir.join("omp-1.jsonl"),
            concat!(r#"{"content":"Review graduation config defaults"}"#, "\n"),
        )
        .unwrap();

        let env = TranscriptEnv {
            home: Some(home),
            xdg_data_home: Some(temp.path().join("data")),
            ox_state_db: None,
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
            ox_state_db: Some(bad_db),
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
            ox_state_db: None,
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
            ox_state_db: None,
        };

        let report = scan_transcripts(&env, &TranscriptScanOptions::default());

        assert_eq!(report.transcripts.len(), 1);
        assert_eq!(report.transcripts[0].message_count, 2);
        assert_eq!(report.transcripts[0].excerpt, "Fallback text after message");
    }
}
