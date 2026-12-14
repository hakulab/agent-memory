use std::collections::HashSet;
use std::fs;

use indoc::indoc;
use jiff::Timestamp;
use rusqlite::Connection;

use super::schema::SCHEMA_VERSION;
use super::{MemoryIndex, SearchQuery};
use crate::model::{MemoryKind, MemoryPatch, MemoryScope, MemoryStatus, NewMemory};
use crate::store::Store;
use crate::test_support::test_store;

fn seed_memory(
    store: &Store,
    slug: &str,
    name: &str,
    description: &str,
    body: &str,
    ttl: Option<&str>,
) {
    store
        .create(NewMemory {
            slug: Some(slug.to_owned()),
            name: name.to_owned(),
            description: description.to_owned(),
            kind: MemoryKind::Semantic,
            scope: MemoryScope::Project,
            body: body.to_owned(),
            ttl: ttl.map(str::to_owned),
            tags: vec!["rust".to_owned()],
            sources: Vec::new(),
            verify_paths: Vec::new(),
            verify_symbols: Vec::new(),
            verified_commit: None,
        })
        .unwrap();
}

#[test]
fn open_auto_rebuilds_on_corrupt_sqlite_file_and_schema_v1_upgrade() {
    let (_temp, store) = test_store();
    seed_memory(
        &store,
        "cjk-migration",
        "记忆迁移方案",
        "跨 harness 同步策略",
        "支持各 harness 的记忆迁移方式。\n",
        None,
    );

    let db_path = &store.paths().cache_db;
    fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    fs::write(db_path, b"not a valid sqlite database").unwrap();

    let mut recovered = MemoryIndex::open(db_path).unwrap();
    let report = recovered.sync(store.paths()).unwrap();

    assert_eq!(report.added, 1);
    drop(recovered);

    let legacy = Connection::open(db_path).unwrap();
    legacy
        .execute_batch(indoc! {"
            DROP TABLE IF EXISTS memories_fts;
            CREATE VIRTUAL TABLE memories_fts USING fts5(
                name,
                description,
                tags,
                verify_symbols,
                body,
                tokenize='unicode61 remove_diacritics 2'
            );
            PRAGMA user_version = 1;"
        })
        .unwrap();
    drop(legacy);

    let mut upgraded = MemoryIndex::open(db_path).unwrap();
    let version: i32 = upgraded
        .conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    let fts_sql: String = upgraded
        .conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'table' AND name = 'memories_fts'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let sync_report = upgraded.sync(store.paths()).unwrap();
    let hits = upgraded
        .search(&SearchQuery {
            text: "记忆迁移".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();

    assert_eq!(version, SCHEMA_VERSION);
    assert!(
        fts_sql.contains("tokenize='trigram'"),
        "expected trigram tokenizer in DDL, got `{fts_sql}`"
    );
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
        None,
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
            "
        },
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
        None,
    );

    let mut index = MemoryIndex::open_in_memory().unwrap();
    let initial = index.sync(store.paths()).unwrap();
    assert_eq!(initial.added, 1);

    let path = store.paths().memory_file(MemoryScope::Project, "fragile");
    fs::write(&path, "---\nnot: valid: yaml\n---\n").unwrap();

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
        None,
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
        None,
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
        None,
    );
    seed_memory(
        &store,
        "name-match",
        "wal_checkpoint tuning",
        "SQLite checkpoint settings",
        "Keep WAL small.\n",
        None,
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
        None,
    );
    seed_memory(
        &store,
        "desc-only",
        "Plain Title",
        "Nebula summary",
        "Plain body text.\n",
        None,
    );
    seed_memory(
        &store,
        "body-only",
        "Plain Title",
        "Plain summary",
        "Pulsar details in body.\n",
        None,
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
        assert!(
            hits[0]
                .snippet
                .as_deref()
                .is_some_and(|snippet| snippet.contains(expected_highlight)),
            "expected snippet for `{query_text}` to contain `{expected_highlight}`, got {:?}",
            hits[0].snippet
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
        None,
    );
    seed_memory(
        &store,
        "unrelated-zh",
        "构建说明",
        "本地开发环境",
        "使用默认测试命令运行验证。\n",
        None,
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
    assert!(
        hits[0]
            .snippet
            .as_deref()
            .is_some_and(|snippet| snippet.contains("[记忆迁移]")),
        "expected highlighted CJK snippet, got {:?}",
        hits[0].snippet
    );
}

#[test]
fn search_short_token_fallback_ranks_and_filters_short_and_mixed_queries() {
    let (_temp, store) = test_store();
    for (slug, scope, kind, name, body, tags) in [
        (
            "ox-name",
            MemoryScope::Project,
            MemoryKind::Semantic,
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
        (
            "ox-stale",
            MemoryScope::Project,
            MemoryKind::Semantic,
            "ox legacy",
            "Old ox memory details.\n",
            vec!["plugin"],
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
                ttl: None,
                tags: tags.into_iter().map(str::to_owned).collect(),
                sources: Vec::new(),
                verify_paths: Vec::new(),
                verify_symbols: Vec::new(),
                verified_commit: None,
            })
            .unwrap();
    }
    store
        .invalidate(MemoryScope::Project, "ox-stale", MemoryStatus::Stale)
        .unwrap();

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

    let with_stale = index
        .search(&SearchQuery {
            text: "ox".to_owned(),
            include_stale: true,
            ..SearchQuery::default()
        })
        .unwrap();
    let stale_slugs: HashSet<&str> = with_stale.iter().map(|h| h.slug.as_str()).collect();
    assert!(stale_slugs.contains("ox-stale"));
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
        None,
    );
    seed_memory(
        &store,
        "plain",
        "Plain Entry",
        "No special characters",
        "Regular prose body.\n",
        None,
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
                ttl: None,
                tags: tags.into_iter().map(str::to_owned).collect(),
                sources: Vec::new(),
                verify_paths: Vec::new(),
                verify_symbols: Vec::new(),
                verified_commit: None,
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
fn search_applies_read_time_expiration_and_opt_in_status_filters() {
    let (_temp, store) = test_store();
    seed_memory(
        &store,
        "short-lived",
        "Short Lived Cache",
        "Expires in one hour",
        "Ephemeral token info.\n",
        Some("1h"),
    );
    seed_memory(
        &store,
        "stale-note",
        "Stale Cache",
        "Marked stale",
        "Old cache details.\n",
        None,
    );
    store
        .invalidate(MemoryScope::Project, "stale-note", MemoryStatus::Stale)
        .unwrap();

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();

    let future = Timestamp::now()
        .checked_add(jiff::SignedDuration::from_secs(7_200))
        .unwrap();

    let default_hits = index
        .search(&SearchQuery {
            text: "Cache".to_owned(),
            now: Some(future),
            ..SearchQuery::default()
        })
        .unwrap();
    assert_eq!(default_hits, Vec::new());

    let all_hits = index
        .search(&SearchQuery {
            text: "Cache".to_owned(),
            include_stale: true,
            include_expired: true,
            now: Some(future),
            ..SearchQuery::default()
        })
        .unwrap();
    assert_eq!(all_hits.len(), 2);
    let expired_hit = all_hits
        .iter()
        .find(|hit| hit.slug == "short-lived")
        .unwrap();
    assert_eq!(expired_hit.status, MemoryStatus::Expired);

    let short_lived = store.get(MemoryScope::Project, "short-lived").unwrap();
    let expires = short_lived.frontmatter.expires.unwrap();
    let sub_ms_before = expires
        .checked_sub(jiff::SignedDuration::from_nanos(500))
        .unwrap();

    let sub_ms_active = index
        .search(&SearchQuery {
            text: "Cache".to_owned(),
            now: Some(sub_ms_before),
            ..SearchQuery::default()
        })
        .unwrap();
    assert_eq!(sub_ms_active.len(), 1);
    assert_eq!(sub_ms_active[0].slug, "short-lived");

    let at_expiry = index
        .search(&SearchQuery {
            text: "Cache".to_owned(),
            now: Some(expires),
            ..SearchQuery::default()
        })
        .unwrap();
    assert_eq!(at_expiry, Vec::new());
}

#[test]
fn search_limit_does_not_under_return_when_same_ms_expired_row_ranks_first() {
    let (_temp, store) = test_store();
    seed_memory(
        &store,
        "z-active",
        "Active Entry",
        "Still valid",
        "Active body.\n",
        None,
    );
    seed_memory(
        &store,
        "a-expiring",
        "Expiring Entry",
        "Expires at exact timestamp",
        "Expiring body.\n",
        Some("1h"),
    );

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();

    let expiring = store.get(MemoryScope::Project, "a-expiring").unwrap();
    let expires = expiring.frontmatter.expires.unwrap();

    let hits = index
        .search(&SearchQuery {
            limit: Some(1),
            now: Some(expires),
            ..SearchQuery::default()
        })
        .unwrap();

    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].slug, "z-active");
}

