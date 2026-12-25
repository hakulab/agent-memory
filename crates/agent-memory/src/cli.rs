//! Command-line argument definitions and subcommand dispatch.

mod commands;
mod output;

use std::env;
use std::path::PathBuf;

use clap::{ArgGroup, Args, CommandFactory as _, Parser, Subcommand, ValueEnum};

use crate::error::Result;
use crate::hooks::{HookEvent, HookHarness};
use crate::model::{MemoryKind, MemoryScope};
use crate::paths::{PathEnv, StorePaths};

/// Command-line interface for `agent-memory`.
#[derive(Debug, Parser)]
#[command(name = "agent-memory", version, about)]
pub struct Cli {
    /// Emit machine-readable JSON output.
    #[arg(long, global = true)]
    pub json: bool,

    /// Working directory used for project resolution.
    #[arg(long, global = true, value_name = "PATH")]
    pub cwd: Option<PathBuf>,

    /// Subcommand to execute.
    #[command(subcommand)]
    pub command: Command,
}

impl Cli {
    /// Parses CLI arguments and enforces cross-level flag conflicts.
    pub fn parse_validated() -> Self {
        match Self::try_parse_validated_from(env::args_os()) {
            Ok(cli) => cli,
            Err(err) => err.exit(),
        }
    }

    fn try_parse_validated_from<I, T>(itr: I) -> std::result::Result<Self, clap::Error>
    where
        I: IntoIterator<Item = T>,
        T: Into<std::ffi::OsString> + Clone,
    {
        let cli = Self::try_parse_from(itr)?;
        // Clap's `conflicts_with = "json"` on `ReadArgs::raw` does not fire when global `--json`
        // precedes the subcommand (`--json read <slug> --raw`).
        if cli.json && matches!(cli.command, Command::Read(ReadArgs { raw: true, .. })) {
            return Err(Self::command().error(
                clap::error::ErrorKind::ArgumentConflict,
                "the argument '--raw' cannot be used with '--json'",
            ));
        }
        Ok(cli)
    }
}

/// Supported CLI subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Resolve and display store and cache paths without creating directories.
    Resolve,

    /// List memories with optional scope, kind, and tag filters.
    List(ListArgs),

    /// Read a single memory by slug.
    Read(ReadArgs),

    /// Create or update a memory entry.
    Write(WriteArgs),

    /// Delete a memory entry by slug.
    Delete(DeleteArgs),

    /// Search memories using the SQLite FTS5 index.
    Search(SearchArgs),

    /// Synchronize or rebuild the SQLite search index and optional `MEMORY.md`.
    Index(IndexArgs),

    /// Run consolidation preflight (`--preflight`) or record completion (`--complete`).
    Dream(DreamArgs),

    /// Handle a coding-agent lifecycle hook and evaluate auto-dream gates.
    Hook(HookArgs),

    /// Show store health, counts, index size, and dream state without mutating disk.
    Status,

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
    User,
    Feedback,
    Project,
    Reference,
}

impl From<KindArg> for MemoryKind {
    fn from(value: KindArg) -> Self {
        match value {
            KindArg::User => Self::User,
            KindArg::Feedback => Self::Feedback,
            KindArg::Project => Self::Project,
            KindArg::Reference => Self::Reference,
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

    /// Memory kind (defaults to `project` when creating).
    #[arg(long, value_enum)]
    pub kind: Option<KindArg>,

    /// Target scope for the memory.
    #[arg(long, value_enum, default_value_t = ScopeArg::Project)]
    pub scope: ScopeArg,

    /// Tag to attach to the memory (repeatable, replaces existing tags on update).
    #[arg(long = "tag", value_name = "TAG")]
    pub tags: Vec<String>,

    /// Inline Markdown body text.
    #[arg(long, allow_hyphen_values = true, conflicts_with = "body_file")]
    pub body: Option<String>,

    /// Read the Markdown body from a file path (or `-` for stdin).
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
    #[arg(allow_hyphen_values = true)]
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

    /// Maximum number of search hits to return.
    #[arg(long)]
    pub limit: Option<usize>,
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

/// Arguments for `agent-memory dream`.
#[derive(Debug, Args)]
#[command(group(
    ArgGroup::new("mode")
        .required(true)
        .multiple(false)
))]
pub struct DreamArgs {
    /// Emit deterministic preflight telemetry and a pointer to the `memory-dream` skill.
    #[arg(long, group = "mode")]
    pub preflight: bool,

    /// Record a completed consolidation run and advance dream state.
    #[arg(long, group = "mode", conflicts_with_all = ["dry_run", "scope"])]
    pub complete: bool,

    /// Skip locking, backups, and on-disk mutations.
    #[arg(long)]
    pub dry_run: bool,

    /// Limit preflight backup to a single memory scope.
    #[arg(long, value_enum)]
    pub scope: Option<ScopeArg>,
}

/// CLI harness argument mapping to [`HookHarness`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum HookHarnessArg {
    Claude,
    Codex,
    Agy,
    Omp,
    Ox,
    Generic,
}

impl From<HookHarnessArg> for HookHarness {
    fn from(value: HookHarnessArg) -> Self {
        match value {
            HookHarnessArg::Claude => Self::Claude,
            HookHarnessArg::Codex => Self::Codex,
            HookHarnessArg::Agy => Self::Agy,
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

struct CliContext {
    env: PathEnv,
    paths: StorePaths,
    json: bool,
}

/// Executes a parsed [`Cli`] command and writes its output to stdout.
pub fn run(cli: Cli) -> Result<()> {
    let cwd_explicit = cli.cwd.is_some();
    let cwd = match cli.cwd {
        Some(dir) => dir,
        None => env::current_dir()?,
    };
    let env = PathEnv::from_process();

    if let Command::Serve(args) = cli.command {
        return commands::serve(&cwd, &env, &args);
    }

    if let Command::Hook(args) = cli.command {
        return commands::hook(&cwd, cwd_explicit, &env, cli.json, &args);
    }

    let paths = StorePaths::resolve(&cwd, &env)?;
    let ctx = CliContext {
        env,
        paths,
        json: cli.json,
    };

    match cli.command {
        Command::Resolve => commands::resolve(&ctx),
        Command::List(args) => commands::list(&ctx, &args),
        Command::Read(args) => commands::read(&ctx, &args),
        Command::Write(args) => commands::write(&ctx, args),
        Command::Delete(args) => commands::delete(&ctx, args),
        Command::Search(args) => commands::search(&ctx, args),
        Command::Index(args) => commands::index(&ctx, &args),
        Command::Dream(args) => commands::dream(&ctx, &args),
        Command::Status => commands::status(&ctx),
        Command::Hook(_) | Command::Serve(_) => {
            unreachable!("Command::Hook and Command::Serve are dispatched above")
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::error::ErrorKind;

    use super::*;

    #[test]
    fn read_raw_conflicts_with_global_json_in_either_flag_order() {
        for argv in [
            ["agent-memory", "--json", "read", "note", "--raw"],
            ["agent-memory", "read", "note", "--raw", "--json"],
        ] {
            let err = Cli::try_parse_validated_from(argv).unwrap_err();
            assert_eq!(
                err.kind(),
                ErrorKind::ArgumentConflict,
                "expected ArgumentConflict for {argv:?}, got {err}"
            );
        }
    }
}
