//! Deterministic zero-token preflight pipeline for memory consolidation.

use std::cmp::Ordering;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use indoc::formatdoc;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::config::{AdvisoryConfig, Config, DeliveryPolicy, GraduationTarget};
use crate::error::{Error, Result, display_path, storage_error};
use crate::fs_util::list_markdown_files;
use crate::markdown::parse_memory;
use crate::model::{KindCounts, MemoryScope};
use crate::paths::StorePaths;
use crate::state::DreamState;
use crate::store::{CorruptMemory, Store};

/// Summary of a pre-consolidation backup snapshot and retention pruning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackupReport {
    pub backup_dir: PathBuf,
    pub files_copied: usize,
    pub pruned_backups: usize,
}

/// Size and soft advisory status of a scope's `MEMORY.md` index file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryMdHealth {
    pub exists: bool,
    pub lines: usize,
    pub advisory_lines: usize,
    pub bytes: usize,
    pub advisory_bytes: usize,
    pub over_advisory: bool,
}

/// Advisory entry for a topic memory file exceeding the configured byte threshold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OversizedMemory {
    pub slug: String,
    pub scope: MemoryScope,
    pub bytes: u64,
}

impl OversizedMemory {
    /// Orders oversized memories by `bytes DESC`, breaking ties by `slug ASC`.
    pub fn cmp_by_size(&self, other: &Self) -> Ordering {
        other
            .bytes
            .cmp(&self.bytes)
            .then_with(|| self.slug.cmp(&other.slug))
    }
}

/// Health snapshot for a single memory scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScopeHealth {
    pub scope: MemoryScope,
    pub total: usize,
    pub by_kind: KindCounts,
    pub memory_md: MemoryMdHealth,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub oversized_memories: Vec<OversizedMemory>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub corrupt_files: Vec<CorruptMemory>,
}

/// Symmetric health snapshot across project and user memory scopes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreHealthSnapshot {
    pub project: ScopeHealth,
    pub user: ScopeHealth,
}

impl StoreHealthSnapshot {
    /// Inspects project and user scopes read-only without creating missing directories.
    pub fn inspect(paths: &StorePaths, advisories: &AdvisoryConfig) -> Result<Self> {
        Ok(Self {
            project: inspect_scope_health(paths, MemoryScope::Project, advisories)?,
            user: inspect_scope_health(paths, MemoryScope::User, advisories)?,
        })
    }

    /// Returns all oversized topic memories across both scopes, sorted by size then slug.
    pub fn all_oversized(&self) -> Vec<&OversizedMemory> {
        let mut items: Vec<&OversizedMemory> = self
            .project
            .oversized_memories
            .iter()
            .chain(&self.user.oversized_memories)
            .collect();
        items.sort_by(|left, right| left.cmp_by_size(right));
        items
    }

    /// Returns all corrupt memory files across both scopes, sorted by slug then scope.
    pub fn all_corrupt(&self) -> Vec<&CorruptMemory> {
        let mut items: Vec<&CorruptMemory> = self
            .project
            .corrupt_files
            .iter()
            .chain(&self.user.corrupt_files)
            .collect();
        items.sort_by(|left, right| left.cmp_by_slug(right));
        items
    }
}

/// Inspects a single memory scope read-only without creating missing directories.
pub fn inspect_scope_health(
    paths: &StorePaths,
    scope: MemoryScope,
    advisories: &AdvisoryConfig,
) -> Result<ScopeHealth> {
    let mut total = 0usize;
    let mut by_kind = KindCounts::default();
    let mut oversized_memories = Vec::new();
    let mut corrupt_files = Vec::new();

    for entry in list_markdown_files(&paths.memories_dir(scope)?, scope)? {
        let raw = match fs::read_to_string(&entry.path) {
            Ok(text) => text,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => {
                corrupt_files.push(CorruptMemory {
                    slug: entry.slug,
                    scope,
                    path: entry.path,
                    error: err.to_string(),
                });
                continue;
            }
        };
        let memory = match parse_memory(scope, &entry.slug, &raw) {
            Ok(memory) => memory,
            Err(err) => {
                corrupt_files.push(CorruptMemory {
                    slug: entry.slug,
                    scope,
                    path: entry.path,
                    error: err.to_string(),
                });
                continue;
            }
        };
        total += 1;
        by_kind.record(memory.frontmatter.kind);

        let bytes = entry.metadata.len();
        if advisories.topic_exceeds(bytes) {
            oversized_memories.push(OversizedMemory {
                slug: entry.slug,
                scope,
                bytes,
            });
        }
    }
    oversized_memories.sort_by(OversizedMemory::cmp_by_size);
    corrupt_files.sort_by(CorruptMemory::cmp_by_slug);

    let memory_md = inspect_memory_md(&paths.memory_md(scope)?, scope, advisories)?;

    Ok(ScopeHealth {
        scope,
        total,
        by_kind,
        memory_md,
        oversized_memories,
        corrupt_files,
    })
}

