//! Deterministic zero-token preflight pipeline for memory consolidation.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use indoc::formatdoc;
use jiff::Timestamp;
use serde::Serialize;

use crate::config::{Config, GraduationTarget};
use crate::error::Result;
use crate::fs_util::{list_markdown_files, resolve_repo_root};
use crate::gc::{GcAction, GcOptions, GcReport, run_gc};
use crate::markdown::{MAX_MEMORY_MD_BYTES, MAX_MEMORY_MD_LINES};
use crate::model::{MemoryScope, MemoryStatus};
use crate::state::DreamState;
use crate::store::Store;
use crate::transcripts::{
    TranscriptEnv, TranscriptScanOptions, TranscriptScanReport, scan_transcripts,
};
use crate::verify::{
    VerifyOptions, VerifyOutcome, VerifyReport, format_drift_reason, verify_store,
};

const DEFAULT_PREFLIGHT_EXCERPT_CHARS: usize = 240;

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

/// Snapshot of memory counts and `MEMORY.md` budget usage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoreHealthSnapshot {
    pub project_total: usize,
    pub project_active: usize,
    pub project_stale: usize,
    pub project_expired: usize,
    pub project_superseded: usize,
    pub user_total: usize,
    pub project_memory_md: MemoryMdHealth,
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
    pub transcripts: TranscriptScanReport,
    pub graduation_targets: Vec<GraduationTarget>,
    pub dream_state: DreamState,
    pub prompt: String,
}

