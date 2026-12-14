//! Shared memory tool specifications and dispatcher for MCP and plugin hosts.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use schemars::JsonSchema;
use schemars::generate::SchemaSettings;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, JsonSchema)]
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

#[derive(Debug, Default, Deserialize, JsonSchema)]
struct ListToolArgs {
    /// Scope to list: project, user, or all.
    #[serde(default)]
    scope: ScopeFilter,
    /// Filter by memory kind.
    kind: Option<MemoryKind>,
    /// Filter by exact effective status.
    status: Option<MemoryStatus>,
    /// Include stale memories when status is not specified.
    #[serde(default)]
    include_stale: bool,
    /// Include superseded memories when status is not specified.
    #[serde(default)]
    include_superseded: bool,
    /// Include expired memories when status is not specified.
    #[serde(default)]
    include_expired: bool,
    /// Maximum number of memories to return.
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ReadToolArgs {
    /// Memory slug to read.
    slug: String,
    /// Optional scope when the slug exists in both scopes.
    scope: Option<MemoryScope>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct WriteToolArgs {
    /// Target memory slug. Derived from name when omitted.
    slug: Option<String>,
    /// Human-readable memory title. Required when creating.
    name: Option<String>,
    /// Short summary for index and search. Required when creating.
    description: Option<String>,
    /// Memory category. Defaults to `semantic` when creating; preserves existing kind when
    /// updating.
    kind: Option<MemoryKind>,
    /// Storage scope. Defaults to `project`.
    scope: Option<MemoryScope>,
    /// Markdown body content.
    body: Option<String>,
    /// Expiration duration such as 24h, 7d, or 2w.
    ttl: Option<String>,
    /// Remove TTL and expiration when updating an existing memory.
    #[serde(default)]
    clear_ttl: bool,
    /// Tags attached to the memory.
    tags: Option<Vec<String>>,
    /// Source references supporting the memory.
    sources: Option<Vec<String>>,
    /// Repository-relative paths checked by `memory_verify`.
    verify_paths: Option<Vec<String>>,
    /// Fixed symbol strings checked by `memory_verify`.
    verify_symbols: Option<Vec<String>>,
    /// Git commit SHA at which the memory was verified.
    verified_commit: Option<String>,
    /// Update an existing memory with the same slug instead of failing.
    #[serde(default)]
    overwrite: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SupersedeToolArgs {
    /// Slug of the existing memory to supersede.
    old_slug: String,
    /// Scope containing the memory to supersede. Defaults to `project`.
    scope: Option<MemoryScope>,
    /// Replacement slug. Derived from name when omitted.
    slug: Option<String>,
    /// Title of the replacement memory.
    name: String,
    /// Short summary of the replacement memory.
    description: String,
    /// Category of the replacement memory. Defaults to `semantic`.
    kind: Option<MemoryKind>,
    /// Markdown body of the replacement memory.
    body: Option<String>,
    /// Optional expiration duration such as 7d or 2w.
    ttl: Option<String>,
    /// Tags attached to the replacement memory.
    #[serde(default)]
    tags: Vec<String>,
    /// Source references for the replacement memory.
    #[serde(default)]
    sources: Vec<String>,
    /// Repository-relative paths checked by `memory_verify`.
    #[serde(default)]
    verify_paths: Vec<String>,
    /// Fixed symbol strings checked by `memory_verify`.
    #[serde(default)]
    verify_symbols: Vec<String>,
    /// Git commit SHA at which the replacement was verified.
    verified_commit: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SearchToolArgs {
    /// Search query string. Empty string browses by recency.
    query: String,
    /// Scope to search: project, user, or all.
    #[serde(default)]
    scope: ScopeFilter,
    /// Filter by memory kind.
    kind: Option<MemoryKind>,
    /// Require all listed tags to be present.
    #[serde(default)]
    tags: Vec<String>,
    /// Include stale memories in results.
    #[serde(default)]
    include_stale: bool,
    /// Include superseded memories in results.
    #[serde(default)]
    include_superseded: bool,
    /// Include expired memories in results.
    #[serde(default)]
    include_expired: bool,
    /// Maximum number of hits to return.
    limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
struct VerifyToolArgs {
    /// Verify a single memory by slug.
    slug: Option<String>,
    /// Restrict verification to a single scope.
    scope: Option<MemoryScope>,
    /// Persist stale status on drifted entries and update `last_verified` on clean entries.
    #[serde(default)]
    mark_stale: bool,
    /// Update `verified_commit` to HEAD on clean entries when `mark_stale` is true.
    #[serde(default)]
    refresh_commit: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct IndexToolArgs {
    /// Action to perform: read, sync, or rebuild.
    #[serde(default)]
    action: IndexAction,
    /// Scope whose MEMORY.md is read or rebuilt.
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

fn input_schema<T: JsonSchema>() -> Value {
    let settings = SchemaSettings::draft2020_12().with(|s| {
        s.inline_subschemas = true;
        s.meta_schema = None;
    });
    let schema = settings.into_generator().into_root_schema_for::<T>();
    let mut value =
        serde_json::to_value(schema).expect("derived JsonSchema should always serialize to JSON");
    if let Some(obj) = value.as_object_mut() {
        obj.remove("title");
        obj.remove("description");
    }
    value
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

    fn spec_by_name<'a>(specs: &'a [ToolSpec], name: &str) -> &'a ToolSpec {
        specs
            .iter()
            .find(|spec| spec.name == name)
            .unwrap_or_else(|| panic!("missing tool spec `{name}`"))
    }

    fn schema_enum_variants(prop: &Value) -> Vec<&str> {
        let variants = prop
            .get("enum")
            .or_else(|| {
                prop.get("anyOf")
                    .and_then(Value::as_array)
                    .and_then(|branches| branches.iter().find_map(|branch| branch.get("enum")))
            })
            .and_then(Value::as_array)
            .unwrap_or_else(|| panic!("expected enum variants in property schema: {prop}"));

        variants
            .iter()
            .filter(|value| !value.is_null())
            .map(|value| {
                value
                    .as_str()
                    .unwrap_or_else(|| panic!("unexpected non-string enum variant in {prop}"))
            })
            .collect()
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
        for spec in &specs {
            let schema = &spec.input_schema;
            assert_eq!(schema["type"], "object", "{}", spec.name);
            assert!(
                schema.get("$defs").is_none(),
                "{}: unexpected $defs",
                spec.name
            );
            assert!(
                schema.get("$schema").is_none(),
                "{}: unexpected $schema",
                spec.name
            );
            assert!(
                schema.get("title").is_none(),
                "{}: unexpected top-level title",
                spec.name
            );
            assert!(
                schema.get("description").is_none(),
                "{}: unexpected top-level description",
                spec.name
            );
        }
    }

    #[test]
    fn tool_specs_schemas_declare_required_fields_defaults_and_descriptions() {
        let specs = tool_specs();

        let expected_required: [(&str, &[&str]); 7] = [
            ("memory_list", &[]),
            ("memory_read", &["slug"]),
            ("memory_write", &[]),
            ("memory_supersede", &["old_slug", "name", "description"]),
            ("memory_search", &["query"]),
            ("memory_verify", &[]),
            ("memory_index", &[]),
        ];
        for (name, expected) in expected_required {
            let spec = spec_by_name(&specs, name);
            let actual: Vec<&str> = spec
                .input_schema
                .get("required")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .map(|v| v.as_str().expect("required entry should be a string"))
                        .collect()
                })
                .unwrap_or_default();
            assert_eq!(actual, expected, "unexpected required fields for `{name}`");
        }

        let list_props = &spec_by_name(&specs, "memory_list").input_schema["properties"];
        let search_props = &spec_by_name(&specs, "memory_search").input_schema["properties"];
        let index_props = &spec_by_name(&specs, "memory_index").input_schema["properties"];

        assert_eq!(list_props["scope"]["default"], "all");
        assert_eq!(list_props["include_stale"]["default"], false);
        assert_eq!(search_props["scope"]["default"], "all");
        assert_eq!(search_props["include_stale"]["default"], false);
        assert_eq!(index_props["scope"]["default"], "project");
        assert_eq!(index_props["action"]["default"], "read");

        assert_eq!(list_props["limit"]["minimum"], 0);
        assert_eq!(search_props["limit"]["minimum"], 0);

        for spec in &specs {
            let props = spec.input_schema["properties"]
                .as_object()
                .unwrap_or_else(|| panic!("`{}` schema missing properties object", spec.name));
            assert!(
                !props.is_empty(),
                "`{}` schema has no properties",
                spec.name
            );
            for (prop_name, prop_schema) in props {
                let description = prop_schema
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                assert!(
                    !description.trim().is_empty(),
                    "`{}.{prop_name}` missing non-empty description",
                    spec.name
                );
            }
        }
    }

    #[test]
    fn tool_specs_schemas_declare_snake_case_enum_variants() {
        let specs = tool_specs();

        let list_props = &spec_by_name(&specs, "memory_list").input_schema["properties"];
        let read_props = &spec_by_name(&specs, "memory_read").input_schema["properties"];
        let write_props = &spec_by_name(&specs, "memory_write").input_schema["properties"];
        let supersede_props = &spec_by_name(&specs, "memory_supersede").input_schema["properties"];
        let search_props = &spec_by_name(&specs, "memory_search").input_schema["properties"];
        let verify_props = &spec_by_name(&specs, "memory_verify").input_schema["properties"];
        let index_props = &spec_by_name(&specs, "memory_index").input_schema["properties"];

        let expected_enums: [(&str, &Value, &[&str]); 13] = [
            (
                "memory_list.scope",
                &list_props["scope"],
                &["project", "user", "all"],
            ),
            (
                "memory_list.kind",
                &list_props["kind"],
                &["semantic", "episodic", "feedback", "reference"],
            ),
            (
                "memory_list.status",
                &list_props["status"],
                &["active", "stale", "superseded", "expired"],
            ),
            (
                "memory_read.scope",
                &read_props["scope"],
                &["project", "user"],
            ),
            (
                "memory_write.kind",
                &write_props["kind"],
                &["semantic", "episodic", "feedback", "reference"],
            ),
            (
                "memory_write.scope",
                &write_props["scope"],
                &["project", "user"],
            ),
            (
                "memory_supersede.scope",
                &supersede_props["scope"],
                &["project", "user"],
            ),
            (
                "memory_supersede.kind",
                &supersede_props["kind"],
                &["semantic", "episodic", "feedback", "reference"],
            ),
            (
                "memory_search.scope",
                &search_props["scope"],
                &["project", "user", "all"],
            ),
            (
                "memory_search.kind",
                &search_props["kind"],
                &["semantic", "episodic", "feedback", "reference"],
            ),
            (
                "memory_verify.scope",
                &verify_props["scope"],
                &["project", "user"],
            ),
            (
                "memory_index.action",
                &index_props["action"],
                &["read", "sync", "rebuild"],
            ),
            (
                "memory_index.scope",
                &index_props["scope"],
                &["project", "user", "all"],
            ),
        ];
        for (label, prop, expected) in expected_enums {
            assert_eq!(
                schema_enum_variants(prop),
                expected,
                "unexpected enum variants for `{label}`"
            );
        }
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
