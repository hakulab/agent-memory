//! Unit tests for memory tool specifications and dispatcher behavior.

use serde_json::{Value, json};

use super::{ToolContext, ToolDispatchError, ToolResult, dispatch, tool_specs};
use crate::model::{MemoryKind, MemoryScope, NewMemory};
use crate::test_support::{test_env, test_store};

#[test]
fn tool_specs_registers_all_six_tools_in_order() {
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
            "memory_index",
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
fn memory_write_creates_updates_with_overwrite_and_syncs_index() {
    let (temp, _store) = test_store();
    let env = test_env(&temp);
    let ctx = ToolContext {
        cwd: temp.path(),
        env: &env,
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

    let hits = parse_result_json(
        &dispatch(&ctx, "memory_search", json!({ "query": "Updated hook" })).unwrap(),
    );
    assert_eq!(hits.as_array().unwrap().len(), 1);
    assert_eq!(hits[0]["slug"], "build-hooks");
}

#[test]
fn memory_delete_resolves_scope_removes_file_and_syncs_index() {
    let (temp, _store) = test_store();
    let env = test_env(&temp);
    let ctx = ToolContext {
        cwd: temp.path(),
        env: &env,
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

    let deleted = parse_result_json(
        &dispatch(&ctx, "memory_delete", json!({ "slug": "old-policy" })).unwrap(),
    );
    let hits = parse_result_json(
        &dispatch(&ctx, "memory_search", json!({ "query": "workflow" })).unwrap(),
    );
    let missing = dispatch(&ctx, "memory_delete", json!({ "slug": "old-policy" })).unwrap();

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
fn memory_index_supports_read_sync_and_rebuild() {
    let (temp, _store) = test_store();
    let env = test_env(&temp);
    let ctx = ToolContext {
        cwd: temp.path(),
        env: &env,
    };
    dispatch(
        &ctx,
        "memory_write",
        json!({
            "name": "Index Note",
            "description": "Appears in MEMORY.md"
        }),
    )
    .unwrap();

    let read = parse_result_json(&dispatch(&ctx, "memory_index", Value::Null).unwrap());
    let synced = parse_result_json(
        &dispatch(
            &ctx,
            "memory_index",
            json!({ "action": "sync", "scope": "all" }),
        )
        .unwrap(),
    );
    let rebuilt = parse_result_json(
        &dispatch(
            &ctx,
            "memory_index",
            json!({ "action": "rebuild", "scope": "project" }),
        )
        .unwrap(),
    );

    assert_eq!(read["action"], "read");
    assert_eq!(read["scopes"][0]["exists"], true);
    assert!(
        read["scopes"][0]["content"]
            .as_str()
            .unwrap()
            .contains("index-note.md")
    );
    assert_eq!(synced["action"], "sync");
    assert_eq!(synced["memory_md_paths"].as_array().unwrap().len(), 2);
    assert_eq!(rebuilt["action"], "rebuild");
    assert_eq!(rebuilt["sync"]["added"], 1);
}

#[test]
fn dispatch_rejects_unknown_tools_and_invalid_arguments() {
    let (temp, _store) = test_store();
    let env = test_env(&temp);
    let ctx = ToolContext {
        cwd: temp.path(),
        env: &env,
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

fn parse_result_json(result: &ToolResult) -> Value {
    let content = &result.content;
    assert!(!result.is_error, "unexpected tool error: {content}");
    serde_json::from_str(content).unwrap()
}
