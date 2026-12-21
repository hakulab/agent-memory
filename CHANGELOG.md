# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - 2026-12-21

### Highlights

- Local-first Markdown memory storage keeps project and user memories readable on disk with minimal YAML frontmatter, `MEMORY.md` prompt index generation, configurable `[advisories]` soft size thresholds, and shared Git worktree project keys.
- Rebuildable SQLite FTS5 `unicode61` search caches sync lazily on search with identifier splitting, CJK unigrams and overlapping bigrams, AND-first BM25 ranking with OR backfill, recency decay, and raw Markdown snippets.
- Deterministic zero-token Auto-Dream preflight and completion commands pair with bundled `memory-dream` and `memory-migrate` skills for read-only transcript inspection, shrink-or-hold consolidation, graduation target delivery, and incremental migration from existing harness stores.
- Harness-agnostic integrations connect through the `agent-memory` CLI, a stdio MCP server (`serve --mcp`), the native `oxide-code` plugin (`ox-plugin-memory` / `serve --ox-plugin`), native repository-root plugin manifests for Claude Code, Codex, Antigravity (`agy`), and Pi / OMP, shell lifecycle hooks with `SessionStart` index injection and auto-dream nudges, and read-only untrusted workspace isolation.
- Release distributions ship as attested Linux (`x86_64-unknown-linux-gnu`) and macOS (`aarch64-apple-darwin`) archives alongside Nix flake packages and a default overlay.

### Added

#### Storage and search

