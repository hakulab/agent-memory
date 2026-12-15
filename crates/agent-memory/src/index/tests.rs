//! Unit tests for the SQLite FTS5 search index.

use std::collections::HashSet;
use std::fs;

use indoc::indoc;
use rusqlite::Connection;

use super::schema::SCHEMA_VERSION;
use super::{MemoryIndex, SearchQuery};
use crate::model::{MemoryKind, MemoryPatch, MemoryScope, NewMemory};
use crate::store::Store;
use crate::test_support::test_store;

#[test]
fn open_auto_rebuilds_on_corrupt_sqlite_file_and_schema_version_mismatch() {
    let (_temp, store) = test_store();
    seed_memory(
        &store,
        "cjk-migration",
        "记忆迁移方案",
        "跨 harness 同步策略",
        "支持各 harness 的记忆迁移方式。\n",
    );

    let db_path = &store.paths().cache_db;
    fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    fs::write(db_path, b"not a valid sqlite database").unwrap();

    let mut recovered = MemoryIndex::open(db_path).unwrap();
    let report = recovered.sync(store.paths()).unwrap();

    assert_eq!(report.added, 1);
    drop(recovered);

    let mismatch = Connection::open(db_path).unwrap();
    mismatch.execute_batch("PRAGMA user_version = 99;").unwrap();
    drop(mismatch);

    let mut upgraded = MemoryIndex::open(db_path).unwrap();
    let version: i32 = upgraded
        .conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    let sync_report = upgraded.sync(store.paths()).unwrap();
    let hits = upgraded
        .search(&SearchQuery {
            text: "记忆迁移".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();

    assert_eq!(version, SCHEMA_VERSION);
    assert_eq!(sync_report.added, 1);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].slug, "cjk-migration");
}

