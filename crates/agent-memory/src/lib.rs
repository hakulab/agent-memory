use indoc::indoc;

pub mod error;
mod fs_util;
pub mod index;
pub mod markdown;
pub mod model;
pub mod paths;
pub mod state;
pub mod store;

pub use error::{Error, Result};
pub use index::{MemoryIndex, SearchHit, SearchQuery, SyncReport};
pub use markdown::{
    MAX_MEMORY_MD_BYTES, MAX_MEMORY_MD_LINES, parse_memory, render_memory, render_memory_md,
    slugify, validate_slug,
};
pub use model::{
    Frontmatter, Memory, MemoryKind, MemoryPatch, MemoryScope, MemoryStatus, NewMemory,
    PromotionInfo, ProposalInfo, generate_memory_id, parse_ttl,
};
pub use paths::{PathEnv, ProjectKey, ProjectKeySource, StorePaths, normalize_git_remote};
pub use state::{ConsolidateLock, DREAM_STATE_SCHEMA_VERSION, DreamState};
pub use store::Store;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub const USAGE: &str = indoc! {"
    Usage: agent-memory [OPTIONS]

    Options:
      -h, --help     Print help
      -V, --version  Print version"};

pub fn render_cli(args: &[String]) -> std::result::Result<String, String> {
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        [] | ["-h" | "--help"] => Ok(USAGE.to_owned()),
        ["-V" | "--version"] => Ok(format!("agent-memory {VERSION}")),
        [first] => Err(format!("unknown argument: {first}\n\n{USAGE}")),
        [_, trailing, ..] => Err(format!("unexpected argument: {trailing}\n\n{USAGE}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_usage_for_help_and_empty_args() {
        let empty = render_cli(&[]);
        let short = render_cli(&["-h".to_owned()]);
        let long = render_cli(&["--help".to_owned()]);

        assert_eq!(empty, Ok(USAGE.to_owned()));
        assert_eq!(short, Ok(USAGE.to_owned()));
        assert_eq!(long, Ok(USAGE.to_owned()));
    }

    #[test]
    fn renders_version_for_short_and_long_flags() {
        let expected = format!("agent-memory {VERSION}");

        let short = render_cli(&["-V".to_owned()]);
        let long = render_cli(&["--version".to_owned()]);

        assert_eq!(short, Ok(expected.clone()));
        assert_eq!(long, Ok(expected));
    }

    #[test]
    fn rejects_unknown_argument() {
        let args = vec!["--bogus".to_owned()];

        let err = render_cli(&args).unwrap_err();

        assert!(err.starts_with("unknown argument: --bogus"));
        assert!(err.contains(USAGE));
    }

    #[test]
    fn rejects_trailing_arguments() {
        let args = vec!["--version".to_owned(), "--bogus".to_owned()];

        let err = render_cli(&args).unwrap_err();

        assert!(err.starts_with("unexpected argument: --bogus"));
        assert!(err.contains(USAGE));
    }
}
