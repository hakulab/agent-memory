//! Local-first Markdown memory store and SQLite FTS5 search cache.

pub mod cli;
pub mod config;
pub mod dream;
pub mod error;
mod fs_util;
pub mod hooks;
pub mod index;
pub mod jsonrpc;
pub mod markdown;
pub mod mcp;
pub mod model;
pub mod ox_plugin;
pub mod paths;
pub mod state;
pub mod store;
pub mod tools;

pub use cli::Cli;
pub use config::{
    AdvisoryConfig, Config, DeliveryPolicy, DreamConfig, GraduationConfig, GraduationTarget,
    load_config, load_config_from_paths,
};
pub use dream::{
    BackupReport, DreamPreflightOptions, DreamPreflightReport, MemoryMdHealth, OversizedMemory,
    ScopeHealth, StoreHealthSnapshot, complete_dream, create_backup, inspect_scope_health,
    render_consolidation_prompt, run_preflight,
};
pub use error::{Error, Result};
pub use hooks::{
    GateChecks, GateStatus, HookEvent, HookHarness, HookOutcome, evaluate_gates,
    format_hook_output, handle_hook, parse_cwd_from_stdin, parse_event_from_stdin,
};
pub use index::{MemoryIndex, SearchHit, SearchQuery, SyncReport};
pub use markdown::{
    parse_memory, render_memory, render_memory_md, render_memory_prompt_section, slugify,
    validate_slug,
};
pub use model::{
    DeleteOutput, Frontmatter, KindCounts, Memory, MemoryKind, MemoryPatch, MemoryScope, NewMemory,
};
pub use paths::{
    PathEnv, ProjectKey, ProjectKeySource, ProjectPaths, StorePaths, normalize_git_remote,
};
pub use state::{ConsolidateLock, DREAM_STATE_SCHEMA_VERSION, DreamState};
pub use store::{CorruptMemory, ScopeListOutcome, ScopeStore, Store, UpsertOutcome};

#[cfg(test)]
pub(crate) mod test_support {
    use std::fs;
    use std::path::Path;
    use std::process::Command;

    use tempfile::TempDir;

    use crate::paths::{PathEnv, StorePaths};
    use crate::store::Store;

    pub(crate) fn test_env(temp: &TempDir) -> PathEnv {
        PathEnv {
            home: Some(temp.path().join("home")),
            xdg_data_home: Some(temp.path().join("data")),
            xdg_cache_home: Some(temp.path().join("cache")),
            xdg_config_home: Some(temp.path().join("config")),
            agent_memory_dir: Some(temp.path().join("project")),
            agent_memory_cache_dir: None,
        }
    }

    pub(crate) fn test_store() -> (TempDir, Store) {
        let temp = TempDir::new().unwrap();
        let env = test_env(&temp);
        let paths = StorePaths::resolve(temp.path(), &env).unwrap();
        let store = Store::open(paths).unwrap();
        (temp, store)
    }

    pub(crate) fn run_git(dir: &Path, args: &[&str]) -> String {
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

    pub(crate) fn init_git_repo(dir: &Path) -> String {
        run_git(dir, &["init", "-b", "main"]);
        run_git(dir, &["config", "user.name", "Test User"]);
        run_git(dir, &["config", "user.email", "test@example.com"]);
        fs::write(dir.join("README.md"), "hello\n").unwrap();
        run_git(dir, &["add", "README.md"]);
        run_git(dir, &["commit", "-m", "init"]);
        run_git(dir, &["rev-parse", "HEAD"])
    }
}
