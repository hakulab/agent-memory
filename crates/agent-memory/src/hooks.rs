//! Harness hook handlers and three-gate auto-dream evaluation.

use std::fmt;
use std::str::FromStr;

use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::{Config, DreamConfig};
use crate::error::{Error, Result};
use crate::model::MemoryStatus;
use crate::state::DreamState;
use crate::store::Store;

/// Coding-agent harness invoking `agent-memory hook`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookHarness {
    Ox,
    Claude,
    Codex,
    Omp,
    Generic,
}

impl HookHarness {
    /// Returns the canonical snake-case string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ox => "ox",
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Omp => "omp",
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
    pub stale_count: usize,
    pub expired_count: usize,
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
            let hours = u64::try_from(elapsed_secs.max(0)).unwrap_or(0) / 3_600;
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

/// Processes a harness hook event, updating [`DreamState`] on [`HookEvent::SessionEnd`] and
/// emitting a self-cleaning nudge when all three auto-dream gates pass.
pub fn handle_hook(
    store: &Store,
    config: &Config,
    harness: HookHarness,
    event: HookEvent,
    now: Timestamp,
) -> Result<HookOutcome> {
    let mut dream_state = store.load_dream_state()?;

    if event == HookEvent::SessionEnd {
        dream_state.sessions_since_last = dream_state.sessions_since_last.saturating_add(1);
        store.save_dream_state(&dream_state)?;
    }

    let gates = evaluate_gates(store, &dream_state, &config.dream, now);

    let (stale_count, expired_count) = if event == HookEvent::SessionStart {
        count_stale_and_expired(store, now)?
    } else {
        (0, 0)
    };

    let nudge = gates
        .should_dream
        .then(|| build_nudge(event, &gates, stale_count, expired_count));

    Ok(HookOutcome {
        harness,
        event,
        gates,
        stale_count,
        expired_count,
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
        .or_else(|| value.get("event"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            Error::InvalidArgument(
                "stdin JSON payload must contain a string `hook_event_name` or `event` field"
                    .to_owned(),
            )
        })?;

    HookEvent::from_str(raw_event)
}

/// Formats a [`HookOutcome`] for the invoking harness's stdout contract.
pub fn format_hook_output(outcome: &HookOutcome) -> Result<String> {
    let Some(message) = &outcome.nudge else {
        return Ok(String::new());
    };

    match outcome.harness {
        HookHarness::Ox | HookHarness::Claude => Ok(serde_json::to_string(&json!({
            "systemMessage": message,
        }))?),
        HookHarness::Codex | HookHarness::Omp | HookHarness::Generic => Ok(message.clone()),
    }
}

fn is_consolidate_lock_free(store: &Store) -> bool {
    if !store.paths().consolidate_lock_file().exists() {
        return true;
    }
    store.try_lock_consolidate().is_ok()
}

fn count_stale_and_expired(store: &Store, now: Timestamp) -> Result<(usize, usize)> {
    let mut stale = 0usize;
    let mut expired = 0usize;
    for memory in store.list_all()? {
        match memory.effective_status(now) {
            MemoryStatus::Stale => stale += 1,
            MemoryStatus::Expired => expired += 1,
            MemoryStatus::Active | MemoryStatus::Superseded => {}
        }
    }
    Ok((stale, expired))
}

fn build_nudge(
    event: HookEvent,
    gates: &GateStatus,
    stale_count: usize,
    expired_count: usize,
) -> String {
    let sessions = gates.sessions_since_last;
    if event == HookEvent::SessionStart && (stale_count > 0 || expired_count > 0) {
        format!(
            "Memory consolidation is due ({sessions} sessions since last dream, \
             {stale_count} stale, {expired_count} expired). Run `agent-memory dream --preflight` \
             to self-clean, merge duplicates, and prune outdated notes."
        )
    } else {
        format!(
            "Memory consolidation is due ({sessions} sessions since last dream). \
             Run `agent-memory dream --preflight` to self-clean, merge duplicates, and prune \
             outdated notes."
        )
    }
}

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::*;
    use crate::model::{MemoryKind, MemoryScope, NewMemory, VerifySpec};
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
    fn handle_hook_increments_on_session_end_and_counts_health_on_session_start() {
        let (_temp, store) = test_store();
        let mut config = Config::default();
        config.dream.min_sessions = 2;

        store
            .create(NewMemory {
                slug: Some("stale-note".to_owned()),
                name: "Stale Note".to_owned(),
                description: "Marked stale".to_owned(),
                kind: MemoryKind::Project,
                scope: MemoryScope::Project,
                body: "Body.\n".to_owned(),
                ttl: None,
                tags: Vec::new(),
                verify: VerifySpec::default(),
            })
            .unwrap();
        store
            .invalidate(MemoryScope::Project, "stale-note", MemoryStatus::Stale)
            .unwrap();

        store
            .create(NewMemory {
                slug: Some("short-note".to_owned()),
                name: "Short Note".to_owned(),
                description: "Expires soon".to_owned(),
                kind: MemoryKind::Project,
                scope: MemoryScope::Project,
                body: "Body.\n".to_owned(),
                ttl: Some("1h".to_owned()),
                tags: Vec::new(),
                verify: VerifySpec::default(),
            })
            .unwrap();

        let future = Timestamp::now()
            .checked_add(SignedDuration::from_secs(7_200))
            .unwrap();

        let first_end = handle_hook(
            &store,
            &config,
            HookHarness::Claude,
            HookEvent::SessionEnd,
            future,
        )
        .unwrap();
        assert_eq!(first_end.gates.sessions_since_last, 1);
        assert!(!first_end.gates.should_dream);
        assert!(first_end.nudge.is_none());
        assert_eq!(format_hook_output(&first_end).unwrap(), "");

        let stop =
            handle_hook(&store, &config, HookHarness::Codex, HookEvent::Stop, future).unwrap();
        assert_eq!(stop.gates.sessions_since_last, 1);

        let second_end = handle_hook(
            &store,
            &config,
            HookHarness::Claude,
            HookEvent::SessionEnd,
            future,
        )
        .unwrap();
        assert_eq!(second_end.gates.sessions_since_last, 2);
        assert!(second_end.gates.should_dream);
        let claude_out = format_hook_output(&second_end).unwrap();
        let parsed: Value = serde_json::from_str(&claude_out).unwrap();
        assert!(
            parsed["systemMessage"]
                .as_str()
                .unwrap()
                .contains("agent-memory dream --preflight")
        );

        let start = handle_hook(
            &store,
            &config,
            HookHarness::Generic,
            HookEvent::SessionStart,
            future,
        )
        .unwrap();
        assert_eq!(start.stale_count, 1);
        assert_eq!(start.expired_count, 1);
        let plain_out = format_hook_output(&start).unwrap();
        assert!(plain_out.contains("1 stale, 1 expired"));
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
            (HookHarness::Ox, Some(nudge.clone()), json_expected),
            (HookHarness::Claude, Some(nudge.clone()), json_expected),
            (HookHarness::Codex, Some(nudge.clone()), nudge.as_str()),
            (HookHarness::Omp, Some(nudge.clone()), nudge.as_str()),
            (HookHarness::Generic, Some(nudge.clone()), nudge.as_str()),
            (HookHarness::Ox, None, ""),
            (HookHarness::Generic, None, ""),
        ];

        for (harness, maybe_nudge, expected) in cases {
            let outcome = HookOutcome {
                harness,
                event: HookEvent::SessionEnd,
                gates: base_gates.clone(),
                stale_count: 0,
                expired_count: 0,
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
    fn parse_event_from_stdin_accepts_known_shapes_and_rejects_invalid() {
        let cases = [
            (
                r#"{"hook_event_name":"SessionStart"}"#,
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
}
