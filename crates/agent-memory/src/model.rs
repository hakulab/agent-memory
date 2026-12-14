//! Core memory domain types and TTL parsing.

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use jiff::{SignedDuration, Timestamp};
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

/// Lifecycle state of a memory entry.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MemoryStatus {
    #[default]
    Active,
    Stale,
    Superseded,
    Expired,
}

impl MemoryStatus {
    /// Returns the canonical snake-case string representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Stale => "stale",
            Self::Superseded => "superseded",
            Self::Expired => "expired",
        }
    }
}

impl fmt::Display for MemoryStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MemoryStatus {
    type Err = Error;

    fn from_str(raw: &str) -> Result<Self> {
        match raw {
            "active" => Ok(Self::Active),
            "stale" => Ok(Self::Stale),
            "superseded" => Ok(Self::Superseded),
            "expired" => Ok(Self::Expired),
            other => Err(Error::InvalidFrontmatter(format!(
                "unknown status: {other}"
            ))),
        }
    }
}

/// Optional verification targets and last-verified metadata for a memory entry.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifySpec {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub symbols: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verified_at: Option<Timestamp>,
}

impl VerifySpec {
    /// Returns `true` when no verification fields are populated.
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
            && self.symbols.is_empty()
            && self.commit.is_none()
            && self.verified_at.is_none()
    }

    /// Returns `true` when at least one deterministic verification check is configured.
    pub fn has_checks(&self) -> bool {
        !self.paths.is_empty() || !self.symbols.is_empty() || self.commit.is_some()
    }
}

/// YAML frontmatter stored at the top of a memory Markdown file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frontmatter {
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub kind: MemoryKind,
    #[serde(default)]
    pub status: MemoryStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    pub updated_at: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<Timestamp>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    #[serde(default, skip_serializing_if = "VerifySpec::is_empty")]
    pub verify: VerifySpec,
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
    /// Returns `true` when `expires_at` is set and `now` is at or past that instant.
    pub fn is_expired(&self, now: Timestamp) -> bool {
        self.frontmatter
            .expires_at
            .is_some_and(|expires_at| now >= expires_at)
    }

    /// Returns [`MemoryStatus::Expired`] when active and past expiration, or the stored status.
    pub fn effective_status(&self, now: Timestamp) -> MemoryStatus {
        if self.frontmatter.status == MemoryStatus::Active && self.is_expired(now) {
            MemoryStatus::Expired
        } else {
            self.frontmatter.status
        }
    }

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
    pub ttl: Option<String>,
    pub tags: Vec<String>,
    pub verify: VerifySpec,
}

/// Partial update applied to an existing memory entry.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MemoryPatch {
    pub name: Option<String>,
    pub description: Option<String>,
    pub kind: Option<MemoryKind>,
    pub status: Option<MemoryStatus>,
    pub body: Option<String>,
    pub ttl: Option<Option<String>>,
    pub tags: Option<Vec<String>>,
    pub verify_paths: Option<Vec<String>>,
    pub verify_symbols: Option<Vec<String>>,
    pub verified_commit: Option<Option<String>>,
    pub verified_at: Option<Option<Timestamp>>,
}

/// Aggregate counts of memories grouped by effective [`MemoryStatus`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct StatusCounts {
    pub(crate) active: usize,
    pub(crate) stale: usize,
    pub(crate) superseded: usize,
    pub(crate) expired: usize,
}

impl StatusCounts {
    pub(crate) fn from_memories(memories: &[Memory], now: Timestamp) -> Self {
        let mut counts = Self::default();
        for memory in memories {
            counts.record(memory.effective_status(now));
        }
        counts
    }

    pub(crate) const fn total(self) -> usize {
        self.active + self.stale + self.superseded + self.expired
    }

