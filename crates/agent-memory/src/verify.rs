//! Deterministic verification of memory paths, commits, and symbols.

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use jiff::Timestamp;
use serde::Serialize;

use crate::error::Result;
use crate::fs_util::git_stdout;
use crate::model::{Memory, MemoryScope, MemoryStatus};
use crate::store::Store;

const MAX_SCAN_FILE_BYTES: u64 = 4 * 1024 * 1024;
const WALK_SKIP_DIRS: &[&str] = &[".git", "target", "node_modules"];

/// Options controlling deterministic verification over a memory store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyOptions {
    pub repo_root: PathBuf,
    pub scope: Option<MemoryScope>,
    pub slug: Option<String>,
    pub apply: bool,
    pub refresh_commit: bool,
    pub now: Timestamp,
}

/// Result status for verifying a single memory entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyOutcome {
    Clean,
    Drifted,
    Skipped,
}

/// Specific drift finding detected while verifying a memory entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DriftReason {
    InvalidPath {
        path: String,
        detail: String,
    },
    MissingPath {
        path: String,
    },
    InvalidCommit {
        commit: String,
        detail: String,
    },
    CommitDrift {
        commit: String,
        head: String,
        commits_behind: u64,
        paths: Vec<String>,
    },
    MissingSymbol {
        symbol: String,
    },
}

impl fmt::Display for DriftReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPath { path, detail } => write!(f, "invalid path `{path}`: {detail}"),
            Self::MissingPath { path } => write!(f, "missing path `{path}`"),
            Self::InvalidCommit { commit, detail } => {
                write!(f, "invalid commit `{commit}`: {detail}")
            }
            Self::CommitDrift {
                commit,
                commits_behind,
                paths,
                ..
            } => {
                let joined_paths = paths.join(", ");
                write!(
                    f,
                    "commit `{commit}` is {commits_behind} commit(s) behind HEAD on {joined_paths}"
                )
            }
            Self::MissingSymbol { symbol } => write!(f, "missing symbol `{symbol}`"),
        }
    }
}

/// Verification outcome for a single memory entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct VerifyEntry {
    pub slug: String,
    pub scope: MemoryScope,
    pub outcome: VerifyOutcome,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<DriftReason>,
}

/// Aggregate report returned by [`verify_store`].
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct VerifyReport {
    pub checked: usize,
    pub clean: usize,
    pub drifted: usize,
    pub skipped: usize,
    pub applied: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_commit: Option<String>,
    pub entries: Vec<VerifyEntry>,
}

/// Verifies selected memories against `options.repo_root`, optionally marking drifted entries stale
/// and updating verification timestamps on clean entries.
pub fn verify_store(store: &Store, options: &VerifyOptions) -> Result<VerifyReport> {
    let targets = load_verify_targets(store, options.scope, options.slug.as_deref())?;
    let head_commit = git_head_commit(&options.repo_root);

    let mut report = VerifyReport {
        applied: options.apply,
        head_commit: head_commit.clone(),
        ..VerifyReport::default()
    };
    let mut dirty_scopes = HashSet::new();

    for memory in &targets {
        let entry = verify_memory(
            memory,
            &options.repo_root,
            head_commit.as_deref(),
            options.now,
        );

        match entry.outcome {
            VerifyOutcome::Clean => {
                report.checked += 1;
                report.clean += 1;
                if options.apply {
                    let should_refresh = options.refresh_commit
                        && head_commit.is_some()
                        && (memory.frontmatter.verify.commit.is_some()
                            || !memory.frontmatter.verify.paths.is_empty());
                    store.record_verification(
                        memory.scope,
                        &memory.slug,
                        options.now,
                        if should_refresh {
                            head_commit.clone()
                        } else {
                            None
                        },
                    )?;
                }
            }
            VerifyOutcome::Drifted => {
                report.checked += 1;
                report.drifted += 1;
                if options.apply {
                    store.invalidate_at_without_rebuild(
                        memory.scope,
                        &memory.slug,
                        MemoryStatus::Stale,
                        options.now,
                    )?;
                    dirty_scopes.insert(memory.scope);
                }
            }
            VerifyOutcome::Skipped => {
                report.skipped += 1;
            }
        }

        report.entries.push(entry);
    }

    for scope in dirty_scopes {
        store.rebuild_memory_md(scope)?;
    }

    Ok(report)
}

