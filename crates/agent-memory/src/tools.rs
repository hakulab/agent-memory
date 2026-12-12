//! Shared memory tool specifications and dispatcher for MCP and plugin hosts.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;

use crate::error::{Error, Result};
use crate::fs_util::resolve_repo_root;
use crate::index::{MemoryIndex, SearchQuery, SyncReport};
use crate::markdown::{slugify, validate_slug};
use crate::model::{Memory, MemoryKind, MemoryPatch, MemoryScope, MemoryStatus, NewMemory};
use crate::paths::{PathEnv, StorePaths};
use crate::store::Store;
use crate::verify::{VerifyOptions, verify_store};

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
    fn json<T: Serialize>(value: &T, display: impl Into<String>) -> Result<Self> {
        let content = serde_json::to_string_pretty(value)?;
        Ok(Self {
            content,
            is_error: false,
            display: Some(display.into()),
        })
    }

    fn runtime_error(err: &Error) -> Self {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ScopeFilter {
    Project,
    User,
    #[default]
    All,
}

impl ScopeFilter {
    fn scopes(self) -> Vec<MemoryScope> {
        match self {
            Self::Project => vec![MemoryScope::Project],
            Self::User => vec![MemoryScope::User],
            Self::All => vec![MemoryScope::Project, MemoryScope::User],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum IndexAction {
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

#[derive(Debug, Default, Deserialize)]
struct ListToolArgs {
    #[serde(default)]
    scope: ScopeFilter,
    kind: Option<MemoryKind>,
    status: Option<MemoryStatus>,
    #[serde(default)]
    include_stale: bool,
    #[serde(default)]
    include_superseded: bool,
    #[serde(default)]
    include_expired: bool,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
struct ReadToolArgs {
    slug: String,
    scope: Option<MemoryScope>,
}

#[derive(Debug, Deserialize)]
struct WriteToolArgs {
    slug: Option<String>,
    name: Option<String>,
    description: Option<String>,
    kind: Option<MemoryKind>,
    scope: Option<MemoryScope>,
    body: Option<String>,
    ttl: Option<String>,
    #[serde(default)]
    clear_ttl: bool,
    tags: Option<Vec<String>>,
    sources: Option<Vec<String>>,
    verify_paths: Option<Vec<String>>,
    verify_symbols: Option<Vec<String>>,
    verified_commit: Option<String>,
    #[serde(default)]
    overwrite: bool,
}

#[derive(Debug, Deserialize)]
struct SupersedeToolArgs {
    old_slug: String,
    scope: Option<MemoryScope>,
    slug: Option<String>,
    name: String,
    description: String,
    kind: Option<MemoryKind>,
    body: Option<String>,
    ttl: Option<String>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    sources: Vec<String>,
    #[serde(default)]
    verify_paths: Vec<String>,
    #[serde(default)]
    verify_symbols: Vec<String>,
    verified_commit: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SearchToolArgs {
    query: String,
    #[serde(default)]
    scope: ScopeFilter,
    kind: Option<MemoryKind>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    include_stale: bool,
    #[serde(default)]
    include_superseded: bool,
    #[serde(default)]
    include_expired: bool,
    limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
struct VerifyToolArgs {
    slug: Option<String>,
    scope: Option<MemoryScope>,
    #[serde(default)]
    mark_stale: bool,
    #[serde(default)]
    refresh_commit: bool,
}

#[derive(Debug, Deserialize)]
struct IndexToolArgs {
    #[serde(default)]
    action: IndexAction,
    #[serde(default = "default_project_scope_filter")]
    scope: ScopeFilter,
}

const fn default_project_scope_filter() -> ScopeFilter {
    ScopeFilter::Project
}

#[derive(Debug, Serialize)]
struct MemorySummary {
    id: String,
    slug: String,
    scope: MemoryScope,
    kind: MemoryKind,
    status: MemoryStatus,
    name: String,
    description: String,
    tags: Vec<String>,
    updated_at: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires: Option<Timestamp>,
}

#[derive(Debug, Serialize)]
struct SupersedeToolOutput {
    superseded: Memory,
    replacement: Memory,
}

#[derive(Debug, Serialize)]
struct IndexReadScope {
    scope: MemoryScope,
    path: PathBuf,
    exists: bool,
    content: String,
}

#[derive(Debug, Serialize)]
struct IndexReadOutput {
    action: IndexAction,
    scopes: Vec<IndexReadScope>,
}

#[derive(Debug, Serialize)]
struct IndexSyncOutput {
    action: IndexAction,
    sync: SyncReport,
    memory_md_paths: Vec<PathBuf>,
}

/// Returns the ordered specifications for all 7 shared memory tools.
pub fn tool_specs() -> Vec<ToolSpec> {
    vec![
        memory_list_spec(),
        memory_read_spec(),
        memory_write_spec(),
        memory_supersede_spec(),
        memory_search_spec(),
        memory_verify_spec(),
        memory_index_spec(),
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

fn memory_list_spec() -> ToolSpec {
    ToolSpec {
        name: "memory_list",
        description: "List memories filtered by scope, kind, and status.",
        display_arg: Some("scope"),
        input_schema: json!({
            "type": "object",
            "properties": {
                "scope": {
                    "type": "string",
                    "enum": ["project", "user", "all"],
                    "default": "all",
                    "description": "Scope to list: project, user, or all."
                },
                "kind": {
                    "type": "string",
                    "enum": ["semantic", "episodic", "feedback", "reference"],
                    "description": "Filter by memory kind."
                },
                "status": {
                    "type": "string",
                    "enum": ["active", "stale", "superseded", "expired"],
                    "description": "Filter by exact effective status."
                },
                "include_stale": {
                    "type": "boolean",
                    "default": false,
                    "description": "Include stale memories when status is not specified."
                },
                "include_superseded": {
                    "type": "boolean",
                    "default": false,
                    "description": "Include superseded memories when status is not specified."
                },
                "include_expired": {
                    "type": "boolean",
                    "default": false,
                    "description": "Include expired memories when status is not specified."
                },
                "limit": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Maximum number of memories to return."
                }
            }
        }),
    }
}

fn memory_read_spec() -> ToolSpec {
    ToolSpec {
        name: "memory_read",
        description: "Read a single memory by slug with frontmatter and body.",
        display_arg: Some("slug"),
        input_schema: json!({
            "type": "object",
            "properties": {
                "slug": {
                    "type": "string",
                    "description": "Memory slug to read."
                },
                "scope": {
                    "type": "string",
                    "enum": ["project", "user"],
                    "description": "Optional scope when the slug exists in both scopes."
                }
            },
            "required": ["slug"]
        }),
    }
}

fn memory_write_spec() -> ToolSpec {
    ToolSpec {
        name: "memory_write",
        description: "Create a memory or update an existing one when overwrite is true, then sync the search index.",
        display_arg: Some("slug"),
        input_schema: json!({
            "type": "object",
            "properties": {
                "slug": {
                    "type": "string",
                    "description": "Target memory slug. Derived from name when omitted."
                },
                "name": {
                    "type": "string",
                    "description": "Human-readable memory title. Required when creating."
                },
                "description": {
                    "type": "string",
                    "description": "Short summary for index and search. Required when creating."
                },
                "kind": {
                    "type": "string",
                    "enum": ["semantic", "episodic", "feedback", "reference"],
                    "default": "semantic",
                    "description": "Memory category."
                },
                "scope": {
                    "type": "string",
                    "enum": ["project", "user"],
                    "default": "project",
                    "description": "Storage scope."
                },
                "body": {
                    "type": "string",
                    "description": "Markdown body content."
                },
                "ttl": {
                    "type": "string",
                    "description": "Expiration duration such as 24h, 7d, or 2w."
                },
                "clear_ttl": {
                    "type": "boolean",
                    "default": false,
                    "description": "Remove TTL and expiration when updating an existing memory."
                },
                "tags": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Tags attached to the memory."
                },
                "sources": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Source references supporting the memory."
                },
                "verify_paths": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Repository-relative paths checked by memory_verify."
                },
                "verify_symbols": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Fixed symbol strings checked by memory_verify."
                },
                "verified_commit": {
                    "type": "string",
                    "description": "Git commit SHA at which the memory was verified."
                },
                "overwrite": {
                    "type": "boolean",
                    "default": false,
                    "description": "Update an existing memory with the same slug instead of failing."
                }
            }
        }),
    }
}

fn memory_supersede_spec() -> ToolSpec {
    ToolSpec {
        name: "memory_supersede",
        description: "Mark an existing memory superseded and create its linked replacement, then sync the search index.",
        display_arg: Some("old_slug"),
        input_schema: json!({
            "type": "object",
            "properties": {
                "old_slug": {
                    "type": "string",
                    "description": "Slug of the existing memory to supersede."
                },
                "scope": {
                    "type": "string",
                    "enum": ["project", "user"],
                    "default": "project",
                    "description": "Scope containing the memory to supersede."
                },
                "slug": {
                    "type": "string",
                    "description": "Replacement slug. Derived from name when omitted."
                },
                "name": {
                    "type": "string",
                    "description": "Title of the replacement memory."
                },
                "description": {
                    "type": "string",
                    "description": "Short summary of the replacement memory."
                },
                "kind": {
                    "type": "string",
                    "enum": ["semantic", "episodic", "feedback", "reference"],
                    "default": "semantic",
                    "description": "Category of the replacement memory."
                },
                "body": {
                    "type": "string",
                    "description": "Markdown body of the replacement memory."
                },
                "ttl": {
                    "type": "string",
                    "description": "Optional expiration duration such as 7d or 2w."
                },
                "tags": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Tags attached to the replacement memory."
                },
                "sources": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Source references for the replacement memory."
                },
                "verify_paths": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Repository-relative paths checked by memory_verify."
                },
                "verify_symbols": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Fixed symbol strings checked by memory_verify."
                },
                "verified_commit": {
                    "type": "string",
                    "description": "Git commit SHA at which the replacement was verified."
                }
            },
            "required": ["old_slug", "name", "description"]
        }),
    }
}

fn memory_search_spec() -> ToolSpec {
    ToolSpec {
        name: "memory_search",
        description: "Incrementally sync and search the SQLite FTS5 memory index with BM25 ranking.",
        display_arg: Some("query"),
        input_schema: json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Search query string. Empty string browses by recency."
                },
                "scope": {
                    "type": "string",
                    "enum": ["project", "user", "all"],
                    "default": "all",
                    "description": "Scope to search: project, user, or all."
                },
                "kind": {
                    "type": "string",
                    "enum": ["semantic", "episodic", "feedback", "reference"],
                    "description": "Filter by memory kind."
                },
                "tags": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Require all listed tags to be present."
                },
                "include_stale": {
                    "type": "boolean",
                    "default": false,
                    "description": "Include stale memories in results."
                },
                "include_superseded": {
                    "type": "boolean",
                    "default": false,
                    "description": "Include superseded memories in results."
                },
                "include_expired": {
                    "type": "boolean",
                    "default": false,
                    "description": "Include expired memories in results."
                },
                "limit": {
                    "type": "integer",
                    "minimum": 0,
                    "description": "Maximum number of hits to return."
                }
            },
            "required": ["query"]
        }),
    }
}

