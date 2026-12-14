# agent-memory

[![CI](https://github.com/hakulab/agent-memory/actions/workflows/ci.yml/badge.svg)][ci]
[![Coverage](https://codecov.io/gh/hakulab/agent-memory/graph/badge.svg)][codecov]
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)][license]

`agent-memory` is a local-first, harness-agnostic Rust memory and auto-dream engine for AI coding agents.

## Highlights

- **Markdown-First Storage & Bounded Prompt Index**: Stores project and user memories as plain Markdown files with minimal YAML frontmatter, maintains a bounded `MEMORY.md` index for prompt injection, and backs search with a rebuildable SQLite FTS5 cache using BM25 ranking (see [Storage]).
- **Zero-Token Drift Verification**: Checks recorded file paths, symbols, and Git commits against the working tree and marks drifted entries stale without LLM calls (see [Storage]).
- **Auto-Dream Consolidation**: Runs deterministic zero-token preflight for backup snapshots, drift verification, expiry marking, oversized topic advisories, and store health checks, paired with the bundled `memory-dream` skill for read-only transcript inspection, shrink-or-hold consolidation, and configurable graduation targets (see [Configuration] and [Storage]).
- **Harness-Agnostic Integrations**: Ships a stdio MCP server via `serve --mcp`, a native `oxide-code` plugin via `ox-plugin-memory` or `serve --ox-plugin`, and CLI lifecycle hooks via `hook` over the same seven memory tools (see [Integrations]).
- **Bundled Model-Driven Skills**: Ships the self-contained `memory-migrate` skill for incremental migration from Claude Code, Codex, OpenCode, Pi / OMP, and DeepSeek Harness stores alongside the `memory-dream` consolidation skill (see [Integrations] and [Migrating Memories]).

## Installation

- **Nix**: run directly from the flake, or install `packages.${system}.default` (`agent-memory`), `packages.${system}.ox-plugin-memory`, `packages.${system}.skills`, and `overlays.default`:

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

Pass `--json` to any subcommand for machine-readable output, or `--cwd <PATH>` to target another workspace. See [CLI] for all subcommands and [Integrations] for MCP, `oxide-code`, and lifecycle hook setup.

```bash
# Write a project memory with verification targets
agent-memory write \
  --name "Build Hooks" \
  --description "Run repository hooks before pushing" \
  --tag ci \
  --verify-path flake.nix \
  --verify-symbol run-hooks \
  --body "Run nix develop -c run-hooks before pushing."

# Search, verify, and preview consolidation preflight
agent-memory search "run-hooks"
agent-memory verify --refresh-commit
agent-memory dream --preflight --dry-run
```

## Documentation

Browse the [documentation index], or jump directly to [Migrating Memories], [CLI], [Configuration], [Storage], and [Integrations].

## Development

[`AGENTS.md`][agents] is the contributor entry point for both people and coding agents.

## License

Copyright (c) 2026 [Hakula]. Licensed under the [MIT License][license].

[agents]: AGENTS.md
[Bundled Skills]: docs/reference/integrations.md#bundled-skills
[ci]: https://github.com/hakulab/agent-memory/actions/workflows/ci.yml
[CLI]: docs/reference/cli.md
[codecov]: https://codecov.io/gh/hakulab/agent-memory
[Configuration]: docs/reference/configuration.md
[documentation index]: docs/README.md
[GitHub Releases]: https://github.com/hakulab/agent-memory/releases
[Hakula]: https://hakula.xyz
[Integrations]: docs/reference/integrations.md
[license]: LICENSE
[Migrating Memories]: docs/guides/migrating.md
[Storage]: docs/reference/storage.md
