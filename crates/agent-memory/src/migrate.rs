//! Importer for Claude Code Markdown memory directories.

use std::collections::HashSet;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::fs_util::list_markdown_files;
use crate::markdown::slugify;
use crate::model::{MemoryKind, MemoryScope, NewMemory};
use crate::store::Store;

const MAX_FALLBACK_DESCRIPTION_CHARS: usize = 160;

/// Options controlling Claude Code memory import.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct MigrateClaudeOptions {
    pub from_dir: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub scope_override: Option<MemoryScope>,
    pub dry_run: bool,
}

/// Outcome recorded for a single candidate file during Claude migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MigrateAction {
    Imported,
    WouldImport,
    SkippedExisting,
    SkippedIndex,
    Failed,
}

/// Per-file result entry in [`MigrateReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MigrateEntry {
    pub source_path: PathBuf,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slug: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<MemoryScope>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<MemoryKind>,
    pub action: MigrateAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Summary report returned by [`migrate_claude`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MigrateReport {
    pub source_dir: PathBuf,
    pub dry_run: bool,
    pub imported: usize,
    pub would_import: usize,
    pub skipped_existing: usize,
    pub skipped_index: usize,
    pub failed: usize,
    pub entries: Vec<MigrateEntry>,
}

#[derive(Debug, Default, Deserialize)]
struct ClaudeFrontmatter {
    name: Option<String>,
    description: Option<String>,
    #[serde(rename = "type")]
    memory_type: Option<String>,
}

/// Imports Markdown memories from a Claude Code memory directory into `store`.
pub fn migrate_claude(store: &Store, options: &MigrateClaudeOptions) -> Result<MigrateReport> {
    let source_dir = resolve_source_dir(options)?;
    let files = collect_markdown_files(&source_dir)?;

    let mut report = MigrateReport {
        source_dir,
        dry_run: options.dry_run,
        imported: 0,
        would_import: 0,
        skipped_existing: 0,
        skipped_index: 0,
        failed: 0,
        entries: Vec::new(),
    };

    let mut claimed = HashSet::new();
    let mut dirty_scopes = HashSet::new();

    for path in files {
        let entry = import_single_file(store, &path, options, &mut claimed);
        match entry.action {
            MigrateAction::Imported => {
                report.imported += 1;
                if let Some(scope) = entry.scope {
                    dirty_scopes.insert(scope);
                }
            }
            MigrateAction::WouldImport => report.would_import += 1,
            MigrateAction::SkippedExisting => report.skipped_existing += 1,
            MigrateAction::SkippedIndex => report.skipped_index += 1,
            MigrateAction::Failed => report.failed += 1,
        }
        report.entries.push(entry);
    }

    for scope in dirty_scopes {
        store.rebuild_memory_md(scope)?;
    }

    Ok(report)
}

/// Resolves `~/.claude/projects/<encoded-cwd>/memory` for `cwd`.
pub fn discover_claude_memory_dir(cwd: &Path, home: Option<&Path>) -> Result<PathBuf> {
    let home_dir = match home {
        Some(dir) => dir.to_path_buf(),
        None => env::var_os("HOME")
            .filter(|val| !val.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| Error::PathResolution("HOME is not set".to_owned()))?,
    };

    let canonical = fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let encoded = encode_claude_project_path(&canonical);

    Ok(home_dir
        .join(".claude")
        .join("projects")
        .join(encoded)
        .join("memory"))
}

/// Encodes `path` into Claude Code's project directory segment format.
pub fn encode_claude_project_path(path: &Path) -> String {
    path.to_string_lossy()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' {
                ch
            } else {
                '-'
            }
        })
        .collect()
}

/// Maps a Claude Code frontmatter `type` value to a `(MemoryKind, MemoryScope)` pair.
pub fn map_claude_type(claude_type: Option<&str>) -> (MemoryKind, MemoryScope) {
    match claude_type
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("user") => (MemoryKind::Semantic, MemoryScope::User),
        Some("feedback") => (MemoryKind::Feedback, MemoryScope::Project),
        Some("reference") => (MemoryKind::Reference, MemoryScope::Project),
        _ => (MemoryKind::Semantic, MemoryScope::Project),
    }
}

