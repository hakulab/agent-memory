//! Subcommand handlers for the `agent-memory` CLI.

use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::Serialize;

use crate::cli::output;
use crate::cli::{
    CliContext, DeleteArgs, DreamArgs, GcArgs, HookArgs, IndexArgs, ListArgs, ReadArgs, SearchArgs,
    ServeArgs, SupersedeArgs, VerifyArgs, WriteArgs,
};
use crate::config::load_config;
use crate::dream::{
    DreamPreflightOptions, OversizedMemory, complete_dream, find_oversized_memories,
    inspect_memory_md as inspect_memory_md_health, run_preflight,
};
use crate::error::{Error, Result};
use crate::fs_util::resolve_repo_root;
use crate::gc::{GcOptions, run_gc};
use crate::hooks::{HookEvent, handle_hook, parse_event_from_stdin};
use crate::index::{MemoryIndex, SearchQuery, SyncReport};
use crate::markdown::{parse_memory, slugify, validate_slug};
use crate::mcp;
use crate::model::{
    Memory, MemoryKind, MemoryPatch, MemoryScope, MemoryStatus, NewMemory, StatusCounts,
    VerifySpec, parse_ttl,
};
use crate::ox_plugin;
use crate::paths::StorePaths;
use crate::state::DreamState;
use crate::store::Store;
use crate::verify::{VerifyOptions, verify_store};

#[derive(Debug, Serialize)]
pub(super) struct SupersedeOutput {
    pub(super) superseded: Memory,
    pub(super) replacement: Memory,
}

#[derive(Debug, Serialize)]
pub(super) struct DeleteOutput {
    pub(super) deleted: bool,
    pub(super) scope: MemoryScope,
    pub(super) slug: String,
}

#[derive(Debug, Serialize)]
pub(super) struct IndexOutput {
    pub(super) sync: SyncReport,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) memory_md_paths: Vec<PathBuf>,
}

#[derive(Debug, Default, Serialize)]
pub(super) struct KindCounts {
    pub(super) user: usize,
    pub(super) feedback: usize,
    pub(super) project: usize,
    pub(super) reference: usize,
}

#[derive(Debug, Serialize)]
pub(super) struct MemoryMdStatus {
    pub(super) path: PathBuf,
    pub(super) exists: bool,
    pub(super) lines: usize,
    pub(super) max_lines: usize,
    pub(super) bytes: usize,
    pub(super) max_bytes: usize,
}

#[derive(Debug, Serialize)]
pub(super) struct ScopeStatus {
    pub(super) total: usize,
    pub(super) by_kind: KindCounts,
    pub(super) by_status: StatusCounts,
    pub(super) expired_unmarked: usize,
    pub(super) memory_md: MemoryMdStatus,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) oversized: Vec<OversizedMemory>,
}

#[derive(Debug, Serialize)]
pub(super) struct CacheDbStatus {
    pub(super) path: PathBuf,
    pub(super) exists: bool,
    pub(super) size_bytes: u64,
}

#[derive(Debug, Serialize)]
pub(super) struct StatusOutput {
    pub(super) paths: StorePaths,
    pub(super) project: ScopeStatus,
    pub(super) user: ScopeStatus,
    pub(super) cache_db: CacheDbStatus,
    pub(super) dream_state: DreamState,
}

pub(super) fn resolve(ctx: &CliContext) -> Result<()> {
    output::print_or_json(&ctx.paths, ctx.json, output::format_resolve)
}

pub(super) fn list(ctx: &CliContext, args: &ListArgs) -> Result<()> {
    let now = Timestamp::now();
    let store = Store::from_paths(ctx.paths.clone());
    let memories = if let Some(scope) = args.scope {
        store.list(scope.into())?
    } else {
        store.list_all()?
    };

    let target_kind = args.kind.map(MemoryKind::from);
    let target_status = args.status.map(MemoryStatus::from);

    let filtered: Vec<Memory> = memories
        .into_iter()
        .filter(|memory| {
            let eff = memory.effective_status(now);
            if let Some(status) = target_status {
                if eff != status {
                    return false;
                }
            } else if !args.include_expired && eff == MemoryStatus::Expired {
                return false;
            }
            if let Some(kind) = target_kind
                && memory.frontmatter.kind != kind
            {
                return false;
            }
            args.tags
                .iter()
                .all(|required| memory.frontmatter.tags.iter().any(|tag| tag == required))
        })
        .collect();

    output::print_or_json(&filtered, ctx.json, |items| output::format_list(items, now))
}

