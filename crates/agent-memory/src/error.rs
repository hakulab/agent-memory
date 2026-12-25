//! Error types for memory store and search index operations.

use std::env;
use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::model::MemoryScope;

/// Error type for core memory store and index operations.
#[derive(Debug, Error)]
pub enum Error {
    /// Requested memory file does not exist.
    #[error("{}", format_not_found(*scope, slug))]
    NotFound {
        /// Memory slug that was not found.
        slug: String,
        /// Scope that was searched, or `None` when both project and user scopes were searched.
        scope: Option<MemoryScope>,
    },

    /// Memory file already exists at the target slug.
    #[error("memory already exists: {0}")]
    AlreadyExists(String),

    /// Memory slug failed validation.
    #[error("invalid memory slug: {0}")]
    InvalidSlug(String),

    /// Frontmatter delimiters, metadata, or field values are invalid.
    #[error("invalid frontmatter: {0}")]
    InvalidFrontmatter(String),

    /// CLI or API argument is invalid or ambiguous.
    #[error("invalid argument: {0}")]
    InvalidArgument(String),

    /// Configuration value failed validation.
    #[error("invalid configuration: {0}")]
    InvalidConfig(String),

    /// Dream state file has an unsupported schema version.
    #[error("unsupported dream state schema version: {0}")]
    UnsupportedSchemaVersion(u32),

    /// Consolidation lock is already held by another process.
    #[error("consolidation lock is already held: {} (AGENT_MEMORY_DIR)", display_path(.0))]
    LockContended(PathBuf),

    /// Store or cache directory could not be resolved.
    #[error("failed to resolve store path: {0}")]
    PathResolution(String),

    /// YAML serialization or deserialization failed.
    #[error("yaml error: {0}")]
    Yaml(String),

    /// JSON serialization or deserialization failed.
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    /// Failed to parse TOML configuration.
    #[error("toml error: {0}")]
    Toml(#[from] toml::de::Error),

    /// SQLite operation failed.
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    /// A storage operation failed at a configured path.
    #[error("failed to {operation} {path} ({override_name}): {source}")]
    Storage {
        operation: &'static str,
        path: String,
        override_name: &'static str,
        #[source]
        source: io::Error,
    },

    /// Filesystem I/O failed.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
}

impl From<serde_saphyr::Error> for Error {
    fn from(err: serde_saphyr::Error) -> Self {
        Self::Yaml(err.to_string())
    }
}

impl From<serde_saphyr::SerializeError> for Error {
    fn from(err: serde_saphyr::SerializeError) -> Self {
        Self::Yaml(err.to_string())
    }
}

/// Result alias using [`enum@Error`].
pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn storage_error(
    operation: &'static str,
    path: &Path,
    override_name: &'static str,
    source: io::Error,
) -> Error {
    Error::Storage {
        operation,
        path: display_path(path),
        override_name,
        source,
    }
}

pub(crate) fn display_path(path: &Path) -> String {
    if let Some(home) = env::var_os("HOME").filter(|value| !value.is_empty())
        && let Some(relative) = path.strip_prefix(&home).ok().or_else(|| {
            let canonical = Path::new(&home).canonicalize().ok()?;
            path.strip_prefix(canonical).ok()
        })
    {
        return Path::new("~").join(relative).display().to_string();
    }
    path.display().to_string()
}

fn format_not_found(scope: Option<MemoryScope>, slug: &str) -> String {
    match scope {
        Some(scope) => format!("memory not found in {scope} scope: {slug}"),
        None => format!("memory not found in project or user scope: {slug}"),
    }
}