fn resolve_source_dir(options: &MigrateClaudeOptions) -> Result<PathBuf> {
    if let Some(dir) = &options.from_dir {
        return Ok(dir.clone());
    }
    let cwd = match &options.cwd {
        Some(dir) => dir.clone(),
        None => env::current_dir()?,
    };
    discover_claude_memory_dir(&cwd, options.home.as_deref())
}

fn collect_markdown_files(source_dir: &Path) -> Result<Vec<PathBuf>> {
    if !source_dir.exists() {
        let dir_display = source_dir.display();
        return Err(Error::Io(io::Error::new(
            io::ErrorKind::NotFound,
            format!("claude memory directory not found: {dir_display}"),
        )));
    }

    let mut files: Vec<PathBuf> = list_markdown_files(source_dir)?
        .into_iter()
        .map(|entry| entry.path)
        .collect();
    files.sort();
    Ok(files)
}

fn import_single_file(
    store: &Store,
    path: &Path,
    options: &MigrateClaudeOptions,
    claimed: &mut HashSet<(MemoryScope, String)>,
) -> MigrateEntry {
    if path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("MEMORY.md"))
    {
        return MigrateEntry {
            source_path: path.to_path_buf(),
            slug: None,
            scope: None,
            kind: None,
            action: MigrateAction::SkippedIndex,
            detail: None,
        };
    }

    let raw = match fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) => return failed_entry(path, None, None, None, err.to_string()),
    };

    let (frontmatter, body) = match split_optional_frontmatter(&raw) {
        Ok(parsed) => parsed,
        Err(err) => return failed_entry(path, None, None, None, err.to_string()),
    };

    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let name = derive_name(frontmatter.name.as_deref(), &body, stem);
    let slug = derive_slug(stem, &name);
    if slug.is_empty() {
        return failed_entry(
            path,
            None,
            None,
            None,
            "could not derive a valid slug from filename or name".to_owned(),
        );
    }

    let description = derive_description(frontmatter.description.as_deref(), &body, &name);
    let (kind, default_scope) = map_claude_type(frontmatter.memory_type.as_deref());
    let scope = options.scope_override.unwrap_or(default_scope);

    let key = (scope, slug.clone());
    if claimed.contains(&key) || store.paths().memory_file(scope, &slug).exists() {
        return migrate_entry(path, slug, scope, kind, MigrateAction::SkippedExisting);
    }

    if options.dry_run {
        claimed.insert(key);
        return migrate_entry(path, slug, scope, kind, MigrateAction::WouldImport);
    }

    let source_display = path.display();
    let input = NewMemory {
        slug: Some(slug.clone()),
        name,
        description,
        kind,
        scope,
        body,
        ttl: None,
        tags: vec!["migrated-from-claude".to_owned()],
        sources: vec![format!("claude-code:{source_display}")],
        verify_paths: Vec::new(),
        verify_symbols: Vec::new(),
        verified_commit: None,
    };

    match store.create_without_rebuild(input) {
        Ok(_) => {
            claimed.insert(key);
            migrate_entry(path, slug, scope, kind, MigrateAction::Imported)
        }
        Err(Error::AlreadyExists(_)) => {
            claimed.insert(key);
            migrate_entry(path, slug, scope, kind, MigrateAction::SkippedExisting)
        }
        Err(err) => failed_entry(path, Some(slug), Some(scope), Some(kind), err.to_string()),
    }
}

fn split_optional_frontmatter(raw: &str) -> Result<(ClaudeFrontmatter, String)> {
    let normalized = raw.replace("\r\n", "\n");
    let Some(rest) = normalized.strip_prefix("---\n") else {
        return Ok((ClaudeFrontmatter::default(), normalized));
    };

    let mut offset = 0;
    let mut closing = None;
    for line in rest.split_inclusive('\n') {
        let trimmed = line.strip_suffix('\n').unwrap_or(line);
        if trimmed == "---" {
            closing = Some((offset, offset + line.len()));
            break;
        }
        offset += line.len();
    }

    let Some((yaml_end, body_start)) = closing else {
        return Err(Error::InvalidFrontmatter(
            "unterminated YAML frontmatter".to_owned(),
        ));
    };

    let yaml = &rest[..yaml_end];
    let fm: ClaudeFrontmatter = if yaml.trim().is_empty() {
        ClaudeFrontmatter::default()
    } else {
        serde_saphyr::from_str(yaml)?
    };

    let raw_body = &rest[body_start..];
    let body = raw_body.strip_prefix('\n').unwrap_or(raw_body).to_owned();
    Ok((fm, body))
}

