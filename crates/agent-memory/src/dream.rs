//! Deterministic zero-token preflight pipeline for memory consolidation.

use std::cmp::Ordering;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use indoc::formatdoc;
use jiff::Timestamp;
use serde::Serialize;

use crate::config::{Config, DeliveryPolicy, GraduationTarget};
use crate::error::Result;
use crate::fs_util::{list_markdown_files, resolve_repo_root};
use crate::gc::{GcAction, GcOptions, GcReport, run_gc};
use crate::markdown::{MAX_MEMORY_MD_BYTES, MAX_MEMORY_MD_LINES, OVERSIZED_MEMORY_BYTES};
use crate::model::{MemoryScope, StatusCounts};
use crate::paths::StorePaths;
use crate::state::DreamState;
use crate::store::Store;
use crate::verify::{VerifyOptions, VerifyOutcome, VerifyReport, verify_store};

/// Summary of a pre-consolidation backup snapshot and retention pruning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackupReport {
    pub backup_dir: PathBuf,
    pub files_copied: usize,
    pub pruned_backups: usize,
}

/// Size and budget status of a scope's `MEMORY.md` index file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct MemoryMdHealth {
    pub exists: bool,
    pub lines: usize,
    pub max_lines: usize,
    pub bytes: usize,
    pub max_bytes: usize,
    pub over_budget: bool,
}

/// Advisory entry for a topic memory file exceeding [`OVERSIZED_MEMORY_BYTES`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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

/// Snapshot of memory counts, `MEMORY.md` budget usage, and oversized topic files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoreHealthSnapshot {
    pub project_total: usize,
    pub project_active: usize,
    pub project_stale: usize,
    pub project_expired: usize,
    pub project_superseded: usize,
    pub user_total: usize,
    pub project_memory_md: MemoryMdHealth,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub oversized_memories: Vec<OversizedMemory>,
}

/// Options controlling [`run_preflight`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DreamPreflightOptions {
    pub cwd: PathBuf,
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
    pub verify: VerifyReport,
    pub gc: GcReport,
    pub health: StoreHealthSnapshot,
    pub graduation_targets: Vec<GraduationTarget>,
    pub dream_state: DreamState,
    pub prompt: String,
}

/// Runs the zero-token dream preflight: locks consolidation, backs up selected scope memories,
/// verifies drifted entries, marks expired entries, computes store health, and renders the
/// preflight telemetry prompt without advancing [`DreamState`].
pub fn run_preflight(
    store: &Store,
    config: &Config,
    opts: &DreamPreflightOptions,
) -> Result<DreamPreflightReport> {
    let lock = if opts.dry_run {
        None
    } else {
        Some(store.try_lock_consolidate()?)
    };
    let lock_acquired = lock.is_some();

    let dream_state = store.load_dream_state()?;

    let backup = if !opts.dry_run && config.dream.backup_keep > 0 {
        Some(create_backup(
            store,
            opts.scope,
            opts.now,
            config.dream.backup_keep,
        )?)
    } else {
        None
    };

    let verify = verify_store(
        store,
        &VerifyOptions {
            repo_root: resolve_repo_root(&opts.cwd),
            scope: opts.scope,
            slug: None,
            apply: !opts.dry_run,
            refresh_commit: false,
            now: opts.now,
        },
    )?;

    let gc = run_gc(
        store,
        &GcOptions {
            scope: opts.scope,
            prune: false,
            older_than: None,
            include_stale: false,
            dry_run: opts.dry_run,
            now: opts.now,
        },
    )?;

    let health = compute_health(store, opts.now)?;

    let prompt = render_consolidation_prompt(
        backup.as_ref(),
        &health,
        &verify,
        &gc,
        &config.graduation.targets,
        &dream_state,
    );

    drop(lock);

    Ok(DreamPreflightReport {
        dry_run: opts.dry_run,
        lock_acquired,
        backup,
        verify,
        gc,
        health,
        graduation_targets: config.graduation.targets.clone(),
        dream_state,
        prompt,
    })
}

/// Records a completed consolidation run under the consolidation lock, resetting
/// `sessions_since_last`, updating `last_consolidated_at`, and incrementing `consolidated_count`.
pub fn complete_dream(store: &Store, now: Timestamp) -> Result<DreamState> {
    let _lock = store.try_lock_consolidate()?;
    let mut state = store.load_dream_state()?;
    state.last_consolidated_at = Some(now);
    state.sessions_since_last = 0;
    state.consolidated_count = state.consolidated_count.saturating_add(1);
    store.save_dream_state(&state)?;
    Ok(state)
}

