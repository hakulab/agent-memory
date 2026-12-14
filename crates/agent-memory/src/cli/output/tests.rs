//! Unit tests for CLI human-readable output formatting.

use std::path::PathBuf;

use jiff::SignedDuration;

use super::*;
use crate::cli::commands::{CacheDbStatus, KindCounts, MemoryMdStatus};
use crate::dream::{BackupReport, MemoryMdHealth, OversizedMemory, StoreHealthSnapshot};
use crate::gc::GcEntry;
use crate::index::SyncReport;
use crate::model::{Frontmatter, MemoryKind, MemoryScope, MemoryStatus, StatusCounts, VerifySpec};
use crate::paths::{ProjectKey, ProjectKeySource};
use crate::verify::{DriftReason, VerifyEntry};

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

    insta::assert_snapshot!(format_list(&[], ts), @"No memories found.");
    insta::assert_snapshot!(
        format_list(&[mem], ts),
        @"human-note  [project|project|active]  Human Note - Readable output"
    );
}

#[test]
fn format_read_shows_effective_status_for_expired_memory() {
    let created: Timestamp = "2026-03-01T00:00:00Z".parse().unwrap();
    let expires = created
        .checked_add(SignedDuration::from_secs(3_600))
        .unwrap();
    let after_expiry = created
        .checked_add(SignedDuration::from_secs(7_200))
        .unwrap();
    let mut memory = sample_memory(
        "short-note",
        "Short Note",
        "Expires after one hour",
        created,
    );
    memory.frontmatter.tags = vec!["temp".to_owned(), "ops".to_owned()];
    memory.frontmatter.expires_at = Some(expires);
    memory.body = "Temporary note.\n".to_owned();

    let before = format_read(&memory, created);
    let after = format_read(&memory, after_expiry);

    insta::assert_snapshot!(before, @"
    slug:        short-note
    name:        Short Note
    description: Expires after one hour
    scope:       project
    kind:        project
    status:      active
    updated_at:  2026-03-01T00:00:00Z
    tags:        temp, ops
    expires_at:  2026-03-01T01:00:00Z

    Temporary note.
    ");
    assert!(after.contains("status:      expired\n"));
}

#[test]
fn format_mutation_outputs_render_concise_summaries() {
    let ts: Timestamp = "2026-03-01T00:00:00Z".parse().unwrap();
    let old = sample_memory("note", "Note", "Original note", ts);
    let replacement = sample_memory("note-v2", "Note V2", "Replacement", ts);

    insta::assert_snapshot!(format_write(&old), @"wrote note (project)");
    insta::assert_snapshot!(
        format_supersede(&SupersedeOutput {
            superseded: old,
            replacement,
        }),
        @"superseded note -> note-v2 (project)"
    );
    insta::assert_snapshot!(
        format_delete(&DeleteOutput {
            slug: "note-v2".to_owned(),
            scope: MemoryScope::Project,
            deleted: true,
        }),
        @"deleted note-v2 (project)"
    );
}

#[test]
fn format_search_renders_empty_and_hits_with_snippets() {
    let ts: Timestamp = "2026-03-01T00:00:00Z".parse().unwrap();
    let hit = SearchHit {
        slug: "human-note".to_owned(),
        scope: MemoryScope::Project,
        kind: MemoryKind::Project,
        status: MemoryStatus::Active,
        name: "Human Note".to_owned(),
        description: "Readable output".to_owned(),
        tags: vec!["docs".to_owned()],
        updated_at: ts,
        expires_at: None,
        snippet: Some("Hello [human].".to_owned()),
        score: 1.25,
    };

    insta::assert_snapshot!(format_search(&[]), @"No matching memories.");
    insta::assert_snapshot!(format_search(&[hit]), @"
    human-note  [project|project|active]  (1.25)  Human Note - Readable output
      Hello [human].
    ");
}

#[test]
fn format_verify_index_and_gc_render_reports() {
    let verify_report = VerifyReport {
        checked: 2,
        clean: 1,
        drifted: 1,
        skipped: 1,
        applied: true,
        head_commit: None,
        entries: vec![
            VerifyEntry {
                slug: "clean-note".to_owned(),
                scope: MemoryScope::Project,
                outcome: VerifyOutcome::Clean,
                reasons: Vec::new(),
            },
            VerifyEntry {
                slug: "drifted-note".to_owned(),
                scope: MemoryScope::Project,
                outcome: VerifyOutcome::Drifted,
                reasons: vec![DriftReason::MissingPath {
                    path: "missing.rs".to_owned(),
                }],
            },
            VerifyEntry {
                slug: "skipped-note".to_owned(),
                scope: MemoryScope::User,
                outcome: VerifyOutcome::Skipped,
                reasons: Vec::new(),
            },
        ],
    };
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
    let gc_report = GcReport {
        marked_expired: 1,
        deleted: 1,
        dry_run: false,
        entries: vec![
            GcEntry {
                slug: "expiring-note".to_owned(),
                scope: MemoryScope::Project,
                action: GcAction::MarkedExpired,
            },
            GcEntry {
                slug: "stale-note".to_owned(),
                scope: MemoryScope::User,
                action: GcAction::Deleted,
            },
        ],
    };

    insta::assert_snapshot!(format_verify(&verify_report), @"
    verified: checked=2 clean=1 drifted=1 skipped=1 applied=true
      clean-note (project): clean
      drifted-note (project): drifted
        - missing path `missing.rs`
    ");
    insta::assert_snapshot!(format_index(&index_output), @"
    index: added=1 updated=2 removed=0 unchanged=3 warnings=1
      warning: broken.md: invalid frontmatter
      rebuilt: /tmp/project/MEMORY.md
    ");
    insta::assert_snapshot!(format_gc(&gc_report), @"
    gc: marked_expired=1 deleted=1 dry_run=false
      expiring-note (project): marked_expired
      stale-note (user): deleted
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
        verify: VerifyReport {
            drifted: 1,
            ..VerifyReport::default()
        },
        gc: GcReport {
            marked_expired: 2,
            ..GcReport::default()
        },
        health: StoreHealthSnapshot {
            project_total: 0,
            project_active: 0,
            project_stale: 0,
            project_expired: 0,
            project_superseded: 0,
            user_total: 0,
            project_memory_md: MemoryMdHealth {
                exists: false,
                lines: 0,
                max_lines: 150,
                bytes: 0,
                max_bytes: 8_192,
                over_budget: false,
            },
            oversized_memories: Vec::new(),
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
    dream-preflight: dry_run=false lock_acquired=true verify_drifted=1 gc_expired=2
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
    let never_status = StatusOutput {
        paths: sample_paths(ProjectKeySource::Directory),
        project: empty_scope_status(),
        user: empty_scope_status(),
        cache_db: CacheDbStatus {
            path: PathBuf::from("/tmp/index.sqlite"),
            exists: false,
            size_bytes: 0,
        },
        dream_state: DreamState::default(),
    };
    let ts: Timestamp = "2026-03-10T12:00:00Z".parse().unwrap();
    let mut project = empty_scope_status();
    project.oversized.push(OversizedMemory {
        slug: "large-note".to_owned(),
        scope: MemoryScope::Project,
        bytes: 9_000,
    });
    let ran_status = StatusOutput {
        paths: sample_paths(ProjectKeySource::Directory),
        project,
        user: empty_scope_status(),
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
    project: total=0 (active=0 stale=0 superseded=0 expired=0 unmarked_expired=0)
      kinds: user=0 feedback=0 project=0 reference=0
      MEMORY.md: exists=false lines=0/150 bytes=0/8192
      oversized (> 8 KiB): large-note (9000B)
    user: total=0 (active=0 stale=0 superseded=0 expired=0 unmarked_expired=0)
      kinds: user=0 feedback=0 project=0 reference=0
      MEMORY.md: exists=false lines=0/150 bytes=0/8192
    cache_db:    /tmp/index.sqlite (exists=false, size=0B)
    dream_state: sessions_since_last=0 consolidated_count=2 last_consolidated_at=2026-03-10T12:00:00Z
    ");
}

fn sample_paths(source: ProjectKeySource) -> StorePaths {
    StorePaths {
        project_key: ProjectKey {
            raw: "app-0123456789ab".to_owned(),
            source,
        },
        global_dir: PathBuf::from("/tmp/data/global"),
        project_dir: PathBuf::from("/tmp/data/projects/app-0123456789ab"),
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
            status: MemoryStatus::Active,
            tags: Vec::new(),
            updated_at,
            expires_at: None,
            superseded_by: None,
            verify: VerifySpec::default(),
        },
        body: String::new(),
    }
}

fn empty_scope_status() -> ScopeStatus {
    ScopeStatus {
        total: 0,
        by_kind: KindCounts::default(),
        by_status: StatusCounts::default(),
        expired_unmarked: 0,
        memory_md: MemoryMdStatus {
            path: PathBuf::from("/tmp/MEMORY.md"),
            exists: false,
            lines: 0,
            max_lines: 150,
            bytes: 0,
            max_bytes: 8_192,
        },
        oversized: Vec::new(),
    }
}
