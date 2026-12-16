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
use crate::config::{AdvisoryConfig, DreamConfig, load_config, load_config_from_paths};
use crate::dream::{
    DreamPreflightOptions, OversizedMemory, ScopeHealth, StoreHealthSnapshot,
    format_memory_md_summary, format_oversized_label, inspect_scope_health, run_preflight,
};
use crate::error::{Error, Result};
use crate::hooks::evaluate_gates;
use crate::index::{MemoryIndex, SearchHit, SearchQuery};
use crate::model::{Memory, MemoryScope};
use crate::paths::{PathEnv, StorePaths};
use crate::state::DreamState;
use crate::store::{CorruptMemory, Store};

pub(super) fn plugin_commands() -> Vec<PluginCommand> {
    vec![
        PluginCommand {
            name: "memory",
            description: "Inspect, list, or search project and user memories.",
            arguments: vec![PluginCommandArg {
                name: "subcommand",
                description: Some("status | list | search <query>"),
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
    trusted: bool,
) -> Result<PluginCommandOutput> {
    let (subcommand, rest) = split_first_word(raw_args);
    let paths = StorePaths::resolve_for_trust(cwd, env, trusted)?;
    let store = Store::from_paths(paths);

    match subcommand {
        "" | "status" => handle_memory_status(env, &store, trusted),
        "list" => handle_memory_list(&store, trusted),
        "search" => handle_memory_search(&store, rest, trusted),
        other => Ok(PluginCommandOutput {
            content: format!(
                "Unknown `/memory` subcommand `{other}`. Supported: `status`, `list`, `search <query>`."
            ),
            description: Some("Unknown memory subcommand".to_owned()),
            mode: PluginCommandOutputMode::System,
        }),
    }
}

pub(super) fn handle_dream_command(
    cwd: &Path,
    env: &PathEnv,
    config: &PluginConfigInput,
    raw_args: &str,
    trusted: bool,
) -> Result<PluginCommandOutput> {
    if !trusted {
        return Ok(PluginCommandOutput {
            content: "Dream commands are unavailable in untrusted workspaces.".to_owned(),
            description: Some("Dream unavailable".to_owned()),
            mode: PluginCommandOutputMode::System,
        });
    }

    let (action, _rest) = split_first_word(raw_args);
    let paths = StorePaths::resolve(cwd, env)?;
    let store = Store::from_paths(paths);
    let now = Timestamp::now();

    match action {
        "" | "status" => {
            let dream_cfg = resolve_dream_config(store.paths(), env, config)?;
            build_dream_status(&store, &dream_cfg, now)
        }
        "run" => run_dream(env, &store, now),
        other => Ok(PluginCommandOutput {
            content: format!("Unknown `/dream` action `{other}`. Supported: `status`, `run`."),
            description: Some("Unknown dream action".to_owned()),
            mode: PluginCommandOutputMode::System,
        }),
    }
}

fn split_first_word(input: &str) -> (&str, &str) {
    let trimmed = input.trim();
    match trimmed.find(char::is_whitespace) {
        Some(idx) => (&trimmed[..idx], trimmed[idx..].trim_start()),
        None => (trimmed, ""),
    }
}

fn handle_memory_status(
    env: &PathEnv,
    store: &Store,
    trusted: bool,
) -> Result<PluginCommandOutput> {
    let content = if trusted {
        let config = load_config(store.paths(), env)?;
        let health = StoreHealthSnapshot::inspect(store.paths(), &config.advisories)?;
        let dream = store.load_dream_state()?;
        render_memory_status(&health, &config.advisories, &dream)
    } else {
        let config = load_config_from_paths(env.config_file().as_deref(), &[])?;
        let user = inspect_scope_health(store.paths(), MemoryScope::User, &config.advisories)?;
        render_untrusted_memory_status(&user, &config.advisories)
    };

    Ok(PluginCommandOutput {
        content,
        description: Some("Memory store status".to_owned()),
        mode: PluginCommandOutputMode::Markdown,
    })
}

fn handle_memory_list(store: &Store, trusted: bool) -> Result<PluginCommandOutput> {
    let memories = if trusted {
        store.list_all()?
    } else {
        store.list(MemoryScope::User)?
    };
    let summary = format_count(memories.len(), "memory", "memories");

    Ok(PluginCommandOutput {
        content: render_memory_list(&memories),
        description: Some(summary),
        mode: PluginCommandOutputMode::Markdown,
    })
}

fn handle_memory_search(store: &Store, rest: &str, trusted: bool) -> Result<PluginCommandOutput> {
    let query_text = rest.trim();
    if query_text.is_empty() {
        return Ok(PluginCommandOutput {
            content: "Usage: `/memory search <query>`".to_owned(),
            description: Some("Missing search query".to_owned()),
            mode: PluginCommandOutputMode::System,
        });
    }

    let index = MemoryIndex::open_and_sync(store.paths(), trusted)?;
    let scopes = if trusted {
        Vec::new()
    } else {
        vec![MemoryScope::User]
    };
    let hits = index.search(&SearchQuery {
        text: query_text.to_owned(),
        scopes,
        limit: None,
        ..SearchQuery::default()
    })?;
    let summary = format_count(hits.len(), "search hit", "search hits");

    Ok(PluginCommandOutput {
        content: render_search_hits(query_text, &hits),
        description: Some(summary),
        mode: PluginCommandOutputMode::Markdown,
    })
}

fn build_dream_status(
    store: &Store,
    config: &DreamConfig,
    now: Timestamp,
) -> Result<PluginCommandOutput> {
    let project_total = store.scope(MemoryScope::Project).list()?.len();
    let user_total = store.scope(MemoryScope::User).list()?.len();
    let dream = store.load_dream_state()?;
    let gates = evaluate_gates(store, &dream, config, now);
    let lock_status = if gates.checks.lock_free {
        "unlocked"
    } else {
        "locked"
    };
    let due_reason = format_due_reason(&gates);
    let readiness = due_reason.as_deref().unwrap_or("not due");
    let sessions_since_last = dream.sessions_since_last;
    let min_sessions = config.min_sessions;
    let consolidated_count = dream.consolidated_count;
    let last_consolidated = dream.last_consolidated_display();

    let content = formatdoc! {"
        ## Dream Status

        - **Readiness**: {readiness}
        - **Lock**: {lock_status}
        - **Memories**: {project_total} project, {user_total} user
        - **Sessions since last**: {sessions_since_last} / {min_sessions}
        - **Last consolidated**: {last_consolidated} (total runs: {consolidated_count})
    "};

    Ok(PluginCommandOutput {
        content,
        description: Some(format!("Dream status: {readiness}")),
        mode: PluginCommandOutputMode::Markdown,
    })
}

fn run_dream(env: &PathEnv, store: &Store, now: Timestamp) -> Result<PluginCommandOutput> {
    let config = load_config(store.paths(), env)?;
    let report = match run_preflight(
        store,
        &config,
        &DreamPreflightOptions {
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
        description: Some("Memory consolidation preflight".to_owned()),
        mode: PluginCommandOutputMode::Prompt,
    })
}

fn render_memory_status(
    health: &StoreHealthSnapshot,
    advisories: &AdvisoryConfig,
    dream: &DreamState,
) -> String {
    let project_total = health.project.total;
    let user_total = health.user.total;
    let project_md = format_memory_md_summary(&health.project.memory_md);
    let user_md = format_memory_md_summary(&health.user.memory_md);
    let sessions_since_last = dream.sessions_since_last;
    let consolidated_count = dream.consolidated_count;
    let last_consolidated = dream.last_consolidated_display();

    let mut out = formatdoc! {"
        ## Memory Status

        - **Project**: {project_total} total (`MEMORY.md`: {project_md})
        - **User**: {user_total} total (`MEMORY.md`: {user_md})
        - **Dream**: {sessions_since_last} sessions since last consolidation, {consolidated_count} completed (last: {last_consolidated})
    "};

    append_oversized_line(&mut out, health.all_oversized(), advisories);
    append_corrupt_line(&mut out, health.all_corrupt());

    out
}

fn render_untrusted_memory_status(user: &ScopeHealth, advisories: &AdvisoryConfig) -> String {
    let user_total = user.total;
    let user_md = format_memory_md_summary(&user.memory_md);

    let mut out = formatdoc! {"
        ## Memory Status

        - **User**: {user_total} total (`MEMORY.md`: {user_md})
    "};

    append_oversized_line(&mut out, &user.oversized_memories, advisories);
    append_corrupt_line(&mut out, &user.corrupt_files);

    out
}

fn append_oversized_line<'a>(
    out: &mut String,
    oversized: impl IntoIterator<Item = &'a OversizedMemory>,
    advisories: &AdvisoryConfig,
) {
    let items: Vec<String> = oversized
        .into_iter()
        .map(|entry| {
            let slug = &entry.slug;
            let scope = entry.scope;
            let bytes = entry.bytes;
            format!("`{slug}` ({scope}, {bytes}B)")
        })
        .collect();
    if !items.is_empty() {
        let joined = items.join(", ");
        let oversized_label = format_oversized_label("Oversized", advisories.topic_max_bytes);
        _ = writeln!(out, "- **{oversized_label}**: {joined}");
    }
}

fn append_corrupt_line<'a>(out: &mut String, corrupt: impl IntoIterator<Item = &'a CorruptMemory>) {
    let items: Vec<String> = corrupt
        .into_iter()
        .map(|entry| {
            let slug = &entry.slug;
            let scope = entry.scope;
            format!("`{slug}` ({scope})")
        })
        .collect();
    if !items.is_empty() {
        let joined = items.join(", ");
        _ = writeln!(out, "- **Corrupt**: {joined}");
    }
}

fn format_count(count: usize, singular: &str, plural: &str) -> String {
    let noun = if count == 1 { singular } else { plural };
    format!("{count} {noun}")
}

fn render_memory_list(memories: &[Memory]) -> String {
    if memories.is_empty() {
        return "No memories.\n".to_owned();
    }

    let mut out = String::from("## Memories\n\n");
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
