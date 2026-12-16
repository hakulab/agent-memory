//! Unit tests for CLI human-readable output formatting.

use std::path::PathBuf;

use jiff::Timestamp;

use super::*;
use crate::cli::commands::CacheDbStatus;
use crate::config::AdvisoryConfig;
use crate::dream::{
    BackupReport, MemoryMdHealth, OversizedMemory, ScopeHealth, StoreHealthSnapshot,
};
use crate::index::SyncReport;
use crate::model::{Frontmatter, KindCounts, MemoryKind, MemoryScope};
use crate::paths::{ProjectKey, ProjectKeySource, ProjectPaths};
use crate::store::CorruptMemory;

#[test]
fn format_resolve_renders_snake_case_project_key_source() {
    let paths = sample_paths(ProjectKeySource::GitOrigin);

    let rendered = format_resolve(&paths);

    insta::assert_snapshot!(rendered, @"
    project_key: app-0123456789ab (git_origin)
    project_dir: /tmp/data/projects/app-0123456789ab
    global_dir:  /tmp/data/global
    cache_db:    /tmp/cache/app-0123456789ab/index.sqlite
    ");
}

#[test]
fn format_list_handles_empty_and_populated_memories() {
    let ts: Timestamp = "2026-03-01T00:00:00Z".parse().unwrap();
    let mem = sample_memory("human-note", "Human Note", "Readable output", ts);

    insta::assert_snapshot!(format_list(&[]), @"No memories found.");
    insta::assert_snapshot!(
        format_list(&[mem]),
        @"human-note  [project|project]  Human Note - Readable output"
    );
}

#[test]
fn format_read_renders_metadata_tags_and_body() {
    let created: Timestamp = "2026-03-01T00:00:00Z".parse().unwrap();
    let mut memory = sample_memory("short-note", "Short Note", "Concise summary", created);
    memory.frontmatter.tags = vec!["temp".to_owned(), "ops".to_owned()];
    memory.body = "Temporary note.\n".to_owned();

    insta::assert_snapshot!(format_read(&memory), @"
    slug:        short-note
    name:        Short Note
    description: Concise summary
    scope:       project
    kind:        project
    updated_at:  2026-03-01T00:00:00Z
    tags:        temp, ops

    Temporary note.
    ");
}

#[test]
fn format_mutation_outputs_render_concise_summaries() {
    let ts: Timestamp = "2026-03-01T00:00:00Z".parse().unwrap();
    let memory = sample_memory("note", "Note", "Original note", ts);

    insta::assert_snapshot!(format_write(&memory), @"wrote note (project)");
    insta::assert_snapshot!(
        format_delete(&DeleteOutput {
            slug: "note".to_owned(),
            scope: MemoryScope::Project,
            deleted: true,
        }),
        @"deleted note (project)"
    );
}

#[test]
fn format_search_renders_empty_and_hits_with_snippets() {
    let ts: Timestamp = "2026-03-01T00:00:00Z".parse().unwrap();
    let hit = SearchHit {
        slug: "human-note".to_owned(),
        scope: MemoryScope::Project,
        kind: MemoryKind::Project,
        name: "Human Note".to_owned(),
        description: "Readable output".to_owned(),
        tags: vec!["docs".to_owned()],
        updated_at: ts,
        snippet: Some("Hello [human].".to_owned()),
        score: 1.25,
    };

    insta::assert_snapshot!(format_search(&[]), @"No matching memories.");
    insta::assert_snapshot!(format_search(&[hit]), @"
    human-note  [project|project]  (1.25)  Human Note - Readable output
      Hello [human].
    ");
}

#[test]
fn format_index_renders_sync_report() {
    let index_output = IndexOutput {
        sync: SyncReport {
            added: 1,
            updated: 2,
            removed: 0,
            unchanged: 3,
            warnings: vec!["broken.md: invalid frontmatter".to_owned()],
        },
        memory_md_paths: vec![PathBuf::from("/tmp/project/MEMORY.md")],
    };

    insta::assert_snapshot!(format_index(&index_output), @"
    index: added=1 updated=2 removed=0 unchanged=3 warnings=1
      warning: broken.md: invalid frontmatter
      rebuilt: /tmp/project/MEMORY.md
    ");
}

#[test]
fn format_dream_outputs_render_preflight_and_complete() {
    let preflight = DreamPreflightReport {
        dry_run: false,
        lock_acquired: true,
        backup: Some(BackupReport {
            backup_dir: PathBuf::from("/tmp/backups/20260412T153000Z"),
            files_copied: 3,
            pruned_backups: 1,
        }),
        health: StoreHealthSnapshot {
            project: empty_scope_health(MemoryScope::Project, &AdvisoryConfig::default()),
            user: empty_scope_health(MemoryScope::User, &AdvisoryConfig::default()),
        },
        graduation_targets: Vec::new(),
        dream_state: DreamState::default(),
        prompt: "# Memory Consolidation (Dream)\n".to_owned(),
    };
    let completed = DreamState {
        last_consolidated_at: Some("2026-03-10T12:00:00Z".parse().unwrap()),
        sessions_since_last: 0,
        consolidated_count: 2,
        ..DreamState::default()
    };

    insta::assert_snapshot!(format_dream_preflight(&preflight), @"
    dream-preflight: dry_run=false lock_acquired=true
    backup: /tmp/backups/20260412T153000Z (files_copied=3 pruned_backups=1)

    # Memory Consolidation (Dream)
    ");
    insta::assert_snapshot!(
        format_dream_complete(&completed),
        @"dream-complete: consolidated_count=2 sessions_since_last=0 last_consolidated_at=2026-03-10T12:00:00Z"
    );
}

#[test]
fn format_status_includes_last_consolidated_at() {
    let advisories = AdvisoryConfig::default();
    let never_status = StatusOutput {
        paths: sample_paths(ProjectKeySource::Directory),
        advisories: advisories.clone(),
        project: empty_scope_status(MemoryScope::Project, &advisories),
        user: empty_scope_status(MemoryScope::User, &advisories),
        cache_db: CacheDbStatus {
            path: PathBuf::from("/tmp/index.sqlite"),
            exists: false,
            size_bytes: 0,
        },
        dream_state: DreamState::default(),
    };
    let ts: Timestamp = "2026-03-10T12:00:00Z".parse().unwrap();
    let mut project = empty_scope_status(MemoryScope::Project, &advisories);
    project.health.oversized_memories.push(OversizedMemory {
        slug: "large-note".to_owned(),
        scope: MemoryScope::Project,
        bytes: 9_000,
    });
    let ran_status = StatusOutput {
        paths: sample_paths(ProjectKeySource::Directory),
        advisories: advisories.clone(),
        project,
        user: empty_scope_status(MemoryScope::User, &advisories),
        cache_db: CacheDbStatus {
            path: PathBuf::from("/tmp/index.sqlite"),
            exists: false,
            size_bytes: 0,
        },
        dream_state: DreamState {
            last_consolidated_at: Some(ts),
            sessions_since_last: 0,
            consolidated_count: 2,
            ..DreamState::default()
        },
    };

    let never_rendered = format_status(&never_status);
    let ran_rendered = format_status(&ran_status);

    assert!(never_rendered.contains(
        "dream_state: sessions_since_last=0 consolidated_count=0 last_consolidated_at=never"
    ));
    insta::assert_snapshot!(ran_rendered, @"
    project_key: app-0123456789ab
    project: total=0
      kinds: user=0 feedback=0 project=0 reference=0
      MEMORY.md: exists=false lines=0/150 bytes=0/8192
      oversized (> 8 KiB): large-note (9000B)
    user: total=0
      kinds: user=0 feedback=0 project=0 reference=0
      MEMORY.md: exists=false lines=0/150 bytes=0/8192
    cache_db:    /tmp/index.sqlite (exists=false, size=0B)
    dream_state: sessions_since_last=0 consolidated_count=2 last_consolidated_at=2026-03-10T12:00:00Z
    ");
}

#[test]
fn format_status_reflects_over_advisory_and_disabled_thresholds() {
    let advisories = AdvisoryConfig {
        index_max_lines: 0,
        index_max_bytes: 100,
        topic_max_bytes: 500,
    };
    let mut project = empty_scope_status(MemoryScope::Project, &advisories);
    project.health.memory_md.exists = true;
    project.health.memory_md.lines = 12;
    project.health.memory_md.bytes = 120;
    project.health.memory_md.over_advisory = true;
    project.health.oversized_memories.push(OversizedMemory {
        slug: "big-note".to_owned(),
        scope: MemoryScope::Project,
        bytes: 600,
    });
    project.health.corrupt_files.push(CorruptMemory {
        slug: "broken-note".to_owned(),
        scope: MemoryScope::Project,
        path: PathBuf::from("/tmp/data/projects/app/memories/broken-note.md"),
        error: "invalid frontmatter".to_owned(),
    });
    let status = StatusOutput {
        paths: sample_paths(ProjectKeySource::Directory),
        advisories: advisories.clone(),
        project,
        user: empty_scope_status(MemoryScope::User, &advisories),
        cache_db: CacheDbStatus {
            path: PathBuf::from("/tmp/index.sqlite"),
            exists: false,
            size_bytes: 0,
        },
        dream_state: DreamState::default(),
    };

    insta::assert_snapshot!(format_status(&status), @"
    project_key: app-0123456789ab
    project: total=0
      kinds: user=0 feedback=0 project=0 reference=0
      MEMORY.md: exists=true lines=12 bytes=120/100 [advisory]
      oversized (> 500 bytes): big-note (600B)
      corrupt: broken-note (invalid frontmatter)
    user: total=0
      kinds: user=0 feedback=0 project=0 reference=0
      MEMORY.md: exists=false lines=0 bytes=0/100
    cache_db:    /tmp/index.sqlite (exists=false, size=0B)
    dream_state: sessions_since_last=0 consolidated_count=0 last_consolidated_at=never
    ");
}

fn sample_paths(source: ProjectKeySource) -> StorePaths {
    StorePaths {
        project: Some(ProjectPaths {
            project_key: ProjectKey {
                raw: "app-0123456789ab".to_owned(),
                source,
            },
            project_dir: PathBuf::from("/tmp/data/projects/app-0123456789ab"),
        }),
        global_dir: PathBuf::from("/tmp/data/global"),
        cache_db: PathBuf::from("/tmp/cache/app-0123456789ab/index.sqlite"),
    }
}

fn sample_memory(slug: &str, name: &str, description: &str, updated_at: Timestamp) -> Memory {
    Memory {
        slug: slug.to_owned(),
        scope: MemoryScope::Project,
        frontmatter: Frontmatter {
            name: name.to_owned(),
            description: description.to_owned(),
            kind: MemoryKind::Project,
            tags: Vec::new(),
            updated_at,
        },
        body: String::new(),
    }
}

fn empty_scope_health(scope: MemoryScope, advisories: &AdvisoryConfig) -> ScopeHealth {
    ScopeHealth {
        scope,
        total: 0,
        by_kind: KindCounts::default(),
        memory_md: MemoryMdHealth {
            exists: false,
            lines: 0,
            advisory_lines: advisories.index_max_lines,
            bytes: 0,
            advisory_bytes: advisories.index_max_bytes,
            over_advisory: false,
        },
        oversized_memories: Vec::new(),
        corrupt_files: Vec::new(),
    }
}

fn empty_scope_status(scope: MemoryScope, advisories: &AdvisoryConfig) -> ScopeStatus {
    ScopeStatus {
        memory_md_path: PathBuf::from("/tmp/MEMORY.md"),
        health: empty_scope_health(scope, advisories),
    }
}
