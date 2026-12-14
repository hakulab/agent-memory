# CLI Reference

`agent-memory` exposes every memory, verification, indexing, garbage-collection, consolidation, hook, and server operation through subcommands defined in [`cli.rs`][cli-rs].

## Global Flags

Pass global flags before or after the subcommand:

| Flag           | Description                                                               |
| -------------- | ------------------------------------------------------------------------- |
| `--json`       | Emit machine-readable JSON output.                                        |
| `--cwd <PATH>` | Set the target working directory for project resolution and verification. |

## Subcommands

### `resolve`

Resolve and display store paths, project key, and cache path without creating directories.

```bash
agent-memory resolve --json
```

### `status`

Show store health, memory counts by status and kind, `MEMORY.md` budget usage, oversized topic file advisories, index size, and dream state without mutating disk.

```bash
agent-memory status --json
```

### `list`

List memories with optional filters.

| Flag                | Description                                                           |
| ------------------- | --------------------------------------------------------------------- |
| `--scope <SCOPE>`   | Filter by `project` or `user`.                                        |
| `--kind <KIND>`     | Filter by memory kind (see [Storage]).                                |
| `--status <STATUS>` | Filter by memory status (see [Storage]).                              |
| `--include-expired` | Include expired memories when no explicit `--status` filter is given. |
| `--tag <TAG>`       | Require every specified tag (repeatable).                             |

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

Create a new memory or update an existing one. `--name` and `--description` are required when creating a new memory, while `--kind` defaults to `project` and `--scope` defaults to `project`. Updating an existing memory preserves its `stale` status, so use `supersede` when replacing a drifted entry with a fresh `active` memory.

| Flag                       | Description                                                                                                                 |
| -------------------------- | --------------------------------------------------------------------------------------------------------------------------- |
| `--slug <SLUG>`            | Set an explicit slug (derived from `--name` when omitted).                                                                  |
| `--name <NAME>`            | Set the human-readable title.                                                                                               |
| `--description <TEXT>`     | Set a short one-line summary for index and search listings.                                                                 |
| `--kind <KIND>`            | Set the memory kind, defaulting to `project` (see [Storage]).                                                               |
| `--scope <SCOPE>`          | Write to `project` (default) or `user`.                                                                                     |
| `--ttl <TTL>`              | Set a relative expiration duration (`24h`, `7d`, `2w`) to compute `expires_at` (conflicts with `--clear-ttl`).              |
| `--clear-ttl`              | Remove any existing `expires_at` when updating a memory.                                                                    |
| `--tag <TAG>`              | Attach a memory tag (repeatable, replacing existing tags on update).                                                        |
| `--verify-path <PATH>`     | Record a repository-relative file path in `verify.paths` for drift checks (repeatable, replacing existing paths on update). |
| `--verify-symbol <SYMBOL>` | Record a symbol name in `verify.symbols` to check inside verified paths (repeatable, replacing existing symbols on update). |
| `--verified-commit <SHA>`  | Record a Git commit hash in `verify.commit` for commit-drift checks.                                                        |
| `--body <TEXT>`            | Provide an inline Markdown body (conflicts with `--body-file`).                                                             |
| `--body-file <PATH>`       | Read the Markdown body from a file path, or `-` for stdin.                                                                  |

```bash
agent-memory write \
  --name "Build Hooks" \
  --description "Run repository hooks before pushing" \
  --tag ci \
  --verify-path flake.nix \
  --verify-symbol run-hooks \
  --body "Run nix develop -c run-hooks before pushing."
```

### `supersede <OLD_SLUG>`

Mark an existing memory `superseded` and create its linked replacement in the same scope.

| Flag                       | Description                                                          |
| -------------------------- | -------------------------------------------------------------------- |
| `--scope <SCOPE>`          | Supersede in `project` (default) or `user`.                          |
| `--slug <SLUG>`            | Set an explicit replacement slug (derived from `--name` if omitted). |
| `--name <NAME>`            | Set the title for the replacement memory (required).                 |
| `--description <TEXT>`     | Set the one-line summary for the replacement memory (required).      |
| `--kind <KIND>`            | Set the memory kind, defaulting to `project` (see [Storage]).        |
| `--ttl <TTL>`              | Set a relative expiration duration to compute `expires_at`.          |
| `--tag <TAG>`              | Attach a memory tag (repeatable).                                    |
| `--verify-path <PATH>`     | Record a repository-relative path in `verify.paths` (repeatable).    |
| `--verify-symbol <SYMBOL>` | Record a symbol in `verify.symbols` (repeatable).                    |
| `--verified-commit <SHA>`  | Record a Git commit hash in `verify.commit`.                         |
| `--body <TEXT>`            | Provide an inline Markdown body (conflicts with `--body-file`).      |
| `--body-file <PATH>`       | Read the Markdown body from a file path, or `-` for stdin.           |

