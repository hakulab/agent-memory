//! Local-first Markdown memory store and SQLite FTS5 search cache.

pub mod error;
mod fs_util;
pub mod index;
pub mod markdown;
pub mod model;
pub mod paths;
pub mod state;
pub mod store;

pub use error::{Error, Result};
pub use index::{MemoryIndex, SearchHit, SearchQuery, SyncReport};
pub use markdown::{
    MAX_MEMORY_MD_BYTES, MAX_MEMORY_MD_LINES, parse_memory, render_memory, render_memory_md,
    slugify, validate_slug,
};
pub use model::{
    Frontmatter, Memory, MemoryKind, MemoryPatch, MemoryScope, MemoryStatus, NewMemory,
    PromotionInfo, ProposalInfo, generate_memory_id, parse_ttl,
};
pub use paths::{PathEnv, ProjectKey, ProjectKeySource, StorePaths, normalize_git_remote};
pub use state::{ConsolidateLock, DREAM_STATE_SCHEMA_VERSION, DreamState};
pub use store::Store;

#[cfg(test)]
pub(crate) mod test_support {
    use tempfile::TempDir;

    use crate::paths::{PathEnv, StorePaths};
    use crate::store::Store;

    pub(crate) fn test_store() -> (TempDir, Store) {
        let temp = TempDir::new().unwrap();
        let env = PathEnv {
            home: Some(temp.path().join("home")),
            xdg_data_home: Some(temp.path().join("data")),
            xdg_cache_home: Some(temp.path().join("cache")),
            agent_memory_dir: Some(temp.path().join("project")),
            agent_memory_cache_dir: None,
        };
        let paths = StorePaths::resolve(temp.path(), &env).unwrap();
        let store = Store::open(paths).unwrap();
        (temp, store)
    }
}