#[test]
fn search_keeps_stale_and_superseded_with_past_expiry_when_expired_excluded() {
    let (_temp, store) = test_store();
    seed_memory(
        &store,
        "active-expired",
        "Active Token",
        "Active with past ttl",
        "Shared token keyword.\n",
        Some("1h"),
    );
    seed_memory(
        &store,
        "stale-with-past-ttl",
        "Stale Token",
        "Stale with past ttl",
        "Shared token keyword.\n",
        Some("1h"),
    );
    store
        .invalidate(
            MemoryScope::Project,
            "stale-with-past-ttl",
            MemoryStatus::Stale,
        )
        .unwrap();
    seed_memory(
        &store,
        "superseded-with-past-ttl",
        "Superseded Token",
        "Superseded with past ttl",
        "Shared token keyword.\n",
        Some("1h"),
    );
    store
        .supersede(
            MemoryScope::Project,
            "superseded-with-past-ttl",
            NewMemory {
                slug: Some("replacement-token".to_owned()),
                name: "Replacement Token".to_owned(),
                description: "Durable replacement".to_owned(),
                kind: MemoryKind::Semantic,
                scope: MemoryScope::Project,
                body: "Shared token keyword.\n".to_owned(),
                ttl: None,
                tags: vec!["rust".to_owned()],
                sources: Vec::new(),
                verify_paths: Vec::new(),
                verify_symbols: Vec::new(),
                verified_commit: None,
            },
        )
        .unwrap();

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();

    let future = Timestamp::now()
        .checked_add(jiff::SignedDuration::from_secs(7_200))
        .unwrap();

    let stale_hits = index
        .search(&SearchQuery {
            text: "token".to_owned(),
            include_stale: true,
            include_superseded: false,
            include_expired: false,
            now: Some(future),
            ..SearchQuery::default()
        })
        .unwrap();
    let stale_slugs: Vec<&str> = stale_hits.iter().map(|h| h.slug.as_str()).collect();
    assert!(stale_slugs.contains(&"stale-with-past-ttl"));
    assert!(stale_slugs.contains(&"replacement-token"));
    assert!(!stale_slugs.contains(&"active-expired"));
    assert!(!stale_slugs.contains(&"superseded-with-past-ttl"));

    let superseded_hits = index
        .search(&SearchQuery {
            text: "token".to_owned(),
            include_stale: false,
            include_superseded: true,
            include_expired: false,
            now: Some(future),
            ..SearchQuery::default()
        })
        .unwrap();
    let superseded_slugs: Vec<&str> = superseded_hits.iter().map(|h| h.slug.as_str()).collect();
    assert!(superseded_slugs.contains(&"superseded-with-past-ttl"));
    assert!(superseded_slugs.contains(&"replacement-token"));
    assert!(!superseded_slugs.contains(&"active-expired"));
    assert!(!superseded_slugs.contains(&"stale-with-past-ttl"));
}
