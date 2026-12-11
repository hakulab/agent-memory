# agent-memory

[![CI](https://github.com/hakulab/agent-memory/actions/workflows/ci.yml/badge.svg)][ci]
[![Coverage](https://codecov.io/gh/hakulab/agent-memory/graph/badge.svg)][codecov]
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)][license]

`agent-memory` is a local-first, harness-agnostic Rust memory and auto-dream engine for AI coding agents.

## Overview

`agent-memory` stores durable project and user memories as plain Markdown files with YAML frontmatter, maintains a bounded `MEMORY.md` index for prompt injection, and indexes entries in a rebuildable SQLite FTS5 cache with BM25 ranking. Deterministic verification checks recorded file paths, symbols, and Git commits against the working tree to mark drifted notes stale with zero LLM tokens.

Periodic consolidation (`dream`) and its three-gate trigger (`hook`) treat memory as a living workspace that undergoes regular self-cleaning and refactoring. Preflight runs backup snapshots, drift verification, expiry marking, store health checks, and read-only multi-harness transcript scanning before rendering a consolidation prompt that directs the agent to shrink the store, merge duplicates, supersede contradictions, prune stale or one-off notes, and graduate mature rules into permanent documentation or configuration.

## Storage model

Each workspace resolves to a stable project key derived from the normalized Git `origin` remote, the shared Git worktree path, or the canonical working directory, with `AGENT_MEMORY_DIR` available as an explicit override. Worktrees of the same repository share one project store.

- Project memories live under `$XDG_DATA_HOME/agent-memory/projects/<project-key>/` (`MEMORY.md`, `memories/*.md`, `dream-state.json`, `consolidate.lock`, `backups/`, and optional `config.toml`).
- User memories live under `$XDG_DATA_HOME/agent-memory/global/` (`MEMORY.md` and `memories/*.md`).
- The rebuildable SQLite FTS5 search index lives under `$XDG_CACHE_HOME/agent-memory/<project-key>/index.sqlite` (or `$AGENT_MEMORY_CACHE_DIR`).
- `MEMORY.md` stays bounded to 150 lines and 8 KiB so prompt injection remains compact.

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

# Supersede, delete, or import from Claude Code
agent-memory supersede build-hooks --name "Build Hooks V2" --description "Updated workflow"
agent-memory delete build-hooks-v2
agent-memory migrate-claude --dry-run

# Run zero-token consolidation preflight and lifecycle hooks
agent-memory dream --preflight
agent-memory dream --preflight --dry-run
agent-memory hook claude --event session-end
agent-memory hook codex --event session-start

# Serve the MCP tool server or ox-protocol plugin over stdio
agent-memory serve --mcp
agent-memory serve --ox-plugin
```

## Configuration

Configuration overlays load in ascending precedence order: built-in defaults, `$XDG_CONFIG_HOME/agent-memory/config.toml`, `<project-store>/config.toml`, and `<repo-root>/.agent-memory.toml`. Partial overlays override only the keys present in each file.

```toml
[dream]
min_interval_hours = 24
min_sessions = 5
max_transcripts = 20
backup_keep = 5

[[graduation.targets]]
name = "repo"
when = "Project-specific conventions, build workflows, or architectural decisions for every contributor."
destination = "AGENTS.md or project documentation in the current repository"
delivery = "proposal"

[[graduation.targets]]
name = "global"
when = "Cross-project habits, tool preferences, or workflow rules across repositories."
destination = "User-level agent instructions or shared configuration"
delivery = "pr"
```

Supported `delivery` policies are `proposal`, `pr`, and `direct`.

## Development

[`AGENTS.md`][agents] is the contributor entry point for both people and coding agents.

## License

Copyright (c) 2026 [Hakula]. Licensed under the [MIT License][license].

[agents]: AGENTS.md
[ci]: https://github.com/hakulab/agent-memory/actions/workflows/ci.yml
[codecov]: https://codecov.io/gh/hakulab/agent-memory
[Hakula]: https://hakula.xyz
[license]: LICENSE
