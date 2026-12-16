# agent-memory

[![CI](https://github.com/hakulab/agent-memory/actions/workflows/ci.yml/badge.svg)][ci]
[![Coverage](https://codecov.io/gh/hakulab/agent-memory/graph/badge.svg)][codecov]
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)][license]

`agent-memory` is a local-first, harness-agnostic Rust memory and auto-dream engine for AI coding agents.

## Highlights

- **Markdown-First Storage & Prompt Index**: Stores project and user memories as plain Markdown files with minimal YAML frontmatter, maintains a `MEMORY.md` index for prompt injection, and backs search with a rebuildable SQLite FTS5 cache using BM25 ranking (see [Storage]).
- **Auto-Dream Consolidation**: Runs deterministic zero-token preflight (backup snapshots, oversized topic advisories, and store health checks) paired with the bundled `memory-dream` skill for read-only transcript inspection, shrink-or-hold consolidation, and configurable graduation targets (see [Configuration] and [Storage]).
- **Harness-Agnostic Integrations**: Connects to [Claude Code], [Codex], [`agy`][agy] (Antigravity), [OpenCode], [Pi] / [OMP], [DSH] (DeepSeek Harness), and [Oxide Code] through native plugins (including `ox-plugin-memory`), CLI lifecycle hooks, and a stdio MCP server (see [Integrations]).
- **Bundled Model-Driven Skills**: Ships self-contained `memory-dream` (transcript-backed consolidation) and `memory-migrate` (incremental migration from existing harness stores) skills (see [Integrations] and [Migrating Memories]).

## Installation

- **Nix**: install from the flake's `packages.${system}.default` (`agent-memory`), `packages.${system}.ox-plugin-memory`, `packages.${system}.skills`, and `overlays.default`, or run directly:

  ```bash
  nix run github:hakulab/agent-memory -- status
  ```

- **GitHub Releases**: download `agent-memory-<target>.tar.gz` (`x86_64-unknown-linux-gnu` or `aarch64-apple-darwin`) from [GitHub Releases], which bundles `agent-memory` alongside `skills/`.

- **Cargo**: build from source (requires Rust 1.96 or newer):

  ```bash
  cargo install --git https://github.com/hakulab/agent-memory agent-memory
  ```

See [Bundled Skills] for installing `memory-dream` and `memory-migrate` into your coding-agent harness.

## Quick Start

Pass `--json` to any subcommand for machine-readable output, or `--cwd <PATH>` to target another workspace (see [CLI] for all subcommands and [Integrations] for native plugins, MCP, and lifecycle hook setup).

```bash
# Write a project memory
agent-memory write \
  --name "Build Hooks" \
  --description "Run repository hooks before pushing" \
  --tag ci \
  --body "Run nix develop -c run-hooks before pushing."

# Search, inspect status, and preview consolidation preflight
agent-memory search "run-hooks"
agent-memory status
agent-memory dream --preflight --dry-run
```

## Documentation

Browse the [documentation index], or jump directly to [Migrating Memories], [CLI], [Configuration], [Storage], and [Integrations].

## Development

[`AGENTS.md`][agents] is the contributor entry point for both people and coding agents.

## License

Copyright (c) 2026 [Hakula]. Licensed under the [MIT License][license].

[agents]: AGENTS.md
[agy]: https://antigravity.google
[Bundled Skills]: docs/reference/integrations.md#bundled-skills
[ci]: https://github.com/hakulab/agent-memory/actions/workflows/ci.yml
[Claude Code]: https://github.com/anthropics/claude-code
[CLI]: docs/reference/cli.md
[codecov]: https://codecov.io/gh/hakulab/agent-memory
[Codex]: https://github.com/openai/codex
[Configuration]: docs/reference/configuration.md
[documentation index]: docs/README.md
[DSH]: https://github.com/deepseek-ai/deepseek-harness
[GitHub Releases]: https://github.com/hakulab/agent-memory/releases
[Hakula]: https://hakula.xyz
[Integrations]: docs/reference/integrations.md
[license]: LICENSE
[Migrating Memories]: docs/guides/migrating.md
[OMP]: https://github.com/can1357/oh-my-pi
[OpenCode]: https://github.com/anomalyco/opencode
[Oxide Code]: https://github.com/hakulab/oxide-code
[Pi]: https://github.com/earendil-works/pi
[Storage]: docs/reference/storage.md
