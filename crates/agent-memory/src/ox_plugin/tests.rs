//! Unit tests for the stdio `ox-protocol` v1 plugin server.

use std::fs;
use std::io::{self, BufReader, Cursor, Read, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use indoc::indoc;
use serde_json::{Value, json};
use tempfile::TempDir;

use super::commands::render_verify_report;
use super::prompts::format_due_reason;
use super::serve;
use crate::hooks::{GateChecks, GateStatus};
use crate::jsonrpc::{self, Response, read_line};
use crate::markdown::OVERSIZED_MEMORY_BYTES;
use crate::model::{MemoryKind, MemoryScope, MemoryStatus, NewMemory, VerifySpec};
use crate::paths::{PathEnv, StorePaths};
use crate::state::DreamState;
use crate::store::Store;
use crate::test_support::test_env;
use crate::verify::VerifyReport;

#[test]
fn initialize_returns_manifest_rejects_bad_protocol_version_and_shutdown_exits() {
    let temp = TempDir::new().unwrap();
    let input = indoc! {
        r#"
        {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol_version":1,"config":{"auto_dream_sessions":3,"auto_dream_hours":12}}}
        {"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocol_version":2}}
        {"jsonrpc":"2.0","method":"notifications/ignored"}
        {"jsonrpc":"2.0","id":3,"method":"unknown/method"}
        {"jsonrpc":"2.0","id":4,"method":"shutdown"}
        {"jsonrpc":"2.0","id":5,"method":"prompt/sections"}
        "#
    };

    let responses = run_oneway(&temp, input);

    assert_eq!(responses.len(), 4);
    let manifest = responses[0].result.as_ref().unwrap();
    assert_eq!(manifest["name"], "agent-memory");
    assert_eq!(manifest["version"], env!("CARGO_PKG_VERSION"));
    let tool_names: Vec<&str> = manifest["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        tool_names,
        vec![
            "memory_list",
            "memory_read",
            "memory_write",
            "memory_supersede",
            "memory_search",
            "memory_verify",
            "memory_index",
        ]
    );
    assert!(manifest["tools"][0].get("input_schema").is_some());
    let command_names: Vec<&str> = manifest["commands"]
        .as_array()
        .unwrap()
        .iter()
        .map(|cmd| cmd["name"].as_str().unwrap())
        .collect();
    assert_eq!(command_names, vec!["memory", "dream"]);
    assert_eq!(manifest["hooks"][0]["event"], "SessionStart");
    assert_eq!(manifest["hooks"][0]["on_error"], "allow");
    assert_eq!(manifest["hooks"][1]["event"], "SessionEnd");

    assert_eq!(
        responses[1].error.as_ref().unwrap().code,
        jsonrpc::INVALID_PARAMS
    );
    assert_eq!(
        responses[2].error.as_ref().unwrap().code,
        jsonrpc::METHOD_NOT_FOUND
    );
    assert_eq!(responses[3].result, Some(json!({})));
}

#[test]
fn prompt_sections_enforces_untrusted_isolation_and_renders_trusted_indexes() {
    let temp = TempDir::new().unwrap();
    seed_memory(
        &temp,
        MemoryScope::Project,
        "Project Secret",
        "Only for trusted workspaces",
    );

    let untrusted_without_user = run_oneway(
        &temp,
        r#"{"jsonrpc":"2.0","id":1,"method":"prompt/sections","params":{"trusted":false}}"#,
    );

    assert_eq!(
        untrusted_without_user[0].result,
        Some(json!({ "sections": [] }))
    );

    seed_memory(
        &temp,
        MemoryScope::User,
        "User Preference",
        "Global style preference",
    );
    let input = indoc! {
        r#"
        {"jsonrpc":"2.0","id":1,"method":"prompt/sections","params":{"trusted":false}}
        {"jsonrpc":"2.0","id":2,"method":"prompt/sections","params":{"trusted":true}}
        {"jsonrpc":"2.0","id":3,"method":"prompt/sections"}
        "#
    };

    let responses = run_oneway(&temp, input);

    let untrusted_content = responses[0].result.as_ref().unwrap()["sections"][0]["content"]
        .as_str()
        .unwrap();
    assert!(untrusted_content.contains("User Preference"));
    assert!(!untrusted_content.contains("Project Secret"));

    for response in &responses[1..] {
        let section = &response.result.as_ref().unwrap()["sections"][0];
        assert_eq!(section["name"], "memory");
        let content = section["content"].as_str().unwrap();
        assert!(content.contains("Project Secret"));
        assert!(content.contains("User Preference"));
        assert!(content.contains("memory_search"));
    }
}

#[test]
fn tool_call_forwards_cwd_override_and_omits_false_is_error() {
    let default_temp = TempDir::new().unwrap();
    let override_temp = TempDir::new().unwrap();
    let env = PathEnv {
        home: Some(default_temp.path().join("home")),
        xdg_data_home: Some(default_temp.path().join("data")),
        xdg_cache_home: Some(default_temp.path().join("cache")),
        xdg_config_home: Some(default_temp.path().join("config")),
        agent_memory_dir: None,
        agent_memory_cache_dir: None,
    };
    let write_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tool/call",
        "params": {
            "name": "memory_write",
            "cwd": override_temp.path(),
            "arguments": {
                "name": "Cwd Note",
                "description": "Stored under override cwd",
                "body": "Scoped to override workspace.\n"
            }
        }
    });
    let read_default = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tool/call",
        "params": {
            "name": "memory_read",
            "arguments": { "slug": "cwd-note" }
        }
    });
    let read_override = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tool/call",
        "params": {
            "name": "memory_read",
            "cwd": override_temp.path(),
            "arguments": { "slug": "cwd-note" }
        }
    });
    let input = format!("{write_req}\n{read_default}\n{read_override}\n");

    let mut out = Vec::new();
    serve(
        Cursor::new(input.as_bytes()),
        &mut out,
        default_temp.path(),
        &env,
    )
    .unwrap();

    let responses: Vec<Response> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(
        responses[0]
            .result
            .as_ref()
            .unwrap()
            .get("is_error")
            .is_none()
    );
    assert_eq!(responses[1].result.as_ref().unwrap()["is_error"], true);
    assert!(
        responses[2].result.as_ref().unwrap()["content"]
            .as_str()
            .unwrap()
            .contains("Scoped to override workspace.")
    );
}