pub(super) fn read(ctx: &CliContext, args: ReadArgs) -> Result<()> {
    if args.raw && ctx.json {
        return Err(Error::InvalidArgument(
            "--raw cannot be combined with --json".to_owned(),
        ));
    }
    validate_slug(&args.slug)?;

    let scope = match args.scope {
        Some(scope) => scope.into(),
        None => Store::from_paths(ctx.paths.clone()).resolve_slug_scope(&args.slug)?,
    };

    let path = ctx.paths.memory_file(scope, &args.slug);
    let raw = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(Error::NotFound {
                slug: args.slug,
                scope: Some(scope),
            });
        }
        Err(err) => return Err(err.into()),
    };

    if args.raw {
        print!("{raw}");
        return Ok(());
    }

    let memory = parse_memory(scope, &args.slug, &raw)?;
    let now = Timestamp::now();
    output::print_or_json(&memory, ctx.json, |item| output::format_read(item, now))
}

pub(super) fn write(ctx: &CliContext, mut args: WriteArgs) -> Result<()> {
    let scope = MemoryScope::from(args.scope);
    let slug = match (&args.slug, &args.name) {
        (Some(slug), _) => slug.clone(),
        (None, Some(name)) => slugify(name),
        (None, None) => {
            return Err(Error::InvalidArgument(
                "either --slug or --name is required".to_owned(),
            ));
        }
    };
    validate_slug(&slug)?;

    let exists = ctx.paths.memory_file(scope, &slug).exists();
    let memory = if exists {
        let body = load_body(args.body.take(), args.body_file.as_deref())?;
        let store = Store::open(ctx.paths.clone())?;
        write_update(&store, scope, &slug, args, body)?
    } else {
        let name = args.name.take().ok_or_else(|| {
            Error::InvalidArgument("--name is required when creating a new memory".to_owned())
        })?;
        let description = args.description.take().ok_or_else(|| {
            Error::InvalidArgument(
                "--description is required when creating a new memory".to_owned(),
            )
        })?;
        let body = load_body(args.body.take(), args.body_file.as_deref())?;
        let store = Store::open(ctx.paths.clone())?;
        write_create(&store, scope, slug, name, description, args, body)?
    };

    output::print_or_json(&memory, ctx.json, output::format_write)
}

pub(super) fn supersede(ctx: &CliContext, args: SupersedeArgs) -> Result<()> {
    let scope = MemoryScope::from(args.scope);
    let body = load_body(args.body, args.body_file.as_deref())?.unwrap_or_default();
    let store = Store::open(ctx.paths.clone())?;

    let replacement = NewMemory {
        slug: args.slug,
        name: args.name,
        description: args.description,
        kind: MemoryKind::from(args.kind),
        scope,
        body,
        ttl: args.ttl,
        tags: args.tags,
        verify: VerifySpec {
            paths: args.verify_paths,
            symbols: args.verify_symbols,
            commit: args.verified_commit,
            verified_at: None,
        },
    };

    let (superseded, replacement) = store.supersede(scope, &args.old_slug, replacement)?;
    output::print_or_json(
        &SupersedeOutput {
            superseded,
            replacement,
        },
        ctx.json,
        output::format_supersede,
    )
}

pub(super) fn delete(ctx: &CliContext, args: DeleteArgs) -> Result<()> {
    let scope = MemoryScope::from(args.scope);
    let store = Store::open(ctx.paths.clone())?;
    store.delete(scope, &args.slug)?;

    output::print_or_json(
        &DeleteOutput {
            deleted: true,
            scope,
            slug: args.slug,
        },
        ctx.json,
        output::format_delete,
    )
}

pub(super) fn search(ctx: &CliContext, args: SearchArgs) -> Result<()> {
    let mut index = MemoryIndex::open(&ctx.paths.cache_db)?;
    index.sync(&ctx.paths)?;

    let query = SearchQuery {
        text: args.query,
        scopes: args.scopes.into_iter().map(MemoryScope::from).collect(),
        kinds: args.kinds.into_iter().map(MemoryKind::from).collect(),
        tags: args.tags,
        include_stale: args.include_stale,
        include_superseded: args.include_superseded,
        include_expired: args.include_expired,
        limit: args.limit,
        now: None,
    };
    let hits = index.search(&query)?;

    output::print_or_json(hits.as_slice(), ctx.json, output::format_search)
}

pub(super) fn verify(ctx: &CliContext, args: VerifyArgs) -> Result<()> {
    let store = open_store(&ctx.paths, args.dry_run)?;
    let repo_root = resolve_repo_root(&ctx.cwd);
    let report = verify_store(
        &store,
        &VerifyOptions {
            repo_root,
            scope: args.scope.map(MemoryScope::from),
            slug: args.slug,
            apply: !args.dry_run,
            refresh_commit: args.refresh_commit,
            now: Timestamp::now(),
        },
    )?;

    output::print_or_json(&report, ctx.json, output::format_verify)
}

