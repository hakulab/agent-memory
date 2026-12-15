# Integrations Reference

`agent-memory` connects to coding agents through a stdio MCP server, a native `oxide-code` (`ox-protocol` v1) plugin, CLI lifecycle hooks, and bundled skills.

## Memory Tools

Both `agent-memory serve --mcp` and `agent-memory serve --ox-plugin` expose the same five tools over newline-delimited JSON-RPC on stdio (implemented in [`tools.rs`][tools-rs]):

| Tool            | Read-only | Purpose                                                                                                               |
| --------------- | --------- | --------------------------------------------------------------------------------------------------------------------- |
| `memory_list`   | Yes       | List memories filtered by scope and kind.                                                                             |
| `memory_read`   | Yes       | Read a memory entry by slug and optional scope.                                                                       |
| `memory_write`  | No        | Create or update a memory in place with optional tags.                                                                |
| `memory_delete` | No        | Delete a memory by slug, auto-detecting scope if unique.                                                              |
| `memory_search` | Yes       | Incrementally sync the SQLite FTS5 index and run full-text search with BM25 ranking and scope, kind, and tag filters. |

Read-only tools expose `annotations.readOnlyHint = true` in MCP `tools/list` and `read_only = true` in the `ox-protocol` plugin manifest.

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

You can omit `command` when `ox-plugin-memory` is on `PATH` and you only want to override `[plugins.config]`. When installing only the `agent-memory` binary, set `command` in `[[plugins]]`:

```toml
command = ["agent-memory", "serve", "--ox-plugin"]
```

### Capabilities

- **Prompt sections (`prompt/sections`)**: injects project and user `MEMORY.md` indexes into the system prompt.

- **Lifecycle hooks (`hook/invoke`)**: subscribes to `SessionStart` and `SessionEnd` (with `on_error = "allow"`), increments `sessions_since_last`, and emits `host/emit_hint` nudges when auto-dream gates pass.

- **Slash commands (`command/invoke`)**:

  - `/memory [status | list | search <query>]` (defaults to `status`): inspect counts, size advisories, and dream state, list memories, or search via FTS5.
  - `/dream [status | run]` (defaults to `status`): check auto-dream gate readiness and lock state, or run zero-token preflight and return the preflight telemetry report.

### Untrusted Workspaces

When `oxide-code` passes `trusted: false`, the plugin isolates the session from project-scoped state across every request surface:

- **`prompt/sections`**: injects only `user`-scope memories.
- **`tool/call`**: restricts `memory_list`, `memory_read`, `memory_delete`, and `memory_search` to `user` scope, rejects explicit `project`-scope requests and `memory_write` calls without `scope: "user"`, and isolates search indexing to a user-only cache.
- **`command/invoke`**: restricts `/memory status`, `/memory list`, and `/memory search` to `user` scope while loading only user-global configuration, and disables `/dream` commands.
- **`hook/invoke`**: short-circuits without reading or updating project configuration or `dream-state.json`, and emits no hints.

### `[plugins.config]`

Supported keys in `initialize` `params.config` (defined in [`ox_plugin/protocol.rs`][ox-plugin-protocol-rs]):

| Key                   | Type      | Description                                                                     |
| --------------------- | --------- | ------------------------------------------------------------------------------- |
| `auto_dream_sessions` | `integer` | Overrides `dream.min_sessions` for gate evaluation (see [Configuration]).       |
| `auto_dream_hours`    | `integer` | Overrides `dream.min_interval_hours` for gate evaluation (see [Configuration]). |

## Lifecycle Hooks

Harnesses that support shell hooks can invoke `hook` directly (implemented in [`hooks.rs`][hooks-rs], with supported harnesses and events listed in [CLI]):

```bash
agent-memory hook <harness> [--event <event>]
```

- **Stdin contract**: when `--event` is omitted, `hook` reads a JSON object from stdin containing a string `hook_event_name` or `event` field (normalized case-insensitively with `-` converted to `_`, accepting `SessionStart`, `SessionEnd`, or `Stop`). Passing `--event` skips reading stdin.
- **State and gates**: `session_end` increments `sessions_since_last` in `dream-state.json`. Every event evaluates the three auto-dream gates (`time_ready`, `sessions_ready`, and `lock_free`) against the configured `[dream]` thresholds in [Configuration].
- **Stdout contract**: when any gate does not pass, stdout is empty (unless global `--json` is passed, which always emits the structured `HookOutcome`). When all three gates pass, stdout depends on `<harness>`:

| Harness        | Stdout on Trigger          | Notes                                                                                                    |
| -------------- | -------------------------- | -------------------------------------------------------------------------------------------------------- |
| `ox`, `claude` | `{"systemMessage": "..."}` | JSON envelope for native hook ingestion                                                                  |
| `codex`, `omp` | Plain-text nudge           | Direct stdout message when all gates pass                                                                |
| `generic`      | Plain-text nudge           | Fallback adapter for custom shell wrappers, scheduled jobs, or harnesses without a dedicated integration |

## Bundled Skills

`agent-memory` ships two self-contained, harness-agnostic skills packaged at `$out/share/agent-memory/skills/` in `packages.${system}.skills` and `packages.${system}.default`, and under `skills/` in GitHub release archives:

| Skill            | Path                             | Purpose                                                                                                                                                             |
| ---------------- | -------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `memory-dream`   | `skills/memory-dream/SKILL.md`   | Runs three-layer Auto-Dream consolidation: `dream --preflight`, model-driven read-only transcript inspection, shrink-or-hold consolidation, and `dream --complete`. |
| `memory-migrate` | `skills/memory-migrate/SKILL.md` | Incrementally migrates durable memories from Claude Code, Codex, OpenCode, Pi / OMP, and DeepSeek Harness (DSH) stores.                                             |