fn memory_verify_spec() -> ToolSpec {
    ToolSpec {
        name: "memory_verify",
        description: "Verify memory paths, commits, and symbols against the repository.",
        display_arg: Some("slug"),
        input_schema: json!({
            "type": "object",
            "properties": {
                "slug": {
                    "type": "string",
                    "description": "Verify a single memory by slug."
                },
                "scope": {
                    "type": "string",
                    "enum": ["project", "user"],
                    "description": "Restrict verification to a single scope."
                },
                "mark_stale": {
                    "type": "boolean",
                    "default": false,
                    "description": "Persist stale status on drifted entries and update last_verified on clean entries."
                },
                "refresh_commit": {
                    "type": "boolean",
                    "default": false,
                    "description": "Update verified_commit to HEAD on clean entries when mark_stale is true."
                }
            }
        }),
    }
}

fn memory_index_spec() -> ToolSpec {
    ToolSpec {
        name: "memory_index",
        description: "Read MEMORY.md or sync or rebuild MEMORY.md and the SQLite FTS5 search cache.",
        display_arg: Some("action"),
        input_schema: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["read", "sync", "rebuild"],
                    "default": "read",
                    "description": "Action to perform: read, sync, or rebuild."
                },
                "scope": {
                    "type": "string",
                    "enum": ["project", "user", "all"],
                    "default": "project",
                    "description": "Scope whose MEMORY.md is read or rebuilt."
                }
            }
        }),
    }
}

