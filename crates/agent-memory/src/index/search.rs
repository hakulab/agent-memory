//! FTS5 trigram search, short-token `LIKE` fallback, and result decoding.

use std::fmt::Write as _;

use indoc::indoc;
use jiff::Timestamp;
use rusqlite::types::Value;
use rusqlite::{Connection, Row, params_from_iter};

use super::{SearchHit, SearchQuery};
use crate::error::{Error, Result};
use crate::model::{MemoryKind, MemoryScope, MemoryStatus};

const DEFAULT_SEARCH_LIMIT: usize = 20;
const MIN_TRIGRAM_CHARS: usize = 3;

const INDEXED_COLUMNS: [(&str, f64); 5] = [
    ("m.name", 10.0),
    ("m.description", 8.0),
    ("m.tags", 5.0),
    ("m.verify_symbols", 4.0),
    ("m.body", 1.0),
];

const SEARCH_FTS_SELECT_SQL: &str = indoc! {
    "
    SELECT m.slug, m.scope, m.kind, m.status, m.name, m.description,
           m.tags_json, m.updated_at, m.expires_at,
           -bm25(memories_fts, 10.0, 8.0, 5.0, 4.0, 1.0) AS score,
           snippet(memories_fts, -1, '[', ']', '...', 16) AS snippet
    FROM memories_fts
    JOIN memories m ON m.id = memories_fts.rowid
    "
};

const SEARCH_BROWSE_SELECT_SQL: &str = indoc! {
    "
    SELECT m.slug, m.scope, m.kind, m.status, m.name, m.description,
           m.tags_json, m.updated_at, m.expires_at,
           0.0 AS score, NULL AS snippet
    FROM memories m
    "
};

const SEARCH_LIKE_SELECT_PREFIX_SQL: &str = indoc! {
    "
    SELECT m.slug, m.scope, m.kind, m.status, m.name, m.description,
           m.tags_json, m.updated_at, m.expires_at,
           (
    "
};

const SEARCH_LIKE_FROM_SQL: &str = indoc! {
    "
    ) AS score, NULL AS snippet
    FROM memories m
    "
};

