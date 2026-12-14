//! Prompt section rendering and lifecycle hook handlers for the `ox-protocol` plugin.

use std::fmt::Write as _;
use std::path::Path;

use indoc::{formatdoc, writedoc};
use jiff::Timestamp;

use super::commands::count_all_memories;
use super::protocol::{
    HookSpecificOutput, PluginConfigInput, PluginHint, PluginHookResult, PromptSection,
    PromptSectionsResult,
};
use crate::config::{DreamConfig, load_config};
use crate::error::Result;
use crate::hooks::{GateStatus, evaluate_gates};
use crate::markdown::render_memory_md;
use crate::model::{MemoryScope, MemoryStatus};
use crate::paths::{PathEnv, StorePaths};
use crate::store::Store;

pub(super) fn build_prompt_sections(
    store: &Store,
    trusted: bool,
    now: Timestamp,
) -> Result<PromptSectionsResult> {
    let user_md = render_active_scope_index(store, MemoryScope::User, now)?;
    if !trusted {
        let Some(user_index) = user_md else {
            return Ok(PromptSectionsResult {
                sections: Vec::new(),
            });
        };
        let content = formatdoc! {
            "
            ## User Memory

            {user_index}
            Use `memory_search` or `memory_read` for user-scoped notes when relevant.
            "
        };
        return Ok(PromptSectionsResult {
            sections: vec![PromptSection {
                name: "memory",
                content,
            }],
        });
    }

    let project_md = render_active_scope_index(store, MemoryScope::Project, now)?;
    let mut content = String::new();
    if let Some(project_index) = project_md {
        _ = writedoc! {
            content,
            "
            ## Project Memory

            {project_index}
            "
        };
    }
    if let Some(user_index) = user_md {
        _ = writedoc! {
            content,
            "
            ## User Memory

            {user_index}
            "
        };
    }
    content.push_str(
        "Use `memory_search` and `memory_read` before repeating discoveries, `memory_write` or `memory_supersede` to record durable facts, and `memory_verify` when file paths or symbols may have drifted.\n",
    );

    Ok(PromptSectionsResult {
        sections: vec![PromptSection {
            name: "memory",
            content,
        }],
    })
}

fn render_active_scope_index(
    store: &Store,
    scope: MemoryScope,
    now: Timestamp,
) -> Result<Option<String>> {
    let memories = store.list(scope)?;
    let has_active = memories
        .iter()
        .any(|memory| memory.effective_status(now) == MemoryStatus::Active);
    if !has_active {
        return Ok(None);
    }
    Ok(Some(render_memory_md(&memories, now)))
}

pub(super) fn handle_session_start(
    cwd: &Path,
    env: &PathEnv,
    config: &PluginConfigInput,
    now: Timestamp,
) -> Result<(PluginHookResult, Option<PluginHint>)> {
    let paths = StorePaths::resolve(cwd, env)?;
    let store = Store::from_paths(paths);
    let dream_state = store.load_dream_state()?;
    let dream_cfg = resolve_dream_config(cwd, store.paths(), env, config)?;
    let counts = count_all_memories(&store, now)?;

    let gates = evaluate_gates(&store, &dream_state, &dream_cfg, now);
    let due_reason = format_due_reason(&gates);
    if due_reason.is_none() && counts.stale == 0 && counts.expired == 0 {
        return Ok((PluginHookResult::default(), None));
    }

    let active = counts.active;
    let stale = counts.stale;
    let expired = counts.expired;

    let mut hint_parts = Vec::new();
    if due_reason.is_some() {
        hint_parts.push("consolidation due".to_owned());
    }
    if stale > 0 {
        hint_parts.push(format!("{stale} stale"));
    }
    if expired > 0 {
        hint_parts.push(format!("{expired} expired"));
    }
    let hint_summary = hint_parts.join(", ");

    let hint = PluginHint {
        id: "session-start".to_owned(),
        text: format!("Memory: {hint_summary}. Run /dream run."),
        priority: 10,
    };

    let due_clause = due_clause(due_reason.as_deref());
    let context = format!(
        "Memory store has {active} active, {stale} stale, and {expired} expired memories.{due_clause} Run `/dream run` to consolidate or `memory_verify` to recheck drifted entries."
    );

    let result = PluginHookResult {
        hook_specific_output: Some(HookSpecificOutput {
            additional_context: Some(context),
        }),
    };

    Ok((result, Some(hint)))
}

pub(super) fn handle_session_end(
    cwd: &Path,
    env: &PathEnv,
    config: &PluginConfigInput,
    now: Timestamp,
) -> Result<(PluginHookResult, Option<PluginHint>)> {
    let paths = StorePaths::resolve(cwd, env)?;
    let store = Store::from_paths(paths);
    let mut dream_state = store.load_dream_state()?;
    let dream_cfg = resolve_dream_config(cwd, store.paths(), env, config)?;

    dream_state.sessions_since_last = dream_state.sessions_since_last.saturating_add(1);
    store.save_dream_state(&dream_state)?;

    let gates = evaluate_gates(&store, &dream_state, &dream_cfg, now);
    let hint = format_due_reason(&gates).map(|reason| PluginHint {
        id: "dream-due".to_owned(),
        text: format!("Memory consolidation is due ({reason}). Run /dream run."),
        priority: 10,
    });

    Ok((PluginHookResult::default(), hint))
}

pub(super) fn resolve_dream_config(
    cwd: &Path,
    paths: &StorePaths,
    env: &PathEnv,
    overrides: &PluginConfigInput,
) -> Result<DreamConfig> {
    let mut dream = load_config(cwd, paths, env)?.dream;
    if let Some(sessions) = overrides.auto_dream_sessions {
        dream.min_sessions = sessions;
    }
    if let Some(hours) = overrides.auto_dream_hours {
        dream.min_interval_hours = hours;
    }
    Ok(dream)
}

pub(super) fn format_due_reason(gates: &GateStatus) -> Option<String> {
    if !gates.should_dream {
        return None;
    }
    let sessions = gates.sessions_since_last;
    let min_sessions = gates.min_sessions;
    let min_hours = gates.min_interval_hours;
    match gates.hours_since_last {
        Some(hours) => Some(format!(
            "{sessions} sessions and {hours}h since last consolidation (thresholds: {min_sessions} sessions, {min_hours}h)"
        )),
        None => Some(format!(
            "{sessions} sessions since last consolidation (threshold: {min_sessions})"
        )),
    }
}

fn due_clause(due_reason: Option<&str>) -> String {
    match due_reason {
        Some(reason) => format!(" Auto-dream is due ({reason})."),
        None => String::new(),
    }
}
