//! Unit tests for store path resolution and project key derivation.

use std::os::unix::fs::symlink;

use tempfile::TempDir;

use super::*;
use crate::test_support::{init_git_repo, run_git};

#[test]
fn path_env_helpers_prefer_xdg_and_fall_back_to_home() {
    let temp = TempDir::new().unwrap();
    let xdg_env = PathEnv {
        home: Some(temp.path().join("home")),
        xdg_data_home: Some(temp.path().join("xdg-data")),
        xdg_cache_home: None,
        xdg_config_home: Some(temp.path().join("xdg-config")),
        agent_memory_dir: None,
        agent_memory_cache_dir: None,
    };
    let home_only = PathEnv {
        home: Some(temp.path().join("home")),
        ..PathEnv::default()
    };

    assert_eq!(
        xdg_env.config_file(),
        Some(temp.path().join("xdg-config/agent-memory/config.toml"))
    );
    assert_eq!(xdg_env.data_home(), Some(temp.path().join("xdg-data")));
    assert_eq!(
        home_only.config_file(),
        Some(temp.path().join("home/.config/agent-memory/config.toml"))
    );
    assert_eq!(
        home_only.data_home(),
        Some(temp.path().join("home/.local/share"))
    );
    assert_eq!(PathEnv::default().config_file(), None);
    assert_eq!(PathEnv::default().data_home(), None);
}

#[test]
fn resolve_prefers_agent_memory_dir_override() {
    let temp = TempDir::new().unwrap();
    let override_dir = temp.path().join("custom-store");
    let expected_dir = fs::canonicalize(temp.path()).unwrap().join("custom-store");
    let env = PathEnv {
        home: Some(temp.path().join("home")),
        xdg_data_home: None,
        xdg_cache_home: None,
        xdg_config_home: None,
        agent_memory_dir: Some(override_dir),
        agent_memory_cache_dir: None,
    };

    let paths = StorePaths::resolve(temp.path(), &env).unwrap();
    let project_key = paths.project_key().unwrap();

    assert_eq!(project_key.source, ProjectKeySource::EnvOverride);
    assert_eq!(paths.project_dir(), Some(expected_dir.as_path()));
    assert_eq!(paths.backups_dir().unwrap(), expected_dir.join("backups"));
    assert_eq!(
        paths.project_config_file(),
        Some(expected_dir.join("config.toml"))
    );
    assert!(project_key.raw.starts_with("custom-store-"));
    assert_eq!(
        paths.cache_db,
        temp.path()
            .join("home/.cache/agent-memory")
            .join(&project_key.raw)
            .join("index.sqlite")
    );
    assert_eq!(
        paths.user_cache_db(),
        temp.path()
            .join("home/.cache/agent-memory/global/index.sqlite")
    );
}

#[test]
fn resolve_override_dir_is_stable_before_and_after_creation_through_symlink() {
    let temp = TempDir::new().unwrap();
    let real_root = temp.path().join("real-root");
    fs::create_dir_all(&real_root).unwrap();
    let link_root = temp.path().join("link-root");
    symlink(&real_root, &link_root).unwrap();

    let override_dir = link_root.join("nested").join("custom-store");
    let env = PathEnv {
        home: Some(temp.path().join("home")),
        xdg_data_home: None,
        xdg_cache_home: None,
        xdg_config_home: None,
        agent_memory_dir: Some(override_dir.clone()),
        agent_memory_cache_dir: None,
    };

    let before = StorePaths::resolve(temp.path(), &env).unwrap();
    fs::create_dir_all(&override_dir).unwrap();
    let after = StorePaths::resolve(temp.path(), &env).unwrap();

    assert_eq!(before.project_key(), after.project_key());
    assert_eq!(before.project_dir(), after.project_dir());
}

