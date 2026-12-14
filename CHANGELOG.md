# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog], and this project adheres to [Semantic Versioning].

## [Unreleased]

### Added

- Local-first Markdown memory store with minimal YAML frontmatter (`user`, `feedback`, `project`, and `reference` kinds), project and user scopes, bounded `MEMORY.md` index generation (150 lines / 8 KiB), soft `> 8 KiB` oversized topic file advisories, advisory file locking, and stable Git-based project-key resolution shared across worktrees.
- Rebuildable SQLite FTS5 trigram search index with BM25 ranking, incremental sync, and scope, kind, tag, and status filters.
- Deterministic zero-token drift verification (`verify`) for recorded file paths, symbols, and Git commits, plus expiry marking and pruning (`gc`).
- Periodic consolidation (`dream --preflight` and `dream --complete`) with pre-consolidation backups, lock management, layered TOML graduation tiers, and three-gate lifecycle hooks (`hook`).
- Bundled `memory-migrate` (incremental migration from Claude Code, Pi / OMP, Codex, OpenCode, and DeepSeek Harness stores) and `memory-dream` (three-layer Auto-Dream consolidation) skills, packaged via `packages.<system>.skills` and installed alongside the binary.
- Stdio Model Context Protocol server (`serve --mcp`, built on `rmcp`) exposing the seven shared memory tools (`memory_list`, `memory_read`, `memory_write`, `memory_supersede`, `memory_search`, `memory_verify`, and `memory_index`).
- Stdio `ox-protocol` v1 plugin (`serve --ox-plugin`) and `packages.<system>.ox-plugin-memory` Nix wrapper package with memory tools, `MEMORY.md` prompt sections, `/memory` and `/dream` slash commands, and `SessionStart` and `SessionEnd` hook integration.

[Keep a Changelog]: https://keepachangelog.com/en/1.1.0/
[Semantic Versioning]: https://semver.org/spec/v2.0.0.html
[Unreleased]: https://github.com/hakulab/agent-memory/commits/main
