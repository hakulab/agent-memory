//! Unit tests for verification checks and drift reporting.

use std::os::unix::fs::symlink;

use super::*;
use crate::model::{MemoryKind, NewMemory, VerifySpec};
use crate::test_support::test_store;

#[test]
fn verify_store_marks_clean_refreshes_commit_and_skips_unchecked() {
    let (temp, store) = test_store();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let head = init_repo(&repo);

    let seeded = seed_memory(
        &store,
        "clean-entry",
        vec!["src/lib.rs"],
        vec!["stable_symbol"],
        None,
    );
    seed_memory(&store, "unchecked-entry", vec![], vec![], None);
    let now: Timestamp = "2026-04-01T12:00:00Z".parse().unwrap();

    let report = verify_store(
        &store,
        &VerifyOptions {
            repo_root: repo,
            scope: None,
            slug: None,
            apply: true,
            refresh_commit: true,
            now,
        },
    )
    .unwrap();

    assert_eq!(report.checked, 1);
    assert_eq!(report.clean, 1);
    assert_eq!(report.drifted, 0);
    assert_eq!(report.skipped, 1);

    let updated = store.get(MemoryScope::Project, "clean-entry").unwrap();
    assert_eq!(
        updated.frontmatter.updated_at,
        seeded.frontmatter.updated_at
    );
    assert_eq!(updated.frontmatter.verify.verified_at, Some(now));
    assert_eq!(
        updated.frontmatter.verify.commit.as_deref(),
        Some(head.as_str())
    );
}

#[test]
fn verify_detects_missing_path_commit_drift_and_missing_symbol() {
    let (temp, store) = test_store();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let first_commit = init_repo(&repo);

    seed_memory(
        &store,
        "drifted-entry",
        vec!["src/lib.rs", "src/missing.rs"],
        vec!["missing_symbol"],
        Some(&first_commit),
    );

    fs::write(repo.join("src/lib.rs"), "pub fn renamed_symbol() {}\n").unwrap();
    run_git(&repo, &["add", "src/lib.rs"]);
    run_git(&repo, &["commit", "-m", "rename symbol"]);

    let report = verify_store(
        &store,
        &VerifyOptions {
            repo_root: repo,
            scope: None,
            slug: Some("drifted-entry".to_owned()),
            apply: true,
            refresh_commit: false,
            now: Timestamp::now(),
        },
    )
    .unwrap();

    assert_eq!(report.drifted, 1);
    let reasons = &report.entries[0].reasons;
    assert!(
        reasons.iter().any(|r| {
            matches!(r, DriftReason::MissingPath { path } if path == "src/missing.rs")
        })
    );
    assert!(reasons.iter().any(|r| {
        matches!(
            r,
            DriftReason::CommitDrift {
                commits_behind: 1,
                ..
            }
        )
    }));
    assert!(reasons.iter().any(|r| {
        matches!(r, DriftReason::MissingSymbol { symbol } if symbol == "missing_symbol")
    }));

    let after = store.get(MemoryScope::Project, "drifted-entry").unwrap();
    assert_eq!(after.frontmatter.status, MemoryStatus::Stale);
}

#[test]
fn verify_searches_symbols_in_git_repo_including_leading_dash_patterns() {
    let (temp, store) = test_store();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let _head = init_repo(&repo);
    fs::write(repo.join("src/flags.txt"), "flag=--strict-mode\n").unwrap();
    run_git(&repo, &["add", "src/flags.txt"]);
    run_git(&repo, &["commit", "-m", "add flag"]);
    let head = run_git(&repo, &["rev-parse", "HEAD"]);

    let found_mem = seed_memory(&store, "git-found", vec![], vec!["stable_symbol"], None);
    let dash_mem = seed_memory(&store, "git-dash", vec![], vec!["--strict-mode"], None);
    let missing_mem = seed_memory(&store, "git-missing", vec![], vec!["--no-such-flag"], None);

    let found_entry = verify_memory(&found_mem, &repo, Some(&head), Timestamp::now());
    let dash_entry = verify_memory(&dash_mem, &repo, Some(&head), Timestamp::now());
    let missing_entry = verify_memory(&missing_mem, &repo, Some(&head), Timestamp::now());

    assert_eq!(found_entry.outcome, VerifyOutcome::Clean);
    assert_eq!(dash_entry.outcome, VerifyOutcome::Clean);
    assert_eq!(missing_entry.outcome, VerifyOutcome::Drifted);
    assert!(matches!(
        missing_entry.reasons.as_slice(),
        [DriftReason::MissingSymbol { symbol }] if symbol == "--no-such-flag"
    ));
}