#[test]
fn sync_tracks_add_unchanged_mtime_refresh_update_delete_and_corrupt_warning() {
    let (_temp, store) = test_store();
    seed_memory(
        &store,
        "alpha",
        "Alpha Note",
        "Initial description",
        "Alpha body\n",
    );
    let corrupt_path = store
        .paths()
        .memory_file(MemoryScope::Project, "broken-note");
    fs::write(
        &corrupt_path,
        indoc! {"
            ---
            not: valid: frontmatter
            ---
        "},
    )
    .unwrap();

    let mut index = MemoryIndex::open(&store.paths().cache_db).unwrap();
    let first = index.sync(store.paths()).unwrap();

    assert_eq!(first.added, 1);
    assert_eq!(first.updated, 0);
    assert_eq!(first.removed, 0);
    assert_eq!(first.warnings.len(), 1);
    assert!(first.warnings[0].contains("broken-note.md"));

    let second = index.sync(store.paths()).unwrap();

    assert_eq!(second.added, 0);
    assert_eq!(second.unchanged, 1);

    index
        .conn
        .execute(
            "UPDATE memories SET file_mtime_ns = 0 WHERE scope = 'project' AND slug = 'alpha'",
            [],
        )
        .unwrap();

    let refreshed = index.sync(store.paths()).unwrap();

    assert_eq!(refreshed.unchanged, 1);
    assert_eq!(refreshed.updated, 0);

    store
        .update(
            MemoryScope::Project,
            "alpha",
            MemoryPatch {
                body: Some("Updated body content\n".to_owned()),
                ..MemoryPatch::default()
            },
        )
        .unwrap();

    let third = index.sync(store.paths()).unwrap();

    assert_eq!(third.updated, 1);

    store.delete(MemoryScope::Project, "alpha").unwrap();

    let fourth = index.sync(store.paths()).unwrap();

    assert_eq!(fourth.removed, 1);
}

#[test]
fn sync_removes_previously_indexed_row_when_file_becomes_corrupt() {
    let (_temp, store) = test_store();
    seed_memory(
        &store,
        "fragile",
        "Fragile Note",
        "Will be corrupted",
        "Searchable content\n",
    );

    let mut index = MemoryIndex::open_in_memory().unwrap();
    let initial = index.sync(store.paths()).unwrap();
    assert_eq!(initial.added, 1);

    let path = store.paths().memory_file(MemoryScope::Project, "fragile");
    fs::write(
        &path,
        indoc! {"
            ---
            not: valid: yaml
            ---
        "},
    )
    .unwrap();

    let report = index.sync(store.paths()).unwrap();
    let hits = index
        .search(&SearchQuery {
            text: "Fragile".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();

    assert_eq!(report.removed, 1);
    assert_eq!(report.warnings.len(), 1);
    assert_eq!(hits, Vec::new());
}

#[test]
fn rebuild_atomically_replaces_rows_on_wal_database() {
    let (_temp, store) = test_store();
    seed_memory(
        &store,
        "first-entry",
        "First Entry",
        "Initial seeded entry",
        "Alpha body.\n",
    );

    let db_path = &store.paths().cache_db;
    let mut writer = MemoryIndex::open(db_path).unwrap();
    writer.sync(store.paths()).unwrap();

    let reader = MemoryIndex::open(db_path).unwrap();
    assert_eq!(reader.search(&SearchQuery::default()).unwrap().len(), 1);

    store.delete(MemoryScope::Project, "first-entry").unwrap();
    seed_memory(
        &store,
        "second-entry",
        "Second Entry",
        "Replacement entry",
        "Beta body.\n",
    );

    let report = writer.rebuild(store.paths()).unwrap();
    let browse_hits = reader.search(&SearchQuery::default()).unwrap();
    let search_hits = reader
        .search(&SearchQuery {
            text: "Replacement".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();

    assert_eq!(report.added, 1);
    assert_eq!(report.removed, 0);
    assert_eq!(browse_hits.len(), 1);
    assert_eq!(browse_hits[0].slug, "second-entry");
    assert_eq!(search_hits.len(), 1);
    assert_eq!(search_hits[0].slug, "second-entry");
}

#[test]
fn search_weights_name_above_body_and_handles_fts5_special_chars() {
    let (_temp, store) = test_store();
    seed_memory(
        &store,
        "body-match",
        "General Notes",
        "Unrelated summary",
        "This body mentions wal_checkpoint once.\n",
    );
    seed_memory(
        &store,
        "name-match",
        "wal_checkpoint tuning",
        "SQLite checkpoint settings",
        "Keep WAL small.\n",
    );

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();

    let hits = index
        .search(&SearchQuery {
            text: "wal_checkpoint".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();
    let fts_special = index.search(&SearchQuery {
        text: r#"AND "unclosed (parens) -negation :col*"#.to_owned(),
        ..SearchQuery::default()
    });
    let short_special = index.search(&SearchQuery {
        text: r#"OR "unclosed (parens) -negation :col*"#.to_owned(),
        ..SearchQuery::default()
    });

    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].slug, "name-match");
    assert!(hits[0].score > hits[1].score);
    assert!(hits[0].score > 0.0);
    assert!(fts_special.is_ok());
    assert!(short_special.is_ok());
}

#[test]
fn search_snippet_matches_across_name_description_and_body_columns() {
    let (_temp, store) = test_store();
    seed_memory(
        &store,
        "name-only",
        "Quasar Title",
        "Plain summary",
        "Plain body text.\n",
    );
    seed_memory(
        &store,
        "desc-only",
        "Plain Title",
        "Nebula summary",
        "Plain body text.\n",
    );
    seed_memory(
        &store,
        "body-only",
        "Plain Title",
        "Plain summary",
        "Pulsar details in body.\n",
    );

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();

    for (query_text, expected_slug, expected_highlight) in [
        ("Quasar", "name-only", "[Quasar]"),
        ("Nebula", "desc-only", "[Nebula]"),
        ("Pulsar", "body-only", "[Pulsar]"),
    ] {
        let hits = index
            .search(&SearchQuery {
                text: query_text.to_owned(),
                ..SearchQuery::default()
            })
            .unwrap();

        assert_eq!(hits.len(), 1, "expected one hit for `{query_text}`");
        assert_eq!(hits[0].slug, expected_slug);
        let snippet = &hits[0].snippet;
        assert!(
            snippet
                .as_deref()
                .is_some_and(|text| text.contains(expected_highlight)),
            "expected snippet for `{query_text}` to contain `{expected_highlight}`, got {snippet:?}"
        );
    }
}

#[test]
fn search_matches_cjk_substrings_via_trigram() {
    let (_temp, store) = test_store();
    seed_memory(
        &store,
        "harness-migration",
        "Harness 笔记",
        "导入导出设计",
        "支持各 harness 的记忆迁移方式，便于跨工具切换。\n",
    );
    seed_memory(
        &store,
        "unrelated-zh",
        "构建说明",
        "本地开发环境",
        "使用默认测试命令运行验证。\n",
    );

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();

    let hits = index
        .search(&SearchQuery {
            text: "记忆迁移".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();

    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].slug, "harness-migration");
    assert!(hits[0].score > 0.0);
    let snippet = &hits[0].snippet;
    assert!(
        snippet
            .as_deref()
            .is_some_and(|text| text.contains("[记忆迁移]")),
        "expected highlighted CJK snippet, got {snippet:?}"
    );
}

#[test]
fn search_short_token_fallback_ranks_and_filters_short_and_mixed_queries() {
    let (_temp, store) = test_store();
    for (slug, scope, kind, name, body, tags) in [
        (
            "ox-name",
            MemoryScope::Project,
            MemoryKind::Project,
            "ox memory plugin",
            "支持各 harness 的记忆迁移方式。\n",
            vec!["plugin", "ox"],
        ),
        (
            "ox-body",
            MemoryScope::User,
            MemoryKind::Feedback,
            "General Memory Guide",
            "Mentions OX once in the body.\n",
            vec!["guide"],
        ),
    ] {
        store
            .create(NewMemory {
                slug: Some(slug.to_owned()),
                name: name.to_owned(),
                description: "Short-token test".to_owned(),
                kind,
                scope,
                body: body.to_owned(),
                tags: tags.into_iter().map(str::to_owned).collect(),
            })
            .unwrap();
    }

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();

    let ox_hits = index
        .search(&SearchQuery {
            text: "ox".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();
    assert_eq!(ox_hits.len(), 2);
    assert_eq!(ox_hits[0].slug, "ox-name");
    assert_eq!(ox_hits[1].slug, "ox-body");
    assert!(ox_hits[0].score > ox_hits[1].score);
    assert_eq!(ox_hits[0].snippet, None);

    for (query_text, expected_slugs) in [
        ("ox memory", vec!["ox-name", "ox-body"]),
        ("ox harness", vec!["ox-name"]),
        ("记忆", vec!["ox-name"]),
        ("记忆 harness", vec!["ox-name"]),
    ] {
        let hits = index
            .search(&SearchQuery {
                text: query_text.to_owned(),
                ..SearchQuery::default()
            })
            .unwrap();
        let slugs: Vec<&str> = hits.iter().map(|h| h.slug.as_str()).collect();
        assert_eq!(slugs, expected_slugs, "unexpected hits for `{query_text}`");
    }

    let filtered = index
        .search(&SearchQuery {
            text: "ox".to_owned(),
            scopes: vec![MemoryScope::User],
            kinds: vec![MemoryKind::Feedback],
            tags: vec!["guide".to_owned()],
            ..SearchQuery::default()
        })
        .unwrap();
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].slug, "ox-body");
}

#[test]
fn search_short_token_fallback_escapes_like_wildcards() {
    let (_temp, store) = test_store();
    seed_memory(
        &store,
        "wildcards",
        "Literal Symbols",
        "Escaping check",
        "Contains 100% literal_name, back\\slash, and Ü.\n",
    );
    seed_memory(
        &store,
        "plain",
        "Plain Entry",
        "No special characters",
        "Regular prose body.\n",
    );

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();

    for literal in ["%", "_", "\\", "Ü"] {
        let escaped = index
            .search(&SearchQuery {
                text: literal.to_owned(),
                ..SearchQuery::default()
            })
            .unwrap();
        assert_eq!(
            escaped.len(),
            1,
            "short token `{literal}` should match only the literal row"
        );
        assert_eq!(escaped[0].slug, "wildcards");
    }
}

#[test]
fn search_short_token_weights_fields_combines_and_tokens_and_breaks_ties() {
    let (_temp, store) = test_store();
    for (slug, name, description, tag, body) in [
        ("in-body-z", "Plain Zeta", "Plain", "misc", "Contains zz.\n"),
        ("in-body-b", "Plain Alpha", "Plain", "misc", "Has zz qq.\n"),
        ("in-body-a", "Plain Beta", "Plain", "misc", "Contains zz.\n"),
        ("in-tags", "Plain Gamma", "Plain", "zz", "Plain body.\n"),
        ("in-desc", "Plain Delta", "Has zz", "misc", "Mentions qq.\n"),
        ("in-name", "Title zz", "Plain", "misc", "Plain body.\n"),
    ] {
        store
            .create(NewMemory {
                slug: Some(slug.to_owned()),
                name: name.to_owned(),
                description: description.to_owned(),
                kind: MemoryKind::Project,
                scope: MemoryScope::Project,
                body: body.to_owned(),
                tags: vec![tag.to_owned()],
            })
            .unwrap();
    }

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();
    index
        .conn
        .execute("UPDATE memories SET updated_at_ms = 1000", [])
        .unwrap();
    index
        .conn
        .execute(
            "UPDATE memories SET updated_at_ms = 2000 WHERE slug = 'in-body-z'",
            [],
        )
        .unwrap();

    let hits = index
        .search(&SearchQuery {
            text: "zz".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();
    let slugs: Vec<&str> = hits.iter().map(|h| h.slug.as_str()).collect();
    let scores: Vec<f64> = hits.iter().map(|h| h.score).collect();
    assert_eq!(
        slugs,
        vec![
            "in-name",
            "in-desc",
            "in-tags",
            "in-body-z",
            "in-body-a",
            "in-body-b",
        ]
    );
    assert_eq!(scores, vec![10.0, 8.0, 5.0, 1.0, 1.0, 1.0]);

    let limited = index
        .search(&SearchQuery {
            text: "zz".to_owned(),
            limit: Some(2),
            ..SearchQuery::default()
        })
        .unwrap();
    let limited_slugs: Vec<&str> = limited.iter().map(|h| h.slug.as_str()).collect();
    assert_eq!(limited_slugs, vec!["in-name", "in-desc"]);

    let multi = index
        .search(&SearchQuery {
            text: "zz qq".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();
    let multi_slugs: Vec<&str> = multi.iter().map(|h| h.slug.as_str()).collect();
    assert_eq!(multi_slugs, vec!["in-desc", "in-body-b"]);
    assert_eq!(multi[0].score, 9.0);
    assert_eq!(multi[1].score, 2.0);
}

#[test]
fn search_short_token_matches_unicode_case_insensitively() {
    let (_temp, store) = test_store();
    seed_memory(
        &store,
        "greek-upper",
        "Greek Ω",
        "Uppercase Greek",
        "Symbol Ω in text.\n",
    );
    seed_memory(
        &store,
        "german-lower",
        "German ü",
        "Lowercase umlaut",
        "Contains ü in text.\n",
    );
    seed_memory(
        &store,
        "cyrillic-upper",
        "Cyrillic Д",
        "Uppercase Cyrillic",
        "Contains Д in text.\n",
    );

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();

    for (query_text, expected_slug) in [
        ("ω", "greek-upper"),
        ("Ü", "german-lower"),
        ("д", "cyrillic-upper"),
    ] {
        let hits = index
            .search(&SearchQuery {
                text: query_text.to_owned(),
                ..SearchQuery::default()
            })
            .unwrap();
        assert_eq!(hits.len(), 1, "expected one hit for `{query_text}`");
        assert_eq!(hits[0].slug, expected_slug);
    }
}

#[test]
fn search_filters_by_scope_kind_tags_and_limit() {
    let (_temp, store) = test_store();
    for (slug, scope, kind, tags) in [
        (
            "proj-workflow",
            MemoryScope::Project,
            MemoryKind::Feedback,
            vec!["workflow", "git"],
        ),
        (
            "proj-workflow-extra",
            MemoryScope::Project,
            MemoryKind::Feedback,
            vec!["workflow", "git", "review"],
        ),
        (
            "proj-only-git",
            MemoryScope::Project,
            MemoryKind::Feedback,
            vec!["git"],
        ),
        (
            "user-ref",
            MemoryScope::User,
            MemoryKind::Reference,
            vec!["workflow", "git"],
        ),
    ] {
        store
            .create(NewMemory {
                slug: Some(slug.to_owned()),
                name: format!("Note {slug}"),
                description: "Filter test".to_owned(),
                kind,
                scope,
                body: "Body.\n".to_owned(),
                tags: tags.into_iter().map(str::to_owned).collect(),
            })
            .unwrap();
    }

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();

    let filtered = index
        .search(&SearchQuery {
            scopes: vec![MemoryScope::Project],
            kinds: vec![MemoryKind::Feedback],
            tags: vec!["workflow".to_owned(), "git".to_owned()],
            ..SearchQuery::default()
        })
        .unwrap();
    let filtered_slugs: HashSet<&str> = filtered.iter().map(|h| h.slug.as_str()).collect();
    let limited = index
        .search(&SearchQuery {
            scopes: vec![MemoryScope::Project],
            kinds: vec![MemoryKind::Feedback],
            tags: vec!["workflow".to_owned(), "git".to_owned()],
            limit: Some(1),
            ..SearchQuery::default()
        })
        .unwrap();
    let zero_limit = index
        .search(&SearchQuery {
            limit: Some(0),
            ..SearchQuery::default()
        })
        .unwrap();

    assert_eq!(
        filtered_slugs,
        HashSet::from(["proj-workflow", "proj-workflow-extra"])
    );
    assert_eq!(limited.len(), 1);
    assert!(filtered_slugs.contains(limited[0].slug.as_str()));
    assert_eq!(zero_limit, Vec::new());
}

#[test]
fn search_filters_multi_value_scopes_and_kinds_across_all_paths() {
    let (_temp, store) = test_store();
    for (slug, scope, kind, tag) in [
        (
            "proj-feedback",
            MemoryScope::Project,
            MemoryKind::Feedback,
            "keep",
        ),
        (
            "proj-feedback-other",
            MemoryScope::Project,
            MemoryKind::Feedback,
            "other",
        ),
        ("user-ref", MemoryScope::User, MemoryKind::Reference, "keep"),
        (
            "proj-project",
            MemoryScope::Project,
            MemoryKind::Project,
            "keep",
        ),
        ("user-user", MemoryScope::User, MemoryKind::User, "keep"),
    ] {
        store
            .create(NewMemory {
                slug: Some(slug.to_owned()),
                name: format!("Note {slug}"),
                description: "Multi-filter test".to_owned(),
                kind,
                scope,
                body: "Shared quartz token and qx marker.\n".to_owned(),
                tags: vec![tag.to_owned()],
            })
            .unwrap();
    }

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();

    let expected_untagged = HashSet::from(["proj-feedback", "proj-feedback-other", "user-ref"]);
    for query_text in ["", "quartz", "qx"] {
        let hits = index
            .search(&SearchQuery {
                text: query_text.to_owned(),
                scopes: vec![MemoryScope::Project, MemoryScope::User],
                kinds: vec![MemoryKind::Feedback, MemoryKind::Reference],
                ..SearchQuery::default()
            })
            .unwrap();
        let slugs: HashSet<&str> = hits.iter().map(|h| h.slug.as_str()).collect();
        assert_eq!(
            slugs, expected_untagged,
            "unexpected hits for `{query_text}`"
        );
    }

    let project_only_fts = index
        .search(&SearchQuery {
            text: "quartz".to_owned(),
            scopes: vec![MemoryScope::Project],
            kinds: vec![MemoryKind::Feedback, MemoryKind::Reference],
            ..SearchQuery::default()
        })
        .unwrap();
    let project_only_slugs: HashSet<&str> =
        project_only_fts.iter().map(|h| h.slug.as_str()).collect();
    assert_eq!(
        project_only_slugs,
        HashSet::from(["proj-feedback", "proj-feedback-other"])
    );

    let expected_tagged = HashSet::from(["proj-feedback", "user-ref"]);
    for query_text in ["quartz", "qx"] {
        let hits = index
            .search(&SearchQuery {
                text: query_text.to_owned(),
                scopes: vec![MemoryScope::Project, MemoryScope::User],
                kinds: vec![MemoryKind::Feedback, MemoryKind::Reference],
                tags: vec!["keep".to_owned()],
                ..SearchQuery::default()
            })
            .unwrap();
        let slugs: HashSet<&str> = hits.iter().map(|h| h.slug.as_str()).collect();
        assert_eq!(
            slugs, expected_tagged,
            "unexpected tag-filtered hits for `{query_text}`"
        );
    }

    let limited_fts = index
        .search(&SearchQuery {
            text: "quartz".to_owned(),
            scopes: vec![MemoryScope::Project, MemoryScope::User],
            kinds: vec![MemoryKind::Feedback, MemoryKind::Reference],
            tags: vec!["keep".to_owned()],
            limit: Some(1),
        })
        .unwrap();
    assert_eq!(limited_fts.len(), 1);
    assert!(expected_tagged.contains(limited_fts[0].slug.as_str()));
}

fn seed_memory(store: &Store, slug: &str, name: &str, description: &str, body: &str) {
    store
        .create(NewMemory {
            slug: Some(slug.to_owned()),
            name: name.to_owned(),
            description: description.to_owned(),
            kind: MemoryKind::Project,
            scope: MemoryScope::Project,
            body: body.to_owned(),
            tags: vec!["rust".to_owned()],
        })
        .unwrap();
}
