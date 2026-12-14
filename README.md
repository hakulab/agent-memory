# agent-memory

[![CI](https://github.com/hakulab/agent-memory/actions/workflows/ci.yml/badge.svg)][ci]
[![Coverage](https://codecov.io/gh/hakulab/agent-memory/graph/badge.svg)][codecov]
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)][license]

Local-first, harness-agnostic Rust memory and auto-dream engine for AI coding agents.

## Highlights

- **Markdown-First Storage & Bounded Prompt Index**: Stores project and user memories as plain Markdown files with YAML frontmatter, maintains a bounded `MEMORY.md` index (150 lines / 8 KiB) for prompt injection, and backs search with a rebuildable SQLite FTS5 cache using BM25 ranking (see [Storage]).
- **Zero-Token Drift Verification**: Checks recorded file paths, symbols, and Git commits against the working tree and marks drifted entries stale without LLM calls (see [Storage]).
- **Auto-Dream Consolidation**: Runs deterministic zero-token preflight (backup snapshots, drift verification, expiry marking, and store health checks) paired with the bundled `skills/memory-dream/` skill for read-only transcript inspection, shrink-or-hold consolidation, and configurable graduation targets (see [Configuration]).
- **Harness-Agnostic Integrations**: Ships a stdio MCP server (`serve --mcp`), a native `oxide-code` plugin (`ox-plugin-memory` / `serve --ox-plugin`), and CLI lifecycle hooks (`hook`) over the same seven memory tools (see [Integrations]).
- **Bundled Model-Driven Skills**: Ships self-contained `skills/memory-migrate/` (incremental migration from Claude Code, Pi / OMP, Codex, OpenCode, DeepSeek Harness, and legacy `ox` stores) and `skills/memory-dream/` (three-layer Auto-Dream consolidation) skills (see [Integrations] and [Migrating Memories]).

## Installation

Run directly with Nix:

```bash
nix run github:hakulab/agent-memory -- status
```

Or add the flake as an input to consume `packages.${system}.default` (`agent-memory`), `packages.${system}.ox-plugin-memory` (zero-argument `agent-memory serve --ox-plugin` wrapper), `packages.${system}.skills` (bundled `memory-migrate` and `memory-dream` skills), or `overlays.default`:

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
          agent-memory.packages.${system}.skills
        ];
      };
    };
}
```

Build from source with Cargo (requires Rust 1.96 or newer):

```bash
# Install from Git
cargo install --git https://github.com/hakulab/agent-memory agent-memory

# Or install from a local checkout
cargo install --path crates/agent-memory
```

## Quick Usage

Pass `--json` to any subcommand for machine-readable output, or `--cwd <PATH>` to target another workspace (see [CLI] for all flags).

```bash
# Inspect resolved paths and store health without creating files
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

# Read, list, search, verify, rebuild indexes, and prune
agent-memory list --scope project --tag ci
agent-memory read build-hooks
agent-memory search "run-hooks"
agent-memory verify --refresh-commit
agent-memory index --rebuild --memory-md
agent-memory gc --prune --older-than 30d

# Supersede, delete, consolidate, and run lifecycle hooks
agent-memory supersede build-hooks --name "Build Hooks V2" --description "Updated workflow"
agent-memory delete build-hooks-v2
agent-memory dream --preflight --dry-run
agent-memory dream --complete
agent-memory hook claude --event session-end

# Serve MCP or ox-protocol over stdio
agent-memory serve --mcp
agent-memory serve --ox-plugin
```

## Migrating Existing Memories

Install the bundled `skills/memory-migrate/` skill into your coding agent's skills directory (from Nix `packages.${system}.skills`, Homebrew `$(brew --prefix agent-memory)/share/agent-memory/skills/memory-migrate`, a release tarball, or a Git checkout) and invoke `/memory-migrate` in your target repository.

The skill scans existing harness stores read-only, separates durable memories from checked-in team rules and secrets, deduplicates against existing `agent-memory` entries, asks for confirmation before writing, and verifies the resulting store. See [Migrating Memories] for per-harness installation paths, Home Manager snippets, and mapping guides.

## Integrations

- **`oxide-code` (`ox-protocol` v1)**: Auto-enabled under `name = "memory"` when `ox-plugin-memory` is on `PATH`, or configured explicitly with `command = ["ox-plugin-memory"]` (or `command = ["agent-memory", "serve", "--ox-plugin"]`) under `[[plugins]]` for `prompt/sections`, `SessionStart` / `SessionEnd` hooks, `/memory`, and `/dream`.
- **MCP clients**: Configure `agent-memory serve --mcp` over stdio to expose `memory_list`, `memory_read`, `memory_write`, `memory_supersede`, `memory_search`, `memory_verify`, and `memory_index`.
- **Lifecycle hooks**: Wire `agent-memory hook <claude|codex|omp|ox|generic> --event <session-start|session-end|stop>` into any harness hook runner for three-gate auto-dream nudges.

See [Integrations] for full plugin configuration keys and client snippets.

## Documentation

Browse the [documentation index] for migration guides and reference specifications covering the [CLI], [Configuration], [Storage], and [Integrations].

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
[Migrating Memories]: docs/guides/migrating/index.md
[Storage]: docs/reference/storage.md
