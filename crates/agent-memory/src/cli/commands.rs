//! Subcommand handlers for the `agent-memory` CLI.

use std::fs;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};

use jiff::Timestamp;
use serde::Serialize;

use crate::cli::output;
use crate::cli::{
    CliContext, DeleteArgs, DreamArgs, GcArgs, HookArgs, IndexArgs, ListArgs, MigrateClaudeArgs,
    ReadArgs, SearchArgs, ServeArgs, SupersedeArgs, VerifyArgs, WriteArgs,
};
use crate::config::load_config;
use crate::dream::{DreamPreflightOptions, run_preflight};
use crate::error::{Error, Result};
use crate::fs_util::{list_markdown_files, resolve_repo_root};
use crate::gc::{GcOptions, run_gc};
use crate::hooks::{HookEvent, handle_hook, parse_event_from_stdin};
use crate::index::{MemoryIndex, SearchQuery, SyncReport};
use crate::markdown::{
    MAX_MEMORY_MD_BYTES, MAX_MEMORY_MD_LINES, parse_memory, slugify, validate_slug,
};
use crate::mcp;
use crate::migrate::{MigrateClaudeOptions, migrate_claude as run_migrate_claude};
use crate::model::{
    Memory, MemoryKind, MemoryPatch, MemoryScope, MemoryStatus, NewMemory, parse_ttl,
};
use crate::ox_plugin;
use crate::paths::StorePaths;
use crate::state::DreamState;
use crate::store::Store;
use crate::transcripts::TranscriptEnv;
use crate::verify::{VerifyOptions, verify_store};

#[derive(Debug, Serialize)]
pub(crate) struct SupersedeOutput {
    pub superseded: Memory,
    pub replacement: Memory,
}

#[derive(Debug, Serialize)]
pub(crate) struct DeleteOutput {
    pub deleted: bool,
    pub scope: MemoryScope,
    pub slug: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct IndexOutput {
    pub sync: SyncReport,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub memory_md_paths: Vec<PathBuf>,
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct KindCounts {
    pub semantic: usize,
    pub episodic: usize,
    pub feedback: usize,
    pub reference: usize,
}

#[derive(Debug, Default, Serialize)]
pub(crate) struct StatusCounts {
    pub active: usize,
    pub stale: usize,
    pub superseded: usize,
    pub expired: usize,
}

#[derive(Debug, Serialize)]
pub(crate) struct MemoryMdStatus {
    pub path: PathBuf,
    pub exists: bool,
    pub lines: usize,
    pub max_lines: usize,
    pub bytes: usize,
    pub max_bytes: usize,
}

#[derive(Debug, Serialize)]
pub(crate) struct ScopeStatus {
    pub total: usize,
    pub by_kind: KindCounts,
    pub by_status: StatusCounts,
    pub expired_unmarked: usize,
    pub memory_md: MemoryMdStatus,
}

#[derive(Debug, Serialize)]
pub(crate) struct CacheDbStatus {
    pub path: PathBuf,
    pub exists: bool,
    pub size_bytes: u64,
}

#[derive(Debug, Serialize)]
pub(crate) struct StatusOutput {
    pub paths: StorePaths,
    pub project: ScopeStatus,
    pub user: ScopeStatus,
    pub cache_db: CacheDbStatus,
    pub dream_state: DreamState,
}

pub(crate) fn resolve(ctx: &CliContext) -> Result<()> {
    output::print_resolve(&ctx.paths, ctx.json)
}

pub(crate) fn list(ctx: &CliContext, args: &ListArgs) -> Result<()> {
    let now = Timestamp::now();
    let memories = if let Some(scope) = args.scope {
        scan_memories_readonly(&ctx.paths, scope.into())?
    } else {
        let mut all = scan_memories_readonly(&ctx.paths, MemoryScope::Project)?;
        all.extend(scan_memories_readonly(&ctx.paths, MemoryScope::User)?);
        all.sort_by(Memory::cmp_by_recency);
        all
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

    output::print_list(&filtered, now, ctx.json)
}

pub(crate) fn read(ctx: &CliContext, args: ReadArgs) -> Result<()> {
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
            return Err(Error::NotFound(args.slug));
        }
        Err(err) => return Err(err.into()),
    };

    if args.raw {
        print!("{raw}");
        return Ok(());
    }

    let memory = parse_memory(&args.slug, &raw)?;
    output::print_read(&memory, ctx.json)
}

pub(crate) fn write(ctx: &CliContext, args: WriteArgs) -> Result<()> {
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

    let body = load_body(args.body, args.body_file.as_deref())?;
    let store = Store::open(ctx.paths.clone())?;

    let memory = if store.paths().memory_file(scope, &slug).exists() {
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
            sources: (!args.sources.is_empty()).then_some(args.sources),
            verify_paths: (!args.verify_paths.is_empty()).then_some(args.verify_paths),
            verify_symbols: (!args.verify_symbols.is_empty()).then_some(args.verify_symbols),
            verified_commit: args.verified_commit.map(Some),
            ..MemoryPatch::default()
        };
        store.update(scope, &slug, patch)?
    } else {
        let name = args.name.ok_or_else(|| {
            Error::InvalidArgument("--name is required when creating a new memory".to_owned())
        })?;
        let description = args.description.ok_or_else(|| {
            Error::InvalidArgument(
                "--description is required when creating a new memory".to_owned(),
            )
        })?;
        let input = NewMemory {
            slug: Some(slug),
            name,
            description,
            kind: args.kind.map_or(MemoryKind::Semantic, MemoryKind::from),
            scope,
            body: body.unwrap_or_default(),
            ttl: args.ttl,
            tags: args.tags,
            sources: args.sources,
            verify_paths: args.verify_paths,
            verify_symbols: args.verify_symbols,
            verified_commit: args.verified_commit,
        };
        store.create(input)?
    };

