//! End-to-end integration tests for the `agent-memory` binary.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Output, Stdio};

use indoc::indoc;
use serde_json::Value;
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_agent-memory");

#[test]
fn resolve_and_status_are_readonly_and_do_not_create_dirs_or_cache() {
    let env = TestEnv::new();

    let resolved = parse_json(&env.cmd(&["--json", "resolve"]));
    let status = parse_json(&env.cmd(&["--json", "status"]));

    assert!(resolved["project_key"]["raw"].is_string());
    assert_eq!(status["project"]["total"], 0);
    assert_eq!(status["user"]["total"], 0);
    assert_eq!(status["cache_db"]["exists"], false);
    assert!(!env.project_store().exists());
    assert!(!env.cache_dir().exists());
}

#[test]
fn index_memory_md_and_dream_preflight_on_empty_project_create_no_dirs() {
    let env = TestEnv::new();

    let indexed = parse_json(&env.cmd(&["--json", "index", "--memory-md"]));
    let preflight = parse_json(&env.cmd(&["--json", "dream", "--preflight"]));

    assert_eq!(indexed["sync"]["added"], 0);
    assert!(indexed.get("memory_md_paths").is_none());
    assert_eq!(preflight["dry_run"], false);
    assert_eq!(preflight["lock_acquired"], false);
    assert!(preflight.get("backup").is_none());
    assert!(!env.project_store().exists());
    assert!(!env.temp.path().join("data").exists());
    assert!(!env.cache_dir().exists());
    assert!(!env.temp.path().join("xdg-cache").exists());
}

#[test]
fn index_on_empty_project_with_user_memories_avoids_project_dirs() {
    let env = TestEnv::new();

    parse_json(&env.cmd(&[
        "--json",
        "write",
        "--scope",
        "user",
        "--name",
        "Global Convention",
        "--description",
        "Applies across all repositories",
        "--body",
        "Prefer small, focused commits.\n",
    ]));

    let indexed = parse_json(&env.cmd(&["--json", "index"]));
    let resolved = parse_json(&env.cmd(&["--json", "resolve"]));
    let project_cache_dir = std::path::PathBuf::from(resolved["cache_db"].as_str().unwrap())
        .parent()
        .unwrap()
        .to_path_buf();

    assert_eq!(indexed["sync"]["added"], 1);
    assert!(!env.project_store().exists());
    assert!(!project_cache_dir.exists());
    assert!(
        env.cache_dir()
            .join("global")
            .join("index.sqlite")
            .is_file()
    );
}

#[test]
fn resolve_in_linked_worktree_ignores_inherited_git_env_vars() {
    let temp = TempDir::new().expect("tempdir should be created");
    let main_repo = temp.path().join("main-repo");
    let other_repo = temp.path().join("other-repo");
    fs::create_dir_all(&main_repo).unwrap();
    fs::create_dir_all(&other_repo).unwrap();

    init_git_repo(&main_repo, "git@example.com:Org/App.git");
    init_git_repo(&other_repo, "git@example.com:Other/Unrelated.git");

    let worktree = temp.path().join("linked-wt");
    run_git(
        &main_repo,
        &[
            "worktree",
            "add",
            "-b",
            "feat-env-isolation",
            worktree.to_str().unwrap(),
        ],
    );

    let run_resolve =
        |cwd: &std::path::Path, git_env: Option<(&std::path::Path, &std::path::Path)>| {
            let mut command = Command::new(BIN);
            command
                .arg("--cwd")
                .arg(cwd)
                .args(["--json", "resolve"])
                .env("HOME", temp.path().join("home"))
                .env("XDG_DATA_HOME", temp.path().join("data"))
                .env("XDG_CACHE_HOME", temp.path().join("xdg-cache"))
                .env("XDG_CONFIG_HOME", temp.path().join("config"))
                .env_remove("AGENT_MEMORY_DIR")
                .env_remove("AGENT_MEMORY_CACHE_DIR");
            if let Some((git_dir, work_tree)) = git_env {
                command
                    .env("GIT_DIR", git_dir)
                    .env("GIT_WORK_TREE", work_tree)
                    .env("GIT_COMMON_DIR", git_dir)
                    .env("GIT_INDEX_FILE", git_dir.join("index"));
            } else {
                command
                    .env_remove("GIT_DIR")
                    .env_remove("GIT_WORK_TREE")
                    .env_remove("GIT_COMMON_DIR")
                    .env_remove("GIT_INDEX_FILE");
            }
            parse_json(&command.output().expect("binary should run"))
        };

    let main_resolved = run_resolve(&main_repo, None);
    let other_git_dir = other_repo.join(".git");
    let invalid_root = temp.path().join("nonexistent-repo");
    let invalid_git_dir = invalid_root.join(".git");

    for (label, git_env) in [
        ("other-repo", (&other_git_dir, &other_repo)),
        ("invalid-path", (&invalid_git_dir, &invalid_root)),
    ] {
        let wt_resolved = run_resolve(&worktree, Some((git_env.0.as_path(), git_env.1.as_path())));

        assert_eq!(
            wt_resolved["project_key"], main_resolved["project_key"],
            "linked worktree key drifted under {label} GIT_* env"
        );
        assert_eq!(
            wt_resolved["project_key"]["source"], "git_origin",
            "unexpected key source under {label} GIT_* env"
        );
    }
}