/// Runs the zero-token dream preflight: locks consolidation, backs up project memories, verifies
/// drifted entries, marks expired entries, computes store health, scans recent transcripts, and
/// renders a natural-language consolidation prompt without advancing [`DreamState`].
pub fn run_preflight(
    store: &Store,
    config: &Config,
    transcript_env: &TranscriptEnv,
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

    let transcripts = scan_transcripts(
        transcript_env,
        &TranscriptScanOptions {
            since: dream_state.last_consolidated_at,
            max_transcripts: config.dream.max_transcripts,
            max_excerpt_chars: DEFAULT_PREFLIGHT_EXCERPT_CHARS,
            cwd: Some(opts.cwd.clone()),
        },
    );

    let prompt = render_consolidation_prompt(
        &health,
        &verify,
        &gc,
        &transcripts,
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
        transcripts,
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

    let pruned_backups = prune_old_backups(&backups_root, keep)?;

    Ok(BackupReport {
        backup_dir,
        files_copied,
        pruned_backups,
    })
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

/// Renders the natural-language consolidation prompt from preflight results and graduation rules.
pub fn render_consolidation_prompt(
    health: &StoreHealthSnapshot,
    verify: &VerifyReport,
    gc: &GcReport,
    transcripts: &TranscriptScanReport,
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
    let transcript_count = transcripts.transcripts.len();

    let mut out = formatdoc! {"
        # Memory Consolidation (Dream)

        Perform periodic self-cleaning and refactoring of the memory store so it stays accurate and concise.

        ## Store Health

        - Project memories: {project_total} total ({project_active} active, {project_stale} stale, {project_expired} expired, {project_superseded} superseded)
        - User memories: {user_total} total
        - Project `MEMORY.md`: {md_lines}/{md_max_lines} lines, {md_bytes}/{md_max_bytes} bytes
        - Preflight checks: {verify_checked} verified ({verify_drifted} drifted), {gc_marked} newly marked expired
        - Dream state: {sessions_since_last} sessions since last consolidation (last: {last_consolidated})
        - Recent transcripts discovered: {transcript_count}

        ## Self-Cleaning Objectives

        1. Shrink and refactor existing memories so the store trends leaner over time.
        2. Merge overlapping or duplicate notes into one clear entry.
        3. Supersede outdated or contradicted memories so conflicting guidance does not remain active.
        4. Prune expired, stale, and one-off session notes that no longer earn their keep.
        5. Keep `MEMORY.md` under {md_max_lines} lines and {md_max_bytes} bytes with crisp one-line descriptions.
        "
    };

    append_drifted_and_expired_sections(&mut out, verify, gc);
    append_transcripts_section(&mut out, transcripts);
    append_graduation_targets_section(&mut out, graduation_targets);

    out.push_str(
        "\n## Completion\n\n\
         After applying consolidation edits, run `agent-memory dream --complete` to record the \
         completed run and reset the session counter.\n",
    );

    out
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
                let detail = format_drift_reason(reason);
                _ = writeln!(out, "  - {detail}");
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

fn append_transcripts_section(out: &mut String, transcripts: &TranscriptScanReport) {
    if transcripts.transcripts.is_empty() {
        return;
    }

    out.push_str("\n## Recent Transcripts\n\n");
    for item in &transcripts.transcripts {
        let source = item.source;
        let session_id = &item.session_id;
        let modified_at = item.modified_at;
        let message_count = item.message_count;
        let excerpt = &item.excerpt;
        if excerpt.is_empty() {
            _ = writeln!(
                out,
                "- [{source}] `{session_id}` ({modified_at}, {message_count} messages)"
            );
        } else {
            _ = writeln!(
                out,
                "- [{source}] `{session_id}` ({modified_at}, {message_count} messages): {excerpt}"
            );
        }
    }
}

fn append_graduation_targets_section(out: &mut String, graduation_targets: &[GraduationTarget]) {
    if graduation_targets.is_empty() {
        return;
    }

    out.push_str("\n## Graduation Targets\n\n");
    out.push_str(
        "When a durable memory has stabilized and belongs in permanent documentation or \
         configuration, route it to the matching tier:\n\n",
    );
    for target in graduation_targets {
        let name = &target.name;
        let destination = &target.destination;
        let delivery = target.delivery;
        let when = &target.when;
        _ = writeln!(
            out,
            "- **{name}** (destination: `{destination}`, delivery: `{delivery}`): {when}"
        );
    }
}

fn compute_health(store: &Store, now: Timestamp) -> Result<StoreHealthSnapshot> {
    let project_memories = store.list(MemoryScope::Project)?;
    let user_memories = store.list(MemoryScope::User)?;

    let mut project_active = 0usize;
    let mut project_stale = 0usize;
    let mut project_expired = 0usize;
    let mut project_superseded = 0usize;

    for memory in &project_memories {
        match memory.effective_status(now) {
            MemoryStatus::Active => project_active += 1,
            MemoryStatus::Stale => project_stale += 1,
            MemoryStatus::Expired => project_expired += 1,
            MemoryStatus::Superseded => project_superseded += 1,
        }
    }

    let project_memory_md = inspect_memory_md(&store.paths().memory_md(MemoryScope::Project))?;

    Ok(StoreHealthSnapshot {
        project_total: project_memories.len(),
        project_active,
        project_stale,
        project_expired,
        project_superseded,
        user_total: user_memories.len(),
        project_memory_md,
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

#[cfg(test)]
mod tests {
    use jiff::SignedDuration;

    use super::*;
    use crate::config::DeliveryPolicy;
    use crate::error::Error;
    use crate::model::{MemoryKind, NewMemory};
    use crate::test_support::test_store;

    fn seed_memory_in_scope(
        store: &Store,
        scope: MemoryScope,
        slug: &str,
        ttl: Option<&str>,
        verify_paths: Vec<&str>,
    ) -> crate::model::Memory {
        store
            .create(NewMemory {
                slug: Some(slug.to_owned()),
                name: format!("Note {slug}"),
                description: format!("Description for {slug}"),
                kind: MemoryKind::Semantic,
                scope,
                body: "Body text.\n".to_owned(),
                ttl: ttl.map(str::to_owned),
                tags: Vec::new(),
                sources: Vec::new(),
                verify_paths: verify_paths.into_iter().map(str::to_owned).collect(),
                verify_symbols: Vec::new(),
                verified_commit: None,
            })
            .unwrap()
    }

    fn seed_memory(
        store: &Store,
        slug: &str,
        ttl: Option<&str>,
        verify_paths: Vec<&str>,
    ) -> crate::model::Memory {
        seed_memory_in_scope(store, MemoryScope::Project, slug, ttl, verify_paths)
    }

    #[test]
    fn create_backup_copies_both_scopes_disambiguates_same_second_and_prunes_oldest() {
        let (_temp, store) = test_store();
        seed_memory(&store, "alpha", None, vec![]);
        seed_memory_in_scope(&store, MemoryScope::User, "user-note", None, vec![]);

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
        let held_lock = store.try_lock_consolidate().unwrap();
        let contended = complete_dream(&store, now);
        assert!(matches!(contended, Err(Error::LockContended(_))));
        drop(held_lock);

        let updated = complete_dream(&store, now).unwrap();

        assert_eq!(updated.last_consolidated_at, Some(now));
        assert_eq!(updated.sessions_since_last, 0);
        assert_eq!(updated.consolidated_count, 3);
        assert_eq!(store.load_dream_state().unwrap(), updated);
    }

    #[test]
    fn run_preflight_runs_pipeline_and_leaves_dream_state_unchanged() {
        let (temp, store) = test_store();
        let work = temp.path().join("work");
        fs::create_dir_all(&work).unwrap();

        seed_memory(&store, "drifted", None, vec!["missing.rs"]);
        seed_memory(&store, "expiring", Some("1h"), vec![]);

        let initial_state = DreamState {
            sessions_since_last: 6,
            ..DreamState::default()
        };
        store.save_dream_state(&initial_state).unwrap();

        let future = Timestamp::now()
            .checked_add(SignedDuration::from_secs(7_200))
            .unwrap();
        let config = Config::default();
        let transcript_env = TranscriptEnv::default();

        let report = run_preflight(
            &store,
            &config,
            &transcript_env,
            &DreamPreflightOptions {
                cwd: work,
                scope: None,
                dry_run: false,
                now: future,
            },
        )
        .unwrap();

        assert!(report.lock_acquired);
        assert!(report.backup.is_some());
        assert_eq!(report.verify.drifted, 1);
        assert_eq!(report.gc.marked_expired, 1);
        assert_eq!(report.health.project_stale, 1);
        assert_eq!(report.health.project_expired, 1);
        assert!(
            report
                .prompt
                .contains("periodic self-cleaning and refactoring")
        );
        assert!(report.prompt.contains("## Drifted Memories"));
        assert!(report.prompt.contains("`drifted` (project)"));
        assert!(report.prompt.contains("missing path `missing.rs`"));
        assert!(report.prompt.contains("## Expired Memories"));
        assert!(report.prompt.contains("`expiring` (project)"));
        assert!(report.prompt.contains("agent-memory dream --complete"));
        assert!(report.prompt.contains("**repo**"));
        assert!(report.prompt.contains("**global**"));
        assert_eq!(store.load_dream_state().unwrap(), initial_state);
    }

    #[test]
    fn run_preflight_dry_run_skips_lock_backup_and_mutations() {
        let (temp, store) = test_store();
        let work = temp.path().join("work");
        fs::create_dir_all(&work).unwrap();
        seed_memory(&store, "drifted", None, vec!["missing.rs"]);

        let _held_lock = store.try_lock_consolidate().unwrap();
        let report = run_preflight(
            &store,
            &Config::default(),
            &TranscriptEnv::default(),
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
            &TranscriptEnv::default(),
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
    fn render_consolidation_prompt_includes_custom_graduation_targets() {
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
        };
        let targets = vec![GraduationTarget {
            name: "handbook".to_owned(),
            when: "Team-wide release procedures.".to_owned(),
            destination: "docs/handbook.md".to_owned(),
            delivery: DeliveryPolicy::Pr,
        }];

        let prompt = render_consolidation_prompt(
            &health,
            &VerifyReport::default(),
            &GcReport::default(),
            &TranscriptScanReport::default(),
            &targets,
            &DreamState::default(),
        );

        assert!(prompt.contains("**handbook**"));
        assert!(prompt.contains("docs/handbook.md"));
        assert!(prompt.contains("`pr`"));
        assert!(prompt.contains("Team-wide release procedures."));
    }
}
