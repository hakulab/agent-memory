//! Unit tests for memory tool specifications and dispatcher behavior.

use serde_json::{Value, json};
use tempfile::TempDir;

use super::{ToolContext, ToolDispatchError, ToolResult, dispatch, tool_specs};
use crate::model::{MemoryKind, MemoryScope, NewMemory};
use crate::paths::StorePaths;
use crate::store::Store;
use crate::test_support::{test_env, test_store};

#[test]
fn tool_specs_registers_all_five_tools_in_order() {
    let specs = tool_specs();
    let names: Vec<&str> = specs.iter().map(|spec| spec.name).collect();

    assert_eq!(
        names,
        vec![
            "memory_list",
            "memory_read",
            "memory_write",
            "memory_delete",
            "memory_search",
        ]
    );
    let read_only_flags: Vec<(&str, bool)> = specs
        .iter()
        .map(|spec| (spec.name, spec.read_only))
        .collect();
    assert_eq!(
        read_only_flags,
        vec![
            ("memory_list", true),
            ("memory_read", true),
            ("memory_write", false),
            ("memory_delete", false),
            ("memory_search", true),
        ]
    );
    for spec in &specs {
        let name = spec.name;
        let schema = &spec.input_schema;
        assert_eq!(schema["type"], "object", "{name}");
        assert!(schema.get("$defs").is_none(), "{name}: unexpected $defs");
        assert!(
            schema.get("$schema").is_none(),
            "{name}: unexpected $schema"
        );
        assert!(
            schema.get("title").is_none(),
            "{name}: unexpected top-level title"
        );
        assert!(
            schema.get("description").is_none(),
            "{name}: unexpected top-level description"
        );
    }
}

#[test]
fn memory_list_filters_by_scope_kind_and_limit() {
    let (temp, store) = test_store();
    let env = test_env(&temp);
    let ctx = ToolContext {
        cwd: temp.path(),
        env: &env,
        trusted: true,
    };
    store
        .create(NewMemory {
            slug: Some("alpha".to_owned()),
            name: "Alpha".to_owned(),
            description: "Project memory".to_owned(),
            kind: MemoryKind::Project,
            scope: MemoryScope::Project,
            body: "Body\n".to_owned(),
            tags: Vec::new(),
        })
        .unwrap();
    store
        .create(NewMemory {
            slug: Some("beta".to_owned()),
            name: "Beta".to_owned(),
            description: "User feedback memory".to_owned(),
            kind: MemoryKind::Feedback,
            scope: MemoryScope::User,
            body: "Body\n".to_owned(),
            tags: Vec::new(),
        })
        .unwrap();

    let cases: [(&str, Value, &[&str]); 5] = [
        ("all default", Value::Null, &["beta", "alpha"]),
        ("project only", json!({ "scope": "project" }), &["alpha"]),
        (
            "user feedback",
            json!({ "scope": "user", "kind": "feedback" }),
            &["beta"],
        ),
        ("wrong kind", json!({ "kind": "reference" }), &[]),
        (
            "limit one",
            json!({ "scope": "all", "limit": 1 }),
            &["beta"],
        ),
    ];

    for (label, args, expected_slugs) in cases {
        let result = parse_result_json(&dispatch(&ctx, "memory_list", args).unwrap());
        let actual_slugs: Vec<&str> = result
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["slug"].as_str().unwrap())
            .collect();

        assert_eq!(actual_slugs, expected_slugs, "case `{label}`");
    }
}

#[test]
fn memory_read_resolves_scope_and_reports_runtime_errors() {
    let (temp, store) = test_store();
    let env = test_env(&temp);
    let ctx = ToolContext {
        cwd: temp.path(),
        env: &env,
        trusted: true,
    };
    store
        .create(NewMemory {
            slug: Some("guide".to_owned()),
            name: "Guide".to_owned(),
            description: "Project guide".to_owned(),
            kind: MemoryKind::Reference,
            scope: MemoryScope::Project,
            body: "Hello\n".to_owned(),
            tags: Vec::new(),
        })
        .unwrap();

    let found =
        parse_result_json(&dispatch(&ctx, "memory_read", json!({ "slug": "guide" })).unwrap());
    let missing = dispatch(&ctx, "memory_read", json!({ "slug": "missing" })).unwrap();

    assert_eq!(found["slug"], "guide");
    assert_eq!(found["body"], "Hello\n");
    assert!(missing.is_error);
    assert!(
        missing
            .content
            .contains("memory not found in project or user scope: missing")
    );
}