#[test]
fn memory_command_dispatches_status_list_search_and_verify() {
    let temp = TempDir::new().unwrap();
    let store = seed_memory(
        &temp,
        MemoryScope::Project,
        "Alpha Guide",
        "Describes alpha",
    );
    store
        .create(NewMemory {
            slug: None,
            name: "Missing Target".to_owned(),
            description: "Points to missing path".to_owned(),
            kind: MemoryKind::Reference,
            scope: MemoryScope::Project,
            body: "Missing file reference.\n".to_owned(),
            ttl: None,
            tags: Vec::new(),
            verify: VerifySpec {
                paths: vec!["does-not-exist.rs".to_owned()],
                ..VerifySpec::default()
            },
        })
        .unwrap();
    let input = indoc! {
        r#"
        {"jsonrpc":"2.0","id":1,"method":"command/invoke","params":{"name":"memory","args":"status"}}
        {"jsonrpc":"2.0","id":2,"method":"command/invoke","params":{"name":"memory","args":"list"}}
        {"jsonrpc":"2.0","id":3,"method":"command/invoke","params":{"name":"memory","args":"search Alpha"}}
        {"jsonrpc":"2.0","id":4,"method":"command/invoke","params":{"name":"memory","args":"verify"}}
        {"jsonrpc":"2.0","id":5,"method":"command/invoke","params":{"name":"memory","args":"bogus"}}
        "#
    };

    let responses = run_oneway(&temp, input);

    assert_eq!(responses[0].result.as_ref().unwrap()["mode"], "markdown");
    insta::assert_snapshot!(
        responses[0].result.as_ref().unwrap()["content"].as_str().unwrap(),
        @"
    ## Memory Status

    - **Project**: 2 total (2 active, 0 stale, 0 superseded, 0 expired)
    - **User**: 0 total (0 active, 0 stale, 0 superseded, 0 expired)
    - **Dream**: 0 sessions since last consolidation, 0 completed (last: never)
    "
    );

    assert_eq!(
        responses[1].result.as_ref().unwrap()["description"],
        "2 active memories"
    );
    insta::assert_snapshot!(
        responses[1].result.as_ref().unwrap()["content"].as_str().unwrap(),
        @"
    ## Active Memories

    - `missing-target` (project, `reference`): Points to missing path
    - `alpha-guide` (project, `project`): Describes alpha
    "
    );

    assert_eq!(
        responses[2].result.as_ref().unwrap()["description"],
        "1 search hit"
    );
    insta::assert_snapshot!(
        responses[2].result.as_ref().unwrap()["content"].as_str().unwrap(),
        @"
    ## Memory Search: `Alpha`

    - `alpha-guide` (project, `project`): Describes alpha
    "
    );

    insta::assert_snapshot!(
        responses[3].result.as_ref().unwrap()["content"].as_str().unwrap(),
        @"
    ## Memory Verification

    Verified 1 memory (0 clean, 1 drifted, 1 skipped).

    Marked stale due to drift:

    - `missing-target` (project): 1 drift finding
      - missing path `does-not-exist.rs`
    "
    );
    assert_eq!(responses[4].result.as_ref().unwrap()["mode"], "system");
}

