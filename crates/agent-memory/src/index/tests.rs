//! Unit tests for the SQLite FTS5 search index.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Barrier;
use std::thread;

use indoc::indoc;
use jiff::Timestamp;
use rusqlite::Connection;
use tempfile::TempDir;

use super::schema::{SCHEMA_VERSION, apply_pragmas, ensure_schema, recreate_schema};
use super::tokenize;
use super::{MemoryIndex, SearchQuery};
use crate::model::{MemoryKind, MemoryPatch, MemoryScope, NewMemory};
use crate::paths::StorePaths;
use crate::store::Store;
use crate::test_support::{test_env, test_store};

#[test]
fn open_concurrently_initializes_wal_schema_without_busy_errors() {
    let (_temp, store) = test_store();
    seed_memory(
        &store,
        "concurrent-note",
        "Concurrent Init",
        "Parallel open test",
        "Concurrent WAL initialization body.\n",
    );
    let db_path = &store.paths().cache_db;
    let raw_db_path = db_path.with_file_name("raw-schema.sqlite");

    let open_barrier = Barrier::new(8);
    let mut indexes: Vec<MemoryIndex> = thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    open_barrier.wait();
                    MemoryIndex::open(db_path).unwrap()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });

    let journal_mode: String = indexes[0]
        .conn
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .unwrap();
    let busy_timeout: i64 = indexes[0]
        .conn
        .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
        .unwrap();
    let foreign_keys: i64 = indexes[0]
        .conn
        .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
        .unwrap();
    let version: i32 = indexes[0]
        .conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    let report = indexes[0].sync(store.paths()).unwrap();
    let hits = indexes[1]
        .search(&SearchQuery {
            text: "Concurrent".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();

    assert_eq!(journal_mode.to_ascii_lowercase(), "wal");
    assert_eq!(busy_timeout, 5000);
    assert_eq!(foreign_keys, 1);
    assert_eq!(version, SCHEMA_VERSION);
    assert_eq!(report.added, 1);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].slug, "concurrent-note");

    recreate_schema(&mut indexes[0].conn).unwrap();
    let preserved_hits = indexes[0]
        .search(&SearchQuery {
            text: "Concurrent".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();
    assert_eq!(preserved_hits.len(), 1);
    assert_eq!(preserved_hits[0].slug, "concurrent-note");

    // Switch the fresh database to WAL before racing raw connections so threads
    // exercise busy_timeout and BEGIN IMMEDIATE without hitting SQLite's
    // DELETE-to-WAL lock-upgrade deadlock (production serializes open via `.index.lock`).
    let seed_conn = Connection::open(&raw_db_path).unwrap();
    apply_pragmas(&seed_conn).unwrap();
    drop(seed_conn);

    let raw_barrier = Barrier::new(8);
    thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    raw_barrier.wait();
                    let mut conn = Connection::open(&raw_db_path).unwrap();
                    apply_pragmas(&conn).unwrap();
                    ensure_schema(&mut conn).unwrap();
                    let raw_version: i32 = conn
                        .query_row("PRAGMA user_version", [], |row| row.get(0))
                        .unwrap();
                    assert_eq!(raw_version, SCHEMA_VERSION);
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
    });
}

#[test]
fn open_auto_rebuilds_on_corrupt_sqlite_file_and_v1_schema_upgrade() {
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

    let legacy = Connection::open(db_path).unwrap();
    legacy
        .execute_batch(indoc! {"
            CREATE TRIGGER IF NOT EXISTS memories_ai AFTER INSERT ON memories BEGIN
                SELECT 1;
            END;
            PRAGMA user_version = 1;
        "})
        .unwrap();
    drop(legacy);

    let mut upgraded = MemoryIndex::open(db_path).unwrap();
    let version: i32 = upgraded
        .conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    let trigger_count: i64 = upgraded
        .conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'trigger'",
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
    assert_eq!(trigger_count, 0);
    assert_eq!(sync_report.added, 1);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].slug, "cjk-migration");
}

