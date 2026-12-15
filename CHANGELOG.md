# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0-alpha.2] - 2026-12-15

### Highlights

- Memory metadata and tooling streamline around five shared agent tools (`memory_list`, `memory_read`, `memory_write`, `memory_delete`, and `memory_search`), trimming frontmatter to five fields (`name`, `description`, `kind`, `tags`, and `updated_at`) while removing static verification, status / TTL lifecycles, `supersede`, `gc`, `memory_index`, and repo-local `.agent-memory.toml` configuration.
- Search upgrades `index.sqlite` (`SCHEMA_VERSION = 2`) to pre-tokenized SQLite FTS5 `unicode61` with identifier splitting, CJK unigrams and overlapping bigrams, AND-first BM25 with coverage-weighted OR backfill, 90-day recency decay, and word-boundary-aware raw Markdown snippets, synced lazily on search.
- `MEMORY.md` prompt rendering replaces hardcoded truncation with configurable `[advisories]` soft size thresholds and unified project and user scope health inspection, while `[[graduation.targets]]` now merges across user and project `config.toml` layers by case-insensitive `name`.
- Read-only MCP (`annotations.readOnlyHint = true`) and `ox-plugin` (`read_only = true`) tool annotations, MCP `initialize` server instructions, and strict `trusted: false` untrusted workspace isolation using `<cache-root>/global/index.sqlite` harden agent integrations across tools, prompt sections, slash commands, and hooks.

### Breaking changes

- _(core,cli,plugin)_ Remove static memory verification, dropping the `verify` frontmatter field, `agent-memory verify`, `memory_verify`, `/memory verify`, `verify_symbols`, and preflight verification ([#45](https://github.com/hakulab/agent-memory/pull/45))
- _(core,cli,plugin)_ Remove the `status` state machine, `ttl` / `expires_at`, `supersede` / `superseded_by`, `gc`, and `include_*` filters, trimming frontmatter to `name`, `description`, `kind`, `tags`, and `updated_at` and replacing `memory_supersede` with `memory_delete` ([#46](https://github.com/hakulab/agent-memory/pull/46))
- _(tools,index)_ Remove the `memory_index` tool from MCP and `ox-plugin` (leaving 5 shared tools while preserving CLI `agent-memory index`) and unify `index.sqlite` maintenance around lazy incremental sync on search ([#47](https://github.com/hakulab/agent-memory/pull/47))
- _(config)_ Remove `<repo-root>/.agent-memory.toml` from configuration layering (retaining defaults, user `config.toml`, and project `config.toml`) and merge `[[graduation.targets]]` across layers by case-insensitive `name` ([#49](https://github.com/hakulab/agent-memory/pull/49))

### Added

- _(index)_ Upgrade `index.sqlite` (`SCHEMA_VERSION = 2`, auto-rebuilt) to pre-tokenized SQLite FTS5 `unicode61` with identifier splitting, CJK unigrams and overlapping bigrams, AND-first BM25 with coverage-weighted OR backfill, gentle 90-day recency decay, and word-boundary-aware raw Markdown snippet extraction ([#54](https://github.com/hakulab/agent-memory/pull/54), [#55](https://github.com/hakulab/agent-memory/pull/55))
- _(core,config,cli,plugin)_ Replace hardcoded `MEMORY.md` truncation with configurable `[advisories]` soft size thresholds (`index_max_lines`, `index_max_bytes`, `topic_max_bytes`, with `0` to opt out) and symmetrically unified project and user scope health inspection ([#48](https://github.com/hakulab/agent-memory/pull/48))
- _(mcp,ox-plugin)_ Mark `memory_list`, `memory_read`, and `memory_search` with MCP `annotations.readOnlyHint = true` and `ox-plugin` `read_only = true`, add MCP `initialize` server instructions, and enforce `trusted: false` untrusted workspace isolation across `prompt/sections`, `tool/call`, `command/invoke`, and `hook/invoke` using `<cache-root>/global/index.sqlite` without invoking `git` on untrusted directories ([#50](https://github.com/hakulab/agent-memory/pull/50), [#55](https://github.com/hakulab/agent-memory/pull/55), [#56](https://github.com/hakulab/agent-memory/pull/56))
- _(cli)_ Allow leading-hyphen queries in `agent-memory search` without `--`, supporting flags before or after the query ([#55](https://github.com/hakulab/agent-memory/pull/55))
- _(docs,skills)_ Document structured Markdown body conventions for memory files ([#49](https://github.com/hakulab/agent-memory/pull/49))

### Fixed

- _(core,cli,plugin)_ Prevent `agent-memory delete` on nonexistent slugs from creating store directories or `.store.lock`, and serialize `dream-state.json` updates under `.store.lock` across `SessionEnd` hooks and `dream --complete` ([#56](https://github.com/hakulab/agent-memory/pull/56))

[0.1.0-alpha.2]: https://github.com/hakulab/agent-memory/compare/v0.1.0-alpha.1...v0.1.0-alpha.2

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
- _(skills)_ Bundle the self-contained `memory-dream` skill for three-layer Auto-Dream consolidation with read-only transcript inspection and shrink-or-hold pruning, alongside the `memory-migrate` skill for incremental migration from Claude Code, Codex, OpenCode, Pi / OMP, and DeepSeek Harness stores ([#16](https://github.com/hakulab/agent-memory/pull/16), [#20](https://github.com/hakulab/agent-memory/pull/20), [#24](https://github.com/hakulab/agent-memory/pull/24))
- _(packaging)_ Ship Nix flake packages (`agent-memory`, `ox-plugin-memory`, and `skills`), overlay, and prebuilt Linux (`x86_64-unknown-linux-gnu`) and macOS (`aarch64-apple-darwin`) release archives bundling `agent-memory` alongside `skills/` ([#15](https://github.com/hakulab/agent-memory/pull/15), [#23](https://github.com/hakulab/agent-memory/pull/23))

[0.1.0-alpha.1]: https://github.com/hakulab/agent-memory/releases/tag/v0.1.0-alpha.1