#[test]
fn memory_write_creates_updates_with_overwrite_and_search_syncs_lazily() {
    let (temp, store) = test_store();
    let env = test_env(&temp);
    let ctx = ToolContext {
        cwd: temp.path(),
        env: &env,
        trusted: true,
    };

    let created = parse_result_json(
        &dispatch(
            &ctx,
            "memory_write",
            json!({
                "name": "Build Hooks",
                "description": "Run hooks before push",
                "tags": ["ci"],
                "body": "Run nix develop -c run-hooks.\n"
            }),
        )
        .unwrap(),
    );
    let duplicate = dispatch(
        &ctx,
        "memory_write",
        json!({
            "name": "Build Hooks",
            "description": "Duplicate without overwrite"
        }),
    )
    .unwrap();
    let slug_only_duplicate = dispatch(
        &ctx,
        "memory_write",
        json!({
            "slug": "build-hooks",
            "body": "Attempted patch without overwrite.\n"
        }),
    )
    .unwrap();
    let updated = parse_result_json(
        &dispatch(
            &ctx,
            "memory_write",
            json!({
                "slug": "build-hooks",
                "description": "Updated hook summary",
                "overwrite": true
            }),
        )
        .unwrap(),
    );

    assert_eq!(created["slug"], "build-hooks");
    assert!(duplicate.is_error);
    assert!(duplicate.content.contains("already exists"));
    assert!(slug_only_duplicate.is_error);
    assert!(slug_only_duplicate.content.contains("already exists"));
    assert_eq!(
        updated["frontmatter"]["description"],
        "Updated hook summary"
    );
    assert!(!store.paths().cache_db.exists());

    let hits = parse_result_json(
        &dispatch(&ctx, "memory_search", json!({ "query": "Updated hook" })).unwrap(),
    );
    assert!(store.paths().cache_db.exists());
    assert_eq!(hits.as_array().unwrap().len(), 1);
    assert_eq!(hits[0]["slug"], "build-hooks");
}

#[test]
fn memory_delete_resolves_scope_removes_file_and_search_syncs_lazily() {
    let (temp, _store) = test_store();
    let env = test_env(&temp);
    let ctx = ToolContext {
        cwd: temp.path(),
        env: &env,
        trusted: true,
    };
    dispatch(
        &ctx,
        "memory_write",
        json!({
            "slug": "old-policy",
            "name": "Old Policy",
            "description": "Deprecated workflow",
            "scope": "user",
            "body": "Old workflow details.\n"
        }),
    )
    .unwrap();

    let before_delete = parse_result_json(
        &dispatch(&ctx, "memory_search", json!({ "query": "workflow" })).unwrap(),
    );
    let deleted = parse_result_json(
        &dispatch(&ctx, "memory_delete", json!({ "slug": "old-policy" })).unwrap(),
    );
    let hits = parse_result_json(
        &dispatch(&ctx, "memory_search", json!({ "query": "workflow" })).unwrap(),
    );
    let missing = dispatch(&ctx, "memory_delete", json!({ "slug": "old-policy" })).unwrap();

    assert_eq!(before_delete.as_array().unwrap().len(), 1);
    assert_eq!(deleted["deleted"], true);
    assert_eq!(deleted["scope"], "user");
    assert_eq!(deleted["slug"], "old-policy");
    assert_eq!(hits.as_array().unwrap().len(), 0);
    assert!(missing.is_error);
    assert!(missing.content.contains("memory not found"));

    for scope in ["project", "user"] {
        dispatch(
            &ctx,
            "memory_write",
            json!({
                "slug": "shared-note",
                "name": "Shared Note",
                "description": format!("Copy in {scope}"),
                "scope": scope,
                "body": "Body.\n"
            }),
        )
        .unwrap();
    }

    let ambiguous = dispatch(&ctx, "memory_delete", json!({ "slug": "shared-note" })).unwrap();
    let deleted_user = parse_result_json(
        &dispatch(
            &ctx,
            "memory_delete",
            json!({ "slug": "shared-note", "scope": "user" }),
        )
        .unwrap(),
    );
    let remaining = parse_result_json(
        &dispatch(&ctx, "memory_read", json!({ "slug": "shared-note" })).unwrap(),
    );
    let missing_scoped = dispatch(
        &ctx,
        "memory_delete",
        json!({ "slug": "shared-note", "scope": "user" }),
    )
    .unwrap();

    assert!(ambiguous.is_error);
    assert!(
        ambiguous
            .content
            .contains("exists in both project and user scopes")
    );
    assert_eq!(deleted_user["deleted"], true);
    assert_eq!(deleted_user["scope"], "user");
    assert_eq!(deleted_user["slug"], "shared-note");
    assert_eq!(remaining["scope"], "project");
    assert!(missing_scoped.is_error);
    assert!(
        missing_scoped
            .content
            .contains("memory not found in user scope: shared-note")
    );
}