pub(super) fn index(ctx: &CliContext, args: &IndexArgs) -> Result<()> {
    let mut memory_md_paths = Vec::new();
    if args.memory_md {
        let store = Store::open(ctx.paths.clone())?;
        memory_md_paths.push(store.rebuild_memory_md(MemoryScope::Project)?);
        memory_md_paths.push(store.rebuild_memory_md(MemoryScope::User)?);
    }

    let mut index = MemoryIndex::open(&ctx.paths.cache_db)?;
    let sync = if args.rebuild {
        index.rebuild(&ctx.paths)?
    } else {
        index.sync(&ctx.paths)?
    };

    output::print_or_json(
        &IndexOutput {
            sync,
            memory_md_paths,
        },
        ctx.json,
        output::format_index,
    )
}

pub(super) fn gc(ctx: &CliContext, args: &GcArgs) -> Result<()> {
    let older_than = args.older_than.as_deref().map(parse_ttl).transpose()?;
    let store = open_store(&ctx.paths, args.dry_run)?;
    let report = run_gc(
        &store,
        &GcOptions {
            scope: args.scope.map(MemoryScope::from),
            prune: args.prune,
            older_than,
            include_stale: args.include_stale,
            dry_run: args.dry_run,
            now: Timestamp::now(),
        },
    )?;

    output::print_or_json(&report, ctx.json, output::format_gc)
}

pub(super) fn dream(ctx: &CliContext, args: &DreamArgs) -> Result<()> {
    if args.complete {
        let store = Store::open(ctx.paths.clone())?;
        let state = complete_dream(&store, Timestamp::now())?;
        return output::print_or_json(&state, ctx.json, output::format_dream_complete);
    }

    if !args.preflight {
        return Err(Error::InvalidArgument(
            "either --preflight or --complete must be specified".to_owned(),
        ));
    }

    let config = load_config(&ctx.cwd, &ctx.paths, &ctx.env)?;
    let store = open_store(&ctx.paths, args.dry_run)?;
    let report = run_preflight(
        &store,
        &config,
        &DreamPreflightOptions {
            cwd: ctx.cwd.clone(),
            scope: args.scope.map(MemoryScope::from),
            dry_run: args.dry_run,
            now: Timestamp::now(),
        },
    )?;

    output::print_or_json(&report, ctx.json, output::format_dream_preflight)
}

pub(super) fn hook(ctx: &CliContext, args: &HookArgs) -> Result<()> {
    let event = if let Some(event) = args.event {
        HookEvent::from(event)
    } else {
        let mut input = String::new();
        io::stdin().read_to_string(&mut input)?;
        parse_event_from_stdin(&input)?
    };

    let config = load_config(&ctx.cwd, &ctx.paths, &ctx.env)?;
    let store = Store::from_paths(ctx.paths.clone());
    let outcome = handle_hook(
        &store,
        &config,
        args.harness.into(),
        event,
        Timestamp::now(),
    )?;

    output::print_hook(&outcome, ctx.json)
}

pub(super) fn status(ctx: &CliContext) -> Result<()> {
    let now = Timestamp::now();
    let project = inspect_scope_readonly(&ctx.paths, MemoryScope::Project, now)?;
    let user = inspect_scope_readonly(&ctx.paths, MemoryScope::User, now)?;
    let cache_db = inspect_cache_db(&ctx.paths.cache_db)?;
    let dream_state = DreamState::load(&ctx.paths.dream_state_file())?;

    let status_out = StatusOutput {
        paths: ctx.paths.clone(),
        project,
        user,
        cache_db,
        dream_state,
    };

    output::print_or_json(&status_out, ctx.json, output::format_status)
}

pub(super) fn serve(ctx: &CliContext, args: &ServeArgs) -> Result<()> {
    match (args.mcp, args.ox_plugin) {
        (true, false) => {
            mcp::serve(&ctx.cwd, &ctx.env)?;
            Ok(())
        }
        (false, true) => {
            let stdin = io::stdin();
            let stdout = io::stdout();
            ox_plugin::serve(stdin.lock(), stdout.lock(), &ctx.cwd, &ctx.env)?;
            Ok(())
        }
        (true, true) | (false, false) => Err(Error::InvalidArgument(
            "serve requires exactly one of --mcp or --ox-plugin".to_owned(),
        )),
    }
}