fn parse_args<T: DeserializeOwned>(args: Value) -> std::result::Result<T, ToolDispatchError> {
    let normalized = if args.is_null() { json!({}) } else { args };
    serde_json::from_value(normalized)
        .map_err(|err| ToolDispatchError::InvalidArguments(err.to_string()))
}

fn wrap_runtime(result: Result<ToolResult>) -> ToolResult {
    match result {
        Ok(res) => res,
        Err(err) => ToolResult::runtime_error(&err),
    }
}

fn handle_list(ctx: &ToolContext<'_>, args: &ListToolArgs) -> Result<ToolResult> {
    let paths = StorePaths::resolve(ctx.cwd, ctx.env)?;
    let store = Store::from_paths(paths);
    let now = Timestamp::now();

    let memories = match args.scope {
        ScopeFilter::Project => store.list(MemoryScope::Project)?,
        ScopeFilter::User => store.list(MemoryScope::User)?,
        ScopeFilter::All => store.list_all()?,
    };

    let mut items: Vec<MemorySummary> = memories
        .into_iter()
        .filter_map(|memory| {
            let eff = memory.effective_status(now);
            let status_ok = match args.status {
                Some(target) => eff == target,
                None => match eff {
                    MemoryStatus::Active => true,
                    MemoryStatus::Stale => args.include_stale,
                    MemoryStatus::Superseded => args.include_superseded,
                    MemoryStatus::Expired => args.include_expired,
                },
            };
            if !status_ok {
                return None;
            }
            if let Some(kind) = args.kind
                && memory.frontmatter.kind != kind
            {
                return None;
            }
            Some(MemorySummary {
                id: memory.frontmatter.id,
                slug: memory.slug,
                scope: memory.frontmatter.scope,
                kind: memory.frontmatter.kind,
                status: eff,
                name: memory.frontmatter.name,
                description: memory.frontmatter.description,
                tags: memory.frontmatter.tags,
                updated_at: memory.frontmatter.updated_at,
                expires: memory.frontmatter.expires,
            })
        })
        .collect();

    if let Some(limit) = args.limit {
        items.truncate(limit);
    }

    let count = items.len();
    ToolResult::json(&items, format!("{count} memories"))
}