#[test]
fn dispatch_rejects_unknown_tools_and_invalid_arguments() {
    let (temp, _store) = test_store();
    let env = test_env(&temp);
    let ctx = ToolContext {
        cwd: temp.path(),
        env: &env,
        trusted: true,
    };

    assert!(matches!(
        dispatch(&ctx, "memory_unknown", json!({})),
        Err(ToolDispatchError::UnknownTool(_))
    ));

    let invalid_cases = [
        ("read missing slug", "memory_read", json!({})),
        ("write empty args", "memory_write", json!({})),
        (
            "write missing name",
            "memory_write",
            json!({ "slug": "no-name", "description": "Missing name" }),
        ),
        (
            "write missing description",
            "memory_write",
            json!({ "name": "No Description" }),
        ),
        ("delete missing slug", "memory_delete", json!({})),
    ];

    for (label, tool, args) in invalid_cases {
        let result = dispatch(&ctx, tool, args);

        assert!(
            matches!(result, Err(ToolDispatchError::InvalidArguments(_))),
            "expected InvalidArguments for case `{label}`, got {result:?}"
        );
    }
}

#[test]
fn untrusted_workspace_isolates_read_only_tools_to_user_scope() {
    let (temp, store) = test_store();
    let env = test_env(&temp);
    let untrusted = ToolContext {
        cwd: temp.path(),
        env: &env,
        trusted: false,
    };
    seed_untrusted_fixture(&store);

    let listed = parse_result_json(&dispatch(&untrusted, "memory_list", json!({})).unwrap());
    let listed_slugs: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["slug"].as_str().unwrap())
        .collect();
    assert_eq!(listed_slugs, vec!["shared-slug", "user-note"]);
    let list_project = dispatch(&untrusted, "memory_list", json!({ "scope": "project" })).unwrap();
    assert!(list_project.is_error);
    assert!(list_project.content.contains("untrusted"));

    let read_shared = parse_result_json(
        &dispatch(&untrusted, "memory_read", json!({ "slug": "shared-slug" })).unwrap(),
    );
    assert_eq!(read_shared["scope"], "user");
    let read_project_secret = dispatch(
        &untrusted,
        "memory_read",
        json!({ "slug": "project-secret" }),
    )
    .unwrap();
    assert!(read_project_secret.is_error);
    assert!(read_project_secret.content.contains("user scope"));
    let read_explicit_project = dispatch(
        &untrusted,
        "memory_read",
        json!({ "slug": "project-secret", "scope": "project" }),
    )
    .unwrap();
    assert!(read_explicit_project.is_error);
    assert!(read_explicit_project.content.contains("untrusted"));

    let search_hits = parse_result_json(
        &dispatch(&untrusted, "memory_search", json!({ "query": "token" })).unwrap(),
    );
    let hit_slugs: Vec<&str> = search_hits
        .as_array()
        .unwrap()
        .iter()
        .map(|hit| hit["slug"].as_str().unwrap())
        .collect();
    assert_eq!(hit_slugs, vec!["user-note"]);
    assert!(!store.paths().cache_db.exists());
    assert!(store.paths().user_cache_db().exists());
    let search_project = dispatch(
        &untrusted,
        "memory_search",
        json!({ "query": "token", "scope": "project" }),
    )
    .unwrap();
    assert!(search_project.is_error);
    assert!(search_project.content.contains("untrusted"));

    let fresh_temp = TempDir::new().unwrap();
    let fresh_env = test_env(&fresh_temp);
    let fresh_paths = StorePaths::resolve(fresh_temp.path(), &fresh_env).unwrap();
    let fresh_untrusted = ToolContext {
        cwd: fresh_temp.path(),
        env: &fresh_env,
        trusted: false,
    };
    let fresh_list =
        parse_result_json(&dispatch(&fresh_untrusted, "memory_list", json!({})).unwrap());
    let fresh_search = parse_result_json(
        &dispatch(
            &fresh_untrusted,
            "memory_search",
            json!({ "query": "note" }),
        )
        .unwrap(),
    );
    assert_eq!(fresh_list.as_array().unwrap().len(), 0);
    assert_eq!(fresh_search.as_array().unwrap().len(), 0);
    assert!(!fresh_paths.project_dir().unwrap().exists());
    assert!(
        !fresh_temp
            .path()
            .join("data/agent-memory/untrusted")
            .exists()
    );
}