/// Options controlling [`run_preflight`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DreamPreflightOptions {
    pub scope: Option<MemoryScope>,
    pub dry_run: bool,
    pub now: Timestamp,
}

/// Structured output returned by [`run_preflight`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DreamPreflightReport {
    pub dry_run: bool,
    pub lock_acquired: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup: Option<BackupReport>,
    pub health: StoreHealthSnapshot,
    pub graduation_targets: Vec<GraduationTarget>,
    pub dream_state: DreamState,
    pub prompt: String,
}

/// Runs the zero-token dream preflight: locks consolidation, backs up selected scope memories,
/// computes store health, and renders the preflight telemetry prompt without advancing
/// [`DreamState`].
pub fn run_preflight(
    store: &Store,
    config: &Config,
    opts: &DreamPreflightOptions,
) -> Result<DreamPreflightReport> {
    let lock = if !opts.dry_run && should_lock_preflight(store, opts.scope)? {
        Some(store.try_lock_consolidate()?)
    } else {
        None
    };
    let lock_acquired = lock.is_some();

    let dream_state = store.load_dream_state()?;

    let backup = if lock_acquired && config.dream.backup_keep > 0 {
        create_backup(store, opts.scope, opts.now, config.dream.backup_keep)?
    } else {
        None
    };

    let health = StoreHealthSnapshot::inspect(store.paths(), &config.advisories)?;

    let prompt = render_consolidation_prompt(
        backup.as_ref(),
        &health,
        &config.advisories,
        &config.graduation.targets,
        &dream_state,
    );

    drop(lock);

    Ok(DreamPreflightReport {
        dry_run: opts.dry_run,
        lock_acquired,
        backup,
        health,
        graduation_targets: config.graduation.targets.clone(),
        dream_state,
        prompt,
    })
}

/// Records a completed consolidation run under the consolidation lock, resetting
/// `sessions_since_last`, updating `last_consolidated_at`, and incrementing `consolidated_count`.
pub fn complete_dream(store: &Store, now: Timestamp) -> Result<DreamState> {
    let _consolidate_lock = store.try_lock_consolidate()?;
    let _store_lock = store.scope(MemoryScope::Project).lock()?;
    let mut state = store.load_dream_state()?;
    state.last_consolidated_at = Some(now);
    state.sessions_since_last = 0;
    state.consolidated_count = state.consolidated_count.saturating_add(1);
    store.save_dream_state_unlocked(&state)?;
    Ok(state)
}

/// Snapshots `MEMORY.md` and `memories/*.md` for the selected scope(s) into a unique UTC timestamp
/// directory under `backups/` and prunes the oldest backup directories beyond `keep`.
///
/// Returns `Ok(None)` without creating a backup directory or pruning older backups when the
/// selected scope(s) contain no files to back up. When `keep` is `0`, pruning is skipped so the
/// newly created backup is preserved.
pub fn create_backup(
    store: &Store,
    scope: Option<MemoryScope>,
    now: Timestamp,
    keep: usize,
) -> Result<Option<BackupReport>> {
    let backups_root = store.paths().backups_dir()?;
    let scopes: &[MemoryScope] = match scope {
        Some(MemoryScope::Project) => &[MemoryScope::Project],
        Some(MemoryScope::User) => &[MemoryScope::User],
        None => &[MemoryScope::Project, MemoryScope::User],
    };

    let mut backup_dir: Option<PathBuf> = None;
    let mut files_copied = 0usize;
    for &target_scope in scopes {
        if !store.scope(target_scope).has_memory_state()? {
            continue;
        }
        let _lock = store.scope(target_scope).lock()?;
        let memory_md = store.paths().memory_md(target_scope)?;
        let memory_files =
            list_markdown_files(&store.paths().memories_dir(target_scope)?, target_scope)?;
        let has_memory_md = memory_md.is_file();

        if !has_memory_md && memory_files.is_empty() {
            continue;
        }

        let dir = match &backup_dir {
            Some(dir) => dir,
            None => backup_dir.insert(allocate_backup_dir(&backups_root, now)?),
        };
        let scope_dir = dir.join(target_scope.as_str());
        let backup_memories = scope_dir.join("memories");

        fs::create_dir_all(&backup_memories).map_err(|err| {
            storage_error(
                "create backup directory",
                &backup_memories,
                "AGENT_MEMORY_DIR",
                err,
            )
        })?;
        if has_memory_md {
            copy_backup(&memory_md, &scope_dir.join("MEMORY.md"), target_scope)?;
            files_copied += 1;
        }

        for entry in memory_files {
            if let Some(name) = entry.path.file_name() {
                copy_backup(&entry.path, &backup_memories.join(name), target_scope)?;
                files_copied += 1;
            }
        }
    }

    let Some(backup_dir) = backup_dir else {
        return Ok(None);
    };

    let pruned_backups = if keep == 0 {
        0
    } else {
        prune_old_backups(&backups_root, keep)?
    };

    Ok(Some(BackupReport {
        backup_dir,
        files_copied,
        pruned_backups,
    }))
}