#[test]
fn write_read_list_and_delete_lifecycle() {
    let env = TestEnv::new();

    let created = parse_json(&env.cmd_with_stdin(
        &[
            "--json",
            "write",
            "--name",
            "Build Rules",
            "--description",
            "Run hooks first",
            "--tag",
            "ci",
            "--body-file",
            "-",
        ],
        Some("Always run hooks before pushing.\n"),
    ));
    assert_eq!(created["slug"], "build-rules");
    assert_eq!(created["body"], "Always run hooks before pushing.\n");
    assert!(
        !env.temp
            .path()
            .join("data")
            .join("agent-memory")
            .join("global")
            .exists(),
        "writing a project memory should not eagerly create the user store directory"
    );

    let updated = parse_json(&env.cmd(&[
        "--json",
        "write",
        "--slug",
        "build-rules",
        "--description",
        "Updated rule",
    ]));
    assert_eq!(updated["frontmatter"]["description"], "Updated rule");

    let raw_out = env.cmd(&["read", "build-rules", "--raw"]);
    assert!(raw_out.status.success());
    let raw_text = String::from_utf8(raw_out.stdout).unwrap();
    assert!(raw_text.starts_with("---\n"));
    assert!(raw_text.contains("Always run hooks before pushing."));

    let conflict = env.cmd(&["--json", "read", "build-rules", "--raw"]);
    assert_eq!(conflict.status.code(), Some(2));

    parse_json(&env.cmd(&[
        "--json",
        "write",
        "--scope",
        "user",
        "--slug",
        "build-rules",
        "--name",
        "User Build Rules",
        "--description",
        "User copy",
    ]));
    let ambiguous = env.cmd(&["--json", "read", "build-rules"]);
    assert_eq!(ambiguous.status.code(), Some(1));
    let err_json: Value = serde_json::from_slice(&ambiguous.stderr).unwrap();
    assert!(
        err_json["error"]
            .as_str()
            .unwrap()
            .contains("exists in both project and user scopes")
    );

    let listed = parse_json(&env.cmd(&["--json", "list", "--scope", "project", "--tag", "ci"]));
    assert_eq!(listed.as_array().unwrap().len(), 1);

    let deleted = parse_json(&env.cmd(&["--json", "delete", "build-rules"]));
    assert_eq!(deleted["deleted"], true);
}

#[test]
fn write_accepts_leading_hyphen_body() {
    let env = TestEnv::new();
    let body = "- item 1\n- item 2\n";

    let created = parse_json(&env.cmd(&[
        "--json",
        "write",
        "--name",
        "Checklist",
        "--description",
        "Markdown bullet list body",
        "--body",
        body,
    ]));

    assert_eq!(created["slug"], "checklist");
    assert_eq!(created["body"], body);
}

#[test]
fn search_and_index_end_to_end() {
    let env = TestEnv::new();

    parse_json(&env.cmd(&[
        "--json",
        "write",
        "--name",
        "Entry Point",
        "--description",
        "Main entry point symbol",
        "--body",
        "Located in src/app.rs as entry_point.\n",
    ]));

    let indexed = parse_json(&env.cmd(&["--json", "index", "--rebuild", "--memory-md"]));
    assert_eq!(indexed["sync"]["added"], 1);
    assert_eq!(indexed["memory_md_paths"].as_array().unwrap().len(), 1);

    let hits = parse_json(&env.cmd(&["--json", "search", "entry_point"]));
    assert_eq!(hits.as_array().unwrap().len(), 1);
    assert_eq!(hits[0]["slug"], "entry-point");
}

