//! End-to-end integration tests for the `agent-memory` binary.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};

use indoc::indoc;
use serde_json::Value;
use tempfile::TempDir;

const BIN: &str = env!("CARGO_BIN_EXE_agent-memory");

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

    fn cache_dir(&self) -> std::path::PathBuf {
        self.temp.path().join("cache")
    }

    fn cmd(&self, args: &[&str]) -> Output {
        self.cmd_with_stdin(args, None)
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

    fn spawn_piped(&self, args: &[&str]) -> Child {
        self.command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("binary should spawn")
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
}

fn parse_json(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "command failed (code {:?}): {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("stdout should be valid JSON")
}

fn run_git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git should spawn");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[test]
fn resolve_and_status_are_readonly_and_do_not_create_dirs_or_cache() {
    let env = TestEnv::new();

    let resolved = parse_json(&env.cmd(&["--json", "resolve"]));
    let status = parse_json(&env.cmd(&["--json", "status"]));
    let verify_dry = parse_json(&env.cmd(&["--json", "verify", "--dry-run"]));
    let gc_dry = parse_json(&env.cmd(&["--json", "gc", "--dry-run"]));

    assert!(resolved["project_key"]["raw"].is_string());
    assert_eq!(status["project"]["total"], 0);
    assert_eq!(status["user"]["total"], 0);
    assert_eq!(status["cache_db"]["exists"], false);
    assert_eq!(verify_dry["checked"], 0);
    assert_eq!(gc_dry["marked_expired"], 0);
    assert!(!env.project_store().exists());
    assert!(!env.cache_dir().exists());
}

#[test]
fn write_read_list_supersede_and_delete_lifecycle() {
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

    let updated = parse_json(&env.cmd(&[
        "--json",
        "write",
        "--slug",
        "build-rules",
        "--description",
        "Updated rule",
        "--ttl",
        "7d",
    ]));
    assert_eq!(updated["frontmatter"]["description"], "Updated rule");
    assert!(updated["frontmatter"]["expires_at"].is_string());

    let cleared =
        parse_json(&env.cmd(&["--json", "write", "--slug", "build-rules", "--clear-ttl"]));
    assert!(cleared["frontmatter"].get("expires_at").is_none());

    let raw_out = env.cmd(&["read", "build-rules", "--raw"]);
    assert!(raw_out.status.success());
    let raw_text = String::from_utf8(raw_out.stdout).unwrap();
    assert!(raw_text.starts_with("---\n"));
    assert!(!raw_text.contains("\nid:"));
    assert!(!raw_text.contains("\nscope:"));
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

    let superseded = parse_json(&env.cmd(&[
        "--json",
        "supersede",
        "build-rules",
        "--name",
        "Build Rules V2",
        "--description",
        "Replacement rule",
        "--body",
        "Use nix develop -c run-hooks.\n",
    ]));
    assert_eq!(
        superseded["superseded"]["frontmatter"]["status"],
        "superseded"
    );
    assert_eq!(superseded["replacement"]["slug"], "build-rules-v2");

    let deleted = parse_json(&env.cmd(&["--json", "delete", "build-rules-v2"]));
    assert_eq!(deleted["deleted"], true);
}

#[test]
fn search_index_verify_and_gc_end_to_end() {
    let env = TestEnv::new();
    let repo = env.work_dir();

    run_git(&repo, &["init", "-b", "main"]);
    run_git(&repo, &["config", "user.name", "Test User"]);
    run_git(&repo, &["config", "user.email", "test@example.com"]);
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(repo.join("src/app.rs"), "pub fn entry_point() {}\n").unwrap();
    run_git(&repo, &["add", "."]);
    run_git(&repo, &["commit", "-m", "initial"]);

    parse_json(&env.cmd(&[
        "--json",
        "write",
        "--name",
        "Entry Point",
        "--description",
        "Main entry point symbol",
        "--verify-path",
        "src/app.rs",
        "--verify-symbol",
        "entry_point",
        "--body",
        "Located in src/app.rs.\n",
    ]));

    let indexed = parse_json(&env.cmd(&["--json", "index", "--rebuild", "--memory-md"]));
    assert_eq!(indexed["sync"]["added"], 1);
    assert_eq!(indexed["memory_md_paths"].as_array().unwrap().len(), 2);

    let hits = parse_json(&env.cmd(&["--json", "search", "entry_point"]));
    assert_eq!(hits.as_array().unwrap().len(), 1);
    assert_eq!(hits[0]["slug"], "entry-point");

    let clean_verify = parse_json(&env.cmd(&["--json", "verify", "--refresh-commit"]));
    assert_eq!(clean_verify["clean"], 1);
    assert_eq!(clean_verify["drifted"], 0);

    fs::write(repo.join("src/app.rs"), "pub fn renamed_entry() {}\n").unwrap();
    let drifted = parse_json(&env.cmd(&["--json", "verify"]));
    assert_eq!(drifted["drifted"], 1);

    let gc_prune = parse_json(&env.cmd(&["--json", "gc", "--prune", "--include-stale"]));
    assert_eq!(gc_prune["deleted"], 1);
}

#[test]
fn human_output_renders_subcommands_cleanly() {
    let env = TestEnv::new();

    let resolve = env.cmd(&["resolve"]);
    assert!(resolve.status.success());
    let resolve_stdout = String::from_utf8_lossy(&resolve.stdout);
    assert!(resolve_stdout.contains("project_key:"));
    assert!(resolve_stdout.contains("(env_override)"));

    let empty_list = env.cmd(&["list"]);
    assert!(empty_list.status.success());
    assert!(String::from_utf8_lossy(&empty_list.stdout).contains("No memories found."));

    let write = env.cmd(&[
        "write",
        "--name",
        "Human Note",
        "--description",
        "Readable output",
        "--tag",
        "docs",
        "--verify-path",
        "missing.rs",
        "--body",
        "Hello human.\n",
    ]);
    assert!(write.status.success());
    assert!(String::from_utf8_lossy(&write.stdout).contains("wrote human-note"));

    let list = env.cmd(&["list"]);
    assert!(list.status.success());
    assert!(String::from_utf8_lossy(&list.stdout).contains("human-note"));

    let read = env.cmd(&["read", "human-note"]);
    assert!(read.status.success());
    assert!(String::from_utf8_lossy(&read.stdout).contains("Hello human."));

    let index = env.cmd(&["index", "--memory-md"]);
    assert!(index.status.success());
    assert!(String::from_utf8_lossy(&index.stdout).contains("index: added=1"));

    let search = env.cmd(&["search", "Hello"]);
    assert!(search.status.success());
    assert!(String::from_utf8_lossy(&search.stdout).contains("human-note"));

    let verify = env.cmd(&["verify"]);
    assert!(verify.status.success());
    assert!(String::from_utf8_lossy(&verify.stdout).contains("drifted=1"));

    let status = env.cmd(&["status"]);
    assert!(status.status.success());
    let status_stdout = String::from_utf8_lossy(&status.stdout);
    assert!(status_stdout.contains("dream_state:"));
    assert!(status_stdout.contains("last_consolidated_at=never"));

    let gc = env.cmd(&["gc", "--prune", "--include-stale"]);
    assert!(gc.status.success());
    assert!(String::from_utf8_lossy(&gc.stdout).contains("deleted=1"));

    let note = env.cmd(&[
        "write",
        "--name",
        "Note",
        "--description",
        "Original note",
        "--body",
        "Body.\n",
    ]);
    assert!(note.status.success());

    let supersede = env.cmd(&[
        "supersede",
        "note",
        "--name",
        "Note V2",
        "--description",
        "Replacement",
    ]);
    assert!(supersede.status.success());
    assert!(String::from_utf8_lossy(&supersede.stdout).contains("superseded note -> note-v2"));

    let delete = env.cmd(&["delete", "note-v2"]);
    assert!(delete.status.success());
    assert!(String::from_utf8_lossy(&delete.stdout).contains("deleted note-v2"));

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
fn gc_include_stale_requires_prune_or_older_than() {
    let env = TestEnv::new();

    let rejected = env.cmd(&["gc", "--include-stale"]);
    let with_older_than = env.cmd(&["gc", "--older-than", "30d", "--include-stale", "--dry-run"]);
    let with_prune = env.cmd(&["gc", "--prune", "--include-stale", "--dry-run"]);

    assert_eq!(rejected.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("--prune"));
    assert!(with_older_than.status.success());
    assert!(with_prune.status.success());
    assert!(!env.project_store().exists());
}

#[test]
fn serve_mcp_handles_stdio_session_end_to_end() {
    fn send_line(stdin: &mut impl Write, line: &str) {
        writeln!(stdin, "{line}").expect("stdin write should succeed");
        stdin.flush().expect("stdin flush should succeed");
    }

    fn request(stdin: &mut impl Write, stdout: &mut impl BufRead, line: &str) -> Value {
        send_line(stdin, line);
        let mut reply = String::new();
        let bytes = stdout
            .read_line(&mut reply)
            .expect("stdout read should succeed");
        assert!(bytes > 0, "unexpected EOF waiting for reply to: {line}");
        serde_json::from_str(reply.trim_end()).expect("reply should be valid JSON")
    }

    let env = TestEnv::new();
    let mut child = env.spawn_piped(&["serve", "--mcp"]);
    let mut stdin = child.stdin.take().expect("stdin should be piped");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout should be piped"));

    let init = request(
        &mut stdin,
        &mut stdout,
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test-client","version":"0.1.0"}}}"#,
    );
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");

    send_line(
        &mut stdin,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
    );

    let list_tools = request(
        &mut stdin,
        &mut stdout,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
    );
    assert_eq!(list_tools["id"], 2);
    assert_eq!(list_tools["result"]["tools"].as_array().unwrap().len(), 7);

    let write = request(
        &mut stdin,
        &mut stdout,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"memory_write","arguments":{"name":"Stdio Memory","description":"Stored through MCP","body":"Persisted over stdio.\n"}}}"#,
    );
    assert_eq!(write["id"], 3);
    assert_eq!(write["result"]["isError"], false);

    let search = request(
        &mut stdin,
        &mut stdout,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"memory_search","arguments":{"query":"Persisted"}}}"#,
    );
    assert_eq!(search["id"], 4);
    let hits_text = search["result"]["content"][0]["text"].as_str().unwrap();
    let hits: Value = serde_json::from_str(hits_text).unwrap();
    assert_eq!(hits.as_array().unwrap().len(), 1);
    assert_eq!(hits[0]["slug"], "stdio-memory");

    let ping = request(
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
    assert!(
        output.status.success(),
        "serve --mcp failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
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

    assert!(
        output.status.success(),
        "serve --ox-plugin failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let replies: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), 6);
    assert_eq!(replies[0]["result"]["name"], "agent-memory");
    assert_eq!(replies[0]["result"]["tools"].as_array().unwrap().len(), 7);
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
fn dream_preflight_runs_backup_verify_and_renders_graduation_targets() {
    let env = TestEnv::new();
    let repo = env.work_dir();

    fs::write(
        repo.join(".agent-memory.toml"),
        indoc! {r#"
            [dream]
            min_sessions = 2
            backup_keep = 3

            [[graduation.targets]]
            name = "docs"
            when = "Stable repository conventions."
            destination = "AGENTS.md"
            delivery = "pr"
        "#},
    )
    .unwrap();

    parse_json(&env.cmd(&[
        "--json",
        "write",
        "--name",
        "Missing Path Note",
        "--description",
        "Points at a missing file",
        "--verify-path",
        "src/absent.rs",
        "--body",
        "Check src/absent.rs.\n",
    ]));

    let dry = parse_json(&env.cmd(&["--json", "dream", "--preflight", "--dry-run"]));
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["lock_acquired"], false);
    assert!(dry.get("backup").is_none());
    assert_eq!(dry["verify"]["drifted"], 1);
    assert_eq!(dry["graduation_targets"][0]["name"], "docs");

    let applied = parse_json(&env.cmd(&["--json", "dream", "--preflight"]));
    assert_eq!(applied["dry_run"], false);
    assert_eq!(applied["lock_acquired"], true);
    assert!(applied["backup"]["files_copied"].as_u64().unwrap() >= 2);
    let applied_prompt = applied["prompt"].as_str().unwrap();
    assert!(applied_prompt.contains("- Backup: `"));
    assert!(applied_prompt.contains("Follow the `memory-dream` skill"));
    assert!(!applied_prompt.contains("## Self-Cleaning Objectives"));
    assert!(applied_prompt.contains("**docs**"));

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
    let repo = env.work_dir();
    fs::write(
        repo.join(".agent-memory.toml"),
        indoc! {"
            [dream]
            min_interval_hours = 0
            min_sessions = 2
        "},
    )
    .unwrap();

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
        status_json["project"]["oversized"][0]["slug"],
        "large-topic"
    );
    assert!(
        status_json["project"]["oversized"][0]["bytes"]
            .as_u64()
            .unwrap()
            > 8_192
    );

    let status_human = env.cmd(&["status"]);
    assert!(status_human.status.success());
    let status_text = String::from_utf8_lossy(&status_human.stdout);
    assert!(status_text.contains("oversized (>8KiB): large-topic ("));

    let preflight = parse_json(&env.cmd(&["--json", "dream", "--preflight", "--dry-run"]));
    assert_eq!(
        preflight["health"]["oversized_memories"][0]["slug"],
        "large-topic"
    );
    let prompt = preflight["prompt"].as_str().unwrap();
    assert!(prompt.contains("- Oversized topic files (> 8 KiB): 1"));
    assert!(prompt.contains("## Oversized Memories"));
    assert!(prompt.contains("`large-topic` (project,"));
}
