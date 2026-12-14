//! Unit tests for Markdown frontmatter parsing, rendering, and `MEMORY.md` generation.

use indoc::indoc;

use super::*;
use crate::model::{MemoryKind, VerifySpec};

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
        parse_memory(
            MemoryScope::Project,
            "Bad/Slug",
            indoc! {"
                ---
                ---
            "},
        ),
        Err(Error::InvalidSlug(_))
    ));
    assert!(matches!(
        parse_memory(MemoryScope::Project, "valid", "no opening delimiter\n"),
        Err(Error::InvalidFrontmatter(_))
    ));
    assert!(matches!(
        parse_memory(
            MemoryScope::Project,
            "valid",
            indoc! {"
                ---
                name: unclosed
            "},
        ),
        Err(Error::InvalidFrontmatter(_))
    ));
    assert!(matches!(
        parse_memory(
            MemoryScope::Project,
            "valid",
            indoc! {"
                ---
                not: valid: yaml
                ---
            "},
        ),
        Err(Error::Yaml(_))
    ));
}

#[test]
fn render_memory_md_handles_empty_active_list_and_escapes_brackets() {
    let ts: Timestamp = "2026-03-01T00:00:00Z".parse().unwrap();

    let empty = render_memory_md(&[], ts);
    insta::assert_snapshot!(empty, @"
    # Memory Index

    No active memories.
    ");

    let memory = sample_memory(
        "brackets",
        r"Use \[Result] & C:\path",
        "Escape link text",
        ts,
    );
    let rendered = render_memory_md(&[memory], ts);
    insta::assert_snapshot!(rendered, @r"
    # Memory Index

    - **[Use \\\[Result\] & C:\\path](memories/brackets.md)** (`project`): Escape link text
    ");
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
