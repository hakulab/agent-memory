# CLI Reference

`agent-memory` exposes every memory, indexing, consolidation, hook, and server operation through subcommands defined in [`cli.rs`][cli-rs].

## Global Flags

Pass global flags before or after the subcommand:

| Flag           | Description                                              |
| -------------- | -------------------------------------------------------- |
| `--json`       | Emit machine-readable JSON output.                       |
| `--cwd <PATH>` | Set the target working directory for project resolution. |

## Subcommands

### `resolve`

Resolve and display store paths, project key, and cache path without creating directories.

```bash
agent-memory resolve --json
```

### `status`

Show store health, memory counts by kind, `MEMORY.md` size advisories, oversized topic file advisories, index size, and dream state without mutating disk.

```bash
agent-memory status --json
```

### `list`

List memories with optional filters.

| Flag              | Description                               |
| ----------------- | ----------------------------------------- |
| `--scope <SCOPE>` | Filter by `project` or `user`.            |
| `--kind <KIND>`   | Filter by memory kind (see [Storage]).    |
| `--tag <TAG>`     | Require every specified tag (repeatable). |

```bash
agent-memory list --scope project --tag ci
```

### `read <SLUG>`

Read a single memory by slug.

| Flag              | Description                                                        |
| ----------------- | ------------------------------------------------------------------ |
| `--scope <SCOPE>` | Read from `project` or `user` (auto-detected if unique).           |
| `--raw`           | Emit raw Markdown with YAML frontmatter (conflicts with `--json`). |

```bash
agent-memory read build-hooks --raw
```

### `write`

Create a new memory or update an existing one in place. Either `--slug` or `--name` is required. `--name` and `--description` are required when creating a new memory, while `--kind` defaults to `project` on creation and `--scope` defaults to `project`.

| Flag                   | Description                                                                                         |
| ---------------------- | --------------------------------------------------------------------------------------------------- |
| `--slug <SLUG>`        | Set an explicit slug (derived from `--name` when omitted).                                          |
| `--name <NAME>`        | Set the human-readable title.                                                                       |
| `--description <TEXT>` | Set a short one-line summary for index and search listings.                                         |
| `--kind <KIND>`        | Set the memory kind, defaulting to `project` (see [Storage]).                                       |
| `--scope <SCOPE>`      | Write to `project` (default) or `user`.                                                             |
| `--tag <TAG>`          | Attach a memory tag (repeatable, replacing existing tags on update).                                |
| `--body <TEXT>`        | Provide an inline Markdown body, including values starting with `-` (conflicts with `--body-file`). |
| `--body-file <PATH>`   | Read the Markdown body from a file path, or `-` for stdin.                                          |

```bash
agent-memory write \
  --name "Build Hooks" \
  --description "Run repository hooks before pushing" \
  --tag ci \
  --body "Run nix develop -c run-hooks before pushing."
```

### `delete <SLUG>`

Delete a memory entry by slug.

| Flag              | Description                                |
| ----------------- | ------------------------------------------ |
| `--scope <SCOPE>` | Delete from `project` (default) or `user`. |

```bash
agent-memory delete build-hooks
```

### `search <QUERY>`

Search memories using the SQLite FTS5 index with BM25 ranking.

| Flag              | Description                                       |
| ----------------- | ------------------------------------------------- |
| `--scope <SCOPE>` | Limit results to one or more scopes (repeatable). |
| `--kind <KIND>`   | Limit results to one or more kinds (repeatable).  |
| `--tag <TAG>`     | Require every specified tag (repeatable).         |
| `--limit <N>`     | Return at most `<N>` hits.                        |

```bash
agent-memory search "run-hooks" --limit 10
```

### `index`

Synchronize or rebuild the SQLite FTS5 search index and optionally regenerate `MEMORY.md`.

| Flag          | Description                                            |
| ------------- | ------------------------------------------------------ |
| `--rebuild`   | Drop and rebuild the SQLite search index from scratch. |
| `--memory-md` | Regenerate `MEMORY.md` index files for both scopes.    |

```bash
agent-memory index --rebuild --memory-md
```

### `dream`

Run zero-token consolidation preflight or record a completed consolidation run. Exactly one of `--preflight` or `--complete` is required.

| Flag              | Description                                                                                         |
| ----------------- | --------------------------------------------------------------------------------------------------- |
| `--preflight`     | Run backup and store health checks, then emit preflight telemetry and a `memory-dream` pointer.     |
| `--complete`      | Record consolidation completion and advance dream state (conflicts with `--dry-run` and `--scope`). |
| `--dry-run`       | Skip locking, backups, and on-disk mutations during preflight.                                      |
| `--scope <SCOPE>` | Limit preflight backup to one scope.                                                                |

```bash
agent-memory dream --preflight --dry-run
agent-memory dream --complete
```

### `hook <HARNESS>`

Handle a coding-agent lifecycle hook, injecting `MEMORY.md` indexes on `session-start` and evaluating auto-dream gates. `<HARNESS>` is one of `claude`, `codex`, `agy`, `omp`, `ox`, or `generic` (see [Lifecycle Hooks][lifecycle-hooks]).

| Flag              | Description                                                                                             |
| ----------------- | ------------------------------------------------------------------------------------------------------- |
| `--event <EVENT>` | Set the lifecycle event to `session-start`, `session-end`, or `stop` (read from stdin JSON if omitted). |

```bash
agent-memory hook claude --event session-end
```

### `serve`

Run a stdio JSON-RPC server. Exactly one of `--mcp` or `--ox-plugin` is required (see [MCP Server][mcp-server] and [Oxide Code Plugin][oxide-code-plugin]).

| Flag          | Description                                             |
| ------------- | ------------------------------------------------------- |
| `--mcp`       | Serve the Model Context Protocol (MCP) over stdio.      |
| `--ox-plugin` | Serve the `ox-protocol` v1 plugin interface over stdio. |

```bash
agent-memory serve --mcp
agent-memory serve --ox-plugin
```

[cli-rs]: ../../crates/agent-memory/src/cli.rs
[lifecycle-hooks]: integrations.md#lifecycle-hooks
[mcp-server]: integrations.md#mcp-server
[oxide-code-plugin]: integrations.md#oxide-code-plugin
[Storage]: storage.md
