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

pub(super) fn print_or_json<T: Serialize + ?Sized>(
    value: &T,
    json: bool,
    format: impl FnOnce(&T) -> String,
) -> Result<()> {
    if json {
        return print_json(value);
    }

    let formatted = format(value);
    print!("{formatted}");
    Ok(())
}

pub(super) fn print_hook(outcome: &HookOutcome, json: bool) -> Result<()> {
    if json {
        return print_json(outcome);
    }

    let formatted = format_hook_output(outcome)?;
    if !formatted.is_empty() {
        println!("{formatted}");
    }
    Ok(())
}

pub(super) fn format_resolve(paths: &StorePaths) -> String {
    let raw = &paths.project_key.raw;
    let source = paths.project_key.source;
    let project_dir = paths.project_dir.display();
    let global_dir = paths.global_dir.display();
    let cache_db = paths.cache_db.display();
    formatdoc! {
        "
        project_key: {raw} ({source})
        project_dir: {project_dir}
        global_dir:  {global_dir}
        cache_db:    {cache_db}
        "
    }
}

pub(super) fn format_list(memories: &[Memory], now: Timestamp) -> String {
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

pub(super) fn format_read(memory: &Memory, now: Timestamp) -> String {
    let fm = &memory.frontmatter;
    let slug = &memory.slug;
    let name = &fm.name;
    let description = &fm.description;
    let scope = memory.scope;
    let kind = fm.kind;
    let eff = memory.effective_status(now);
    let updated_at = fm.updated_at;
    let mut out = formatdoc! {
        "
        slug:        {slug}
        name:        {name}
        description: {description}
        scope:       {scope}
        kind:        {kind}
        status:      {eff}
        updated_at:  {updated_at}
        "
    };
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

pub(super) fn format_write(memory: &Memory) -> String {
    let slug = &memory.slug;
    let scope = memory.scope;
    format!("wrote {slug} ({scope})\n")
}

pub(super) fn format_supersede(out: &SupersedeOutput) -> String {
    let old_slug = &out.superseded.slug;
    let new_slug = &out.replacement.slug;
    let scope = out.replacement.scope;
    format!("superseded {old_slug} -> {new_slug} ({scope})\n")
}

pub(super) fn format_delete(out: &DeleteOutput) -> String {
    let slug = &out.slug;
    let scope = out.scope;
    format!("deleted {slug} ({scope})\n")
}

pub(super) fn format_search(hits: &[SearchHit]) -> String {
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

pub(super) fn format_verify(report: &VerifyReport) -> String {
    let checked = report.checked;
    let clean = report.clean;
    let drifted = report.drifted;
    let skipped = report.skipped;
    let applied = report.applied;
    let mut out = format!(
        "verified: checked={checked} clean={clean} drifted={drifted} skipped={skipped} applied={applied}\n"
    );
    for entry in &report.entries {
        let label = match entry.outcome {
            VerifyOutcome::Clean => "clean",
            VerifyOutcome::Drifted => "drifted",
            VerifyOutcome::Skipped => continue,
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

pub(super) fn format_index(out: &IndexOutput) -> String {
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

pub(super) fn format_gc(report: &GcReport) -> String {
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

pub(super) fn format_dream_preflight(report: &DreamPreflightReport) -> String {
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

pub(super) fn format_dream_complete(state: &DreamState) -> String {
    let consolidated_count = state.consolidated_count;
    let sessions_since_last = state.sessions_since_last;
    let last = state
        .last_consolidated_at
        .map_or_else(|| "never".to_owned(), |ts| ts.to_string());
    format!(
        "dream-complete: consolidated_count={consolidated_count} sessions_since_last={sessions_since_last} last_consolidated_at={last}\n"
    )
}

pub(super) fn format_status(status: &StatusOutput) -> String {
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

fn print_json<T: Serialize + ?Sized>(value: &T) -> Result<()> {
    let rendered = serde_json::to_string_pretty(value)?;
    println!("{rendered}");
    Ok(())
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

#[cfg(test)]
mod tests;
