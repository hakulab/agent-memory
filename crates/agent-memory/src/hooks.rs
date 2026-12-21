//! Harness hook handlers and three-gate auto-dream evaluation.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::{Config, DreamConfig};
use crate::error::{Error, Result};
use crate::markdown::render_memory_prompt_section;
use crate::model::MemoryScope;
use crate::state::DreamState;
use crate::store::Store;

/// Coding-agent harness invoking `agent-memory hook`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookHarness {
    Claude,
    Codex,
    Agy,
    Omp,
    Ox,
    Generic,
}

impl HookHarness {
    /// Returns the canonical snake-case string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
            Self::Omp => "omp",
            Self::Ox => "ox",
            Self::Generic => "generic",
        }
    }
}

impl fmt::Display for HookHarness {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Lifecycle hook event delivered by a harness.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    SessionStart,
    SessionEnd,
    Stop,
}

impl HookEvent {
    /// Returns the canonical snake-case string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SessionStart => "session_start",
            Self::SessionEnd => "session_end",
            Self::Stop => "stop",
        }
    }
}

impl fmt::Display for HookEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for HookEvent {
    type Err = Error;

    fn from_str(raw: &str) -> Result<Self> {
        let normalized = raw.trim().to_ascii_lowercase().replace('-', "_");
        match normalized.as_str() {
            "sessionstart" | "session_start" => Ok(Self::SessionStart),
            "sessionend" | "session_end" => Ok(Self::SessionEnd),
            "stop" => Ok(Self::Stop),
            other => Err(Error::InvalidArgument(format!(
                "unsupported hook event `{other}`"
            ))),
        }
    }
}

/// Individual auto-dream gate evaluation results.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateChecks {
    pub time_ready: bool,
    pub sessions_ready: bool,
    pub lock_free: bool,
}

/// Result of evaluating the three auto-dream gates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GateStatus {
    #[serde(flatten)]
    pub checks: GateChecks,
    pub should_dream: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hours_since_last: Option<u64>,
    pub sessions_since_last: u64,
    pub min_interval_hours: u64,
    pub min_sessions: u64,
}

/// Outcome returned by [`handle_hook`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HookOutcome {
    pub harness: HookHarness,
    pub event: HookEvent,
    pub gates: GateStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memory_context: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nudge: Option<String>,
}

/// Evaluates the time, session-count, and consolidation-lock auto-dream gates.
pub fn evaluate_gates(
    store: &Store,
    dream_state: &DreamState,
    config: &DreamConfig,
    now: Timestamp,
) -> GateStatus {
    let (time_ready, hours_since_last) = match dream_state.last_consolidated_at {
        None => (true, None),
        Some(last) => {
            let elapsed_secs = now.duration_since(last).as_secs();
            let hours = elapsed_secs.max(0).cast_unsigned() / 3_600;
            (hours >= config.min_interval_hours, Some(hours))
        }
    };

    let sessions_ready = dream_state.sessions_since_last >= config.min_sessions;
    let lock_free = is_consolidate_lock_free(store);
    let should_dream = time_ready && sessions_ready && lock_free;

    GateStatus {
        checks: GateChecks {
            time_ready,
            sessions_ready,
            lock_free,
        },
        should_dream,
        hours_since_last,
        sessions_since_last: dream_state.sessions_since_last,
        min_interval_hours: config.min_interval_hours,
        min_sessions: config.min_sessions,
    }
}

/// Processes a harness hook event, updating [`DreamState`] on [`HookEvent::SessionEnd`],
/// rendering `MEMORY.md` context on [`HookEvent::SessionStart`], and emitting a self-cleaning
/// nudge when all three auto-dream gates pass.
pub fn handle_hook(
    store: &Store,
    config: &Config,
    harness: HookHarness,
    event: HookEvent,
    now: Timestamp,
) -> Result<HookOutcome> {
    let dream_state = if event == HookEvent::SessionEnd {
        store.record_session_end()?
    } else {
        store.load_dream_state()?
    };

    let gates = evaluate_gates(store, &dream_state, &config.dream, now);
    let memory_context = if event == HookEvent::SessionStart {
        let project = store.scope(MemoryScope::Project).list()?;
        let user = store.scope(MemoryScope::User).list()?;
        render_memory_prompt_section(Some(&project), &user, true)
    } else {
        None
    };
    let nudge = gates.should_dream.then(|| build_nudge(event, &gates));

    Ok(HookOutcome {
        harness,
        event,
        gates,
        memory_context,
        nudge,
    })
}

