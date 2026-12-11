//! Human-readable and JSON formatters for CLI output.

use jiff::Timestamp;
use serde::Serialize;

use crate::cli::commands::{DeleteOutput, IndexOutput, ScopeStatus, StatusOutput, SupersedeOutput};
use crate::dream::DreamPreflightReport;
use crate::error::Result;
use crate::gc::{GcAction, GcReport};
use crate::hooks::{HookOutcome, format_hook_output};
use crate::index::SearchHit;
use crate::migrate::{MigrateAction, MigrateReport};
use crate::model::Memory;
use crate::paths::StorePaths;
use crate::verify::{DriftReason, VerifyOutcome, VerifyReport};

pub(crate) fn print_resolve(paths: &StorePaths, json: bool) -> Result<()> {
    if json {
        return print_json(paths);
    }

    println!(
        "project_key: {} ({:?})",
        paths.project_key.raw, paths.project_key.source
    );
    println!("project_dir: {}", paths.project_dir.display());
    println!("global_dir:  {}", paths.global_dir.display());
    println!("cache_db:    {}", paths.cache_db.display());
    Ok(())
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
        let eff = memory.effective_status(now);
        println!(
            "{}  [{}|{}|{}]  {} - {}",
            memory.slug, fm.scope, fm.kind, eff, fm.name, fm.description
        );
    }
    Ok(())
}

pub(crate) fn print_read(memory: &Memory, json: bool) -> Result<()> {
    if json {
        return print_json(memory);
    }

    let fm = &memory.frontmatter;
    println!("slug:        {}", memory.slug);
    println!("id:          {}", fm.id);
    println!("name:        {}", fm.name);
    println!("description: {}", fm.description);
    println!("scope:       {}", fm.scope);
    println!("kind:        {}", fm.kind);
    println!("status:      {}", fm.status);
    println!("updated_at:  {}", fm.updated_at);
    if !fm.tags.is_empty() {
        println!("tags:        {}", fm.tags.join(", "));
    }
    if let Some(expires) = fm.expires {
        println!("expires:     {expires}");
    }
    if !memory.body.is_empty() {
        println!();
        print!("{}", memory.body);
        if !memory.body.ends_with('\n') {
            println!();
        }
    }
    Ok(())
}

pub(crate) fn print_write(memory: &Memory, json: bool) -> Result<()> {
    if json {
        return print_json(memory);
    }

    println!(
        "wrote {} ({}, {})",
        memory.slug, memory.frontmatter.scope, memory.frontmatter.id
    );
    Ok(())
}

pub(crate) fn print_supersede(out: &SupersedeOutput, json: bool) -> Result<()> {
    if json {
        return print_json(out);
    }

    println!(
        "superseded {} -> {} ({})",
        out.superseded.slug, out.replacement.slug, out.replacement.frontmatter.scope
    );
    Ok(())
}

pub(crate) fn print_delete(out: &DeleteOutput, json: bool) -> Result<()> {
    if json {
        return print_json(out);
    }

    println!("deleted {} ({})", out.slug, out.scope);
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
        println!(
            "{}  [{}|{}|{}]  ({:.2})  {} - {}",
            hit.slug, hit.scope, hit.kind, hit.status, hit.score, hit.name, hit.description
        );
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

    println!(
        "verified: checked={} clean={} drifted={} skipped={} applied={}",
        report.checked, report.clean, report.drifted, report.skipped, report.applied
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
        println!("  {} ({}): {label}", entry.slug, entry.scope);
        for reason in &entry.reasons {
            println!("    - {}", format_drift_reason(reason));
        }
    }
    Ok(())
}

pub(crate) fn print_index(out: &IndexOutput, json: bool) -> Result<()> {
    if json {
        return print_json(out);
    }

    println!(
        "index: added={} updated={} removed={} unchanged={} warnings={}",
        out.sync.added,
        out.sync.updated,
        out.sync.removed,
        out.sync.unchanged,
        out.sync.warnings.len()
    );
    for warning in &out.sync.warnings {
        println!("  warning: {warning}");
    }
    for path in &out.memory_md_paths {
        println!("  rebuilt: {}", path.display());
    }
    Ok(())
}