#[test]
fn untrusted_workspace_rejects_all_mutating_tools_and_leaves_stores_untouched() {
    let (temp, store) = test_store();
    let env = test_env(&temp);
    let untrusted = ToolContext {
        cwd: temp.path(),
        env: &env,
        trusted: false,
    };
    seed_untrusted_fixture(&store);

    let cases = [
        (
            "write user scope",
            "memory_write",
            json!({
                "slug": "untrusted-user-write",
                "name": "Untrusted User Write",
                "description": "Blocked in untrusted workspace",
                "scope": "user",
                "body": "Must not be written.\n"
            }),
        ),
        (
            "write default scope",
            "memory_write",
            json!({ "name": "Blocked Default", "description": "Defaults to project scope" }),
        ),
        (
            "write project scope",
            "memory_write",
            json!({
                "name": "Blocked Project",
                "description": "Explicit project scope",
                "scope": "project"
            }),
        ),
        (
            "delete omitted scope",
            "memory_delete",
            json!({ "slug": "shared-slug" }),
        ),
        (
            "delete user scope",
            "memory_delete",
            json!({ "slug": "user-note", "scope": "user" }),
        ),
        (
            "delete project scope",
            "memory_delete",
            json!({ "slug": "project-secret", "scope": "project" }),
        ),
    ];

    for (label, tool, args) in cases {
        let result = dispatch(&untrusted, tool, args).unwrap();
        let content = &result.content;
        assert!(result.is_error, "expected error for `{label}`");
        assert!(
            content.contains("untrusted"),
            "expected untrusted error message for `{label}`, got: {content}"
        );
    }

    assert!(
        !store
            .paths()
            .memory_file(MemoryScope::User, "untrusted-user-write")
            .unwrap()
            .exists()
    );
    for (scope, slug) in [
        (MemoryScope::User, "user-note"),
        (MemoryScope::User, "shared-slug"),
        (MemoryScope::Project, "shared-slug"),
    ] {
        assert!(
            store.paths().memory_file(scope, slug).unwrap().exists(),
            "expected `{scope}/{slug}` to remain untouched"
        );
    }
}

fn parse_result_json(result: &ToolResult) -> Value {
    let content = &result.content;
    assert!(!result.is_error, "unexpected tool error: {content}");
    serde_json::from_str(content).unwrap()
}

fn seed_untrusted_fixture(store: &Store) {
    store
        .create(NewMemory {
            slug: Some("project-secret".to_owned()),
            name: "Project Secret".to_owned(),
            description: "Project only secret".to_owned(),
            kind: MemoryKind::Project,
            scope: MemoryScope::Project,
            body: "Secret project token.\n".to_owned(),
            tags: Vec::new(),
        })
        .unwrap();
    store
        .create(NewMemory {
            slug: Some("user-note".to_owned()),
            name: "User Note".to_owned(),
            description: "Global user preference".to_owned(),
            kind: MemoryKind::User,
            scope: MemoryScope::User,
            body: "Global preference token.\n".to_owned(),
            tags: Vec::new(),
        })
        .unwrap();
    for scope in [MemoryScope::Project, MemoryScope::User] {
        store
            .create(NewMemory {
                slug: Some("shared-slug".to_owned()),
                name: "Shared Slug".to_owned(),
                description: format!("Copy in {scope}"),
                kind: MemoryKind::Reference,
                scope,
                body: format!("Body in {scope}.\n"),
                tags: Vec::new(),
            })
            .unwrap();
    }
}