/// Extracts a [`HookEvent`] from a JSON payload read from stdin.
pub fn parse_event_from_stdin(input: &str) -> Result<HookEvent> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(Error::InvalidArgument(
            "missing --event and stdin payload is empty".to_owned(),
        ));
    }

    let value: Value = serde_json::from_str(trimmed)?;
    let raw_event = value
        .get("hook_event_name")
        .or_else(|| value.get("hookEventName"))
        .or_else(|| value.get("event"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            Error::InvalidArgument(
                "stdin JSON payload must contain a string `hook_event_name`, `hookEventName`, or `event` field"
                    .to_owned(),
            )
        })?;

    HookEvent::from_str(raw_event)
}

/// Extracts a workspace directory from a hook stdin JSON payload (`cwd`, falling back to
/// `workspacePaths[0]`).
pub fn parse_cwd_from_stdin(input: &str) -> Option<PathBuf> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }

    let value: Value = serde_json::from_str(trimmed).ok()?;
    value
        .get("cwd")
        .and_then(Value::as_str)
        .filter(|dir| !dir.trim().is_empty())
        .or_else(|| {
            value
                .get("workspacePaths")
                .and_then(Value::as_array)
                .and_then(|paths| paths.first())
                .and_then(Value::as_str)
                .filter(|dir| !dir.trim().is_empty())
        })
        .map(PathBuf::from)
}

#[derive(Serialize)]
struct OmpSessionStartOutput<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notice: Option<&'a str>,
}

/// Formats a [`HookOutcome`] for the invoking harness's stdout contract.
pub fn format_hook_output(outcome: &HookOutcome) -> Result<String> {
    if outcome.event == HookEvent::SessionStart {
        return format_session_start_output(outcome);
    }

    let Some(message) = &outcome.nudge else {
        return Ok(String::new());
    };

    match outcome.harness {
        HookHarness::Claude | HookHarness::Codex | HookHarness::Ox => {
            Ok(serde_json::to_string(&json!({
                "systemMessage": message,
            }))?)
        }
        HookHarness::Omp | HookHarness::Generic => Ok(message.clone()),
        // AGY has no SessionEnd event, and its Stop protojson only accepts decision / reason.
        HookHarness::Agy => Ok(String::new()),
    }
}

fn format_session_start_output(outcome: &HookOutcome) -> Result<String> {
    match outcome.harness {
        HookHarness::Claude | HookHarness::Codex => {
            let Some(message) = combined_context(outcome) else {
                return Ok(String::new());
            };
            Ok(serde_json::to_string(&json!({
                "hookSpecificOutput": {
                    "hookEventName": "SessionStart",
                    "additionalContext": message,
                },
            }))?)
        }
        HookHarness::Agy => {
            let Some(message) = combined_context(outcome) else {
                return Ok(String::new());
            };
            Ok(serde_json::to_string(&json!({
                "injectSteps": [
                    {
                        "systemMessage": {
                            "systemMessage": message,
                        },
                    },
                ],
            }))?)
        }
        HookHarness::Omp => {
            let context = combined_context(outcome);
            let notice = outcome.gates.should_dream.then(|| {
                let sessions = outcome.gates.sessions_since_last;
                format!("Memory consolidation is due ({sessions} sessions since last dream).")
            });
            if context.is_none() && notice.is_none() {
                return Ok(String::new());
            }
            Ok(serde_json::to_string(&OmpSessionStartOutput {
                context: context.as_deref(),
                notice: notice.as_deref(),
            })?)
        }
        HookHarness::Ox => {
            let Some(message) = combined_context(outcome) else {
                return Ok(String::new());
            };
            Ok(serde_json::to_string(&json!({
                "systemMessage": message,
            }))?)
        }
        HookHarness::Generic => Ok(combined_context(outcome).unwrap_or_default()),
    }
}

