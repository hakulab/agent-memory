# agent-memory

[![CI](https://github.com/hakulab/agent-memory/actions/workflows/ci.yml/badge.svg)](https://github.com/hakulab/agent-memory/actions/workflows/ci.yml)
[![Coverage](https://codecov.io/gh/hakulab/agent-memory/graph/badge.svg)](https://codecov.io/gh/hakulab/agent-memory)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

`agent-memory` is a local-first, harness-agnostic Rust memory and auto-dream engine for AI coding agents.

## Overview

`agent-memory` stores durable project and user memories as plain Markdown files with YAML frontmatter, maintains a bounded `MEMORY.md` index for prompt injection, and indexes entries in a rebuildable SQLite FTS5 cache with BM25 ranking. Deterministic verification checks recorded file paths, symbols, and Git commits against the working tree to mark drifted notes stale with zero LLM tokens.

Periodic consolidation (`dream`) and its three-gate trigger (`hook`) treat memory as a living workspace that undergoes regular self-cleaning and refactoring. Preflight runs backup snapshots, drift verification, expiry marking, store health checks, and read-only multi-harness transcript scanning before rendering a consolidation prompt that directs the agent to shrink the store, merge duplicates, supersede contradictions, prune stale or one-off notes, and graduate mature rules into permanent documentation or configuration.

## Installation

Run directly with Nix:

```bash
nix run github:hakulab/agent-memory -- status
```

Or add the flake as an input to consume `packages.${system}.default` (also exported as `packages.${system}.agent-memory`), `packages.${system}.ox-plugin-memory` (a zero-argument wrapper around `agent-memory serve --ox-plugin`), or `overlays.default`:

```nix
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    agent-memory.url = "github:hakulab/agent-memory";
  };

  outputs = { nixpkgs, agent-memory, ... }:
    let
      system = "x86_64-linux";
      pkgs = nixpkgs.legacyPackages.${system};
    in
    {
      devShells.${system}.default = pkgs.mkShell {
        packages = [
          agent-memory.packages.${system}.default
          agent-memory.packages.${system}.ox-plugin-memory
        ];
      };
    };
}
```

To build from source with Cargo (requires Rust 1.96 or newer):

```bash
# Install from Git
cargo install --git https://github.com/hakulab/agent-memory agent-memory

# Or install from a local checkout
cargo install --path crates/agent-memory
```

## Storage model

Each workspace resolves to a stable project key derived from the normalized Git `origin` remote, the shared Git worktree path, or the canonical working directory, with `AGENT_MEMORY_DIR` available as an explicit override. Worktrees of the same repository share one project store.

- Project memories live under `$XDG_DATA_HOME/agent-memory/projects/<project-key>/` (`MEMORY.md`, `memories/*.md`, `dream-state.json`, `consolidate.lock`, `backups/`, and optional `config.toml`).
- User memories live under `$XDG_DATA_HOME/agent-memory/global/` (`MEMORY.md` and `memories/*.md`).
- The rebuildable SQLite FTS5 search index lives at `$XDG_CACHE_HOME/agent-memory/<project-key>/index.sqlite` (falling back to `$HOME/.cache/agent-memory/<project-key>/index.sqlite`), or at `$AGENT_MEMORY_CACHE_DIR/<project-key>/index.sqlite` when `AGENT_MEMORY_CACHE_DIR` is set.
- `MEMORY.md` stays bounded to 150 lines and 8 KiB so prompt injection remains compact.
- Read-only transcript scanning during `dream --preflight` inspects `oxide-code` (`$OX_SESSION_DB`, defaulting to `$XDG_DATA_HOME/ox/sessions.db`), Claude Code (`$HOME/.claude/projects/`), Codex (`$HOME/.codex/sessions/`), and OMP (`$HOME/.omp/agent/sessions/`).

## Usage

Pass `--json` to any subcommand for machine-readable output, or `--cwd <PATH>` to target another workspace.

```bash
# Inspect resolved store paths and health without creating files
agent-memory resolve
agent-memory status

# Create or update a memory with verification targets
agent-memory write \
  --name "Build Hooks" \
  --description "Run repository hooks before pushing" \
  --tag ci \
  --verify-path flake.nix \
  --verify-symbol run-hooks \
  --body "Run nix develop -c run-hooks before pushing."

# Read, list, search, verify, and prune memories
agent-memory list --scope project --tag ci
agent-memory read build-hooks
agent-memory search "run-hooks"
agent-memory verify --refresh-commit
agent-memory index --rebuild --memory-md
agent-memory gc --prune --older-than 30d
agent-memory gc --prune --include-stale

# Supersede, delete, or import from Claude Code
agent-memory supersede build-hooks --name "Build Hooks V2" --description "Updated workflow"
agent-memory delete build-hooks-v2
agent-memory migrate-claude --dry-run

# Run consolidation preflight, record completion, and invoke lifecycle hooks
agent-memory dream --preflight
agent-memory dream --preflight --dry-run
agent-memory dream --complete
agent-memory hook claude --event session-end
agent-memory hook codex --event session-start

# Serve the MCP tool server or ox-protocol plugin over stdio
agent-memory serve --mcp
agent-memory serve --ox-plugin
```

`gc --include-stale` requires `--prune` or `--older-than`.

## Integrations

Both protocol servers run newline-delimited JSON-RPC over stdio and expose the same seven memory tools: `memory_list`, `memory_read`, `memory_write`, `memory_supersede`, `memory_search`, `memory_verify`, and `memory_index`.

### `oxide-code` (`ox-protocol` v1 plugin)

Register the zero-argument `ox-plugin-memory` wrapper package in `oxide-code` configuration:

```toml
[[plugins]]
name = "agent-memory"
command = "ox-plugin-memory"

[plugins.config]
auto_dream_sessions = 5
auto_dream_hours = 24
```

If you install only the `agent-memory` binary, configure the plugin to invoke `agent-memory serve --ox-plugin`.

The plugin provides:

- **Prompt sections**: injects bounded project and user `MEMORY.md` indexes via `prompt/sections` (untrusted workspaces receive user-scope memories only).

- **Lifecycle hooks**: subscribes to `SessionStart` and `SessionEnd`, increments session counts, reports stale or expired counts, and emits `host/emit_hint` nudges when auto-dream gates trigger.

- **Slash commands**:

  - `/memory [status | list | search <query> | verify]` (defaults to `status`): inspect counts and dream state, list active memories, run FTS5 search, or verify tracked targets and mark drifted entries stale.
  - `/dream [status | run]` (defaults to `status`): inspect auto-dream gate readiness and lock status, or run zero-token preflight and return the consolidation prompt.

Supported `[plugins.config]` keys (sent in `initialize` `params.config`, defined in [`ox_plugin.rs`](crates/agent-memory/src/ox_plugin.rs)):

| Key                   | Type    | Behavior                                                                                       |
| --------------------- | ------- | ---------------------------------------------------------------------------------------------- |
| `auto_dream_sessions` | integer | Overrides `dream.min_sessions` for gate evaluation.                                            |
| `auto_dream_hours`    | integer | Overrides `dream.min_interval_hours` for gate evaluation.                                      |
| `dream_profile`       | string  | Accepted by `initialize` for host-side dream routing. Mutually exclusive with `dream_model`.   |
| `dream_model`         | string  | Accepted by `initialize` for host-side dream routing. Mutually exclusive with `dream_profile`. |
| `dream_max_tokens`    | integer | Accepted by `initialize` for host-side dream token limits.                                     |

### MCP server

Any Model Context Protocol client can connect over stdio (protocol versions `2025-03-26` and `2024-11-05`):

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

## Configuration

Configuration overlays load in ascending precedence order: built-in defaults in [`config.rs`](crates/agent-memory/src/config.rs), `$XDG_CONFIG_HOME/agent-memory/config.toml`, `<project-store>/config.toml`, and `<repo-root>/.agent-memory.toml`. Partial overlays merge `[dream]` keys individually, while any layer that defines `[[graduation.targets]]` replaces the entire target list from lower layers (entries are not merged element-by-element).

Built-in defaults:

```toml
[dream]
min_interval_hours = 24
min_sessions = 5
max_transcripts = 20
backup_keep = 5

[[graduation.targets]]
name = "repo"
when = "Project-specific conventions, build workflows, or architectural decisions that apply to every contributor in this repository."
destination = "AGENTS.md or project documentation in the current repository"
delivery = "proposal"

[[graduation.targets]]
name = "global"
when = "Cross-project habits, tool preferences, or workflow rules that apply across multiple repositories."
destination = "User-level agent instructions or shared configuration"
delivery = "proposal"
```

Supported `delivery` policies are `proposal`, `pr`, and `direct`.

## Development

[`AGENTS.md`](AGENTS.md) is the contributor entry point for both people and coding agents.

## License

Copyright (c) 2026 [Hakula](https://hakula.xyz). Licensed under the [MIT License](LICENSE).
