//! Store path resolution, XDG environment handling, and Git project-key derivation.

use std::env;
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

use etcetera::BaseStrategy as _;
use etcetera::base_strategy::Xdg;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result, display_path};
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

/// Resolved project-scoped key and filesystem directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectPaths {
    pub project_key: ProjectKey,
    pub project_dir: PathBuf,
}

/// Resolved filesystem locations for a memory store and search cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StorePaths {
    #[serde(flatten)]
    pub project: Option<ProjectPaths>,
    pub global_dir: PathBuf,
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
            project: Some(ProjectPaths {
                project_key,
                project_dir,
            }),
            global_dir,
            cache_db,
        })
    }

    /// Resolves user-only store and cache paths purely from `env`, without reading `cwd` or
    /// invoking `git`.
    pub fn resolve_user_only(env: &PathEnv) -> Result<Self> {
        let data_root = resolve_data_root(env)?;
        let cache_root = resolve_cache_root(env)?;
        let global_dir = data_root.join("global");
        let cache_db = cache_root.join("global").join("index.sqlite");

        Ok(Self {
            project: None,
            global_dir,
            cache_db,
        })
    }

    /// Resolves store and cache paths for `cwd` when `trusted`, or user-only paths from `env`.
    pub fn resolve_for_trust(cwd: &Path, env: &PathEnv, trusted: bool) -> Result<Self> {
        if trusted {
            Self::resolve(cwd, env)
        } else {
            Self::resolve_user_only(env)
        }
    }

    /// Returns the resolved project key, or `None` in user-only mode.
    pub fn project_key(&self) -> Option<&ProjectKey> {
        self.project.as_ref().map(|project| &project.project_key)
    }

    /// Returns the resolved project store directory, or `None` in user-only mode.
    pub fn project_dir(&self) -> Option<&Path> {
        self.project
            .as_ref()
            .map(|project| project.project_dir.as_path())
    }

    /// Returns the root directory for `scope`.
    pub fn scope_dir(&self, scope: MemoryScope) -> Result<&Path> {
        match scope {
            MemoryScope::Project => self.require_project_dir(),
            MemoryScope::User => Ok(&self.global_dir),
        }
    }

    /// Returns the `memories/` directory for `scope`.
    pub fn memories_dir(&self, scope: MemoryScope) -> Result<PathBuf> {
        Ok(self.scope_dir(scope)?.join("memories"))
    }

    /// Returns the Markdown file path for `slug` in `scope`.
    pub fn memory_file(&self, scope: MemoryScope, slug: &str) -> Result<PathBuf> {
        Ok(self.memories_dir(scope)?.join(format!("{slug}.md")))
    }

    /// Returns the `MEMORY.md` index file path for `scope`.
    pub fn memory_md(&self, scope: MemoryScope) -> Result<PathBuf> {
        Ok(self.scope_dir(scope)?.join("MEMORY.md"))
    }

    /// Returns the scope's advisory `.store.lock` path.
    pub fn store_lock_file(&self, scope: MemoryScope) -> Result<PathBuf> {
        Ok(self.scope_dir(scope)?.join(".store.lock"))
    }

    /// Returns the project's `dream-state.json` path.
    pub fn dream_state_file(&self) -> Result<PathBuf> {
        Ok(self.require_project_dir()?.join("dream-state.json"))
    }

    /// Returns the project's `consolidate.lock` path.
    pub fn consolidate_lock_file(&self) -> Result<PathBuf> {
        Ok(self.require_project_dir()?.join("consolidate.lock"))
    }

    /// Returns the project's pre-consolidation backup directory.
    pub fn backups_dir(&self) -> Result<PathBuf> {
        Ok(self.require_project_dir()?.join("backups"))
    }

    /// Returns the project-level configuration file path, or `None` in user-only mode.
    pub fn project_config_file(&self) -> Option<PathBuf> {
        self.project_dir().map(|dir| dir.join("config.toml"))
    }

    /// Returns the global user-only SQLite cache path (`<cache-root>/global/index.sqlite`).
    pub fn user_cache_db(&self) -> PathBuf {
        let cache_root = self
            .cache_db
            .parent()
            .and_then(Path::parent)
            .unwrap_or(Path::new(""));
        cache_root.join("global").join("index.sqlite")
    }

    fn require_project_dir(&self) -> Result<&Path> {
        self.project_dir().ok_or_else(|| {
            Error::PathResolution("project store path is unavailable in user-only mode".to_owned())
        })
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
    if let Some(common_dir) = git_stdout(cwd, &["rev-parse", "--git-common-dir"]).map(PathBuf::from)
    {
        let resolved_common = if common_dir.is_absolute() {
            common_dir
        } else {
            cwd.join(common_dir)
        };
        let canonical_common = fs::canonicalize(&resolved_common).unwrap_or(resolved_common);

        if let Some(origin) = git_stdout(&canonical_common, &["remote", "get-url", "origin"]) {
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
        let cwd_display = display_path(cwd);
        Error::PathResolution(format!("failed to canonicalize {cwd_display}: {err}"))
    })?;
    let label = dir_label(&canonical);
    Ok(build_project_key(
        &label,
        &canonical.to_string_lossy(),
        ProjectKeySource::Directory,
    ))
}

#[cfg(test)]
mod tests;
