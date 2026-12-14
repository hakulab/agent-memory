# Integrations Reference

`agent-memory` connects to coding agents through a stdio MCP server, a native `oxide-code` (`ox-protocol` v1) plugin, CLI lifecycle hooks, and bundled skills.

## Memory Tools

Both `agent-memory serve --mcp` and `agent-memory serve --ox-plugin` expose the same seven tools over newline-delimited JSON-RPC on stdio (implemented in [`tools.rs`][tools-rs]):

| Tool               | Purpose                                                                       |
| ------------------ | ----------------------------------------------------------------------------- |
| `memory_list`      | List memories filtered by scope, kind, status, and expiration.                |
| `memory_read`      | Read a memory entry by slug and optional scope.                               |
| `memory_write`     | Create or update a memory with tags, TTL, and verify targets.                 |
| `memory_supersede` | Mark an existing memory superseded and write its linked replacement.          |
| `memory_search`    | Run full-text FTS5 search with BM25 ranking and scope, kind, and tag filters. |
| `memory_verify`    | Verify tracked paths, symbols, and commits against the working tree.          |
| `memory_index`     | Read, sync, or rebuild the search index and `MEMORY.md`.                      |

## MCP Server

Start the Model Context Protocol server with `agent-memory serve --mcp` over stdio:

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

## `oxide-code` Plugin

`oxide-code` auto-enables `ox-plugin-memory` under `name = "memory"` when the binary is on `PATH`. To customize plugin settings or configure the binary explicitly, add a `[[plugins]]` entry in `oxide-code` configuration:

```toml
[[plugins]]
name = "memory"
command = ["ox-plugin-memory"]

[plugins.config]
auto_dream_sessions = 10
auto_dream_hours = 48
```

You can omit `command` when `ox-plugin-memory` is on `PATH` and you only want to override `[plugins.config]`. When installing only the `agent-memory` binary, set `command = ["agent-memory", "serve", "--ox-plugin"]`.

### Capabilities

- **Prompt sections (`prompt/sections`)**: injects bounded project and user `MEMORY.md` indexes into the system prompt. Untrusted workspaces receive user-scope memories only.

- **Lifecycle hooks (`hook/invoke`)**: subscribes to `SessionStart` and `SessionEnd` (with `on_error = "allow"`), increments `sessions_since_last`, reports stale or expired counts, and emits `host/emit_hint` nudges when auto-dream gates pass.

- **Slash commands (`command/invoke`)**:

  - `/memory [status | list | search <query> | verify]` (defaults to `status`): inspect counts, oversized topic advisories, and dream state, list active memories, search via FTS5, or verify tracked targets.
  - `/dream [status | run]` (defaults to `status`): check auto-dream gate readiness and lock state, or run zero-token preflight and return the preflight telemetry report.

### `[plugins.config]`

Supported keys in `initialize` `params.config` (defined in [`ox_plugin/protocol.rs`][ox-plugin-protocol-rs]):

| Key                   | Type      | Description                                                                    |
| --------------------- | --------- | ------------------------------------------------------------------------------ |
| `auto_dream_sessions` | `integer` | Overrides `dream.min_sessions` for gate evaluation (see [Configuration])       |
| `auto_dream_hours`    | `integer` | Overrides `dream.min_interval_hours` for gate evaluation (see [Configuration]) |

## Lifecycle Hooks

Harnesses that support shell hooks can invoke `agent-memory hook <harness> [--event <event>]` directly (see [CLI] for supported harnesses and events). When all three auto-dream gates pass (`time_ready`, `sessions_ready`, and `lock_free`, evaluated against the configured `[dream]` thresholds in [Configuration]), the hook emits a consolidation nudge.

## Bundled Skills

`agent-memory` ships two self-contained, harness-agnostic skills packaged at `$out/share/agent-memory/skills/` in `packages.<system>.skills` and the full Nix package, and under `skills/` in release archives:

| Skill            | Path                             | Purpose                                                                                                                                                             |
| ---------------- | -------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `memory-dream`   | `skills/memory-dream/SKILL.md`   | Runs three-layer Auto-Dream consolidation: `dream --preflight`, model-driven read-only transcript inspection, shrink-or-hold consolidation, and `dream --complete`. |
| `memory-migrate` | `skills/memory-migrate/SKILL.md` | Incrementally migrates durable memories from Claude Code, Codex, OpenCode, Pi / OMP, and DeepSeek Harness (DSH) stores.                                             |

[CLI]: cli.md
[Configuration]: configuration.md
[ox-plugin-protocol-rs]: ../../crates/agent-memory/src/ox_plugin/protocol.rs
[tools-rs]: ../../crates/agent-memory/src/tools.rs
