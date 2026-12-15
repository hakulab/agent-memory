# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0-alpha.1] - 2026-12-15

### Highlights

- A local-first Markdown memory store with minimal YAML frontmatter, bounded `MEMORY.md` prompt index generation, and a rebuildable SQLite FTS5 trigram search cache keeps project and user memories readable on disk and shared across Git worktrees.
- Deterministic zero-token drift verification (`verify`) checks recorded file paths, symbols, and Git commits against the working tree, pairing with expiry pruning (`gc`), `dream --preflight`, `dream --complete`, and layered TOML graduation targets for periodic consolidation.
- Harness-agnostic integrations expose the same memory operations through the `agent-memory` CLI, a stdio MCP server (`serve --mcp`), and the native `oxide-code` plugin (`ox-plugin-memory` / `serve --ox-plugin`), alongside shell lifecycle hooks (`hook`) for auto-dream gating.
- Bundled `memory-dream` and `memory-migrate` skills ship alongside the binary in Nix flake packages and Linux and macOS release archives, supporting three-layer Auto-Dream consolidation and incremental migration from Claude Code, Codex, OpenCode, Pi / OMP, and DeepSeek Harness stores.

### Added

- _(core)_ Add a local-first Markdown memory store with minimal YAML frontmatter, project and user scopes, bounded `MEMORY.md` prompt index generation, soft oversized topic file advisories, advisory file locking, and stable Git-based project-key resolution shared across worktrees ([#1](https://github.com/hakulab/agent-memory/pull/1), [#10](https://github.com/hakulab/agent-memory/pull/10), [#22](https://github.com/hakulab/agent-memory/pull/22))
- _(core)_ Add a rebuildable SQLite FTS5 trigram search index with BM25 ranking, incremental sync, and scope, kind, tag, and status filters ([#1](https://github.com/hakulab/agent-memory/pull/1), [#10](https://github.com/hakulab/agent-memory/pull/10), [#19](https://github.com/hakulab/agent-memory/pull/19))
- _(cli)_ Add the `agent-memory` CLI with global `--json` and `--cwd` flags, memory management and inspection commands, deterministic zero-token drift verification (`verify`) for recorded file paths, symbols, and Git commits, and expiry marking and pruning (`gc`) ([#4](https://github.com/hakulab/agent-memory/pull/4), [#10](https://github.com/hakulab/agent-memory/pull/10), [#15](https://github.com/hakulab/agent-memory/pull/15), [#27](https://github.com/hakulab/agent-memory/pull/27))
- _(dream)_ Add periodic consolidation (`dream --preflight` and `dream --complete`) with pre-consolidation backup snapshots, lock management, layered TOML configuration for `[dream]` thresholds and `[[graduation.targets]]` delivery policies with optional `auto_merge`, and three-gate CLI lifecycle hooks (`hook`) ([#7](https://github.com/hakulab/agent-memory/pull/7), [#13](https://github.com/hakulab/agent-memory/pull/13), [#24](https://github.com/hakulab/agent-memory/pull/24), [#27](https://github.com/hakulab/agent-memory/pull/27), [#31](https://github.com/hakulab/agent-memory/pull/31))
- _(mcp)_ Add a stdio Model Context Protocol server (`serve --mcp`) exposing the shared memory tools (`memory_list`, `memory_read`, `memory_write`, `memory_supersede`, `memory_search`, `memory_verify`, and `memory_index`) ([#5](https://github.com/hakulab/agent-memory/pull/5), [#17](https://github.com/hakulab/agent-memory/pull/17))
- _(ox-plugin)_ Add the native `ox-protocol` v1 stdio plugin (`serve --ox-plugin`) and `ox-plugin-memory` wrapper providing the shared memory tools, bounded `MEMORY.md` system prompt sections (restricting untrusted workspaces to user-scope memories), `/memory` and `/dream` slash commands, and `SessionStart` and `SessionEnd` hook integration with unified auto-dream gating ([#6](https://github.com/hakulab/agent-memory/pull/6), [#13](https://github.com/hakulab/agent-memory/pull/13), [#15](https://github.com/hakulab/agent-memory/pull/15))
- _(skills)_ Bundle the self-contained `memory-dream` skill for three-layer Auto-Dream consolidation with read-only transcript inspection and shrink-or-hold consolidation, alongside the `memory-migrate` skill for incremental migration from Claude Code, Codex, OpenCode, Pi / OMP, and DeepSeek Harness stores ([#16](https://github.com/hakulab/agent-memory/pull/16), [#20](https://github.com/hakulab/agent-memory/pull/20), [#24](https://github.com/hakulab/agent-memory/pull/24))
- _(packaging)_ Ship Nix flake packages (`agent-memory`, `ox-plugin-memory`, and `skills`), overlay, and prebuilt Linux (`x86_64-unknown-linux-gnu`) and macOS (`aarch64-apple-darwin`) release archives bundling `agent-memory` alongside `skills/` ([#15](https://github.com/hakulab/agent-memory/pull/15), [#23](https://github.com/hakulab/agent-memory/pull/23))

[0.1.0-alpha.1]: https://github.com/hakulab/agent-memory/releases/tag/v0.1.0-alpha.1