    pub(crate) const fn record(&mut self, status: MemoryStatus) {
        match status {
            MemoryStatus::Active => self.active += 1,
            MemoryStatus::Stale => self.stale += 1,
            MemoryStatus::Superseded => self.superseded += 1,
            MemoryStatus::Expired => self.expired += 1,
        }
    }
}

/// Parses a positive duration string in `<n>h`, `<n>d`, or `<n>w` format.
pub fn parse_ttl(input: &str) -> Result<SignedDuration> {
    let trimmed = input.trim();
    let (digits, multiplier): (&str, u64) = if let Some(digits) = trimmed.strip_suffix('h') {
        (digits, 3_600)
    } else if let Some(digits) = trimmed.strip_suffix('d') {
        (digits, 86_400)
    } else if let Some(digits) = trimmed.strip_suffix('w') {
        (digits, 604_800)
    } else {
        return Err(Error::InvalidTtl(input.to_owned()));
    };

    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(Error::InvalidTtl(input.to_owned()));
    }

    let value: u64 = digits
        .parse()
        .map_err(|_| Error::InvalidTtl(input.to_owned()))?;
    if value == 0 {
        return Err(Error::InvalidTtl(input.to_owned()));
    }

    let secs = value
        .checked_mul(multiplier)
        .and_then(|total| i64::try_from(total).ok())
        .ok_or_else(|| Error::InvalidTtl(input.to_owned()))?;

    Ok(SignedDuration::from_secs(secs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_status_transitions_active_to_expired_at_boundary() {
        let updated: Timestamp = "2026-01-01T00:00:00Z".parse().unwrap();
        let expires_at: Timestamp = "2026-01-02T00:00:00Z".parse().unwrap();
        let before: Timestamp = "2026-01-01T23:59:59Z".parse().unwrap();
        let memory = Memory {
            slug: "ephemeral-note".to_owned(),
            scope: MemoryScope::Project,
            frontmatter: Frontmatter {
                name: "Ephemeral note".to_owned(),
                description: "Expires after one day".to_owned(),
                kind: MemoryKind::Project,
                status: MemoryStatus::Active,
                tags: Vec::new(),
                updated_at: updated,
                expires_at: Some(expires_at),
                superseded_by: None,
                verify: VerifySpec::default(),
            },
            body: String::new(),
        };

        assert!(!memory.is_expired(before));
        assert_eq!(memory.effective_status(before), MemoryStatus::Active);
        assert!(memory.is_expired(expires_at));
        assert_eq!(memory.effective_status(expires_at), MemoryStatus::Expired);

        for status in [MemoryStatus::Stale, MemoryStatus::Superseded] {
            let mut non_active = memory.clone();
            non_active.frontmatter.status = status;

            assert_eq!(non_active.effective_status(expires_at), status);
        }
    }

    #[test]
    fn parse_ttl_supports_hours_days_and_weeks() {
        let cases = [
            ("1h", 3_600),
            ("12h", 43_200),
            ("7d", 604_800),
            ("2w", 1_209_600),
            (" 3d ", 259_200),
        ];

        for (input, expected_secs) in cases {
            let duration = parse_ttl(input).unwrap_or_else(|err| {
                panic!("expected `{input}` to parse, got error: {err}");
            });

            assert_eq!(
                duration,
                SignedDuration::from_secs(expected_secs),
                "unexpected duration for `{input}`"
            );
        }
    }

    #[test]
    fn parse_ttl_rejects_zero_non_ascii_and_invalid_formats() {
        let cases = [
            "",
            "0h",
            "0d",
            "0w",
            "-1d",
            "+2h",
            "5m",
            "10s",
            "abc",
            "d",
            "🔥",
            "1日",
            "日本語",
            "18446744073709551615h",
            "999999999999999999999w",
        ];

        for input in cases {
            let result = parse_ttl(input);

            assert!(
                matches!(result, Err(Error::InvalidTtl(_))),
                "expected InvalidTtl for `{input}`, got {result:?}"
            );
        }
    }
}
