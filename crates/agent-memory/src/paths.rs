//! Store path resolution, XDG environment handling, and Git project-key derivation.

use std::env;
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

use etcetera::BaseStrategy as _;
use etcetera::base_strategy::Xdg;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::fs_util::{git_stdout, sha256_prefix};
use crate::markdown::slugify;
use crate::model::MemoryScope;

/// Strategy that produced a [`ProjectKey`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectKeySource {
    EnvOverride,
    GitOrigin,
    GitWorktree,
    Directory,
}

impl ProjectKeySource {
    /// Returns the canonical snake-case string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EnvOverride => "env_override",
            Self::GitOrigin => "git_origin",
            Self::GitWorktree => "git_worktree",
            Self::Directory => "directory",
        }
    }
}

impl fmt::Display for ProjectKeySource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Stable identifier isolating a project's memory store and SQLite cache.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProjectKey {
    pub raw: String,
    pub source: ProjectKeySource,
}

impl ProjectKey {
    /// Returns the project key string.
    pub fn as_str(&self) -> &str {
        &self.raw
    }
}

impl fmt::Display for ProjectKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

/// Environment variables consulted when resolving store and cache paths.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PathEnv {
    pub home: Option<PathBuf>,
    pub xdg_data_home: Option<PathBuf>,
    pub xdg_cache_home: Option<PathBuf>,
    pub xdg_config_home: Option<PathBuf>,
    pub agent_memory_dir: Option<PathBuf>,
    pub agent_memory_cache_dir: Option<PathBuf>,
}

impl PathEnv {
    /// Captures path-related environment variables from the current process.
    pub fn from_process() -> Self {
        let xdg = Xdg::new().ok();
        Self {
            home: non_empty_env("HOME"),
            xdg_data_home: non_empty_env("XDG_DATA_HOME")
                .or_else(|| xdg.as_ref().map(Xdg::data_dir)),
            xdg_cache_home: non_empty_env("XDG_CACHE_HOME")
                .or_else(|| xdg.as_ref().map(Xdg::cache_dir)),
            xdg_config_home: non_empty_env("XDG_CONFIG_HOME")
                .or_else(|| xdg.as_ref().map(Xdg::config_dir)),
            agent_memory_dir: non_empty_env("AGENT_MEMORY_DIR"),
            agent_memory_cache_dir: non_empty_env("AGENT_MEMORY_CACHE_DIR"),
        }
    }

    /// Returns the global user configuration file path, if XDG config or `HOME` is available.
    pub fn config_file(&self) -> Option<PathBuf> {
        if let Some(xdg) = &self.xdg_config_home {
            return Some(xdg.join("agent-memory").join("config.toml"));
        }
        self.home.as_ref().map(|home| {
            home.join(".config")
                .join("agent-memory")
                .join("config.toml")
        })
    }

    /// Returns the base XDG data directory, falling back to `$HOME/.local/share`.
    pub fn data_home(&self) -> Option<PathBuf> {
        if let Some(xdg) = &self.xdg_data_home {
            return Some(xdg.clone());
        }
        self.home
            .as_ref()
            .map(|home| home.join(".local").join("share"))
    }
}

/// Resolved filesystem locations for a project's memory store and cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StorePaths {
    pub project_key: ProjectKey,
    pub global_dir: PathBuf,
    pub project_dir: PathBuf,
    pub cache_db: PathBuf,
}

impl StorePaths {
    /// Resolves store and cache paths for `cwd` using `env`.
    pub fn resolve(cwd: &Path, env: &PathEnv) -> Result<Self> {
        let data_root = resolve_data_root(env)?;
        let cache_root = resolve_cache_root(env)?;
        let global_dir = data_root.join("global");

        let (project_key, project_dir) = if let Some(override_dir) = &env.agent_memory_dir {
            let resolved = resolve_override_dir(cwd, override_dir);
            let label = dir_label(&resolved);
            let key = build_project_key(
                &label,
                &resolved.to_string_lossy(),
                ProjectKeySource::EnvOverride,
            );
            (key, resolved)
        } else {
            let key = resolve_project_key(cwd)?;
            let dir = data_root.join("projects").join(&key.raw);
            (key, dir)
        };

        let cache_db = cache_root.join(&project_key.raw).join("index.sqlite");

        Ok(Self {
            project_key,
            global_dir,
            project_dir,
            cache_db,
        })
    }

    /// Returns the root directory for `scope`.
    pub fn scope_dir(&self, scope: MemoryScope) -> &Path {
        match scope {
            MemoryScope::Project => &self.project_dir,
            MemoryScope::User => &self.global_dir,
        }
    }

    /// Returns the `memories/` directory for `scope`.
    pub fn memories_dir(&self, scope: MemoryScope) -> PathBuf {
        self.scope_dir(scope).join("memories")
    }

    /// Returns the Markdown file path for `slug` in `scope`.
    pub fn memory_file(&self, scope: MemoryScope, slug: &str) -> PathBuf {
        self.memories_dir(scope).join(format!("{slug}.md"))
    }