#[test]
fn search_accepts_leading_hyphen_query_with_flags_in_either_order() {
    let env = TestEnv::new();

    parse_json(&env.cmd(&[
        "--json",
        "write",
        "--scope",
        "project",
        "--kind",
        "reference",
        "--tag",
        "cli",
        "--name",
        "Flag Search",
        "--description",
        "Supports leading hyphen flags",
        "--body",
        "Pass --no-config-search to skip config lookup.\n",
    ]));

    for args in [
        [
            "search",
            "--scope",
            "project",
            "--kind",
            "reference",
            "--tag",
            "cli",
            "--limit",
            "5",
            "--json",
            "--no-config-search",
        ],
        [
            "search",
            "--no-config-search",
            "--scope",
            "project",
            "--kind",
            "reference",
            "--tag",
            "cli",
            "--limit",
            "5",
            "--json",
        ],
    ] {
        let hits = parse_json(&env.cmd(&args));
        assert_eq!(hits.as_array().unwrap().len(), 1, "args: {args:?}");
        assert_eq!(hits[0]["slug"], "flag-search", "args: {args:?}");
    }
}

#[test]
fn human_output_renders_subcommands_cleanly() {
    let env = TestEnv::new();

    let resolve = env.cmd(&["resolve"]);
    assert!(resolve.status.success());
    let resolve_stdout = String::from_utf8_lossy(&resolve.stdout);
    assert!(resolve_stdout.contains("project_key:"));
    assert!(resolve_stdout.contains("(env_override)"));

    let write = env.cmd(&[
        "write",
        "--name",
        "Human Note",
        "--description",
        "Readable output",
        "--body",
        "Hello human.\n",
    ]);
    assert!(write.status.success());
    assert_eq!(
        String::from_utf8_lossy(&write.stdout),
        "wrote human-note (project)\n"
    );

    let read = env.cmd(&["read", "human-note"]);
    assert!(read.status.success());
    assert!(String::from_utf8_lossy(&read.stdout).contains("Hello human."));

    let status = env.cmd(&["status"]);
    assert!(status.status.success());
    let status_stdout = String::from_utf8_lossy(&status.stdout);
    assert!(status_stdout.contains("dream_state:"));
    assert!(status_stdout.contains("last_consolidated_at=never"));

    let missing_err = env.cmd(&["read", "does-not-exist"]);
    assert_eq!(missing_err.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&missing_err.stderr)
            .contains("memory not found in project or user scope: does-not-exist")
    );

    let scoped_missing = env.cmd(&["read", "does-not-exist", "--scope", "project"]);
    assert_eq!(scoped_missing.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&scoped_missing.stderr)
            .contains("memory not found in project scope: does-not-exist")
    );
}

#[test]
fn invalid_write_create_does_not_create_store_directories() {
    let env = TestEnv::new();

    let missing_name = env.cmd(&["write", "--slug", "no-name", "--description", "Desc"]);
    let missing_desc = env.cmd(&["write", "--name", "No Description"]);

    assert_eq!(missing_name.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&missing_name.stderr)
            .contains("--name is required when creating a new memory")
    );
    assert_eq!(missing_desc.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&missing_desc.stderr)
            .contains("--description is required when creating a new memory")
    );
    assert!(!env.project_store().exists());
    assert!(!env.temp.path().join("data").exists());
}

#[test]
fn delete_nonexistent_does_not_create_store_directories() {
    let env = TestEnv::new();

    let output = env.cmd(&["delete", "nonexistent"]);

    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("memory not found in project scope: nonexistent")
    );
    assert!(!env.project_store().exists());
    assert!(!env.temp.path().join("data").exists());
}

#[test]
fn serve_mcp_handles_stdio_session_end_to_end() {
    let env = TestEnv::new();
    let mut child = env.spawn_piped(&["serve", "--mcp"]);
    let mut stdin = child.stdin.take().expect("stdin should be piped");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout should be piped"));

    let init = mcp_request(
        &mut stdin,
        &mut stdout,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test-client","version":"0.1.0"}}}"#,
    );
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");

    send_mcp_line(
        &mut stdin,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    );

    let list_tools = mcp_request(
        &mut stdin,
        &mut stdout,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
    );
    assert_eq!(list_tools["id"], 2);
    let mcp_tools = list_tools["result"]["tools"].as_array().unwrap();
    let mcp_tool_names: Vec<&str> = mcp_tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        mcp_tool_names,
        vec![
            "memory_list",
            "memory_read",
            "memory_write",
            "memory_delete",
            "memory_search",
        ]
    );
    let mcp_read_only: Vec<Option<bool>> = mcp_tools
        .iter()
        .map(|tool| {
            tool.get("annotations")
                .and_then(|annotations| annotations.get("readOnlyHint"))
                .and_then(Value::as_bool)
        })
        .collect();
    assert_eq!(
        mcp_read_only,
        vec![Some(true), Some(true), None, None, Some(true)]
    );

    let write = mcp_request(
        &mut stdin,
        &mut stdout,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"memory_write","arguments":{"name":"Stdio Memory","description":"Stored through MCP","body":"Persisted over stdio.\n"}}}"#,
    );
    assert_eq!(write["id"], 3);
    assert_eq!(write["result"]["isError"], false);

    let search = mcp_request(
        &mut stdin,
        &mut stdout,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"memory_search","arguments":{"query":"Persisted"}}}"#,
    );
    assert_eq!(search["id"], 4);
    let hits_text = search["result"]["content"][0]["text"].as_str().unwrap();
    let hits: Value = serde_json::from_str(hits_text).unwrap();
    assert_eq!(hits.as_array().unwrap().len(), 1);
    assert_eq!(hits[0]["slug"], "stdio-memory");

    let ping = mcp_request(
        &mut stdin,
        &mut stdout,
        r#"{"jsonrpc":"2.0","id":5,"method":"ping"}"#,
    );
    assert_eq!(ping["id"], 5);
    assert_eq!(ping["result"], serde_json::json!({}));

    drop(stdin);
    let mut trailing = String::new();
    stdout
        .read_line(&mut trailing)
        .expect("stdout EOF check should succeed");
    assert!(
        trailing.is_empty(),
        "unexpected trailing stdout: {trailing:?}"
    );
    drop(stdout);

    let output = child
        .wait_with_output()
        .expect("binary should finish running");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "serve --mcp failed: {stderr}");
}