/// Renders deterministic preflight telemetry and a pointer to the `memory-dream` skill.
pub fn render_consolidation_prompt(
    backup: Option<&BackupReport>,
    health: &StoreHealthSnapshot,
    advisories: &AdvisoryConfig,
    graduation_targets: &[GraduationTarget],
    dream_state: &DreamState,
) -> String {
    let project_total = health.project.total;
    let user_total = health.user.total;
    let project_md = format_memory_md_summary(&health.project.memory_md);
    let user_md = format_memory_md_summary(&health.user.memory_md);
    let sessions_since_last = dream_state.sessions_since_last;
    let last_consolidated = dream_state.last_consolidated_display();

    let mut out = formatdoc! {"
        # Memory Consolidation (Dream)

        ## Store Health

        - Project memories: {project_total} total
        - User memories: {user_total} total
        - Project `MEMORY.md`: {project_md}
        - User `MEMORY.md`: {user_md}
        - Dream state: {sessions_since_last} sessions since last consolidation (last: {last_consolidated})
    "};

    if let Some(backup) = backup {
        let backup_dir = backup.backup_dir.display();
        let files_copied = backup.files_copied;
        _ = writeln!(out, "- Backup: `{backup_dir}` ({files_copied} files)");
    }

    let oversized = health.all_oversized();
    if !oversized.is_empty() {
        let count = oversized.len();
        let label = format_oversized_label("Oversized topic files", advisories.topic_max_bytes);
        _ = writeln!(out, "- {label}: {count}");
    }

    let corrupt = health.all_corrupt();
    if !corrupt.is_empty() {
        let count = corrupt.len();
        _ = writeln!(out, "- Corrupt memory files: {count}");
    }

    append_oversized_section(&mut out, &oversized);
    append_corrupt_section(&mut out, &corrupt);
    append_graduation_targets_section(&mut out, graduation_targets);

    out.push_str(
        "\nFollow the `memory-dream` skill to consolidate these findings and complete the pass.\n",
    );

    out
}

pub(crate) fn format_memory_md_summary(md: &MemoryMdHealth) -> String {
    let md_lines = md.lines;
    let advisory_lines = md.advisory_lines;
    let md_bytes = md.bytes;
    let advisory_bytes = md.advisory_bytes;

    let lines = if advisory_lines > 0 {
        format!("{md_lines}/{advisory_lines} lines")
    } else {
        format!("{md_lines} lines")
    };
    let bytes = if advisory_bytes > 0 {
        format!("{md_bytes}/{advisory_bytes} bytes")
    } else {
        format!("{md_bytes} bytes")
    };

    if md.over_advisory {
        format!("{lines}, {bytes} [advisory]")
    } else {
        format!("{lines}, {bytes}")
    }
}

pub(crate) fn format_oversized_label(label: &str, bytes: usize) -> String {
    let mut parts = vec![label.to_owned()];
    if bytes > 0 {
        let threshold = format_byte_threshold(bytes);
        parts.push(format!("(> {threshold})"));
    }
    parts.join(" ")
}

fn format_byte_threshold(bytes: usize) -> String {
    if bytes > 0 && bytes.is_multiple_of(1024) {
        let kib = bytes / 1024;
        format!("{kib} KiB")
    } else {
        format!("{bytes} bytes")
    }
}

fn inspect_memory_md(
    path: &Path,
    scope: MemoryScope,
    advisories: &AdvisoryConfig,
) -> Result<MemoryMdHealth> {
    match fs::read_to_string(path) {
        Ok(content) => {
            let lines = content.lines().count();
            let bytes = content.len();
            Ok(MemoryMdHealth {
                exists: true,
                lines,
                advisory_lines: advisories.index_max_lines,
                bytes,
                advisory_bytes: advisories.index_max_bytes,
                over_advisory: advisories.index_exceeds(lines, bytes),
            })
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(MemoryMdHealth {
            exists: false,
            lines: 0,
            advisory_lines: advisories.index_max_lines,
            bytes: 0,
            advisory_bytes: advisories.index_max_bytes,
            over_advisory: false,
        }),
        Err(err) => Err(storage_error(
            "read memory index",
            path,
            scope.directory_override(),
            err,
        )),
    }
}

fn should_lock_preflight(store: &Store, scope: Option<MemoryScope>) -> Result<bool> {
    if store.has_project_memory_state()? || store.paths().consolidate_lock_file()?.is_file() {
        return Ok(true);
    }
    if scope != Some(MemoryScope::Project) {
        return store.scope(MemoryScope::User).has_memory_state();
    }
    Ok(false)
}

fn allocate_backup_dir(backups_root: &Path, now: Timestamp) -> Result<PathBuf> {
    fs::create_dir_all(backups_root).map_err(|err| {
        storage_error(
            "create backup directory",
            backups_root,
            "AGENT_MEMORY_DIR",
            err,
        )
    })?;
    let base = now.strftime("%Y%m%dT%H%M%SZ").to_string();
    for suffix in 0u32.. {
        let candidate = if suffix == 0 {
            backups_root.join(&base)
        } else {
            backups_root.join(format!("{base}-{suffix:03}"))
        };
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(storage_error(
                    "create backup directory",
                    &candidate,
                    "AGENT_MEMORY_DIR",
                    err,
                ));
            }
        }
    }

    unreachable!("backup directory counter exhausted")
}

