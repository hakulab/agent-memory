# agent-memory

[![CI](https://github.com/hakulab/agent-memory/actions/workflows/ci.yml/badge.svg)][ci]
[![Coverage](https://codecov.io/gh/hakulab/agent-memory/graph/badge.svg)][codecov]
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)][license]

Local-first, harness-agnostic Rust memory and auto-dream engine for AI coding agents.

## Highlights

- **Markdown-First Storage & Bounded Prompt Index**: Stores project and user memories as plain Markdown files with minimal YAML frontmatter, maintains a bounded `MEMORY.md` index (150 lines / 8 KiB) for prompt injection, and backs search with a rebuildable SQLite FTS5 cache using BM25 ranking (see [Storage]).
- **Zero-Token Drift Verification**: Checks recorded file paths, symbols, and Git commits against the working tree and marks drifted entries stale without LLM calls (see [Storage]).
- **Auto-Dream Consolidation**: Runs deterministic zero-token preflight (backup snapshots, drift verification, expiry marking, oversized topic advisories, and store health checks) paired with the bundled `memory-dream` skill for read-only transcript inspection, shrink-or-hold consolidation, and configurable graduation targets (see [Configuration] and [Storage]).
- **Harness-Agnostic Integrations**: Ships a stdio MCP server (`serve --mcp`), a native `oxide-code` plugin (`ox-plugin-memory` / `serve --ox-plugin`), and CLI lifecycle hooks (`hook`) over the same seven memory tools (see [Integrations]).
- **Bundled Model-Driven Skills**: Ships self-contained `memory-migrate` (incremental migration from Claude Code, Pi / OMP, Codex, OpenCode, and DeepSeek Harness stores) and `memory-dream` skills (see [Integrations] and [Migrating Memories]).

## Installation

```bash
# Nix
nix run github:hakulab/agent-memory -- status

# Cargo (requires Rust 1.96 or newer)
cargo install --git https://github.com/hakulab/agent-memory agent-memory
```

The Nix flake exports `packages.${system}.default` (`agent-memory`), `packages.${system}.ox-plugin-memory` (zero-argument `agent-memory serve --ox-plugin` wrapper), `packages.${system}.skills` (bundled `memory-migrate` and `memory-dream` skills), and `overlays.default`. See [Migrating Memories] for Home Manager and Homebrew skill setup.

## Quick Start

Pass `--json` to any subcommand for machine-readable output, or `--cwd <PATH>` to target another workspace (see [CLI] for all subcommands and flags).

```bash
# Inspect store paths and health without mutating disk
agent-memory status

# Write a project memory with verification targets
agent-memory write \
  --name "Build Hooks" \
  --description "Run repository hooks before pushing" \
  --tag ci \
  --verify-path flake.nix \
  --verify-symbol run-hooks \
  --body "Run nix develop -c run-hooks before pushing."

# Search, verify, rebuild indexes, and run consolidation preflight
agent-memory search "run-hooks"
agent-memory verify --refresh-commit
agent-memory index --rebuild --memory-md
agent-memory dream --preflight --dry-run

# Serve MCP or ox-protocol over stdio
agent-memory serve --mcp
agent-memory serve --ox-plugin
```

## Documentation

Browse the [documentation index], or jump directly to [Migrating Memories], [CLI], [Configuration], [Storage], and [Integrations].

## Development

[`AGENTS.md`][agents] is the contributor entry point for both people and coding agents.

## License

Copyright (c) 2026 [Hakula]. Licensed under the [MIT License][license].

[agents]: AGENTS.md
[ci]: https://github.com/hakulab/agent-memory/actions/workflows/ci.yml
[CLI]: docs/reference/cli.md
[codecov]: https://codecov.io/gh/hakulab/agent-memory
[Configuration]: docs/reference/configuration.md
[documentation index]: docs/README.md
[Hakula]: https://hakula.xyz
[Integrations]: docs/reference/integrations.md
[license]: LICENSE
[Migrating Memories]: docs/guides/migrating.md
[Storage]: docs/reference/storage.md