#[test]
fn serve_ox_plugin_handles_stdio_session_end_to_end() {
    let env = TestEnv::new();
    let session = indoc! {r#"
        {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol_version":1}}
        {"jsonrpc":"2.0","id":2,"method":"tool/call","params":{"name":"memory_write","arguments":{"name":"Plugin Note","description":"Created via ox-plugin","body":"Persisted through ox-plugin.\n"}}}
        {"jsonrpc":"2.0","id":3,"method":"prompt/sections","params":{"trusted":true}}
        {"jsonrpc":"2.0","id":4,"method":"command/invoke","params":{"name":"memory","args":"status"}}
        {"jsonrpc":"2.0","id":5,"method":"hook/invoke","params":{"event":"SessionEnd"}}
        {"jsonrpc":"2.0","id":6,"method":"shutdown"}
    "#};

    let output = env.cmd_with_stdin(&["serve", "--ox-plugin"], Some(session));

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "serve --ox-plugin failed: {stderr}"
    );
    let replies: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), 6);
    assert_eq!(replies[0]["result"]["name"], "agent-memory");
    let ox_tools = replies[0]["result"]["tools"].as_array().unwrap();
    let ox_tool_names: Vec<&str> = ox_tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        ox_tool_names,
        vec![
            "memory_list",
            "memory_read",
            "memory_write",
            "memory_delete",
            "memory_search",
        ]
    );
    let ox_read_only: Vec<Option<bool>> = ox_tools
        .iter()
        .map(|tool| tool.get("read_only").and_then(Value::as_bool))
        .collect();
    assert_eq!(
        ox_read_only,
        vec![Some(true), Some(true), None, None, Some(true)]
    );
    assert!(replies[1]["result"].get("is_error").is_none());
    assert!(
        replies[2]["result"]["sections"][0]["content"]
            .as_str()
            .unwrap()
            .contains("Plugin Note")
    );
    assert_eq!(replies[3]["result"]["mode"], "markdown");
    assert_eq!(replies[4]["result"], serde_json::json!({}));
    assert_eq!(replies[5]["result"], serde_json::json!({}));
}

#[test]
fn serve_ox_plugin_starts_with_nonexistent_cwd_and_serves_untrusted_requests() {
    let env = TestEnv::new();
    let session = indoc! {r#"
        {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol_version":1}}
        {"jsonrpc":"2.0","id":2,"method":"prompt/sections","params":{"trusted":false}}
        {"jsonrpc":"2.0","id":3,"method":"command/invoke","params":{"name":"memory","args":"status","trusted":false}}
        {"jsonrpc":"2.0","id":4,"method":"shutdown"}
    "#};

    let mut command = Command::new(BIN);
    command
        .arg("--cwd")
        .arg("/nonexistent/untrusted/workspace")
        .args(["serve", "--ox-plugin"])
        .env("HOME", env.temp.path().join("home"))
        .env("XDG_DATA_HOME", env.temp.path().join("data"))
        .env("XDG_CACHE_HOME", env.temp.path().join("xdg-cache"))
        .env("XDG_CONFIG_HOME", env.temp.path().join("config"))
        .env_remove("AGENT_MEMORY_DIR")
        .env_remove("AGENT_MEMORY_CACHE_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = command.spawn().expect("binary should spawn");
    child
        .stdin
        .as_mut()
        .expect("stdin should be piped")
        .write_all(session.as_bytes())
        .expect("stdin write should succeed");
    let output = child
        .wait_with_output()
        .expect("binary should finish running");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "serve --ox-plugin failed with nonexistent cwd: {stderr}"
    );
    let replies: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), 4);
    assert_eq!(replies[1]["result"], serde_json::json!({ "sections": [] }));
    assert_eq!(replies[2]["result"]["mode"], "markdown");
    assert_eq!(replies[3]["result"], serde_json::json!({}));
}