fn derive_name(frontmatter_name: Option<&str>, body: &str, stem: &str) -> String {
    if let Some(name) = frontmatter_name.map(str::trim).filter(|s| !s.is_empty()) {
        return name.to_owned();
    }
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(heading) = trimmed.strip_prefix('#') {
            let clean = heading.trim_start_matches('#').trim();
            if !clean.is_empty() {
                return clean.to_owned();
            }
        }
    }
    if stem.is_empty() {
        "Imported Memory".to_owned()
    } else {
        stem.replace(['_', '-'], " ")
    }
}

fn derive_slug(stem: &str, name: &str) -> String {
    let from_stem = slugify(stem);
    if from_stem.is_empty() {
        slugify(name)
    } else {
        from_stem
    }
}

fn derive_description(frontmatter_desc: Option<&str>, body: &str, name: &str) -> String {
    if let Some(desc) = frontmatter_desc.map(str::trim).filter(|s| !s.is_empty()) {
        return desc.to_owned();
    }
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        return trimmed
            .chars()
            .take(MAX_FALLBACK_DESCRIPTION_CHARS)
            .collect();
    }
    name.to_owned()
}

fn migrate_entry(
    path: &Path,
    slug: String,
    scope: MemoryScope,
    kind: MemoryKind,
    action: MigrateAction,
) -> MigrateEntry {
    MigrateEntry {
        source_path: path.to_path_buf(),
        slug: Some(slug),
        scope: Some(scope),
        kind: Some(kind),
        action,
        detail: None,
    }
}

fn failed_entry(
    path: &Path,
    slug: Option<String>,
    scope: Option<MemoryScope>,
    kind: Option<MemoryKind>,
    detail: String,
) -> MigrateEntry {
    MigrateEntry {
        source_path: path.to_path_buf(),
        slug,
        scope,
        kind,
        action: MigrateAction::Failed,
        detail: Some(detail),
    }
}

#[cfg(test)]
mod tests {
    use indoc::indoc;
    use tempfile::TempDir;

    use super::*;
    use crate::test_support::test_store;

    #[test]
    fn migrate_claude_imports_with_and_without_frontmatter_and_is_idempotent() {
        let (temp, store) = test_store();
        let claude_dir = temp.path().join("claude-memory");
        fs::create_dir_all(&claude_dir).unwrap();

        fs::write(claude_dir.join("MEMORY.md"), "# Index\n").unwrap();
        fs::write(
            claude_dir.join("user_preferences.md"),
            indoc! {"
                ---
                name: User Preferences
                description: Preferred test workflow
                type: user
                ---

                Always run fast checks first.
                "
            },
        )
        .unwrap();
        fs::write(
            claude_dir.join("plain_note.md"),
            indoc! {"
                # Plain Note

                Captured without YAML frontmatter.
                "
            },
        )
        .unwrap();

        let dry = migrate_claude(
            &store,
            &MigrateClaudeOptions {
                from_dir: Some(claude_dir.clone()),
                dry_run: true,
                ..MigrateClaudeOptions::default()
            },
        )
        .unwrap();
        assert_eq!(dry.would_import, 2);
        assert_eq!(dry.skipped_index, 1);
        assert_eq!(store.list_all().unwrap(), Vec::new());

        let first = migrate_claude(
            &store,
            &MigrateClaudeOptions {
                from_dir: Some(claude_dir.clone()),
                ..MigrateClaudeOptions::default()
            },
        )
        .unwrap();
        assert_eq!(first.imported, 2);
        assert_eq!(first.skipped_index, 1);

        let user_mem = store.get(MemoryScope::User, "user-preferences").unwrap();
        assert_eq!(user_mem.frontmatter.kind, MemoryKind::Semantic);
        assert_eq!(user_mem.frontmatter.tags, vec!["migrated-from-claude"]);
        assert!(user_mem.frontmatter.sources[0].starts_with("claude-code:"));

        let plain_mem = store.get(MemoryScope::Project, "plain-note").unwrap();
        assert_eq!(plain_mem.frontmatter.name, "Plain Note");
        assert_eq!(
            plain_mem.frontmatter.description,
            "Captured without YAML frontmatter."
        );

        let second = migrate_claude(
            &store,
            &MigrateClaudeOptions {
                from_dir: Some(claude_dir),
                ..MigrateClaudeOptions::default()
            },
        )
        .unwrap();
        assert_eq!(second.imported, 0);
        assert_eq!(second.skipped_existing, 2);
        assert_eq!(second.skipped_index, 1);
    }

