//! Unified pre-tokenized FTS5 `unicode61` search, ranking, and raw Markdown snippet extraction.

use std::collections::HashSet;

use indoc::indoc;
use jiff::Timestamp;
use rusqlite::{Connection, Row, params};

use super::tokenize::{self, ParsedQuery, QueryTermGroup};
use super::{SearchHit, SearchQuery};
use crate::error::{Error, Result};
use crate::markdown::sanitize_inline;
use crate::model::{MemoryKind, MemoryScope};

const DEFAULT_SEARCH_LIMIT: usize = 20;
const MIN_BM25_SCORE: f64 = 1e-6;
const RECENCY_FLOOR: f64 = 0.85;
const RECENCY_WEIGHT: f64 = 0.15;
const RECENCY_HALF_LIFE_DAYS: f64 = 90.0;
const SECS_PER_DAY: f64 = 86_400.0;
const BACKFILL_SCORE_RATIO: f64 = 0.99;
const SNIPPET_CONTEXT_CHARS: usize = 60;

const SEARCH_FTS_SQL: &str = indoc! {"
    SELECT m.slug, m.scope, m.kind, m.name, m.description,
           m.tags_json, m.body, m.updated_at, m.updated_at_ms,
           -bm25(memories_fts, 10.0, 8.0, 5.0, 1.0) AS score
    FROM memories_fts
    JOIN memories m ON m.id = memories_fts.rowid
    WHERE memories_fts MATCH ?1
      AND (?2 IS NULL OR m.scope IN (SELECT value FROM json_each(?2)))
      AND (?3 IS NULL OR m.kind IN (SELECT value FROM json_each(?3)))
"};

const SEARCH_BROWSE_SQL: &str = indoc! {"
    SELECT m.slug, m.scope, m.kind, m.name, m.description,
           m.tags_json, m.updated_at
    FROM memories m
    WHERE (?1 IS NULL OR m.scope IN (SELECT value FROM json_each(?1)))
      AND (?2 IS NULL OR m.kind IN (SELECT value FROM json_each(?2)))
    ORDER BY m.updated_at_ms DESC, m.slug ASC, CASE m.scope WHEN 'project' THEN 0 ELSE 1 END ASC
    LIMIT ?3
"};

struct EncodedFilters {
    scopes_json: Option<String>,
    kinds_json: Option<String>,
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

struct RawFtsRow {
    meta: RawHitMeta,
    body: String,
    updated_at_ms: i64,
    score: f64,
}

struct ScoredHit {
    hit: SearchHit,
    updated_at_ms: i64,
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

    if query.text.trim().is_empty() {
        return search_browse(conn, &filters, &query.tags, limit);
    }

    let parsed = tokenize::parse_query_groups(&query.text);
    if parsed.groups.is_empty() {
        return Ok(Vec::new());
    }

    search_fts(conn, &parsed, &filters, &query.tags, limit)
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
    let mut stmt = conn.prepare(SEARCH_BROWSE_SQL)?;
    let rows = stmt.query_map(
        params![filters.scopes_json, filters.kinds_json, limit_param],
        read_browse_row,
    )?;

    let mut hits = Vec::new();
    for row in rows {
        let meta = row?;
        let Some(tags) = parse_matching_tags(&meta.tags_json, required_tags)? else {
            continue;
        };
        hits.push(build_search_hit(meta, tags, 0.0, None)?);
        if hits.len() >= limit {
            break;
        }
    }

    Ok(hits)
}

fn search_fts(
    conn: &Connection,
    parsed: &ParsedQuery,
    filters: &EncodedFilters,
    required_tags: &[String],
    limit: usize,
) -> Result<Vec<SearchHit>> {
    let now_ms = Timestamp::now().as_millisecond();
    let and_query = join_fts_groups(&parsed.groups, " AND ");
    let and_rows = query_fts_rows(conn, &and_query, filters)?;

    let mut and_hits = Vec::new();
    for row in and_rows {
        let Some(tags) = parse_matching_tags(&row.meta.tags_json, required_tags)? else {
            continue;
        };
        let decay = recency_decay(now_ms, row.updated_at_ms);
        let score = row.score.max(MIN_BM25_SCORE) * decay;
        let snippet = extract_snippet(&row.body, &row.meta.description, &row.meta.name, parsed);
        let hit = build_search_hit(row.meta, tags, score, snippet)?;
        and_hits.push(ScoredHit {
            hit,
            updated_at_ms: row.updated_at_ms,
        });
    }

    sort_scored_hits(&mut and_hits);
    and_hits.truncate(limit);

    if and_hits.len() < limit && parsed.groups.len() > 1 {
        let or_query = join_fts_groups(&parsed.groups, " OR ");
        let or_rows = query_fts_rows(conn, &or_query, filters)?;
        let mut or_hits = Vec::new();
        {
            let seen: HashSet<(&str, &str)> = and_hits
                .iter()
                .map(|entry| (entry.hit.scope.as_str(), entry.hit.slug.as_str()))
                .collect();

            for row in or_rows {
                if seen.contains(&(row.meta.scope.as_str(), row.meta.slug.as_str())) {
                    continue;
                }
                let Some(tags) = parse_matching_tags(&row.meta.tags_json, required_tags)? else {
                    continue;
                };
                let coverage = compute_coverage(&row.meta, &tags, &row.body, &parsed.groups);
                let decay = recency_decay(now_ms, row.updated_at_ms);
                let rank_score = row.score.max(MIN_BM25_SCORE) * coverage * decay;
                let snippet =
                    extract_snippet(&row.body, &row.meta.description, &row.meta.name, parsed);
                let hit = build_search_hit(row.meta, tags, rank_score, snippet)?;
                or_hits.push(ScoredHit {
                    hit,
                    updated_at_ms: row.updated_at_ms,
                });
            }
        }

        sort_scored_hits(&mut or_hits);
        or_hits.truncate(limit - and_hits.len());
        clamp_backfill_scores(&and_hits, &mut or_hits);
        and_hits.extend(or_hits);
    }

    Ok(and_hits.into_iter().map(|entry| entry.hit).collect())
}

fn sql_limit(required_tags: &[String], limit: usize) -> i64 {
    if required_tags.is_empty() {
        i64::try_from(limit).unwrap_or(i64::MAX)
    } else {
        -1
    }
}

fn read_browse_row(row: &Row<'_>) -> rusqlite::Result<RawHitMeta> {
    Ok(RawHitMeta {
        slug: row.get(0)?,
        scope: row.get(1)?,
        kind: row.get(2)?,
        name: row.get(3)?,
        description: row.get(4)?,
        tags_json: row.get(5)?,
        updated_at: row.get(6)?,
    })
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

fn join_fts_groups(groups: &[QueryTermGroup], operator: &str) -> String {
    groups
        .iter()
        .map(|group| group.fts_token.as_str())
        .collect::<Vec<_>>()
        .join(operator)
}

fn query_fts_rows(
    conn: &Connection,
    fts_query: &str,
    filters: &EncodedFilters,
) -> Result<Vec<RawFtsRow>> {
    let mut stmt = conn.prepare(SEARCH_FTS_SQL)?;
    let rows = stmt.query_map(
        params![fts_query, filters.scopes_json, filters.kinds_json],
        read_fts_row,
    )?;

    let mut result = Vec::new();
    for row in rows {
        result.push(row?);
    }
    Ok(result)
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
            updated_at: row.get(7)?,
        },
        body: row.get(6)?,
        updated_at_ms: row.get(8)?,
        score: row.get(9)?,
    })
}

fn recency_decay(now_ms: i64, updated_at_ms: i64) -> f64 {
    let age_ms = now_ms.saturating_sub(updated_at_ms).max(0);
    let age_secs = u32::try_from(age_ms / 1_000).unwrap_or(u32::MAX);
    let age_days = f64::from(age_secs) / SECS_PER_DAY;
    RECENCY_FLOOR + RECENCY_WEIGHT * 0.5_f64.powf(age_days / RECENCY_HALF_LIFE_DAYS)
}

fn extract_snippet(
    body: &str,
    description: &str,
    name: &str,
    parsed: &ParsedQuery,
) -> Option<String> {
    for field in [body, description, name] {
        if let Some(snippet) = extract_field_snippet(field, parsed) {
            return Some(snippet);
        }
    }
    None
}

fn extract_field_snippet(raw: &str, parsed: &ParsedQuery) -> Option<String> {
    let collapsed = sanitize_inline(raw);
    if collapsed.is_empty() {
        return None;
    }

    let (match_start, match_end) = find_match_span(&collapsed, parsed)?;
    let window_start = retreat_chars(&collapsed, match_start, SNIPPET_CONTEXT_CHARS);
    let window_end = advance_chars(&collapsed, match_end, SNIPPET_CONTEXT_CHARS);

    let prefix = if window_start > 0 { "..." } else { "" };
    let suffix = if window_end < collapsed.len() {
        "..."
    } else {
        ""
    };
    let before = &collapsed[window_start..match_start];
    let matched = &collapsed[match_start..match_end];
    let after = &collapsed[match_end..window_end];

    Some(format!("{prefix}{before}[{matched}]{after}{suffix}"))
}

fn find_match_span(collapsed: &str, parsed: &ParsedQuery) -> Option<(usize, usize)> {
    let mut lowered = String::with_capacity(collapsed.len());
    let mut byte_map: Vec<(usize, usize)> = Vec::with_capacity(collapsed.len());

    for (start, ch) in collapsed.char_indices() {
        let end = start + ch.len_utf8();
        for lower_ch in ch.to_lowercase() {
            let lower_len = lower_ch.len_utf8();
            lowered.push(lower_ch);
            for _ in 0..lower_len {
                byte_map.push((start, end));
            }
        }
    }

    if let Some(span) = find_best_needle_span(
        &lowered,
        &byte_map,
        parsed.highlight_terms.iter().map(String::as_str),
    ) {
        return Some(span);
    }

    find_merged_group_span(&lowered, &byte_map, &parsed.groups)
}

fn find_best_needle_span<'a>(
    lowered: &str,
    byte_map: &[(usize, usize)],
    needles: impl Iterator<Item = &'a str>,
) -> Option<(usize, usize)> {
    let mut best: Option<(bool, usize, usize)> = None;
    for needle in needles {
        let Some((pos, bounded)) = find_needle_pos(lowered, needle) else {
            continue;
        };
        let orig_start = byte_map[pos].0;
        let orig_end = byte_map[pos + needle.len() - 1].1;
        let is_better = match best {
            None => true,
            Some((best_bounded, best_start, best_end)) => {
                (bounded && !best_bounded)
                    || (bounded == best_bounded
                        && (orig_start < best_start
                            || (orig_start == best_start && orig_end > best_end)))
            }
        };
        if is_better {
            best = Some((bounded, orig_start, orig_end));
        }
    }
    best.map(|(_, start, end)| (start, end))
}