/// Snapshots `MEMORY.md` and `memories/*.md` for the selected scope(s) into a unique UTC timestamp
/// directory under `backups/` and prunes the oldest backup directories beyond `keep`.
///
/// When `keep` is `0`, pruning is skipped so the newly created backup is preserved.
pub fn create_backup(
    store: &Store,
    scope: Option<MemoryScope>,
    now: Timestamp,
    keep: usize,
) -> Result<BackupReport> {
    let backups_root = store.paths().backups_dir();
    let backup_dir = allocate_backup_dir(&backups_root, now)?;
    let scopes: &[MemoryScope] = match scope {
        Some(MemoryScope::Project) => &[MemoryScope::Project],
        Some(MemoryScope::User) => &[MemoryScope::User],
        None => &[MemoryScope::Project, MemoryScope::User],
    };

    let mut files_copied = 0usize;
    for &target_scope in scopes {
        let scope_dir = backup_dir.join(target_scope.as_str());
        let backup_memories = scope_dir.join("memories");
        let memory_md = store.paths().memory_md(target_scope);
        let memory_files = list_markdown_files(&store.paths().memories_dir(target_scope))?;

        if !memory_md.is_file() && memory_files.is_empty() {
            continue;
        }

        fs::create_dir_all(&backup_memories)?;
        if memory_md.is_file() {
            fs::copy(&memory_md, scope_dir.join("MEMORY.md"))?;
            files_copied += 1;
        }

        for entry in memory_files {
            if let Some(name) = entry.path.file_name() {
                fs::copy(&entry.path, backup_memories.join(name))?;
                files_copied += 1;
            }
        }
    }

    let pruned_backups = if keep == 0 {
        0
    } else {
        prune_old_backups(&backups_root, keep)?
    };

    Ok(BackupReport {
        backup_dir,
        files_copied,
        pruned_backups,
    })
}

