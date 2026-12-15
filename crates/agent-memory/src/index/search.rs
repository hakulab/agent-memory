//! FTS5 trigram search, short-token substring fallback, and result decoding.

use indoc::indoc;
use jiff::Timestamp;
use rusqlite::{Connection, Row, params};

use super::{SearchHit, SearchQuery};
use crate::error::{Error, Result};
use crate::model::{MemoryKind, MemoryScope};

const DEFAULT_SEARCH_LIMIT: usize = 20;
const MIN_TRIGRAM_CHARS: usize = 3;

const SEARCH_FTS_SQL: &str = indoc! {"
    SELECT m.slug, m.scope, m.kind, m.name, m.description,
           m.tags_json, m.updated_at,
           -bm25(memories_fts, 10.0, 8.0, 5.0, 1.0) AS score,
           snippet(memories_fts, -1, '[', ']', '...', 16) AS snippet
    FROM memories_fts
    JOIN memories m ON m.id = memories_fts.rowid
    WHERE memories_fts MATCH ?1
      AND (?2 IS NULL OR m.scope IN (SELECT value FROM json_each(?2)))
      AND (?3 IS NULL OR m.kind IN (SELECT value FROM json_each(?3)))
    ORDER BY score DESC, m.updated_at_ms DESC, m.slug ASC
    LIMIT ?4
"};

const SEARCH_SCAN_SQL: &str = indoc! {"
    SELECT m.slug, m.scope, m.kind, m.name, m.description,
           m.tags, m.tags_json, m.body, m.updated_at, m.updated_at_ms
    FROM memories m
    WHERE (?1 IS NULL OR m.scope IN (SELECT value FROM json_each(?1)))
      AND (?2 IS NULL OR m.kind IN (SELECT value FROM json_each(?2)))
    ORDER BY m.updated_at_ms DESC, m.slug ASC
    LIMIT ?3
"};

struct EncodedFilters {
    scopes_json: Option<String>,
    kinds_json: Option<String>,
}

pub(super) fn search(conn: &Connection, query: &SearchQuery) -> Result<Vec<SearchHit>> {
    let limit = query.limit.unwrap_or(DEFAULT_SEARCH_LIMIT);
    if limit == 0 {
        return Ok(Vec::new());
    }

    let filters = EncodedFilters {
        scopes_json: encode_filter_json(&query.scopes, |scope| scope.as_str())?,
        kinds_json: encode_filter_json(&query.kinds, |kind| kind.as_str())?,
    };
    let tokens: Vec<&str> = query.text.split_whitespace().collect();

    if tokens.is_empty() {
        search_browse(conn, &filters, &query.tags, limit)
    } else if tokens
        .iter()
        .all(|token| token.chars().count() >= MIN_TRIGRAM_CHARS)
    {
        search_fts(conn, &tokens, &filters, &query.tags, limit)
    } else {
        search_short_tokens(conn, &tokens, &filters, &query.tags, limit)
    }
}

fn encode_filter_json<T>(items: &[T], as_str: impl Fn(&T) -> &str) -> Result<Option<String>> {
    if items.is_empty() {
        return Ok(None);
    }

    let values: Vec<&str> = items.iter().map(as_str).collect();
    Ok(Some(serde_json::to_string(&values)?))
}

fn search_browse(
    conn: &Connection,
    filters: &EncodedFilters,
    required_tags: &[String],
    limit: usize,
) -> Result<Vec<SearchHit>> {
    let limit_param = sql_limit(required_tags, limit);
    let mut stmt = conn.prepare(SEARCH_SCAN_SQL)?;
    let rows = stmt.query_map(
        params![filters.scopes_json, filters.kinds_json, limit_param],
        read_scan_row,
    )?;

    let mut hits = Vec::new();
    for row in rows {
        let raw = row?;
        let Some(hit) = decode_search_hit(raw.meta, 0.0, None, required_tags)? else {
            continue;
        };
        hits.push(hit);
        if hits.len() >= limit {
            break;
        }
    }

    Ok(hits)
}

fn search_fts(
    conn: &Connection,
    tokens: &[&str],
    filters: &EncodedFilters,
    required_tags: &[String],
    limit: usize,
) -> Result<Vec<SearchHit>> {
    let fts_query = sanitize_fts5_query(tokens);
    let limit_param = sql_limit(required_tags, limit);
    let mut stmt = conn.prepare(SEARCH_FTS_SQL)?;
    let rows = stmt.query_map(
        params![
            fts_query,
            filters.scopes_json,
            filters.kinds_json,
            limit_param,
        ],
        read_fts_row,
    )?;

    let mut hits = Vec::new();
    for row in rows {
        let raw = row?;
        let Some(hit) = decode_search_hit(raw.meta, raw.score, raw.snippet, required_tags)? else {
            continue;
        };
        hits.push(hit);
        if hits.len() >= limit {
            break;
        }
    }

    Ok(hits)
}

fn search_short_tokens(
    conn: &Connection,
    tokens: &[&str],
    filters: &EncodedFilters,
    required_tags: &[String],
    limit: usize,
) -> Result<Vec<SearchHit>> {
    let lowered_tokens: Vec<String> = tokens.iter().map(|token| token.to_lowercase()).collect();
    let mut stmt = conn.prepare(SEARCH_SCAN_SQL)?;
    let rows = stmt.query_map(
        params![filters.scopes_json, filters.kinds_json, -1_i64],
        read_scan_row,
    )?;

    let mut scored: Vec<(SearchHit, i64)> = Vec::new();
    for row in rows {
        let raw = row?;
        let Some(tags) = parse_matching_tags(&raw.meta.tags_json, required_tags)? else {
            continue;
        };
        let Some(score) = score_short_tokens(
            &lowered_tokens,
            &raw.meta.name,
            &raw.meta.description,
            &raw.tags,
            &raw.body,
        ) else {
            continue;
        };
        let hit = build_search_hit(raw.meta, tags, score, None)?;
        scored.push((hit, raw.updated_at_ms));
    }

    scored.sort_by(|a, b| {
        b.0.score
            .total_cmp(&a.0.score)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| a.0.slug.cmp(&b.0.slug))
    });
    scored.truncate(limit);

    Ok(scored.into_iter().map(|(hit, _)| hit).collect())
}

fn sql_limit(required_tags: &[String], limit: usize) -> i64 {
    if required_tags.is_empty() {
        i64::try_from(limit).unwrap_or(i64::MAX)
    } else {
        -1
    }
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

fn score_short_tokens(
    lowered_tokens: &[String],
    name: &str,
    description: &str,
    tags: &str,
    body: &str,
) -> Option<f64> {
    let fields = [
        (name.to_lowercase(), 10.0),
        (description.to_lowercase(), 8.0),
        (tags.to_lowercase(), 5.0),
        (body.to_lowercase(), 1.0),
    ];

    let mut total_score = 0.0;
    for token in lowered_tokens {
        let mut token_score = 0.0;
        for (field, weight) in &fields {
            if field.contains(token.as_str()) {
                token_score += weight;
            }
        }
        if token_score == 0.0 {
            return None;
        }
        total_score += token_score;
    }

    Some(total_score)
}

struct RawHitMeta {
    slug: String,
    scope: String,
    kind: String,
    name: String,
    description: String,
    tags_json: String,
    updated_at: String,
}

struct RawScanRow {
    meta: RawHitMeta,
    tags: String,
    body: String,
    updated_at_ms: i64,
}

struct RawFtsRow {
    meta: RawHitMeta,
    score: f64,
    snippet: Option<String>,
}

fn read_scan_row(row: &Row<'_>) -> rusqlite::Result<RawScanRow> {
    Ok(RawScanRow {
        meta: RawHitMeta {
            slug: row.get(0)?,
            scope: row.get(1)?,
            kind: row.get(2)?,
            name: row.get(3)?,
            description: row.get(4)?,
            tags_json: row.get(6)?,
            updated_at: row.get(8)?,
        },
        tags: row.get(5)?,
        body: row.get(7)?,
        updated_at_ms: row.get(9)?,
    })
}

fn read_fts_row(row: &Row<'_>) -> rusqlite::Result<RawFtsRow> {
    Ok(RawFtsRow {
        meta: RawHitMeta {
            slug: row.get(0)?,
            scope: row.get(1)?,
            kind: row.get(2)?,
            name: row.get(3)?,
            description: row.get(4)?,
            tags_json: row.get(5)?,
            updated_at: row.get(6)?,
        },
        score: row.get(7)?,
        snippet: row.get(8)?,
    })
}

fn decode_search_hit(
    meta: RawHitMeta,
    score: f64,
    snippet: Option<String>,
    required_tags: &[String],
) -> Result<Option<SearchHit>> {
    let Some(tags) = parse_matching_tags(&meta.tags_json, required_tags)? else {
        return Ok(None);
    };

    Ok(Some(build_search_hit(meta, tags, score, snippet)?))
}

fn parse_matching_tags(tags_json: &str, required_tags: &[String]) -> Result<Option<Vec<String>>> {
    let tags: Vec<String> = serde_json::from_str(tags_json)?;
    if !required_tags
        .iter()
        .all(|required| tags.iter().any(|tag| tag == required))
    {
        return Ok(None);
    }

    Ok(Some(tags))
}

fn build_search_hit(
    meta: RawHitMeta,
    tags: Vec<String>,
    rank_score: f64,
    snippet: Option<String>,
) -> Result<SearchHit> {
    let scope: MemoryScope = meta.scope.parse()?;
    let kind: MemoryKind = meta.kind.parse()?;
    let updated_at = parse_timestamp(&meta.updated_at)?;

    Ok(SearchHit {
        slug: meta.slug,
        scope,
        kind,
        name: meta.name,
        description: meta.description,
        tags,
        updated_at,
        score: rank_score,
        snippet,
    })
}

fn parse_timestamp(raw: &str) -> Result<Timestamp> {
    raw.parse()
        .map_err(|err| Error::InvalidFrontmatter(format!("invalid timestamp `{raw}`: {err}")))
}