    #[test]
    fn migrate_claude_dry_run_and_apply_match_on_normalized_slug_collision() {
        let (temp, store) = test_store();
        let claude_dir = temp.path().join("claude-collision");
        fs::create_dir_all(&claude_dir).unwrap();

        fs::write(claude_dir.join("foo-bar.md"), "# Foo Bar\n\nFirst body.\n").unwrap();
        fs::write(claude_dir.join("foo_bar.md"), "# Foo Bar\n\nSecond body.\n").unwrap();

        let dry = migrate_claude(
            &store,
            &MigrateClaudeOptions {
                from_dir: Some(claude_dir.clone()),
                dry_run: true,
                ..MigrateClaudeOptions::default()
            },
        )
        .unwrap();

        let applied = migrate_claude(
            &store,
            &MigrateClaudeOptions {
                from_dir: Some(claude_dir),
                dry_run: false,
                ..MigrateClaudeOptions::default()
            },
        )
        .unwrap();

        assert_eq!(dry.would_import, 1);
        assert_eq!(dry.skipped_existing, 1);
        assert_eq!(applied.imported, 1);
        assert_eq!(applied.skipped_existing, 1);

        let dry_actions: Vec<(Option<&str>, MigrateAction)> = dry
            .entries
            .iter()
            .map(|entry| (entry.slug.as_deref(), entry.action))
            .collect();
        let applied_actions: Vec<(Option<&str>, MigrateAction)> = applied
            .entries
            .iter()
            .map(|entry| (entry.slug.as_deref(), entry.action))
            .collect();

        assert_eq!(
            dry_actions,
            vec![
                (Some("foo-bar"), MigrateAction::WouldImport),
                (Some("foo-bar"), MigrateAction::SkippedExisting),
            ]
        );
        assert_eq!(
            applied_actions,
            vec![
                (Some("foo-bar"), MigrateAction::Imported),
                (Some("foo-bar"), MigrateAction::SkippedExisting),
            ]
        );
    }

    #[test]
    fn discover_and_encode_claude_memory_dir_matches_expected_layout() {
        let temp = TempDir::new().unwrap();
        let home = temp.path().join("home");
        let workdir = temp.path().join("src/my_app");
        fs::create_dir_all(&workdir).unwrap();

        let encoded = encode_claude_project_path(Path::new("/home/u/src/my_app"));
        let discovered = discover_claude_memory_dir(&workdir, Some(&home)).unwrap();

        assert_eq!(encoded, "-home-u-src-my-app");
        assert!(discovered.starts_with(home.join(".claude/projects")));
        assert!(discovered.ends_with("memory"));
    }

    #[test]
    fn map_claude_type_covers_all_known_and_fallback_types() {
        let cases = [
            (Some("user"), MemoryKind::Semantic, MemoryScope::User),
            (Some("feedback"), MemoryKind::Feedback, MemoryScope::Project),
            (Some("project"), MemoryKind::Semantic, MemoryScope::Project),
            (
                Some("reference"),
                MemoryKind::Reference,
                MemoryScope::Project,
            ),
            (Some("unknown"), MemoryKind::Semantic, MemoryScope::Project),
            (None, MemoryKind::Semantic, MemoryScope::Project),
        ];

        for (raw, expected_kind, expected_scope) in cases {
            let (kind, scope) = map_claude_type(raw);

            assert_eq!(
                (kind, scope),
                (expected_kind, expected_scope),
                "unexpected mapping for `{raw:?}`"
            );
        }
    }
}
