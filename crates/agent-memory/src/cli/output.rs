//! Human-readable and JSON formatters for CLI output.

use std::fmt::{self, Write as _};
use std::io::{self, Write as _};

use indoc::{formatdoc, writedoc};
use serde::Serialize;

use crate::cli::commands::{IndexOutput, ScopeStatus, StatusOutput};
use crate::dream::{DreamPreflightReport, format_oversized_label};
use crate::error::{Error, Result};
use crate::hooks::{HookOutcome, format_hook_output};
use crate::index::SearchHit;
use crate::model::{DeleteOutput, Memory};
use crate::paths::{ProjectKey, StorePaths};
use crate::state::DreamState;

pub(super) fn print_or_json<T: Serialize + ?Sized>(
    value: &T,
    json: bool,
    format: impl FnOnce(&T) -> String,
) -> Result<()> {
    if json {
        return print_json(value);
    }

    let formatted = format(value);
    write_stdout(format_args!("{formatted}"))
}

pub(super) fn print_hook(outcome: &HookOutcome, json: bool) -> Result<()> {
    if json {
        return print_json(outcome);
    }

    let formatted = format_hook_output(outcome)?;
    if !formatted.is_empty() {
        write_stdout(format_args!("{formatted}\n"))?;
    }
    Ok(())
}

pub(super) fn format_resolve(paths: &StorePaths) -> String {
    let global_dir = paths.global_dir.display();
    let cache_db = paths.cache_db.display();
    if let Some(project) = &paths.project {
        let raw = &project.project_key.raw;
        let source = project.project_key.source;
        let project_dir = project.project_dir.display();
        formatdoc! {"
            project_key: {raw} ({source})
            project_dir: {project_dir}
            global_dir:  {global_dir}
            cache_db:    {cache_db}
        "}
    } else {
        formatdoc! {"
            global_dir:  {global_dir}
            cache_db:    {cache_db}
        "}
    }
}

pub(super) fn format_list(memories: &[Memory]) -> String {
    if memories.is_empty() {
        return "No memories found.\n".to_owned();
    }

    let mut out = String::new();
    for memory in memories {
        let fm = &memory.frontmatter;
        let slug = &memory.slug;
        let scope = memory.scope;
        let kind = fm.kind;
        let name = &fm.name;
        let description = &fm.description;
        _ = writeln!(out, "{slug}  [{scope}|{kind}]  {name} - {description}");
    }
    out
}

pub(super) fn format_read(memory: &Memory) -> String {
    let fm = &memory.frontmatter;
    let slug = &memory.slug;
    let name = &fm.name;
    let description = &fm.description;
    let scope = memory.scope;
    let kind = fm.kind;
    let updated_at = fm.updated_at;
    let mut out = formatdoc! {"
        slug:        {slug}
        name:        {name}
        description: {description}
        scope:       {scope}
        kind:        {kind}
        updated_at:  {updated_at}
    "};
    if !fm.tags.is_empty() {
        let tags = fm.tags.join(", ");
        _ = writeln!(out, "tags:        {tags}");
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
        let hit_score = hit.score;
        let name = &hit.name;
        let description = &hit.description;
        _ = writeln!(
            out,
            "{slug}  [{scope}|{kind}]  ({hit_score:.2})  {name} - {description}"
        );
        if let Some(snippet) = &hit.snippet {
            _ = writeln!(out, "  {snippet}");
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

pub(super) fn format_dream_preflight(report: &DreamPreflightReport) -> String {
    let dry_run = report.dry_run;
    let lock_acquired = report.lock_acquired;
    let mut out = format!("dream-preflight: dry_run={dry_run} lock_acquired={lock_acquired}\n");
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
    let last = state.last_consolidated_display();
    format!(
        "dream-complete: consolidated_count={consolidated_count} sessions_since_last={sessions_since_last} last_consolidated_at={last}\n"
    )
}

pub(super) fn format_status(status: &StatusOutput) -> String {
    let project_key = status
        .paths
        .project_key()
        .map_or("(none)", ProjectKey::as_str);
    let cache_path = status.cache_db.path.display();
    let cache_exists = status.cache_db.exists;
    let cache_size = status.cache_db.size_bytes;
    let sessions_since_last = status.dream_state.sessions_since_last;
    let consolidated_count = status.dream_state.consolidated_count;
    let last = status.dream_state.last_consolidated_display();

    let mut out = String::new();
    _ = writeln!(out, "project_key: {project_key}");
    write_scope_status(
        &mut out,
        "project",
        &status.project,
        status.advisories.topic_max_bytes,
    );
    write_scope_status(
        &mut out,
        "user",
        &status.user,
        status.advisories.topic_max_bytes,
    );
    _ = writedoc! {out, "
        cache_db:    {cache_path} (exists={cache_exists}, size={cache_size}B)
        dream_state: sessions_since_last={sessions_since_last} consolidated_count={consolidated_count} last_consolidated_at={last}
    "};
    out
}

fn print_json<T: Serialize + ?Sized>(value: &T) -> Result<()> {
    let rendered = serde_json::to_string_pretty(value)?;
    write_stdout(format_args!("{rendered}\n"))
}

pub(super) fn write_stdout(args: fmt::Arguments<'_>) -> Result<()> {
    let mut stdout = io::stdout().lock();
    match stdout.write_fmt(args).and_then(|()| stdout.flush()) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(err) => Err(Error::Stdout(err)),
    }
}

fn write_scope_status(
    out: &mut String,
    label: &str,
    scope: &ScopeStatus,
    topic_advisory_bytes: usize,
) {
    let health = &scope.health;
    let total = health.total;
    let user = health.by_kind.user;
    let feedback = health.by_kind.feedback;
    let project = health.by_kind.project;
    let reference = health.by_kind.reference;
    let exists = health.memory_md.exists;
    let lines_display = format_ratio(health.memory_md.lines, health.memory_md.advisory_lines);
    let bytes_display = format_ratio(health.memory_md.bytes, health.memory_md.advisory_bytes);
    let mut md_parts = vec![
        format!("exists={exists}"),
        format!("lines={lines_display}"),
        format!("bytes={bytes_display}"),
    ];
    if health.memory_md.over_advisory {
        md_parts.push("[advisory]".to_owned());
    }
    let memory_md_summary = md_parts.join(" ");
    _ = writedoc! {out, "
        {label}: total={total}
          kinds: user={user} feedback={feedback} project={project} reference={reference}
          MEMORY.md: {memory_md_summary}
    "};
    if !health.oversized_memories.is_empty() {
        let items: Vec<String> = health
            .oversized_memories
            .iter()
            .map(|entry| {
                let slug = &entry.slug;
                let entry_bytes = entry.bytes;
                format!("{slug} ({entry_bytes}B)")
            })
            .collect();
        let joined = items.join(", ");
        let oversized_label = format_oversized_label("oversized", topic_advisory_bytes);
        _ = writeln!(out, "  {oversized_label}: {joined}");
    }
    if !health.corrupt_files.is_empty() {
        let items: Vec<String> = health
            .corrupt_files
            .iter()
            .map(|entry| {
                let slug = &entry.slug;
                let error = &entry.error;
                format!("{slug} ({error})")
            })
            .collect();
        let joined = items.join(", ");
        _ = writeln!(out, "  corrupt: {joined}");
    }
}

fn format_ratio(value: usize, limit: usize) -> String {
    if limit > 0 {
        format!("{value}/{limit}")
    } else {
        value.to_string()
    }
}

#[cfg(test)]
mod tests;
