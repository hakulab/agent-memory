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
use crate::gc::{GcOptions, GcReport, run_gc};
use crate::markdown::{MAX_MEMORY_MD_BYTES, MAX_MEMORY_MD_LINES};
use crate::model::{MemoryScope, MemoryStatus};
use crate::state::DreamState;
use crate::store::Store;
use crate::transcripts::{
    TranscriptEnv, TranscriptScanOptions, TranscriptScanReport, scan_transcripts,
};
use crate::verify::{VerifyOptions, VerifyReport, verify_store};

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
        Some(create_backup(store, opts.now, config.dream.backup_keep)?)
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

/// Snapshots project `MEMORY.md` and `memories/*.md` into a compact UTC timestamp directory under
/// `backups/` and prunes the oldest backup directories beyond `keep`.
pub fn create_backup(store: &Store, now: Timestamp, keep: usize) -> Result<BackupReport> {
    let backups_root = store.paths().backups_dir();
    let stamp = now.strftime("%Y%m%dT%H%M%SZ").to_string();
    let backup_dir = backups_root.join(stamp);
    let backup_memories = backup_dir.join("memories");
    fs::create_dir_all(&backup_memories)?;

    let mut files_copied = 0usize;

    let memory_md = store.paths().memory_md(MemoryScope::Project);
    if memory_md.is_file() {
        fs::copy(&memory_md, backup_dir.join("MEMORY.md"))?;
        files_copied += 1;
    }

    for entry in list_markdown_files(&store.paths().memories_dir(MemoryScope::Project))? {
        if let Some(name) = entry.path.file_name() {
            fs::copy(&entry.path, backup_memories.join(name))?;
            files_copied += 1;
        }
    }

    let pruned_backups = prune_old_backups(&backups_root, keep)?;

    Ok(BackupReport {
        backup_dir,
        files_copied,
        pruned_backups,
    })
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

    if !transcripts.transcripts.is_empty() {
        out.push_str("\n## Recent Transcripts\n\n");
        for item in &transcripts.transcripts {
            let source = item.source;
            let session_id = &item.session_id;
            let modified_at = item.modified_at;
            let message_count = item.message_count;
            let excerpt = &item.excerpt;
            if excerpt.is_empty() {
                _ = writeln!(
                    &mut out,
                    "- [{source}] `{session_id}` ({modified_at}, {message_count} messages)"
                );
            } else {
                _ = writeln!(
                    &mut out,
                    "- [{source}] `{session_id}` ({modified_at}, {message_count} messages): {excerpt}"
                );
            }
        }
    }

    if !graduation_targets.is_empty() {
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
                &mut out,
                "- **{name}** (destination: `{destination}`, delivery: `{delivery}`): {when}"
            );
        }
    }

    out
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

fn inspect_memory_md(path: &Path) -> Result<MemoryMdHealth> {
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

    fn seed_memory(
        store: &Store,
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
                scope: MemoryScope::Project,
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

    #[test]
    fn create_backup_copies_files_and_prunes_oldest_beyond_keep() {
        let (_temp, store) = test_store();
        seed_memory(&store, "alpha", None, vec![]);

        let t1: Timestamp = "2026-04-01T10:00:00Z".parse().unwrap();
        let t2: Timestamp = "2026-04-02T10:00:00Z".parse().unwrap();
        let t3: Timestamp = "2026-04-03T10:00:00Z".parse().unwrap();

        let b1 = create_backup(&store, t1, 2).unwrap();
        let b2 = create_backup(&store, t2, 2).unwrap();
        let b3 = create_backup(&store, t3, 2).unwrap();

        assert_eq!(b1.files_copied, 2);
        assert_eq!(b1.pruned_backups, 0);
        assert_eq!(b2.pruned_backups, 0);
        assert_eq!(b3.pruned_backups, 1);
        assert!(!b1.backup_dir.exists());
        assert!(b2.backup_dir.join("MEMORY.md").is_file());
        assert!(b3.backup_dir.join("memories/alpha.md").is_file());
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
