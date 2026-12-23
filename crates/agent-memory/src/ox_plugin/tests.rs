//! Unit tests for the stdio `ox-protocol` v1 plugin server.

use std::fs;
use std::io::{self, BufReader, Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use indoc::indoc;
use serde_json::{Value, json};
use tempfile::TempDir;

use super::prompts::format_due_reason;
use super::serve;
use crate::hooks::{GateChecks, GateStatus};
use crate::jsonrpc::{self, Response, read_line};
use crate::model::{MemoryKind, MemoryScope, NewMemory};
use crate::paths::{PathEnv, StorePaths};
use crate::state::DreamState;
use crate::store::Store;
use crate::test_support::test_env;

#[test]
fn initialize_returns_manifest_rejects_bad_protocol_version_and_shutdown_exits() {
    let temp = TempDir::new().unwrap();
    let input = indoc! {r#"
        {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol_version":1,"config":{"auto_dream_sessions":3,"auto_dream_hours":12}}}
        {"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocol_version":2}}
        {"jsonrpc":"2.0","method":"notifications/ignored"}
        {"jsonrpc":"2.0","id":3,"method":"unknown/method"}
        {"jsonrpc":"2.0","id":4,"method":"shutdown"}
        {"jsonrpc":"2.0","id":5,"method":"prompt/sections"}
    "#};

    let responses = run_oneway(&temp, input);

    assert_eq!(responses.len(), 4);
    let manifest = responses[0].result.as_ref().unwrap();
    assert_eq!(manifest["name"], "agent-memory");
    assert_eq!(manifest["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(manifest["protocol_version"], 1);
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
            "memory_delete",
            "memory_search",
        ]
    );
    assert!(manifest["tools"][0].get("input_schema").is_some());
    let read_only_fields: Vec<(&str, Option<bool>)> = manifest["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| {
            (
                tool["name"].as_str().unwrap(),
                tool.get("read_only").and_then(Value::as_bool),
            )
        })
        .collect();
    assert_eq!(
        read_only_fields,
        vec![
            ("memory_list", Some(true)),
            ("memory_read", Some(true)),
            ("memory_write", None),
            ("memory_delete", None),
            ("memory_search", Some(true)),
        ]
    );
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
    let input = indoc! {r#"
        {"jsonrpc":"2.0","id":1,"method":"prompt/sections","params":{"trusted":false}}
        {"jsonrpc":"2.0","id":2,"method":"prompt/sections","params":{"trusted":true}}
        {"jsonrpc":"2.0","id":3,"method":"prompt/sections"}
    "#};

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
fn memory_command_dispatches_status_list_and_search() {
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
            name: "Beta Reference".to_owned(),
            description: "Describes beta".to_owned(),
            kind: MemoryKind::Reference,
            scope: MemoryScope::Project,
            body: "Reference details.\n".to_owned(),
            tags: Vec::new(),
        })
        .unwrap();
    let input = indoc! {r#"
        {"jsonrpc":"2.0","id":1,"method":"command/invoke","params":{"name":"memory","args":"status"}}
        {"jsonrpc":"2.0","id":2,"method":"command/invoke","params":{"name":"memory","args":"list"}}
        {"jsonrpc":"2.0","id":3,"method":"command/invoke","params":{"name":"memory","args":"search Alpha"}}
        {"jsonrpc":"2.0","id":4,"method":"command/invoke","params":{"name":"memory","args":"bogus"}}
    "#};

    let responses = run_oneway(&temp, input);

    assert_eq!(responses[0].result.as_ref().unwrap()["mode"], "markdown");
    insta::assert_snapshot!(
        responses[0].result.as_ref().unwrap()["content"].as_str().unwrap(),
        @"
    ## Memory Status

    - **Project**: 2 total (`MEMORY.md`: 4/150 lines, 171/8192 bytes)
    - **User**: 0 total (`MEMORY.md`: 0/150 lines, 0/8192 bytes)
    - **Dream**: 0 sessions since last consolidation, 0 completed (last: never)
    "
    );

    assert_eq!(
        responses[1].result.as_ref().unwrap()["description"],
        "2 memories"
    );
    insta::assert_snapshot!(
        responses[1].result.as_ref().unwrap()["content"].as_str().unwrap(),
        @"
    ## Memories

    - `beta-reference` (project, `reference`): Describes beta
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

    assert_eq!(responses[3].result.as_ref().unwrap()["mode"], "system");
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
            body: "z".repeat(8_256),
            tags: Vec::new(),
        })
        .unwrap();

    let responses = run_oneway(
        &temp,
        r#"{"jsonrpc":"2.0","id":1,"method":"command/invoke","params":{"name":"memory","args":"status"}}"#,
    );

    let content = responses[0].result.as_ref().unwrap()["content"]
        .as_str()
        .unwrap();
    let bytes = fs::metadata(
        store
            .paths()
            .memory_file(MemoryScope::Project, "huge-note")
            .unwrap(),
    )
    .unwrap()
    .len();
    let normalized = content.replace(&format!("{bytes}B"), "<BYTES>");
    insta::assert_snapshot!(normalized, @"
    ## Memory Status

    - **Project**: 1 total (`MEMORY.md`: 3/150 lines, 84/8192 bytes)
    - **User**: 0 total (`MEMORY.md`: 0/150 lines, 0/8192 bytes)
    - **Dream**: 0 sessions since last consolidation, 0 completed (last: never)
    - **Oversized (> 8 KiB)**: `huge-note` (project, <BYTES>)
    ");
}

#[test]
fn memory_status_surfaces_corrupt_files() {
    let temp = TempDir::new().unwrap();
    let store = seed_memory(
        &temp,
        MemoryScope::Project,
        "Healthy Note",
        "Still listed cleanly",
    );
    fs::write(
        store
            .paths()
            .memory_file(MemoryScope::Project, "broken-note")
            .unwrap(),
        "---\nname: [unterminated\n---\n",
    )
    .unwrap();

    let responses = run_oneway(
        &temp,
        r#"{"jsonrpc":"2.0","id":1,"method":"command/invoke","params":{"name":"memory","args":"status"}}"#,
    );

    let content = responses[0].result.as_ref().unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(content.contains("- **Project**: 1 total"));
    assert!(content.contains("- **Corrupt**: `broken-note` (project)"));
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
    let initial_state = DreamState {
        sessions_since_last: 6,
        ..DreamState::default()
    };
    store.save_dream_state(&initial_state).unwrap();
    let input = indoc! {r#"
        {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol_version":1,"config":{"auto_dream_sessions":5}}}
        {"jsonrpc":"2.0","id":2,"method":"command/invoke","params":{"name":"dream","args":"status"}}
        {"jsonrpc":"2.0","id":3,"method":"command/invoke","params":{"name":"dream","args":"run"}}
        {"jsonrpc":"2.0","id":4,"method":"shutdown"}
    "#};

    let responses = run_oneway(&temp, input);

    assert_eq!(responses.len(), 4);
    assert_eq!(responses[1].result.as_ref().unwrap()["mode"], "markdown");
    insta::assert_snapshot!(
        responses[1].result.as_ref().unwrap()["content"].as_str().unwrap(),
        @"
    ## Dream Status

    - **Readiness**: 6 sessions since last consolidation (threshold: 5)
    - **Lock**: unlocked
    - **Memories**: 1 project, 0 user
    - **Sessions since last**: 6 / 5
    - **Last consolidated**: never (total runs: 0)
    "
    );

    let dream_result = responses[2].result.as_ref().unwrap();
    assert_eq!(dream_result["mode"], "prompt");
    let prompt = dream_result["content"].as_str().unwrap();
    let backups_root = store.paths().backups_dir().unwrap();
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

    - Project memories: 1 total
    - User memories: 0 total
    - Project `MEMORY.md`: 3/150 lines, 96/8192 bytes
    - User `MEMORY.md`: 0/150 lines, 0/8192 bytes
    - Dream state: 6 sessions since last consolidation (last: never)
    - Backup: `<BACKUP_DIR>` (2 files)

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
    let store = seed_memory(
        &temp,
        MemoryScope::Project,
        "Build Flow",
        "Run hooks before commit",
    );
    fs::write(
        store.paths().project_config_file().unwrap(),
        indoc! {"
            [dream]
            min_sessions = 2
            min_interval_hours = 24
        "},
    )
    .unwrap();
    store
        .save_dream_state(&DreamState {
            sessions_since_last: 2,
            ..DreamState::default()
        })
        .unwrap();

    let held_lock = store.try_lock_consolidate().unwrap();
    let locked_responses = run_oneway(
        &temp,
        indoc! {r#"
            {"jsonrpc":"2.0","id":1,"method":"command/invoke","params":{"name":"dream","args":"status"}}
            {"jsonrpc":"2.0","id":2,"method":"command/invoke","params":{"name":"dream","args":"run"}}
        "#},
    );

    insta::assert_snapshot!(
        locked_responses[0].result.as_ref().unwrap()["content"].as_str().unwrap(),
        @"
    ## Dream Status

    - **Readiness**: not due
    - **Lock**: locked
    - **Memories**: 1 project, 0 user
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
        indoc! {r#"
            {"jsonrpc":"2.0","id":1,"method":"command/invoke","params":{"name":"dream","args":"status"}}
            {"jsonrpc":"2.0","id":2,"method":"initialize","params":{"protocol_version":1,"config":{"auto_dream_sessions":5}}}
            {"jsonrpc":"2.0","id":3,"method":"command/invoke","params":{"name":"dream","args":"status"}}
        "#},
    );

    insta::assert_snapshot!(
        unlocked_responses[0].result.as_ref().unwrap()["content"].as_str().unwrap(),
        @"
    ## Dream Status

    - **Readiness**: 2 sessions since last consolidation (threshold: 2)
    - **Lock**: unlocked
    - **Memories**: 1 project, 0 user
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
    - **Memories**: 1 project, 0 user
    - **Sessions since last**: 2 / 5
    - **Last consolidated**: never (total runs: 0)
    "
    );
}

#[test]
fn untrusted_tool_call_and_command_invoke_isolate_project_scope() {
    let temp = TempDir::new().unwrap();
    let store = seed_memory(
        &temp,
        MemoryScope::Project,
        "Project Secret",
        "Shared query keyword in project",
    );
    seed_memory(
        &temp,
        MemoryScope::User,
        "User Note",
        "Shared query keyword in user",
    );
    fs::write(
        store.paths().project_config_file().unwrap(),
        indoc! {"
            [advisories]
            index_max_lines = 1
            index_max_bytes = 10
            topic_max_bytes = 10
        "},
    )
    .unwrap();
    store
        .save_dream_state(&DreamState {
            sessions_since_last: 9,
            ..DreamState::default()
        })
        .unwrap();

    let input = indoc! {r#"
        {"jsonrpc":"2.0","id":1,"method":"tool/call","params":{"name":"memory_list","trusted":false}}
        {"jsonrpc":"2.0","id":2,"method":"tool/call","params":{"name":"memory_write","trusted":false,"arguments":{"scope":"user","name":"Blocked User Write","description":"Must be rejected in untrusted workspace"}}}
        {"jsonrpc":"2.0","id":3,"method":"tool/call","params":{"name":"memory_delete","trusted":false,"arguments":{"scope":"user","slug":"user-note"}}}
        {"jsonrpc":"2.0","id":4,"method":"command/invoke","params":{"name":"memory","args":"status","trusted":false}}
        {"jsonrpc":"2.0","id":5,"method":"command/invoke","params":{"name":"memory","args":"list","trusted":false}}
        {"jsonrpc":"2.0","id":6,"method":"command/invoke","params":{"name":"memory","args":"search keyword","trusted":false}}
        {"jsonrpc":"2.0","id":7,"method":"command/invoke","params":{"name":"dream","args":"status","trusted":false}}
        {"jsonrpc":"2.0","id":8,"method":"command/invoke","params":{"name":"dream","args":"run","trusted":false}}
    "#};

    let responses = run_oneway(&temp, input);

    let list_payload: Value = serde_json::from_str(
        responses[0].result.as_ref().unwrap()["content"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    let listed_slugs: Vec<&str> = list_payload
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["slug"].as_str().unwrap())
        .collect();
    assert_eq!(listed_slugs, vec!["user-note"]);
    assert_eq!(responses[1].result.as_ref().unwrap()["is_error"], true);
    assert_eq!(responses[2].result.as_ref().unwrap()["is_error"], true);
    assert!(
        store
            .paths()
            .memory_file(MemoryScope::User, "user-note")
            .unwrap()
            .exists()
    );

    assert_eq!(responses[3].result.as_ref().unwrap()["mode"], "markdown");
    let status_content = responses[3].result.as_ref().unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(status_content.contains("- **User**: 1 total"));
    assert!(!status_content.contains("**Project**"));
    assert!(!status_content.contains("**Dream**"));
    assert!(!status_content.contains("[advisory]"));
    assert!(!status_content.contains("Oversized"));

    assert_eq!(
        responses[4].result.as_ref().unwrap()["description"],
        "1 memory"
    );
    let list_content = responses[4].result.as_ref().unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(list_content.contains("user-note"));
    assert!(!list_content.contains("project-secret"));

    assert_eq!(
        responses[5].result.as_ref().unwrap()["description"],
        "1 search hit"
    );
    let search_content = responses[5].result.as_ref().unwrap()["content"]
        .as_str()
        .unwrap();
    assert!(search_content.contains("user-note"));
    assert!(!search_content.contains("project-secret"));
    assert!(!store.paths().cache_db.exists());
    assert!(store.paths().user_cache_db().exists());

    for response in &responses[6..=7] {
        let result = response.result.as_ref().unwrap();
        assert_eq!(result["mode"], "system");
        assert_eq!(
            result["content"],
            "Dream commands are unavailable in untrusted workspaces."
        );
    }
    assert!(!store.paths().backups_dir().unwrap().exists());
}

#[test]
fn untrusted_requests_succeed_without_touching_nonexistent_cwd() {
    let temp = TempDir::new().unwrap();
    let env = PathEnv {
        home: Some(temp.path().join("home")),
        xdg_data_home: Some(temp.path().join("data")),
        xdg_cache_home: Some(temp.path().join("cache")),
        xdg_config_home: Some(temp.path().join("config")),
        ..PathEnv::default()
    };
    let user_store = Store::from_paths(StorePaths::resolve_user_only(&env).unwrap());
    user_store
        .create(NewMemory {
            slug: Some("global-pref".to_owned()),
            name: "Global Preference".to_owned(),
            description: "Shared untrusted keyword".to_owned(),
            kind: MemoryKind::User,
            scope: MemoryScope::User,
            body: "User-scoped guidance.\n".to_owned(),
            tags: vec!["style".to_owned()],
        })
        .unwrap();

    let missing_cwd = Path::new("/nonexistent/untrusted/workspace");
    let input = indoc! {r#"
        {"jsonrpc":"2.0","id":1,"method":"prompt/sections","params":{"cwd":"/nonexistent/untrusted/workspace","trusted":false}}
        {"jsonrpc":"2.0","id":2,"method":"tool/call","params":{"name":"memory_list","cwd":"/nonexistent/untrusted/workspace","trusted":false}}
        {"jsonrpc":"2.0","id":3,"method":"tool/call","params":{"name":"memory_read","cwd":"/nonexistent/untrusted/workspace","trusted":false,"arguments":{"slug":"global-pref"}}}
        {"jsonrpc":"2.0","id":4,"method":"tool/call","params":{"name":"memory_search","cwd":"/nonexistent/untrusted/workspace","trusted":false,"arguments":{"query":"untrusted"}}}
        {"jsonrpc":"2.0","id":5,"method":"tool/call","params":{"name":"memory_write","cwd":"/nonexistent/untrusted/workspace","trusted":false,"arguments":{"scope":"user","name":"Temp User","description":"Blocked in untrusted workspace","body":"Must not be written.\n"}}}
        {"jsonrpc":"2.0","id":6,"method":"tool/call","params":{"name":"memory_delete","cwd":"/nonexistent/untrusted/workspace","trusted":false,"arguments":{"slug":"global-pref"}}}
        {"jsonrpc":"2.0","id":7,"method":"command/invoke","params":{"name":"memory","args":"status","context":{"cwd":"/nonexistent/untrusted/workspace"},"trusted":false}}
        {"jsonrpc":"2.0","id":8,"method":"command/invoke","params":{"name":"memory","args":"list","context":{"cwd":"/nonexistent/untrusted/workspace"},"trusted":false}}
        {"jsonrpc":"2.0","id":9,"method":"command/invoke","params":{"name":"memory","args":"search untrusted","context":{"cwd":"/nonexistent/untrusted/workspace"},"trusted":false}}
    "#};

    let mut out = Vec::new();
    serve(Cursor::new(input.as_bytes()), &mut out, missing_cwd, &env).unwrap();

    let responses: Vec<Response> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(responses.len(), 9);
    for (idx, response) in responses.iter().enumerate() {
        let request_id = idx + 1;
        let error = &response.error;
        assert!(
            error.is_none(),
            "request {request_id} failed with RPC error: {error:?}"
        );
    }

    let sections_content = responses[0].result.as_ref().unwrap()["sections"][0]["content"]
        .as_str()
        .unwrap();
    assert!(sections_content.contains("Global Preference"));
    for (idx, response) in responses[1..=3].iter().enumerate() {
        let request_id = idx + 2;
        let result = response.result.as_ref().unwrap();
        assert!(
            result.get("is_error").is_none(),
            "read-only tool request {request_id} returned runtime error: {result:?}"
        );
    }
    for (idx, response) in responses[4..=5].iter().enumerate() {
        let request_id = idx + 5;
        let result = response.result.as_ref().unwrap();
        let content = result["content"].as_str().unwrap();
        assert_eq!(result["is_error"], true, "request {request_id}");
        assert!(
            content.contains("untrusted"),
            "request {request_id} expected untrusted error, got: {content}"
        );
    }
    let global_pref = user_store
        .paths()
        .memory_file(MemoryScope::User, "global-pref")
        .unwrap();
    let temp_user = user_store
        .paths()
        .memory_file(MemoryScope::User, "temp-user")
        .unwrap();
    assert!(global_pref.exists());
    assert!(!temp_user.exists());
    assert!(!temp.path().join("data/agent-memory/untrusted").exists());
    for (idx, expected) in [
        (6, "- **User**: 1 total"),
        (7, "global-pref"),
        (8, "global-pref"),
    ] {
        let request_id = idx + 1;
        let content = responses[idx].result.as_ref().unwrap()["content"]
            .as_str()
            .unwrap();
        assert!(
            content.contains(expected),
            "expected `{expected}` in response {request_id}, got: {content}"
        );
    }
}

#[test]
fn hooks_emit_bare_hint_ids_return_camel_case_context_and_increment_dream_sessions() {
    let temp = TempDir::new().unwrap();
    let store = seed_memory(
        &temp,
        MemoryScope::Project,
        "Project Note",
        "Sample project memory",
    );
    store
        .save_dream_state(&DreamState {
            sessions_since_last: 1,
            ..DreamState::default()
        })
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
        "Memory consolidation is due (/dream run)."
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
    assert!(additional_context.contains("Memory consolidation is due"));
    assert!(additional_context.contains("spawn a background flagship-tier subagent"));
    assert!(additional_context.contains("memory-dream"));
    assert!(additional_context.contains("agent-memory dream --preflight"));

    host.send_json(&json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "hook/invoke",
        "params": { "event": "SessionEnd", "cwd": temp.path() }
    }));
    let end_hint = host.recv_json();
    assert_eq!(end_hint["method"], "host/emit_hint");
    assert_eq!(end_hint["params"]["id"], "dream-due");
    assert_eq!(
        end_hint["params"]["text"],
        "Memory consolidation is due (2 sessions since last consolidation (threshold: 1)). Use /dream run."
    );
    host.send_json(&json!({
        "jsonrpc": "2.0",
        "id": end_hint["id"],
        "result": {}
    }));

    let end_reply = host.recv_json();
    assert_eq!(end_reply["id"], 3);
    assert_eq!(end_reply["result"], json!({}));
    assert_eq!(store.load_dream_state().unwrap().sessions_since_last, 2);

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
fn untrusted_hook_invoke_short_circuits_without_hints_or_project_mutations() {
    let fresh_temp = TempDir::new().unwrap();
    let fresh_env = test_env(&fresh_temp);
    let fresh_paths = StorePaths::resolve(fresh_temp.path(), &fresh_env).unwrap();
    let fresh_input = indoc! {r#"
        {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol_version":1,"config":{"auto_dream_sessions":1}}}
        {"jsonrpc":"2.0","id":2,"method":"hook/invoke","params":{"event":"SessionStart","trusted":false}}
        {"jsonrpc":"2.0","id":3,"method":"hook/invoke","params":{"event":"SessionEnd","trusted":false}}
    "#};

    let fresh_responses = run_oneway(&fresh_temp, fresh_input);

    assert_eq!(fresh_responses.len(), 3);
    assert_eq!(fresh_responses[1].result, Some(json!({})));
    assert_eq!(fresh_responses[2].result, Some(json!({})));
    assert!(!fresh_paths.project_dir().unwrap().exists());

    let seeded_temp = TempDir::new().unwrap();
    let store = seed_memory(
        &seeded_temp,
        MemoryScope::Project,
        "Project Note",
        "Due dream state must stay untouched",
    );
    let initial_state = DreamState {
        sessions_since_last: 1,
        ..DreamState::default()
    };
    store.save_dream_state(&initial_state).unwrap();
    let seeded_input = indoc! {r#"
        {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol_version":1,"config":{"auto_dream_sessions":1}}}
        {"jsonrpc":"2.0","id":2,"method":"hook/invoke","params":{"event":"SessionStart","trusted":false}}
        {"jsonrpc":"2.0","id":3,"method":"hook/invoke","params":{"event":"SessionEnd","trusted":false}}
    "#};

    let seeded_responses = run_oneway(&seeded_temp, seeded_input);

    assert_eq!(seeded_responses.len(), 3);
    assert_eq!(seeded_responses[1].result, Some(json!({})));
    assert_eq!(seeded_responses[2].result, Some(json!({})));
    assert_eq!(store.load_dream_state().unwrap(), initial_state);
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
            tags: vec!["test".to_owned()],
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