fn handle_read(ctx: &ToolContext<'_>, args: &ReadToolArgs) -> Result<ToolResult> {
    let paths = StorePaths::resolve(ctx.cwd, ctx.env)?;
    let store = Store::from_paths(paths);
    let scope = match args.scope {
        Some(scope) => scope,
        None => store.resolve_slug_scope(&args.slug)?,
    };
    let memory = store.get(scope, &args.slug)?;
    ToolResult::json(&memory, format!("{scope}/{}", memory.slug))
}

fn handle_write(
    ctx: &ToolContext<'_>,
    args: WriteToolArgs,
) -> std::result::Result<ToolResult, ToolDispatchError> {
    if args.ttl.is_some() && args.clear_ttl {
        return Err(ToolDispatchError::InvalidArguments(
            "`ttl` and `clear_ttl` cannot both be set".to_owned(),
        ));
    }

    let slug = match (&args.slug, &args.name) {
        (Some(slug), _) => slug.clone(),
        (None, Some(name)) => slugify(name),
        (None, None) => {
            return Err(ToolDispatchError::InvalidArguments(
                "either `slug` or `name` is required".to_owned(),
            ));
        }
    };

    let scope = args.scope.unwrap_or(MemoryScope::Project);
    let paths = match StorePaths::resolve(ctx.cwd, ctx.env) {
        Ok(paths) => paths,
        Err(err) => return Ok(ToolResult::runtime_error(&err)),
    };

    if let Err(err) = validate_slug(&slug) {
        return Ok(ToolResult::runtime_error(&err));
    }

    let exists = paths.memory_file(scope, &slug).exists();
    if exists && !args.overwrite {
        return Ok(ToolResult::runtime_error(&Error::AlreadyExists(slug)));
    }
    if args.overwrite && exists {
        return Ok(wrap_runtime(write_update(&paths, scope, &slug, args)));
    }

    let Some(name) = args.name else {
        return Err(ToolDispatchError::InvalidArguments(
            "`name` is required when creating a new memory".to_owned(),
        ));
    };
    let Some(description) = args.description else {
        return Err(ToolDispatchError::InvalidArguments(
            "`description` is required when creating a new memory".to_owned(),
        ));
    };

    let input = NewMemory {
        slug: Some(slug),
        name,
        description,
        kind: args.kind.unwrap_or(MemoryKind::Semantic),
        scope,
        body: args.body.unwrap_or_default(),
        ttl: args.ttl,
        tags: args.tags.unwrap_or_default(),
        sources: args.sources.unwrap_or_default(),
        verify_paths: args.verify_paths.unwrap_or_default(),
        verify_symbols: args.verify_symbols.unwrap_or_default(),
        verified_commit: args.verified_commit,
    };

    Ok(wrap_runtime(write_create(&paths, input)))
}