#[test]
fn verify_blocks_traversal_symlink_escape_and_dash_commit() {
    let (temp, store) = test_store();
    let repo = temp.path().join("repo");
    fs::create_dir_all(&repo).unwrap();
    let head = init_repo(&repo);

    let outside = temp.path().join("outside.txt");
    fs::write(&outside, "secret\n").unwrap();
    symlink(&outside, repo.join("escape.txt")).unwrap();

    let mem = seed_memory(
        &store,
        "unsafe-entry",
        vec!["../outside.txt", "/etc/passwd", "escape.txt"],
        vec![],
        Some("--all"),
    );

    let entry = verify_memory(&mem, &repo, Some(&head), Timestamp::now());

    assert_eq!(entry.outcome, VerifyOutcome::Drifted);
    let invalid_paths = entry
        .reasons
        .iter()
        .filter(|r| matches!(r, DriftReason::InvalidPath { .. }))
        .count();
    assert_eq!(invalid_paths, 3);
    assert!(
        entry.reasons.iter().any(|r| {
            matches!(r, DriftReason::InvalidCommit { commit, .. } if commit == "--all")
        })
    );
}

#[test]
fn verify_searches_symbols_outside_git_repo() {
    let (temp, store) = test_store();
    let dir = temp.path().join("plain");
    fs::create_dir_all(dir.join("nested")).unwrap();
    fs::write(dir.join("nested/file.txt"), "contains target_token here\n").unwrap();

    let found_mem = seed_memory(&store, "found", vec![], vec!["target_token"], None);
    let missing_mem = seed_memory(&store, "missing", vec![], vec!["absent_token"], None);

    let found_entry = verify_memory(&found_mem, &dir, None, Timestamp::now());
    let missing_entry = verify_memory(&missing_mem, &dir, None, Timestamp::now());

    assert_eq!(found_entry.outcome, VerifyOutcome::Clean);
    assert_eq!(missing_entry.outcome, VerifyOutcome::Drifted);
    assert!(matches!(
        missing_entry.reasons.as_slice(),
        [DriftReason::MissingSymbol { symbol }] if symbol == "absent_token"
    ));
}

#[test]
fn verify_rejects_empty_and_whitespace_only_verify_symbols() {
    let (temp, store) = test_store();
    let dir = temp.path().join("plain");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("file.txt"), "contains spaces and target_token\n").unwrap();

    let mem = seed_memory(
        &store,
        "blank-symbols",
        vec!["file.txt"],
        vec!["", "   ", "target_token"],
        None,
    );

    let entry = verify_memory(&mem, &dir, None, Timestamp::now());

    assert_eq!(entry.outcome, VerifyOutcome::Drifted);
    assert_eq!(
        entry.reasons,
        vec![
            DriftReason::MissingSymbol {
                symbol: String::new(),
            },
            DriftReason::MissingSymbol {
                symbol: "   ".to_owned(),
            },
        ]
    );
}

#[test]
fn drift_reason_display_and_format_cover_all_variants() {
    let cases = [
        (
            DriftReason::InvalidPath {
                path: "../escape.rs".to_owned(),
                detail: "path escapes root".to_owned(),
            },
            "invalid path `../escape.rs`: path escapes root",
        ),
        (
            DriftReason::MissingPath {
                path: "src/missing.rs".to_owned(),
            },
            "missing path `src/missing.rs`",
        ),
        (
            DriftReason::InvalidCommit {
                commit: "-bad".to_owned(),
                detail: "commit must not start with `-`".to_owned(),
            },
            "invalid commit `-bad`: commit must not start with `-`",
        ),
        (
            DriftReason::CommitDrift {
                commit: "abc1234".to_owned(),
                head: "def5678".to_owned(),
                commits_behind: 3,
                paths: vec!["src/a.rs".to_owned(), "src/b.rs".to_owned()],
            },
            "commit `abc1234` is 3 commit(s) behind HEAD on src/a.rs, src/b.rs",
        ),
        (
            DriftReason::MissingSymbol {
                symbol: "run_preflight".to_owned(),
            },
            "missing symbol `run_preflight`",
        ),
    ];

    for (reason, expected) in cases {
        assert_eq!(reason.to_string(), expected);
        assert_eq!(format_drift_reason(&reason), expected);
    }
}

fn run_git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .expect("git command should spawn");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "git {args:?} failed: {stderr}");
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn init_repo(dir: &Path) -> String {
    run_git(dir, &["init", "-b", "main"]);
    run_git(dir, &["config", "user.name", "Test User"]);
    run_git(dir, &["config", "user.email", "test@example.com"]);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/lib.rs"), "pub fn stable_symbol() {}\n").unwrap();
    run_git(dir, &["add", "."]);
    run_git(dir, &["commit", "-m", "initial"]);
    run_git(dir, &["rev-parse", "HEAD"])
}

fn seed_memory(
    store: &Store,
    slug: &str,
    verify_paths: Vec<&str>,
    verify_symbols: Vec<&str>,
    verified_commit: Option<&str>,
) -> Memory {
    store
        .create(NewMemory {
            slug: Some(slug.to_owned()),
            name: format!("Memory {slug}"),
            description: "Verification test entry".to_owned(),
            kind: MemoryKind::Project,
            scope: MemoryScope::Project,
            body: "Details.\n".to_owned(),
            ttl: None,
            tags: Vec::new(),
            verify: VerifySpec {
                paths: verify_paths.into_iter().map(str::to_owned).collect(),
                symbols: verify_symbols.into_iter().map(str::to_owned).collect(),
                commit: verified_commit.map(str::to_owned),
                verified_at: None,
            },
        })
        .unwrap()
}