    output::print_write(&memory, ctx.json)
}

pub(crate) fn supersede(ctx: &CliContext, args: SupersedeArgs) -> Result<()> {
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
        sources: args.sources,
        verify_paths: args.verify_paths,
        verify_symbols: args.verify_symbols,
        verified_commit: args.verified_commit,
    };

    let (superseded, replacement) = store.supersede(scope, &args.old_slug, replacement)?;
    output::print_supersede(
        &SupersedeOutput {
            superseded,
            replacement,
        },
        ctx.json,
    )
}

pub(crate) fn delete(ctx: &CliContext, args: DeleteArgs) -> Result<()> {
    let scope = MemoryScope::from(args.scope);
    let store = Store::open(ctx.paths.clone())?;
    store.delete(scope, &args.slug)?;

    output::print_delete(
        &DeleteOutput {
            deleted: true,
            scope,
            slug: args.slug,
        },
        ctx.json,
    )
}

pub(crate) fn search(ctx: &CliContext, args: SearchArgs) -> Result<()> {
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

    output::print_search(&hits, ctx.json)
}

pub(crate) fn verify(ctx: &CliContext, args: VerifyArgs) -> Result<()> {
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

    output::print_verify(&report, ctx.json)
}

pub(crate) fn index(ctx: &CliContext, args: &IndexArgs) -> Result<()> {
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

    output::print_index(
        &IndexOutput {
            sync,
            memory_md_paths,
        },
        ctx.json,
    )
}

pub(crate) fn gc(ctx: &CliContext, args: &GcArgs) -> Result<()> {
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

    output::print_gc(&report, ctx.json)
}

pub(crate) fn dream(ctx: &CliContext, args: &DreamArgs) -> Result<()> {
    if !args.preflight {
        return Err(Error::InvalidArgument(
            "only --preflight mode is supported".to_owned(),
        ));
    }

    let config = load_config(&ctx.cwd, &ctx.paths, &ctx.env)?;
    let store = open_store(&ctx.paths, args.dry_run)?;
    let transcript_env = TranscriptEnv::from_process();
    let report = run_preflight(
        &store,
        &config,
        &transcript_env,
        &DreamPreflightOptions {
            cwd: ctx.cwd.clone(),
            scope: args.scope.map(MemoryScope::from),
            dry_run: args.dry_run,
            now: Timestamp::now(),
        },
    )?;

    output::print_dream_preflight(&report, ctx.json)
}