#[test]
fn resolve_shares_project_key_across_git_worktree_and_repo_move() {
    let temp = TempDir::new().unwrap();
    let repo = temp.path().join("repo-a");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    run_git(
        &repo,
        &["remote", "add", "origin", "git@example.com:Org/App.git"],
    );

    let worktree = temp.path().join("repo-wt");
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "feat-test",
            worktree.to_str().unwrap(),
        ],
    );

    let env = PathEnv {
        home: Some(temp.path().join("home")),
        xdg_data_home: Some(temp.path().join("data")),
        xdg_cache_home: Some(temp.path().join("cache")),
        xdg_config_home: None,
        agent_memory_dir: None,
        agent_memory_cache_dir: None,
    };

    let main_paths = StorePaths::resolve(&repo, &env).unwrap();
    let wt_paths = StorePaths::resolve(&worktree, &env).unwrap();

    let main_key = main_paths.project_key().unwrap();
    assert_eq!(main_key.source, ProjectKeySource::GitOrigin);
    assert_eq!(main_paths.project_key(), wt_paths.project_key());
    assert!(main_key.raw.starts_with("app-"));

    let moved = temp.path().join("repo-moved");
    fs::create_dir_all(&moved).unwrap();
    init_git_repo(&moved);
    run_git(
        &moved,
        &["remote", "add", "origin", "https://example.com/org/app"],
    );

    let moved_paths = StorePaths::resolve(&moved, &env).unwrap();

    assert_eq!(moved_paths.project_key(), main_paths.project_key());
}

#[test]
fn resolve_ignores_worktree_local_origin_override_when_worktree_config_is_enabled() {
    let temp = TempDir::new().unwrap();
    let repo = temp.path().join("repo-main");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    run_git(&repo, &["config", "core.repositoryformatversion", "1"]);
    run_git(&repo, &["config", "extensions.worktreeConfig", "true"]);

    let worktree = temp.path().join("repo-wt");
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "wt-override",
            worktree.to_str().unwrap(),
        ],
    );
    run_git(
        &worktree,
        &[
            "config",
            "--worktree",
            "remote.origin.url",
            "git@example.com:Fork/Override.git",
        ],
    );

    let env = PathEnv {
        home: Some(temp.path().join("home")),
        xdg_data_home: Some(temp.path().join("data")),
        xdg_cache_home: Some(temp.path().join("cache")),
        xdg_config_home: None,
        agent_memory_dir: None,
        agent_memory_cache_dir: None,
    };

    let main_paths = StorePaths::resolve(&repo, &env).unwrap();
    let wt_paths = StorePaths::resolve(&worktree, &env).unwrap();

    assert_eq!(
        run_git(&worktree, &["remote", "get-url", "origin"]),
        "git@example.com:Fork/Override.git"
    );
    assert_eq!(
        main_paths.project_key().unwrap().source,
        ProjectKeySource::GitWorktree
    );
    assert_eq!(wt_paths.project_key(), main_paths.project_key());
    assert_eq!(wt_paths.project_dir(), main_paths.project_dir());
}

#[test]
fn resolve_uses_git_worktree_without_origin_and_directory_outside_git() {
    let temp = TempDir::new().unwrap();
    let repo = temp.path().join("local-repo");
    fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);

    let worktree = temp.path().join("local-wt");
    run_git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "wt-branch",
            worktree.to_str().unwrap(),
        ],
    );

    let plain_dir = temp.path().join("plain-dir");
    fs::create_dir_all(&plain_dir).unwrap();

    let env = PathEnv {
        home: Some(temp.path().join("home")),
        xdg_data_home: None,
        xdg_cache_home: None,
        xdg_config_home: None,
        agent_memory_dir: None,
        agent_memory_cache_dir: Some(temp.path().join("custom-cache")),
    };

    let repo_paths = StorePaths::resolve(&repo, &env).unwrap();
    let wt_paths = StorePaths::resolve(&worktree, &env).unwrap();
    let plain_paths = StorePaths::resolve(&plain_dir, &env).unwrap();

    let repo_key = repo_paths.project_key().unwrap();
    let plain_key = plain_paths.project_key().unwrap();
    assert_eq!(repo_key.source, ProjectKeySource::GitWorktree);
    assert_eq!(repo_paths.project_key(), wt_paths.project_key());
    assert_eq!(plain_key.source, ProjectKeySource::Directory);
    assert_eq!(
        plain_paths.cache_db,
        temp.path()
            .join("custom-cache")
            .join(&plain_key.raw)
            .join("index.sqlite")
    );
}

