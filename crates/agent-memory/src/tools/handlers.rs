//! Tool execution handlers for the shared memory tool dispatcher.

use std::fs;
use std::io;
use std::path::PathBuf;

use jiff::Timestamp;
use serde::Serialize;

use super::{
    DeleteToolArgs, IndexAction, IndexToolArgs, ListToolArgs, ReadToolArgs, ScopeFilter,
    SearchToolArgs, ToolContext, ToolDispatchError, ToolResult, WriteToolArgs, wrap_runtime,
};
use crate::error::{Error, Result};
use crate::index::{MemoryIndex, SearchQuery, SyncReport};
use crate::markdown::{slugify, validate_slug};
use crate::model::{MemoryKind, MemoryPatch, MemoryScope, NewMemory};
use crate::paths::StorePaths;
use crate::store::Store;

#[derive(Debug, Serialize)]
struct MemorySummary {
    slug: String,
    scope: MemoryScope,
    kind: MemoryKind,
    name: String,
    description: String,
    tags: Vec<String>,
    updated_at: Timestamp,
}

#[derive(Debug, Serialize)]
struct DeleteToolOutput {
    deleted: bool,
    scope: MemoryScope,
    slug: String,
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

    let memories = match args.scope {
        ScopeFilter::Project => store.list(MemoryScope::Project)?,
        ScopeFilter::User => store.list(MemoryScope::User)?,
        ScopeFilter::All => store.list_all()?,
    };

    let mut items: Vec<MemorySummary> = memories
        .into_iter()
        .filter_map(|memory| {
            if let Some(kind) = args.kind
                && memory.frontmatter.kind != kind
            {
                return None;
            }
            Some(MemorySummary {
                slug: memory.slug,
                scope: memory.scope,
                kind: memory.frontmatter.kind,
                name: memory.frontmatter.name,
                description: memory.frontmatter.description,
                tags: memory.frontmatter.tags,
                updated_at: memory.frontmatter.updated_at,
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
        kind: args.kind.unwrap_or(MemoryKind::Project),
        scope,
        body: args.body.unwrap_or_default(),
        tags: args.tags.unwrap_or_default(),
    };

    Ok(wrap_runtime(write_create(&paths, input)))
}

pub(super) fn handle_delete(ctx: &ToolContext<'_>, args: &DeleteToolArgs) -> Result<ToolResult> {
    let paths = StorePaths::resolve(ctx.cwd, ctx.env)?;
    let store = Store::from_paths(paths.clone());
    let scope = match args.scope {
        Some(scope) => scope,
        None => store.resolve_slug_scope(&args.slug)?,
    };

    store.delete(scope, &args.slug)?;
    sync_search_index(&paths)?;

    let slug = &args.slug;
    ToolResult::json(
        &DeleteToolOutput {
            deleted: true,
            scope,
            slug: slug.clone(),
        },
        format!("deleted {scope}/{slug}"),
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
        limit: args.limit,
    };
    let hits = index.search(&query)?;
    let count = hits.len();
    ToolResult::json(&hits, format!("{count} hits"))
}

pub(super) fn handle_index(ctx: &ToolContext<'_>, args: &IndexToolArgs) -> Result<ToolResult> {
    let paths = StorePaths::resolve(ctx.cwd, ctx.env)?;
    let scopes = args.scope.scopes();

    match args.action {
        IndexAction::Read => handle_index_read(&paths, &scopes),
        IndexAction::Sync | IndexAction::Rebuild => handle_index_sync(&paths, &scopes, args.action),
    }
}

fn write_update(
    paths: &StorePaths,
    scope: MemoryScope,
    slug: &str,
    args: WriteToolArgs,
) -> Result<ToolResult> {
    let store = Store::open(paths.clone())?;
    let patch = MemoryPatch {
        name: args.name,
        description: args.description,
        kind: args.kind,
        body: args.body,
        tags: args.tags,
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
    let scope = memory.scope;
    let slug = &memory.slug;
    ToolResult::json(&memory, format!("wrote {scope}/{slug}"))
}

fn sync_search_index(paths: &StorePaths) -> Result<()> {
    let mut index = MemoryIndex::open(&paths.cache_db)?;
    index.sync(paths)?;
    Ok(())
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