- **Local-first Markdown store**: Stores project and user memories as plain Markdown files with minimal YAML frontmatter covering name, description, kind, tags, and update timestamp ([#1](https://github.com/hakulab/agent-memory/pull/1), [#10](https://github.com/hakulab/agent-memory/pull/10), [#22](https://github.com/hakulab/agent-memory/pull/22), [#46](https://github.com/hakulab/agent-memory/pull/46)).

  - Resolves stable Git-based project keys shared across linked worktrees, isolating from inherited Git environment variables and supporting worktree-specific Git config without creating empty project directories or unused caches ([#61](https://github.com/hakulab/agent-memory/pull/61), [#72](https://github.com/hakulab/agent-memory/pull/72)).
  - Serializes writes and backups under `.store.lock`, handles symlinked files while skipping dangling links, and tolerates corrupt or unreadable Markdown files during scans while surfacing them in scope health reports ([#69](https://github.com/hakulab/agent-memory/pull/69), [#72](https://github.com/hakulab/agent-memory/pull/72)).

- **Prompt index and health advisories**: Generates `MEMORY.md` prompt indexes with configurable `[advisories]` soft size thresholds for index lines, index bytes, and topic file size, paired with unified project and user scope health inspection ([#1](https://github.com/hakulab/agent-memory/pull/1), [#10](https://github.com/hakulab/agent-memory/pull/10), [#48](https://github.com/hakulab/agent-memory/pull/48)).

- **SQLite FTS5 search cache**: Maintains a rebuildable `index.sqlite` FTS5 `unicode61` search cache synced lazily on search with scope, kind, and tag filters ([#1](https://github.com/hakulab/agent-memory/pull/1), [#10](https://github.com/hakulab/agent-memory/pull/10), [#19](https://github.com/hakulab/agent-memory/pull/19), [#47](https://github.com/hakulab/agent-memory/pull/47)).

  - Pre-tokenizes identifiers and CJK unigrams and overlapping bigrams, applying AND-first BM25 ranking with coverage-weighted OR backfill, gentle recency decay, deterministic `project`-before-`user` tie-breaking, and word-boundary-aware raw Markdown snippets ([#54](https://github.com/hakulab/agent-memory/pull/54), [#55](https://github.com/hakulab/agent-memory/pull/55), [#68](https://github.com/hakulab/agent-memory/pull/68)).
  - Serializes schema initialization and corruption recovery under `.index.lock` with WAL concurrency protection and sidecar cleanup on rebuild ([#65](https://github.com/hakulab/agent-memory/pull/65)).

#### CLI and configuration

- **`agent-memory` CLI**: Provides subcommands for listing, reading, writing, deleting, searching, indexing, and inspecting memories with global `--json` and `--cwd` flags ([#4](https://github.com/hakulab/agent-memory/pull/4), [#10](https://github.com/hakulab/agent-memory/pull/10), [#15](https://github.com/hakulab/agent-memory/pull/15), [#27](https://github.com/hakulab/agent-memory/pull/27), [#46](https://github.com/hakulab/agent-memory/pull/46)).

  - Accepts leading-hyphen queries in `search` and leading-hyphen values such as Markdown lists in `write --body` ([#55](https://github.com/hakulab/agent-memory/pull/55), [#66](https://github.com/hakulab/agent-memory/pull/66)).
  - Avoids creating store directories or lock files when deleting nonexistent slugs ([#56](https://github.com/hakulab/agent-memory/pull/56)).

- **Layered TOML configuration**: Merges built-in defaults with user `config.toml` and project `config.toml`, rejecting unknown keys and configuring `[advisories]` soft size thresholds, `[dream]` trigger gates, and `[[graduation.targets]]` merged by case-insensitive `name` with `targets = []` to clear inherited targets ([#7](https://github.com/hakulab/agent-memory/pull/7), [#13](https://github.com/hakulab/agent-memory/pull/13), [#24](https://github.com/hakulab/agent-memory/pull/24), [#48](https://github.com/hakulab/agent-memory/pull/48), [#49](https://github.com/hakulab/agent-memory/pull/49), [#66](https://github.com/hakulab/agent-memory/pull/66)).

#### Auto-Dream and bundled skills

- **Auto-Dream consolidation engine**: Runs deterministic zero-token `dream --preflight` and `dream --complete` commands with pre-consolidation backup snapshots, `.store.lock` state serialization, lock management, and graduation target delivery policies with optional `auto_merge` ([#7](https://github.com/hakulab/agent-memory/pull/7), [#13](https://github.com/hakulab/agent-memory/pull/13), [#24](https://github.com/hakulab/agent-memory/pull/24), [#27](https://github.com/hakulab/agent-memory/pull/27), [#31](https://github.com/hakulab/agent-memory/pull/31), [#56](https://github.com/hakulab/agent-memory/pull/56), [#69](https://github.com/hakulab/agent-memory/pull/69), [#72](https://github.com/hakulab/agent-memory/pull/72)).

- **Bundled `memory-dream` and `memory-migrate` skills**: Ships self-contained skills for Auto-Dream consolidation and incremental memory migration ([#16](https://github.com/hakulab/agent-memory/pull/16), [#20](https://github.com/hakulab/agent-memory/pull/20), [#24](https://github.com/hakulab/agent-memory/pull/24), [#49](https://github.com/hakulab/agent-memory/pull/49)).

  - `memory-dream` guides read-only transcript inspection across supported harnesses, including `~/.codex/state_5.sqlite` and compressed `jsonl.zst` logs, alongside shrink-or-hold consolidation and graduation target criteria ([#63](https://github.com/hakulab/agent-memory/pull/63), [#64](https://github.com/hakulab/agent-memory/pull/64), [#66](https://github.com/hakulab/agent-memory/pull/66)).
  - `memory-migrate` guides incremental migration from Claude Code, Codex, OpenCode, Pi / OMP, and DeepSeek Harness memory stores with structured Markdown body conventions ([#16](https://github.com/hakulab/agent-memory/pull/16), [#49](https://github.com/hakulab/agent-memory/pull/49)).

#### Harness integrations and security

- **Native plugins and lifecycle hooks**: Ships repository-root plugin manifests for Claude Code, Codex, Antigravity (`agy`), and Pi / OMP reusing `skills/`, alongside shell lifecycle hooks (`hook`) for auto-dream gating ([#7](https://github.com/hakulab/agent-memory/pull/7), [#13](https://github.com/hakulab/agent-memory/pull/13), [#62](https://github.com/hakulab/agent-memory/pull/62), [#64](https://github.com/hakulab/agent-memory/pull/64)).

  - `SessionStart` hooks inject non-empty project and user `MEMORY.md` indexes formatted per harness contract and emit background auto-dream consolidation nudges, while `SessionEnd` and `Stop` hooks record session counts and next-session notices ([#62](https://github.com/hakulab/agent-memory/pull/62), [#64](https://github.com/hakulab/agent-memory/pull/64), [#83](https://github.com/hakulab/agent-memory/pull/83)).

- **MCP server and `oxide-code` plugin**: Exposes the `memory_list`, `memory_read`, `memory_write`, `memory_delete`, and `memory_search` tools with read-only annotations over stdio MCP (`serve --mcp`) and the native `ox-protocol` v1 plugin (`ox-plugin-memory` / `serve --ox-plugin`) ([#5](https://github.com/hakulab/agent-memory/pull/5), [#6](https://github.com/hakulab/agent-memory/pull/6), [#13](https://github.com/hakulab/agent-memory/pull/13), [#15](https://github.com/hakulab/agent-memory/pull/15), [#17](https://github.com/hakulab/agent-memory/pull/17), [#46](https://github.com/hakulab/agent-memory/pull/46), [#47](https://github.com/hakulab/agent-memory/pull/47), [#50](https://github.com/hakulab/agent-memory/pull/50), [#55](https://github.com/hakulab/agent-memory/pull/55)).

  - MCP `initialize` returns server usage instructions, while `ox-plugin-memory` advertises `protocol_version: 1` and adds bounded `MEMORY.md` system prompt sections, `/memory` and `/dream` slash commands, and `SessionStart` / `SessionEnd` auto-dream hook integration ([#6](https://github.com/hakulab/agent-memory/pull/6), [#55](https://github.com/hakulab/agent-memory/pull/55), [#83](https://github.com/hakulab/agent-memory/pull/83)).

- **Untrusted workspace isolation**: Enforces strict read-only `user`-scope access when `trusted` is `false`, rejecting all write and delete calls, backing search with `<cache-root>/global/index.sqlite`, and avoiding project directory access or `git` invocations ([#50](https://github.com/hakulab/agent-memory/pull/50), [#55](https://github.com/hakulab/agent-memory/pull/55), [#56](https://github.com/hakulab/agent-memory/pull/56), [#67](https://github.com/hakulab/agent-memory/pull/67)).

#### Packaging and distribution

- **Nix flake and release archives**: Provides Nix flake packages for `agent-memory`, `ox-plugin-memory`, and bundled `skills` with a default overlay, alongside attested Linux (`x86_64-unknown-linux-gnu`) and macOS (`aarch64-apple-darwin`) `.tar.gz` release archives bundling `agent-memory`, `LICENSE`, `THIRD-PARTY-NOTICES`, and `skills/` ([#15](https://github.com/hakulab/agent-memory/pull/15), [#23](https://github.com/hakulab/agent-memory/pull/23)).

[0.1.0]: https://github.com/hakulab/agent-memory/releases/tag/v0.1.0

## [0.1.0-rc.1] - 2026-12-21

### Highlights

- Native plugin manifests at the repository root wire up Claude Code, Codex, Antigravity (`agy`), and Pi / OMP directly, while `SessionStart` hooks inject non-empty project and user `MEMORY.md` indexes formatted per harness and automate background auto-dream nudges without blocking the active turn.
- `ox-plugin-memory` advertises `protocol_version: 1` for `oxide-code` compatibility and aligns `SessionStart` context injection with concise UI hints, while untrusted workspaces (`trusted: false`) enforce strict read-only `user`-scope access by rejecting all write and delete calls.
- SQLite search (`SCHEMA_VERSION = 3`, auto-rebuilt) serializes schema initialization and corruption recovery under `.index.lock`, refines Kana punctuation and identifier tokenization to eliminate duplicate BM25 term-frequency inflation, and adds deterministic `project`-before-`user` tie-breaking.
- Store and dream operations tolerate corrupt `.md` files during scans, surface them in health reports, serialize mutations and backups under `.store.lock`, avoid creating empty project directories or per-project caches, and isolate Git worktree resolution from inherited repo-local Git environment variables.

### Added

- _(hooks,plugins)_ Inject non-empty project and user `MEMORY.md` indexes on `SessionStart` per harness contract (`claude`, `codex`, `agy`, `omp`, `ox`, and `generic`), resolve workspace `cwd` and camelCase `hookEventName` from piped stdin JSON, and ship native plugin manifests for Claude Code, Codex, Antigravity (`agy`), and Pi / OMP reusing `skills/` ([#62](https://github.com/hakulab/agent-memory/pull/62), [#64](https://github.com/hakulab/agent-memory/pull/64))
- _(cli,config)_ Allow leading-hyphen values (such as Markdown bullet lists) in `agent-memory write --body` and allow `[graduation] targets = []` to clear inherited graduation targets ([#66](https://github.com/hakulab/agent-memory/pull/66))

### Fixed

- _(ox-plugin,hooks)_ Advertise `protocol_version: 1` in `PluginManifest` for `oxide-code` compatibility, differentiate `SessionStart` background auto-dream consolidation directives from `SessionEnd` / `Stop` next-session notices, and route actionable directives into assistant-facing context while keeping OMP and Oxide Code UI hints concise ([#83](https://github.com/hakulab/agent-memory/pull/83))
- _(security,core)_ Enforce read-only `user`-scope access in untrusted workspaces (`trusted: false`) by rejecting all `memory_write` and `memory_delete` calls regardless of scope, and model project paths as optional in `StorePaths` so user-only mode never touches project directories ([#67](https://github.com/hakulab/agent-memory/pull/67))
- _(index)_ Serialize `index.sqlite` initialization and corruption recovery with `.index.lock`, set `PRAGMA busy_timeout = 5000` before enabling WAL, re-check `user_version` inside `BEGIN IMMEDIATE`, and clean up `-journal` sidecars alongside `-wal` and `-shm` on rebuild ([#65](https://github.com/hakulab/agent-memory/pull/65))
- _(index)_ Upgrade `index.sqlite` to `SCHEMA_VERSION = 3` (auto-rebuilt), treating non-letter Kana punctuation as separators, removing duplicate connector-split subtokens to prevent 2x BM25 term-frequency inflation, enforcing word boundaries on connector-term fallback coverage, and adding a deterministic `project`-before-`user` final tie-breaker ([#68](https://github.com/hakulab/agent-memory/pull/68))
- _(store,dream)_ Skip corrupt or unreadable `.md` files during scans while surfacing them in `ScopeHealth.corrupt_files` (`agent-memory status`, `/memory status`, and `dream --preflight`), make `Store::upsert` atomic under `.store.lock`, serialize `dream-state.json` updates and backups under `.store.lock`, gate preflight backups on `lock_acquired`, and handle symlinked `.md` files consistently while skipping dangling links ([#69](https://github.com/hakulab/agent-memory/pull/69), [#72](https://github.com/hakulab/agent-memory/pull/72))
- _(store,paths)_ Avoid creating empty project store directories, lock files, backup directories, or per-project SQLite caches for empty projects or untouched scopes, strip inherited repo-local Git environment variables, and query `remote.origin.url` from the canonical common Git directory so linked worktrees resolve the same project key under `extensions.worktreeConfig = true` ([#61](https://github.com/hakulab/agent-memory/pull/61), [#72](https://github.com/hakulab/agent-memory/pull/72))
- _(config,hooks,skills)_ Reject unknown TOML keys in `config.toml` and `GraduationTarget`, align `codex` `session-end` / `stop` hook output with `claude`, align `memory-dream` graduation rules with target criteria, and update `memory-dream` transcript discovery across all supported harnesses including read-only `~/.codex/state_5.sqlite` inspection (`jsonl` and `jsonl.zst` via `zstdcat`) ([#63](https://github.com/hakulab/agent-memory/pull/63), [#64](https://github.com/hakulab/agent-memory/pull/64), [#66](https://github.com/hakulab/agent-memory/pull/66))

[0.1.0-rc.1]: https://github.com/hakulab/agent-memory/compare/v0.1.0-alpha.2...v0.1.0-rc.1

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