#[test]
fn open_recovers_corrupt_database_and_cleans_sidecar_files() {
    let (_temp, store) = test_store();
    seed_memory(
        &store,
        "recovered-note",
        "Recovered Entry",
        "Corrupt sidecar cleanup",
        "Searchable after sidecar removal.\n",
    );
    let db_path = &store.paths().cache_db;
    fs::create_dir_all(db_path.parent().unwrap()).unwrap();
    fs::write(db_path, b"corrupt main database").unwrap();
    for suffix in ["-wal", "-shm", "-journal"] {
        fs::write(sidecar_path(db_path, suffix), b"corrupt sidecar bytes").unwrap();
    }

    let barrier = Barrier::new(4);
    let mut indexes: Vec<MemoryIndex> = thread::scope(|scope| {
        let handles: Vec<_> = (0..4)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    MemoryIndex::open(db_path).unwrap()
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect()
    });
    let report = indexes[0].sync(store.paths()).unwrap();
    let hits = indexes[1]
        .search(&SearchQuery {
            text: "sidecar".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();

    assert!(!sidecar_path(db_path, "-journal").exists());
    assert_eq!(report.added, 1);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].slug, "recovered-note");
}

#[test]
fn open_and_sync_skips_cache_creation_when_both_scopes_are_empty() {
    let temp = TempDir::new().unwrap();
    let paths = StorePaths::resolve(temp.path(), &test_env(&temp)).unwrap();

    let index = MemoryIndex::open_and_sync(&paths, true).unwrap();
    let hits = index.search(&SearchQuery::default()).unwrap();

    assert_eq!(hits, Vec::new());
    assert!(!paths.cache_db.exists());
    assert!(!paths.cache_db.parent().unwrap().exists());
    assert!(!paths.user_cache_db().exists());
    assert!(!paths.user_cache_db().parent().unwrap().exists());
}

#[test]
fn open_and_sync_uses_user_cache_without_creating_project_cache_when_only_user_has_memories() {
    let temp = TempDir::new().unwrap();
    let paths = StorePaths::resolve(temp.path(), &test_env(&temp)).unwrap();
    let store = Store::from_paths(paths.clone());
    store
        .create(NewMemory {
            slug: Some("user-only-note".to_owned()),
            name: "User Only Note".to_owned(),
            description: "Stored only in user scope".to_owned(),
            kind: MemoryKind::User,
            scope: MemoryScope::User,
            body: "Contains user_only_token for search.\n".to_owned(),
            tags: Vec::new(),
        })
        .unwrap();

    let index = MemoryIndex::open_and_sync(&paths, true).unwrap();
    let hits = index
        .search(&SearchQuery {
            text: "user_only_token".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();

    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].slug, "user-only-note");
    assert_eq!(hits[0].scope, MemoryScope::User);
    assert!(paths.user_cache_db().is_file());
    assert!(!paths.cache_db.exists());
    assert!(!paths.cache_db.parent().unwrap().exists());
}

