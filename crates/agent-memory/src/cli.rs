//! Command-line argument definitions and subcommand dispatch.

mod commands;
mod output;

use std::env;
use std::path::PathBuf;

use clap::{ArgGroup, Args, CommandFactory as _, Parser, Subcommand, ValueEnum};

use crate::error::Result;
use crate::hooks::{HookEvent, HookHarness};
use crate::model::{MemoryKind, MemoryScope, MemoryStatus};
use crate::paths::{PathEnv, StorePaths};

/// Command-line interface for `agent-memory`.
#[derive(Debug, Parser)]
#[command(name = "agent-memory", version, about)]
pub struct Cli {
    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,

    /// Working directory used for project resolution and verification.
    #[arg(long, global = true, value_name = "PATH")]
    pub cwd: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Command,
}

impl Cli {
    /// Parses CLI arguments and enforces cross-level flag conflicts.
    pub fn parse_validated() -> Self {
        let cli = Self::parse();
        if cli.json && matches!(cli.command, Command::Read(ReadArgs { raw: true, .. })) {
            Self::command()
                .error(
                    clap::error::ErrorKind::ArgumentConflict,
                    "the argument '--raw' cannot be used with '--json'",
                )
                .exit();
        }
        cli
    }
}

/// Supported CLI subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Resolve and display store and cache paths without creating directories.
    Resolve,

    /// List memories with optional scope, kind, status, and tag filters.
    List(ListArgs),

    /// Read a single memory by slug.
    Read(ReadArgs),

    /// Create or update a memory entry.
    Write(WriteArgs),

    /// Mark an existing memory superseded and create its replacement.
    Supersede(SupersedeArgs),

    /// Delete a memory entry by slug.
    Delete(DeleteArgs),

    /// Search memories using the SQLite FTS5 index.
    Search(SearchArgs),

    /// Verify memory paths, commits, and symbols against the repository.
    Verify(VerifyArgs),

    /// Synchronize or rebuild the SQLite search index and optional `MEMORY.md`.
    Index(IndexArgs),

    /// Mark expired memories and optionally prune inactive entries.
    Gc(GcArgs),

    /// Run zero-token consolidation preflight and render the dream prompt.
    Dream(DreamArgs),

    /// Handle a coding-agent lifecycle hook and evaluate auto-dream gates.
    Hook(HookArgs),

    /// Show store health, counts, index size, and dream state without mutating disk.
    Status,

    /// Import memories from a Claude Code memory directory.
    MigrateClaude(MigrateClaudeArgs),

    /// Run a protocol server over stdio.
    Serve(ServeArgs),
}

/// CLI scope argument mapping to [`MemoryScope`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ScopeArg {
    Project,
    User,
}

impl From<ScopeArg> for MemoryScope {
    fn from(value: ScopeArg) -> Self {
        match value {
            ScopeArg::Project => Self::Project,
            ScopeArg::User => Self::User,
        }
    }
}

/// CLI kind argument mapping to [`MemoryKind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum KindArg {
    Semantic,
    Episodic,
    Feedback,
    Reference,
}

impl From<KindArg> for MemoryKind {
    fn from(value: KindArg) -> Self {
        match value {
            KindArg::Semantic => Self::Semantic,
            KindArg::Episodic => Self::Episodic,
            KindArg::Feedback => Self::Feedback,
            KindArg::Reference => Self::Reference,
        }
    }
}

/// CLI status argument mapping to [`MemoryStatus`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum StatusArg {
    Active,
    Stale,
    Superseded,
    Expired,
}

impl From<StatusArg> for MemoryStatus {
    fn from(value: StatusArg) -> Self {
        match value {
            StatusArg::Active => Self::Active,
            StatusArg::Stale => Self::Stale,
            StatusArg::Superseded => Self::Superseded,
            StatusArg::Expired => Self::Expired,
        }
    }
}

/// Arguments for `agent-memory list`.
#[derive(Debug, Args)]
pub struct ListArgs {
    /// Filter memories to a single scope.
    #[arg(long, value_enum)]
    pub scope: Option<ScopeArg>,

    /// Filter memories by knowledge kind.
    #[arg(long, value_enum)]
    pub kind: Option<KindArg>,

