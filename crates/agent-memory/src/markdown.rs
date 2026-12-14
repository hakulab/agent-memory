//! Markdown frontmatter parsing, rendering, slug normalization, and `MEMORY.md` generation.

use jiff::Timestamp;

use crate::error::{Error, Result};
use crate::model::{Frontmatter, Memory, MemoryScope, MemoryStatus};

/// Maximum number of lines allowed in a rendered `MEMORY.md` index.
pub const MAX_MEMORY_MD_LINES: usize = 150;

/// Maximum UTF-8 byte size allowed in a rendered `MEMORY.md` index.
pub const MAX_MEMORY_MD_BYTES: usize = 8192;

/// Soft advisory threshold in bytes above which a topic memory file is reported as oversized.
pub const OVERSIZED_MEMORY_BYTES: usize = 8192;

/// Converts arbitrary text into a lowercase ASCII hyphen-separated slug.
pub fn slugify(input: &str) -> String {
    let mut slug = String::with_capacity(input.len());
    let mut prev_hyphen = false;

    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_hyphen = false;
        } else if !prev_hyphen && !slug.is_empty() {
            slug.push('-');
            prev_hyphen = true;
        }
    }

    while slug.ends_with('-') {
        slug.pop();
    }

    slug
}

/// Validates that `slug` is non-empty lowercase ASCII `[a-z0-9-]` with no leading or trailing
/// hyphen, parent traversal, or path separators.
pub fn validate_slug(slug: &str) -> Result<()> {
    let valid = !slug.is_empty()
        && !slug.starts_with('-')
        && !slug.ends_with('-')
        && slug
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-');

    if valid {
        Ok(())
    } else {
        Err(Error::InvalidSlug(slug.to_owned()))
    }
}

/// Parses a memory Markdown document with YAML frontmatter and attaches its directory-derived
/// `scope`.
///
/// Handles LF and CRLF endings without rewriting body line endings, and stops frontmatter scanning
/// at the first closing `---` or `...` line so horizontal rules inside the body stay intact.
pub fn parse_memory(scope: MemoryScope, slug: &str, raw: &str) -> Result<Memory> {
    validate_slug(slug)?;

    let Some(rest) = raw
        .strip_prefix("---\r\n")
        .or_else(|| raw.strip_prefix("---\n"))
    else {
        return Err(Error::InvalidFrontmatter(
            "missing opening `---` frontmatter delimiter".to_owned(),
        ));
    };

    let (yaml, raw_body) = split_frontmatter(rest)?;
    let frontmatter: Frontmatter = serde_saphyr::from_str(yaml)?;
    let body = strip_single_leading_newline(raw_body).to_owned();

    Ok(Memory {
        slug: slug.to_owned(),
        scope,
        frontmatter,
        body,
    })
}

/// Renders a memory document as YAML frontmatter followed by its Markdown body.
pub fn render_memory(memory: &Memory) -> Result<String> {
    validate_slug(&memory.slug)?;

    let mut yaml = serde_saphyr::to_string(&memory.frontmatter)?;
    if !yaml.ends_with('\n') {
        yaml.push('\n');
    }

    let mut out = String::with_capacity(yaml.len() + memory.body.len() + 16);
    out.push_str("---\n");
    out.push_str(&yaml);
    out.push_str("---\n");
    if !memory.body.is_empty() {
        out.push('\n');
        out.push_str(&memory.body);
    }

    Ok(out)
}