fn write_update(
    paths: &StorePaths,
    scope: MemoryScope,
    slug: &str,
    args: WriteToolArgs,
) -> Result<ToolResult> {
    let store = Store::open(paths.clone())?;
    let ttl = if args.clear_ttl {
        Some(None)
    } else {
        args.ttl.map(Some)
    };
    let patch = MemoryPatch {
        name: args.name,
        description: args.description,
        kind: args.kind,
        body: args.body,
        ttl,
        tags: args.tags,
        sources: args.sources,
        verify_paths: args.verify_paths,
        verify_symbols: args.verify_symbols,
        verified_commit: args.verified_commit.map(Some),
        ..MemoryPatch::default()
    };
    let memory = store.update(scope, slug, patch)?;
    sync_search_index(paths)?;
    ToolResult::json(&memory, format!("updated {scope}/{}", memory.slug))
}

fn write_create(paths: &StorePaths, input: NewMemory) -> Result<ToolResult> {
    let store = Store::open(paths.clone())?;
    let memory = store.create(input)?;
    sync_search_index(paths)?;
    ToolResult::json(
        &memory,
        format!("wrote {}/{}", memory.frontmatter.scope, memory.slug),
    )
}

fn handle_supersede(ctx: &ToolContext<'_>, args: SupersedeToolArgs) -> Result<ToolResult> {
    let scope = args.scope.unwrap_or(MemoryScope::Project);
    let paths = StorePaths::resolve(ctx.cwd, ctx.env)?;
    let store = Store::open(paths.clone())?;

    let replacement = NewMemory {
        slug: args.slug,
        name: args.name,
        description: args.description,
        kind: args.kind.unwrap_or(MemoryKind::Semantic),
        scope,
        body: args.body.unwrap_or_default(),
        ttl: args.ttl,
        tags: args.tags,
        sources: args.sources,
        verify_paths: args.verify_paths,
        verify_symbols: args.verify_symbols,
        verified_commit: args.verified_commit,
    };

    let (superseded, replacement) = store.supersede(scope, &args.old_slug, replacement)?;
    sync_search_index(&paths)?;

    let display = format!("{} -> {}", superseded.slug, replacement.slug);
    ToolResult::json(
        &SupersedeToolOutput {
            superseded,
            replacement,
        },
        display,
    )
}

fn handle_search(ctx: &ToolContext<'_>, args: SearchToolArgs) -> Result<ToolResult> {
    let paths = StorePaths::resolve(ctx.cwd, ctx.env)?;
    let mut index = MemoryIndex::open(&paths.cache_db)?;
    index.sync(&paths)?;

    let scopes = match args.scope {
        ScopeFilter::Project => vec![MemoryScope::Project],
        ScopeFilter::User => vec![MemoryScope::User],
        ScopeFilter::All => Vec::new(),
    };
    let query = SearchQuery {
        text: args.query,
        scopes,
        kinds: args.kind.into_iter().collect(),
        tags: args.tags,
        include_stale: args.include_stale,
        include_superseded: args.include_superseded,
        include_expired: args.include_expired,
        limit: args.limit,
        now: None,
    };
    let hits = index.search(&query)?;
    let count = hits.len();
    ToolResult::json(&hits, format!("{count} hits"))
}

fn handle_verify(ctx: &ToolContext<'_>, args: VerifyToolArgs) -> Result<ToolResult> {
    let paths = StorePaths::resolve(ctx.cwd, ctx.env)?;
    let store = if args.mark_stale {
        Store::open(paths)?
    } else {
        Store::from_paths(paths)
    };
    let repo_root = resolve_repo_root(ctx.cwd);
    let report = verify_store(
        &store,
        &VerifyOptions {
            repo_root,
            scope: args.scope,
            slug: args.slug,
            apply: args.mark_stale,
            refresh_commit: args.refresh_commit,
            now: Timestamp::now(),
        },
    )?;

    let display = format!(
        "checked={} clean={} drifted={}",
        report.checked, report.clean, report.drifted
    );
    ToolResult::json(&report, display)
}