/// Renders deterministic preflight telemetry and a pointer to the `memory-dream` skill.
pub fn render_consolidation_prompt(
    backup: Option<&BackupReport>,
    health: &StoreHealthSnapshot,
    verify: &VerifyReport,
    gc: &GcReport,
    graduation_targets: &[GraduationTarget],
    dream_state: &DreamState,
) -> String {
    let project_total = health.project_total;
    let project_active = health.project_active;
    let project_stale = health.project_stale;
    let project_expired = health.project_expired;
    let project_superseded = health.project_superseded;
    let user_total = health.user_total;
    let md_lines = health.project_memory_md.lines;
    let md_max_lines = health.project_memory_md.max_lines;
    let md_bytes = health.project_memory_md.bytes;
    let md_max_bytes = health.project_memory_md.max_bytes;
    let verify_checked = verify.checked;
    let verify_drifted = verify.drifted;
    let gc_marked = gc.marked_expired;
    let sessions_since_last = dream_state.sessions_since_last;
    let last_consolidated = dream_state
        .last_consolidated_at
        .map_or_else(|| "never".to_owned(), |ts| ts.to_string());

    let mut out = formatdoc! {"
        # Memory Consolidation (Dream)

        ## Store Health

        - Project memories: {project_total} total ({project_active} active, {project_stale} stale, {project_expired} expired, {project_superseded} superseded)
        - User memories: {user_total} total
        - Project `MEMORY.md`: {md_lines}/{md_max_lines} lines, {md_bytes}/{md_max_bytes} bytes
        - Preflight checks: {verify_checked} verified ({verify_drifted} drifted), {gc_marked} newly marked expired
        - Dream state: {sessions_since_last} sessions since last consolidation (last: {last_consolidated})
    "};

    if let Some(backup) = backup {
        let backup_dir = backup.backup_dir.display();
        let files_copied = backup.files_copied;
        _ = writeln!(out, "- Backup: `{backup_dir}` ({files_copied} files)");
    }

    if !health.oversized_memories.is_empty() {
        let count = health.oversized_memories.len();
        _ = writeln!(out, "- Oversized topic files (> 8 KiB): {count}");
    }

    append_drifted_and_expired_sections(&mut out, verify, gc);
    append_oversized_section(&mut out, &health.oversized_memories);
    append_graduation_targets_section(&mut out, graduation_targets);

    out.push_str(
        "\nFollow the `memory-dream` skill to consolidate these findings and complete the pass.\n",
    );

    out
}

fn compute_health(store: &Store, now: Timestamp) -> Result<StoreHealthSnapshot> {
    let project_memories = store.list(MemoryScope::Project)?;
    let user_memories = store.list(MemoryScope::User)?;
    let counts = StatusCounts::from_memories(&project_memories, now);

    let project_memory_md = inspect_memory_md(&store.paths().memory_md(MemoryScope::Project))?;
    let oversized_memories = find_all_oversized_memories(store.paths())?;

    Ok(StoreHealthSnapshot {
        project_total: project_memories.len(),
        project_active: counts.active,
        project_stale: counts.stale,
        project_expired: counts.expired,
        project_superseded: counts.superseded,
        user_total: user_memories.len(),
        project_memory_md,
        oversized_memories,
    })
}

pub(crate) fn inspect_memory_md(path: &Path) -> Result<MemoryMdHealth> {
    match fs::read_to_string(path) {
        Ok(content) => {
            let lines = content.lines().count();
            let bytes = content.len();
            Ok(MemoryMdHealth {
                exists: true,
                lines,
                max_lines: MAX_MEMORY_MD_LINES,
                bytes,
                max_bytes: MAX_MEMORY_MD_BYTES,
                over_budget: lines > MAX_MEMORY_MD_LINES || bytes > MAX_MEMORY_MD_BYTES,
            })
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(MemoryMdHealth {
            exists: false,
            lines: 0,
            max_lines: MAX_MEMORY_MD_LINES,
            bytes: 0,
            max_bytes: MAX_MEMORY_MD_BYTES,
            over_budget: false,
        }),
        Err(err) => Err(err.into()),
    }
}

pub(crate) fn find_all_oversized_memories(paths: &StorePaths) -> Result<Vec<OversizedMemory>> {
    let mut oversized = find_oversized_memories(paths, MemoryScope::Project)?;
    oversized.extend(find_oversized_memories(paths, MemoryScope::User)?);
    oversized.sort_by(OversizedMemory::cmp_by_size);
    Ok(oversized)
}

pub(crate) fn find_oversized_memories(
    paths: &StorePaths,
    scope: MemoryScope,
) -> Result<Vec<OversizedMemory>> {
    let threshold = OVERSIZED_MEMORY_BYTES as u64;
    let mut oversized: Vec<OversizedMemory> = list_markdown_files(&paths.memories_dir(scope))?
        .into_iter()
        .filter_map(|entry| {
            let bytes = entry.metadata.len();
            (bytes > threshold).then_some(OversizedMemory {
                slug: entry.slug,
                scope,
                bytes,
            })
        })
        .collect();
    oversized.sort_by(OversizedMemory::cmp_by_size);
    Ok(oversized)
}

fn allocate_backup_dir(backups_root: &Path, now: Timestamp) -> Result<PathBuf> {
    fs::create_dir_all(backups_root)?;
    let base = now.strftime("%Y%m%dT%H%M%SZ").to_string();
    let first = backups_root.join(&base);
    match fs::create_dir(&first) {
        Ok(()) => return Ok(first),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => return Err(err.into()),
    }

    for suffix in 1u32.. {
        let candidate = backups_root.join(format!("{base}-{suffix:03}"));
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err.into()),
        }
    }

    unreachable!("backup directory counter exhausted")
}

fn prune_old_backups(backups_root: &Path, keep: usize) -> Result<usize> {
    let mut dirs = Vec::new();
    for entry in fs::read_dir(backups_root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            dirs.push(entry.path());
        }
    }
    dirs.sort();

    if dirs.len() <= keep {
        return Ok(0);
    }

    let remove_count = dirs.len() - keep;
    for dir in dirs.into_iter().take(remove_count) {
        fs::remove_dir_all(dir)?;
    }

    Ok(remove_count)
}

fn append_drifted_and_expired_sections(out: &mut String, verify: &VerifyReport, gc: &GcReport) {
    let drifted: Vec<_> = verify
        .entries
        .iter()
        .filter(|entry| entry.outcome == VerifyOutcome::Drifted)
        .collect();
    if !drifted.is_empty() {
        out.push_str("\n## Drifted Memories\n\n");
        for entry in drifted {
            let slug = &entry.slug;
            let scope = entry.scope;
            _ = writeln!(out, "- `{slug}` ({scope})");
            for reason in &entry.reasons {
                _ = writeln!(out, "  - {reason}");
            }
        }
    }

    let expired: Vec<_> = gc
        .entries
        .iter()
        .filter(|entry| entry.action == GcAction::MarkedExpired)
        .collect();
    if !expired.is_empty() {
        out.push_str("\n## Expired Memories\n\n");
        for entry in expired {
            let slug = &entry.slug;
            let scope = entry.scope;
            _ = writeln!(out, "- `{slug}` ({scope})");
        }
    }
}