/// Renders the compact `MEMORY.md` index for active memories, enforcing [`MAX_MEMORY_MD_LINES`]
/// and [`MAX_MEMORY_MD_BYTES`] (including any marker).
pub fn render_memory_md(memories: &[Memory], now: Timestamp) -> String {
    const HEADER: &str = "# Memory Index\n\n";
    const HEADER_LINES: usize = 2;

    let mut active: Vec<&Memory> = memories
        .iter()
        .filter(|memory| memory.effective_status(now) == MemoryStatus::Active)
        .collect();
    active.sort_by(|left, right| left.cmp_by_recency(right));

    if active.is_empty() {
        return format!("{HEADER}No active memories.\n");
    }

    let entries: Vec<String> = active
        .iter()
        .map(|memory| format_index_entry(memory))
        .collect();
    let total = entries.len();

    let total_bytes = HEADER.len() + entries.iter().map(|line| line.len() + 1).sum::<usize>();
    if HEADER_LINES + total <= MAX_MEMORY_MD_LINES && total_bytes <= MAX_MEMORY_MD_BYTES {
        let mut out = String::with_capacity(total_bytes);
        out.push_str(HEADER);
        for line in &entries {
            out.push_str(line);
            out.push('\n');
        }
        return out;
    }

    let mut best_kept = 0;
    let mut prefix_bytes = HEADER.len();

    for (index, line) in entries.iter().enumerate() {
        let candidate_kept = index + 1;
        let candidate_omitted = total - candidate_kept;
        let marker_len = truncation_marker(candidate_omitted).len();
        let next_bytes = prefix_bytes + line.len() + 1;
        let lines_needed = HEADER_LINES + candidate_kept + 1;

        if lines_needed <= MAX_MEMORY_MD_LINES && next_bytes + marker_len <= MAX_MEMORY_MD_BYTES {
            best_kept = candidate_kept;
            prefix_bytes = next_bytes;
        } else {
            break;
        }
    }

    let omitted = total - best_kept;
    let marker = truncation_marker(omitted);
    let mut out = String::with_capacity(prefix_bytes + marker.len());
    out.push_str(HEADER);
    for line in &entries[..best_kept] {
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(&marker);

    out
}

fn split_frontmatter(rest: &str) -> Result<(&str, &str)> {
    let mut cursor = 0;
    while let Some((line, next_cursor)) = peek_line(rest, cursor) {
        if matches!(line.trim_end(), "---" | "...") {
            return Ok((&rest[..cursor], &rest[next_cursor..]));
        }
        cursor = next_cursor;
    }

    Err(Error::InvalidFrontmatter(
        "missing closing `---` frontmatter delimiter".to_owned(),
    ))
}

fn peek_line(text: &str, cursor: usize) -> Option<(&str, usize)> {
    if cursor >= text.len() {
        return None;
    }
    let slice = &text[cursor..];
    if let Some(idx) = slice.find('\n') {
        let line = slice[..idx].strip_suffix('\r').unwrap_or(&slice[..idx]);
        Some((line, cursor + idx + 1))
    } else {
        let line = slice.strip_suffix('\r').unwrap_or(slice);
        Some((line, text.len()))
    }
}

fn strip_single_leading_newline(text: &str) -> &str {
    text.strip_prefix("\r\n")
        .or_else(|| text.strip_prefix('\n'))
        .unwrap_or(text)
}

fn format_index_entry(memory: &Memory) -> String {
    let name = escape_markdown_link_text(&sanitize_inline(&memory.frontmatter.name));
    let slug = &memory.slug;
    let kind = memory.frontmatter.kind;
    let description = sanitize_inline(&memory.frontmatter.description);
    format!("- **[{name}](memories/{slug}.md)** (`{kind}`): {description}")
}

fn escape_markdown_link_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '\\' | '[' | ']') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn sanitize_inline(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending_space = false;

    for ch in text.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(ch);
        }
    }

    out
}

fn truncation_marker(omitted: usize) -> String {
    format!("<!-- truncated: {omitted} more active memories omitted -->\n")
}

#[cfg(test)]
mod tests {
    use indoc::indoc;

    use super::*;
    use crate::model::{MemoryKind, VerifySpec};