#[test]
fn dream_preflight_runs_backup_and_renders_graduation_targets() {
    let env = TestEnv::new();

    env.write_project_config(indoc! {r#"
        [dream]
        min_sessions = 2
        backup_keep = 3

        [[graduation.targets]]
        name = "docs"
        when = "Stable repository conventions."
        destination = "AGENTS.md"
        delivery = "pr"
    "#});

    parse_json(&env.cmd(&[
        "--json",
        "write",
        "--name",
        "Build Convention",
        "--description",
        "Run hooks before pushing",
        "--body",
        "Run `nix develop -c run-hooks` before pushing.\n",
    ]));

    let dry = parse_json(&env.cmd(&["--json", "dream", "--preflight", "--dry-run"]));
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["lock_acquired"], false);
    assert!(dry.get("backup").is_none());
    let target_names: Vec<&str> = dry["graduation_targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|target| target["name"].as_str().unwrap())
        .collect();
    assert_eq!(target_names, vec!["repo", "global", "docs"]);

    let applied = parse_json(&env.cmd(&["--json", "dream", "--preflight"]));
    assert_eq!(applied["dry_run"], false);
    assert_eq!(applied["lock_acquired"], true);
    assert!(applied["backup"]["files_copied"].as_u64().unwrap() >= 2);
    let backup_dir = applied["backup"]["backup_dir"].as_str().unwrap();
    let normalized_prompt = applied["prompt"]
        .as_str()
        .unwrap()
        .replace(backup_dir, "<BACKUP_DIR>");
    insta::assert_snapshot!(normalized_prompt, @"
    # Memory Consolidation (Dream)

    ## Store Health

    - Project memories: 1 total
    - User memories: 0 total
    - Project `MEMORY.md`: 3/150 lines, 109/8192 bytes
    - User `MEMORY.md`: 0/150 lines, 0/8192 bytes
    - Dream state: 0 sessions since last consolidation (last: never)
    - Backup: `<BACKUP_DIR>` (2 files)

    ## Graduation Targets

    - **repo** (destination: `AGENTS.md or project documentation in the current repository`, delivery: `proposal`): Project-specific conventions, build workflows, or architectural decisions that apply to every contributor in this repository.
    - **global** (destination: `User-level agent instructions or shared configuration`, delivery: `proposal`): Cross-project habits, tool preferences, or workflow rules that apply across multiple repositories.
    - **docs** (destination: `AGENTS.md`, delivery: `pr`): Stable repository conventions.

    Follow the `memory-dream` skill to consolidate these findings and complete the pass.
    ");

    let human = env.cmd(&["dream", "--preflight", "--dry-run"]);
    assert!(human.status.success());
    let stdout = String::from_utf8_lossy(&human.stdout);
    assert!(stdout.contains("dream-preflight:"));
    assert!(stdout.contains("# Memory Consolidation (Dream)"));

    let completed = parse_json(&env.cmd(&["--json", "dream", "--complete"]));
    assert_eq!(completed["consolidated_count"], 1);
    assert_eq!(completed["sessions_since_last"], 0);
    assert!(completed["last_consolidated_at"].is_string());
}

#[test]
fn hook_evaluates_auto_dream_gates_and_formats_harness_output() {
    let env = TestEnv::new();
    env.write_project_config(indoc! {"
        [dream]
        min_interval_hours = 0
        min_sessions = 2
    "});
    parse_json(&env.cmd(&[
        "--json",
        "write",
        "--scope",
        "project",
        "--name",
        "Build Rule",
        "--description",
        "Seed project memory state",
        "--body",
        "Run hooks.\n",
    ]));

    let first = parse_json(&env.cmd_with_stdin(
        &["--json", "hook", "claude"],
        Some(r#"{"hook_event_name":"SessionEnd"}"#),
    ));
    assert_eq!(first["gates"]["sessions_since_last"], 1);
    assert_eq!(first["gates"]["should_dream"], false);
    assert!(first.get("nudge").is_none());

    let stop = parse_json(&env.cmd(&["--json", "hook", "codex", "--event", "stop"]));
    assert_eq!(stop["gates"]["sessions_since_last"], 1);
    assert_eq!(stop["gates"]["should_dream"], false);

    let second = env.cmd_with_stdin(
        &["hook", "claude"],
        Some(r#"{"hook_event_name":"SessionEnd"}"#),
    );
    assert!(second.status.success());
    let claude_msg: Value = serde_json::from_slice(&second.stdout).unwrap();
    assert!(
        claude_msg["systemMessage"]
            .as_str()
            .unwrap()
            .contains("agent-memory dream --preflight")
    );

    let start = env.cmd(&["hook", "generic", "--event", "session-start"]);
    assert!(start.status.success());
    let plain = String::from_utf8_lossy(&start.stdout);
    assert!(plain.contains("agent-memory dream --preflight"));
}

#[test]
fn hook_session_start_injects_memory_index_and_session_end_omits_it() {
    let env = TestEnv::new();
    env.write_project_config(indoc! {"
        [dream]
        min_interval_hours = 0
        min_sessions = 1
    "});

    let empty_claude = env.cmd(&["hook", "claude", "--event", "session-start"]);
    assert!(empty_claude.status.success());
    assert_eq!(String::from_utf8_lossy(&empty_claude.stdout), "");

    parse_json(&env.cmd(&[
        "--json",
        "write",
        "--scope",
        "project",
        "--name",
        "Build Rule",
        "--description",
        "Run hooks first",
        "--body",
        "Run hooks.\n",
    ]));
    parse_json(&env.cmd(&[
        "--json",
        "write",
        "--scope",
        "user",
        "--name",
        "Style Pref",
        "--description",
        "Prefer small diffs",
        "--body",
        "Keep diffs concise.\n",
    ]));

    let claude_start = parse_json(&env.cmd(&["hook", "claude", "--event", "session-start"]));
    assert_eq!(
        claude_start["hookSpecificOutput"]["hookEventName"],
        "SessionStart"
    );
    let claude_ctx = claude_start["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(claude_ctx.contains("## Project Memory"));
    assert!(claude_ctx.contains("Build Rule"));
    assert!(claude_ctx.contains("## User Memory"));
    assert!(claude_ctx.contains("Style Pref"));
    assert!(!claude_ctx.contains("agent-memory dream --preflight"));

    let agy_start = parse_json(&env.cmd(&["hook", "agy", "--event", "session-start"]));
    let agy_msg = agy_start["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .unwrap();
    assert!(agy_msg.contains("Build Rule"));
    assert!(agy_msg.contains("Style Pref"));

    let omp_start = parse_json(&env.cmd(&["hook", "omp", "--event", "session-start"]));
    assert!(
        omp_start["context"]
            .as_str()
            .unwrap()
            .contains("Build Rule")
    );
    assert!(omp_start.get("notice").is_none());

    let ox_start = parse_json(&env.cmd(&["hook", "ox", "--event", "session-start"]));
    let ox_msg = ox_start["systemMessage"].as_str().unwrap();
    assert!(ox_msg.contains("Build Rule"));
    assert!(ox_msg.contains("Style Pref"));
    assert!(!ox_msg.contains("agent-memory dream --preflight"));

    let session_end = parse_json(&env.cmd(&["hook", "claude", "--event", "session-end"]));
    let end_msg = session_end["systemMessage"].as_str().unwrap();
    assert!(end_msg.contains("agent-memory dream --preflight"));
    assert!(!end_msg.contains("## Project Memory"));
    assert!(!end_msg.contains("Build Rule"));

    let codex_with_nudge = parse_json(&env.cmd(&["hook", "codex", "--event", "session-start"]));
    let codex_ctx = codex_with_nudge["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(codex_ctx.contains("Build Rule"));
    assert!(codex_ctx.contains("Style Pref"));
    assert!(codex_ctx.contains("agent-memory dream --preflight"));

    let omp_with_nudge = parse_json(&env.cmd(&["hook", "omp", "--event", "session-start"]));
    assert!(
        omp_with_nudge["context"]
            .as_str()
            .unwrap()
            .contains("Build Rule")
    );
    assert!(
        omp_with_nudge["notice"]
            .as_str()
            .unwrap()
            .contains("agent-memory dream --preflight")
    );

    let ox_with_nudge = parse_json(&env.cmd(&["hook", "ox", "--event", "session-start"]));
    let ox_nudge_msg = ox_with_nudge["systemMessage"].as_str().unwrap();
    assert!(ox_nudge_msg.contains("Build Rule"));
    assert!(ox_nudge_msg.contains("Style Pref"));
    assert!(ox_nudge_msg.contains("agent-memory dream --preflight"));
}

#[test]
fn hook_resolves_workspace_cwd_and_camel_case_event_from_stdin() {
    let temp = TempDir::new().expect("tempdir should be created");
    let plugin_dir = temp.path().join("plugin-root");
    let project_dir = temp.path().join("workspace-project");
    fs::create_dir_all(&plugin_dir).unwrap();
    fs::create_dir_all(&project_dir).unwrap();

    let run_in = |current_dir: &std::path::Path, args: &[&str], stdin_data: Option<&str>| {
        let mut command = Command::new(BIN);
        command
            .current_dir(current_dir)
            .args(args)
            .env("HOME", temp.path().join("home"))
            .env("XDG_DATA_HOME", temp.path().join("data"))
            .env("XDG_CACHE_HOME", temp.path().join("xdg-cache"))
            .env("XDG_CONFIG_HOME", temp.path().join("config"))
            .env_remove("AGENT_MEMORY_DIR")
            .env_remove("AGENT_MEMORY_CACHE_DIR")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if stdin_data.is_some() {
            command.stdin(Stdio::piped());
        }

        let mut child = command.spawn().expect("binary should spawn");
        if let Some(input) = stdin_data {
            child
                .stdin
                .as_mut()
                .expect("stdin should be piped")
                .write_all(input.as_bytes())
                .expect("stdin write should succeed");
        }
        child
            .wait_with_output()
            .expect("binary should finish running")
    };

    parse_json(&run_in(
        &project_dir,
        &[
            "--json",
            "write",
            "--scope",
            "project",
            "--name",
            "Workspace Rule",
            "--description",
            "Resolved via stdin cwd",
            "--body",
            "Loaded from target workspace.\n",
        ],
        None,
    ));

    let stdin_payload = serde_json::json!({
        "hookEventName": "SessionStart",
        "cwd": project_dir,
    })
    .to_string();

    let with_flag = parse_json(&run_in(
        &plugin_dir,
        &["hook", "agy", "--event", "session-start"],
        Some(&stdin_payload),
    ));
    let msg_with_flag = with_flag["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .unwrap();
    assert!(msg_with_flag.contains("Workspace Rule"));

    let without_flag = parse_json(&run_in(&plugin_dir, &["hook", "agy"], Some(&stdin_payload)));
    let msg_without_flag = without_flag["injectSteps"][0]["systemMessage"]["systemMessage"]
        .as_str()
        .unwrap();
    assert!(msg_without_flag.contains("Workspace Rule"));
}

#[test]
fn oversized_topic_file_writes_cleanly_and_surfaces_advisories() {
    let env = TestEnv::new();
    let large_body = "x".repeat(9_000);

    let created = parse_json(&env.cmd_with_stdin(
        &[
            "--json",
            "write",
            "--name",
            "Large Topic",
            "--description",
            "Exceeds 8 KiB soft limit",
            "--body-file",
            "-",
        ],
        Some(&large_body),
    ));
    assert_eq!(created["slug"], "large-topic");

    let status_json = parse_json(&env.cmd(&["--json", "status"]));
    assert_eq!(
        status_json["project"]["oversized_memories"][0]["slug"],
        "large-topic"
    );
    assert!(
        status_json["project"]["oversized_memories"][0]["bytes"]
            .as_u64()
            .unwrap()
            > 8_192
    );

    let status_human = env.cmd(&["status"]);
    assert!(status_human.status.success());
    let status_text = String::from_utf8_lossy(&status_human.stdout);
    assert!(status_text.contains("oversized (> 8 KiB): large-topic ("));

    let preflight = parse_json(&env.cmd(&["--json", "dream", "--preflight", "--dry-run"]));
    assert_eq!(
        preflight["health"]["project"]["oversized_memories"][0]["slug"],
        "large-topic"
    );
    let prompt = preflight["prompt"].as_str().unwrap();
    assert!(prompt.contains("- Oversized topic files (> 8 KiB): 1"));
    assert!(prompt.contains("## Oversized Memories"));
    assert!(prompt.contains("`large-topic` (project,"));
}

#[test]
fn status_reflects_custom_advisories_and_zero_opt_out_from_project_config() {
    let env = TestEnv::new();

    parse_json(&env.cmd(&[
        "--json",
        "write",
        "--name",
        "Compact Note",
        "--description",
        "Triggers custom advisory thresholds",
        "--body",
        "Small body text.\n",
    ]));

    env.write_project_config(indoc! {"
        [advisories]
        index_max_lines = 2
        index_max_bytes = 50
        topic_max_bytes = 100
    "});

    let tight_json = parse_json(&env.cmd(&["--json", "status"]));
    assert_eq!(tight_json["project"]["memory_md"]["over_advisory"], true);
    assert_eq!(tight_json["project"]["memory_md"]["advisory_lines"], 2);
    assert_eq!(
        tight_json["project"]["oversized_memories"][0]["slug"],
        "compact-note"
    );

    let tight_human = env.cmd(&["status"]);
    assert!(tight_human.status.success());
    let tight_text = String::from_utf8_lossy(&tight_human.stdout);
    assert!(tight_text.contains("lines=3/2"));
    assert!(tight_text.contains("[advisory]"));
    assert!(tight_text.contains("oversized (> 100 bytes): compact-note ("));

    env.write_project_config(indoc! {"
        [advisories]
        index_max_lines = 0
        index_max_bytes = 0
        topic_max_bytes = 0
    "});

    let disabled_json = parse_json(&env.cmd(&["--json", "status"]));
    assert_eq!(
        disabled_json["project"]["memory_md"]["over_advisory"],
        false
    );
    assert!(disabled_json["project"].get("oversized_memories").is_none());
}

struct TestEnv {
    temp: TempDir,
}

impl TestEnv {
    fn new() -> Self {
        let temp = TempDir::new().expect("tempdir should be created");
        fs::create_dir_all(temp.path().join("work")).expect("work dir should be created");
        Self { temp }
    }

    fn work_dir(&self) -> std::path::PathBuf {
        self.temp.path().join("work")
    }

    fn project_store(&self) -> std::path::PathBuf {
        self.temp.path().join("project-store")
    }

    fn write_project_config(&self, content: &str) {
        let path = self.project_store().join("config.toml");
        fs::create_dir_all(path.parent().expect("config file should have parent"))
            .expect("project store dir should be created");
        fs::write(path, content).expect("project config should be written");
    }

    fn cache_dir(&self) -> std::path::PathBuf {
        self.temp.path().join("cache")
    }

    fn cmd(&self, args: &[&str]) -> Output {
        self.cmd_with_stdin(args, None)
    }

    fn cmd_with_stdin(&self, args: &[&str], stdin_data: Option<&str>) -> Output {
        let mut command = self.command(args);

        if stdin_data.is_some() {
            command.stdin(Stdio::piped());
        }
        command.stdout(Stdio::piped()).stderr(Stdio::piped());

        let mut child = command.spawn().expect("binary should spawn");
        if let Some(input) = stdin_data {
            child
                .stdin
                .as_mut()
                .expect("stdin should be piped")
                .write_all(input.as_bytes())
                .expect("stdin write should succeed");
        }

        child
            .wait_with_output()
            .expect("binary should finish running")
    }

    fn spawn_piped(&self, args: &[&str]) -> Child {
        self.command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("binary should spawn")
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(BIN);
        command
            .arg("--cwd")
            .arg(self.work_dir())
            .args(args)
            .env("HOME", self.temp.path().join("home"))
            .env("XDG_DATA_HOME", self.temp.path().join("data"))
            .env("XDG_CACHE_HOME", self.temp.path().join("xdg-cache"))
            .env("XDG_CONFIG_HOME", self.temp.path().join("config"))
            .env("AGENT_MEMORY_DIR", self.project_store())
            .env("AGENT_MEMORY_CACHE_DIR", self.cache_dir());
        command
    }
}

fn parse_json(output: &Output) -> Value {
    let code = output.status.code();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "command failed (code {code:?}): {stderr}"
    );
    serde_json::from_slice(&output.stdout).expect("stdout should be valid JSON")
}

fn mcp_request(stdin: &mut impl Write, stdout: &mut impl BufRead, line: &str) -> Value {
    send_mcp_line(stdin, line);
    let mut reply = String::new();
    let bytes = stdout
        .read_line(&mut reply)
        .expect("stdout read should succeed");
    assert!(bytes > 0, "unexpected EOF waiting for reply to: {line}");
    serde_json::from_str(reply.trim_end()).expect("reply should be valid JSON")
}

fn send_mcp_line(stdin: &mut impl Write, line: &str) {
    writeln!(stdin, "{line}").expect("stdin write should succeed");
    stdin.flush().expect("stdin flush should succeed");
}

fn run_git(dir: &std::path::Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_INDEX_FILE")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git command should spawn");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "git {args:?} failed: {stderr}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn init_git_repo(dir: &std::path::Path, origin_url: &str) {
    run_git(dir, &["init", "-b", "main"]);
    run_git(dir, &["config", "user.name", "Test User"]);
    run_git(dir, &["config", "user.email", "test@example.com"]);
    fs::write(dir.join("README.md"), "hello\n").expect("README.md should be written");
    run_git(dir, &["add", "README.md"]);
    run_git(dir, &["commit", "-m", "init"]);
    run_git(dir, &["remote", "add", "origin", origin_url]);
}