fn find_merged_group_span(
    lowered: &str,
    byte_map: &[(usize, usize)],
    groups: &[QueryTermGroup],
) -> Option<(usize, usize)> {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for group in groups {
        if let Some((pos, _)) = find_needle_pos(lowered, &group.raw_term) {
            let orig_start = byte_map[pos].0;
            let orig_end = byte_map[pos + group.raw_term.len() - 1].1;
            spans.push((orig_start, orig_end));
        }
    }
    if spans.is_empty() {
        return None;
    }

    spans.sort_unstable();
    let (start, mut end) = spans[0];
    for (next_start, next_end) in spans.into_iter().skip(1) {
        if next_start <= end {
            end = end.max(next_end);
        } else {
            break;
        }
    }
    Some((start, end))
}

fn find_needle_pos(lowered: &str, needle: &str) -> Option<(usize, bool)> {
    let step = needle
        .chars()
        .next()
        .expect("search needle must be non-empty")
        .len_utf8();
    let mut fallback = None;
    let mut offset = 0;
    while let Some(rel) = lowered[offset..].find(needle) {
        let pos = offset + rel;
        let end = pos + needle.len();
        if is_word_bounded(lowered, pos, end) {
            return Some((pos, true));
        }
        if fallback.is_none() {
            fallback = Some((pos, false));
        }
        offset = pos + step;
    }
    fallback
}

