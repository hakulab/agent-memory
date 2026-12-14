//! Unit tests for the filesystem-backed memory store.

use super::*;
use crate::markdown::OVERSIZED_MEMORY_BYTES;
use crate::model::{MemoryKind, VerifySpec};
use crate::test_support::test_store;

#[test]
fn crud_lifecycle_updates_files_and_memory_md() {
    let (_temp, store) = test_store();

    let created = store
        .create(new_memory("Cache Policy", MemoryScope::Project))
        .unwrap();
    assert_eq!(created.slug, "cache-policy");
    assert!(
        fs::read_to_string(store.paths().memory_md(MemoryScope::Project))
            .unwrap()
            .contains("cache-policy.md")
    );

    let duplicate = store.create(new_memory("Cache Policy", MemoryScope::Project));
    assert!(matches!(duplicate, Err(Error::AlreadyExists(_))));

    let updated = store
        .update(
            MemoryScope::Project,
            "cache-policy",
            MemoryPatch {
                description: Some("Updated cache policy".to_owned()),
                ttl: Some(Some("7d".to_owned())),
                ..MemoryPatch::default()
            },
        )
        .unwrap();
    assert_eq!(updated.frontmatter.description, "Updated cache policy");
    assert!(updated.frontmatter.expires_at.is_some());

    let cleared_ttl = store
        .update(
            MemoryScope::Project,
            "cache-policy",
            MemoryPatch {
                ttl: Some(None),
                ..MemoryPatch::default()
            },
        )
        .unwrap();
    assert_eq!(cleared_ttl.frontmatter.expires_at, None);

    let fetched = store.get(MemoryScope::Project, "cache-policy").unwrap();
    assert_eq!(fetched, cleared_ttl);

    store.delete(MemoryScope::Project, "cache-policy").unwrap();
    assert!(matches!(
        store.delete(MemoryScope::Project, "cache-policy"),
        Err(Error::NotFound {
            slug,
            scope: Some(MemoryScope::Project),
        }) if slug == "cache-policy"
    ));
    assert!(matches!(
        store.get(MemoryScope::Project, "cache-policy"),
        Err(Error::NotFound {
            slug,
            scope: Some(MemoryScope::Project),
        }) if slug == "cache-policy"
    ));
    assert!(
        !fs::read_to_string(store.paths().memory_md(MemoryScope::Project))
            .unwrap()
            .contains("cache-policy.md")
    );
}

#[test]
fn supersede_links_old_and_new_memories_and_hides_old_from_index() {
    let (_temp, store) = test_store();
    let original = store
        .create(new_memory("Old Rule", MemoryScope::Project))
        .unwrap();

    let (superseded, replacement) = store
        .supersede(
            MemoryScope::Project,
            &original.slug,
            new_memory("New Rule", MemoryScope::Project),
        )
        .unwrap();

    assert_eq!(superseded.frontmatter.status, MemoryStatus::Superseded);
    assert_eq!(
        superseded.frontmatter.superseded_by.as_deref(),
        Some(replacement.slug.as_str())
    );
    assert_eq!(replacement.frontmatter.superseded_by, None);

    let index = fs::read_to_string(store.paths().memory_md(MemoryScope::Project)).unwrap();
    assert!(!index.contains("old-rule.md"));
    assert!(index.contains("new-rule.md"));
}

#[test]
fn supersede_rejects_mismatched_replacement_scope() {
    let (_temp, store) = test_store();
    let original = store
        .create(new_memory("Scoped Rule", MemoryScope::Project))
        .unwrap();

    let result = store.supersede(
        MemoryScope::Project,
        &original.slug,
        new_memory("Cross Scope Rule", MemoryScope::User),
    );

    assert!(matches!(result, Err(Error::InvalidArgument(_))));
}

#[test]
fn invalidate_updates_stale_across_scopes_and_rejects_active_status() {
    let (_temp, store) = test_store();
    store
        .create(new_memory("Project Note", MemoryScope::Project))
        .unwrap();
    store
        .create(new_memory("User Preference", MemoryScope::User))
        .unwrap();

    let invalidated = store
        .invalidate(MemoryScope::Project, "project-note", MemoryStatus::Stale)
        .unwrap();
    let all = store.list_all().unwrap();

    assert_eq!(invalidated.frontmatter.status, MemoryStatus::Stale);
    assert_eq!(all.len(), 2);

    let rejected = store.invalidate(MemoryScope::Project, "project-note", MemoryStatus::Active);
    assert!(matches!(rejected, Err(Error::InvalidArgument(_))));
}

