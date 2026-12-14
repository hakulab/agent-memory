//! Shared memory tool specifications and dispatcher for MCP and plugin hosts.

mod handlers;
#[cfg(test)]
mod tests;

use std::fmt;
use std::path::Path;

use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;

use self::handlers::{
    handle_index, handle_list, handle_read, handle_search, handle_supersede, handle_verify,
    handle_write,
};
use crate::error::{Error, Result};
use crate::model::{MemoryKind, MemoryScope, MemoryStatus};
use crate::paths::PathEnv;

/// Declarative specification for a memory tool exposed to agent hosts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolSpec {
    pub name: &'static str,
    pub description: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_arg: Option<&'static str>,
    pub input_schema: Value,
}

/// Outcome returned by a dispatched memory tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolResult {
    pub content: String,
    pub is_error: bool,
    pub display: Option<String>,
}

impl ToolResult {
    pub(super) fn json<T: Serialize>(value: &T, display: impl Into<String>) -> Result<Self> {
        let content = serde_json::to_string_pretty(value)?;
        Ok(Self {
            content,
            is_error: false,
            display: Some(display.into()),
        })
    }

    pub(super) fn runtime_error(err: &Error) -> Self {
        Self {
            content: err.to_string(),
            is_error: true,
            display: None,
        }
    }
}

/// Protocol-level error when a tool name or argument payload is invalid.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ToolDispatchError {
    /// Requested tool name is not registered.
    #[error("unknown tool: {0}")]
    UnknownTool(String),

    /// Tool arguments failed JSON deserialization or validation.
    #[error("invalid arguments: {0}")]
    InvalidArguments(String),
}

/// Execution context shared by all memory tool handlers.
#[derive(Debug, Clone, Copy)]
pub struct ToolContext<'a> {
    pub cwd: &'a Path,
    pub env: &'a PathEnv,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum ScopeFilter {
    Project,
    User,
    #[default]
    All,
}

