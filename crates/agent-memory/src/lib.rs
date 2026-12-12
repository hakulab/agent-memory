//! Local-first Markdown memory store, verification engine, and SQLite FTS5 search cache.

pub mod cli;
pub mod config;
pub mod dream;
pub mod error;
mod fs_util;
pub mod gc;
pub mod hooks;
pub mod index;
pub mod jsonrpc;
pub mod markdown;
pub mod mcp;
pub mod migrate;
pub mod model;
pub mod ox_plugin;
pub mod paths;
pub mod state;
pub mod store;
pub mod tools;
pub mod transcripts;
pub mod verify;

pub use cli::Cli;
pub use config::{
    Config, DeliveryPolicy, DreamConfig, GraduationConfig, GraduationTarget, load_config,
    load_config_from_paths,
};
pub use dream::{
    BackupReport, DreamPreflightOptions, DreamPreflightReport, MemoryMdHealth, StoreHealthSnapshot,
    complete_dream, create_backup, render_consolidation_prompt, run_preflight,
};
pub use error::{Error, Result};
pub use gc::{GcAction, GcEntry, GcOptions, GcReport, run_gc};
pub use hooks::{
    GateStatus, HookEvent, HookHarness, HookOutcome, evaluate_gates, format_hook_output,
    handle_hook, parse_event_from_stdin,
};
pub use index::{MemoryIndex, SearchHit, SearchQuery, SyncReport};
pub use markdown::{
    MAX_MEMORY_MD_BYTES, MAX_MEMORY_MD_LINES, parse_memory, render_memory, render_memory_md,
    slugify, validate_slug,
};
pub use migrate::{
    MigrateAction, MigrateClaudeOptions, MigrateEntry, MigrateReport, discover_claude_memory_dir,
    encode_claude_project_path, map_claude_type, migrate_claude,
};
pub use model::{
    Frontmatter, Memory, MemoryKind, MemoryPatch, MemoryScope, MemoryStatus, NewMemory,
    PromotionInfo, ProposalInfo, generate_memory_id, parse_ttl,
};
pub use paths::{PathEnv, ProjectKey, ProjectKeySource, StorePaths, normalize_git_remote};
pub use state::{ConsolidateLock, DREAM_STATE_SCHEMA_VERSION, DreamState};
pub use store::Store;
pub use transcripts::{
    SkippedSource, TranscriptEnv, TranscriptScanOptions, TranscriptScanReport, TranscriptSource,
    TranscriptSummary, scan_transcripts,
};
pub use verify::{
    DriftReason, VerifyEntry, VerifyOptions, VerifyOutcome, VerifyReport, format_drift_reason,
    verify_memory, verify_store,
};

#[cfg(test)]
pub(crate) mod test_support {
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
}