#[test]
fn memory_list_and_search_use_singular_descriptions_for_single_match() {
    let temp = TempDir::new().unwrap();
    seed_memory(
        &temp,
        MemoryScope::Project,
        "Solo Guide",
        "Describes a single entry",
    );
    let input = indoc! {
        r#"
        {"jsonrpc":"2.0","id":1,"method":"command/invoke","params":{"name":"memory","args":"list"}}
        {"jsonrpc":"2.0","id":2,"method":"command/invoke","params":{"name":"memory","args":"search Solo"}}
        "#
    };

    let responses = run_oneway(&temp, input);

    assert_eq!(
        responses[0].result.as_ref().unwrap()["description"],
        "1 active memory"
    );
    assert_eq!(
        responses[1].result.as_ref().unwrap()["description"],
        "1 search hit"
    );
}

#[test]
fn memory_status_surfaces_oversized_files_as_advisory() {
    let temp = TempDir::new().unwrap();
    let env = test_env(&temp);
    let paths = StorePaths::resolve(temp.path(), &env).unwrap();
    let store = Store::open(paths).unwrap();
    store
        .create(NewMemory {
            slug: Some("huge-note".to_owned()),
            name: "Huge Note".to_owned(),
            description: "Exceeds 8 KiB".to_owned(),
            kind: MemoryKind::Project,
            scope: MemoryScope::Project,
            body: "z".repeat(OVERSIZED_MEMORY_BYTES + 64),
            ttl: None,
            tags: Vec::new(),
            verify: VerifySpec::default(),
        })
        .unwrap();

    let responses = run_oneway(
        &temp,
        r#"{"jsonrpc":"2.0","id":1,"method":"command/invoke","params":{"name":"memory","args":"status"}}"#,
    );

    let content = responses[0].result.as_ref().unwrap()["content"]
        .as_str()
        .unwrap();
    let bytes = fs::metadata(store.paths().memory_file(MemoryScope::Project, "huge-note"))
        .unwrap()
        .len();
    let normalized = content.replace(&format!("{bytes}B"), "<BYTES>");
    insta::assert_snapshot!(normalized, @"
    ## Memory Status

    - **Project**: 1 total (1 active, 0 stale, 0 superseded, 0 expired)
    - **User**: 0 total (0 active, 0 stale, 0 superseded, 0 expired)
    - **Dream**: 0 sessions since last consolidation, 0 completed (last: never)
    - **Oversized (> 8 KiB)**: `huge-note` (project, <BYTES>)
    ");
}

#[test]
fn render_verify_report_handles_zero_single_and_multiple_clean_memories() {
    let cases = [
        (
            "zero",
            VerifyReport {
                checked: 0,
                clean: 0,
                drifted: 0,
                skipped: 2,
                ..VerifyReport::default()
            },
            "## Memory Verification\n\nNo memories with verification targets (2 skipped).\n",
        ),
        (
            "single",
            VerifyReport {
                checked: 1,
                clean: 1,
                drifted: 0,
                skipped: 0,
                applied: true,
                ..VerifyReport::default()
            },
            "## Memory Verification\n\n1 verified memory is clean (0 skipped).\n",
        ),
        (
            "multiple",
            VerifyReport {
                checked: 3,
                clean: 3,
                drifted: 0,
                skipped: 1,
                applied: true,
                ..VerifyReport::default()
            },
            "## Memory Verification\n\nAll 3 verified memories are clean (1 skipped).\n",
        ),
    ];

    for (label, report, expected) in cases {
        let rendered = render_verify_report(&report);

        assert_eq!(rendered, expected, "case `{label}`");
    }
}

#[test]
fn dream_command_runs_preflight_in_prompt_mode_without_advancing_dream_state() {
    let temp = TempDir::new().unwrap();
    let store = seed_memory(
        &temp,
        MemoryScope::Project,
        "Build Flow",
        "Run hooks before commit",
    );
    store
        .create(NewMemory {
            slug: Some("drifted-note".to_owned()),
            name: "Drifted Note".to_owned(),
            description: "Points at missing file".to_owned(),
            kind: MemoryKind::Reference,
            scope: MemoryScope::Project,
            body: "Missing path.\n".to_owned(),
            ttl: None,
            tags: Vec::new(),
            verify: VerifySpec {
                paths: vec!["absent.rs".to_owned()],
                ..VerifySpec::default()
            },
        })
        .unwrap();
    let initial_state = DreamState {
        sessions_since_last: 6,
        ..DreamState::default()
    };
    store.save_dream_state(&initial_state).unwrap();
    let input = indoc! {
        r#"
        {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol_version":1,"config":{"auto_dream_sessions":5}}}
        {"jsonrpc":"2.0","id":2,"method":"command/invoke","params":{"name":"dream","args":"status"}}
        {"jsonrpc":"2.0","id":3,"method":"command/invoke","params":{"name":"dream","args":"run"}}
        {"jsonrpc":"2.0","id":4,"method":"shutdown"}
        "#
    };

    let responses = run_oneway(&temp, input);

    assert_eq!(responses.len(), 4);
    assert_eq!(responses[1].result.as_ref().unwrap()["mode"], "markdown");
    insta::assert_snapshot!(
        responses[1].result.as_ref().unwrap()["content"].as_str().unwrap(),
        @"
    ## Dream Status

    - **Readiness**: 6 sessions since last consolidation (threshold: 5)
    - **Lock**: unlocked
    - **Memories**: 2 active, 0 stale, 0 expired, 0 superseded
    - **Sessions since last**: 6 / 5
    - **Last consolidated**: never (total runs: 0)
    "
    );

    let dream_result = responses[2].result.as_ref().unwrap();
    assert_eq!(dream_result["mode"], "prompt");
    let prompt = dream_result["content"].as_str().unwrap();
    let backups_root = store.paths().backups_dir();
    let backup_entry = fs::read_dir(&backups_root)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let normalized_prompt = prompt.replace(&backup_entry.display().to_string(), "<BACKUP_DIR>");
    insta::assert_snapshot!(normalized_prompt, @"
    # Memory Consolidation (Dream)

    ## Store Health

    - Project memories: 2 total (1 active, 1 stale, 0 expired, 0 superseded)
    - User memories: 0 total
    - Project `MEMORY.md`: 3/150 lines, 96/8192 bytes
    - Preflight checks: 1 verified (1 drifted), 0 newly marked expired
    - Dream state: 6 sessions since last consolidation (last: never)
    - Backup: `<BACKUP_DIR>` (3 files)

    ## Drifted Memories

    - `drifted-note` (project)
      - missing path `absent.rs`

    ## Graduation Targets

    - **repo** (destination: `AGENTS.md or project documentation in the current repository`, delivery: `proposal`): Project-specific conventions, build workflows, or architectural decisions that apply to every contributor in this repository.
    - **global** (destination: `User-level agent instructions or shared configuration`, delivery: `proposal`): Cross-project habits, tool preferences, or workflow rules that apply across multiple repositories.

    Follow the `memory-dream` skill to consolidate these findings and complete the pass.
    ");
    assert_eq!(store.load_dream_state().unwrap(), initial_state);
}

#[test]
fn dream_command_handles_lock_contention_and_config_backed_gating() {
    let temp = TempDir::new().unwrap();
    fs::write(
        temp.path().join(".agent-memory.toml"),
        indoc! {
            "
            [dream]
            min_sessions = 2
            min_interval_hours = 24
            "
        },
    )
    .unwrap();
    let store = seed_memory(
        &temp,
        MemoryScope::Project,
        "Build Flow",
        "Run hooks before commit",
    );
    store
        .save_dream_state(&DreamState {
            sessions_since_last: 2,
            ..DreamState::default()
        })
        .unwrap();

    let held_lock = store.try_lock_consolidate().unwrap();
    let locked_responses = run_oneway(
        &temp,
        indoc! {
            r#"
            {"jsonrpc":"2.0","id":1,"method":"command/invoke","params":{"name":"dream","args":"status"}}
            {"jsonrpc":"2.0","id":2,"method":"command/invoke","params":{"name":"dream","args":"run"}}
            "#
        },
    );

    insta::assert_snapshot!(
        locked_responses[0].result.as_ref().unwrap()["content"].as_str().unwrap(),
        @"
    ## Dream Status

    - **Readiness**: not due
    - **Lock**: locked
    - **Memories**: 1 active, 0 stale, 0 expired, 0 superseded
    - **Sessions since last**: 2 / 2
    - **Last consolidated**: never (total runs: 0)
    "
    );
    assert_eq!(
        locked_responses[1].result.as_ref().unwrap()["mode"],
        "system"
    );
    insta::assert_snapshot!(
        locked_responses[1].result.as_ref().unwrap()["content"].as_str().unwrap(),
        @"Memory consolidation is already running in another session."
    );

    drop(held_lock);
    let unlocked_responses = run_oneway(
        &temp,
        indoc! {
            r#"
            {"jsonrpc":"2.0","id":1,"method":"command/invoke","params":{"name":"dream","args":"status"}}
            {"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocol_version":1,"config":{"auto_dream_sessions":5}}}
            {"jsonrpc":"2.0","id":3,"method":"command/invoke","params":{"name":"dream","args":"status"}}
            "#
        },
    );

    insta::assert_snapshot!(
        unlocked_responses[0].result.as_ref().unwrap()["content"].as_str().unwrap(),
        @"
    ## Dream Status

    - **Readiness**: 2 sessions since last consolidation (threshold: 2)
    - **Lock**: unlocked
    - **Memories**: 1 active, 0 stale, 0 expired, 0 superseded
    - **Sessions since last**: 2 / 2
    - **Last consolidated**: never (total runs: 0)
    "
    );

    insta::assert_snapshot!(
        unlocked_responses[2].result.as_ref().unwrap()["content"].as_str().unwrap(),
        @"
    ## Dream Status

    - **Readiness**: not due
    - **Lock**: unlocked
    - **Memories**: 1 active, 0 stale, 0 expired, 0 superseded
    - **Sessions since last**: 2 / 5
    - **Last consolidated**: never (total runs: 0)
    "
    );
}

#[test]
fn hooks_emit_bare_hint_ids_return_camel_case_context_and_increment_dream_sessions() {
    let temp = TempDir::new().unwrap();
    let store = seed_memory(
        &temp,
        MemoryScope::Project,
        "Stale Note",
        "Will be marked stale",
    );
    store
        .invalidate(MemoryScope::Project, "stale-note", MemoryStatus::Stale)
        .unwrap();

    let mut host = MockHost::spawn(temp.path().to_path_buf(), test_env(&temp));
    host.send_json(&json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocol_version": 1,
            "config": { "auto_dream_sessions": 1 }
        }
    }));
    assert_eq!(host.recv_json()["id"], 1);

    host.send_json(&json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "hook/invoke",
        "params": { "event": "SessionStart", "cwd": temp.path() }
    }));
    let start_hint = host.recv_json();
    assert_eq!(start_hint["method"], "host/emit_hint");
    assert_eq!(start_hint["params"]["id"], "session-start");
    assert_eq!(
        start_hint["params"]["text"],
        "Memory: 1 stale. Run /dream run."
    );
    host.send_json(&json!({
        "jsonrpc": "2.0",
        "id": start_hint["id"],
        "error": { "code": jsonrpc::METHOD_NOT_FOUND, "message": "unsupported" }
    }));

    let start_reply = host.recv_json();
    assert_eq!(start_reply["id"], 2);
    let additional_context = start_reply["result"]["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(additional_context.contains("0 active, 1 stale, and 0 expired memories."));

    host.send_json(&json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "hook/invoke",
        "params": { "event": "SessionEnd", "cwd": temp.path() }
    }));
    let end_hint = host.recv_json();
    assert_eq!(end_hint["method"], "host/emit_hint");
    assert_eq!(end_hint["params"]["id"], "dream-due");
    host.send_json(&json!({
        "jsonrpc": "2.0",
        "id": end_hint["id"],
        "result": {}
    }));

    let end_reply = host.recv_json();
    assert_eq!(end_reply["id"], 3);
    assert_eq!(end_reply["result"], json!({}));
    assert_eq!(store.load_dream_state().unwrap().sessions_since_last, 1);

    host.send_json(&json!({ "jsonrpc": "2.0", "id": 4, "method": "shutdown" }));
    assert_eq!(host.recv_json()["result"], json!({}));
    host.finish();
}

