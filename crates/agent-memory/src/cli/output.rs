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
use crate::verify::{VerifyOutcome, VerifyReport, format_drift_reason};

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

    if memories.is_empty() {
        println!("No memories found.");
        return Ok(());
    }

    for memory in memories {
        let fm = &memory.frontmatter;
        let slug = &memory.slug;
        let scope = memory.scope;
        let kind = fm.kind;
        let eff = memory.effective_status(now);
        let name = &fm.name;
        let description = &fm.description;
        println!("{slug}  [{scope}|{kind}|{eff}]  {name} - {description}");
    }
    Ok(())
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

    let slug = &memory.slug;
    let scope = memory.scope;
    println!("wrote {slug} ({scope})");
    Ok(())
}

pub(crate) fn print_supersede(out: &SupersedeOutput, json: bool) -> Result<()> {
    if json {
        return print_json(out);
    }

    let old_slug = &out.superseded.slug;
    let new_slug = &out.replacement.slug;
    let scope = out.replacement.scope;
    println!("superseded {old_slug} -> {new_slug} ({scope})");
    Ok(())
}

pub(crate) fn print_delete(out: &DeleteOutput, json: bool) -> Result<()> {
    if json {
        return print_json(out);
    }

    let slug = &out.slug;
    let scope = out.scope;
    println!("deleted {slug} ({scope})");
    Ok(())
}

pub(crate) fn print_search(hits: &[SearchHit], json: bool) -> Result<()> {
    if json {
        return print_json(hits);
    }

    if hits.is_empty() {
        println!("No matching memories.");
        return Ok(());
    }

    for hit in hits {
        let slug = &hit.slug;
        let scope = hit.scope;
        let kind = hit.kind;
        let status = hit.status;
        let hit_score = hit.score;
        let name = &hit.name;
        let description = &hit.description;
        println!("{slug}  [{scope}|{kind}|{status}]  ({hit_score:.2})  {name} - {description}");
        if let Some(snippet) = &hit.snippet {
            println!("  {snippet}");
        }
    }
    Ok(())
}

pub(crate) fn print_verify(report: &VerifyReport, json: bool) -> Result<()> {
    if json {
        return print_json(report);
    }

    let checked = report.checked;
    let clean = report.clean;
    let drifted = report.drifted;
    let skipped = report.skipped;
    let applied = report.applied;
    println!(
        "verified: checked={checked} clean={clean} drifted={drifted} skipped={skipped} applied={applied}"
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
        println!("  {slug} ({scope}): {label}");
        for reason in &entry.reasons {
            let detail = format_drift_reason(reason);
            println!("    - {detail}");
        }
    }
    Ok(())
}

pub(crate) fn print_index(out: &IndexOutput, json: bool) -> Result<()> {
    if json {
        return print_json(out);
    }

    let added = out.sync.added;
    let updated = out.sync.updated;
    let removed = out.sync.removed;
    let unchanged = out.sync.unchanged;
    let warnings = out.sync.warnings.len();
    println!(
        "index: added={added} updated={updated} removed={removed} unchanged={unchanged} warnings={warnings}"
    );
    for warning in &out.sync.warnings {
        println!("  warning: {warning}");
    }
    for path in &out.memory_md_paths {
        let display = path.display();
        println!("  rebuilt: {display}");
    }
    Ok(())
}

pub(crate) fn print_gc(report: &GcReport, json: bool) -> Result<()> {
    if json {
        return print_json(report);
    }

    let marked_expired = report.marked_expired;
    let deleted = report.deleted;
    let dry_run = report.dry_run;
    println!("gc: marked_expired={marked_expired} deleted={deleted} dry_run={dry_run}");
    for entry in &report.entries {
        let action = match entry.action {
            GcAction::MarkedExpired => "marked_expired",
            GcAction::Deleted => "deleted",
        };
        let slug = &entry.slug;
        let scope = entry.scope;
        println!("  {slug} ({scope}): {action}");
    }
    Ok(())
}

pub(crate) fn print_dream_preflight(report: &DreamPreflightReport, json: bool) -> Result<()> {
    if json {
        return print_json(report);
    }

    let dry_run = report.dry_run;
    let lock_acquired = report.lock_acquired;
    let verify_drifted = report.verify.drifted;
    let gc_expired = report.gc.marked_expired;
    println!(
        "dream-preflight: dry_run={dry_run} lock_acquired={lock_acquired} verify_drifted={verify_drifted} gc_expired={gc_expired}"
    );
    if let Some(backup) = &report.backup {
        let dir = backup.backup_dir.display();
        let files_copied = backup.files_copied;
        let pruned_backups = backup.pruned_backups;
        println!("backup: {dir} (files_copied={files_copied} pruned_backups={pruned_backups})");
    }
    println!();
    let prompt = &report.prompt;
    print!("{prompt}");
    if !prompt.ends_with('\n') {
        println!();
    }
    Ok(())
}

pub(crate) fn print_dream_complete(state: &DreamState, json: bool) -> Result<()> {
    if json {
        return print_json(state);
    }

    let consolidated_count = state.consolidated_count;
    let sessions_since_last = state.sessions_since_last;
    let last = state
        .last_consolidated_at
        .map_or_else(|| "never".to_owned(), |ts| ts.to_string());
    println!(
        "dream-complete: consolidated_count={consolidated_count} sessions_since_last={sessions_since_last} last_consolidated_at={last}"
    );
    Ok(())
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
    use crate::model::{Frontmatter, MemoryKind, MemoryScope, MemoryStatus, VerifySpec};
    use crate::paths::{ProjectKey, ProjectKeySource};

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

    #[test]
    fn format_resolve_renders_snake_case_project_key_source() {
        let paths = sample_paths(ProjectKeySource::GitOrigin);

        let rendered = format_resolve(&paths);

        assert!(rendered.contains("project_key: app-0123456789ab (git_origin)"));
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
        let memory = Memory {
            slug: "short-note".to_owned(),
            scope: MemoryScope::Project,
            frontmatter: Frontmatter {
                name: "Short Note".to_owned(),
                description: "Expires after one hour".to_owned(),
                kind: MemoryKind::Project,
                status: MemoryStatus::Active,
                tags: Vec::new(),
                updated_at: created,
                expires_at: Some(expires),
                superseded_by: None,
                verify: VerifySpec::default(),
            },
            body: "Temporary note.\n".to_owned(),
        };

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
}
