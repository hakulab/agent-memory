//! End-to-end integration tests for the `agent-memory` binary.

use std::fs;
use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};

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

    fn cmd_with_stdin(&self, args: &[&str], stdin_data: Option<&str>) -> Output {
        let mut command = Command::new(BIN);
        command
            .arg("--cwd")
            .arg(self.work_dir())
            .args(args)
            .env("HOME", self.temp.path().join("home"))
            .env("XDG_DATA_HOME", self.temp.path().join("data"))
            .env("XDG_CACHE_HOME", self.temp.path().join("xdg-cache"))
            .env("AGENT_MEMORY_DIR", self.project_store())
            .env("AGENT_MEMORY_CACHE_DIR", self.cache_dir());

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
    assert_eq!(updated["frontmatter"]["ttl"], "7d");

    let cleared =
        parse_json(&env.cmd(&["--json", "write", "--slug", "build-rules", "--clear-ttl"]));
    assert!(cleared["frontmatter"]["ttl"].is_null());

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
fn search_index_verify_gc_and_migrate_claude_end_to_end() {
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

    let claude_dir = env.temp.path().join("claude-mem");
    fs::create_dir_all(&claude_dir).unwrap();
    fs::write(claude_dir.join("MEMORY.md"), "# Index\n").unwrap();
    fs::write(
        claude_dir.join("feedback_style.md"),
        indoc! {"
            ---
            name: Feedback Style
            description: Keep diffs focused
            type: feedback
            ---

            Prefer small commits.
            "
        },
    )
    .unwrap();

    let migrated = parse_json(&env.cmd(&[
        "--json",
        "migrate-claude",
        "--from",
        claude_dir.to_str().unwrap(),
    ]));
    assert_eq!(migrated["imported"], 1);
    assert_eq!(migrated["skipped_index"], 1);
}

#[test]
fn human_output_renders_subcommands_cleanly() {
    let env = TestEnv::new();
    let claude_dir = env.temp.path().join("claude-human");
    fs::create_dir_all(&claude_dir).unwrap();
    fs::write(claude_dir.join("MEMORY.md"), "# Index\n").unwrap();
    fs::write(claude_dir.join("note.md"), "# Note\n\nBody.\n").unwrap();

    let resolve = env.cmd(&["resolve"]);
    assert!(resolve.status.success());
    assert!(String::from_utf8_lossy(&resolve.stdout).contains("project_key:"));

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
    assert!(String::from_utf8_lossy(&status.stdout).contains("dream_state:"));

    let gc = env.cmd(&["gc", "--prune", "--include-stale"]);
    assert!(gc.status.success());
    assert!(String::from_utf8_lossy(&gc.stdout).contains("deleted=1"));

    let migrate = env.cmd(&["migrate-claude", "--from", claude_dir.to_str().unwrap()]);
    assert!(migrate.status.success());
    assert!(String::from_utf8_lossy(&migrate.stdout).contains("imported=1"));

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
    assert!(String::from_utf8_lossy(&missing_err.stderr).starts_with("error:"));
}