#[test]
fn session_start_returns_empty_result_without_hint_on_clean_store() {
    let temp = TempDir::new().unwrap();
    seed_memory(
        &temp,
        MemoryScope::Project,
        "Fresh Note",
        "Active and clean",
    );
    let input =
        r#"{"jsonrpc":"2.0","id":1,"method":"hook/invoke","params":{"event":"SessionStart"}}"#;

    let responses = run_oneway(&temp, input);

    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0].id, json!(1));
    assert_eq!(responses[0].result, Some(json!({})));
}

#[test]
fn format_due_reason_formats_ready_gates_and_omits_when_not_due() {
    let cases = [
        (
            "not due",
            GateStatus {
                checks: GateChecks {
                    time_ready: true,
                    sessions_ready: false,
                    lock_free: true,
                },
                should_dream: false,
                hours_since_last: Some(24),
                sessions_since_last: 2,
                min_interval_hours: 24,
                min_sessions: 5,
            },
            None,
        ),
        (
            "first consolidation without prior timestamp",
            GateStatus {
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
            },
            Some("5 sessions since last consolidation (threshold: 5)"),
        ),
        (
            "subsequent consolidation with elapsed hours",
            GateStatus {
                checks: GateChecks {
                    time_ready: true,
                    sessions_ready: true,
                    lock_free: true,
                },
                should_dream: true,
                hours_since_last: Some(24),
                sessions_since_last: 5,
                min_interval_hours: 24,
                min_sessions: 5,
            },
            Some("5 sessions and 24h since last consolidation (thresholds: 5 sessions, 24h)"),
        ),
    ];

    for (name, gates, expected) in cases {
        let actual = format_due_reason(&gates);

        assert_eq!(actual.as_deref(), expected, "case `{name}`");
    }
}