fn load_body(inline: Option<String>, file: Option<&Path>) -> Result<Option<String>> {
    if let Some(text) = inline {
        return Ok(Some(text));
    }
    let Some(path) = file else {
        return Ok(None);
    };
    if path == Path::new("-") {
        let mut buf = String::new();
        io::stdin().read_to_string(&mut buf)?;
        Ok(Some(buf))
    } else {
        Ok(Some(fs::read_to_string(path)?))
    }
}

fn write_update(
    store: &Store,
    scope: MemoryScope,
    slug: &str,
    args: WriteArgs,
    body: Option<String>,
) -> Result<Memory> {
    let ttl = if args.clear_ttl {
        Some(None)
    } else {
        args.ttl.map(Some)
    };
    let patch = MemoryPatch {
        name: args.name,
        description: args.description,
        kind: args.kind.map(MemoryKind::from),
        body,
        ttl,
        tags: (!args.tags.is_empty()).then_some(args.tags),
        verify_paths: (!args.verify_paths.is_empty()).then_some(args.verify_paths),
        verify_symbols: (!args.verify_symbols.is_empty()).then_some(args.verify_symbols),
        verified_commit: args.verified_commit.map(Some),
        ..MemoryPatch::default()
    };
    store.update(scope, slug, patch)
}

fn write_create(
    store: &Store,
    scope: MemoryScope,
    slug: String,
    name: String,
    description: String,
    args: WriteArgs,
    body: Option<String>,
) -> Result<Memory> {
    let input = NewMemory {
        slug: Some(slug),
        name,
        description,
        kind: args.kind.map_or(MemoryKind::Project, MemoryKind::from),
        scope,
        body: body.unwrap_or_default(),
        ttl: args.ttl,
        tags: args.tags,
        verify: VerifySpec {
            paths: args.verify_paths,
            symbols: args.verify_symbols,
            commit: args.verified_commit,
            verified_at: None,
        },
    };
    store.create(input)
}

fn open_store(paths: &StorePaths, dry_run: bool) -> Result<Store> {
    if dry_run {
        Ok(Store::from_paths(paths.clone()))
    } else {
        Store::open(paths.clone())
    }
}

fn inspect_scope_readonly(
    paths: &StorePaths,
    scope: MemoryScope,
    now: Timestamp,
) -> Result<ScopeStatus> {
    let memories = Store::from_paths(paths.clone()).list(scope)?;
    let mut by_kind = KindCounts::default();
    let mut by_status = StatusCounts::default();
    let mut expired_unmarked = 0;

    for memory in &memories {
        match memory.frontmatter.kind {
            MemoryKind::User => by_kind.user += 1,
            MemoryKind::Feedback => by_kind.feedback += 1,
            MemoryKind::Project => by_kind.project += 1,
            MemoryKind::Reference => by_kind.reference += 1,
        }

        let eff = memory.effective_status(now);
        if memory.frontmatter.status == MemoryStatus::Active && eff == MemoryStatus::Expired {
            expired_unmarked += 1;
        }
        by_status.record(eff);
    }

    let md_path = paths.memory_md(scope);
    let md_health = inspect_memory_md_health(&md_path)?;
    let oversized = find_oversized_memories(paths, scope)?;
    let memory_md = MemoryMdStatus {
        path: md_path,
        exists: md_health.exists,
        lines: md_health.lines,
        max_lines: md_health.max_lines,
        bytes: md_health.bytes,
        max_bytes: md_health.max_bytes,
    };
    Ok(ScopeStatus {
        total: memories.len(),
        by_kind,
        by_status,
        expired_unmarked,
        memory_md,
        oversized,
    })
}

fn inspect_cache_db(path: &Path) -> Result<CacheDbStatus> {
    match fs::metadata(path) {
        Ok(meta) => Ok(CacheDbStatus {
            path: path.to_path_buf(),
            exists: true,
            size_bytes: meta.len(),
        }),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(CacheDbStatus {
            path: path.to_path_buf(),
            exists: false,
            size_bytes: 0,
        }),
        Err(err) => Err(err.into()),
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::test_support::test_env;

    #[test]
    fn serve_rejects_missing_or_dual_transport_flags() {
        let temp = TempDir::new().unwrap();
        let env = test_env(&temp);
        let paths = StorePaths::resolve(temp.path(), &env).unwrap();
        let ctx = CliContext {
            cwd: temp.path().to_path_buf(),
            env,
            paths,
            json: false,
        };

        for args in [
            ServeArgs {
                mcp: false,
                ox_plugin: false,
            },
            ServeArgs {
                mcp: true,
                ox_plugin: true,
            },
        ] {
            let err = serve(&ctx, &args);
            assert!(
                matches!(err, Err(Error::InvalidArgument(_))),
                "expected InvalidArgument for {args:?}, got {err:?}"
            );
        }
    }
}
