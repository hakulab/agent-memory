//! Garbage collection for expired, superseded, and stale memories.

use std::collections::HashSet;

use jiff::{SignedDuration, Timestamp};
use serde::Serialize;

use crate::error::{Error, Result};
use crate::model::{Memory, MemoryScope, MemoryStatus};
use crate::store::Store;

/// Options controlling garbage collection over expired and inactive memories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GcOptions {
    pub scope: Option<MemoryScope>,
    pub prune: bool,
    pub older_than: Option<SignedDuration>,
    pub include_stale: bool,
    pub dry_run: bool,
    pub now: Timestamp,
}

/// Action taken on a memory entry during [`run_gc`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GcAction {
    MarkedExpired,
    Deleted,
}

/// Per-memory action entry recorded in [`GcReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GcEntry {
    pub slug: String,
    pub scope: MemoryScope,
    pub action: GcAction,
}

/// Summary report returned by [`run_gc`].
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct GcReport {
    pub marked_expired: usize,
    pub deleted: usize,
    pub dry_run: bool,
    pub entries: Vec<GcEntry>,
}

/// Marks expired active memories and optionally prunes expired, superseded, or stale entries.
pub fn run_gc(store: &Store, options: &GcOptions) -> Result<GcReport> {
    let should_prune = options.prune || options.older_than.is_some();
    if options.include_stale && !should_prune {
        return Err(Error::InvalidArgument(
            "`include_stale` requires `prune` or `older_than`".to_owned(),
        ));
    }

    let mut memories = match options.scope {
        Some(scope) => store.list(scope)?,
        None => store.list_all()?,
    };

    let mut report = GcReport {
        dry_run: options.dry_run,
        ..GcReport::default()
    };
    let mut dirty_scopes = HashSet::new();

    mark_expired_memories(
        store,
        options,
        &mut memories,
        &mut report,
        &mut dirty_scopes,
    )?;
    if should_prune {
        prune_inactive_memories(store, options, &memories, &mut report, &mut dirty_scopes)?;
    }

    for scope in dirty_scopes {
        store.rebuild_memory_md(scope)?;
    }

    Ok(report)
}

fn mark_expired_memories(
    store: &Store,
    options: &GcOptions,
    memories: &mut [Memory],
    report: &mut GcReport,
    dirty_scopes: &mut HashSet<MemoryScope>,
) -> Result<()> {
    for memory in memories {
        if memory.frontmatter.status == MemoryStatus::Active && memory.is_expired(options.now) {
            if options.dry_run {
                memory.frontmatter.status = MemoryStatus::Expired;
                memory.frontmatter.invalidated_at = Some(options.now);
            } else {
                *memory = store.invalidate_at_without_rebuild(
                    memory.frontmatter.scope,
                    &memory.slug,
                    MemoryStatus::Expired,
                    options.now,
                )?;
                dirty_scopes.insert(memory.frontmatter.scope);
            }
            report.marked_expired += 1;
            report.entries.push(GcEntry {
                slug: memory.slug.clone(),
                scope: memory.frontmatter.scope,
                action: GcAction::MarkedExpired,
            });
        }
    }
    Ok(())
}

fn prune_inactive_memories(
    store: &Store,
    options: &GcOptions,
    memories: &[Memory],
    report: &mut GcReport,
    dirty_scopes: &mut HashSet<MemoryScope>,
) -> Result<()> {
    let min_age = options.older_than.unwrap_or(SignedDuration::ZERO);
    for memory in memories {
        if !is_prune_candidate(memory, options.include_stale) {
            continue;
        }

        let reference_ts = memory
            .frontmatter
            .invalidated_at
            .or(memory.frontmatter.expires)
            .unwrap_or(memory.frontmatter.updated_at);
        let eligible =
            min_age <= SignedDuration::ZERO || options.now.duration_since(reference_ts) >= min_age;
        if !eligible {
            continue;
        }

        if !options.dry_run {
            store.delete_without_rebuild(memory.frontmatter.scope, &memory.slug)?;
            dirty_scopes.insert(memory.frontmatter.scope);
        }
        report.deleted += 1;
        report.entries.push(GcEntry {
            slug: memory.slug.clone(),
            scope: memory.frontmatter.scope,
            action: GcAction::Deleted,
        });
    }
    Ok(())
}