    fn sample_memory(slug: &str, name: &str, description: &str, updated_at: Timestamp) -> Memory {
        Memory {
            slug: slug.to_owned(),
            scope: MemoryScope::Project,
            frontmatter: Frontmatter {
                name: name.to_owned(),
                description: description.to_owned(),
                kind: MemoryKind::Project,
                status: MemoryStatus::Active,
                tags: vec!["rust".to_owned(), "sqlite".to_owned()],
                updated_at,
                expires_at: None,
                superseded_by: None,
                verify: VerifySpec {
                    paths: vec!["crates/agent-memory/src/index.rs".to_owned()],
                    symbols: vec!["MemoryIndex".to_owned()],
                    commit: Some("abc1234".to_owned()),
                    verified_at: Some(updated_at),
                },
            },
            body: indoc! {"
                # Notes

                First paragraph.

                ---

                Second paragraph after a horizontal rule.
            "}
            .to_owned(),
        }
    }

    #[test]
    fn slugify_normalizes_punctuation_and_case() {
        let cases = [
            ("Cache Invalidation Policy", "cache-invalidation-policy"),
            ("  Leading & Trailing!!  ", "leading-trailing"),
            ("SQLite_FTS5/BM25", "sqlite-fts5-bm25"),
            ("---", ""),
        ];

        for (input, expected) in cases {
            let actual = slugify(input);

            assert_eq!(actual, expected, "unexpected slug for `{input}`");
        }
    }

    #[test]
    fn validate_slug_rejects_traversal_and_invalid_chars() {
        let valid = ["a", "cache-policy", "v2-fts5"];
        let invalid = [
            "",
            "-lead",
            "trail-",
            "Upper",
            "../escape",
            "a/b",
            "a\\b",
            "a.b",
        ];

        for slug in valid {
            assert!(validate_slug(slug).is_ok(), "expected `{slug}` to be valid");
        }
        for slug in invalid {
            assert!(
                matches!(validate_slug(slug), Err(Error::InvalidSlug(_))),
                "expected `{slug}` to be rejected"
            );
        }
    }

    #[test]
    fn round_trip_preserves_frontmatter_and_body_horizontal_rules() {
        let ts: Timestamp = "2026-02-01T10:30:00Z".parse().unwrap();
        let original = sample_memory("fts5-notes", "FTS5 Notes", "BM25 ranking", ts);

        let rendered = render_memory(&original).unwrap();
        let parsed = parse_memory(original.scope, &original.slug, &rendered).unwrap();
        let crlf = rendered.replace('\n', "\r\n");
        let parsed_crlf = parse_memory(original.scope, &original.slug, &crlf).unwrap();

        assert_eq!(parsed, original);
        assert_eq!(parsed_crlf.frontmatter, original.frontmatter);
        assert_eq!(parsed_crlf.body, original.body.replace('\n', "\r\n"));
        assert!(parsed.body.contains("\n---\n"));
        insta::assert_snapshot!(rendered, @r#"
        ---
        name: FTS5 Notes
        description: BM25 ranking
        kind: project
        status: active
        tags:
        - rust
        - sqlite
        updated_at: "2026-02-01T10:30:00Z"
        verify:
          paths:
          - crates/agent-memory/src/index.rs
          symbols:
          - MemoryIndex
          commit: abc1234
          verified_at: "2026-02-01T10:30:00Z"
        ---

        # Notes

        First paragraph.

        ---

        Second paragraph after a horizontal rule.
        "#);

        let ellipsis = rendered.replacen("\n---\n", "\n...\n", 1);
        let parsed_ellipsis = parse_memory(original.scope, &original.slug, &ellipsis).unwrap();
        assert_eq!(parsed_ellipsis, original);
    }

    #[test]
    fn minimal_frontmatter_omits_empty_optional_fields_and_round_trips() {
        let ts: Timestamp = "2026-02-01T10:30:00Z".parse().unwrap();
        let minimal = Memory {
            slug: "minimal-note".to_owned(),
            scope: MemoryScope::User,
            frontmatter: Frontmatter {
                name: "Minimal Note".to_owned(),
                description: "Compact YAML output".to_owned(),
                kind: MemoryKind::User,
                status: MemoryStatus::Active,
                tags: Vec::new(),
                updated_at: ts,
                expires_at: None,
                superseded_by: None,
                verify: VerifySpec::default(),
            },
            body: "Concise body.\n".to_owned(),
        };

        let rendered = render_memory(&minimal).unwrap();
        let parsed = parse_memory(MemoryScope::User, &minimal.slug, &rendered).unwrap();

        assert_eq!(parsed, minimal);
        insta::assert_snapshot!(rendered, @r#"
        ---
        name: Minimal Note
        description: Compact YAML output
        kind: user
        status: active
        updated_at: "2026-02-01T10:30:00Z"
        ---

        Concise body.
        "#);
    }

    #[test]
    fn parse_memory_defaults_omitted_kind_and_status() {
        let raw = indoc! {r#"
            ---
            name: Hand-Authored Note
            description: Omits kind and status
            updated_at: "2026-02-01T10:30:00Z"
            ---

            Body text.
        "#};

        let parsed = parse_memory(MemoryScope::Project, "hand-authored", raw).unwrap();

        assert_eq!(parsed.frontmatter.kind, MemoryKind::Project);
        assert_eq!(parsed.frontmatter.status, MemoryStatus::Active);
        assert_eq!(parsed.body, "Body text.\n");
    }

    #[test]
    fn parse_memory_rejects_missing_delimiters_invalid_yaml_and_bad_slug() {
        assert!(matches!(
            parse_memory(MemoryScope::Project, "Bad/Slug", "---\n---\n"),
            Err(Error::InvalidSlug(_))
        ));
        assert!(matches!(
            parse_memory(MemoryScope::Project, "valid", "no opening delimiter\n"),
            Err(Error::InvalidFrontmatter(_))
        ));
        assert!(matches!(
            parse_memory(MemoryScope::Project, "valid", "---\nname: unclosed\n"),
            Err(Error::InvalidFrontmatter(_))
        ));
        assert!(matches!(
            parse_memory(
                MemoryScope::Project,
                "valid",
                "---\nnot: valid: yaml\n---\n"
            ),
            Err(Error::Yaml(_))
        ));
    }

    #[test]
    fn render_memory_md_handles_empty_active_list_and_escapes_brackets() {
        let ts: Timestamp = "2026-03-01T00:00:00Z".parse().unwrap();

        let empty = render_memory_md(&[], ts);
        assert_eq!(empty, "# Memory Index\n\nNo active memories.\n");

        let memory = sample_memory(
            "brackets",
            r"Use \[Result] & C:\path",
            "Escape link text",
            ts,
        );
        let rendered = render_memory_md(&[memory], ts);
        assert!(rendered.contains(r"- **[Use \\\[Result\] & C:\\path](memories/brackets.md)**"));
    }

    #[test]
    fn render_memory_md_filters_sorts_and_enforces_line_cap() {
        let base: Timestamp = "2026-03-01T00:00:00Z".parse().unwrap();
        let mut memories = Vec::new();
        for idx in 0..170 {
            let ts = base
                .checked_add(jiff::SignedDuration::from_secs(idx))
                .unwrap();
            memories.push(sample_memory(
                &format!("m-{idx:03}"),
                &format!("M{idx}"),
                "ok",
                ts,
            ));
        }

        let mut stale = sample_memory("stale-entry", "Stale", "Should be omitted", base);
        stale.frontmatter.status = MemoryStatus::Stale;
        memories.push(stale);

        let mut expired = sample_memory("expired-entry", "Expired", "Should be omitted", base);
        expired.frontmatter.expires_at = Some(base);
        memories.push(expired);

        let now = base
            .checked_add(jiff::SignedDuration::from_secs(500))
            .unwrap();

        let rendered = render_memory_md(&memories, now);

        assert_eq!(rendered.lines().count(), MAX_MEMORY_MD_LINES);
        assert!(rendered.len() <= MAX_MEMORY_MD_BYTES);
        assert!(rendered.contains("m-169.md"));
        assert!(!rendered.contains("stale-entry"));
        assert!(!rendered.contains("expired-entry"));
        assert!(rendered.ends_with("<!-- truncated: 23 more active memories omitted -->\n"));
    }

    #[test]
    fn render_memory_md_enforces_byte_cap_with_multibyte_utf8() {
        let ts: Timestamp = "2026-03-01T00:00:00Z".parse().unwrap();
        let long_desc = "日本語メモ".repeat(40);
        let memories: Vec<Memory> = (0..30)
            .map(|idx| sample_memory(&format!("utf8-{idx:02}"), "UTF-8 Entry", &long_desc, ts))
            .collect();

        let rendered = render_memory_md(&memories, ts);

        assert!(rendered.len() <= MAX_MEMORY_MD_BYTES);
        assert!(rendered.lines().count() <= MAX_MEMORY_MD_LINES);
        assert!(rendered.contains("<!-- truncated:"));
    }
}