#[test]
fn resolve_slug_scope_handles_project_user_missing_and_ambiguous() {
    let (_temp, store) = test_store();
    store
        .create(new_memory("Project Only", MemoryScope::Project))
        .unwrap();
    store
        .create(new_memory("User Only", MemoryScope::User))
        .unwrap();
    store
        .create(new_memory("Shared Slug", MemoryScope::Project))
        .unwrap();
    store
        .create(new_memory("Shared Slug", MemoryScope::User))
        .unwrap();

    assert_eq!(
        store.resolve_slug_scope("project-only").unwrap(),
        MemoryScope::Project
    );
    assert_eq!(
        store.resolve_slug_scope("user-only").unwrap(),
        MemoryScope::User
    );
    assert!(matches!(
        store.resolve_slug_scope("missing-slug"),
        Err(Error::NotFound { slug, scope: None }) if slug == "missing-slug"
    ));
    assert!(matches!(
        store.resolve_slug_scope("shared-slug"),
        Err(Error::InvalidArgument(_))
    ));
}

#[test]
fn record_verification_preserves_updated_at_and_updates_commit() {
    let (_temp, store) = test_store();
    let created = store
        .create(new_memory("Verified Rule", MemoryScope::Project))
        .unwrap();
    let verified_at: Timestamp = "2026-05-01T12:00:00Z".parse().unwrap();

    let updated = store
        .record_verification(
            MemoryScope::Project,
            &created.slug,
            verified_at,
            Some("deadbeef".to_owned()),
        )
        .unwrap();

    assert_eq!(
        updated.frontmatter.updated_at,
        created.frontmatter.updated_at
    );
    assert_eq!(updated.frontmatter.verify.verified_at, Some(verified_at));
    assert_eq!(
        updated.frontmatter.verify.commit.as_deref(),
        Some("deadbeef")
    );
}

#[test]
fn moving_file_between_scopes_derives_new_scope_without_frontmatter_drift() {
    let (_temp, store) = test_store();
    let created = store
        .create(new_memory("Portable Note", MemoryScope::Project))
        .unwrap();
    let project_path = store
        .paths()
        .memory_file(MemoryScope::Project, &created.slug);
    let user_path = store.paths().memory_file(MemoryScope::User, &created.slug);

    fs::rename(&project_path, &user_path).unwrap();
    let moved = store.get(MemoryScope::User, &created.slug).unwrap();

    assert_eq!(moved.scope, MemoryScope::User);
    assert_eq!(moved.frontmatter, created.frontmatter);
    assert_eq!(moved.body, created.body);
}

#[test]
fn create_allows_topic_files_exceeding_soft_oversized_threshold() {
    let (_temp, store) = test_store();
    let mut input = new_memory("Large Topic", MemoryScope::Project);
    input.body = "x".repeat(OVERSIZED_MEMORY_BYTES + 256);

    let created = store.create(input).unwrap();
    let path = store
        .paths()
        .memory_file(MemoryScope::Project, &created.slug);
    let size = fs::metadata(path).unwrap().len();

    assert!(size > OVERSIZED_MEMORY_BYTES as u64);
}

#[test]
fn concurrent_creates_serialize_writes_and_preserve_all_memory_md_entries() {
    let (_temp, store) = test_store();
    let workers = 8usize;

    std::thread::scope(|scope| {
        for idx in 0..workers {
            let store = &store;
            scope.spawn(move || {
                store
                    .create(new_memory(
                        &format!("Concurrent Note {idx}"),
                        MemoryScope::Project,
                    ))
                    .unwrap();
            });
        }
    });

    let memories = store.list(MemoryScope::Project).unwrap();
    let index = fs::read_to_string(store.paths().memory_md(MemoryScope::Project)).unwrap();

    assert_eq!(memories.len(), workers);
    for idx in 0..workers {
        let file_link = format!("concurrent-note-{idx}.md");
        assert!(
            index.contains(&file_link),
            "expected MEMORY.md to contain `{file_link}`"
        );
    }
}

fn new_memory(name: &str, scope: MemoryScope) -> NewMemory {
    NewMemory {
        slug: None,
        name: name.to_owned(),
        description: format!("Description for {name}"),
        kind: MemoryKind::Project,
        scope,
        body: format!("Body for {name}\n"),
        ttl: None,
        tags: vec!["core".to_owned()],
        verify: VerifySpec::default(),
    }
}
