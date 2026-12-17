//! Unit tests for the filesystem-backed memory store.

#[cfg(unix)]
use std::os::unix::fs::symlink;

use indoc::indoc;
use tempfile::TempDir;

use super::*;
use crate::model::MemoryKind;
use crate::test_support::{test_env, test_store};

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
    fs::write(
        &corrupt_path,
        indoc! {"
            ---
            name: [unterminated
            ---
            body
        "},
    )
    .unwrap();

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

#[test]
fn record_session_end_increments_when_project_state_exists() {
    for case in ["memories-file", "memory-md", "dream-state"] {
        let (_temp, store) = uninitialized_store();
        match case {
            "memories-file" => {
                let path = store
                    .paths()
                    .memory_file(MemoryScope::Project, "seed-note")
                    .unwrap();
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(
                    &path,
                    indoc! {"
                        ---
                        name: Seed
                        description: Seed
                        ---
                        Body.
                    "},
                )
                .unwrap();
            }
            "memory-md" => {
                let path = store.paths().memory_md(MemoryScope::Project).unwrap();
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(&path, "# Memory Index\n").unwrap();
            }
            "dream-state" => {
                DreamState::default()
                    .save(&store.paths().dream_state_file().unwrap())
                    .unwrap();
            }
            _ => unreachable!(),
        }

        let state = store.record_session_end().unwrap();

        assert_eq!(
            state.sessions_since_last, 1,
            "expected incremented session count for `{case}`"
        );
        assert!(
            store.paths().dream_state_file().unwrap().is_file(),
            "expected dream-state.json to be persisted for `{case}`"
        );
        assert_eq!(
            store.load_dream_state().unwrap().sessions_since_last,
            1,
            "expected persisted session count for `{case}`"
        );
    }
}

#[test]
fn record_session_end_skips_uninitialized_project_without_creating_files() {
    let (_temp, store) = uninitialized_store();

    let state = store.record_session_end().unwrap();

    assert_eq!(state, DreamState::default());
    assert!(!store.paths().project_dir().unwrap().exists());
    assert!(
        !store
            .paths()
            .store_lock_file(MemoryScope::Project)
            .unwrap()
            .exists()
    );
    assert!(!store.paths().dream_state_file().unwrap().exists());
}

#[test]
fn scope_operations_on_uninitialized_scope_create_no_files_or_locks() {
    for scope in [MemoryScope::Project, MemoryScope::User] {
        let (_temp, store) = uninitialized_store();
        let scoped = store.scope(scope);
        let mut invalid = new_memory("Invalid Slug", scope);
        invalid.slug = Some("Bad Slug!".to_owned());

        let create_err = scoped.create(invalid);
        let update_err = scoped.update(
            "missing-note",
            MemoryPatch {
                description: Some("Should not lock".to_owned()),
                ..MemoryPatch::default()
            },
        );
        let rebuilt = scoped.rebuild_memory_md().unwrap();

        assert!(
            matches!(create_err, Err(Error::InvalidSlug(_))),
            "expected invalid slug error for `{scope:?}`"
        );
        assert!(
            matches!(
                update_err,
                Err(Error::NotFound {
                    slug,
                    scope: Some(found_scope),
                }) if slug == "missing-note" && found_scope == scope
            ),
            "expected not found error for `{scope:?}`"
        );
        assert_eq!(rebuilt, scoped.memory_md_path().unwrap());
        assert!(
            !scoped.dir().unwrap().exists(),
            "scope dir should not be created for `{scope:?}`"
        );
        assert!(
            !store.paths().store_lock_file(scope).unwrap().exists(),
            ".store.lock should not be created for `{scope:?}`"
        );
        assert!(
            !scoped.memory_md_path().unwrap().exists(),
            "MEMORY.md should not be created for `{scope:?}`"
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
        tags: vec!["core".to_owned()],
    }
}

fn uninitialized_store() -> (TempDir, Store) {
    let temp = TempDir::new().unwrap();
    let env = test_env(&temp);
    let paths = StorePaths::resolve(temp.path(), &env).unwrap();
    (temp, Store::from_paths(paths))
}
