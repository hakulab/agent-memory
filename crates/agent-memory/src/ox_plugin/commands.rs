//! Slash command declarations, handlers, and Markdown renderers for the `ox-protocol` plugin.

use std::fmt::Write as _;
use std::path::Path;

use indoc::formatdoc;
use jiff::Timestamp;

use super::prompts::{format_due_reason, resolve_dream_config};
use super::protocol::{
    PluginCommand, PluginCommandArg, PluginCommandOutput, PluginCommandOutputMode,
    PluginConfigInput,
};
use crate::config::{DreamConfig, load_config};
use crate::dream::{
    DreamPreflightOptions, OversizedMemory, find_oversized_memories, run_preflight,
};
use crate::error::{Error, Result};
use crate::fs_util::resolve_repo_root;
use crate::hooks::evaluate_gates;
use crate::index::{MemoryIndex, SearchHit, SearchQuery};
use crate::model::{Memory, MemoryScope, MemoryStatus};
use crate::paths::{PathEnv, StorePaths};
use crate::state::DreamState;
use crate::store::Store;
use crate::verify::{
    VerifyOptions, VerifyOutcome, VerifyReport, format_drift_reason, verify_store,
};

#[derive(Debug, Default, Clone, Copy)]
pub(super) struct MemoryCounts {
    pub(super) active: usize,
    pub(super) stale: usize,
    pub(super) superseded: usize,
    pub(super) expired: usize,
}

impl MemoryCounts {
    fn total(self) -> usize {
        self.active + self.stale + self.superseded + self.expired
    }

    fn record(&mut self, status: MemoryStatus) {
        match status {
            MemoryStatus::Active => self.active += 1,
            MemoryStatus::Stale => self.stale += 1,
            MemoryStatus::Superseded => self.superseded += 1,
            MemoryStatus::Expired => self.expired += 1,
        }
    }
}

pub(super) fn plugin_commands() -> Vec<PluginCommand> {
    vec![
        PluginCommand {
            name: "memory",
            description: "Inspect, list, search, or verify project and user memories.",
            arguments: vec![PluginCommandArg {
                name: "subcommand",
                description: Some("status | list | search <query> | verify"),
                required: false,
            }],
        },
        PluginCommand {
            name: "dream",
            description: "Check auto-dream readiness or run memory consolidation.",
            arguments: vec![PluginCommandArg {
                name: "action",
                description: Some("status | run"),
                required: false,
            }],
        },
    ]
}

pub(super) fn handle_memory_command(
    cwd: &Path,
    env: &PathEnv,
    raw_args: &str,
) -> Result<PluginCommandOutput> {
    let (subcommand, rest) = split_first_word(raw_args);
    let paths = StorePaths::resolve(cwd, env)?;
    let store = Store::from_paths(paths);
    let now = Timestamp::now();

    match subcommand {
        "" | "status" => handle_memory_status(&store, now),
        "list" => handle_memory_list(&store, now),
        "search" => handle_memory_search(&store, rest),
        "verify" => handle_memory_verify(cwd, &store, now),
        other => Ok(PluginCommandOutput {
            content: format!(
                "Unknown `/memory` subcommand `{other}`. Supported: `status`, `list`, `search <query>`, `verify`."
            ),
            description: Some("Unknown memory subcommand".to_owned()),
            mode: PluginCommandOutputMode::System,
        }),
    }
}

fn handle_memory_status(store: &Store, now: Timestamp) -> Result<PluginCommandOutput> {
    let project = count_scope_memories(store, MemoryScope::Project, now)?;
    let user = count_scope_memories(store, MemoryScope::User, now)?;
    let dream = store.load_dream_state()?;
    let mut oversized = find_oversized_memories(store.paths(), MemoryScope::Project)?;
    oversized.extend(find_oversized_memories(store.paths(), MemoryScope::User)?);
    oversized.sort_by(|left, right| {
        right
            .bytes
            .cmp(&left.bytes)
            .then_with(|| left.slug.cmp(&right.slug))
    });

    Ok(PluginCommandOutput {
        content: render_memory_status(project, user, &dream, &oversized),
        description: Some("Memory store status".to_owned()),
        mode: PluginCommandOutputMode::Markdown,
    })
}

fn handle_memory_list(store: &Store, now: Timestamp) -> Result<PluginCommandOutput> {
    let memories: Vec<Memory> = store
        .list_all()?
        .into_iter()
        .filter(|memory| memory.effective_status(now) == MemoryStatus::Active)
        .collect();
    let count = memories.len();

    Ok(PluginCommandOutput {
        content: render_memory_list(&memories),
        description: Some(format!("{count} active memories")),
        mode: PluginCommandOutputMode::Markdown,
    })
}