pub(crate) fn print_gc(report: &GcReport, json: bool) -> Result<()> {
    if json {
        return print_json(report);
    }

    println!(
        "gc: marked_expired={} deleted={} dry_run={}",
        report.marked_expired, report.deleted, report.dry_run
    );
    for entry in &report.entries {
        let action = match entry.action {
            GcAction::MarkedExpired => "marked_expired",
            GcAction::Deleted => "deleted",
        };
        println!("  {} ({}): {action}", entry.slug, entry.scope);
    }
    Ok(())
}

pub(crate) fn print_dream_preflight(report: &DreamPreflightReport, json: bool) -> Result<()> {
    if json {
        return print_json(report);
    }

    println!(
        "dream-preflight: dry_run={} lock_acquired={} verify_drifted={} gc_expired={} transcripts={}",
        report.dry_run,
        report.lock_acquired,
        report.verify.drifted,
        report.gc.marked_expired,
        report.transcripts.transcripts.len()
    );
    if let Some(backup) = &report.backup {
        println!(
            "backup: {} (files_copied={} pruned_backups={})",
            backup.backup_dir.display(),
            backup.files_copied,
            backup.pruned_backups
        );
    }
    println!();
    print!("{}", report.prompt);
    if !report.prompt.ends_with('\n') {
        println!();
    }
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

    println!("project_key: {}", status.paths.project_key.raw);
    print_scope_status("project", &status.project);
    print_scope_status("user", &status.user);
    println!(
        "cache_db:    {} (exists={}, size={}B)",
        status.cache_db.path.display(),
        status.cache_db.exists,
        status.cache_db.size_bytes
    );
    println!(
        "dream_state: sessions_since_last={} consolidated_count={}",
        status.dream_state.sessions_since_last, status.dream_state.consolidated_count
    );
    Ok(())
}

pub(crate) fn print_migrate_claude(report: &MigrateReport, json: bool) -> Result<()> {
    if json {
        return print_json(report);
    }

    println!(
        "migrate-claude: source={} imported={} would_import={} skipped_existing={} skipped_index={} failed={}",
        report.source_dir.display(),
        report.imported,
        report.would_import,
        report.skipped_existing,
        report.skipped_index,
        report.failed
    );
    for entry in &report.entries {
        let action = match entry.action {
            MigrateAction::Imported => "imported",
            MigrateAction::WouldImport => "would_import",
            MigrateAction::SkippedExisting => "skipped_existing",
            MigrateAction::SkippedIndex => "skipped_index",
            MigrateAction::Failed => "failed",
        };
        let slug = entry.slug.as_deref().unwrap_or("-");
        println!("  {slug} ({}): {action}", entry.source_path.display());
        if let Some(detail) = &entry.detail {
            println!("    detail: {detail}");
        }
    }
    Ok(())
}

fn print_json<T: Serialize + ?Sized>(value: &T) -> Result<()> {
    let rendered = serde_json::to_string_pretty(value)?;
    println!("{rendered}");
    Ok(())
}

fn format_drift_reason(reason: &DriftReason) -> String {
    match reason {
        DriftReason::InvalidPath { path, detail } => format!("invalid path `{path}`: {detail}"),
        DriftReason::MissingPath { path } => format!("missing path `{path}`"),
        DriftReason::InvalidCommit { commit, detail } => {
            format!("invalid commit `{commit}`: {detail}")
        }
        DriftReason::CommitDrift {
            commit,
            commits_behind,
            paths,
            ..
        } => format!(
            "commit `{commit}` is {commits_behind} commit(s) behind HEAD on {}",
            paths.join(", ")
        ),
        DriftReason::MissingSymbol { symbol } => format!("missing symbol `{symbol}`"),
    }
}

fn print_scope_status(label: &str, scope: &ScopeStatus) {
    println!(
        "{label}: total={} (active={} stale={} superseded={} expired={} unmarked_expired={})",
        scope.total,
        scope.by_status.active,
        scope.by_status.stale,
        scope.by_status.superseded,
        scope.by_status.expired,
        scope.expired_unmarked
    );
    println!(
        "  kinds: semantic={} episodic={} feedback={} reference={}",
        scope.by_kind.semantic,
        scope.by_kind.episodic,
        scope.by_kind.feedback,
        scope.by_kind.reference
    );
    println!(
        "  MEMORY.md: exists={} lines={}/{} bytes={}/{}",
        scope.memory_md.exists,
        scope.memory_md.lines,
        scope.memory_md.max_lines,
        scope.memory_md.bytes,
        scope.memory_md.max_bytes
    );
}