    /// Filter memories by effective lifecycle status.
    #[arg(long, value_enum)]
    pub status: Option<StatusArg>,

    /// Include expired memories when no explicit status filter is set.
    #[arg(long)]
    pub include_expired: bool,

    /// Require memories to carry every specified tag (repeatable).
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,
}

/// Arguments for `agent-memory read`.
#[derive(Debug, Args)]
pub struct ReadArgs {
    /// Memory slug to read.
    pub slug: String,

    /// Scope to read from (auto-detected when unambiguous).
    #[arg(long, value_enum)]
    pub scope: Option<ScopeArg>,

    /// Print the raw Markdown file including YAML frontmatter.
    #[arg(long, conflicts_with = "json")]
    pub raw: bool,
}

/// Arguments for `agent-memory write`.
#[derive(Debug, Args)]
pub struct WriteArgs {
    /// Explicit memory slug (derived from `--name` when omitted).
    #[arg(long)]
    pub slug: Option<String>,

    /// Human-readable memory title (required when creating a new memory).
    #[arg(long)]
    pub name: Option<String>,

    /// Short one-line summary for index and search listings (required when creating).
    #[arg(long)]
    pub description: Option<String>,

    /// Knowledge kind (defaults to `semantic` when creating).
    #[arg(long, value_enum)]
    pub kind: Option<KindArg>,

    /// Target scope for the memory.
    #[arg(long, value_enum, default_value_t = ScopeArg::Project)]
    pub scope: ScopeArg,

    /// Relative expiration duration such as `7d` or `24h`.
    #[arg(long, conflicts_with = "clear_ttl")]
    pub ttl: Option<String>,

    /// Remove any existing expiration TTL when updating a memory.
    #[arg(long)]
    pub clear_ttl: bool,

    /// Tag to attach to the memory (repeatable; replaces existing tags on update).
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,

    /// Source URL, session ID, or citation for the memory (repeatable).
    #[arg(long = "source", value_name = "SOURCE")]
    pub sources: Vec<String>,

    /// Repository-relative file path to verify for drift (repeatable).
    #[arg(long = "verify-path", value_name = "PATH")]
    pub verify_paths: Vec<String>,

    /// Symbol name to verify inside verified paths (repeatable).
    #[arg(long = "verify-symbol", value_name = "SYMBOL")]
    pub verify_symbols: Vec<String>,

    /// Git commit hash at which the memory was last verified.
    #[arg(long)]
    pub verified_commit: Option<String>,

    /// Inline Markdown body text.
    #[arg(long, conflicts_with = "body_file")]
    pub body: Option<String>,

    /// Read the Markdown body from a file path (or `-` for stdin).
    #[arg(long, value_name = "PATH", conflicts_with = "body")]
    pub body_file: Option<PathBuf>,
}

/// Arguments for `agent-memory supersede`.
#[derive(Debug, Args)]
pub struct SupersedeArgs {
    /// Slug of the existing memory to mark superseded.
    pub old_slug: String,

    /// Scope containing the existing and replacement memories.
    #[arg(long, value_enum, default_value_t = ScopeArg::Project)]
    pub scope: ScopeArg,

    /// Explicit slug for the replacement memory (derived from `--name` when omitted).
    #[arg(long)]
    pub slug: Option<String>,

    /// Human-readable title for the replacement memory.
    #[arg(long)]
    pub name: String,

    /// Short one-line summary for the replacement memory.
    #[arg(long)]
    pub description: String,

    /// Knowledge kind for the replacement memory.
    #[arg(long, value_enum, default_value_t = KindArg::Semantic)]
    pub kind: KindArg,

    /// Relative expiration duration for the replacement memory.
    #[arg(long)]
    pub ttl: Option<String>,

    /// Tag to attach to the replacement memory (repeatable).
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,

    /// Source URL, session ID, or citation for the replacement memory (repeatable).
    #[arg(long = "source", value_name = "SOURCE")]
    pub sources: Vec<String>,

    /// Repository-relative file path to verify for drift (repeatable).
    #[arg(long = "verify-path", value_name = "PATH")]
    pub verify_paths: Vec<String>,