fn handle_index(ctx: &ToolContext<'_>, args: &IndexToolArgs) -> Result<ToolResult> {
    let paths = StorePaths::resolve(ctx.cwd, ctx.env)?;
    let scopes = args.scope.scopes();

    match args.action {
        IndexAction::Read => {
            let mut entries = Vec::with_capacity(scopes.len());
            for scope in scopes {
                let path = paths.memory_md(scope);
                let (exists, content) = match fs::read_to_string(&path) {
                    Ok(text) => (true, text),
                    Err(err) if err.kind() == io::ErrorKind::NotFound => (false, String::new()),
                    Err(err) => return Err(err.into()),
                };
                entries.push(IndexReadScope {
                    scope,
                    path,
                    exists,
                    content,
                });
            }
            ToolResult::json(
                &IndexReadOutput {
                    action: IndexAction::Read,
                    scopes: entries,
                },
                "index read",
            )
        }
        IndexAction::Sync | IndexAction::Rebuild => {
            let store = Store::open(paths.clone())?;
            let mut memory_md_paths = Vec::with_capacity(scopes.len());
            for scope in scopes {
                memory_md_paths.push(store.rebuild_memory_md(scope)?);
            }

            let mut index = MemoryIndex::open(&paths.cache_db)?;
            let sync = if args.action == IndexAction::Rebuild {
                index.rebuild(&paths)?
            } else {
                index.sync(&paths)?
            };

            ToolResult::json(
                &IndexSyncOutput {
                    action: args.action,
                    sync,
                    memory_md_paths,
                },
                format!("index {}", args.action),
            )
        }
    }
}