fn is_prune_candidate(memory: &Memory, include_stale: bool) -> bool {
    match memory.frontmatter.status {
        MemoryStatus::Expired | MemoryStatus::Superseded => true,
        MemoryStatus::Stale => include_stale,
        MemoryStatus::Active => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MemoryKind, NewMemory};
    use crate::test_support::test_store;

    fn seed(store: &Store, slug: &str, ttl: Option<&str>) -> Memory {
        store
            .create(NewMemory {
                slug: Some(slug.to_owned()),
                name: format!("Entry {slug}"),
                description: "GC test entry".to_owned(),
                kind: MemoryKind::Episodic,
                scope: MemoryScope::Project,
                body: "Body.\n".to_owned(),
                ttl: ttl.map(str::to_owned),
                tags: Vec::new(),
                sources: Vec::new(),
                verify_paths: Vec::new(),
                verify_symbols: Vec::new(),
                verified_commit: None,
            })
            .unwrap()
    }

    #[test]
    fn run_gc_marks_expired_memories_and_honors_dry_run() {
        let (_temp, store) = test_store();
        seed(&store, "short-lived", Some("1h"));
        seed(&store, "durable", None);
        let future = Timestamp::now()
            .checked_add(SignedDuration::from_secs(7_200))
            .unwrap();

        let dry = run_gc(
            &store,
            &GcOptions {
                scope: None,
                prune: false,
                older_than: None,
                include_stale: false,
                dry_run: true,
                now: future,
            },
        )
        .unwrap();
        assert_eq!(dry.marked_expired, 1);
        assert_eq!(dry.deleted, 0);
        assert_eq!(
            store
                .get(MemoryScope::Project, "short-lived")
                .unwrap()
                .frontmatter
                .status,
            MemoryStatus::Active
        );

        let applied = run_gc(
            &store,
            &GcOptions {
                scope: None,
                prune: false,
                older_than: None,
                include_stale: false,
                dry_run: false,
                now: future,
            },
        )
        .unwrap();

        assert_eq!(applied.marked_expired, 1);
        assert_eq!(applied.deleted, 0);
        assert_eq!(
            store
                .get(MemoryScope::Project, "short-lived")
                .unwrap()
                .frontmatter
                .status,
            MemoryStatus::Expired
        );
    }

    #[test]
    fn run_gc_prunes_by_age_and_include_stale_flag() {
        let (_temp, store) = test_store();
        seed(&store, "expired-entry", Some("1h"));
        seed(&store, "stale-entry", None);
        store
            .invalidate(MemoryScope::Project, "stale-entry", MemoryStatus::Stale)
            .unwrap();
        seed(&store, "active-entry", None);

        let soon = Timestamp::now()
            .checked_add(SignedDuration::from_secs(7_200))
            .unwrap();
        let marked = run_gc(
            &store,
            &GcOptions {
                scope: None,
                prune: false,
                older_than: None,
                include_stale: false,
                dry_run: false,
                now: soon,
            },
        )
        .unwrap();
        assert_eq!(marked.marked_expired, 1);

        let too_recent = run_gc(
            &store,
            &GcOptions {
                scope: None,
                prune: true,
                older_than: Some(SignedDuration::from_secs(86_400)),
                include_stale: true,
                dry_run: false,
                now: soon,
            },
        )
        .unwrap();
        assert_eq!(too_recent.deleted, 0);

        let much_later = Timestamp::now()
            .checked_add(SignedDuration::from_secs(172_800))
            .unwrap();
        let pruned = run_gc(
            &store,
            &GcOptions {
                scope: None,
                prune: true,
                older_than: Some(SignedDuration::from_secs(86_400)),
                include_stale: true,
                dry_run: false,
                now: much_later,
            },
        )
        .unwrap();

        assert_eq!(pruned.deleted, 2);
        let remaining = store.list_all().unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].slug, "active-entry");
    }

    #[test]
    fn run_gc_dry_run_matches_applied_when_marking_and_pruning_with_older_than() {
        let (_temp, store) = test_store();
        seed(&store, "short-lived", Some("1h"));
        let now = Timestamp::now()
            .checked_add(SignedDuration::from_secs(7_200))
            .unwrap();
        let options = GcOptions {
            scope: None,
            prune: true,
            older_than: Some(SignedDuration::from_secs(3_600)),
            include_stale: false,
            dry_run: true,
            now,
        };

        let dry = run_gc(&store, &options).unwrap();
        let applied = run_gc(
            &store,
            &GcOptions {
                dry_run: false,
                ..options
            },
        )
        .unwrap();

        assert_eq!(dry.marked_expired, 1);
        assert_eq!(dry.deleted, 0);
        assert_eq!(applied.marked_expired, dry.marked_expired);
        assert_eq!(applied.deleted, dry.deleted);
        assert_eq!(applied.entries, dry.entries);
    }

    #[test]
    fn run_gc_rejects_include_stale_without_prune_or_older_than() {
        let (_temp, store) = test_store();

        let err = run_gc(
            &store,
            &GcOptions {
                scope: None,
                prune: false,
                older_than: None,
                include_stale: true,
                dry_run: true,
                now: Timestamp::now(),
            },
        )
        .unwrap_err();

        assert!(matches!(err, Error::InvalidArgument(_)));
    }
}