impl ScopeFilter {
    pub(super) fn scopes(self) -> Vec<MemoryScope> {
        match self {
            Self::Project => vec![MemoryScope::Project],
            Self::User => vec![MemoryScope::User],
            Self::All => vec![MemoryScope::Project, MemoryScope::User],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum IndexAction {
    #[default]
    Read,
    Sync,
    Rebuild,
}

impl fmt::Display for IndexAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Read => f.write_str("read"),
            Self::Sync => f.write_str("sync"),
            Self::Rebuild => f.write_str("rebuild"),
        }
    }
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(super) struct ListToolArgs {
    /// Scope to list: project, user, or all.
    #[serde(default)]
    pub(super) scope: ScopeFilter,
    /// Filter by memory kind.
    pub(super) kind: Option<MemoryKind>,
    /// Filter by exact effective status.
    pub(super) status: Option<MemoryStatus>,
    /// Include stale memories when status is not specified.
    #[serde(default)]
    pub(super) include_stale: bool,
    /// Include superseded memories when status is not specified.
    #[serde(default)]
    pub(super) include_superseded: bool,
    /// Include expired memories when status is not specified.
    #[serde(default)]
    pub(super) include_expired: bool,
    /// Maximum number of memories to return.
    pub(super) limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct ReadToolArgs {
    /// Memory slug to read.
    pub(super) slug: String,
    /// Optional scope when the slug exists in both scopes.
    pub(super) scope: Option<MemoryScope>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct WriteToolArgs {
    /// Target memory slug. Derived from name when omitted.
    pub(super) slug: Option<String>,
    /// Human-readable memory title. Required when creating.
    pub(super) name: Option<String>,
    /// Short summary for index and search. Required when creating.
    pub(super) description: Option<String>,
    /// Memory category. Defaults to `semantic` when creating, or keeps the existing kind.
    pub(super) kind: Option<MemoryKind>,
    /// Storage scope. Defaults to `project`.
    pub(super) scope: Option<MemoryScope>,
    /// Markdown body content.
    pub(super) body: Option<String>,
    /// Expiration duration such as 24h, 7d, or 2w.
    pub(super) ttl: Option<String>,
    /// Remove TTL and expiration when updating an existing memory.
    #[serde(default)]
    pub(super) clear_ttl: bool,
    /// Tags attached to the memory.
    pub(super) tags: Option<Vec<String>>,
    /// Source references supporting the memory.
    pub(super) sources: Option<Vec<String>>,
    /// Repository-relative paths checked by `memory_verify`.
    pub(super) verify_paths: Option<Vec<String>>,
    /// Fixed symbol strings checked by `memory_verify`.
    pub(super) verify_symbols: Option<Vec<String>>,
    /// Git commit SHA at which the memory was verified.
    pub(super) verified_commit: Option<String>,
    /// Update an existing memory with the same slug instead of failing.
    #[serde(default)]
    pub(super) overwrite: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct SupersedeToolArgs {
    /// Slug of the existing memory to supersede.
    pub(super) old_slug: String,
    /// Scope containing the memory to supersede. Defaults to `project`.
    pub(super) scope: Option<MemoryScope>,
    /// Replacement slug. Derived from name when omitted.
    pub(super) slug: Option<String>,
    /// Title of the replacement memory.
    pub(super) name: String,
    /// Short summary of the replacement memory.
    pub(super) description: String,
    /// Category of the replacement memory. Defaults to `semantic`.
    pub(super) kind: Option<MemoryKind>,
    /// Markdown body of the replacement memory.
    pub(super) body: Option<String>,
    /// Optional expiration duration such as 7d or 2w.
    pub(super) ttl: Option<String>,
    /// Tags attached to the replacement memory.
    #[serde(default)]
    pub(super) tags: Vec<String>,
    /// Source references for the replacement memory.
    #[serde(default)]
    pub(super) sources: Vec<String>,
    /// Repository-relative paths checked by `memory_verify`.
    #[serde(default)]
    pub(super) verify_paths: Vec<String>,
    /// Fixed symbol strings checked by `memory_verify`.
    #[serde(default)]
    pub(super) verify_symbols: Vec<String>,
    /// Git commit SHA at which the replacement was verified.
    pub(super) verified_commit: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct SearchToolArgs {
    /// Search query string. Empty string browses by recency.
    pub(super) query: String,
    /// Scope to search: project, user, or all.
    #[serde(default)]
    pub(super) scope: ScopeFilter,
    /// Filter by memory kind.
    pub(super) kind: Option<MemoryKind>,
    /// Require all listed tags to be present.
    #[serde(default)]
    pub(super) tags: Vec<String>,
    /// Include stale memories in results.
    #[serde(default)]
    pub(super) include_stale: bool,
    /// Include superseded memories in results.
    #[serde(default)]
    pub(super) include_superseded: bool,
    /// Include expired memories in results.
    #[serde(default)]
    pub(super) include_expired: bool,
    /// Maximum number of hits to return.
    pub(super) limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub(super) struct VerifyToolArgs {
    /// Verify a single memory by slug.
    pub(super) slug: Option<String>,
    /// Restrict verification to a single scope.
    pub(super) scope: Option<MemoryScope>,
    /// Persist stale status on drifted entries and update `last_verified` on clean entries.
    #[serde(default)]
    pub(super) mark_stale: bool,
    /// Update `verified_commit` to HEAD on clean entries when `mark_stale` is true.
    #[serde(default)]
    pub(super) refresh_commit: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub(super) struct IndexToolArgs {
    /// Action to perform: read, sync, or rebuild.
    #[serde(default)]
    pub(super) action: IndexAction,
    /// Scope whose MEMORY.md is read or rebuilt.
    #[serde(default = "default_project_scope_filter")]
    pub(super) scope: ScopeFilter,
}

/// Returns the ordered specifications for all 7 shared memory tools.
pub fn tool_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            name: "memory_list",
            description: "List memories filtered by scope, kind, and status.",
            display_arg: Some("scope"),
            input_schema: input_schema::<ListToolArgs>(),
        },
        ToolSpec {
            name: "memory_read",
            description: "Read a single memory by slug with frontmatter and body.",
            display_arg: Some("slug"),
            input_schema: input_schema::<ReadToolArgs>(),
        },
        ToolSpec {
            name: "memory_write",
            description: "Create a memory or update an existing one when overwrite is true, then sync the search index.",
            display_arg: Some("slug"),
            input_schema: input_schema::<WriteToolArgs>(),
        },
        ToolSpec {
            name: "memory_supersede",
            description: "Mark an existing memory superseded and create its linked replacement, then sync the search index.",
            display_arg: Some("old_slug"),
            input_schema: input_schema::<SupersedeToolArgs>(),
        },
        ToolSpec {
            name: "memory_search",
            description: "Incrementally sync and search the SQLite FTS5 memory index with BM25 ranking.",
            display_arg: Some("query"),
            input_schema: input_schema::<SearchToolArgs>(),
        },
        ToolSpec {
            name: "memory_verify",
            description: "Verify memory paths, commits, and symbols against the repository.",
            display_arg: Some("slug"),
            input_schema: input_schema::<VerifyToolArgs>(),
        },
        ToolSpec {
            name: "memory_index",
            description: "Read MEMORY.md or sync or rebuild MEMORY.md and the SQLite FTS5 search cache.",
            display_arg: Some("action"),
            input_schema: input_schema::<IndexToolArgs>(),
        },
    ]
}

/// Dispatches a memory tool invocation by `name` with JSON `args`.
///
/// Unknown tools and malformed argument payloads return [`ToolDispatchError`]. Runtime store,
/// index, and verification failures are returned as `Ok(ToolResult { is_error: true, .. })`.
pub fn dispatch(
    ctx: &ToolContext<'_>,
    name: &str,
    args: Value,
) -> std::result::Result<ToolResult, ToolDispatchError> {
    match name {
        "memory_list" => {
            let parsed: ListToolArgs = parse_args(args)?;
            Ok(wrap_runtime(handle_list(ctx, &parsed)))
        }
        "memory_read" => {
            let parsed: ReadToolArgs = parse_args(args)?;
            Ok(wrap_runtime(handle_read(ctx, &parsed)))
        }
        "memory_write" => {
            let parsed: WriteToolArgs = parse_args(args)?;
            handle_write(ctx, parsed)
        }
        "memory_supersede" => {
            let parsed: SupersedeToolArgs = parse_args(args)?;
            Ok(wrap_runtime(handle_supersede(ctx, parsed)))
        }
        "memory_search" => {
            let parsed: SearchToolArgs = parse_args(args)?;
            Ok(wrap_runtime(handle_search(ctx, parsed)))
        }
        "memory_verify" => {
            let parsed: VerifyToolArgs = parse_args(args)?;
            Ok(wrap_runtime(handle_verify(ctx, parsed)))
        }
        "memory_index" => {
            let parsed: IndexToolArgs = parse_args(args)?;
            Ok(wrap_runtime(handle_index(ctx, &parsed)))
        }
        _ => Err(ToolDispatchError::UnknownTool(name.to_owned())),
    }
}

const fn default_project_scope_filter() -> ScopeFilter {
    ScopeFilter::Project
}

fn input_schema<T: JsonSchema>() -> Value {
    let settings = SchemaSettings::draft2020_12().with(|s| {
        s.inline_subschemas = true;
        s.meta_schema = None;
    });
    let mut schema = settings.into_generator().into_root_schema_for::<T>();
    schema.remove("title");
    schema.remove("description");
    schema.to_value()
}

fn parse_args<T: DeserializeOwned>(args: Value) -> std::result::Result<T, ToolDispatchError> {
    let normalized = if args.is_null() { json!({}) } else { args };
    serde_json::from_value(normalized)
        .map_err(|err| ToolDispatchError::InvalidArguments(err.to_string()))
}

pub(super) fn wrap_runtime(result: Result<ToolResult>) -> ToolResult {
    match result {
        Ok(res) => res,
        Err(err) => ToolResult::runtime_error(&err),
    }
}