fn handle_memory_search(store: &Store, rest: &str) -> Result<PluginCommandOutput> {
    let query_text = rest.trim();
    if query_text.is_empty() {
        return Ok(PluginCommandOutput {
            content: "Usage: `/memory search <query>`".to_owned(),
            description: Some("Missing search query".to_owned()),
            mode: PluginCommandOutputMode::System,
        });
    }

    let mut index = MemoryIndex::open(&store.paths().cache_db)?;
    index.sync(store.paths())?;
    let hits = index.search(&SearchQuery {
        text: query_text.to_owned(),
        limit: Some(20),
        ..SearchQuery::default()
    })?;
    let count = hits.len();

    Ok(PluginCommandOutput {
        content: render_search_hits(query_text, &hits),
        description: Some(format!("{count} search hits")),
        mode: PluginCommandOutputMode::Markdown,
    })
}

fn handle_memory_verify(cwd: &Path, store: &Store, now: Timestamp) -> Result<PluginCommandOutput> {
    let report = verify_store(
        store,
        &VerifyOptions {
            repo_root: resolve_repo_root(cwd),
            scope: None,
            slug: None,
            apply: true,
            refresh_commit: false,
            now,
        },
    )?;

    let description = if report.drifted > 0 {
        let checked = format_count(report.checked, "memory", "memories");
        let clean = report.clean;
        let drifted = report.drifted;
        format!("Verified {checked}: {clean} clean, {drifted} drifted")
    } else if report.checked == 0 {
        "No verifiable memories".to_owned()
    } else {
        let checked = format_count(report.checked, "memory", "memories");
        format!("Verified {checked}: all clean")
    };

    Ok(PluginCommandOutput {
        content: render_verify_report(&report),
        description: Some(description),
        mode: PluginCommandOutputMode::Markdown,
    })
}

pub(super) fn handle_dream_command(
    cwd: &Path,
    env: &PathEnv,
    config: &PluginConfigInput,
    raw_args: &str,
) -> Result<PluginCommandOutput> {
    let (action, _rest) = split_first_word(raw_args);
    let paths = StorePaths::resolve(cwd, env)?;
    let store = Store::from_paths(paths);
    let now = Timestamp::now();

    match action {
        "" | "status" => {
            let dream_cfg = resolve_dream_config(cwd, store.paths(), env, config)?;
            build_dream_status(&store, &dream_cfg, now)
        }
        "run" => run_dream(cwd, env, &store, now),
        other => Ok(PluginCommandOutput {
            content: format!("Unknown `/dream` action `{other}`. Supported: `status`, `run`."),
            description: Some("Unknown dream action".to_owned()),
            mode: PluginCommandOutputMode::System,
        }),
    }
}

