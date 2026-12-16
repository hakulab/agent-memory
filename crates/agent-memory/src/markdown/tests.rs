//! Unit tests for Markdown frontmatter parsing, rendering, and `MEMORY.md` generation.

use indoc::indoc;
use jiff::Timestamp;

use super::*;
use crate::model::MemoryKind;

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
    tags:
    - rust
    - sqlite
    updated_at: "2026-02-01T10:30:00Z"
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
            tags: Vec::new(),
            updated_at: ts,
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
    updated_at: "2026-02-01T10:30:00Z"
    ---

    Concise body.
    "#);
}

#[test]
fn parse_memory_defaults_omitted_kind() {
    let raw = indoc! {r#"
        ---
        name: Hand-Authored Note
        description: Omits kind
        updated_at: "2026-02-01T10:30:00Z"
        ---

        Body text.
    "#};

    let parsed = parse_memory(MemoryScope::Project, "hand-authored", raw).unwrap();

    assert_eq!(parsed.frontmatter.kind, MemoryKind::Project);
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
fn render_memory_md_handles_empty_list_and_escapes_brackets() {
    let ts: Timestamp = "2026-03-01T00:00:00Z".parse().unwrap();

    let empty = render_memory_md(&[]);
    insta::assert_snapshot!(empty, @"
    # Memory Index

    No memories.
    ");

    let memory = sample_memory(
        "brackets",
        r"Use \[Result] & C:\path",
        "Escape link text",
        ts,
    );
    let rendered = render_memory_md(&[memory]);
    insta::assert_snapshot!(rendered, @r"
    # Memory Index

    - **[Use \\\[Result\] & C:\\path](memories/brackets.md)** (`project`): Escape link text
    ");
}

#[test]
fn render_memory_md_sorts_by_recency_and_renders_all_entries_intact() {
    let base: Timestamp = "2026-03-01T00:00:00Z".parse().unwrap();
    let memories: Vec<Memory> = (0..200)
        .map(|idx| {
            let ts = base
                .checked_add(jiff::SignedDuration::from_secs(idx))
                .unwrap();
            sample_memory(&format!("m-{idx:03}"), &format!("M{idx}"), "ok", ts)
        })
        .collect();

    let rendered = render_memory_md(&memories);
    let entry_lines: Vec<&str> = rendered.lines().skip(2).collect();

    assert_eq!(entry_lines.len(), 200);
    assert!(entry_lines[0].contains("memories/m-199.md"));
    assert!(entry_lines[199].contains("memories/m-000.md"));
}

#[test]
fn render_memory_md_preserves_large_multibyte_utf8_descriptions() {
    let ts: Timestamp = "2026-03-01T00:00:00Z".parse().unwrap();
    let long_desc = "日本語メモ".repeat(40);
    let memories: Vec<Memory> = (0..30)
        .map(|idx| sample_memory(&format!("utf8-{idx:02}"), "UTF-8 Entry", &long_desc, ts))
        .collect();

    let rendered = render_memory_md(&memories);

    assert_eq!(rendered.lines().skip(2).count(), 30);
    assert!(rendered.contains("memories/utf8-00.md"));
    assert!(rendered.contains("memories/utf8-29.md"));
    assert!(rendered.len() > 16_000);
}

#[test]
fn render_memory_prompt_section_handles_trust_empty_and_scope_combinations() {
    let ts: Timestamp = "2026-03-01T00:00:00Z".parse().unwrap();
    let project = vec![sample_memory(
        "proj-note",
        "Project Note",
        "Project summary",
        ts,
    )];
    let mut user_mem = sample_memory("user-note", "User Note", "User summary", ts);
    user_mem.scope = MemoryScope::User;
    user_mem.frontmatter.kind = MemoryKind::User;
    let user = vec![user_mem];

    assert_eq!(render_memory_prompt_section(None, &[], false), None);
    assert_eq!(render_memory_prompt_section(Some(&[]), &[], true), None);

    let untrusted = render_memory_prompt_section(None, &user, false).unwrap();
    assert!(untrusted.contains("## User Memory"));
    assert!(untrusted.contains("User Note"));
    assert!(!untrusted.contains("## Project Memory"));
    assert!(untrusted.contains("user-scoped notes"));

    let empty_trusted = render_memory_prompt_section(Some(&[]), &[], false).unwrap();
    assert!(!empty_trusted.contains("## Project Memory"));
    assert!(!empty_trusted.contains("## User Memory"));
    assert!(empty_trusted.contains("memory_write"));

    let project_only = render_memory_prompt_section(Some(&project), &[], true).unwrap();
    assert!(project_only.contains("## Project Memory"));
    assert!(project_only.contains("Project Note"));
    assert!(!project_only.contains("## User Memory"));

    let user_only = render_memory_prompt_section(Some(&[]), &user, true).unwrap();
    assert!(!user_only.contains("## Project Memory"));
    assert!(user_only.contains("## User Memory"));
    assert!(user_only.contains("User Note"));

    let both = render_memory_prompt_section(Some(&project), &user, true).unwrap();
    assert!(both.contains("## Project Memory"));
    assert!(both.contains("Project Note"));
    assert!(both.contains("## User Memory"));
    assert!(both.contains("User Note"));
    assert!(both.contains("memory_write"));
}

fn sample_memory(slug: &str, name: &str, description: &str, updated_at: Timestamp) -> Memory {
    Memory {
        slug: slug.to_owned(),
        scope: MemoryScope::Project,
        frontmatter: Frontmatter {
            name: name.to_owned(),
            description: description.to_owned(),
            kind: MemoryKind::Project,
            tags: vec!["rust".to_owned(), "sqlite".to_owned()],
            updated_at,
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
