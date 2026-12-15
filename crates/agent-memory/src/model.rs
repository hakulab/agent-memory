//! Core memory domain types.

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use jiff::Timestamp;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};

/// Category of a memory entry.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    User,
    Feedback,
    #[default]
    Project,
    Reference,
}

impl MemoryKind {
    /// Returns the canonical snake-case string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Feedback => "feedback",
            Self::Project => "project",
            Self::Reference => "reference",
        }
    }
}

impl fmt::Display for MemoryKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MemoryKind {
    type Err = Error;

    fn from_str(raw: &str) -> Result<Self> {
        match raw {
            "user" => Ok(Self::User),
            "feedback" => Ok(Self::Feedback),
            "project" => Ok(Self::Project),
            "reference" => Ok(Self::Reference),
            other => Err(Error::InvalidFrontmatter(format!("unknown kind: {other}"))),
        }
    }
}

/// Storage scope of a memory entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MemoryScope {
    Project,
    User,
}

impl MemoryScope {
    /// Returns the canonical snake-case string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::User => "user",
        }
    }
}

impl fmt::Display for MemoryScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MemoryScope {
    type Err = Error;

    fn from_str(raw: &str) -> Result<Self> {
        match raw {
            "project" => Ok(Self::Project),
            "user" => Ok(Self::User),
            other => Err(Error::InvalidFrontmatter(format!("unknown scope: {other}"))),
        }
    }
}

/// YAML frontmatter stored at the top of a memory Markdown file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frontmatter {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub kind: MemoryKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    pub updated_at: Timestamp,
}

/// Full memory document pairing its slug, runtime scope, parsed frontmatter, and Markdown body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory {
    pub slug: String,
    pub scope: MemoryScope,
    pub frontmatter: Frontmatter,
    pub body: String,
}

impl Memory {
    /// Orders memories by `updated_at DESC`, breaking ties by `slug ASC`.
    pub fn cmp_by_recency(&self, other: &Self) -> Ordering {
        other
            .frontmatter
            .updated_at
            .cmp(&self.frontmatter.updated_at)
            .then_with(|| self.slug.cmp(&other.slug))
    }
}

/// Input payload for creating a new memory entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewMemory {
    pub slug: Option<String>,
    pub name: String,
    pub description: String,
    pub kind: MemoryKind,
    pub scope: MemoryScope,
    pub body: String,
    pub tags: Vec<String>,
}

/// Partial update applied to an existing memory entry.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MemoryPatch {
    pub name: Option<String>,
    pub description: Option<String>,
    pub kind: Option<MemoryKind>,
    pub body: Option<String>,
    pub tags: Option<Vec<String>>,
}

/// Result payload returned after deleting a memory entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeleteOutput {
    pub deleted: bool,
    pub scope: MemoryScope,
    pub slug: String,
}

/// Per-kind memory entry counts within a scope.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindCounts {
    pub user: usize,
    pub feedback: usize,
    pub project: usize,
    pub reference: usize,
}

impl KindCounts {
    /// Increments the counter for `kind`.
    pub fn record(&mut self, kind: MemoryKind) {
        match kind {
            MemoryKind::User => self.user += 1,
            MemoryKind::Feedback => self.feedback += 1,
            MemoryKind::Project => self.project += 1,
            MemoryKind::Reference => self.reference += 1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_counts_record_tracks_all_memory_kinds() {
        let mut counts = KindCounts::default();
        for kind in [
            MemoryKind::User,
            MemoryKind::Feedback,
            MemoryKind::Project,
            MemoryKind::Reference,
            MemoryKind::Feedback,
        ] {
            counts.record(kind);
        }

        assert_eq!(
            counts,
            KindCounts {
                user: 1,
                feedback: 2,
                project: 1,
                reference: 1,
            }
        );
    }
}
