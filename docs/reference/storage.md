# Storage Reference

`agent-memory` persists memories as human-readable Markdown files with minimal YAML frontmatter, pairs each scope with a bounded `MEMORY.md` index, and maintains a rebuildable SQLite FTS5 cache. Path resolution lives in [`paths.rs`][paths-rs] and the data model lives in [`model.rs`][model-rs].

## Project Keys

Every workspace resolves to a stable `<slug>-<sha256_12>` project key in the following priority order:

| Priority | Source (`project_key.source`) | Identity Input                                                                         |
| -------- | ----------------------------- | -------------------------------------------------------------------------------------- |
| 1        | `env_override`                | Canonicalized `AGENT_MEMORY_DIR` override path                                         |
| 2        | `git_origin`                  | Normalized `origin` remote URL in lowercased `host/org/repo` form with `.git` stripped |
| 3        | `git_worktree`                | Canonicalized shared Git common directory from `git rev-parse --git-common-dir`        |
| 4        | `directory`                   | Canonicalized working directory outside Git                                            |

Linked Git worktrees of the same repository share one project store automatically. Moving or re-cloning a repository with the same normalized `origin` remote also maps to the same project key.

## Directory Layout

Scope is derived from the directory (`projects/<project-key>/` for `project` scope, `global/` for `user` scope) and is omitted from frontmatter.

- **Project store**: `$XDG_DATA_HOME/agent-memory/projects/<project-key>/`, or `$AGENT_MEMORY_DIR` when set

  - `MEMORY.md`: generated compact index of active project memories
  - `memories/<slug>.md`: individual project memory documents
  - `.store.lock`: advisory file lock serializing store mutations
  - `dream-state.json`: last consolidation timestamp and session counters
  - `consolidate.lock`: non-blocking advisory lock serializing `dream --preflight` and `dream --complete` calls
  - `backups/`: rolling pre-consolidation snapshots bounded by `dream.backup_keep`
  - `config.toml`: optional project-store configuration overlay

- **User store**: `$XDG_DATA_HOME/agent-memory/global/`

  - `MEMORY.md`: generated compact index of active user memories
  - `memories/<slug>.md`: individual user memory documents
  - `.store.lock`: advisory file lock for user-scope mutations

- **SQLite FTS5 cache**: `$XDG_CACHE_HOME/agent-memory/<project-key>/index.sqlite`, falling back to `$HOME/.cache/agent-memory/<project-key>/index.sqlite`, or `$AGENT_MEMORY_CACHE_DIR/<project-key>/index.sqlite` when set

## Document Schema

Each memory file is `<slug>.md` where `<slug>` is non-empty lowercase ASCII `[a-z0-9-]` with no leading or trailing hyphen. YAML frontmatter precedes the Markdown body:

```markdown
---
name: Build Hooks
description: Run repository hooks before pushing
kind: project
status: active
tags:
  - ci
updated_at: "2026-04-01T12:00:00Z"
verify:
  paths:
    - flake.nix
  symbols:
    - run-hooks
  commit: 0123456789abcdef
  verified_at: "2026-04-01T12:00:00Z"
---

Run `nix develop -c run-hooks` before pushing.
```

### Frontmatter

| Field           | Type           | Default   | Description                                                                                        |
| --------------- | -------------- | --------- | -------------------------------------------------------------------------------------------------- |
| `name`          | `string`       | Required  | Human-readable title                                                                               |
| `description`   | `string`       | Required  | One-line summary rendered in `MEMORY.md` and search listings                                       |
| `kind`          | `enum`         | `project` | `user`, `feedback`, `project`, or `reference`                                                      |
| `status`        | `enum`         | `active`  | `active`, `stale`, `superseded`, or `expired`                                                      |
| `tags`          | `list<string>` | None      | Topic and metadata tags such as `role:*`, `host:*`, or `migrated-from-*`, omitted when empty       |
| `updated_at`    | `timestamp`    | Required  | RFC 3339 last update time                                                                          |
| `expires_at`    | `timestamp`    | None      | Expiration instant computed from CLI / tool `--ttl` (`<n>h`, `<n>d`, or `<n>w`), omitted if unset  |
| `superseded_by` | `string`       | None      | Slug of the replacement memory, omitted on active memories                                         |
| `verify`        | `object`       | None      | Nested verification block with `paths`, `symbols`, `commit`, and `verified_at`, omitted when empty |

