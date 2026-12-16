//! Rust pre-tokenization for FTS5 `unicode61` indexing and query parsing.

use std::collections::HashSet;

/// Parsed search query split into FTS5 term groups and raw highlight terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParsedQuery {
    pub groups: Vec<QueryTermGroup>,
    pub highlight_terms: Vec<String>,
}

/// A single lexical term group used in FTS5 AND / OR queries and coverage scoring.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct QueryTermGroup {
    pub raw_term: String,
    pub fts_token: String,
}

/// Pre-tokenizes arbitrary Markdown or metadata text for FTS5 `unicode61`.
///
/// - CJK runs emit every unigram and overlapping bigram.
/// - Alphanumeric and code-identifier runs emit the lowercased original token
///   (which `unicode61` already splits on connectors `_`, `-`, `/`, `:`, `.`)
///   alongside deduplicated `camelCase` / `PascalCase` / acronym subtokens
///   not already produced by connector splitting.
pub(super) fn tokenize_for_index(text: &str) -> String {
    let mut tokens = Vec::new();
    for segment in split_runs(text) {
        match segment {
            Run::Cjk(run) => emit_cjk_index_tokens(run, &mut tokens),
            Run::Ident(run) => emit_ident_index_tokens(run, &mut tokens),
        }
    }
    tokens.join(" ")
}

/// Parses a user query string into FTS5 term groups and highlight terms.
pub(super) fn parse_query_groups(query: &str) -> ParsedQuery {
    let mut groups = Vec::new();
    let mut seen_fts = HashSet::new();
    let mut highlight_terms = Vec::new();
    let mut seen_highlights = HashSet::new();

    for word in query.split_whitespace() {
        for segment in split_runs(word) {
            match segment {
                Run::Cjk(run) => {
                    push_unique(&mut highlight_terms, &mut seen_highlights, run.to_owned());
                    emit_cjk_query_groups(run, &mut groups, &mut seen_fts);
                }
                Run::Ident(run) => {
                    let lowered = run.to_lowercase();
                    push_unique(&mut highlight_terms, &mut seen_highlights, lowered.clone());
                    push_query_group(lowered, &mut groups, &mut seen_fts);
                }
            }
        }
    }

    ParsedQuery {
        groups,
        highlight_terms,
    }
}

enum Run<'a> {
    Cjk(&'a str),
    Ident(&'a str),
}

fn split_runs(text: &str) -> Vec<Run<'_>> {
    let mut runs = Vec::new();
    let mut iter = text.char_indices().peekable();

    while let Some(&(start, ch)) = iter.peek() {
        if is_cjk(ch) {
            let mut end = start + ch.len_utf8();
            iter.next();
            while let Some(&(idx, next_ch)) = iter.peek() {
                if !is_cjk(next_ch) {
                    break;
                }
                end = idx + next_ch.len_utf8();
                iter.next();
            }
            runs.push(Run::Cjk(&text[start..end]));
        } else if is_ident_char(ch) {
            let mut end = start + ch.len_utf8();
            iter.next();
            while let Some(&(idx, next_ch)) = iter.peek() {
                if !is_ident_char(next_ch) {
                    break;
                }
                end = idx + next_ch.len_utf8();
                iter.next();
            }
            let trimmed = text[start..end].trim_matches(|c: char| !c.is_alphanumeric());
            if !trimmed.is_empty() {
                runs.push(Run::Ident(trimmed));
            }
        } else {
            iter.next();
        }
    }

    runs
}

fn emit_cjk_index_tokens(run: &str, tokens: &mut Vec<String>) {
    let chars: Vec<char> = run.chars().collect();
    for &ch in &chars {
        tokens.push(ch.to_string());
    }
    for pair in chars.windows(2) {
        let first = pair[0];
        let second = pair[1];
        tokens.push(format!("{first}{second}"));
    }
}

fn emit_ident_index_tokens(run: &str, tokens: &mut Vec<String>) {
    tokens.push(run.to_lowercase());

    let mut seen: Option<Vec<String>> = None;
    for part in run
        .split(is_ident_connector)
        .filter(|part| !part.is_empty())
    {
        let subtokens = split_camel_case(part);
        if subtokens.len() <= 1 {
            continue;
        }
        let seen = seen.get_or_insert_with(|| {
            run.split(is_ident_connector)
                .filter(|segment| !segment.is_empty())
                .map(str::to_lowercase)
                .collect()
        });
        for subtoken in subtokens {
            let lowered = subtoken.to_lowercase();
            if !seen.contains(&lowered) {
                seen.push(lowered.clone());
                tokens.push(lowered);
            }
        }
    }
}

fn split_camel_case(segment: &str) -> Vec<&str> {
    let chars: Vec<(usize, char)> = segment.char_indices().collect();
    if chars.len() <= 1 {
        return vec![segment];
    }

    let mut parts = Vec::new();
    let mut start = 0;

    for idx in 1..chars.len() {
        let prev = chars[idx - 1].1;
        let (byte_pos, curr) = chars[idx];
        let next = chars.get(idx + 1).map(|&(_, ch)| ch);

        let lower_or_digit_to_upper =
            (prev.is_lowercase() || prev.is_numeric()) && curr.is_uppercase();
        let acronym_end =
            prev.is_uppercase() && curr.is_uppercase() && next.is_some_and(char::is_lowercase);

        if lower_or_digit_to_upper || acronym_end {
            parts.push(&segment[start..byte_pos]);
            start = byte_pos;
        }
    }

    parts.push(&segment[start..]);
    parts
}

fn emit_cjk_query_groups(
    run: &str,
    groups: &mut Vec<QueryTermGroup>,
    seen_fts: &mut HashSet<String>,
) {
    let chars: Vec<char> = run.chars().collect();
    if chars.len() <= 2 {
        push_query_group(run.to_owned(), groups, seen_fts);
        return;
    }

    for pair in chars.windows(2) {
        let first = pair[0];
        let second = pair[1];
        push_query_group(format!("{first}{second}"), groups, seen_fts);
    }
}

fn push_query_group(
    raw_term: String,
    groups: &mut Vec<QueryTermGroup>,
    seen_fts: &mut HashSet<String>,
) {
    let fts_token = quote_fts5_token(&raw_term);
    if seen_fts.insert(fts_token.clone()) {
        groups.push(QueryTermGroup {
            raw_term,
            fts_token,
        });
    }
}

fn push_unique(target: &mut Vec<String>, seen: &mut HashSet<String>, value: String) {
    if seen.insert(value.clone()) {
        target.push(value);
    }
}

fn quote_fts5_token(token: &str) -> String {
    let escaped = token.replace('"', "\"\"");
    format!("\"{escaped}\"")
}

fn is_ident_char(ch: char) -> bool {
    !is_cjk(ch) && (ch.is_alphanumeric() || is_ident_connector(ch))
}

pub(super) fn is_ident_connector(ch: char) -> bool {
    matches!(ch, '_' | '-' | '/' | ':' | '.')
}

pub(super) fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x1100..=0x11FF
            | 0x3041..=0x3096
            | 0x309D..=0x309F
            | 0x30A1..=0x30FA
            | 0x30FC..=0x30FF
            | 0x3130..=0x318F
            | 0x31F0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2EBEF
            | 0x30000..=0x3134F
    )
}