/// Verifies a single memory entry against `repo_root` without mutating disk.
pub fn verify_memory(
    memory: &Memory,
    repo_root: &Path,
    head_commit: Option<&str>,
    now: Timestamp,
) -> VerifyEntry {
    let verify = &memory.frontmatter.verify;

    if memory.effective_status(now) != MemoryStatus::Active || !verify.has_checks() {
        return VerifyEntry {
            slug: memory.slug.clone(),
            scope: memory.scope,
            outcome: VerifyOutcome::Skipped,
            reasons: Vec::new(),
        };
    }

    let mut reasons = Vec::new();
    let canonical_root = match fs::canonicalize(repo_root) {
        Ok(root) => root,
        Err(err) => {
            reasons.push(DriftReason::InvalidPath {
                path: repo_root.display().to_string(),
                detail: format!("failed to canonicalize repo root: {err}"),
            });
            return VerifyEntry {
                slug: memory.slug.clone(),
                scope: memory.scope,
                outcome: VerifyOutcome::Drifted,
                reasons,
            };
        }
    };

    let valid_paths = verify_paths(&canonical_root, &verify.paths, &mut reasons);

    if let Some(commit) = &verify.commit {
        verify_commit(
            &canonical_root,
            commit,
            head_commit,
            &valid_paths,
            &mut reasons,
        );
    }

    if !verify.symbols.is_empty() {
        verify_symbols(
            &canonical_root,
            &verify.paths,
            &valid_paths,
            &verify.symbols,
            head_commit.is_some(),
            &mut reasons,
        );
    }

    let outcome = if reasons.is_empty() {
        VerifyOutcome::Clean
    } else {
        VerifyOutcome::Drifted
    };

    VerifyEntry {
        slug: memory.slug.clone(),
        scope: memory.scope,
        outcome,
        reasons,
    }
}

/// Formats a [`DriftReason`] into a human-readable single-line explanation.
pub fn format_drift_reason(reason: &DriftReason) -> String {
    reason.to_string()
}

fn load_verify_targets(
    store: &Store,
    scope: Option<MemoryScope>,
    slug: Option<&str>,
) -> Result<Vec<Memory>> {
    match (scope, slug) {
        (Some(scope), Some(slug)) => Ok(vec![store.get(scope, slug)?]),
        (None, Some(slug)) => {
            let resolved_scope = store.resolve_slug_scope(slug)?;
            Ok(vec![store.get(resolved_scope, slug)?])
        }
        (Some(scope), None) => store.list(scope),
        (None, None) => store.list_all(),
    }
}

fn verify_paths(
    canonical_root: &Path,
    raw_paths: &[String],
    reasons: &mut Vec<DriftReason>,
) -> Vec<(String, PathBuf)> {
    let mut valid = Vec::new();

    for raw in raw_paths {
        if let Some(detail) = validate_relative_path(raw) {
            reasons.push(DriftReason::InvalidPath {
                path: raw.clone(),
                detail,
            });
            continue;
        }

        let candidate = canonical_root.join(raw);
        if !candidate.exists() {
            reasons.push(DriftReason::MissingPath { path: raw.clone() });
            continue;
        }

        match fs::canonicalize(&candidate) {
            Ok(resolved) if resolved.starts_with(canonical_root) => {
                valid.push((raw.clone(), resolved));
            }
            Ok(_) => {
                reasons.push(DriftReason::InvalidPath {
                    path: raw.clone(),
                    detail: "path escapes repository root via symlink".to_owned(),
                });
            }
            Err(err) => {
                reasons.push(DriftReason::InvalidPath {
                    path: raw.clone(),
                    detail: format!("failed to resolve path: {err}"),
                });
            }
        }
    }

    valid
}

fn validate_relative_path(raw: &str) -> Option<String> {
    if raw.trim().is_empty() {
        return Some("path must not be empty".to_owned());
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return Some("path must be relative to repository root".to_owned());
    }
    for component in path.components() {
        match component {
            Component::ParentDir => {
                return Some("path must not contain `..` traversal".to_owned());
            }
            Component::RootDir | Component::Prefix(_) => {
                return Some("path must be relative to repository root".to_owned());
            }
            Component::CurDir | Component::Normal(_) => {}
        }
    }
    None
}

fn verify_commit(
    canonical_root: &Path,
    commit: &str,
    head_commit: Option<&str>,
    valid_paths: &[(String, PathBuf)],
    reasons: &mut Vec<DriftReason>,
) {
    if commit.is_empty() || commit.starts_with('-') {
        reasons.push(DriftReason::InvalidCommit {
            commit: commit.to_owned(),
            detail: "commit reference must be non-empty and not start with `-`".to_owned(),
        });
        return;
    }

    let Some(head) = head_commit else {
        reasons.push(DriftReason::InvalidCommit {
            commit: commit.to_owned(),
            detail: "repository is not a git worktree".to_owned(),
        });
        return;
    };

    if !git_commit_exists(canonical_root, commit) {
        reasons.push(DriftReason::InvalidCommit {
            commit: commit.to_owned(),
            detail: "commit not found in repository".to_owned(),
        });
        return;
    }

    if valid_paths.is_empty() {
        return;
    }

    let raw_paths: Vec<String> = valid_paths.iter().map(|(raw, _)| raw.clone()).collect();
    match git_commits_touching_paths(canonical_root, commit, &raw_paths) {
        Some(0) => {}
        Some(commits_behind) => {
            reasons.push(DriftReason::CommitDrift {
                commit: commit.to_owned(),
                head: head.to_owned(),
                commits_behind,
                paths: raw_paths,
            });
        }
        None => {
            reasons.push(DriftReason::InvalidCommit {
                commit: commit.to_owned(),
                detail: "failed to inspect commit range against HEAD".to_owned(),
            });
        }
    }
}