When present, the `verify` block carries up to four optional subfields:

| Field                | Type           | Description                                                                               |
| -------------------- | -------------- | ----------------------------------------------------------------------------------------- |
| `verify.paths`       | `list<string>` | Repository-relative file or directory paths checked during `verify`                       |
| `verify.symbols`     | `list<string>` | Symbol names searched inside `verify.paths`, or the repository root when `paths` is empty |
| `verify.commit`      | `string`       | Git commit hash at which the memory was last verified                                     |
| `verify.verified_at` | `timestamp`    | RFC 3339 timestamp of the last clean verification run                                     |

## Size Bounds

`MEMORY.md` lists active memories ordered by `updated_at DESC`, breaking ties by `slug ASC`. Rendering enforces hard bounds of **150 lines** and **8 KiB** (`8192` UTF-8 bytes) so prompt injection stays predictable across harnesses. Regenerate both scope indexes with:

```bash
agent-memory index --memory-md
```

`agent-memory status`, `agent-memory dream --preflight`, and the `oxide-code` plugin's `/memory status` command flag individual topic files under `memories/<slug>.md` exceeding **8 KiB** (`8192` UTF-8 bytes) as advisories to prune or split during consolidation.

## Search Index

The search cache at `index.sqlite` indexes active and historical memories with SQLite FTS5 and BM25 ranking. Because all canonical state lives in Markdown files, `index.sqlite` can be deleted or rebuilt at any time:

```bash
agent-memory index --rebuild
```

## Verification

`agent-memory verify` checks each verifiable memory against the repository root with zero LLM tokens:

- Validates that every entry in `verify.paths` is a safe repository-relative path and exists on disk.
- Searches for every entry in `verify.symbols` within the verified paths, scanning files up to 4 MiB and skipping `.git`, `target`, and `node_modules`.
- Checks whether `verify.commit` is behind `HEAD` on any tracked `verify.paths`.

Drifted entries are marked `stale` on disk unless `--dry-run` is passed. Passing `--refresh-commit` advances `verify.commit` to `HEAD` and updates `verify.verified_at` on clean entries.

## Dream Preflight

`agent-memory dream --preflight` coordinates safe consolidation:

1. Acquires `consolidate.lock` for the duration of preflight so concurrent `dream --preflight` and `dream --complete` calls cannot race, then drops the lock before returning unless `--dry-run` is set.
2. Writes a pre-consolidation snapshot into `backups/` and prunes older snapshots beyond `dream.backup_keep`.
3. Runs deterministic drift verification, expiry marking, oversized topic file detection, and store health checks.
4. Emits deterministic preflight telemetry summarizing store health, backup location, drifted and expired entries, oversized topic files, and `[[graduation.targets]]`, followed by a one-line pointer to the bundled `memory-dream` skill. The skill owns the consolidation workflow, read-only transcript inspection, shrink-or-hold pruning rules, and `dream --complete` completion step.

After consolidation finishes, `agent-memory dream --complete` acquires `consolidate.lock` again to update `dream-state.json`, resetting `sessions_since_last`, recording `last_consolidated_at`, and incrementing `consolidated_count`, then releases the lock on return. Because `consolidate.lock` serializes `--preflight` and `--complete` calls without being held across the agent consolidation pass, individual store mutations remain serialized by `.store.lock`.

[model-rs]: ../../crates/agent-memory/src/model.rs
[paths-rs]: ../../crates/agent-memory/src/paths.rs
