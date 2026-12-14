# Storage Reference

`agent-memory` persists memories as human-readable Markdown files with YAML frontmatter, pairs each scope with a bounded `MEMORY.md` index, and maintains a rebuildable SQLite FTS5 cache. Path resolution lives in [`paths.rs`](../../crates/agent-memory/src/paths.rs) and the data model lives in [`model.rs`](../../crates/agent-memory/src/model.rs).

## Project Key Resolution

Every workspace resolves to a stable `<slug>-<sha256_12>` project key in the following priority order:

| Priority | Source (`project_key.source`) | Identity Input                                                                 |
| -------- | ----------------------------- | ------------------------------------------------------------------------------ |
| 1        | `env_override`                | Canonicalized `AGENT_MEMORY_DIR` override path.                                |
| 2        | `git_origin`                  | Normalized `origin` remote URL (`host/org/repo`, lowercased, `.git` stripped). |
| 3        | `git_worktree`                | Canonicalized shared Git common directory (`git rev-parse --git-common-dir`).  |
| 4        | `directory`                   | Canonicalized working directory outside Git.                                   |

Linked Git worktrees of the same repository share one project store automatically. Moving or re-cloning a repository with the same normalized `origin` remote also maps to the same project key.

## Directory Layout

- **Project store**: `$XDG_DATA_HOME/agent-memory/projects/<project-key>/` (or `$AGENT_MEMORY_DIR` when set)

  - `MEMORY.md`: generated compact index of active project memories
  - `memories/<slug>.md`: individual project memory documents
  - `.store.lock`: advisory file lock serializing store mutations
  - `dream-state.json`: last consolidation timestamp and session counters
  - `consolidate.lock`: lock file preventing concurrent dream consolidation runs
  - `backups/`: rolling pre-consolidation snapshots (count bounded by `dream.backup_keep`)
  - `config.toml`: optional project-store configuration overlay

- **User store**: `$XDG_DATA_HOME/agent-memory/global/`

  - `MEMORY.md`: generated compact index of active user memories
  - `memories/<slug>.md`: individual user memory documents
  - `.store.lock`: advisory file lock for user-scope mutations

- **SQLite FTS5 cache**: `$XDG_CACHE_HOME/agent-memory/<project-key>/index.sqlite` (falling back to `$HOME/.cache/agent-memory/<project-key>/index.sqlite`, or `$AGENT_MEMORY_CACHE_DIR/<project-key>/index.sqlite` when set)

## Memory Document Schema

Each memory file is `<slug>.md` where `<slug>` is non-empty lowercase ASCII `[a-z0-9-]` with no leading or trailing hyphen. YAML frontmatter precedes the Markdown body:

```markdown
---
id: mem_a1b2c3d4e5f6
name: Build Hooks
description: Run repository hooks before pushing
kind: semantic
scope: project
status: active
created_at: 2026-04-01T12:00:00Z
updated_at: 2026-04-01T12:00:00Z
tags:
  - ci
sources:
  - claude-code:~/.claude/projects/-home-u-src-app/memory/ci.md
verify_paths:
  - flake.nix
verify_symbols:
  - run-hooks
verified_commit: 0123456789abcdef
last_verified: 2026-04-01T12:00:00Z
---

Run `nix develop -c run-hooks` before pushing.
```

### Frontmatter Fields

| Field             | Type           | Notes                                                                     |
| ----------------- | -------------- | ------------------------------------------------------------------------- |
| `id`              | string         | Deterministic `mem_<sha256_12>` derived from creation timestamp and slug. |
| `name`            | string         | Human-readable title.                                                     |
| `description`     | string         | One-line summary rendered in `MEMORY.md` and search listings.             |
| `kind`            | enum           | `semantic`, `episodic`, `feedback`, or `reference`.                       |
| `scope`           | enum           | `project` or `user`.                                                      |
| `status`          | enum           | `active`, `stale`, `superseded`, or `expired`.                            |
| `created_at`      | timestamp      | RFC 3339 creation time.                                                   |
| `updated_at`      | timestamp      | RFC 3339 last update time.                                                |
| `ttl`             | string?        | Optional positive duration (`<n>h`, `<n>d`, or `<n>w`).                   |
| `expires`         | timestamp?     | Computed expiration instant when `ttl` is set.                            |
| `invalidated_at`  | timestamp?     | Timestamp when the memory ceased to be active.                            |
| `supersedes`      | string?        | Slug of the memory replaced by this entry.                                |
| `superseded_by`   | string?        | Slug of the replacement memory.                                           |
| `tags`            | list\<string\> | Optional topic and provenance tags.                                       |
| `sources`         | list\<string\> | Optional citations, file paths, URLs, or session IDs.                     |
| `verify_paths`    | list\<string\> | Repository-relative paths checked during `verify`.                        |
| `verify_symbols`  | list\<string\> | Symbol names checked inside verified paths during `verify`.               |
| `verified_commit` | string?        | Git commit hash last verified against the repository.                     |
| `last_verified`   | timestamp?     | Timestamp of the last clean verification run.                             |
| `promotion`       | object?        | Graduation record (`target`, optional `pr_url`, `promoted_at`).           |
| `proposal`        | object?        | Pending proposal metadata (`id`, optional `rationale`, `proposed_at`).    |

## `MEMORY.md` Index Bounds

`MEMORY.md` lists active memories ordered by `updated_at DESC` (breaking ties by `slug ASC`). Rendering enforces hard bounds of **150 lines** and **8 KiB** (`8192` UTF-8 bytes) so prompt injection stays predictable across harnesses. Run `agent-memory index --memory-md` to regenerate both scope indexes.

## SQLite FTS5 Search Index

The search cache at `index.sqlite` indexes active and historical memories with SQLite FTS5 and BM25 ranking. Because all canonical state lives in Markdown files, `index.sqlite` can be deleted or rebuilt at any time with `agent-memory index --rebuild`.

## Deterministic Verification

`agent-memory verify` checks each verifiable memory against the repository root with zero LLM tokens:

- Validates that every entry in `verify_paths` is a safe repository-relative path and exists on disk.
- Searches for every entry in `verify_symbols` within the verified paths (scanning files up to 4 MiB and skipping `.git`, `target`, and `node_modules`).
- Checks whether `verified_commit` is behind `HEAD` on any tracked `verify_paths`.

Drifted entries are marked `stale` on disk unless `--dry-run` is passed. Passing `--refresh-commit` advances `verified_commit` to `HEAD` on clean entries.

## Dream Preflight, Locks, and Backups

`agent-memory dream --preflight` coordinates safe consolidation:

1. Acquires `consolidate.lock` so concurrent sessions do not overwrite each other's work (skipped under `--dry-run`).
2. Writes a pre-consolidation snapshot into `backups/` and prunes older snapshots beyond `dream.backup_keep`.
3. Runs deterministic drift verification, expiry marking, and store health checks.
4. Emits a consolidation prompt summarizing store health, drifted and expired entries, and `[[graduation.targets]]`, with shrink-or-hold self-cleaning objectives and a reminder to run `agent-memory dream --complete` afterward. The bundled `memory-dream` skill pairs this preflight output with read-only inspection of recent session transcripts.

After consolidation finishes, `agent-memory dream --complete` updates `dream-state.json` (resetting `sessions_since_last` and recording `last_consolidated_at`) and releases the consolidation cycle.