fn is_word_bounded(text: &str, start: usize, end: usize) -> bool {
    is_word_boundary(text[..start].chars().next_back())
        && is_word_boundary(text[end..].chars().next())
}

fn is_word_boundary(ch: Option<char>) -> bool {
    ch.is_none_or(|c| !c.is_alphanumeric() || tokenize::is_cjk(c))
}

fn retreat_chars(text: &str, byte_pos: usize, count: usize) -> usize {
    text[..byte_pos]
        .char_indices()
        .rev()
        .nth(count.saturating_sub(1))
        .map_or(0, |(idx, _)| idx)
}

fn advance_chars(text: &str, byte_pos: usize, count: usize) -> usize {
    text[byte_pos..]
        .char_indices()
        .nth(count)
        .map_or(text.len(), |(idx, _)| byte_pos + idx)
}

fn sort_scored_hits(hits: &mut [ScoredHit]) {
    hits.sort_by(|a, b| {
        b.hit
            .score
            .total_cmp(&a.hit.score)
            .then_with(|| b.updated_at_ms.cmp(&a.updated_at_ms))
            .then_with(|| a.hit.slug.cmp(&b.hit.slug))
            .then_with(|| scope_rank(a.hit.scope).cmp(&scope_rank(b.hit.scope)))
    });
}

