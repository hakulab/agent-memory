//! Tool execution handlers for the shared memory tool dispatcher.

use std::fs;
use std::io;
use std::path::PathBuf;

use jiff::Timestamp;
use serde::Serialize;

use super::{
    IndexAction, IndexToolArgs, ListToolArgs, ReadToolArgs, ScopeFilter, SearchToolArgs,
    SupersedeToolArgs, ToolContext, ToolDispatchError, ToolResult, VerifyToolArgs, WriteToolArgs,
    wrap_runtime,
};
use crate::error::{Error, Result};
use crate::fs_util::resolve_repo_root;
use crate::index::{MemoryIndex, SearchQuery, SyncReport};
use crate::markdown::{slugify, validate_slug};
use crate::model::{Memory, MemoryKind, MemoryPatch, MemoryScope, MemoryStatus, NewMemory};
use crate::paths::StorePaths;
use crate::store::Store;
use crate::verify::{VerifyOptions, verify_store};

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

pub(super) fn handle_list(ctx: &ToolContext<'_>, args: &ListToolArgs) -> Result<ToolResult> {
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

pub(super) fn handle_read(ctx: &ToolContext<'_>, args: &ReadToolArgs) -> Result<ToolResult> {
    let paths = StorePaths::resolve(ctx.cwd, ctx.env)?;
    let store = Store::from_paths(paths);
    let scope = match args.scope {
        Some(scope) => scope,
        None => store.resolve_slug_scope(&args.slug)?,
    };
    let memory = store.get(scope, &args.slug)?;
    let slug = &memory.slug;
    ToolResult::json(&memory, format!("{scope}/{slug}"))
}

pub(super) fn handle_write(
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
    let updated_slug = &memory.slug;
    ToolResult::json(&memory, format!("updated {scope}/{updated_slug}"))
}

fn write_create(paths: &StorePaths, input: NewMemory) -> Result<ToolResult> {
    let store = Store::open(paths.clone())?;
    let memory = store.create(input)?;
    sync_search_index(paths)?;
    let scope = memory.frontmatter.scope;
    let slug = &memory.slug;
    ToolResult::json(&memory, format!("wrote {scope}/{slug}"))
}

pub(super) fn handle_supersede(
    ctx: &ToolContext<'_>,
    args: SupersedeToolArgs,
) -> Result<ToolResult> {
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

    let old_slug = &superseded.slug;
    let new_slug = &replacement.slug;
    let display = format!("{old_slug} -> {new_slug}");
    ToolResult::json(
        &SupersedeToolOutput {
            superseded,
            replacement,
        },
        display,
    )
}

pub(super) fn handle_search(ctx: &ToolContext<'_>, args: SearchToolArgs) -> Result<ToolResult> {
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

pub(super) fn handle_verify(ctx: &ToolContext<'_>, args: VerifyToolArgs) -> Result<ToolResult> {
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

    let checked = report.checked;
    let clean = report.clean;
    let drifted = report.drifted;
    let display = format!("checked={checked} clean={clean} drifted={drifted}");
    ToolResult::json(&report, display)
}

pub(super) fn handle_index(ctx: &ToolContext<'_>, args: &IndexToolArgs) -> Result<ToolResult> {
    let paths = StorePaths::resolve(ctx.cwd, ctx.env)?;
    let scopes = args.scope.scopes();

    match args.action {
        IndexAction::Read => handle_index_read(&paths, &scopes),
        IndexAction::Sync | IndexAction::Rebuild => handle_index_sync(&paths, &scopes, args.action),
    }
}

fn handle_index_read(paths: &StorePaths, scopes: &[MemoryScope]) -> Result<ToolResult> {
    let mut entries = Vec::with_capacity(scopes.len());
    for &scope in scopes {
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

fn handle_index_sync(
    paths: &StorePaths,
    scopes: &[MemoryScope],
    action: IndexAction,
) -> Result<ToolResult> {
    let store = Store::open(paths.clone())?;
    let mut memory_md_paths = Vec::with_capacity(scopes.len());
    for &scope in scopes {
        memory_md_paths.push(store.rebuild_memory_md(scope)?);
    }

    let mut index = MemoryIndex::open(&paths.cache_db)?;
    let sync = if action == IndexAction::Rebuild {
        index.rebuild(paths)?
    } else {
        index.sync(paths)?
    };

    ToolResult::json(
        &IndexSyncOutput {
            action,
            sync,
            memory_md_paths,
        },
        format!("index {action}"),
    )
}

fn sync_search_index(paths: &StorePaths) -> Result<()> {
    let mut index = MemoryIndex::open(&paths.cache_db)?;
    index.sync(paths)?;
    Ok(())
}