fn sync_search_index(paths: &StorePaths) -> Result<()> {
    let mut index = MemoryIndex::open(&paths.cache_db)?;
    index.sync(paths)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{test_env, test_store};

    fn parse_result_json(result: &ToolResult) -> Value {
        assert!(
            !result.is_error,
            "unexpected tool error: {}",
            result.content
        );
        serde_json::from_str(&result.content).unwrap()
    }

    #[test]
    fn tool_specs_registers_all_seven_tools_in_order() {
        let specs = tool_specs();
        let names: Vec<&str> = specs.iter().map(|spec| spec.name).collect();

        assert_eq!(
            names,
            vec![
                "memory_list",
                "memory_read",
                "memory_write",
                "memory_supersede",
                "memory_search",
                "memory_verify",
                "memory_index",
            ]
        );
        assert!(
            specs
                .iter()
                .all(|spec| spec.input_schema["type"] == "object")
        );
    }

    #[test]
    fn memory_list_filters_by_scope_kind_status_and_limit() {
        let (temp, store) = test_store();
        let env = test_env(&temp);
        let ctx = ToolContext {
            cwd: temp.path(),
            env: &env,
        };
        store
            .create(NewMemory {
                slug: Some("alpha".to_owned()),
                name: "Alpha".to_owned(),
                description: "Active semantic".to_owned(),
                kind: MemoryKind::Semantic,
                scope: MemoryScope::Project,
                body: "Body\n".to_owned(),
                ttl: None,
                tags: Vec::new(),
                sources: Vec::new(),
                verify_paths: Vec::new(),
                verify_symbols: Vec::new(),
                verified_commit: None,
            })
            .unwrap();
        store
            .create(NewMemory {
                slug: Some("beta".to_owned()),
                name: "Beta".to_owned(),
                description: "Will be stale".to_owned(),
                kind: MemoryKind::Feedback,
                scope: MemoryScope::User,
                body: "Body\n".to_owned(),
                ttl: None,
                tags: Vec::new(),
                sources: Vec::new(),
                verify_paths: Vec::new(),
                verify_symbols: Vec::new(),
                verified_commit: None,
            })
            .unwrap();
        store
            .invalidate(MemoryScope::User, "beta", MemoryStatus::Stale)
            .unwrap();

        let active_only = parse_result_json(&dispatch(&ctx, "memory_list", Value::Null).unwrap());
        let project_only = parse_result_json(
            &dispatch(&ctx, "memory_list", json!({ "scope": "project" })).unwrap(),
        );
        let user_stale = parse_result_json(
            &dispatch(
                &ctx,
                "memory_list",
                json!({ "scope": "user", "kind": "feedback", "include_stale": true }),
            )
            .unwrap(),
        );
        let wrong_kind = parse_result_json(
            &dispatch(&ctx, "memory_list", json!({ "kind": "reference" })).unwrap(),
        );
        let with_stale = parse_result_json(
            &dispatch(
                &ctx,
                "memory_list",
                json!({ "scope": "all", "include_stale": true, "limit": 1 }),
            )
            .unwrap(),
        );
        let stale_only = parse_result_json(
            &dispatch(&ctx, "memory_list", json!({ "status": "stale" })).unwrap(),
        );

        assert_eq!(active_only.as_array().unwrap().len(), 1);
        assert_eq!(active_only[0]["slug"], "alpha");
        assert_eq!(project_only.as_array().unwrap().len(), 1);
        assert_eq!(project_only[0]["slug"], "alpha");
        assert_eq!(user_stale.as_array().unwrap().len(), 1);
        assert_eq!(user_stale[0]["slug"], "beta");
        assert_eq!(wrong_kind, json!([]));
        assert_eq!(with_stale.as_array().unwrap().len(), 1);
        assert_eq!(stale_only.as_array().unwrap().len(), 1);
        assert_eq!(stale_only[0]["slug"], "beta");
    }

    #[test]
    fn memory_read_resolves_scope_and_reports_runtime_errors() {
        let (temp, store) = test_store();
        let env = test_env(&temp);
        let ctx = ToolContext {
            cwd: temp.path(),
            env: &env,
        };
        store
            .create(NewMemory {
                slug: Some("guide".to_owned()),
                name: "Guide".to_owned(),
                description: "Project guide".to_owned(),
                kind: MemoryKind::Reference,
                scope: MemoryScope::Project,
                body: "Hello\n".to_owned(),
                ttl: None,
                tags: Vec::new(),
                sources: Vec::new(),
                verify_paths: Vec::new(),
                verify_symbols: Vec::new(),
                verified_commit: None,
            })
            .unwrap();

        let found =
            parse_result_json(&dispatch(&ctx, "memory_read", json!({ "slug": "guide" })).unwrap());
        let missing = dispatch(&ctx, "memory_read", json!({ "slug": "missing" })).unwrap();

        assert_eq!(found["slug"], "guide");
        assert_eq!(found["body"], "Hello\n");
        assert!(missing.is_error);
        assert!(
            missing
                .content
                .contains("memory not found in project or user scope: missing")
        );
    }

    #[test]
    fn memory_write_creates_updates_with_overwrite_and_syncs_index() {
        let (temp, _store) = test_store();
        let env = test_env(&temp);
        let ctx = ToolContext {
            cwd: temp.path(),
            env: &env,
        };

        let created = parse_result_json(
            &dispatch(
                &ctx,
                "memory_write",
                json!({
                    "name": "Build Hooks",
                    "description": "Run hooks before push",
                    "tags": ["ci"],
                    "body": "Run nix develop -c run-hooks.\n"
                }),
            )
            .unwrap(),
        );
        let duplicate = dispatch(
            &ctx,
            "memory_write",
            json!({
                "name": "Build Hooks",
                "description": "Duplicate without overwrite"
            }),
        )
        .unwrap();
        let slug_only_duplicate = dispatch(
            &ctx,
            "memory_write",
            json!({
                "slug": "build-hooks",
                "body": "Attempted patch without overwrite.\n"
            }),
        )
        .unwrap();
        let updated = parse_result_json(
            &dispatch(
                &ctx,
                "memory_write",
                json!({
                    "slug": "build-hooks",
                    "description": "Updated hook summary",
                    "overwrite": true
                }),
            )
            .unwrap(),
        );

        assert_eq!(created["slug"], "build-hooks");
        assert!(duplicate.is_error);
        assert!(duplicate.content.contains("already exists"));
        assert!(slug_only_duplicate.is_error);
        assert!(slug_only_duplicate.content.contains("already exists"));
        assert_eq!(
            updated["frontmatter"]["description"],
            "Updated hook summary"
        );

        let hits = parse_result_json(
            &dispatch(&ctx, "memory_search", json!({ "query": "Updated hook" })).unwrap(),
        );
        assert_eq!(hits.as_array().unwrap().len(), 1);
        assert_eq!(hits[0]["slug"], "build-hooks");
    }

    #[test]
    fn memory_supersede_and_memory_search_update_lifecycle_and_index() {
        let (temp, _store) = test_store();
        let env = test_env(&temp);
        let ctx = ToolContext {
            cwd: temp.path(),
            env: &env,
        };
        dispatch(
            &ctx,
            "memory_write",
            json!({
                "slug": "old-policy",
                "name": "Old Policy",
                "description": "Deprecated workflow",
                "body": "Old workflow details.\n"
            }),
        )
        .unwrap();

        let superseded = parse_result_json(
            &dispatch(
                &ctx,
                "memory_supersede",
                json!({
                    "old_slug": "old-policy",
                    "name": "New Policy",
                    "description": "Current workflow",
                    "body": "Current workflow details.\n"
                }),
            )
            .unwrap(),
        );
        let active_hits = parse_result_json(
            &dispatch(&ctx, "memory_search", json!({ "query": "workflow" })).unwrap(),
        );
        let all_hits = parse_result_json(
            &dispatch(
                &ctx,
                "memory_search",
                json!({ "query": "workflow", "include_superseded": true }),
            )
            .unwrap(),
        );

        assert_eq!(
            superseded["superseded"]["frontmatter"]["status"],
            "superseded"
        );
        assert_eq!(superseded["replacement"]["slug"], "new-policy");
        assert_eq!(active_hits.as_array().unwrap().len(), 1);
        assert_eq!(active_hits[0]["slug"], "new-policy");
        assert_eq!(all_hits.as_array().unwrap().len(), 2);
    }

    #[test]
    fn memory_verify_delegates_to_verify_store_and_marks_drifted_stale() {
        let (temp, store) = test_store();
        let env = test_env(&temp);
        let repo = temp.path().join("repo");
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(repo.join("src/lib.rs"), "pub fn active_fn() {}\n").unwrap();
        let ctx = ToolContext {
            cwd: &repo,
            env: &env,
        };
        dispatch(
            &ctx,
            "memory_write",
            json!({
                "slug": "code-fact",
                "name": "Code Fact",
                "description": "Checks active_fn",
                "verify_paths": ["src/lib.rs"],
                "verify_symbols": ["active_fn"]
            }),
        )
        .unwrap();

        let clean = parse_result_json(
            &dispatch(&ctx, "memory_verify", json!({ "slug": "code-fact" })).unwrap(),
        );
        fs::write(repo.join("src/lib.rs"), "pub fn renamed_fn() {}\n").unwrap();
        let drifted = parse_result_json(
            &dispatch(
                &ctx,
                "memory_verify",
                json!({ "slug": "code-fact", "mark_stale": true }),
            )
            .unwrap(),
        );

        assert_eq!(clean["clean"], 1);
        assert_eq!(drifted["drifted"], 1);
        assert_eq!(drifted["applied"], true);
        let after = store.get(MemoryScope::Project, "code-fact").unwrap();
        assert_eq!(after.frontmatter.status, MemoryStatus::Stale);
    }

    #[test]
    fn memory_index_supports_read_sync_and_rebuild() {
        let (temp, _store) = test_store();
        let env = test_env(&temp);
        let ctx = ToolContext {
            cwd: temp.path(),
            env: &env,
        };
        dispatch(
            &ctx,
            "memory_write",
            json!({
                "name": "Index Note",
                "description": "Appears in MEMORY.md"
            }),
        )
        .unwrap();

        let read = parse_result_json(&dispatch(&ctx, "memory_index", Value::Null).unwrap());
        let synced = parse_result_json(
            &dispatch(
                &ctx,
                "memory_index",
                json!({ "action": "sync", "scope": "all" }),
            )
            .unwrap(),
        );
        let rebuilt = parse_result_json(
            &dispatch(
                &ctx,
                "memory_index",
                json!({ "action": "rebuild", "scope": "project" }),
            )
            .unwrap(),
        );

        assert_eq!(read["action"], "read");
        assert_eq!(read["scopes"][0]["exists"], true);
        assert!(
            read["scopes"][0]["content"]
                .as_str()
                .unwrap()
                .contains("index-note.md")
        );
        assert_eq!(synced["action"], "sync");
        assert_eq!(synced["memory_md_paths"].as_array().unwrap().len(), 2);
        assert_eq!(rebuilt["action"], "rebuild");
        assert_eq!(rebuilt["sync"]["added"], 1);
    }

    #[test]
    fn dispatch_rejects_unknown_tools_and_invalid_arguments() {
        let (temp, _store) = test_store();
        let env = test_env(&temp);
        let ctx = ToolContext {
            cwd: temp.path(),
            env: &env,
        };

        let unknown = dispatch(&ctx, "memory_unknown", json!({}));
        let bad_read = dispatch(&ctx, "memory_read", json!({}));
        let bad_write = dispatch(&ctx, "memory_write", json!({}));
        let conflict_ttl = dispatch(
            &ctx,
            "memory_write",
            json!({ "name": "Conflict", "description": "Bad", "ttl": "7d", "clear_ttl": true }),
        );

        assert!(matches!(unknown, Err(ToolDispatchError::UnknownTool(_))));
        assert!(matches!(
            bad_read,
            Err(ToolDispatchError::InvalidArguments(_))
        ));
        assert!(matches!(
            bad_write,
            Err(ToolDispatchError::InvalidArguments(_))
        ));
        assert!(matches!(
            conflict_ttl,
            Err(ToolDispatchError::InvalidArguments(_))
        ));
    }
}
