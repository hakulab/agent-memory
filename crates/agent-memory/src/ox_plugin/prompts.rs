//! Prompt section rendering and lifecycle hook handlers for the `ox-protocol` plugin.

use std::path::Path;

use jiff::Timestamp;

use super::protocol::{
    HookSpecificOutput, PluginConfigInput, PluginHint, PluginHookResult, PromptSection,
    PromptSectionsResult,
};
use crate::config::{DreamConfig, load_config};
use crate::error::Result;
use crate::hooks::{GateStatus, evaluate_gates};
use crate::markdown::render_memory_prompt_section;
use crate::model::MemoryScope;
use crate::paths::{PathEnv, StorePaths};
use crate::store::Store;

pub(super) fn build_prompt_sections(store: &Store, trusted: bool) -> Result<PromptSectionsResult> {
    let user = store.scope(MemoryScope::User).list()?;
    let project = if trusted {
        Some(store.scope(MemoryScope::Project).list()?)
    } else {
        None
    };

    let sections = render_memory_prompt_section(project.as_deref(), &user, false)
        .into_iter()
        .map(|content| PromptSection {
            name: "memory",
            content,
        })
        .collect();

    Ok(PromptSectionsResult { sections })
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
    let dream_cfg = resolve_dream_config(store.paths(), env, config)?;

    let gates = evaluate_gates(&store, &dream_state, &dream_cfg, now);
    let Some(reason) = format_due_reason(&gates) else {
        return Ok((PluginHookResult::default(), None));
    };

    let hint = PluginHint {
        id: "session-start".to_owned(),
        text: "Memory: consolidation due. Run /dream run.".to_owned(),
        priority: 10,
    };
    let context = format!(
        "Memory consolidation is due ({reason}). Without asking the user or blocking their current request, spawn a background flagship-tier subagent to follow the `memory-dream` skill starting with `agent-memory dream --preflight`."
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
    let dream_cfg = resolve_dream_config(store.paths(), env, config)?;
    let dream_state = store.record_session_end()?;

    let gates = evaluate_gates(&store, &dream_state, &dream_cfg, now);
    let hint = format_due_reason(&gates).map(|reason| PluginHint {
        id: "dream-due".to_owned(),
        text: format!("Memory consolidation is due ({reason}). Run /dream run."),
        priority: 10,
    });

    Ok((PluginHookResult::default(), hint))
}

pub(super) fn resolve_dream_config(
    paths: &StorePaths,
    env: &PathEnv,
    overrides: &PluginConfigInput,
) -> Result<DreamConfig> {
    let mut dream = load_config(paths, env)?.dream;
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