fn copy_backup(from: &Path, to: &Path, scope: MemoryScope) -> Result<()> {
    fs::copy(from, to).map_err(|source| {
        let from = display_path(from);
        let to = display_path(to);
        Error::Storage {
            operation: "copy backup from",
            path: format!("{from} to {to}"),
            override_name: match scope {
                MemoryScope::Project => "AGENT_MEMORY_DIR",
                MemoryScope::User => "XDG_DATA_HOME to AGENT_MEMORY_DIR",
            },
            source,
        }
    })?;
    Ok(())
}

fn prune_old_backups(backups_root: &Path, keep: usize) -> Result<usize> {
    let mut dirs = Vec::new();
    let list_error = |err| storage_error("list backups in", backups_root, "AGENT_MEMORY_DIR", err);
    for entry in fs::read_dir(backups_root).map_err(list_error)? {
        let entry = entry.map_err(list_error)?;
        let path = entry.path();
        if entry
            .file_type()
            .map_err(|err| storage_error("inspect backup", &path, "AGENT_MEMORY_DIR", err))?
            .is_dir()
        {
            dirs.push(path);
        }
    }
    dirs.sort();

    if dirs.len() <= keep {
        return Ok(0);
    }

    let remove_count = dirs.len() - keep;
    for dir in dirs.into_iter().take(remove_count) {
        fs::remove_dir_all(&dir)
            .map_err(|err| storage_error("remove backup", &dir, "AGENT_MEMORY_DIR", err))?;
    }

    Ok(remove_count)
}

fn append_oversized_section(out: &mut String, oversized: &[&OversizedMemory]) {
    if oversized.is_empty() {
        return;
    }

    out.push_str("\n## Oversized Memories\n\n");
    for entry in oversized {
        let slug = &entry.slug;
        let scope = entry.scope;
        let bytes = entry.bytes;
        _ = writeln!(out, "- `{slug}` ({scope}, {bytes} bytes)");
    }
}

fn append_corrupt_section(out: &mut String, corrupt: &[&CorruptMemory]) {
    if corrupt.is_empty() {
        return;
    }

    out.push_str("\n## Corrupt Memory Files\n\n");
    for entry in corrupt {
        let slug = &entry.slug;
        let scope = entry.scope;
        let error = &entry.error;
        _ = writeln!(out, "- `{slug}` ({scope}): {error}");
    }
}

