# Integrations Reference

`agent-memory` connects to coding agents through native plugins (including the `ox-protocol` v1 Oxide Code plugin), a stdio MCP server, CLI lifecycle hooks, and bundled skills.

## Native Plugins

The repository root ships thin plugin manifests that reuse the single `skills/` directory and MCP server configuration so each supported harness can install `agent-memory` in one step (ensure `agent-memory` is on `PATH`):

| Harness             | Manifests at Repo Root                                                                           | Install / Load                                                                             |
| ------------------- | ------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------ |
| Claude Code         | `.claude-plugin/plugin.json`, `.mcp.json`, `hooks/hooks.json`, `skills/`                         | Run `claude --plugin-dir /path/to/agent-memory`.                                           |
| Codex               | `.claude-plugin/plugin.json`, `.mcp.json`, `hooks/hooks.json`, `skills/`                         | Load the repository as a plugin directory (shares Claude Code manifests).                  |
| `agy` (Antigravity) | `.antigravity-plugin/plugin.json`, `hooks.json`, `mcp_config.json`, `skills/`                    | Install with `agy plugin install` or copy the repository into `~/.gemini/config/plugins/`. |
| Pi / OMP            | `package.json` (`pi` and `omp` with `extensions` and `skills`), `extensions/omp/agent-memory.ts` | Install the repository with `pi install` or as an OMP package.                             |
| Oxide Code (`ox`)   | Auto-discovered `ox-plugin-memory` binary on `PATH` (or `serve --ox-plugin`)                     | Install `ox-plugin-memory` (see [Oxide Code Plugin](#oxide-code-plugin)).                  |

OpenCode and DSH (DeepSeek Harness) integrate through the stdio MCP server and bundled skills, and DSH can optionally mount Claude Code or Codex hook bridges.

`agy`'s `hooks.json` schema defines `SessionStart` without a `SessionEnd` event, so the root `hooks.json` wires `SessionStart` only.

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

## Oxide Code Plugin

Oxide Code (`ox`) auto-enables `ox-plugin-memory` under `name = "memory"` when the binary is on `PATH`. To customize plugin settings or configure the binary explicitly, add a `[[plugins]]` entry in Oxide Code configuration:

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

When Oxide Code passes `trusted: false`, the plugin isolates the session from project-scoped state across every request surface:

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

- **Stdin contract**: when `--event` is omitted, `hook` reads a JSON object from stdin containing a string `hook_event_name`, `hookEventName`, or `event` field (normalized case-insensitively with `-` converted to `_`, accepting `SessionStart`, `SessionEnd`, or `Stop`). When `--cwd` is omitted and stdin is piped, `hook` also reads `cwd` (falling back to `workspacePaths[0]`) from stdin JSON so plugin hooks invoked from a plugin directory resolve the active workspace.
- **State and gates**: `session_end` increments `sessions_since_last` in `dream-state.json` and never emits `MEMORY.md` content. Every event evaluates the three auto-dream gates (`time_ready`, `sessions_ready`, and `lock_free`) against the configured `[dream]` thresholds in [Configuration].
- **`SessionStart` index injection**: `session_start` renders non-empty project and user `MEMORY.md` indexes together with usage instructions (sharing the same renderer as the `ox-protocol` plugin) and combines them with the auto-dream nudge when all three gates pass. When both scopes are empty and auto-dream is not due, stdout is empty (unless global `--json` is passed, which always emits the structured `HookOutcome`).
- **Stdout contract**: when non-empty, stdout depends on `<harness>` and `<event>`:

| Harness           | `session-start` Stdout                                                              | `session-end` / `stop` Stdout (when due)                                               |
| ----------------- | ----------------------------------------------------------------------------------- | -------------------------------------------------------------------------------------- |
| `claude`, `codex` | `{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"..."}}` | `claude`: `{"systemMessage":"..."}`, `codex`: plain-text nudge                         |
| `agy`             | `{"injectSteps":[{"systemMessage":{"systemMessage":"..."}}]}`                       | Empty (`agy` has no `SessionEnd` event, and `Stop` only accepts `decision` / `reason`) |
| `omp` (Pi / OMP)  | `{"context":"...","notice":"..."}` (each field omitted when absent)                 | Plain-text nudge                                                                       |
| `ox`              | `{"systemMessage":"..."}`                                                           | `{"systemMessage":"..."}`                                                              |
| `generic`         | Plain-text `MEMORY.md` index and due nudge                                          | Plain-text nudge                                                                       |

OpenCode integrates through JS/TS plugins and does not use shell hooks, while DSH can invoke `claude`, `codex`, or `generic` through its hook bridges.

## Bundled Skills

`agent-memory` ships two self-contained, harness-agnostic skills packaged at `$out/share/agent-memory/skills/` in `packages.${system}.skills` and `packages.${system}.default`, and under `skills/` in GitHub release archives. Harnesses installed through a native plugin load `skills/` automatically, while the manual installation options below cover OpenCode, DSH, Oxide Code, or setups without a native plugin:

| Skill            | Path                             | Purpose                                                                                                                                                             |
| ---------------- | -------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `memory-dream`   | `skills/memory-dream/SKILL.md`   | Runs three-layer Auto-Dream consolidation: `dream --preflight`, model-driven read-only transcript inspection, shrink-or-hold consolidation, and `dream --complete`. |
| `memory-migrate` | `skills/memory-migrate/SKILL.md` | Incrementally migrates durable memories from Claude Code, Codex, OpenCode, Pi / OMP, and DSH (DeepSeek Harness) stores.                                             |

Each skill directory (`skills/memory-dream/` and `skills/memory-migrate/`) is self-contained (all links stay inside the directory), so copying or symlinking it into any harness's skills directory works from any workspace.

### Skill Directories

Replace `<skill>` with `memory-dream` or `memory-migrate`:

| Harness                | User-Global Skills Directory                                  | Project-Local Skills Directory                    |
| ---------------------- | ------------------------------------------------------------- | ------------------------------------------------- |
| Claude Code            | `~/.claude/skills/<skill>`                                    | `.claude/skills/<skill>`                          |
| Codex                  | `~/.codex/skills/<skill>`                                     | `.agents/skills/<skill>`                          |
| `agy` (Antigravity)    | `~/.gemini/config/skills/<skill>`                             | `.agents/skills/<skill>`                          |
| OpenCode               | `${XDG_CONFIG_HOME:-~/.config}/opencode/skills/<skill>`       | `.opencode/skills/<skill>`                        |
| Pi / OMP               | `~/.pi/agent/skills/<skill>` or `~/.omp/agent/skills/<skill>` | `.agents/skills/<skill>`                          |
| DSH (DeepSeek Harness) | `~/.dsh/skills/<skill>` or `~/.agents/skills/<skill>`         | `.dsh/skills/<skill>` or `.agents/skills/<skill>` |
| Oxide Code (`ox`)      | `${XDG_CONFIG_HOME:-~/.config}/ox/skills/<skill>`             | `.agents/skills/<skill>` or `.ox/skills/<skill>`  |

### Nix

Both `packages.${system}.default` (full `agent-memory` package) and `packages.${system}.skills` (skills-only derivation) install both skills under `$out/share/agent-memory/skills/`. With Home Manager, link them declaratively into one or more harnesses:

```nix
{ inputs, pkgs, ... }:
let
  skillsDir = "${inputs.agent-memory.packages.${pkgs.stdenv.hostPlatform.system}.skills}/share/agent-memory/skills";
in
{
  # Claude Code
  home.file.".claude/skills/memory-dream".source = "${skillsDir}/memory-dream";
  home.file.".claude/skills/memory-migrate".source = "${skillsDir}/memory-migrate";

  # Codex
  home.file.".codex/skills/memory-dream".source = "${skillsDir}/memory-dream";
  home.file.".codex/skills/memory-migrate".source = "${skillsDir}/memory-migrate";

  # agy (Antigravity)
  home.file.".gemini/config/skills/memory-dream".source = "${skillsDir}/memory-dream";
  home.file.".gemini/config/skills/memory-migrate".source = "${skillsDir}/memory-migrate";

  # OpenCode
  xdg.configFile."opencode/skills/memory-dream".source = "${skillsDir}/memory-dream";
  xdg.configFile."opencode/skills/memory-migrate".source = "${skillsDir}/memory-migrate";

  # Pi / OMP
  home.file.".pi/agent/skills/memory-dream".source = "${skillsDir}/memory-dream";
  home.file.".pi/agent/skills/memory-migrate".source = "${skillsDir}/memory-migrate";
  home.file.".omp/agent/skills/memory-dream".source = "${skillsDir}/memory-dream";
  home.file.".omp/agent/skills/memory-migrate".source = "${skillsDir}/memory-migrate";

  # DSH (DeepSeek Harness)
  home.file.".dsh/skills/memory-dream".source = "${skillsDir}/memory-dream";
  home.file.".dsh/skills/memory-migrate".source = "${skillsDir}/memory-migrate";

  # Oxide Code (ox)
  xdg.configFile."ox/skills/memory-dream".source = "${skillsDir}/memory-dream";
  xdg.configFile."ox/skills/memory-migrate".source = "${skillsDir}/memory-migrate";
}
```

### Release Tarballs

Extracted GitHub release archives (`agent-memory-<target>.tar.gz`) contain `skills/memory-dream/` and `skills/memory-migrate/`. Copy them into any target directory from [Skill Directories](#skill-directories):

```bash
TARGET_SKILLS_DIR="<skills-dir-from-table>"
mkdir -p "$TARGET_SKILLS_DIR"
cp -R ./skills/memory-dream ./skills/memory-migrate "$TARGET_SKILLS_DIR/"
```

### Git Checkout

Clone or use an existing checkout of `agent-memory` and symlink both bundled skills into each harness directory you use:

```bash
REPO="/path/to/agent-memory"

for skill in memory-dream memory-migrate; do
  # Claude Code
  mkdir -p ~/.claude/skills
  ln -sfn "$REPO/skills/$skill" "$HOME/.claude/skills/$skill"

  # Codex
  mkdir -p ~/.codex/skills
  ln -sfn "$REPO/skills/$skill" "$HOME/.codex/skills/$skill"

  # agy (Antigravity)
  mkdir -p ~/.gemini/config/skills
  ln -sfn "$REPO/skills/$skill" "$HOME/.gemini/config/skills/$skill"

  # OpenCode
  mkdir -p "${XDG_CONFIG_HOME:-$HOME/.config}/opencode/skills"
  ln -sfn "$REPO/skills/$skill" "${XDG_CONFIG_HOME:-$HOME/.config}/opencode/skills/$skill"

  # Pi / OMP
  mkdir -p ~/.pi/agent/skills ~/.omp/agent/skills
  ln -sfn "$REPO/skills/$skill" "$HOME/.pi/agent/skills/$skill"
  ln -sfn "$REPO/skills/$skill" "$HOME/.omp/agent/skills/$skill"

  # DSH (DeepSeek Harness)
  mkdir -p ~/.dsh/skills
  ln -sfn "$REPO/skills/$skill" "$HOME/.dsh/skills/$skill"

  # Oxide Code (ox)
  mkdir -p "${XDG_CONFIG_HOME:-$HOME/.config}/ox/skills"
  ln -sfn "$REPO/skills/$skill" "${XDG_CONFIG_HOME:-$HOME/.config}/ox/skills/$skill"
done
```

[CLI]: cli.md
[Configuration]: configuration.md
[hooks-rs]: ../../crates/agent-memory/src/hooks.rs
[ox-plugin-protocol-rs]: ../../crates/agent-memory/src/ox_plugin/protocol.rs
[tools-rs]: ../../crates/agent-memory/src/tools.rs