#[test]
fn sync_or_rebuild_syncs_user_cache_without_creating_project_dirs() {
    let temp = TempDir::new().unwrap();
    let paths = StorePaths::resolve(temp.path(), &test_env(&temp)).unwrap();
    let store = Store::from_paths(paths.clone());
    store
        .create(NewMemory {
            slug: Some("user-only-note".to_owned()),
            name: "User Only Note".to_owned(),
            description: "Stored only in user scope".to_owned(),
            kind: MemoryKind::User,
            scope: MemoryScope::User,
            body: "Synced incrementally into the global user cache.\n".to_owned(),
            tags: Vec::new(),
        })
        .unwrap();

    let first = MemoryIndex::sync_or_rebuild(&paths, false).unwrap();
    let second = MemoryIndex::sync_or_rebuild(&paths, false).unwrap();

    assert_eq!(first.added, 1);
    assert_eq!(second.unchanged, 1);
    assert!(paths.user_cache_db().is_file());
    assert!(!paths.project.as_ref().unwrap().project_dir.exists());
    assert!(!paths.cache_db.exists());
    assert!(!paths.cache_db.parent().unwrap().exists());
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
        .memory_file(MemoryScope::Project, "broken-note")
        .unwrap();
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
                body: Some("Updated solstice content\n".to_owned()),
                ..MemoryPatch::default()
            },
        )
        .unwrap();

    let third = index.sync(store.paths()).unwrap();
    let updated_hits = index
        .search(&SearchQuery {
            text: "solstice".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();

    assert_eq!(third.updated, 1);
    assert_eq!(updated_hits.len(), 1);
    assert_eq!(updated_hits[0].slug, "alpha");

    store.delete(MemoryScope::Project, "alpha").unwrap();

    let fourth = index.sync(store.paths()).unwrap();
    let after_delete = index
        .search(&SearchQuery {
            text: "solstice".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();

    assert_eq!(fourth.removed, 1);
    assert_eq!(after_delete, Vec::new());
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

    let path = store
        .paths()
        .memory_file(MemoryScope::Project, "fragile")
        .unwrap();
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
fn sync_scopes_preserves_rows_in_unselected_scopes() {
    let (_temp, store) = test_store();
    store
        .create(NewMemory {
            slug: Some("project-note".to_owned()),
            name: "Project Note".to_owned(),
            description: "Lives in project scope".to_owned(),
            kind: MemoryKind::Project,
            scope: MemoryScope::Project,
            body: "Shared sync_scope_token in project.\n".to_owned(),
            tags: Vec::new(),
        })
        .unwrap();
    store
        .create(NewMemory {
            slug: Some("user-note".to_owned()),
            name: "User Note".to_owned(),
            description: "Lives in user scope".to_owned(),
            kind: MemoryKind::User,
            scope: MemoryScope::User,
            body: "Shared sync_scope_token in user.\n".to_owned(),
            tags: Vec::new(),
        })
        .unwrap();

    let mut index = MemoryIndex::open_in_memory().unwrap();
    let initial = index.sync(store.paths()).unwrap();
    assert_eq!(initial.added, 2);

    store.delete(MemoryScope::User, "user-note").unwrap();
    store
        .create(NewMemory {
            slug: Some("user-new".to_owned()),
            name: "User New".to_owned(),
            description: "Replacement user note".to_owned(),
            kind: MemoryKind::User,
            scope: MemoryScope::User,
            body: "Shared sync_scope_token in new user note.\n".to_owned(),
            tags: Vec::new(),
        })
        .unwrap();

    let user_sync = index
        .sync_scopes(store.paths(), &[MemoryScope::User])
        .unwrap();
    assert_eq!(user_sync.added, 1);
    assert_eq!(user_sync.removed, 1);

    let hits = index
        .search(&SearchQuery {
            text: "sync_scope_token".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();
    let slugs: HashSet<&str> = hits.iter().map(|h| h.slug.as_str()).collect();
    assert_eq!(slugs, HashSet::from(["project-note", "user-new"]));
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
    let punctuation_only = index
        .search(&SearchQuery {
            text: "--- % \\".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();

    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].slug, "name-match");
    assert!(hits[0].score > hits[1].score);
    assert!(hits[0].score > 0.0);
    assert!(fts_special.is_ok());
    assert_eq!(punctuation_only, Vec::new());
}

#[test]
fn search_matches_short_cjk_and_continuous_cjk_phrases() {
    let (_temp, store) = test_store();
    seed_memory(
        &store,
        "cache-proxy",
        "代理与缓存配置",
        "本地代理设置",
        "配置 HTTP 代理并启用本地缓存以加速构建。\n",
    );
    seed_memory(
        &store,
        "memory-compact",
        "压缩策略笔记",
        "自动整理规则",
        "介绍记忆的压缩策略，定期合并冗余条目。\n",
    );
    seed_memory(
        &store,
        "memory-only",
        "基础记忆",
        "普通说明",
        "仅提到记忆本身，不涉及其他主题。\n",
    );

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();

    for (query_text, expected_slug) in [
        ("缓存", "cache-proxy"),
        ("代理", "cache-proxy"),
        ("缓", "cache-proxy"),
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

    let phrase_hits = index
        .search(&SearchQuery {
            text: "记忆压缩策略".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();
    let phrase_slugs: Vec<&str> = phrase_hits.iter().map(|h| h.slug.as_str()).collect();
    assert_eq!(phrase_slugs, vec!["memory-compact", "memory-only"]);
    assert!(phrase_hits[0].score > phrase_hits[1].score);
}

#[test]
fn search_splits_code_identifiers_and_matches_short_ascii_tokens() {
    let (_temp, store) = test_store();
    seed_memory(
        &store,
        "camel-and-acronym",
        "Parser Helpers",
        "HTML parsing notes",
        "Use parseHTMLDoc and camelCaseField for DOM extraction.\n",
    );
    seed_memory(
        &store,
        "pnpm-error",
        "PNPM Troubleshooting",
        "Workspace install error",
        "Fix ERR_PNPM_UNSAFE_MODULES_DIR by clearing store.\n",
    );
    seed_memory(
        &store,
        "paths-and-short",
        "ox b2 config",
        "Module path reference",
        "See crates/agent-memory/src/index/search.rs and std::io::Error for ox and b2.\n",
    );

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();

    for (query_text, expected_slug) in [
        ("camelCaseField", "camel-and-acronym"),
        ("camel", "camel-and-acronym"),
        ("html", "camel-and-acronym"),
        ("parseHTMLDoc", "camel-and-acronym"),
        ("ERR_PNPM_UNSAFE_MODULES_DIR", "pnpm-error"),
        ("unsafe", "pnpm-error"),
        ("search.rs", "paths-and-short"),
        ("std::io::Error", "paths-and-short"),
        ("ox", "paths-and-short"),
        ("b2", "paths-and-short"),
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
fn tokenize_treats_katakana_punctuation_as_separator_and_avoids_connector_duplication() {
    let (_temp, store) = test_store();
    seed_memory(
        &store,
        "katakana-dot",
        "メモリ・キャッシュ設計",
        "サーバー構成",
        "メモリ・キャッシュとサーバーの同期方針。\n",
    );

    let katakana_tokens = tokenize::tokenize_for_index("メモリ・キャッシュ");
    let prolonged_tokens = tokenize::tokenize_for_index("サーバー");
    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();
    let hits = index
        .search(&SearchQuery {
            text: "メモリ・キャッシュ".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();

    assert!(!katakana_tokens.contains('・'));
    assert_eq!(
        katakana_tokens,
        "メ モ リ メモ モリ キ ャ ッ シ ュ キャ ャッ ッシ シュ"
    );
    assert!(prolonged_tokens.contains("サー"));
    assert!(prolonged_tokens.contains("バー"));
    assert_eq!(
        tokenize::tokenize_for_index("wal_checkpoint"),
        "wal_checkpoint"
    );
    assert_eq!(tokenize::tokenize_for_index("foo-bar"), "foo-bar");
    assert_eq!(
        tokenize::tokenize_for_index("crates/src/search.rs"),
        "crates/src/search.rs"
    );
    assert_eq!(
        tokenize::tokenize_for_index("camelCaseField"),
        "camelcasefield camel case field"
    );
    assert_eq!(
        tokenize::tokenize_for_index("foo_barBaz"),
        "foo_barbaz bar baz"
    );
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].slug, "katakana-dot");
}

#[test]
fn search_ranks_and_hits_strictly_above_coverage_weighted_or_backfill() {
    let (_temp, store) = test_store();
    for idx in 0..12 {
        seed_memory(
            &store,
            &format!("filler-{idx}"),
            "Unrelated Filler Note",
            "Neutral corpus padding",
            "Routine operational note without target keywords.\n",
        );
    }
    let padding = "context ".repeat(100);
    let long_body = format!("{padding}alpha beta gamma once.\n");
    seed_memory(
        &store,
        "all-three",
        "Plain Title",
        "Plain summary",
        &long_body,
    );
    seed_memory(
        &store,
        "two-of-three",
        "alpha beta guide",
        "alpha beta overview",
        "alpha beta repeated alpha beta.\n",
    );
    seed_memory(
        &store,
        "one-of-three",
        "alpha only",
        "alpha overview",
        "alpha repeated alpha.\n",
    );

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();

    let hits = index
        .search(&SearchQuery {
            text: "alpha beta gamma".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();
    let slugs: Vec<&str> = hits.iter().map(|h| h.slug.as_str()).collect();

    assert_eq!(slugs, vec!["all-three", "two-of-three", "one-of-three"]);
    assert!(hits[0].score > hits[1].score);
    assert!(hits[1].score > hits[2].score);
    assert!(hits[2].score > 0.0);

    let limited = index
        .search(&SearchQuery {
            text: "alpha beta gamma".to_owned(),
            limit: Some(1),
            ..SearchQuery::default()
        })
        .unwrap();
    assert_eq!(limited.len(), 1);
    assert_eq!(limited[0].slug, "all-three");
}

#[test]
fn search_or_backfill_credits_connector_subslice_coverage() {
    let (_temp, store) = test_store();
    for idx in 0..8 {
        seed_memory(
            &store,
            &format!("filler-{idx}"),
            "Neutral Note",
            "Padding",
            "Routine operational note.\n",
        );
    }
    let padding = "context ".repeat(100);
    let padded_body = format!(
        "{padding}See crates/agent-memory/src/index/search.rs, wal_checkpoint, and alpha.\n"
    );
    seed_memory(
        &store,
        "path-and-alpha",
        "Plain Title",
        "Plain summary",
        &padded_body,
    );
    seed_memory(
        &store,
        "alpha-only",
        "Plain Title",
        "Plain summary",
        "Only mentions alpha and alpha here.\n",
    );

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();

    for query_text in ["search.rs alpha missing", "checkpoint alpha missing"] {
        let hits = index
            .search(&SearchQuery {
                text: query_text.to_owned(),
                ..SearchQuery::default()
            })
            .unwrap();
        let slugs: Vec<&str> = hits.iter().map(|h| h.slug.as_str()).collect();

        assert_eq!(
            slugs,
            vec!["path-and-alpha", "alpha-only"],
            "expected coverage boost for `{query_text}`"
        );
        assert!(
            hits[0].score > hits[1].score,
            "expected higher score for `{query_text}`"
        );
    }
}

#[test]
fn search_or_backfill_requires_word_boundaries_for_connector_coverage() {
    let (_temp, store) = test_store();
    for idx in 0..8 {
        seed_memory(
            &store,
            &format!("filler-{idx}"),
            "Neutral Note",
            "Padding",
            "Routine operational note.\n",
        );
    }
    seed_memory(
        &store,
        "unbounded-substr",
        "Plain Title",
        "Plain summary",
        "See research.rst and alpha.\n",
    );
    seed_memory(
        &store,
        "plain-alpha",
        "Plain Title",
        "Plain summary",
        "See ordinary.txt and alpha.\n",
    );

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();
    let now_ms = Timestamp::now().as_millisecond();
    index
        .conn
        .execute("UPDATE memories SET updated_at_ms = ?1", [now_ms])
        .unwrap();

    let hits = index
        .search(&SearchQuery {
            text: "search.rs alpha missing".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();

    assert_eq!(hits.len(), 2);
    let first_score = hits[0].score;
    let second_score = hits[1].score;
    assert!(
        (first_score - second_score).abs() < 1e-12,
        "unbounded substring `research.rst` should not get coverage credit for `search.rs`: {first_score} vs {second_score}",
    );
}

#[test]
fn search_applies_gentle_recency_decay_for_equal_relevance() {
    let (_temp, store) = test_store();
    seed_memory(
        &store,
        "older-note",
        "Identical Quartz Title",
        "Identical summary",
        "Identical quartz body.\n",
    );
    seed_memory(
        &store,
        "fresher-note",
        "Identical Quartz Title",
        "Identical summary",
        "Identical quartz body.\n",
    );

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();

    let now_ms = Timestamp::now().as_millisecond();
    let six_months_ago_ms = now_ms - 180 * 86_400_000;
    index
        .conn
        .execute(
            "UPDATE memories SET updated_at_ms = ?1 WHERE slug = 'older-note'",
            [six_months_ago_ms],
        )
        .unwrap();
    index
        .conn
        .execute(
            "UPDATE memories SET updated_at_ms = ?1 WHERE slug = 'fresher-note'",
            [now_ms],
        )
        .unwrap();

    let hits = index
        .search(&SearchQuery {
            text: "quartz".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();

    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].slug, "fresher-note");
    assert_eq!(hits[1].slug, "older-note");
    assert!(hits[0].score > hits[1].score);
    assert!(hits[1].score > hits[0].score * 0.85);
}

#[test]
fn search_breaks_equal_score_and_timestamp_ties_with_project_before_user() {
    let (_temp, store) = test_store();
    for scope in [MemoryScope::User, MemoryScope::Project] {
        store
            .create(NewMemory {
                slug: Some("shared-note".to_owned()),
                name: "Shared Note".to_owned(),
                description: "Identical summary".to_owned(),
                kind: MemoryKind::Project,
                scope,
                body: "Identical shared keyword body.\n".to_owned(),
                tags: vec!["rust".to_owned()],
            })
            .unwrap();
    }

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index
        .sync_scopes(store.paths(), &[MemoryScope::User])
        .unwrap();
    index
        .sync_scopes(store.paths(), &[MemoryScope::Project])
        .unwrap();
    let now_ms = Timestamp::now().as_millisecond();
    index
        .conn
        .execute("UPDATE memories SET updated_at_ms = ?1", [now_ms])
        .unwrap();

    let browse_hits = index.search(&SearchQuery::default()).unwrap();
    let fts_hits = index
        .search(&SearchQuery {
            text: "shared".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();

    assert_eq!(
        browse_hits.iter().map(|hit| hit.scope).collect::<Vec<_>>(),
        vec![MemoryScope::Project, MemoryScope::User]
    );
    assert_eq!(
        fts_hits.iter().map(|hit| hit.scope).collect::<Vec<_>>(),
        vec![MemoryScope::Project, MemoryScope::User]
    );
}

#[test]
fn search_extracts_utf8_safe_raw_markdown_snippets_with_fallback() {
    let (_temp, store) = test_store();
    let long_prefix = "前".repeat(80);
    let long_suffix = "后".repeat(80);
    seed_memory(
        &store,
        "long-cjk",
        "长文本",
        "摘要",
        &format!("{long_prefix}记忆迁移\n换行测试{long_suffix}\n"),
    );
    seed_memory(
        &store,
        "desc-fallback",
        "Plain Title",
        "Nebula summary fallback",
        "Plain body text without target.\n",
    );
    seed_memory(
        &store,
        "name-fallback",
        "Quasar Title",
        "Plain summary",
        "Plain body text.\n",
    );
    seed_memory(
        &store,
        "turkish-case-expand",
        "Regional Notes",
        "Case folding check",
        "Prefix \u{0130} deployment checklist for edge nodes.\n",
    );

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();

    let cjk_hits = index
        .search(&SearchQuery {
            text: "记忆迁移".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();
    let cjk_snippet = cjk_hits[0].snippet.as_deref().unwrap();
    assert!(cjk_snippet.starts_with("..."));
    assert!(cjk_snippet.ends_with("..."));
    assert!(cjk_snippet.contains("[记忆迁移]"));
    assert!(!cjk_snippet.contains('\n'));

    for (query_text, expected_slug, expected_highlight) in [
        ("Nebula", "desc-fallback", "[Nebula]"),
        ("Quasar", "name-fallback", "[Quasar]"),
        ("deployment", "turkish-case-expand", "[deployment]"),
    ] {
        let hits = index
            .search(&SearchQuery {
                text: query_text.to_owned(),
                ..SearchQuery::default()
            })
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].slug, expected_slug);
        assert!(
            hits[0]
                .snippet
                .as_deref()
                .is_some_and(|text| text.contains(expected_highlight))
        );
    }
}

#[test]
fn search_snippet_prefers_word_boundary_over_substring_match() {
    let (_temp, store) = test_store();
    seed_memory(
        &store,
        "gh-word-boundary",
        "CLI Notes",
        "Pull request workflow",
        "Prefix \u{0130} might run gh pr view.\n",
    );
    seed_memory(
        &store,
        "gh-cjk-boundary",
        "CJK Notes",
        "Mixed script workflow",
        "You might 运行gh测试.\n",
    );
    seed_memory(
        &store,
        "gh-substring-fallback",
        "gh notes",
        "Plain summary",
        "You might highlight target here.\n",
    );

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();

    let hits = index
        .search(&SearchQuery {
            text: "gh".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();
    let multi_hits = index
        .search(&SearchQuery {
            text: "gh target".to_owned(),
            ..SearchQuery::default()
        })
        .unwrap();

    let snippet_for = |slug: &str| {
        hits.iter()
            .find(|hit| hit.slug == slug)
            .and_then(|hit| hit.snippet.as_deref())
    };
    let cross_needle_snippet = multi_hits
        .iter()
        .find(|hit| hit.slug == "gh-substring-fallback")
        .and_then(|hit| hit.snippet.as_deref());

    assert_eq!(
        snippet_for("gh-word-boundary"),
        Some("Prefix \u{0130} might run [gh] pr view.")
    );
    assert_eq!(
        snippet_for("gh-cjk-boundary"),
        Some("You might 运行[gh]测试.")
    );
    assert_eq!(
        snippet_for("gh-substring-fallback"),
        Some("You mi[gh]t highlight target here.")
    );
    assert_eq!(
        cross_needle_snippet,
        Some("You might highlight [target] here.")
    );
}

#[test]
fn search_matches_unicode_case_insensitively() {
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
fn search_filters_by_scope_kind_tags_and_limit_across_browse_and_fts() {
    let (_temp, store) = test_store();
    seed_filter_fixtures(&store);

    let mut index = MemoryIndex::open_in_memory().unwrap();
    index.sync(store.paths()).unwrap();

    let untagged = HashSet::from([
        "proj-feedback",
        "proj-feedback-extra",
        "proj-only-git",
        "user-ref",
    ]);
    let tagged = HashSet::from(["proj-feedback", "proj-feedback-extra", "user-ref"]);
    for query_text in ["", "quartz", "qx"] {
        let base_query = SearchQuery {
            text: query_text.to_owned(),
            scopes: vec![MemoryScope::Project, MemoryScope::User],
            kinds: vec![MemoryKind::Feedback, MemoryKind::Reference],
            ..SearchQuery::default()
        };
        let hits = index.search(&base_query).unwrap();
        let slugs: HashSet<&str> = hits.iter().map(|h| h.slug.as_str()).collect();
        assert_eq!(
            slugs, untagged,
            "unexpected untagged hits for `{query_text}`"
        );

        let tag_hits = index
            .search(&SearchQuery {
                tags: vec!["workflow".to_owned(), "git".to_owned()],
                ..base_query
            })
            .unwrap();
        let tag_slugs: HashSet<&str> = tag_hits.iter().map(|h| h.slug.as_str()).collect();
        assert_eq!(
            tag_slugs, tagged,
            "unexpected tag-filtered hits for `{query_text}`"
        );
    }

    let single_scope_query = SearchQuery {
        scopes: vec![MemoryScope::Project],
        kinds: vec![MemoryKind::Feedback],
        tags: vec!["workflow".to_owned(), "git".to_owned()],
        ..SearchQuery::default()
    };
    let project_hits = index.search(&single_scope_query).unwrap();
    let project_slugs: HashSet<&str> = project_hits.iter().map(|h| h.slug.as_str()).collect();
    let limited = index
        .search(&SearchQuery {
            limit: Some(1),
            ..single_scope_query
        })
        .unwrap();
    let zero_limit = index
        .search(&SearchQuery {
            limit: Some(0),
            ..SearchQuery::default()
        })
        .unwrap();

    assert_eq!(
        project_slugs,
        HashSet::from(["proj-feedback", "proj-feedback-extra"])
    );
    assert_eq!(limited.len(), 1);
    assert!(project_slugs.contains(limited[0].slug.as_str()));
    assert_eq!(zero_limit, Vec::new());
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

fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut sidecar = path.as_os_str().to_os_string();
    sidecar.push(suffix);
    PathBuf::from(sidecar)
}

fn seed_filter_fixtures(store: &Store) {
    let fixtures = [
        (
            "proj-feedback",
            MemoryScope::Project,
            MemoryKind::Feedback,
            &["workflow", "git"][..],
        ),
        (
            "proj-feedback-extra",
            MemoryScope::Project,
            MemoryKind::Feedback,
            &["workflow", "git", "review"],
        ),
        (
            "proj-only-git",
            MemoryScope::Project,
            MemoryKind::Feedback,
            &["git"],
        ),
        (
            "user-ref",
            MemoryScope::User,
            MemoryKind::Reference,
            &["workflow", "git"],
        ),
        (
            "proj-project",
            MemoryScope::Project,
            MemoryKind::Project,
            &["workflow", "git"],
        ),
        (
            "user-user",
            MemoryScope::User,
            MemoryKind::User,
            &["workflow", "git"],
        ),
    ];
    for (slug, scope, kind, tags) in fixtures {
        store
            .create(NewMemory {
                slug: Some(slug.to_owned()),
                name: format!("Note {slug}"),
                description: "Filter test".to_owned(),
                kind,
                scope,
                body: "Shared quartz token and qx marker.\n".to_owned(),
                tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            })
            .unwrap();
    }
}