fn append_graduation_targets_section(out: &mut String, graduation_targets: &[GraduationTarget]) {
    if graduation_targets.is_empty() {
        return;
    }

    out.push_str("\n## Graduation Targets\n\n");
    for target in graduation_targets {
        let name = &target.name;
        let destination = &target.destination;
        let delivery = target.delivery;
        let when = &target.when;
        let mut attrs = vec![
            format!("destination: `{destination}`"),
            format!("delivery: `{delivery}`"),
        ];
        if target.delivery == DeliveryPolicy::Pr && target.auto_merge {
            attrs.push("auto_merge: `true`".to_owned());
        }
        let attrs = attrs.join(", ");
        _ = writeln!(out, "- **{name}** ({attrs}): {when}");
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::error::Error;
    use crate::model::{MemoryKind, NewMemory};
    use crate::test_support::{test_env, test_store};

    #[test]
    fn oversized_memory_cmp_by_size_orders_by_bytes_desc_then_slug_asc() {
        let mut items = [
            OversizedMemory {
                slug: "beta".to_owned(),
                scope: MemoryScope::Project,
                bytes: 9_000,
            },
            OversizedMemory {
                slug: "alpha".to_owned(),
                scope: MemoryScope::User,
                bytes: 9_000,
            },
            OversizedMemory {
                slug: "largest".to_owned(),
                scope: MemoryScope::Project,
                bytes: 12_000,
            },
            OversizedMemory {
                slug: "smallest".to_owned(),
                scope: MemoryScope::User,
                bytes: 8_500,
            },
        ];

        items.sort_by(OversizedMemory::cmp_by_size);

        let slugs: Vec<&str> = items.iter().map(|entry| entry.slug.as_str()).collect();
        assert_eq!(slugs, ["largest", "alpha", "beta", "smallest"]);
    }

    #[test]
    fn run_preflight_runs_pipeline_and_leaves_dream_state_unchanged() {
        let (_temp, store) = test_store();

        seed_memory(&store, MemoryScope::Project, "note-one");
        seed_memory(&store, MemoryScope::Project, "note-two");

        let initial_state = DreamState {
            sessions_since_last: 6,
            ..DreamState::default()
        };
        store.save_dream_state(&initial_state).unwrap();

        let now: Timestamp = "2026-04-12T15:30:00Z".parse().unwrap();
        let config = Config::default();

        let report = run_preflight(
            &store,
            &config,
            &DreamPreflightOptions {
                scope: None,
                dry_run: false,
                now,
            },
        )
        .unwrap();

        assert!(report.lock_acquired);
        let backup = report.backup.as_ref().unwrap();
        let backup_dir = backup.backup_dir.display().to_string();
        assert_eq!(report.health.project.total, 2);
        assert_eq!(report.health.user.total, 0);
        let normalized_prompt = report.prompt.replace(&backup_dir, "<BACKUP_DIR>");
        insta::assert_snapshot!(normalized_prompt, @"
        # Memory Consolidation (Dream)

        ## Store Health

        - Project memories: 2 total
        - User memories: 0 total
        - Project `MEMORY.md`: 4/150 lines, 180/8192 bytes
        - User `MEMORY.md`: 0/150 lines, 0/8192 bytes
        - Dream state: 6 sessions since last consolidation (last: never)
        - Backup: `<BACKUP_DIR>` (3 files)

        ## Graduation Targets

        - **repo** (destination: `AGENTS.md or project documentation in the current repository`, delivery: `proposal`): Project-specific conventions, build workflows, or architectural decisions that apply to every contributor in this repository.
        - **global** (destination: `User-level agent instructions or shared configuration`, delivery: `proposal`): Cross-project habits, tool preferences, or workflow rules that apply across multiple repositories.

        Follow the `memory-dream` skill to consolidate these findings and complete the pass.
        ");
        assert_eq!(store.load_dream_state().unwrap(), initial_state);
    }

    #[test]
    fn run_preflight_dry_run_skips_lock_backup_and_mutations() {
        let (_temp, store) = test_store();
        seed_memory(&store, MemoryScope::Project, "note-one");
        let now: Timestamp = "2026-04-12T15:30:00Z".parse().unwrap();

        let _held_lock = store.try_lock_consolidate().unwrap();
        let report = run_preflight(
            &store,
            &Config::default(),
            &DreamPreflightOptions {
                scope: None,
                dry_run: true,
                now,
            },
        )
        .unwrap();

        assert!(!report.lock_acquired);
        assert!(report.backup.is_none());
        assert_eq!(store.load_dream_state().unwrap(), DreamState::default());

        let contended = run_preflight(
            &store,
            &Config::default(),
            &DreamPreflightOptions {
                scope: None,
                dry_run: false,
                now,
            },
        );

        assert!(matches!(contended, Err(Error::LockContended(_))));
    }

    #[test]
    fn run_preflight_project_scope_skips_lock_when_only_user_memories_exist() {
        let temp = TempDir::new().unwrap();
        let paths = StorePaths::resolve(temp.path(), &test_env(&temp)).unwrap();
        let store = Store::from_paths(paths);
        seed_memory(&store, MemoryScope::User, "user-only");

        let report = run_preflight(
            &store,
            &Config::default(),
            &DreamPreflightOptions {
                scope: Some(MemoryScope::Project),
                dry_run: false,
                now: "2026-04-12T15:30:00Z".parse().unwrap(),
            },
        )
        .unwrap();

        assert!(!report.lock_acquired);
        assert!(report.backup.is_none());
        assert!(!store.paths().project_dir().unwrap().exists());
        assert!(!store.paths().consolidate_lock_file().unwrap().exists());
    }

    #[test]
    fn run_preflight_reports_lock_contention_on_empty_project_when_lock_is_held() {
        let temp = TempDir::new().unwrap();
        let paths = StorePaths::resolve(temp.path(), &test_env(&temp)).unwrap();
        let store = Store::from_paths(paths);
        let _held_lock = store.try_lock_consolidate().unwrap();

        let contended = run_preflight(
            &store,
            &Config::default(),
            &DreamPreflightOptions {
                scope: None,
                dry_run: false,
                now: "2026-04-12T15:30:00Z".parse().unwrap(),
            },
        );

        assert!(matches!(contended, Err(Error::LockContended(_))));
    }

    #[test]
    fn run_preflight_surfaces_oversized_memories_as_advisory() {
        let (_temp, store) = test_store();

        store
            .create(NewMemory {
                slug: Some("big-topic".to_owned()),
                name: "Big Topic".to_owned(),
                description: "Exceeds soft threshold".to_owned(),
                kind: MemoryKind::Project,
                scope: MemoryScope::Project,
                body: "a".repeat(8_320),
                tags: Vec::new(),
            })
            .unwrap();
        store
            .create(NewMemory {
                slug: Some("big-user-topic".to_owned()),
                name: "Big User Topic".to_owned(),
                description: "Exceeds soft threshold in user scope".to_owned(),
                kind: MemoryKind::User,
                scope: MemoryScope::User,
                body: "b".repeat(8_400),
                tags: Vec::new(),
            })
            .unwrap();

        let report = run_preflight(
            &store,
            &Config::default(),
            &DreamPreflightOptions {
                scope: None,
                dry_run: true,
                now: Timestamp::now(),
            },
        )
        .unwrap();

        let oversized = report.health.all_oversized();
        assert_eq!(oversized.len(), 2);
        assert_eq!(oversized[0].slug, "big-user-topic");
        assert_eq!(oversized[1].slug, "big-topic");
        let mut normalized = report.prompt.clone();
        for entry in &oversized {
            let bytes = entry.bytes;
            normalized = normalized.replace(&format!("{bytes} bytes"), "<BYTES> bytes");
        }
        insta::assert_snapshot!(normalized, @"
        # Memory Consolidation (Dream)

        ## Store Health

        - Project memories: 1 total
        - User memories: 1 total
        - Project `MEMORY.md`: 3/150 lines, 93/8192 bytes
        - User `MEMORY.md`: 3/150 lines, 114/8192 bytes
        - Dream state: 0 sessions since last consolidation (last: never)
        - Oversized topic files (> 8 KiB): 2

        ## Oversized Memories

        - `big-user-topic` (user, <BYTES> bytes)
        - `big-topic` (project, <BYTES> bytes)

        ## Graduation Targets

        - **repo** (destination: `AGENTS.md or project documentation in the current repository`, delivery: `proposal`): Project-specific conventions, build workflows, or architectural decisions that apply to every contributor in this repository.
        - **global** (destination: `User-level agent instructions or shared configuration`, delivery: `proposal`): Cross-project habits, tool preferences, or workflow rules that apply across multiple repositories.

        Follow the `memory-dream` skill to consolidate these findings and complete the pass.
        ");
    }

    #[test]
    fn run_preflight_honors_custom_advisories_and_zero_opt_out() {
        let (_temp, store) = test_store();
        seed_memory(&store, MemoryScope::Project, "alpha");
        seed_memory(&store, MemoryScope::User, "beta");

        let tight = Config {
            advisories: AdvisoryConfig {
                index_max_lines: 2,
                index_max_bytes: 50,
                topic_max_bytes: 100,
            },
            ..Config::default()
        };
        let tight_report = run_preflight(
            &store,
            &tight,
            &DreamPreflightOptions {
                scope: None,
                dry_run: true,
                now: Timestamp::now(),
            },
        )
        .unwrap();

        assert!(tight_report.health.project.memory_md.over_advisory);
        assert!(tight_report.health.user.memory_md.over_advisory);
        assert_eq!(tight_report.health.all_oversized().len(), 2);
        assert!(tight_report.prompt.contains("3/2 lines,"));
        assert!(tight_report.prompt.contains("[advisory]"));
        assert!(
            tight_report
                .prompt
                .contains("- Oversized topic files (> 100 bytes): 2")
        );

        let disabled = Config {
            advisories: AdvisoryConfig {
                index_max_lines: 0,
                index_max_bytes: 0,
                topic_max_bytes: 0,
            },
            ..Config::default()
        };
        let disabled_report = run_preflight(
            &store,
            &disabled,
            &DreamPreflightOptions {
                scope: None,
                dry_run: true,
                now: Timestamp::now(),
            },
        )
        .unwrap();

        assert!(!disabled_report.health.project.memory_md.over_advisory);
        assert!(!disabled_report.health.user.memory_md.over_advisory);
        assert_eq!(
            disabled_report.health.all_oversized(),
            Vec::<&OversizedMemory>::new()
        );
        assert!(
            disabled_report
                .prompt
                .contains("- Project `MEMORY.md`: 3 lines, ")
        );
        assert!(
            disabled_report
                .prompt
                .contains("- User `MEMORY.md`: 3 lines, ")
        );
    }

    #[test]
    fn run_preflight_tolerates_corrupt_files_and_reports_them() {
        let (_temp, store) = test_store();
        seed_memory(&store, MemoryScope::Project, "healthy");
        let corrupt_path = store
            .paths()
            .memory_file(MemoryScope::Project, "broken")
            .unwrap();
        fs::write(&corrupt_path, "---\nname: [unterminated\n---\nbody\n").unwrap();

        let report = run_preflight(
            &store,
            &Config::default(),
            &DreamPreflightOptions {
                scope: None,
                dry_run: true,
                now: Timestamp::now(),
            },
        )
        .unwrap();

        assert_eq!(report.health.project.total, 1);
        assert_eq!(report.health.project.corrupt_files.len(), 1);
        assert_eq!(report.health.project.corrupt_files[0].slug, "broken");
        assert_eq!(report.health.project.corrupt_files[0].path, corrupt_path);
        assert!(report.prompt.contains("- Corrupt memory files: 1"));
        assert!(report.prompt.contains("## Corrupt Memory Files"));
        assert!(report.prompt.contains("- `broken` (project): "));
    }

    #[test]
    fn complete_dream_advances_state_and_respects_consolidation_lock() {
        let (_temp, store) = test_store();
        store
            .save_dream_state(&DreamState {
                sessions_since_last: 7,
                consolidated_count: 2,
                ..DreamState::default()
            })
            .unwrap();

        let now: Timestamp = "2026-04-12T15:30:00Z".parse().unwrap();
        let updated = complete_dream(&store, now).unwrap();

        assert_eq!(updated.last_consolidated_at, Some(now));
        assert_eq!(updated.sessions_since_last, 0);
        assert_eq!(updated.consolidated_count, 3);
        assert_eq!(store.load_dream_state().unwrap(), updated);

        let held_lock = store.try_lock_consolidate().unwrap();
        let contended = complete_dream(&store, now);
        assert!(matches!(contended, Err(Error::LockContended(_))));
        drop(held_lock);
    }

    #[test]
    fn create_backup_copies_both_scopes_disambiguates_same_second_and_prunes_oldest() {
        let (_temp, store) = test_store();
        seed_memory(&store, MemoryScope::Project, "alpha");
        seed_memory(&store, MemoryScope::User, "user-note");

        let t1: Timestamp = "2026-04-01T10:00:00Z".parse().unwrap();
        let t2: Timestamp = "2026-04-02T10:00:00Z".parse().unwrap();

        let b1 = create_backup(&store, None, t1, 2).unwrap().unwrap();
        let b2 = create_backup(&store, None, t1, 2).unwrap().unwrap();
        let b3 = create_backup(&store, Some(MemoryScope::User), t2, 2)
            .unwrap()
            .unwrap();

        assert_ne!(b1.backup_dir, b2.backup_dir);
        assert_eq!(b1.files_copied, 4);
        assert_eq!(b1.pruned_backups, 0);
        assert_eq!(b2.pruned_backups, 0);
        assert_eq!(b3.files_copied, 2);
        assert_eq!(b3.pruned_backups, 1);
        assert!(!b1.backup_dir.exists());
        assert!(b2.backup_dir.join("project/MEMORY.md").is_file());
        assert!(b2.backup_dir.join("project/memories/alpha.md").is_file());
        assert!(b2.backup_dir.join("user/MEMORY.md").is_file());
        assert!(b2.backup_dir.join("user/memories/user-note.md").is_file());
        assert!(!b3.backup_dir.join("project").exists());
        assert!(b3.backup_dir.join("user/memories/user-note.md").is_file());
    }

    #[test]
    fn create_backup_with_zero_keep_preserves_created_backup() {
        let (_temp, store) = test_store();
        seed_memory(&store, MemoryScope::Project, "alpha");

        let now: Timestamp = "2026-04-01T10:00:00Z".parse().unwrap();
        let report = create_backup(&store, Some(MemoryScope::Project), now, 0)
            .unwrap()
            .unwrap();

        assert_eq!(report.files_copied, 2);
        assert_eq!(report.pruned_backups, 0);
        assert!(report.backup_dir.is_dir());
        assert!(report.backup_dir.join("project/MEMORY.md").is_file());
        assert!(
            report
                .backup_dir
                .join("project/memories/alpha.md")
                .is_file()
        );
    }

    #[test]
    fn create_backup_on_empty_store_skips_empty_dir_and_preserves_existing_backups() {
        let (_temp, store) = test_store();
        let existing_backup = store
            .paths()
            .backups_dir()
            .unwrap()
            .join("20260301T000000Z");
        fs::create_dir_all(&existing_backup).unwrap();
        fs::write(existing_backup.join("marker.txt"), "keep\n").unwrap();

        let now: Timestamp = "2026-04-01T10:00:00Z".parse().unwrap();
        let report = create_backup(&store, None, now, 1).unwrap();

        assert!(report.is_none());
        assert!(existing_backup.join("marker.txt").is_file());
        let dirs: Vec<PathBuf> = fs::read_dir(store.paths().backups_dir().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(dirs, vec![existing_backup]);
    }

    #[test]
    fn render_consolidation_prompt_includes_custom_graduation_targets() {
        let advisories = AdvisoryConfig::default();
        let backup = BackupReport {
            backup_dir: PathBuf::from("/home/u/.local/share/agent-memory/backups/20260412T153000Z"),
            files_copied: 4,
            pruned_backups: 0,
        };
        let health = StoreHealthSnapshot {
            project: ScopeHealth {
                scope: MemoryScope::Project,
                total: 3,
                by_kind: KindCounts {
                    project: 3,
                    ..KindCounts::default()
                },
                memory_md: MemoryMdHealth {
                    exists: true,
                    lines: 12,
                    advisory_lines: advisories.index_max_lines,
                    bytes: 512,
                    advisory_bytes: advisories.index_max_bytes,
                    over_advisory: false,
                },
                oversized_memories: Vec::new(),
                corrupt_files: Vec::new(),
            },
            user: ScopeHealth {
                scope: MemoryScope::User,
                total: 1,
                by_kind: KindCounts {
                    user: 1,
                    ..KindCounts::default()
                },
                memory_md: MemoryMdHealth {
                    exists: true,
                    lines: 4,
                    advisory_lines: advisories.index_max_lines,
                    bytes: 128,
                    advisory_bytes: advisories.index_max_bytes,
                    over_advisory: false,
                },
                oversized_memories: Vec::new(),
                corrupt_files: Vec::new(),
            },
        };
        let targets = vec![
            GraduationTarget {
                name: "handbook".to_owned(),
                when: "Team-wide release procedures.".to_owned(),
                destination: "docs/handbook.md".to_owned(),
                delivery: DeliveryPolicy::Pr,
                auto_merge: true,
            },
            GraduationTarget {
                name: "architecture".to_owned(),
                when: "Reviewed design decisions.".to_owned(),
                destination: "docs/architecture.md".to_owned(),
                delivery: DeliveryPolicy::Pr,
                auto_merge: false,
            },
            GraduationTarget {
                name: "repo".to_owned(),
                when: "Repository conventions.".to_owned(),
                destination: "AGENTS.md".to_owned(),
                delivery: DeliveryPolicy::Proposal,
                auto_merge: false,
            },
            GraduationTarget {
                name: "notes".to_owned(),
                when: "Local scratchpad rules.".to_owned(),
                destination: "NOTES.md".to_owned(),
                delivery: DeliveryPolicy::Direct,
                auto_merge: false,
            },
        ];

        let prompt = render_consolidation_prompt(
            Some(&backup),
            &health,
            &advisories,
            &targets,
            &DreamState::default(),
        );

        insta::assert_snapshot!(prompt, @"
        # Memory Consolidation (Dream)

        ## Store Health

        - Project memories: 3 total
        - User memories: 1 total
        - Project `MEMORY.md`: 12/150 lines, 512/8192 bytes
        - User `MEMORY.md`: 4/150 lines, 128/8192 bytes
        - Dream state: 0 sessions since last consolidation (last: never)
        - Backup: `/home/u/.local/share/agent-memory/backups/20260412T153000Z` (4 files)

        ## Graduation Targets

        - **handbook** (destination: `docs/handbook.md`, delivery: `pr`, auto_merge: `true`): Team-wide release procedures.
        - **architecture** (destination: `docs/architecture.md`, delivery: `pr`): Reviewed design decisions.
        - **repo** (destination: `AGENTS.md`, delivery: `proposal`): Repository conventions.
        - **notes** (destination: `NOTES.md`, delivery: `direct`): Local scratchpad rules.

        Follow the `memory-dream` skill to consolidate these findings and complete the pass.
        ");
    }

    fn seed_memory(store: &Store, scope: MemoryScope, slug: &str) {
        store
            .create(NewMemory {
                slug: Some(slug.to_owned()),
                name: format!("Note {slug}"),
                description: format!("Description for {slug}"),
                kind: MemoryKind::Project,
                scope,
                body: "Body text.\n".to_owned(),
                tags: Vec::new(),
            })
            .unwrap();
    }
}
