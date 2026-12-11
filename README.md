# agent-memory

[![CI](https://github.com/hakulab/agent-memory/actions/workflows/ci.yml/badge.svg)][ci]
[![Coverage](https://codecov.io/gh/hakulab/agent-memory/graph/badge.svg)][codecov]
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)][license]

`agent-memory` is a local-first, harness-agnostic Rust memory and verification engine for AI coding agents.

## Overview

`agent-memory` stores durable project and user memories as plain Markdown files with YAML frontmatter, maintains a bounded `MEMORY.md` index for prompt injection, and indexes entries in a rebuildable SQLite FTS5 cache with BM25 ranking. Deterministic verification checks recorded file paths, symbols, and Git commits against the working tree to flag drifted notes as stale without calling an LLM.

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

# Serve the MCP tool server or ox-protocol plugin over stdio
agent-memory serve --mcp
agent-memory serve --ox-plugin
```

## Development

[`AGENTS.md`][agents] is the contributor entry point for both people and coding agents.

## License

Copyright (c) 2026 [Hakula]. Licensed under the [MIT License][license].

[agents]: AGENTS.md
[ci]: https://github.com/hakulab/agent-memory/actions/workflows/ci.yml
[codecov]: https://codecov.io/gh/hakulab/agent-memory
[Hakula]: https://hakula.xyz
[license]: LICENSE