    /// Symbol name to verify inside verified paths (repeatable).
    #[arg(long = "verify-symbol", value_name = "SYMBOL")]
    pub verify_symbols: Vec<String>,

    /// Git commit hash at which the replacement memory was verified.
    #[arg(long)]
    pub verified_commit: Option<String>,

    /// Inline Markdown body text for the replacement memory.
    #[arg(long, conflicts_with = "body_file")]
    pub body: Option<String>,

    /// Read the replacement Markdown body from a file path (or `-` for stdin).
    #[arg(long, value_name = "PATH", conflicts_with = "body")]
    pub body_file: Option<PathBuf>,
}

/// Arguments for `agent-memory delete`.
#[derive(Debug, Args)]
pub struct DeleteArgs {
    /// Memory slug to delete.
    pub slug: String,

    /// Scope containing the memory to delete.
    #[arg(long, value_enum, default_value_t = ScopeArg::Project)]
    pub scope: ScopeArg,
}

/// Arguments for `agent-memory search`.
#[derive(Debug, Args)]
pub struct SearchArgs {
    /// Full-text search query.
    pub query: String,

    /// Limit results to one or more scopes (repeatable).
    #[arg(long = "scope", value_enum)]
    pub scopes: Vec<ScopeArg>,

    /// Limit results to one or more memory kinds (repeatable).
    #[arg(long = "kind", value_enum)]
    pub kinds: Vec<KindArg>,

    /// Require results to carry every specified tag (repeatable).
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,

    /// Include stale memories in search results.
    #[arg(long)]
    pub include_stale: bool,

    /// Include superseded memories in search results.
    #[arg(long)]
    pub include_superseded: bool,

    /// Include expired memories in search results.
    #[arg(long)]
    pub include_expired: bool,

    /// Maximum number of search hits to return.
    #[arg(long)]
    pub limit: Option<usize>,
}

/// Arguments for `agent-memory verify`.
#[derive(Debug, Args)]
pub struct VerifyArgs {
    /// Limit verification to a single scope.
    #[arg(long, value_enum)]
    pub scope: Option<ScopeArg>,

    /// Verify only the memory with this slug.
    #[arg(long)]
    pub slug: Option<String>,

    /// Report drift without marking memories stale on disk.
    #[arg(long)]
    pub dry_run: bool,

    /// Update `verified_commit` to `HEAD` on clean memories.
    #[arg(long)]
    pub refresh_commit: bool,
}

/// Arguments for `agent-memory index`.
#[derive(Debug, Args)]
pub struct IndexArgs {
    /// Drop and rebuild the SQLite search index from scratch.
    #[arg(long)]
    pub rebuild: bool,

    /// Also regenerate `MEMORY.md` index files for both scopes.
    #[arg(long)]
    pub memory_md: bool,
}

/// Arguments for `agent-memory gc`.
#[derive(Debug, Args)]
#[command(group(
    ArgGroup::new("prune_mode")
        .multiple(true)
))]
pub struct GcArgs {
    /// Limit garbage collection to a single scope.
    #[arg(long, value_enum)]
    pub scope: Option<ScopeArg>,

    /// Delete expired and superseded memories.
    #[arg(long, group = "prune_mode")]
    pub prune: bool,

    /// Prune inactive memories older than this duration (such as `30d`).
    #[arg(long, value_name = "TTL", group = "prune_mode")]
    pub older_than: Option<String>,

    /// Also delete stale memories when pruning (requires `--prune` or `--older-than`).
    #[arg(long, requires = "prune_mode")]
    pub include_stale: bool,

    /// Report planned actions without mutating files on disk.
    #[arg(long)]
    pub dry_run: bool,
}

/// Arguments for `agent-memory dream`.
#[derive(Debug, Args)]
#[command(group(
    ArgGroup::new("mode")
        .required(true)
        .multiple(false)
))]
pub struct DreamArgs {
    /// Run the deterministic zero-token preflight and output the consolidation prompt.
    #[arg(long, group = "mode")]
    pub preflight: bool,

    /// Record a completed consolidation run and advance dream state.
    #[arg(long, group = "mode", conflicts_with_all = ["dry_run", "scope"])]
    pub complete: bool,

