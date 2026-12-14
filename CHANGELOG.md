# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Local-first Markdown memory store with YAML frontmatter, project and user scopes, bounded `MEMORY.md` index generation, advisory file locking, and stable Git-based project-key resolution shared across worktrees.
- Rebuildable SQLite FTS5 search index with BM25 ranking, incremental sync, and scope, kind, tag, and status filters.
- Deterministic zero-token drift verification (`verify`) for recorded file paths, symbols, and Git commits, plus expiry marking and pruning (`gc`).
- Bundled `skills/memory-migrate` model-driven migration skill supporting Claude Code, Pi / OMP, Codex, OpenCode, DSH, and legacy `ox` memory, packaged via `packages.<system>.skills` and installed alongside the binary.
- Periodic consolidation (`dream --preflight` and `dream --complete`) with pre-consolidation backups, lock management, read-only transcript scanners (`ox`, `claude`, `codex`, and `omp`), layered TOML graduation tiers, and three-gate lifecycle hooks (`hook`).
- Stdio Model Context Protocol server (`serve --mcp`) exposing the seven shared memory tools (`memory_list`, `memory_read`, `memory_write`, `memory_supersede`, `memory_search`, `memory_verify`, and `memory_index`).
- Stdio `ox-protocol` v1 plugin (`serve --ox-plugin`) and `packages.<system>.ox-plugin-memory` Nix wrapper package with memory tools, `MEMORY.md` prompt sections, `/memory` and `/dream` slash commands, and `SessionStart` and `SessionEnd` hook integration.

[Unreleased]: https://github.com/hakulab/agent-memory/commits/main
