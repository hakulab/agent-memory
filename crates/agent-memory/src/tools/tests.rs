//! Unit tests for memory tool specifications and dispatcher behavior.

use std::fs;

use serde_json::{Value, json};

use super::{ToolContext, ToolDispatchError, ToolResult, dispatch, tool_specs};
use crate::model::{MemoryKind, MemoryScope, MemoryStatus, NewMemory};
use crate::test_support::{test_env, test_store};

fn parse_result_json(result: &ToolResult) -> Value {
    let content = &result.content;
    assert!(!result.is_error, "unexpected tool error: {content}");
    serde_json::from_str(content).unwrap()
}

#[test]
fn tool_specs_registers_all_seven_tools_in_order() {
    let specs = tool_specs();
    let names: Vec<&str> = specs.iter().map(|spec| spec.name).collect();

    assert_eq!(
        names,
        vec![
            "memory_list",
            "memory_read",
            "memory_write",
            "memory_supersede",
            "memory_search",
            "memory_verify",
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
fn memory_list_filters_by_scope_kind_status_and_limit() {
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
            description: "Active semantic".to_owned(),
            kind: MemoryKind::Semantic,
            scope: MemoryScope::Project,
            body: "Body\n".to_owned(),
            ttl: None,
            tags: Vec::new(),
            sources: Vec::new(),
            verify_paths: Vec::new(),
            verify_symbols: Vec::new(),
            verified_commit: None,
        })
        .unwrap();
    store
        .create(NewMemory {
            slug: Some("beta".to_owned()),
            name: "Beta".to_owned(),
            description: "Will be stale".to_owned(),
            kind: MemoryKind::Feedback,
            scope: MemoryScope::User,
            body: "Body\n".to_owned(),
            ttl: None,
            tags: Vec::new(),
            sources: Vec::new(),
            verify_paths: Vec::new(),
            verify_symbols: Vec::new(),
            verified_commit: None,
        })
        .unwrap();
    store
        .invalidate(MemoryScope::User, "beta", MemoryStatus::Stale)
        .unwrap();

    let active_only = parse_result_json(&dispatch(&ctx, "memory_list", Value::Null).unwrap());
    let project_only =
        parse_result_json(&dispatch(&ctx, "memory_list", json!({ "scope": "project" })).unwrap());
    let user_stale = parse_result_json(
        &dispatch(
            &ctx,
            "memory_list",
            json!({ "scope": "user", "kind": "feedback", "include_stale": true }),
        )
        .unwrap(),
    );
    let wrong_kind =
        parse_result_json(&dispatch(&ctx, "memory_list", json!({ "kind": "reference" })).unwrap());
    let with_stale = parse_result_json(
        &dispatch(
            &ctx,
            "memory_list",
            json!({ "scope": "all", "include_stale": true, "limit": 1 }),
        )
        .unwrap(),
    );
    let stale_only =
        parse_result_json(&dispatch(&ctx, "memory_list", json!({ "status": "stale" })).unwrap());

    assert_eq!(active_only.as_array().unwrap().len(), 1);
    assert_eq!(active_only[0]["slug"], "alpha");
    assert_eq!(project_only.as_array().unwrap().len(), 1);
    assert_eq!(project_only[0]["slug"], "alpha");
    assert_eq!(user_stale.as_array().unwrap().len(), 1);
    assert_eq!(user_stale[0]["slug"], "beta");
    assert_eq!(wrong_kind, json!([]));
    assert_eq!(with_stale.as_array().unwrap().len(), 1);
    assert_eq!(stale_only.as_array().unwrap().len(), 1);
    assert_eq!(stale_only[0]["slug"], "beta");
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
            ttl: None,
            tags: Vec::new(),
            sources: Vec::new(),
            verify_paths: Vec::new(),
            verify_symbols: Vec::new(),
            verified_commit: None,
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
fn memory_supersede_and_memory_search_update_lifecycle_and_index() {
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
            "body": "Old workflow details.\n"
        }),
    )
    .unwrap();

    let superseded = parse_result_json(
        &dispatch(
            &ctx,
            "memory_supersede",
            json!({
                "old_slug": "old-policy",
                "name": "New Policy",
                "description": "Current workflow",
                "body": "Current workflow details.\n"
            }),
        )
        .unwrap(),
    );
    let active_hits = parse_result_json(
        &dispatch(&ctx, "memory_search", json!({ "query": "workflow" })).unwrap(),
    );
    let all_hits = parse_result_json(
        &dispatch(
            &ctx,
            "memory_search",
            json!({ "query": "workflow", "include_superseded": true }),
        )
        .unwrap(),
    );

    assert_eq!(
        superseded["superseded"]["frontmatter"]["status"],
        "superseded"
    );
    assert_eq!(superseded["replacement"]["slug"], "new-policy");
    assert_eq!(active_hits.as_array().unwrap().len(), 1);
    assert_eq!(active_hits[0]["slug"], "new-policy");
    assert_eq!(all_hits.as_array().unwrap().len(), 2);
}

#[test]
fn memory_verify_delegates_to_verify_store_and_marks_drifted_stale() {
    let (temp, store) = test_store();
    let env = test_env(&temp);
    let repo = temp.path().join("repo");
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(repo.join("src/lib.rs"), "pub fn active_fn() {}\n").unwrap();
    let ctx = ToolContext {
        cwd: &repo,
        env: &env,
    };
    dispatch(
        &ctx,
        "memory_write",
        json!({
            "slug": "code-fact",
            "name": "Code Fact",
            "description": "Checks active_fn",
            "verify_paths": ["src/lib.rs"],
            "verify_symbols": ["active_fn"]
        }),
    )
    .unwrap();

    let clean = parse_result_json(
        &dispatch(&ctx, "memory_verify", json!({ "slug": "code-fact" })).unwrap(),
    );
    fs::write(repo.join("src/lib.rs"), "pub fn renamed_fn() {}\n").unwrap();
    let drifted = parse_result_json(
        &dispatch(
            &ctx,
            "memory_verify",
            json!({ "slug": "code-fact", "mark_stale": true }),
        )
        .unwrap(),
    );

    assert_eq!(clean["clean"], 1);
    assert_eq!(drifted["drifted"], 1);
    assert_eq!(drifted["applied"], true);
    let after = store.get(MemoryScope::Project, "code-fact").unwrap();
    assert_eq!(after.frontmatter.status, MemoryStatus::Stale);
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

    let unknown = dispatch(&ctx, "memory_unknown", json!({}));
    let bad_read = dispatch(&ctx, "memory_read", json!({}));
    let bad_write = dispatch(&ctx, "memory_write", json!({}));
    let conflict_ttl = dispatch(
        &ctx,
        "memory_write",
        json!({ "name": "Conflict", "description": "Bad", "ttl": "7d", "clear_ttl": true }),
    );

    assert!(matches!(unknown, Err(ToolDispatchError::UnknownTool(_))));
    assert!(matches!(
        bad_read,
        Err(ToolDispatchError::InvalidArguments(_))
    ));
    assert!(matches!(
        bad_write,
        Err(ToolDispatchError::InvalidArguments(_))
    ));
    assert!(matches!(
        conflict_ttl,
        Err(ToolDispatchError::InvalidArguments(_))
    ));
}