    /// Returns the `MEMORY.md` index file path for `scope`.
    pub fn memory_md(&self, scope: MemoryScope) -> PathBuf {
        self.scope_dir(scope).join("MEMORY.md")
    }

    /// Returns the scope's advisory `.store.lock` path.
    pub fn store_lock_file(&self, scope: MemoryScope) -> PathBuf {
        self.scope_dir(scope).join(".store.lock")
    }

    /// Returns the project's `dream-state.json` path.
    pub fn dream_state_file(&self) -> PathBuf {
        self.project_dir.join("dream-state.json")
    }

    /// Returns the project's `consolidate.lock` path.
    pub fn consolidate_lock_file(&self) -> PathBuf {
        self.project_dir.join("consolidate.lock")
    }

    /// Returns the project's pre-consolidation backup directory.
    pub fn backups_dir(&self) -> PathBuf {
        self.project_dir.join("backups")
    }

    /// Returns the project-level configuration file path.
    pub fn project_config_file(&self) -> PathBuf {
        self.project_dir.join("config.toml")
    }
}

/// Normalizes SSH, HTTPS, HTTP, and SCP Git remote URLs to lowercase `host/org/repo` form.
pub fn normalize_git_remote(remote: &str) -> String {
    let trimmed = remote.trim();
    let raw = match gix_url::parse(trimmed.as_bytes()) {
        Ok(url) => match url.host() {
            Some(host) => {
                let path = String::from_utf8_lossy(url.path.as_ref());
                let clean_path = path.trim_start_matches('/');
                if clean_path.is_empty() {
                    host.to_owned()
                } else {
                    format!("{host}/{clean_path}")
                }
            }
            None => trimmed.to_owned(),
        },
        Err(_) => trimmed.to_owned(),
    };

    let lowered = raw.to_ascii_lowercase();
    let without_slash = lowered.trim_end_matches('/');
    let without_git = without_slash.strip_suffix(".git").unwrap_or(without_slash);
    without_git.trim_end_matches('/').to_owned()
}

fn non_empty_env(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn resolve_data_root(env: &PathEnv) -> Result<PathBuf> {
    env.data_home()
        .map(|dir| dir.join("agent-memory"))
        .ok_or_else(|| Error::PathResolution("neither XDG_DATA_HOME nor HOME is set".to_owned()))
}

fn resolve_cache_root(env: &PathEnv) -> Result<PathBuf> {
    if let Some(override_dir) = &env.agent_memory_cache_dir {
        return Ok(override_dir.clone());
    }
    if let Some(xdg) = &env.xdg_cache_home {
        return Ok(xdg.join("agent-memory"));
    }
    if let Some(home) = &env.home {
        return Ok(home.join(".cache").join("agent-memory"));
    }
    Err(Error::PathResolution(
        "neither AGENT_MEMORY_CACHE_DIR, XDG_CACHE_HOME, nor HOME is set".to_owned(),
    ))
}

fn resolve_override_dir(cwd: &Path, override_dir: &Path) -> PathBuf {
    let joined = if override_dir.is_absolute() {
        override_dir.to_path_buf()
    } else {
        cwd.join(override_dir)
    };
    canonicalize_with_missing_tail(&joined)
}

fn canonicalize_with_missing_tail(path: &Path) -> PathBuf {
    let mut prefix_components: Vec<Component<'_>> = path.components().collect();
    let mut tail = Vec::new();

    while !prefix_components.is_empty() {
        let candidate: PathBuf = prefix_components.iter().collect();
        if candidate.exists() {
            let mut resolved = fs::canonicalize(&candidate).unwrap_or(candidate);
            apply_lexical_tail(&mut resolved, tail.into_iter().rev());
            return resolved;
        }
        if let Some(component) = prefix_components.pop() {
            tail.push(component);
        }
    }

    let mut resolved = PathBuf::new();
    apply_lexical_tail(&mut resolved, tail.into_iter().rev());
    resolved
}

fn apply_lexical_tail<'a>(resolved: &mut PathBuf, tail: impl IntoIterator<Item = Component<'a>>) {
    for component in tail {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match resolved.components().next_back() {
                Some(Component::Normal(_)) => {
                    _ = resolved.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => resolved.push(".."),
            },
            Component::Normal(segment) => resolved.push(segment),
            Component::RootDir | Component::Prefix(_) => resolved.push(component.as_os_str()),
        }
    }
}

fn dir_label(path: &Path) -> String {
    path.file_name()
        .and_then(OsStr::to_str)
        .unwrap_or("project")
        .to_owned()
}

fn build_project_key(label: &str, identity: &str, source: ProjectKeySource) -> ProjectKey {
    let prefix = slugify(label);
    let prefix = if prefix.is_empty() {
        "project".to_owned()
    } else {
        prefix
    };
    let hash = sha256_prefix(identity.as_bytes(), 12);
    ProjectKey {
        raw: format!("{prefix}-{hash}"),
        source,
    }
}