fn run_oneway(temp: &TempDir, input: &str) -> Vec<Response> {
    let env = test_env(temp);
    let mut out = Vec::new();
    serve(Cursor::new(input.as_bytes()), &mut out, temp.path(), &env).unwrap();

    String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn seed_memory(temp: &TempDir, scope: MemoryScope, name: &str, description: &str) -> Store {
    let env = test_env(temp);
    let paths = StorePaths::resolve(temp.path(), &env).unwrap();
    let store = Store::open(paths).unwrap();
    store
        .create(NewMemory {
            slug: None,
            name: name.to_owned(),
            description: description.to_owned(),
            kind: MemoryKind::Project,
            scope,
            body: format!("Body for {name}.\n"),
            ttl: None,
            tags: vec!["test".to_owned()],
            verify: VerifySpec::default(),
        })
        .unwrap();
    store
}

struct MockHost {
    to_plugin: Sender<Vec<u8>>,
    from_plugin: BufReader<ChannelReader>,
    handle: Option<thread::JoinHandle<io::Result<()>>>,
}

impl MockHost {
    fn spawn(cwd: PathBuf, env: PathEnv) -> Self {
        let (to_plugin_tx, to_plugin_rx) = mpsc::channel();
        let (from_plugin_tx, from_plugin_rx) = mpsc::channel();

        let handle = thread::spawn(move || {
            let reader = BufReader::new(ChannelReader::new(to_plugin_rx));
            let writer = ChannelWriter { tx: from_plugin_tx };
            serve(reader, writer, &cwd, &env)
        });

        Self {
            to_plugin: to_plugin_tx,
            from_plugin: BufReader::new(ChannelReader::new(from_plugin_rx)),
            handle: Some(handle),
        }
    }

    fn send_json(&self, value: &Value) {
        let mut line = serde_json::to_string(value).unwrap();
        line.push('\n');
        self.to_plugin.send(line.into_bytes()).unwrap();
    }

    fn recv_json(&mut self) -> Value {
        let line = read_line(&mut self.from_plugin)
            .unwrap()
            .expect("plugin should emit a JSON line");
        serde_json::from_str(&line).unwrap()
    }

    fn finish(mut self) {
        drop(self.to_plugin);
        if let Some(handle) = self.handle.take() {
            handle.join().unwrap().unwrap();
        }
    }
}

struct ChannelReader {
    rx: Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
}

impl ChannelReader {
    fn new(rx: Receiver<Vec<u8>>) -> Self {
        Self {
            rx,
            buf: Vec::new(),
            pos: 0,
        }
    }
}

impl Read for ChannelReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.pos >= self.buf.len() {
            match self.rx.recv() {
                Ok(chunk) => {
                    self.buf = chunk;
                    self.pos = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let available = &self.buf[self.pos..];
        let count = available.len().min(out.len());
        out[..count].copy_from_slice(&available[..count]);
        self.pos += count;
        Ok(count)
    }
}

struct ChannelWriter {
    tx: Sender<Vec<u8>>,
}

impl Write for ChannelWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tx
            .send(buf.to_vec())
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "channel closed"))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