```bash
agent-memory supersede build-hooks \
  --name "Build Hooks V2" \
  --description "Updated pre-push hook workflow" \
  --body "Run nix develop -c run-hooks and cargo test."
```

### `delete <SLUG>`

Delete a memory entry by slug.

| Flag              | Description                                |
| ----------------- | ------------------------------------------ |
| `--scope <SCOPE>` | Delete from `project` (default) or `user`. |

```bash
agent-memory delete build-hooks-v2
```

### `search <QUERY>`

Search memories using the SQLite FTS5 index with BM25 ranking.

| Flag                   | Description                                       |
| ---------------------- | ------------------------------------------------- |
| `--scope <SCOPE>`      | Limit results to one or more scopes (repeatable). |
| `--kind <KIND>`        | Limit results to one or more kinds (repeatable).  |
| `--tag <TAG>`          | Require every specified tag (repeatable).         |
| `--include-stale`      | Include `stale` memories in search hits.          |
| `--include-superseded` | Include `superseded` memories in search hits.     |
| `--include-expired`    | Include `expired` memories in search hits.        |
| `--limit <N>`          | Return at most `<N>` hits.                        |

```bash
agent-memory search "run-hooks" --limit 10
```

### `verify`

Check tracked `verify.paths`, `verify.symbols`, and `verify.commit` targets against the repository and mark drifted entries `stale`.

| Flag               | Description                                         |
| ------------------ | --------------------------------------------------- |
| `--scope <SCOPE>`  | Limit verification to `project` or `user`.          |
| `--slug <SLUG>`    | Verify only the named memory.                       |
| `--dry-run`        | Report drift without mutating files on disk.        |
| `--refresh-commit` | Update `verify.commit` to `HEAD` on clean memories. |

```bash
agent-memory verify --refresh-commit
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

### `gc`

Mark expired memories and optionally prune inactive entries.

| Flag                 | Description                                                                       |
| -------------------- | --------------------------------------------------------------------------------- |
| `--scope <SCOPE>`    | Limit garbage collection to `project` or `user`.                                  |
| `--prune`            | Delete `expired` and `superseded` memories.                                       |
| `--older-than <TTL>` | Prune inactive memories older than `<TTL>`.                                       |
| `--include-stale`    | Also delete `stale` memories when pruning (requires `--prune` or `--older-than`). |
| `--dry-run`          | Report planned actions without mutating disk.                                     |

```bash
agent-memory gc --prune --older-than 30d --include-stale
```

### `dream`

Run zero-token consolidation preflight or record a completed consolidation run. Exactly one of `--preflight` or `--complete` is required.

| Flag              | Description                                                                                                                   |
| ----------------- | ----------------------------------------------------------------------------------------------------------------------------- |
| `--preflight`     | Run backup, verification, expiry checks, and store health checks, then emit preflight telemetry and a `memory-dream` pointer. |
| `--complete`      | Record consolidation completion and advance dream state (conflicts with `--dry-run` and `--scope`).                           |
| `--dry-run`       | Skip locking, backups, and on-disk mutations during preflight.                                                                |
| `--scope <SCOPE>` | Limit preflight verification and GC checks to one scope.                                                                      |

```bash
agent-memory dream --preflight --dry-run
agent-memory dream --complete
```

### `hook <HARNESS>`

Handle a coding-agent lifecycle hook and evaluate auto-dream gates. `<HARNESS>` is one of `ox`, `claude`, `codex`, `omp`, or `generic`.

| Flag              | Description                                                                                             |
| ----------------- | ------------------------------------------------------------------------------------------------------- |
| `--event <EVENT>` | Set the lifecycle event to `session-start`, `session-end`, or `stop` (read from stdin JSON if omitted). |

```bash
agent-memory hook claude --event session-end
```

### `serve`

Run a stdio JSON-RPC server. Exactly one of `--mcp` or `--ox-plugin` is required.

| Flag          | Description                                             |
| ------------- | ------------------------------------------------------- |
| `--mcp`       | Serve the Model Context Protocol (MCP) over stdio.      |
| `--ox-plugin` | Serve the `ox-protocol` v1 plugin interface over stdio. |

```bash
agent-memory serve --mcp
agent-memory serve --ox-plugin
```

[cli-rs]: ../../crates/agent-memory/src/cli.rs
[Storage]: storage.md
