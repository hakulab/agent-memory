use std::path::PathBuf;

use thiserror::Error;

/// Error type for core memory store and index operations.
#[derive(Debug, Error)]
pub enum Error {
    #[error("memory not found: {0}")]
    NotFound(String),

    #[error("memory already exists: {0}")]
    AlreadyExists(String),

    #[error("invalid memory slug: {0}")]
    InvalidSlug(String),

    #[error("invalid frontmatter: {0}")]
    InvalidFrontmatter(String),

    #[error("invalid ttl: {0}")]
    InvalidTtl(String),

    #[error("consolidation lock is already held: {0}")]
    LockContended(PathBuf),

    #[error("failed to resolve store path: {0}")]
    PathResolution(String),

    #[error("yaml error: {0}")]
    Yaml(String),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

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
