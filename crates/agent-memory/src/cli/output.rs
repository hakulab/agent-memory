//! Human-readable and JSON formatters for CLI output.

use std::fmt::Write as _;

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
    let mut out = String::new();
    _ = writeln!(out, "project_key: {raw} ({source})");
    _ = writeln!(out, "project_dir: {project_dir}");
    _ = writeln!(out, "global_dir:  {global_dir}");
    _ = writeln!(out, "cache_db:    {cache_db}");
    out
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
        let scope = fm.scope;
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
    let id = &fm.id;
    let name = &fm.name;
    let description = &fm.description;
    let scope = fm.scope;
    let kind = fm.kind;
    let eff = memory.effective_status(now);
    let updated_at = fm.updated_at;
    let mut out = String::new();
    _ = writeln!(out, "slug:        {slug}");
    _ = writeln!(out, "id:          {id}");
    _ = writeln!(out, "name:        {name}");
    _ = writeln!(out, "description: {description}");
    _ = writeln!(out, "scope:       {scope}");
    _ = writeln!(out, "kind:        {kind}");
    _ = writeln!(out, "status:      {eff}");
    _ = writeln!(out, "updated_at:  {updated_at}");
    if !fm.tags.is_empty() {
        let tags = fm.tags.join(", ");
        _ = writeln!(out, "tags:        {tags}");
    }
    if let Some(expires) = fm.expires {
        _ = writeln!(out, "expires:     {expires}");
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
    let scope = memory.frontmatter.scope;
    let id = &memory.frontmatter.id;
    println!("wrote {slug} ({scope}, {id})");
    Ok(())
}

pub(crate) fn print_supersede(out: &SupersedeOutput, json: bool) -> Result<()> {
    if json {
        return print_json(out);
    }

    let old_slug = &out.superseded.slug;
    let new_slug = &out.replacement.slug;
    let scope = out.replacement.frontmatter.scope;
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
    _ = writeln!(
        out,
        "cache_db:    {cache_path} (exists={cache_exists}, size={cache_size}B)"
    );
    _ = writeln!(
        out,
        "dream_state: sessions_since_last={sessions_since_last} consolidated_count={consolidated_count} last_consolidated_at={last}"
    );
    out
}

fn write_scope_status(out: &mut String, label: &str, scope: &ScopeStatus) {
    let total = scope.total;
    let active = scope.by_status.active;
    let stale = scope.by_status.stale;
    let superseded = scope.by_status.superseded;
    let expired = scope.by_status.expired;
    let unmarked_expired = scope.expired_unmarked;
    _ = writeln!(
        out,
        "{label}: total={total} (active={active} stale={stale} superseded={superseded} expired={expired} unmarked_expired={unmarked_expired})"
    );
    let semantic = scope.by_kind.semantic;
    let episodic = scope.by_kind.episodic;
    let feedback = scope.by_kind.feedback;
    let reference = scope.by_kind.reference;
    _ = writeln!(
        out,
        "  kinds: semantic={semantic} episodic={episodic} feedback={feedback} reference={reference}"
    );
    let exists = scope.memory_md.exists;
    let lines = scope.memory_md.lines;
    let max_lines = scope.memory_md.max_lines;
    let bytes = scope.memory_md.bytes;
    let max_bytes = scope.memory_md.max_bytes;
    _ = writeln!(
        out,
        "  MEMORY.md: exists={exists} lines={lines}/{max_lines} bytes={bytes}/{max_bytes}"
    );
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
    use crate::model::{Frontmatter, MemoryKind, MemoryScope, MemoryStatus};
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
                max_lines: 200,
                bytes: 0,
                max_bytes: 25_600,
            },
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
            frontmatter: Frontmatter {
                id: "mem_0123456789ab".to_owned(),
                name: "Short Note".to_owned(),
                description: "Expires after one hour".to_owned(),
                kind: MemoryKind::Episodic,
                scope: MemoryScope::Project,
                status: MemoryStatus::Active,
                created_at: created,
                updated_at: created,
                ttl: Some("1h".to_owned()),
                expires: Some(expires),
                invalidated_at: None,
                supersedes: None,
                superseded_by: None,
                tags: Vec::new(),
                sources: Vec::new(),
                verify_paths: Vec::new(),
                verify_symbols: Vec::new(),
                verified_commit: None,
                last_verified: None,
                promotion: None,
                proposal: None,
            },
            body: "Temporary note.\n".to_owned(),
        };

        let before = format_read(&memory, created);
        let after = format_read(&memory, after_expiry);

        assert!(before.contains("status:      active\n"));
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
        let ran_status = StatusOutput {
            paths: sample_paths(ProjectKeySource::Directory),
            project: empty_scope_status(),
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
        assert!(ran_rendered.contains(
            "dream_state: sessions_since_last=0 consolidated_count=2 last_consolidated_at=2026-03-10T12:00:00Z"
        ));
    }
}