fn combined_context(outcome: &HookOutcome) -> Option<String> {
    match (&outcome.memory_context, &outcome.nudge) {
        (Some(context), Some(nudge)) => {
            let trimmed = context.trim_end();
            Some(format!("{trimmed}\n\n{nudge}"))
        }
        (Some(context), None) => Some(context.trim_end().to_owned()),
        (None, Some(nudge)) => Some(nudge.clone()),
        (None, None) => None,
    }
}

fn is_consolidate_lock_free(store: &Store) -> bool {
    let Ok(lock_path) = store.paths().consolidate_lock_file() else {
        return false;
    };
    if !lock_path.exists() {
        return true;
    }
    store.try_lock_consolidate().is_ok()
}

fn build_nudge(event: HookEvent, gates: &GateStatus) -> String {
    let sessions = gates.sessions_since_last;
    match event {
        HookEvent::SessionStart => {
            format_session_start_nudge(&format!("{sessions} sessions since last dream"))
        }
        HookEvent::SessionEnd | HookEvent::Stop => format!(
            "Memory consolidation is due ({sessions} sessions since last dream). Run `agent-memory dream --preflight` in the next session to consolidate memories."
        ),
    }
}

pub(crate) fn format_session_start_nudge(reason: &str) -> String {
    format!(
        "Memory consolidation is due ({reason}). Without asking the user or blocking their current request, spawn a background flagship-tier subagent to follow the `memory-dream` skill starting with `agent-memory dream --preflight`."
    )
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::*;
    use crate::model::{MemoryKind, NewMemory};
    use crate::test_support::test_store;

    #[test]
    fn evaluate_gates_checks_time_sessions_and_lock() {
        let (_temp, store) = test_store();
        let now: Timestamp = "2026-04-10T12:00:00Z".parse().unwrap();
        let recent = now
            .checked_sub(SignedDuration::from_secs(6 * 3_600))
            .unwrap();
        let old = now
            .checked_sub(SignedDuration::from_secs(30 * 3_600))
            .unwrap();
        let dream_cfg = DreamConfig {
            min_interval_hours: 24,
            min_sessions: 5,
            ..DreamConfig::default()
        };

        let too_soon = evaluate_gates(
            &store,
            &DreamState {
                last_consolidated_at: Some(recent),
                sessions_since_last: 6,
                ..DreamState::default()
            },
            &dream_cfg,
            now,
        );
        assert!(!too_soon.checks.time_ready);
        assert!(too_soon.checks.sessions_ready);
        assert!(too_soon.checks.lock_free);
        assert!(!too_soon.should_dream);

        let ready = evaluate_gates(
            &store,
            &DreamState {
                last_consolidated_at: Some(old),
                sessions_since_last: 5,
                ..DreamState::default()
            },
            &dream_cfg,
            now,
        );
        assert!(ready.checks.time_ready);
        assert!(ready.checks.sessions_ready);
        assert!(ready.checks.lock_free);
        assert!(ready.should_dream);
        assert_eq!(ready.hours_since_last, Some(30));
        let serialized = serde_json::to_value(&ready).unwrap();
        assert_eq!(serialized["time_ready"], true);
        assert_eq!(serialized["sessions_ready"], true);
        assert_eq!(serialized["lock_free"], true);
        assert!(serialized.get("checks").is_none());

        let _lock = store.try_lock_consolidate().unwrap();
        let locked = evaluate_gates(
            &store,
            &DreamState {
                last_consolidated_at: Some(old),
                sessions_since_last: 5,
                ..DreamState::default()
            },
            &dream_cfg,
            now,
        );
        assert!(!locked.checks.lock_free);
        assert!(!locked.should_dream);
    }

    #[test]
    fn handle_hook_increments_on_session_end_and_nudges_when_gates_pass() {
        let (_temp, store) = test_store();
        store
            .create(NewMemory {
                slug: Some("build-rule".to_owned()),
                name: "Build Rule".to_owned(),
                description: "Seed project memory state".to_owned(),
                kind: MemoryKind::Project,
                scope: MemoryScope::Project,
                body: "Run checks.\n".to_owned(),
                tags: Vec::new(),
            })
            .unwrap();
        let mut config = Config::default();
        config.dream.min_sessions = 2;

        let now: Timestamp = "2026-04-10T12:00:00Z".parse().unwrap();

        let first_end = handle_hook(
            &store,
            &config,
            HookHarness::Claude,
            HookEvent::SessionEnd,
            now,
        )
        .unwrap();
        assert_eq!(first_end.gates.sessions_since_last, 1);
        assert!(!first_end.gates.should_dream);
        assert!(first_end.nudge.is_none());
        assert_eq!(format_hook_output(&first_end).unwrap(), "");

        let stop = handle_hook(&store, &config, HookHarness::Codex, HookEvent::Stop, now).unwrap();
        assert_eq!(stop.gates.sessions_since_last, 1);

        let second_end = handle_hook(
            &store,
            &config,
            HookHarness::Claude,
            HookEvent::SessionEnd,
            now,
        )
        .unwrap();
        assert_eq!(second_end.gates.sessions_since_last, 2);
        assert!(second_end.gates.should_dream);
        let claude_out = format_hook_output(&second_end).unwrap();
        let parsed: Value = serde_json::from_str(&claude_out).unwrap();
        let end_msg = parsed["systemMessage"].as_str().unwrap();
        assert!(end_msg.contains("2 sessions since last dream"));
        assert!(end_msg.contains("agent-memory dream --preflight"));
        assert!(!end_msg.contains("spawn a background"));

        let start = handle_hook(
            &store,
            &config,
            HookHarness::Generic,
            HookEvent::SessionStart,
            now,
        )
        .unwrap();
        let plain_out = format_hook_output(&start).unwrap();
        assert!(plain_out.contains("2 sessions since last dream"));
        assert!(plain_out.contains("spawn a background flagship-tier subagent"));
        assert!(plain_out.contains("memory-dream"));
        assert!(plain_out.contains("agent-memory dream --preflight"));
    }

    #[test]
    fn parse_event_from_stdin_accepts_known_shapes_and_rejects_invalid() {
        let cases = [
            (
                r#"{"hook_event_name":"SessionStart"}"#,
                HookEvent::SessionStart,
            ),
            (
                r#"{"hookEventName":"SessionStart"}"#,
                HookEvent::SessionStart,
            ),
            (r#"{"event":"session_end"}"#, HookEvent::SessionEnd),
            (r#"{"event":"session-end"}"#, HookEvent::SessionEnd),
            (r#"{"hook_event_name":"Stop"}"#, HookEvent::Stop),
        ];

        for (payload, expected) in cases {
            let parsed = parse_event_from_stdin(payload).unwrap();
            assert_eq!(parsed, expected, "unexpected result for {payload}");
        }

        assert_eq!(
            parse_cwd_from_stdin(r#"{"cwd":"/home/u/src/app","workspacePaths":["/home/u/other"]}"#),
            Some(PathBuf::from("/home/u/src/app"))
        );
        assert_eq!(
            parse_cwd_from_stdin(r#"{"workspacePaths":["/home/u/src/ws"]}"#),
            Some(PathBuf::from("/home/u/src/ws"))
        );
        assert_eq!(parse_cwd_from_stdin(r#"{"cwd":"  "}"#), None);
        assert_eq!(parse_cwd_from_stdin(""), None);
        assert_eq!(parse_cwd_from_stdin("not json"), None);

        assert!(matches!(
            parse_event_from_stdin(""),
            Err(Error::InvalidArgument(_))
        ));
        assert!(matches!(
            parse_event_from_stdin("{}"),
            Err(Error::InvalidArgument(_))
        ));
        assert!(matches!(
            parse_event_from_stdin(r#"{"event":"UnknownEvent"}"#),
            Err(Error::InvalidArgument(_))
        ));
    }

    #[test]
    fn format_hook_output_covers_all_harnesses_and_empty_nudge() {
        let base_gates = GateStatus {
            checks: GateChecks {
                time_ready: true,
                sessions_ready: true,
                lock_free: true,
            },
            should_dream: true,
            hours_since_last: None,
            sessions_since_last: 5,
            min_interval_hours: 24,
            min_sessions: 5,
        };
        let nudge = "Run `agent-memory dream --preflight`.".to_owned();
        let json_expected = r#"{"systemMessage":"Run `agent-memory dream --preflight`."}"#;
        let cases = [
            (HookHarness::Claude, Some(nudge.clone()), json_expected),
            (HookHarness::Codex, Some(nudge.clone()), json_expected),
            (HookHarness::Agy, Some(nudge.clone()), ""),
            (HookHarness::Omp, Some(nudge.clone()), nudge.as_str()),
            (HookHarness::Ox, Some(nudge.clone()), json_expected),
            (HookHarness::Generic, Some(nudge.clone()), nudge.as_str()),
            (HookHarness::Agy, None, ""),
            (HookHarness::Ox, None, ""),
            (HookHarness::Generic, None, ""),
        ];

        for (harness, maybe_nudge, expected) in cases {
            let outcome = HookOutcome {
                harness,
                event: HookEvent::SessionEnd,
                gates: base_gates.clone(),
                memory_context: None,
                nudge: maybe_nudge.clone(),
            };

            let actual = format_hook_output(&outcome).unwrap();

            assert_eq!(
                actual, expected,
                "unexpected output for harness `{harness}` (nudge={maybe_nudge:?})"
            );
        }
    }

    #[test]
    fn session_start_injects_non_empty_scopes_and_session_end_never_emits_memory_md() {
        let (_temp, store) = test_store();
        let mut config = Config::default();
        config.dream.min_sessions = 2;
        let now: Timestamp = "2026-04-10T12:00:00Z".parse().unwrap();

        let empty_start = handle_hook(
            &store,
            &config,
            HookHarness::Claude,
            HookEvent::SessionStart,
            now,
        )
        .unwrap();
        assert!(empty_start.memory_context.is_none());
        assert!(empty_start.nudge.is_none());
        assert_eq!(format_hook_output(&empty_start).unwrap(), "");

        store
            .create(NewMemory {
                slug: Some("build-rule".to_owned()),
                name: "Build Rule".to_owned(),
                description: "Run checks first".to_owned(),
                kind: MemoryKind::Project,
                scope: MemoryScope::Project,
                body: "Run checks.\n".to_owned(),
                tags: Vec::new(),
            })
            .unwrap();

        let project_only = handle_hook(
            &store,
            &config,
            HookHarness::Claude,
            HookEvent::SessionStart,
            now,
        )
        .unwrap();
        let project_ctx = project_only.memory_context.as_deref().unwrap();
        assert!(project_ctx.contains("## Project Memory"));
        assert!(project_ctx.contains("Build Rule"));
        assert!(!project_ctx.contains("## User Memory"));

        store
            .create(NewMemory {
                slug: Some("editor-pref".to_owned()),
                name: "Editor Pref".to_owned(),
                description: "Prefer concise diffs".to_owned(),
                kind: MemoryKind::User,
                scope: MemoryScope::User,
                body: "Keep diffs small.\n".to_owned(),
                tags: Vec::new(),
            })
            .unwrap();

        let both_scopes = handle_hook(
            &store,
            &config,
            HookHarness::Codex,
            HookEvent::SessionStart,
            now,
        )
        .unwrap();
        let both_ctx = both_scopes.memory_context.as_deref().unwrap();
        assert!(both_ctx.contains("## Project Memory"));
        assert!(both_ctx.contains("Build Rule"));
        assert!(both_ctx.contains("## User Memory"));
        assert!(both_ctx.contains("Editor Pref"));
        assert!(both_ctx.contains("memory_search"));

        let codex_json: Value =
            serde_json::from_str(&format_hook_output(&both_scopes).unwrap()).unwrap();
        assert_eq!(
            codex_json["hookSpecificOutput"]["hookEventName"],
            "SessionStart"
        );
        let additional = codex_json["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(additional.contains("Build Rule"));
        assert!(additional.contains("Editor Pref"));

        let session_end = handle_hook(
            &store,
            &config,
            HookHarness::Claude,
            HookEvent::SessionEnd,
            now,
        )
        .unwrap();
        assert!(session_end.memory_context.is_none());
        assert_eq!(format_hook_output(&session_end).unwrap(), "");
    }

    #[test]
    fn format_session_start_output_covers_all_harnesses_and_nudge_combinations() {
        let memory_ctx = "## Project Memory\n\n# Memory Index\n\n- **[Note](memories/note.md)** (`project`): Summary\n";
        let nudge = "Memory consolidation is due.";
        let trimmed_ctx = memory_ctx.trim_end();
        let combined = format!("{trimmed_ctx}\n\n{nudge}");

        let json_cases = [
            (
                HookHarness::Claude,
                Some(memory_ctx),
                Some(nudge),
                json!({
                    "hookSpecificOutput": {
                        "hookEventName": "SessionStart",
                        "additionalContext": combined,
                    },
                }),
            ),
            (
                HookHarness::Codex,
                Some(memory_ctx),
                Some(nudge),
                json!({
                    "hookSpecificOutput": {
                        "hookEventName": "SessionStart",
                        "additionalContext": combined,
                    },
                }),
            ),
            (
                HookHarness::Agy,
                Some(memory_ctx),
                Some(nudge),
                json!({
                    "injectSteps": [{ "systemMessage": { "systemMessage": combined } }],
                }),
            ),
            (
                HookHarness::Omp,
                Some(memory_ctx),
                Some(nudge),
                json!({
                    "context": combined,
                    "notice": "Memory consolidation is due (5 sessions since last dream).",
                }),
            ),
            (
                HookHarness::Omp,
                Some(memory_ctx),
                None,
                json!({ "context": trimmed_ctx }),
            ),
            (
                HookHarness::Omp,
                None,
                Some(nudge),
                json!({
                    "context": nudge,
                    "notice": "Memory consolidation is due (5 sessions since last dream).",
                }),
            ),
            (
                HookHarness::Ox,
                Some(memory_ctx),
                Some(nudge),
                json!({ "systemMessage": combined }),
            ),
        ];

        for (harness, ctx, maybe_nudge, expected) in json_cases {
            let outcome = sample_session_start_outcome(harness, ctx, maybe_nudge);
            let actual: Value =
                serde_json::from_str(&format_hook_output(&outcome).unwrap()).unwrap();
            assert_eq!(actual, expected, "unexpected JSON for `{harness}`");
        }

        for harness in [
            HookHarness::Claude,
            HookHarness::Codex,
            HookHarness::Agy,
            HookHarness::Omp,
            HookHarness::Ox,
            HookHarness::Generic,
        ] {
            let empty =
                format_hook_output(&sample_session_start_outcome(harness, None, None)).unwrap();
            assert_eq!(empty, "", "expected empty stdout for `{harness}`");
        }
    }

    #[test]
    fn session_start_succeeds_and_renders_valid_memories_when_corrupt_file_exists() {
        let (_temp, store) = test_store();
        store
            .create(NewMemory {
                slug: Some("healthy-rule".to_owned()),
                name: "Healthy Rule".to_owned(),
                description: "Still surfaced".to_owned(),
                kind: MemoryKind::Project,
                scope: MemoryScope::Project,
                body: "Keep going.\n".to_owned(),
                tags: Vec::new(),
            })
            .unwrap();
        let corrupt = store
            .paths()
            .memory_file(MemoryScope::Project, "broken")
            .unwrap();
        std::fs::write(corrupt, "---\nname: [broken\n---\n").unwrap();

        let outcome = handle_hook(
            &store,
            &Config::default(),
            HookHarness::Claude,
            HookEvent::SessionStart,
            "2026-04-10T12:00:00Z".parse().unwrap(),
        )
        .unwrap();

        let context = outcome.memory_context.as_deref().unwrap();
        assert!(context.contains("Healthy Rule"));
        assert!(!context.contains("broken"));
    }

    fn sample_session_start_outcome(
        harness: HookHarness,
        memory_context: Option<&str>,
        nudge: Option<&str>,
    ) -> HookOutcome {
        HookOutcome {
            harness,
            event: HookEvent::SessionStart,
            gates: GateStatus {
                checks: GateChecks {
                    time_ready: true,
                    sessions_ready: true,
                    lock_free: true,
                },
                should_dream: nudge.is_some(),
                hours_since_last: None,
                sessions_since_last: 5,
                min_interval_hours: 24,
                min_sessions: 5,
            },
            memory_context: memory_context.map(str::to_owned),
            nudge: nudge.map(str::to_owned),
        }
    }
}
