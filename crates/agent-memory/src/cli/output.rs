//! Human-readable and JSON formatters for CLI output.

use std::fmt::Write as _;

use indoc::{formatdoc, writedoc};
use jiff::Timestamp;
use serde::Serialize;

use crate::cli::commands::{DeleteOutput, IndexOutput, ScopeStatus, StatusOutput, SupersedeOutput};
use crate::dream::DreamPreflightReport;
use crate::error::Result;
use crate::gc::{GcAction, GcReport};
use crate::hooks::{HookOutcome, format_hook_output};
use crate::index::SearchHit;
use crate::model::Memory;
use crate::paths::StorePaths;
use crate::state::DreamState;
use crate::verify::{VerifyOutcome, VerifyReport};

pub(crate) fn print_resolve(paths: &StorePaths, json: bool) -> Result<()> {
    if json {
        return print_json(paths);
    }

    let formatted = format_resolve(paths);
    print!("{formatted}");
    Ok(())
}

fn format_resolve(paths: &StorePaths) -> String {
    let raw = &paths.project_key.raw;
    let source = paths.project_key.source;
    let project_dir = paths.project_dir.display();
    let global_dir = paths.global_dir.display();
    let cache_db = paths.cache_db.display();
    formatdoc! {"
        project_key: {raw} ({source})
        project_dir: {project_dir}
        global_dir:  {global_dir}
        cache_db:    {cache_db}
    "}
}

pub(crate) fn print_list(memories: &[Memory], now: Timestamp, json: bool) -> Result<()> {
    if json {
        return print_json(memories);
    }

    let formatted = format_list(memories, now);
    print!("{formatted}");
    Ok(())
}

fn format_list(memories: &[Memory], now: Timestamp) -> String {
    if memories.is_empty() {
        return "No memories found.\n".to_owned();
    }

    let mut out = String::new();
    for memory in memories {
        let fm = &memory.frontmatter;
        let slug = &memory.slug;
        let scope = memory.scope;
        let kind = fm.kind;
        let eff = memory.effective_status(now);
        let name = &fm.name;
        let description = &fm.description;
        _ = writeln!(
            out,
            "{slug}  [{scope}|{kind}|{eff}]  {name} - {description}"
        );
    }
    out
}

pub(crate) fn print_read(memory: &Memory, now: Timestamp, json: bool) -> Result<()> {
    if json {
        return print_json(memory);
    }

    let formatted = format_read(memory, now);
    print!("{formatted}");
    Ok(())
}

fn format_read(memory: &Memory, now: Timestamp) -> String {
    let fm = &memory.frontmatter;
    let slug = &memory.slug;
    let name = &fm.name;
    let description = &fm.description;
    let scope = memory.scope;
    let kind = fm.kind;
    let eff = memory.effective_status(now);
    let updated_at = fm.updated_at;
    let mut out = formatdoc! {"
        slug:        {slug}
        name:        {name}
        description: {description}
        scope:       {scope}
        kind:        {kind}
        status:      {eff}
        updated_at:  {updated_at}
    "};
    if !fm.tags.is_empty() {
        let tags = fm.tags.join(", ");
        _ = writeln!(out, "tags:        {tags}");
    }
    if let Some(expires_at) = fm.expires_at {
        _ = writeln!(out, "expires_at:  {expires_at}");
    }
    if !memory.body.is_empty() {
        out.push('\n');
        out.push_str(&memory.body);
        if !memory.body.ends_with('\n') {
            out.push('\n');
        }
    }
    out
}

pub(crate) fn print_write(memory: &Memory, json: bool) -> Result<()> {
    if json {
        return print_json(memory);
    }

    let formatted = format_write(memory);
    print!("{formatted}");
    Ok(())
}

fn format_write(memory: &Memory) -> String {
    let slug = &memory.slug;
    let scope = memory.scope;
    format!("wrote {slug} ({scope})\n")
}

pub(crate) fn print_supersede(out: &SupersedeOutput, json: bool) -> Result<()> {
    if json {
        return print_json(out);
    }

    let formatted = format_supersede(out);
    print!("{formatted}");
    Ok(())
}

fn format_supersede(out: &SupersedeOutput) -> String {
    let old_slug = &out.superseded.slug;
    let new_slug = &out.replacement.slug;
    let scope = out.replacement.scope;
    format!("superseded {old_slug} -> {new_slug} ({scope})\n")
}

pub(crate) fn print_delete(out: &DeleteOutput, json: bool) -> Result<()> {
    if json {
        return print_json(out);
    }

    let formatted = format_delete(out);
    print!("{formatted}");
    Ok(())
}

fn format_delete(out: &DeleteOutput) -> String {
    let slug = &out.slug;
    let scope = out.scope;
    format!("deleted {slug} ({scope})\n")
}

pub(crate) fn print_search(hits: &[SearchHit], json: bool) -> Result<()> {
    if json {
        return print_json(hits);
    }

    let formatted = format_search(hits);
    print!("{formatted}");
    Ok(())
}

fn format_search(hits: &[SearchHit]) -> String {
    if hits.is_empty() {
        return "No matching memories.\n".to_owned();
    }

    let mut out = String::new();
    for hit in hits {
        let slug = &hit.slug;
        let scope = hit.scope;
        let kind = hit.kind;
        let status = hit.status;
        let hit_score = hit.score;
        let name = &hit.name;
        let description = &hit.description;
        _ = writeln!(
            out,
            "{slug}  [{scope}|{kind}|{status}]  ({hit_score:.2})  {name} - {description}"
        );
        if let Some(snippet) = &hit.snippet {
            _ = writeln!(out, "  {snippet}");
        }
    }
    out
}

pub(crate) fn print_verify(report: &VerifyReport, json: bool) -> Result<()> {
    if json {
        return print_json(report);
    }

    let formatted = format_verify(report);
    print!("{formatted}");
    Ok(())
}

fn format_verify(report: &VerifyReport) -> String {
    let checked = report.checked;
    let clean = report.clean;
    let drifted = report.drifted;
    let skipped = report.skipped;
    let applied = report.applied;
    let mut out = format!(
        "verified: checked={checked} clean={clean} drifted={drifted} skipped={skipped} applied={applied}\n"
    );
    for entry in &report.entries {
        if entry.outcome == VerifyOutcome::Skipped {
            continue;
        }
        let label = match entry.outcome {
            VerifyOutcome::Clean => "clean",
            VerifyOutcome::Drifted => "drifted",
            VerifyOutcome::Skipped => "skipped",
        };
        let slug = &entry.slug;
        let scope = entry.scope;
        _ = writeln!(out, "  {slug} ({scope}): {label}");
        for reason in &entry.reasons {
            _ = writeln!(out, "    - {reason}");
        }
    }
    out
}

pub(crate) fn print_index(out: &IndexOutput, json: bool) -> Result<()> {
    if json {
        return print_json(out);
    }

    let formatted = format_index(out);
    print!("{formatted}");
    Ok(())
}

fn format_index(out: &IndexOutput) -> String {
    let added = out.sync.added;
    let updated = out.sync.updated;
    let removed = out.sync.removed;
    let unchanged = out.sync.unchanged;
    let warnings = out.sync.warnings.len();
    let mut buf = format!(
        "index: added={added} updated={updated} removed={removed} unchanged={unchanged} warnings={warnings}\n"
    );
    for warning in &out.sync.warnings {
        _ = writeln!(buf, "  warning: {warning}");
    }
    for path in &out.memory_md_paths {
        let display = path.display();
        _ = writeln!(buf, "  rebuilt: {display}");
    }
    buf
}

pub(crate) fn print_gc(report: &GcReport, json: bool) -> Result<()> {
    if json {
        return print_json(report);
    }

    let formatted = format_gc(report);
    print!("{formatted}");
    Ok(())
}

fn format_gc(report: &GcReport) -> String {
    let marked_expired = report.marked_expired;
    let deleted = report.deleted;
    let dry_run = report.dry_run;
    let mut out =
        format!("gc: marked_expired={marked_expired} deleted={deleted} dry_run={dry_run}\n");
    for entry in &report.entries {
        let action = match entry.action {
            GcAction::MarkedExpired => "marked_expired",
            GcAction::Deleted => "deleted",
        };
        let slug = &entry.slug;
        let scope = entry.scope;
        _ = writeln!(out, "  {slug} ({scope}): {action}");
    }
    out
}

pub(crate) fn print_dream_preflight(report: &DreamPreflightReport, json: bool) -> Result<()> {
    if json {
        return print_json(report);
    }

    let formatted = format_dream_preflight(report);
    print!("{formatted}");
    Ok(())
}

fn format_dream_preflight(report: &DreamPreflightReport) -> String {
    let dry_run = report.dry_run;
    let lock_acquired = report.lock_acquired;
    let verify_drifted = report.verify.drifted;
    let gc_expired = report.gc.marked_expired;
    let mut out = format!(
        "dream-preflight: dry_run={dry_run} lock_acquired={lock_acquired} verify_drifted={verify_drifted} gc_expired={gc_expired}\n"
    );
    if let Some(backup) = &report.backup {
        let dir = backup.backup_dir.display();
        let files_copied = backup.files_copied;
        let pruned_backups = backup.pruned_backups;
        _ = writeln!(
            out,
            "backup: {dir} (files_copied={files_copied} pruned_backups={pruned_backups})"
        );
    }
    out.push('\n');
    out.push_str(&report.prompt);
    if !report.prompt.ends_with('\n') {
        out.push('\n');
    }
    out
}

pub(crate) fn print_dream_complete(state: &DreamState, json: bool) -> Result<()> {
    if json {
        return print_json(state);
    }

    let formatted = format_dream_complete(state);
    print!("{formatted}");
    Ok(())
}

fn format_dream_complete(state: &DreamState) -> String {
    let consolidated_count = state.consolidated_count;
    let sessions_since_last = state.sessions_since_last;
    let last = state
        .last_consolidated_at
        .map_or_else(|| "never".to_owned(), |ts| ts.to_string());
    format!(
        "dream-complete: consolidated_count={consolidated_count} sessions_since_last={sessions_since_last} last_consolidated_at={last}\n"
    )
}

pub(crate) fn print_hook(outcome: &HookOutcome, json: bool) -> Result<()> {
    if json {
        return print_json(outcome);
    }

    let formatted = format_hook_output(outcome)?;
    if !formatted.is_empty() {
        println!("{formatted}");
    }
    Ok(())
}

pub(crate) fn print_status(status: &StatusOutput, json: bool) -> Result<()> {
    if json {
        return print_json(status);
    }

    let formatted = format_status(status);
    print!("{formatted}");
    Ok(())
}

fn format_status(status: &StatusOutput) -> String {
    let project_key = &status.paths.project_key.raw;
    let cache_path = status.cache_db.path.display();
    let cache_exists = status.cache_db.exists;
    let cache_size = status.cache_db.size_bytes;
    let sessions_since_last = status.dream_state.sessions_since_last;
    let consolidated_count = status.dream_state.consolidated_count;
    let last = status
        .dream_state
        .last_consolidated_at
        .map_or_else(|| "never".to_owned(), |ts| ts.to_string());

    let mut out = String::new();
    _ = writeln!(out, "project_key: {project_key}");
    write_scope_status(&mut out, "project", &status.project);
    write_scope_status(&mut out, "user", &status.user);
    _ = writedoc! {
        out,
        "
        cache_db:    {cache_path} (exists={cache_exists}, size={cache_size}B)
        dream_state: sessions_since_last={sessions_since_last} consolidated_count={consolidated_count} last_consolidated_at={last}
        "
    };
    out
}

fn write_scope_status(out: &mut String, label: &str, scope: &ScopeStatus) {
    let total = scope.total;
    let active = scope.by_status.active;
    let stale = scope.by_status.stale;
    let superseded = scope.by_status.superseded;
    let expired = scope.by_status.expired;
    let unmarked_expired = scope.expired_unmarked;
    let user = scope.by_kind.user;
    let feedback = scope.by_kind.feedback;
    let project = scope.by_kind.project;
    let reference = scope.by_kind.reference;
    let exists = scope.memory_md.exists;
    let lines = scope.memory_md.lines;
    let max_lines = scope.memory_md.max_lines;
    let bytes = scope.memory_md.bytes;
    let max_bytes = scope.memory_md.max_bytes;
    _ = writedoc! {
        out,
        "
        {label}: total={total} (active={active} stale={stale} superseded={superseded} expired={expired} unmarked_expired={unmarked_expired})
          kinds: user={user} feedback={feedback} project={project} reference={reference}
          MEMORY.md: exists={exists} lines={lines}/{max_lines} bytes={bytes}/{max_bytes}
        "
    };
    if !scope.oversized.is_empty() {
        let items: Vec<String> = scope
            .oversized
            .iter()
            .map(|entry| {
                let slug = &entry.slug;
                let entry_bytes = entry.bytes;
                format!("{slug} ({entry_bytes}B)")
            })
            .collect();
        let joined = items.join(", ");
        _ = writeln!(out, "  oversized (>8KiB): {joined}");
    }
}

fn print_json<T: Serialize + ?Sized>(value: &T) -> Result<()> {
    let rendered = serde_json::to_string_pretty(value)?;
    println!("{rendered}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use jiff::SignedDuration;

    use super::*;
    use crate::cli::commands::{CacheDbStatus, KindCounts, MemoryMdStatus, StatusCounts};
    use crate::dream::{BackupReport, MemoryMdHealth, StoreHealthSnapshot};
    use crate::gc::GcEntry;
    use crate::index::SyncReport;
    use crate::model::{Frontmatter, MemoryKind, MemoryScope, MemoryStatus, VerifySpec};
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
        project.oversized.push(crate::dream::OversizedMemory {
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
          oversized (>8KiB): large-note (9000B)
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
}
