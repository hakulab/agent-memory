//! Unit tests for the filesystem-backed memory store.

#[cfg(unix)]
use std::os::unix::fs::symlink;

use super::*;
use crate::model::MemoryKind;
use crate::test_support::test_store;

#[test]
fn crud_lifecycle_updates_files_and_memory_md() {
    let (_temp, store) = test_store();

    let created = store
        .create(new_memory("Cache Policy", MemoryScope::Project))
        .unwrap();
    assert_eq!(created.slug, "cache-policy");
    assert!(
        fs::read_to_string(store.paths().memory_md(MemoryScope::Project).unwrap())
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
                tags: Some(vec!["cache".to_owned()]),
                ..MemoryPatch::default()
            },
        )
        .unwrap();
    assert_eq!(updated.frontmatter.description, "Updated cache policy");
    assert_eq!(updated.frontmatter.tags, vec!["cache"]);

    let fetched = store.get(MemoryScope::Project, "cache-policy").unwrap();
    assert_eq!(fetched, updated);

    let rebuilt = store.rebuild_memory_md(MemoryScope::Project).unwrap();
    assert_eq!(
        rebuilt,
        store.paths().memory_md(MemoryScope::Project).unwrap()
    );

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
        !fs::read_to_string(store.paths().memory_md(MemoryScope::Project).unwrap())
            .unwrap()
            .contains("cache-policy.md")
    );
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
fn moving_file_between_scopes_derives_new_scope_without_frontmatter_drift() {
    let (_temp, store) = test_store();
    let created = store
        .create(new_memory("Portable Note", MemoryScope::Project))
        .unwrap();
    let project_path = store
        .paths()
        .memory_file(MemoryScope::Project, &created.slug)
        .unwrap();
    let user_path = store
        .paths()
        .memory_file(MemoryScope::User, &created.slug)
        .unwrap();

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
    input.body = "x".repeat(12_000);

    let created = store.create(input).unwrap();
    let path = store
        .paths()
        .memory_file(MemoryScope::Project, &created.slug)
        .unwrap();
    let size = fs::metadata(path).unwrap().len();

    assert!(size > 12_000);
}

#[test]
fn scope_store_handles_project_and_user_symmetrically() {
    let (_temp, store) = test_store();

    for scope in [MemoryScope::Project, MemoryScope::User] {
        let scoped = store.scope(scope);
        assert_eq!(scoped.scope(), scope);
        assert_eq!(
            scoped.dir().unwrap(),
            store.paths().scope_dir(scope).unwrap()
        );

        let created = scoped.create(new_memory("Scoped Note", scope)).unwrap();
        assert_eq!(created.scope, scope);
        assert_eq!(scoped.list().unwrap().len(), 1);
        assert_eq!(scoped.get("scoped-note").unwrap(), created);
        assert!(
            fs::read_to_string(scoped.memory_md_path().unwrap())
                .unwrap()
                .contains("scoped-note.md")
        );

        scoped.delete("scoped-note").unwrap();
        assert_eq!(scoped.list().unwrap(), Vec::new());
    }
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
    let index = fs::read_to_string(store.paths().memory_md(MemoryScope::Project).unwrap()).unwrap();

    assert_eq!(memories.len(), workers);
    for idx in 0..workers {
        let file_link = format!("concurrent-note-{idx}.md");
        assert!(
            index.contains(&file_link),
            "expected MEMORY.md to contain `{file_link}`"
        );
    }
}

#[test]
fn list_and_list_all_skip_corrupt_files_while_list_tolerant_reports_them() {
    let (_temp, store) = test_store();
    store
        .create(new_memory("Valid Project", MemoryScope::Project))
        .unwrap();
    store
        .create(new_memory("Valid User", MemoryScope::User))
        .unwrap();
    let corrupt_path = store
        .paths()
        .memory_file(MemoryScope::Project, "broken-note")
        .unwrap();
    fs::write(&corrupt_path, "---\nname: [unterminated\n---\nbody\n").unwrap();

    let all = store.list_all().unwrap();
    let outcome = store.list_all_tolerant().unwrap();

    let slugs: Vec<&str> = all.iter().map(|mem| mem.slug.as_str()).collect();
    assert_eq!(slugs.len(), 2);
    assert!(slugs.contains(&"valid-project"));
    assert!(slugs.contains(&"valid-user"));
    assert_eq!(outcome.memories.len(), 2);
    assert_eq!(outcome.corrupt.len(), 1);
    assert_eq!(outcome.corrupt[0].slug, "broken-note");
    assert_eq!(outcome.corrupt[0].scope, MemoryScope::Project);
    assert_eq!(outcome.corrupt[0].path, corrupt_path);
}

#[test]
fn upsert_handles_create_update_and_overwrite_collision_atomically() {
    let (_temp, store) = test_store();

    let created = store
        .upsert(
            MemoryScope::Project,
            "deploy-rule",
            MemoryPatch {
                name: Some("Deploy Rule".to_owned()),
                description: Some("Initial description".to_owned()),
                kind: Some(MemoryKind::Project),
                body: Some("Initial body.\n".to_owned()),
                tags: Some(vec!["ops".to_owned()]),
            },
            false,
        )
        .unwrap();
    assert!(created.created);
    assert_eq!(created.memory.slug, "deploy-rule");

    let collision = store.upsert(
        MemoryScope::Project,
        "deploy-rule",
        MemoryPatch {
            description: Some("Blocked overwrite".to_owned()),
            ..MemoryPatch::default()
        },
        false,
    );
    assert!(matches!(collision, Err(Error::AlreadyExists(slug)) if slug == "deploy-rule"));

    let updated = store
        .upsert(
            MemoryScope::Project,
            "deploy-rule",
            MemoryPatch {
                description: Some("Updated description".to_owned()),
                ..MemoryPatch::default()
            },
            true,
        )
        .unwrap();
    assert!(!updated.created);
    assert_eq!(
        updated.memory.frontmatter.description,
        "Updated description"
    );
    assert_eq!(updated.memory.frontmatter.tags, vec!["ops"]);
    assert_eq!(updated.memory.body, "Initial body.\n");
}

#[cfg(unix)]
#[test]
fn scope_list_includes_symlinked_markdown_files() {
    let (temp, store) = test_store();
    let created = store
        .create(new_memory("External Note", MemoryScope::Project))
        .unwrap();
    let original = store
        .paths()
        .memory_file(MemoryScope::Project, &created.slug)
        .unwrap();
    let moved = temp.path().join("external-note.md");
    fs::rename(&original, &moved).unwrap();
    symlink(&moved, &original).unwrap();

    let listed = store.scope(MemoryScope::Project).list().unwrap();

    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].slug, "external-note");
}

fn new_memory(name: &str, scope: MemoryScope) -> NewMemory {
    NewMemory {
        slug: None,
        name: name.to_owned(),
        description: format!("Description for {name}"),
        kind: MemoryKind::Project,
        scope,
        body: format!("Body for {name}\n"),
        tags: vec!["core".to_owned()],
    }
}