Each skill directory (`skills/memory-dream/` and `skills/memory-migrate/`) is self-contained (all links stay inside the directory), so copying or symlinking it into any harness's skills directory works from any workspace.

### Skill Directories

Replace `<skill>` with `memory-dream` or `memory-migrate`:

| Harness                | User-Global Skills Directory                                    | Project-Local Skills Directory                   |
| ---------------------- | --------------------------------------------------------------- | ------------------------------------------------ |
| `oxide-code` (`ox`)    | `${XDG_CONFIG_HOME:-~/.config}/ox/skills/<skill>`               | `.agents/skills/<skill>` or `.ox/skills/<skill>` |
| Claude Code            | `~/.claude/skills/<skill>`                                      | `.claude/skills/<skill>`                         |
| Codex                  | `~/.codex/skills/<skill>`                                       | `.agents/skills/<skill>`                         |
| OpenCode               | `${XDG_CONFIG_HOME:-~/.config}/opencode/skills/<skill>`         | `.opencode/skills/<skill>`                       |
| Pi / OMP               | `~/.omp/agent/skills/<skill>` or `~/.pi/agent/skills/<skill>`   | `.agents/skills/<skill>`                         |
| DeepSeek Harness (DSH) | `${XDG_CONFIG_HOME:-~/.config}/deepseek-harness/skills/<skill>` | `.agents/skills/<skill>`                         |

### Nix

Both `packages.${system}.default` (full `agent-memory` package) and `packages.${system}.skills` (skills-only derivation) install both skills under `$out/share/agent-memory/skills/`. With Home Manager, link them declaratively into one or more harnesses:

```nix
{ inputs, pkgs, ... }:
let
  skillsDir = "${inputs.agent-memory.packages.${pkgs.stdenv.hostPlatform.system}.skills}/share/agent-memory/skills";
in
{
  # XDG-based harnesses (oxide-code, OpenCode, DSH)
  xdg.configFile."ox/skills/memory-dream".source = "${skillsDir}/memory-dream";
  xdg.configFile."ox/skills/memory-migrate".source = "${skillsDir}/memory-migrate";
  xdg.configFile."opencode/skills/memory-dream".source = "${skillsDir}/memory-dream";
  xdg.configFile."opencode/skills/memory-migrate".source = "${skillsDir}/memory-migrate";
  xdg.configFile."deepseek-harness/skills/memory-dream".source = "${skillsDir}/memory-dream";
  xdg.configFile."deepseek-harness/skills/memory-migrate".source = "${skillsDir}/memory-migrate";

  # Home-directory harnesses (Claude Code, Codex, OMP)
  home.file.".claude/skills/memory-dream".source = "${skillsDir}/memory-dream";
  home.file.".claude/skills/memory-migrate".source = "${skillsDir}/memory-migrate";
  home.file.".codex/skills/memory-dream".source = "${skillsDir}/memory-dream";
  home.file.".codex/skills/memory-migrate".source = "${skillsDir}/memory-migrate";
  home.file.".omp/agent/skills/memory-dream".source = "${skillsDir}/memory-dream";
  home.file.".omp/agent/skills/memory-migrate".source = "${skillsDir}/memory-migrate";
}
```

### Release Tarballs

Extracted GitHub release archives (`agent-memory-<target>.tar.gz`) contain `skills/memory-dream/` and `skills/memory-migrate/`. Copy them into your harness's skills directory:

```bash
mkdir -p "${XDG_CONFIG_HOME:-$HOME/.config}/ox/skills" ~/.claude/skills ~/.codex/skills
for skill in memory-dream memory-migrate; do
  cp -R "./skills/$skill" "${XDG_CONFIG_HOME:-$HOME/.config}/ox/skills/"
  cp -R "./skills/$skill" "$HOME/.claude/skills/"
  cp -R "./skills/$skill" "$HOME/.codex/skills/"
done
```

### Git Checkout

Clone or use an existing checkout of `agent-memory` and symlink both bundled skills into each harness directory you use:

```bash
REPO="/path/to/agent-memory"

for skill in memory-dream memory-migrate; do
  # oxide-code (ox)
  mkdir -p "${XDG_CONFIG_HOME:-$HOME/.config}/ox/skills"
  ln -sfn "$REPO/skills/$skill" "${XDG_CONFIG_HOME:-$HOME/.config}/ox/skills/$skill"

  # Claude Code
  mkdir -p ~/.claude/skills
  ln -sfn "$REPO/skills/$skill" "$HOME/.claude/skills/$skill"

  # Codex
  mkdir -p ~/.codex/skills
  ln -sfn "$REPO/skills/$skill" "$HOME/.codex/skills/$skill"

  # OpenCode
  mkdir -p "${XDG_CONFIG_HOME:-$HOME/.config}/opencode/skills"
  ln -sfn "$REPO/skills/$skill" "${XDG_CONFIG_HOME:-$HOME/.config}/opencode/skills/$skill"

  # Pi / OMP
  mkdir -p ~/.omp/agent/skills
  ln -sfn "$REPO/skills/$skill" "$HOME/.omp/agent/skills/$skill"

  # DeepSeek Harness (DSH)
  mkdir -p "${XDG_CONFIG_HOME:-$HOME/.config}/deepseek-harness/skills"
  ln -sfn "$REPO/skills/$skill" "${XDG_CONFIG_HOME:-$HOME/.config}/deepseek-harness/skills/$skill"
done
```

[CLI]: cli.md
[Configuration]: configuration.md
[hooks-rs]: ../../crates/agent-memory/src/hooks.rs
[ox-plugin-protocol-rs]: ../../crates/agent-memory/src/ox_plugin/protocol.rs
[tools-rs]: ../../crates/agent-memory/src/tools.rs