fn verify_symbols(
    canonical_root: &Path,
    raw_paths: &[String],
    valid_paths: &[(String, PathBuf)],
    symbols: &[String],
    in_git_repo: bool,
    reasons: &mut Vec<DriftReason>,
) {
    let mut found = vec![false; symbols.len()];
    let mut remaining: Vec<(usize, &str)> = symbols
        .iter()
        .enumerate()
        .filter(|(_, symbol)| !symbol.trim().is_empty())
        .map(|(idx, symbol)| (idx, symbol.as_str()))
        .collect();

    if !remaining.is_empty() {
        if !raw_paths.is_empty() {
            search_symbols_in_paths(valid_paths, &mut remaining, &mut found);
        } else if in_git_repo {
            for (idx, symbol) in remaining {
                if git_grep_fixed(canonical_root, symbol) {
                    found[idx] = true;
                }
            }
        } else {
            search_symbols_in_dir(canonical_root, WALK_SKIP_DIRS, &mut remaining, &mut found);
        }
    }

    for (idx, symbol) in symbols.iter().enumerate() {
        if !found[idx] {
            reasons.push(DriftReason::MissingSymbol {
                symbol: symbol.clone(),
            });
        }
    }
}

fn search_symbols_in_paths(
    valid_paths: &[(String, PathBuf)],
    remaining: &mut Vec<(usize, &str)>,
    found: &mut [bool],
) {
    for (_, path) in valid_paths {
        if remaining.is_empty() {
            return;
        }
        if path.is_file() {
            search_symbols_in_file(path, remaining, found);
        } else if path.is_dir() {
            search_symbols_in_dir(path, &[".git"], remaining, found);
        }
    }
}

fn search_symbols_in_dir(
    dir: &Path,
    skip_dirs: &[&str],
    remaining: &mut Vec<(usize, &str)>,
    found: &mut [bool],
) {
    if remaining.is_empty() {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };

    for entry in entries.flatten() {
        if remaining.is_empty() {
            return;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            let name = entry.file_name();
            if name
                .to_str()
                .is_some_and(|dir_name| skip_dirs.contains(&dir_name))
            {
                continue;
            }
            search_symbols_in_dir(&path, skip_dirs, remaining, found);
        } else if file_type.is_file() {
            search_symbols_in_file(&path, remaining, found);
        }
    }
}

fn search_symbols_in_file(path: &Path, remaining: &mut Vec<(usize, &str)>, found: &mut [bool]) {
    let Ok(meta) = fs::metadata(path) else {
        return;
    };
    if meta.len() > MAX_SCAN_FILE_BYTES {
        return;
    }
    let Ok(bytes) = fs::read(path) else {
        return;
    };
    let Ok(content) = std::str::from_utf8(&bytes) else {
        return;
    };

    remaining.retain(|&(idx, symbol)| {
        if content.contains(symbol) {
            found[idx] = true;
            false
        } else {
            true
        }
    });
}

fn git_head_commit(repo_root: &Path) -> Option<String> {
    git_stdout(repo_root, &["rev-parse", "HEAD"])
}

fn git_commit_exists(repo_root: &Path, commit: &str) -> bool {
    let spec = format!("{commit}^{{commit}}");
    Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["rev-parse", "--verify", "--quiet", &spec])
        .output()
        .is_ok_and(|output| output.status.success())
}

fn git_commits_touching_paths(repo_root: &Path, commit: &str, paths: &[String]) -> Option<u64> {
    let range = format!("{commit}..HEAD");
    let mut args = vec!["rev-list", "--count", &range, "--"];
    args.extend(paths.iter().map(String::as_str));
    git_stdout(repo_root, &args)?.parse().ok()
}

fn git_grep_fixed(repo_root: &Path, symbol: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["grep", "-F", "-q", "-e", symbol, "--"])
        .output()
        .is_ok_and(|output| output.status.success())
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::model::{MemoryKind, NewMemory, VerifySpec};
    use crate::test_support::test_store;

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
        assert!(reasons.iter().any(|r| {
            matches!(r, DriftReason::MissingPath { path } if path == "src/missing.rs")
        }));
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

    #[cfg(unix)]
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
        assert!(entry.reasons.iter().any(|r| {
            matches!(r, DriftReason::InvalidCommit { commit, .. } if commit == "--all")
        }));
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
}