pub(crate) fn hook(ctx: &CliContext, args: &HookArgs) -> Result<()> {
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

pub(crate) fn status(ctx: &CliContext) -> Result<()> {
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

    output::print_status(&status_out, ctx.json)
}

pub(crate) fn migrate_claude(ctx: &CliContext, args: MigrateClaudeArgs) -> Result<()> {
    let store = open_store(&ctx.paths, args.dry_run)?;
    let report = run_migrate_claude(
        &store,
        &MigrateClaudeOptions {
            from_dir: args.from,
            cwd: Some(ctx.cwd.clone()),
            home: ctx.env.home.clone(),
            scope_override: args.scope.map(MemoryScope::from),
            dry_run: args.dry_run,
        },
    )?;

    output::print_migrate_claude(&report, ctx.json)
}

pub(crate) fn serve(ctx: &CliContext, args: &ServeArgs) -> Result<()> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    if args.mcp {
        mcp::serve(stdin.lock(), stdout.lock(), &ctx.cwd, &ctx.env)?;
    } else if args.ox_plugin {
        ox_plugin::serve(stdin.lock(), stdout.lock(), &ctx.cwd, &ctx.env)?;
    }
    Ok(())
}

fn scan_memories_readonly(paths: &StorePaths, scope: MemoryScope) -> Result<Vec<Memory>> {
    let mut memories = Vec::new();
    for entry in list_markdown_files(&paths.memories_dir(scope))? {
        let raw = fs::read_to_string(&entry.path)?;
        memories.push(parse_memory(&entry.slug, &raw)?);
    }

    memories.sort_by(Memory::cmp_by_recency);
    Ok(memories)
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
    let memories = scan_memories_readonly(paths, scope)?;
    let mut by_kind = KindCounts::default();
    let mut by_status = StatusCounts::default();
    let mut expired_unmarked = 0;

    for memory in &memories {
        match memory.frontmatter.kind {
            MemoryKind::Semantic => by_kind.semantic += 1,
            MemoryKind::Episodic => by_kind.episodic += 1,
            MemoryKind::Feedback => by_kind.feedback += 1,
            MemoryKind::Reference => by_kind.reference += 1,
        }

        let eff = memory.effective_status(now);
        if memory.frontmatter.status == MemoryStatus::Active && eff == MemoryStatus::Expired {
            expired_unmarked += 1;
        }
        match eff {
            MemoryStatus::Active => by_status.active += 1,
            MemoryStatus::Stale => by_status.stale += 1,
            MemoryStatus::Superseded => by_status.superseded += 1,
            MemoryStatus::Expired => by_status.expired += 1,
        }
    }

    let memory_md = inspect_memory_md(&paths.memory_md(scope))?;
    Ok(ScopeStatus {
        total: memories.len(),
        by_kind,
        by_status,
        expired_unmarked,
        memory_md,
    })
}

fn inspect_memory_md(path: &Path) -> Result<MemoryMdStatus> {
    match fs::read_to_string(path) {
        Ok(content) => Ok(MemoryMdStatus {
            path: path.to_path_buf(),
            exists: true,
            lines: content.lines().count(),
            max_lines: MAX_MEMORY_MD_LINES,
            bytes: content.len(),
            max_bytes: MAX_MEMORY_MD_BYTES,
        }),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(MemoryMdStatus {
            path: path.to_path_buf(),
            exists: false,
            lines: 0,
            max_lines: MAX_MEMORY_MD_LINES,
            bytes: 0,
            max_bytes: MAX_MEMORY_MD_BYTES,
        }),
        Err(err) => Err(err.into()),
    }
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