fn resolve_project_key(cwd: &Path) -> Result<ProjectKey> {
    if let Some(common_dir) = git_common_dir(cwd) {
        if let Some(origin) = git_origin_url(cwd) {
            let normalized = normalize_git_remote(&origin);
            let label = normalized
                .rsplit('/')
                .next()
                .filter(|segment| !segment.is_empty())
                .unwrap_or("project");
            return Ok(build_project_key(
                label,
                &normalized,
                ProjectKeySource::GitOrigin,
            ));
        }

        let resolved_common = if common_dir.is_absolute() {
            common_dir
        } else {
            cwd.join(common_dir)
        };
        let canonical_common = fs::canonicalize(&resolved_common).unwrap_or(resolved_common);
        let main_path = if canonical_common.file_name() == Some(OsStr::new(".git")) {
            canonical_common
                .parent()
                .unwrap_or(&canonical_common)
                .to_path_buf()
        } else {
            canonical_common
        };

        let label = dir_label(&main_path);
        return Ok(build_project_key(
            &label,
            &main_path.to_string_lossy(),
            ProjectKeySource::GitWorktree,
        ));
    }

    let canonical = fs::canonicalize(cwd).map_err(|err| {
        let cwd_display = cwd.display();
        Error::PathResolution(format!("failed to canonicalize {cwd_display}: {err}"))
    })?;
    let label = dir_label(&canonical);
    Ok(build_project_key(
        &label,
        &canonical.to_string_lossy(),
        ProjectKeySource::Directory,
    ))
}

fn git_common_dir(cwd: &Path) -> Option<PathBuf> {
    git_stdout(cwd, &["rev-parse", "--git-common-dir"]).map(PathBuf::from)
}

fn git_origin_url(cwd: &Path) -> Option<String> {
    git_stdout(cwd, &["remote", "get-url", "origin"])
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    use std::process::Command;

    use tempfile::TempDir;

    use super::*;

    fn run_git(dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .expect("git command should spawn");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn init_git_repo(dir: &Path) {
        run_git(dir, &["init", "-b", "main"]);
        run_git(dir, &["config", "user.name", "Test User"]);
        run_git(dir, &["config", "user.email", "test@example.com"]);
        fs::write(dir.join("README.md"), "hello\n").unwrap();
        run_git(dir, &["add", "README.md"]);
        run_git(dir, &["commit", "-m", "init"]);
    }

    #[test]
    fn from_process_resolves_xdg_dirs_when_home_is_set() {
        if env::var_os("HOME").is_some() {
            let env = PathEnv::from_process();
            assert!(env.xdg_data_home.is_some());
            assert!(env.xdg_cache_home.is_some());
            assert!(env.xdg_config_home.is_some());
        }
    }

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

        assert_eq!(paths.project_key.source, ProjectKeySource::EnvOverride);
        assert_eq!(paths.project_dir, expected_dir);
        assert_eq!(paths.backups_dir(), expected_dir.join("backups"));
        assert_eq!(
            paths.project_config_file(),
            expected_dir.join("config.toml")
        );
        assert!(paths.project_key.raw.starts_with("custom-store-"));
        assert_eq!(
            paths.cache_db,
            temp.path()
                .join("home/.cache/agent-memory")
                .join(&paths.project_key.raw)
                .join("index.sqlite")
        );
    }

    #[cfg(unix)]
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

        assert_eq!(before.project_key, after.project_key);
        assert_eq!(before.project_dir, after.project_dir);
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

        assert_eq!(main_paths.project_key.source, ProjectKeySource::GitOrigin);
        assert_eq!(main_paths.project_key, wt_paths.project_key);
        assert!(main_paths.project_key.raw.starts_with("app-"));

        let moved = temp.path().join("repo-moved");
        fs::create_dir_all(&moved).unwrap();
        init_git_repo(&moved);
        run_git(
            &moved,
            &["remote", "add", "origin", "https://example.com/org/app"],
        );

        let moved_paths = StorePaths::resolve(&moved, &env).unwrap();

        assert_eq!(moved_paths.project_key, main_paths.project_key);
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

        assert_eq!(repo_paths.project_key.source, ProjectKeySource::GitWorktree);
        assert_eq!(repo_paths.project_key, wt_paths.project_key);
        assert_eq!(plain_paths.project_key.source, ProjectKeySource::Directory);
        assert_eq!(
            plain_paths.cache_db,
            temp.path()
                .join("custom-cache")
                .join(&plain_paths.project_key.raw)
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
    fn project_key_source_displays_as_snake_case() {
        let cases = [
            (ProjectKeySource::EnvOverride, "env_override"),
            (ProjectKeySource::GitOrigin, "git_origin"),
            (ProjectKeySource::GitWorktree, "git_worktree"),
            (ProjectKeySource::Directory, "directory"),
        ];

        for (source, expected) in cases {
            assert_eq!(
                source.to_string(),
                expected,
                "unexpected Display for {source:?}"
            );
        }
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
}