fn build_dream_status(
    store: &Store,
    config: &DreamConfig,
    now: Timestamp,
) -> Result<PluginCommandOutput> {
    let counts = count_all_memories(store, now)?;
    let dream = store.load_dream_state()?;
    let gates = evaluate_gates(store, &dream, config, now);
    let lock_status = if gates.checks.lock_free {
        "unlocked"
    } else {
        "locked"
    };
    let due_reason = format_due_reason(&gates);
    let readiness = due_reason.as_deref().unwrap_or("not due");
    let active = counts.active;
    let stale = counts.stale;
    let expired = counts.expired;
    let superseded = counts.superseded;
    let sessions_since_last = dream.sessions_since_last;
    let min_sessions = config.min_sessions;
    let consolidated_count = dream.consolidated_count;
    let last_consolidated = dream
        .last_consolidated_at
        .map_or_else(|| "never".to_owned(), |ts| ts.to_string());

    let content = formatdoc! {"
        ## Dream Status

        - **Readiness**: {readiness}
        - **Lock**: {lock_status}
        - **Memories**: {active} active, {stale} stale, {expired} expired, {superseded} superseded
        - **Sessions since last**: {sessions_since_last} / {min_sessions}
        - **Last consolidated**: {last_consolidated} (total runs: {consolidated_count})
    "};

    Ok(PluginCommandOutput {
        content,
        description: Some(format!("Dream status: {readiness}")),
        mode: PluginCommandOutputMode::Markdown,
    })
}

fn run_dream(
    cwd: &Path,
    env: &PathEnv,
    store: &Store,
    now: Timestamp,
) -> Result<PluginCommandOutput> {
    let config = load_config(cwd, store.paths(), env)?;
    let report = match run_preflight(
        store,
        &config,
        &DreamPreflightOptions {
            cwd: cwd.to_path_buf(),
            scope: None,
            dry_run: false,
            now,
        },
    ) {
        Ok(report) => report,
        Err(Error::LockContended(_)) => {
            return Ok(PluginCommandOutput {
                content: "Memory consolidation is already running in another session.".to_owned(),
                description: Some("Consolidation lock contended".to_owned()),
                mode: PluginCommandOutputMode::System,
            });
        }
        Err(err) => return Err(err),
    };

    Ok(PluginCommandOutput {
        content: report.prompt,
        description: Some("Memory consolidation instructions".to_owned()),
        mode: PluginCommandOutputMode::Prompt,
    })
}

fn split_first_word(input: &str) -> (&str, &str) {
    let trimmed = input.trim();
    match trimmed.find(char::is_whitespace) {
        Some(idx) => (&trimmed[..idx], trimmed[idx..].trim_start()),
        None => (trimmed, ""),
    }
}

fn count_scope_memories(store: &Store, scope: MemoryScope, now: Timestamp) -> Result<MemoryCounts> {
    let mut counts = MemoryCounts::default();
    for memory in store.list(scope)? {
        counts.record(memory.effective_status(now));
    }
    Ok(counts)
}

pub(super) fn count_all_memories(store: &Store, now: Timestamp) -> Result<MemoryCounts> {
    let mut counts = MemoryCounts::default();
    for memory in store.list_all()? {
        counts.record(memory.effective_status(now));
    }
    Ok(counts)
}

fn render_memory_status(
    project: MemoryCounts,
    user: MemoryCounts,
    dream: &DreamState,
    oversized: &[OversizedMemory],
) -> String {
    let project_total = project.total();
    let project_active = project.active;
    let project_stale = project.stale;
    let project_superseded = project.superseded;
    let project_expired = project.expired;
    let user_total = user.total();
    let user_active = user.active;
    let user_stale = user.stale;
    let user_superseded = user.superseded;
    let user_expired = user.expired;
    let sessions_since_last = dream.sessions_since_last;
    let consolidated_count = dream.consolidated_count;
    let last_consolidated = dream
        .last_consolidated_at
        .map_or_else(|| "never".to_owned(), |ts| ts.to_string());

    let mut out = formatdoc! {"
        ## Memory Status

        - **Project**: {project_total} total ({project_active} active, {project_stale} stale, {project_superseded} superseded, {project_expired} expired)
        - **User**: {user_total} total ({user_active} active, {user_stale} stale, {user_superseded} superseded, {user_expired} expired)
        - **Dream**: {sessions_since_last} sessions since last consolidation, {consolidated_count} completed (last: {last_consolidated})
    "};

    if !oversized.is_empty() {
        let items: Vec<String> = oversized
            .iter()
            .map(|entry| {
                let slug = &entry.slug;
                let scope = entry.scope;
                let bytes = entry.bytes;
                format!("`{slug}` ({scope}, {bytes}B)")
            })
            .collect();
        let joined = items.join(", ");
        _ = writeln!(out, "- **Oversized (> 8 KiB)**: {joined}");
    }

    out
}

fn render_memory_list(memories: &[Memory]) -> String {
    if memories.is_empty() {
        return "No active memories.\n".to_owned();
    }

    let mut out = String::from("## Active Memories\n\n");
    for memory in memories {
        let slug = &memory.slug;
        let scope = memory.scope;
        let kind = memory.frontmatter.kind;
        let description = &memory.frontmatter.description;
        _ = writeln!(out, "- `{slug}` ({scope}, `{kind}`): {description}");
    }
    out
}

fn render_search_hits(query: &str, hits: &[SearchHit]) -> String {
    if hits.is_empty() {
        return format!("No memories matched `{query}`.\n");
    }

    let mut out = format!("## Memory Search: `{query}`\n\n");
    for hit in hits {
        let slug = &hit.slug;
        let scope = hit.scope;
        let kind = hit.kind;
        let description = &hit.description;
        _ = writeln!(out, "- `{slug}` ({scope}, `{kind}`): {description}");
    }
    out
}

fn format_count(count: usize, singular: &str, plural: &str) -> String {
    let noun = if count == 1 { singular } else { plural };
    format!("{count} {noun}")
}

pub(super) fn render_verify_report(report: &VerifyReport) -> String {
    let mut out = String::from("## Memory Verification\n\n");
    let checked = report.checked;
    let clean = report.clean;
    let drifted = report.drifted;
    let skipped = report.skipped;

    if checked == 0 {
        _ = writeln!(
            out,
            "No memories with verification targets ({skipped} skipped)."
        );
        return out;
    }

    if drifted == 0 {
        if checked == 1 {
            _ = writeln!(out, "1 verified memory is clean ({skipped} skipped).");
        } else {
            _ = writeln!(
                out,
                "All {checked} verified memories are clean ({skipped} skipped)."
            );
        }
        return out;
    }

    let checked_label = format_count(checked, "memory", "memories");
    _ = writeln!(
        out,
        "Verified {checked_label} ({clean} clean, {drifted} drifted, {skipped} skipped)."
    );

    let drifted_entries: Vec<_> = report
        .entries
        .iter()
        .filter(|entry| entry.outcome == VerifyOutcome::Drifted)
        .collect();
    if !drifted_entries.is_empty() {
        out.push_str("\nMarked stale due to drift:\n\n");
        for entry in drifted_entries {
            let slug = &entry.slug;
            let scope = entry.scope;
            let findings = format_count(entry.reasons.len(), "drift finding", "drift findings");
            _ = writeln!(out, "- `{slug}` ({scope}): {findings}");
            for reason in &entry.reasons {
                let detail = format_drift_reason(reason);
                _ = writeln!(out, "  - {detail}");
            }
        }
    }

    out
}
