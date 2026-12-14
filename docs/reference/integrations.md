# Integrations Reference

`agent-memory` connects to coding agents through a stdio MCP server, a native `oxide-code` (`ox-protocol` v1) plugin, CLI lifecycle hooks, and read-only transcript scanners.

## Shared Memory Tools

Both `agent-memory serve --mcp` and `agent-memory serve --ox-plugin` expose the same seven tools over newline-delimited JSON-RPC on stdio (implemented in [`tools.rs`](../../crates/agent-memory/src/tools.rs)):

| Tool               | Purpose                                                                       |
| ------------------ | ----------------------------------------------------------------------------- |
| `memory_list`      | List memories filtered by scope, kind, status, and expiration.                |
| `memory_read`      | Read a memory entry by slug and optional scope.                               |
| `memory_write`     | Create or update a memory with tags, sources, TTL, and verify targets.        |
| `memory_supersede` | Mark an existing memory superseded and write its linked replacement.          |
| `memory_search`    | Run full-text FTS5 search with BM25 ranking and scope, kind, and tag filters. |
| `memory_verify`    | Verify tracked paths, symbols, and commits against the working tree.          |
| `memory_index`     | Read, sync, or rebuild the search index and `MEMORY.md`.                      |

## MCP Server

Start the Model Context Protocol server with `agent-memory serve --mcp` (supports protocol versions `2025-03-26` and `2024-11-05`):

```json
{
  "mcpServers": {
    "agent-memory": {
      "command": "agent-memory",
      "args": ["serve", "--mcp"]
    }
  }
}
```

Pass `--cwd <PATH>` in `args` when the client does not spawn the server in the target workspace directory.

## `oxide-code` Plugin (`ox-plugin-memory`)

`oxide-code` auto-enables `ox-plugin-memory` under `name = "memory"` when the binary is on `PATH`. To customize plugin settings or configure the binary explicitly, add a `[[plugins]]` entry in `oxide-code` configuration:

```toml
[[plugins]]
name = "memory"
command = ["ox-plugin-memory"]

[plugins.config]
auto_dream_sessions = 5
auto_dream_hours = 24
```

You can omit `command` when `ox-plugin-memory` is on `PATH` and you only want to override `[plugins.config]`. When installing only the `agent-memory` binary, set `command = ["agent-memory", "serve", "--ox-plugin"]`.

### Plugin Capabilities

- **Prompt sections (`prompt/sections`)**: injects bounded project and user `MEMORY.md` indexes into the system prompt. Untrusted workspaces receive user-scope memories only.

- **Lifecycle hooks (`hook/invoke`)**: subscribes to `SessionStart` and `SessionEnd` (with `on_error = "allow"`), increments `sessions_since_last`, reports stale or expired counts, and emits `host/emit_hint` nudges when auto-dream gates pass.

- **Slash commands (`command/invoke`)**:

  - `/memory [status | list | search <query> | verify]` (defaults to `status`): inspect counts and dream state, list active memories, search via FTS5, or verify tracked targets.
  - `/dream [status | run]` (defaults to `status`): check auto-dream gate readiness and lock state, or run zero-token preflight and return the consolidation prompt.

### `[plugins.config]` Keys

Supported keys in `initialize` `params.config` (defined in [`ox_plugin.rs`](../../crates/agent-memory/src/ox_plugin.rs)):

| Key                   | Type    | Behavior                                                                                       |
| --------------------- | ------- | ---------------------------------------------------------------------------------------------- |
| `auto_dream_sessions` | integer | Overrides `dream.min_sessions` for gate evaluation.                                            |
| `auto_dream_hours`    | integer | Overrides `dream.min_interval_hours` for gate evaluation.                                      |
| `dream_profile`       | string  | Accepted by `initialize` for host-side dream routing. Mutually exclusive with `dream_model`.   |
| `dream_model`         | string  | Accepted by `initialize` for host-side dream routing. Mutually exclusive with `dream_profile`. |
| `dream_max_tokens`    | integer | Accepted by `initialize` for host-side dream token limits.                                     |

## Lifecycle Hooks (`agent-memory hook`)

Harnesses that support shell hooks can invoke `agent-memory hook <harness> [--event <event>]` directly:

- **Supported harnesses**: `claude`, `codex`, `omp`, `ox`, `generic`.
- **Supported events**: `session-start`, `session-end`, `stop` (when `--event` is omitted, the event name is read from stdin JSON).
- **Three-gate auto-dream evaluation**: `time_ready` (`hours_since_last >= min_interval_hours`), `sessions_ready` (`sessions_since_last >= min_sessions`), and `lock_free` (`consolidate.lock` is not held). When all three pass, the hook emits a consolidation nudge.

## Read-Only Transcript Scanners

During `agent-memory dream --preflight`, the scanner in [`transcripts.rs`](../../crates/agent-memory/src/transcripts.rs) reads recent session summaries in read-only mode (capped at `dream.max_transcripts`, default `20`) from:

| Harness      | Source Path                                                    |
| ------------ | -------------------------------------------------------------- |
| `oxide-code` | `$OX_SESSION_DB` (defaults to `$XDG_DATA_HOME/ox/sessions.db`) |
| Claude Code  | `$HOME/.claude/projects/`                                      |
| Codex        | `$HOME/.codex/sessions/`                                       |
| OMP          | `$HOME/.omp/agent/sessions/`                                   |