#[test]
fn resolve_returns_path_resolution_error_when_xdg_and_home_are_missing() {
    let temp = TempDir::new().unwrap();

    let missing_data = StorePaths::resolve(temp.path(), &PathEnv::default());
    assert!(matches!(missing_data, Err(Error::PathResolution(_))));

    let missing_cache = StorePaths::resolve(
        temp.path(),
        &PathEnv {
            xdg_data_home: Some(temp.path().join("data")),
            ..PathEnv::default()
        },
    );
    assert!(matches!(missing_cache, Err(Error::PathResolution(_))));
}

#[test]
fn normalize_git_remote_unifies_ssh_https_and_http_urls() {
    let expected = "example.com/org/app";
    let cases = [
        "git@example.com:Org/App.git",
        "ssh://git@example.com:22/Org/App.git/",
        "https://token@example.com/Org/App.git",
        "https://example.com/org/app/",
        "http://example.com:8080/ORG/APP",
    ];

    for remote in cases {
        let normalized = normalize_git_remote(remote);

        assert_eq!(normalized, expected, "unexpected result for `{remote}`");
    }
}

#[test]
fn canonicalize_with_missing_tail_resolves_dot_and_parent_segments() {
    let temp = TempDir::new().unwrap();
    let canonical_root = fs::canonicalize(temp.path()).unwrap();

    let with_dot_and_parent = temp
        .path()
        .join("missing")
        .join(".")
        .join("nested")
        .join("..")
        .join("target");
    assert_eq!(
        canonicalize_with_missing_tail(&with_dot_and_parent),
        canonical_root.join("missing").join("target")
    );

    let cancels_missing = temp.path().join("missing").join("..");
    assert_eq!(
        canonicalize_with_missing_tail(&cancels_missing),
        canonical_root
    );

    let escapes_root = Path::new("/nonexistent-agent-memory-root/../../..").join("kept");
    assert_eq!(
        canonicalize_with_missing_tail(&escapes_root),
        PathBuf::from("/kept")
    );
}

#[test]
fn resolve_for_trust_dispatches_to_project_or_user_only_paths() {
    let temp = TempDir::new().unwrap();
    let env = PathEnv {
        xdg_data_home: Some(temp.path().join("data")),
        xdg_cache_home: Some(temp.path().join("cache")),
        ..PathEnv::default()
    };

    let trusted = StorePaths::resolve_for_trust(temp.path(), &env, true).unwrap();
    let expected_trusted = StorePaths::resolve(temp.path(), &env).unwrap();
    assert_eq!(trusted, expected_trusted);
    assert!(trusted.project.is_some());
    let trusted_json = serde_json::to_value(&trusted).unwrap();
    assert!(trusted_json["project_key"]["raw"].is_string());
    assert!(trusted_json["project_dir"].is_string());

    let untrusted =
        StorePaths::resolve_for_trust(Path::new("/nonexistent/untrusted"), &env, false).unwrap();
    let expected_untrusted = StorePaths::resolve_user_only(&env).unwrap();
    assert_eq!(untrusted, expected_untrusted);
    assert!(untrusted.project.is_none());
    assert!(untrusted.project_key().is_none());
    assert!(untrusted.project_dir().is_none());
    assert!(untrusted.project_config_file().is_none());
    assert!(matches!(
        untrusted.scope_dir(MemoryScope::Project),
        Err(Error::PathResolution(_))
    ));
    assert!(matches!(
        untrusted.dream_state_file(),
        Err(Error::PathResolution(_))
    ));
    assert_eq!(
        untrusted.scope_dir(MemoryScope::User).unwrap(),
        untrusted.global_dir.as_path()
    );
    let untrusted_json = serde_json::to_value(&untrusted).unwrap();
    assert!(untrusted_json.get("project_key").is_none());
    assert!(untrusted_json.get("project_dir").is_none());
}