fn append_oversized_section(out: &mut String, oversized: &[OversizedMemory]) {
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
    use jiff::SignedDuration;

    use super::*;
    use crate::error::Error;
    use crate::model::{MemoryKind, MemoryStatus, NewMemory, VerifySpec};
    use crate::test_support::test_store;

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
        let (temp, store) = test_store();
        let work = temp.path().join("work");
        fs::create_dir_all(&work).unwrap();

        seed_memory(
            &store,
            MemoryScope::Project,
            "drifted",
            None,
            vec!["missing.rs"],
        );
        seed_memory(&store, MemoryScope::Project, "expiring", Some("1h"), vec![]);

        let initial_state = DreamState {
            sessions_since_last: 6,
            ..DreamState::default()
        };
        store.save_dream_state(&initial_state).unwrap();

        let future = Timestamp::now()
            .checked_add(SignedDuration::from_secs(7_200))
            .unwrap();
        let config = Config::default();

        let report = run_preflight(
            &store,
            &config,
            &DreamPreflightOptions {
                cwd: work,
                scope: None,
                dry_run: false,
                now: future,
            },
        )
        .unwrap();

        assert!(report.lock_acquired);
        let backup = report.backup.as_ref().unwrap();
        let backup_dir = backup.backup_dir.display().to_string();
        assert_eq!(report.verify.drifted, 1);
        assert_eq!(report.gc.marked_expired, 1);
        assert_eq!(report.health.project_stale, 1);
        assert_eq!(report.health.project_expired, 1);
        let normalized_prompt = report.prompt.replace(&backup_dir, "<BACKUP_DIR>");
        insta::assert_snapshot!(normalized_prompt, @"
        # Memory Consolidation (Dream)

        ## Store Health

        - Project memories: 2 total (0 active, 1 stale, 1 expired, 0 superseded)
        - User memories: 0 total
        - Project `MEMORY.md`: 3/150 lines, 36/8192 bytes
        - Preflight checks: 1 verified (1 drifted), 1 newly marked expired
        - Dream state: 6 sessions since last consolidation (last: never)
        - Backup: `<BACKUP_DIR>` (3 files)

        ## Drifted Memories

        - `drifted` (project)
          - missing path `missing.rs`

        ## Expired Memories

        - `expiring` (project)

        ## Graduation Targets

        - **repo** (destination: `AGENTS.md or project documentation in the current repository`, delivery: `proposal`): Project-specific conventions, build workflows, or architectural decisions that apply to every contributor in this repository.
        - **global** (destination: `User-level agent instructions or shared configuration`, delivery: `proposal`): Cross-project habits, tool preferences, or workflow rules that apply across multiple repositories.

        Follow the `memory-dream` skill to consolidate these findings and complete the pass.
        ");
        assert_eq!(store.load_dream_state().unwrap(), initial_state);
    }

    #[test]
    fn run_preflight_dry_run_skips_lock_backup_and_mutations() {
        let (temp, store) = test_store();
        let work = temp.path().join("work");
        fs::create_dir_all(&work).unwrap();
        seed_memory(
            &store,
            MemoryScope::Project,
            "drifted",
            None,
            vec!["missing.rs"],
        );

        let _held_lock = store.try_lock_consolidate().unwrap();
        let report = run_preflight(
            &store,
            &Config::default(),
            &DreamPreflightOptions {
                cwd: work.clone(),
                scope: None,
                dry_run: true,
                now: Timestamp::now(),
            },
        )
        .unwrap();

        assert!(!report.lock_acquired);
        assert!(report.backup.is_none());
        assert_eq!(report.verify.drifted, 1);
        assert_eq!(
            store
                .get(MemoryScope::Project, "drifted")
                .unwrap()
                .frontmatter
                .status,
            MemoryStatus::Active
        );

        let contended = run_preflight(
            &store,
            &Config::default(),
            &DreamPreflightOptions {
                cwd: work,
                scope: None,
                dry_run: false,
                now: Timestamp::now(),
            },
        );

        assert!(matches!(contended, Err(Error::LockContended(_))));
    }

    #[test]
    fn run_preflight_surfaces_oversized_memories_as_advisory() {
        let (temp, store) = test_store();
        let work = temp.path().join("work");
        fs::create_dir_all(&work).unwrap();

        store
            .create(NewMemory {
                slug: Some("big-topic".to_owned()),
                name: "Big Topic".to_owned(),
                description: "Exceeds 8 KiB soft threshold".to_owned(),
                kind: MemoryKind::Project,
                scope: MemoryScope::Project,
                body: "a".repeat(OVERSIZED_MEMORY_BYTES + 128),
                ttl: None,
                tags: Vec::new(),
                verify: VerifySpec::default(),
            })
            .unwrap();

        let report = run_preflight(
            &store,
            &Config::default(),
            &DreamPreflightOptions {
                cwd: work,
                scope: None,
                dry_run: true,
                now: Timestamp::now(),
            },
        )
        .unwrap();

        assert_eq!(report.health.oversized_memories.len(), 1);
        assert_eq!(report.health.oversized_memories[0].slug, "big-topic");
        let bytes = report.health.oversized_memories[0].bytes;
        let normalized = report
            .prompt
            .replace(&format!("{bytes} bytes"), "<BYTES> bytes");
        insta::assert_snapshot!(normalized, @"
        # Memory Consolidation (Dream)

        ## Store Health

        - Project memories: 1 total (1 active, 0 stale, 0 expired, 0 superseded)
        - User memories: 0 total
        - Project `MEMORY.md`: 3/150 lines, 99/8192 bytes
        - Preflight checks: 0 verified (0 drifted), 0 newly marked expired
        - Dream state: 0 sessions since last consolidation (last: never)
        - Oversized topic files (> 8 KiB): 1

        ## Oversized Memories

        - `big-topic` (project, <BYTES> bytes)

        ## Graduation Targets

        - **repo** (destination: `AGENTS.md or project documentation in the current repository`, delivery: `proposal`): Project-specific conventions, build workflows, or architectural decisions that apply to every contributor in this repository.
        - **global** (destination: `User-level agent instructions or shared configuration`, delivery: `proposal`): Cross-project habits, tool preferences, or workflow rules that apply across multiple repositories.

        Follow the `memory-dream` skill to consolidate these findings and complete the pass.
        ");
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
        seed_memory(&store, MemoryScope::Project, "alpha", None, vec![]);
        seed_memory(&store, MemoryScope::User, "user-note", None, vec![]);

        let t1: Timestamp = "2026-04-01T10:00:00Z".parse().unwrap();
        let t2: Timestamp = "2026-04-02T10:00:00Z".parse().unwrap();

        let b1 = create_backup(&store, None, t1, 2).unwrap();
        let b2 = create_backup(&store, None, t1, 2).unwrap();
        let b3 = create_backup(&store, Some(MemoryScope::User), t2, 2).unwrap();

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
        seed_memory(&store, MemoryScope::Project, "alpha", None, vec![]);

        let now: Timestamp = "2026-04-01T10:00:00Z".parse().unwrap();
        let report = create_backup(&store, Some(MemoryScope::Project), now, 0).unwrap();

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
    fn render_consolidation_prompt_includes_custom_graduation_targets() {
        let backup = BackupReport {
            backup_dir: PathBuf::from("/home/u/.local/share/agent-memory/backups/20260412T153000Z"),
            files_copied: 4,
            pruned_backups: 0,
        };
        let health = StoreHealthSnapshot {
            project_total: 3,
            project_active: 2,
            project_stale: 1,
            project_expired: 0,
            project_superseded: 0,
            user_total: 1,
            project_memory_md: MemoryMdHealth {
                exists: true,
                lines: 12,
                max_lines: MAX_MEMORY_MD_LINES,
                bytes: 512,
                max_bytes: MAX_MEMORY_MD_BYTES,
                over_budget: false,
            },
            oversized_memories: Vec::new(),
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
            &VerifyReport::default(),
            &GcReport::default(),
            &targets,
            &DreamState::default(),
        );

        insta::assert_snapshot!(prompt, @"
        # Memory Consolidation (Dream)

        ## Store Health

        - Project memories: 3 total (2 active, 1 stale, 0 expired, 0 superseded)
        - User memories: 1 total
        - Project `MEMORY.md`: 12/150 lines, 512/8192 bytes
        - Preflight checks: 0 verified (0 drifted), 0 newly marked expired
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

    fn seed_memory(
        store: &Store,
        scope: MemoryScope,
        slug: &str,
        ttl: Option<&str>,
        verify_paths: Vec<&str>,
    ) {
        store
            .create(NewMemory {
                slug: Some(slug.to_owned()),
                name: format!("Note {slug}"),
                description: format!("Description for {slug}"),
                kind: MemoryKind::Project,
                scope,
                body: "Body text.\n".to_owned(),
                ttl: ttl.map(str::to_owned),
                tags: Vec::new(),
                verify: VerifySpec {
                    paths: verify_paths.into_iter().map(str::to_owned).collect(),
                    ..VerifySpec::default()
                },
            })
            .unwrap();
    }
}
