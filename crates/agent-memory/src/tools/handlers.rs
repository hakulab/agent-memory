//! Tool execution handlers for the shared memory tool dispatcher.

use jiff::Timestamp;
use serde::Serialize;

use super::{
    DeleteToolArgs, ListToolArgs, ReadToolArgs, ScopeFilter, SearchToolArgs, ToolContext,
    ToolDispatchError, ToolResult, WriteToolArgs, wrap_runtime,
};
use crate::error::{Error, Result};
use crate::index::{MemoryIndex, SearchQuery};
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

pub(super) fn handle_list(ctx: &ToolContext<'_>, args: &ListToolArgs) -> Result<ToolResult> {
    let paths = StorePaths::resolve(ctx.cwd, ctx.env)?;
    let store = Store::from_paths(paths);

    let memories = if ctx.trusted {
        match args.scope {
            ScopeFilter::Project => store.list(MemoryScope::Project)?,
            ScopeFilter::User => store.list(MemoryScope::User)?,
            ScopeFilter::All => store.list_all()?,
        }
    } else {
        match args.scope {
            ScopeFilter::Project => return Err(untrusted_project_error()),
            ScopeFilter::User | ScopeFilter::All => store.list(MemoryScope::User)?,
        }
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
    let scope = resolve_target_scope(&store, ctx.trusted, args.scope, &args.slug)?;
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
    if !ctx.trusted && scope == MemoryScope::Project {
        return Ok(ToolResult::runtime_error(&untrusted_project_error()));
    }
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
        return Ok(wrap_runtime(write_update(paths, scope, &slug, args)));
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

    Ok(wrap_runtime(write_create(paths, input)))
}

pub(super) fn handle_delete(ctx: &ToolContext<'_>, args: &DeleteToolArgs) -> Result<ToolResult> {
    let paths = StorePaths::resolve(ctx.cwd, ctx.env)?;
    let store = Store::from_paths(paths);
    let scope = resolve_target_scope(&store, ctx.trusted, args.scope, &args.slug)?;

    store.delete(scope, &args.slug)?;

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
    let (index, scopes) = if ctx.trusted {
        let mut index = MemoryIndex::open(&paths.cache_db)?;
        index.sync(&paths)?;
        let scopes = match args.scope {
            ScopeFilter::Project => vec![MemoryScope::Project],
            ScopeFilter::User => vec![MemoryScope::User],
            ScopeFilter::All => Vec::new(),
        };
        (index, scopes)
    } else {
        match args.scope {
            ScopeFilter::Project => return Err(untrusted_project_error()),
            ScopeFilter::User | ScopeFilter::All => {
                let mut index = MemoryIndex::open(&paths.user_cache_db())?;
                index.sync_scopes(&paths, &[MemoryScope::User])?;
                (index, vec![MemoryScope::User])
            }
        }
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

fn untrusted_project_error() -> Error {
    Error::InvalidArgument("project scope is unavailable in untrusted workspaces".to_owned())
}

fn resolve_target_scope(
    store: &Store,
    trusted: bool,
    requested: Option<MemoryScope>,
    slug: &str,
) -> Result<MemoryScope> {
    if trusted {
        match requested {
            Some(scope) => Ok(scope),
            None => store.resolve_slug_scope(slug),
        }
    } else {
        match requested {
            Some(MemoryScope::Project) => Err(untrusted_project_error()),
            None | Some(MemoryScope::User) => Ok(MemoryScope::User),
        }
    }
}

fn write_update(
    paths: StorePaths,
    scope: MemoryScope,
    slug: &str,
    args: WriteToolArgs,
) -> Result<ToolResult> {
    let store = Store::from_paths(paths);
    let patch = MemoryPatch {
        name: args.name,
        description: args.description,
        kind: args.kind,
        body: args.body,
        tags: args.tags,
    };
    let memory = store.update(scope, slug, patch)?;
    let updated_slug = &memory.slug;
    ToolResult::json(&memory, format!("updated {scope}/{updated_slug}"))
}

fn write_create(paths: StorePaths, input: NewMemory) -> Result<ToolResult> {
    let store = Store::from_paths(paths);
    let memory = store.create(input)?;
    let scope = memory.scope;
    let slug = &memory.slug;
    ToolResult::json(&memory, format!("wrote {scope}/{slug}"))
}