pub(super) fn search(conn: &Connection, query: &SearchQuery) -> Result<Vec<SearchHit>> {
    let limit = query.limit.unwrap_or(DEFAULT_SEARCH_LIMIT);
    if limit == 0 {
        return Ok(Vec::new());
    }

    let now = query.now.unwrap_or_else(Timestamp::now);
    let (sql, values) = build_search_sql(query, now.as_millisecond(), limit);

    let mut stmt = conn.prepare(&sql)?;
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

fn build_search_sql(query: &SearchQuery, now_ms: i64, limit: usize) -> (String, Vec<Value>) {
    let tokens: Vec<&str> = query.text.split_whitespace().collect();
    let has_text = !tokens.is_empty();

    let mut sql = String::new();
    let mut conditions: Vec<String> = Vec::new();
    let mut values: Vec<Value> = Vec::new();

    if !has_text {
        sql.push_str(SEARCH_BROWSE_SELECT_SQL);
    } else if tokens
        .iter()
        .all(|token| token.chars().count() >= MIN_TRIGRAM_CHARS)
    {
        sql.push_str(SEARCH_FTS_SELECT_SQL);
        conditions.push("memories_fts MATCH ?".to_owned());
        values.push(Value::Text(sanitize_fts5_query(&tokens)));
    } else {
        append_like_query(&mut sql, &mut conditions, &mut values, &tokens);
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
    push_in_condition(&mut conditions, &mut values, "m.status", &statuses);

    if !query.include_expired {
        conditions.push(
            "(m.status != 'active' OR m.expires_at_ms IS NULL OR m.expires_at_ms >= ?)".to_owned(),
        );
        values.push(Value::Integer(now_ms));
    }

    if !query.scopes.is_empty() {
        let scopes: Vec<&str> = query.scopes.iter().map(|s| s.as_str()).collect();
        push_in_condition(&mut conditions, &mut values, "m.scope", &scopes);
    }

    if !query.kinds.is_empty() {
        let kinds: Vec<&str> = query.kinds.iter().map(|k| k.as_str()).collect();
        push_in_condition(&mut conditions, &mut values, "m.kind", &kinds);
    }

    sql.push_str("WHERE ");
    for (idx, condition) in conditions.iter().enumerate() {
        if idx > 0 {
            sql.push_str(" AND ");
        }
        sql.push_str(condition);
    }
    sql.push('\n');

    if has_text {
        sql.push_str("ORDER BY score DESC, m.updated_at_ms DESC, m.slug ASC");
    } else {
        sql.push_str("ORDER BY m.updated_at_ms DESC, m.slug ASC");
    }

    if query.tags.is_empty() && query.include_expired {
        sql.push_str("\nLIMIT ?");
        values.push(Value::Integer(i64::try_from(limit).unwrap_or(i64::MAX)));
    }

    (sql, values)
}

fn sanitize_fts5_query(tokens: &[&str]) -> String {
    tokens
        .iter()
        .map(|token| {
            let escaped = token.replace('"', "\"\"");
            format!("\"{escaped}\"")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn append_like_query(
    sql: &mut String,
    conditions: &mut Vec<String>,
    values: &mut Vec<Value>,
    tokens: &[&str],
) {
    let mut param_indices = Vec::with_capacity(tokens.len());
    for token in tokens {
        values.push(Value::Text(like_pattern(token)));
        param_indices.push(values.len());
    }

    sql.push_str(SEARCH_LIKE_SELECT_PREFIX_SQL);
    for (token_idx, &param_idx) in param_indices.iter().enumerate() {
        if token_idx > 0 {
            sql.push_str(" + ");
        }
        sql.push('(');
        for (col_idx, (column, weight)) in INDEXED_COLUMNS.iter().enumerate() {
            if col_idx > 0 {
                sql.push_str(" + ");
            }
            _ = write!(
                sql,
                "CASE WHEN LOWER({column}) LIKE ?{param_idx} ESCAPE '\\' THEN {weight:.1} ELSE 0.0 END"
            );
        }
        sql.push(')');
    }
    sql.push('\n');
    sql.push_str(SEARCH_LIKE_FROM_SQL);

    for &param_idx in &param_indices {
        let predicates: Vec<String> = INDEXED_COLUMNS
            .iter()
            .map(|(column, _)| format!("LOWER({column}) LIKE ?{param_idx} ESCAPE '\\'"))
            .collect();
        let joined = predicates.join(" OR ");
        conditions.push(format!("({joined})"));
    }
}

fn like_pattern(token: &str) -> String {
    let mut pattern = String::with_capacity(token.len() + 2);
    pattern.push('%');
    // Match SQLite's built-in ASCII-only `LOWER(...)` so non-ASCII uppercase chars still match.
    for ch in token.to_ascii_lowercase().chars() {
        if matches!(ch, '\\' | '%' | '_') {
            pattern.push('\\');
        }
        pattern.push(ch);
    }
    pattern.push('%');
    pattern
}

fn push_in_condition(
    conditions: &mut Vec<String>,
    values: &mut Vec<Value>,
    column: &str,
    items: &[&str],
) {
    let placeholders = vec!["?"; items.len()].join(", ");
    conditions.push(format!("{column} IN ({placeholders})"));
    values.extend(items.iter().map(|item| Value::Text((*item).to_owned())));
}

struct RawHit {
    slug: String,
    scope: String,
    kind: String,
    status: String,
    name: String,
    description: String,
    tags_json: String,
    updated_at: String,
    expires_at: Option<String>,
    rank_score: f64,
    snippet: Option<String>,
}

fn read_raw_hit(row: &Row<'_>) -> rusqlite::Result<RawHit> {
    Ok(RawHit {
        slug: row.get(0)?,
        scope: row.get(1)?,
        kind: row.get(2)?,
        status: row.get(3)?,
        name: row.get(4)?,
        description: row.get(5)?,
        tags_json: row.get(6)?,
        updated_at: row.get(7)?,
        expires_at: row.get(8)?,
        rank_score: row.get(9)?,
        snippet: row.get(10)?,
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
    let expires_at = raw.expires_at.as_deref().map(parse_timestamp).transpose()?;

    if status == MemoryStatus::Active && expires_at.is_some_and(|exp| now >= exp) {
        if !include_expired {
            return Ok(None);
        }
        status = MemoryStatus::Expired;
    }

    Ok(Some(SearchHit {
        slug: raw.slug,
        scope,
        kind,
        status,
        name: raw.name,
        description: raw.description,
        tags,
        updated_at,
        expires_at,
        score: raw.rank_score,
        snippet: raw.snippet,
    }))
}

fn parse_timestamp(raw: &str) -> Result<Timestamp> {
    raw.parse()
        .map_err(|err| Error::InvalidFrontmatter(format!("invalid timestamp `{raw}`: {err}")))
}