const fn scope_rank(scope: MemoryScope) -> u8 {
    match scope {
        MemoryScope::Project => 0,
        MemoryScope::User => 1,
    }
}

fn compute_coverage(
    meta: &RawHitMeta,
    tags: &[String],
    body: &str,
    groups: &[QueryTermGroup],
) -> f64 {
    let tags_text = tags.join(" ");
    let fields = [
        meta.name.as_str(),
        meta.description.as_str(),
        tags_text.as_str(),
        body,
    ];
    let mut doc_tokens = HashSet::new();
    for field in fields {
        for token in tokenize::tokenize_for_index(field).split_whitespace() {
            doc_tokens.insert(token.to_owned());
            if token.chars().any(tokenize::is_ident_connector) {
                for part in token
                    .split(tokenize::is_ident_connector)
                    .filter(|part| !part.is_empty())
                {
                    doc_tokens.insert(part.to_owned());
                }
            }
        }
    }
    let lowered_fields: Vec<String> = fields.iter().map(|field| field.to_lowercase()).collect();

    let matched = groups
        .iter()
        .filter(|group| {
            doc_tokens.contains(&group.raw_term)
                || (group.raw_term.chars().any(tokenize::is_ident_connector)
                    && lowered_fields.iter().any(|field| {
                        find_needle_pos(field, &group.raw_term).is_some_and(|(_, bounded)| bounded)
                    }))
        })
        .count()
        .max(1);
    let matched_f64 = f64::from(u32::try_from(matched).unwrap_or(u32::MAX));
    let total_f64 = f64::from(u32::try_from(groups.len()).unwrap_or(u32::MAX));
    matched_f64 / total_f64
}

fn clamp_backfill_scores(and_hits: &[ScoredHit], or_hits: &mut [ScoredHit]) {
    let Some(min_and_score) = and_hits.last().map(|entry| entry.hit.score) else {
        return;
    };
    let Some(max_or_score) = or_hits.first().map(|entry| entry.hit.score) else {
        return;
    };
    if max_or_score < min_and_score {
        return;
    }

    let scale = (min_and_score * BACKFILL_SCORE_RATIO) / max_or_score;
    for entry in or_hits {
        entry.hit.score *= scale;
    }
}