    /// Skip locking, backups, and on-disk mutations.
    #[arg(long)]
    pub dry_run: bool,

    /// Limit verification and GC checks to a single memory scope.
    #[arg(long, value_enum)]
    pub scope: Option<ScopeArg>,
}

/// CLI harness argument mapping to [`HookHarness`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum HookHarnessArg {
    Claude,
    Codex,
    Omp,
    Ox,
    Generic,
}

impl From<HookHarnessArg> for HookHarness {
    fn from(value: HookHarnessArg) -> Self {
        match value {
            HookHarnessArg::Claude => Self::Claude,
            HookHarnessArg::Codex => Self::Codex,
            HookHarnessArg::Omp => Self::Omp,
            HookHarnessArg::Ox => Self::Ox,
            HookHarnessArg::Generic => Self::Generic,
        }
    }
}

/// CLI hook event argument mapping to [`HookEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum HookEventArg {
    SessionStart,
    SessionEnd,
    Stop,
}

impl From<HookEventArg> for HookEvent {
    fn from(value: HookEventArg) -> Self {
        match value {
            HookEventArg::SessionStart => Self::SessionStart,
            HookEventArg::SessionEnd => Self::SessionEnd,
            HookEventArg::Stop => Self::Stop,
        }
    }
}

/// Arguments for `agent-memory hook`.
#[derive(Debug, Args)]
pub struct HookArgs {
    /// Harness invoking the hook.
    #[arg(value_enum)]
    pub harness: HookHarnessArg,

    /// Lifecycle event (read from stdin JSON when omitted).
    #[arg(long, value_enum)]
    pub event: Option<HookEventArg>,
}

/// Arguments for `agent-memory migrate-claude`.
#[derive(Debug, Args)]
pub struct MigrateClaudeArgs {
    /// Source Claude Code memory directory (auto-discovered when omitted).
    #[arg(long, value_name = "DIR")]
    pub from: Option<PathBuf>,

    /// Override target scope for all imported memories.
    #[arg(long, value_enum)]
    pub scope: Option<ScopeArg>,

    /// Preview migration actions without writing memories to disk.
    #[arg(long)]
    pub dry_run: bool,
}

/// Arguments for `agent-memory serve`.
#[derive(Debug, Args)]
#[command(group(
    ArgGroup::new("mode")
        .required(true)
        .multiple(false)
))]
pub struct ServeArgs {
    /// Serve the Model Context Protocol (MCP) over stdio.
    #[arg(long, group = "mode")]
    pub mcp: bool,

    /// Serve the `ox-protocol` v1 plugin interface over stdio.
    #[arg(long, group = "mode")]
    pub ox_plugin: bool,
}

pub(crate) struct CliContext {
    pub cwd: PathBuf,
    pub env: PathEnv,
    pub paths: StorePaths,
    pub json: bool,
}

/// Executes a parsed [`Cli`] command and writes its output to stdout.
pub fn run(cli: Cli) -> Result<()> {
    let cwd = match cli.cwd {
        Some(dir) => dir,
        None => env::current_dir()?,
    };
    let env = PathEnv::from_process();
    let paths = StorePaths::resolve(&cwd, &env)?;
    let ctx = CliContext {
        cwd,
        env,
        paths,
        json: cli.json,
    };

    match cli.command {
        Command::Resolve => commands::resolve(&ctx),
        Command::List(args) => commands::list(&ctx, &args),
        Command::Read(args) => commands::read(&ctx, args),
        Command::Write(args) => commands::write(&ctx, args),
        Command::Supersede(args) => commands::supersede(&ctx, args),
        Command::Delete(args) => commands::delete(&ctx, args),
        Command::Search(args) => commands::search(&ctx, args),
        Command::Verify(args) => commands::verify(&ctx, args),
        Command::Index(args) => commands::index(&ctx, &args),
        Command::Gc(args) => commands::gc(&ctx, &args),
        Command::Dream(args) => commands::dream(&ctx, &args),
        Command::Hook(args) => commands::hook(&ctx, &args),
        Command::Status => commands::status(&ctx),
        Command::MigrateClaude(args) => commands::migrate_claude(&ctx, args),
        Command::Serve(args) => commands::serve(&ctx, &args),
    }
}
