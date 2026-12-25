# Storage Reference

`agent-memory` persists memories as human-readable Markdown files with minimal YAML frontmatter, pairs each scope with a `MEMORY.md` index, and maintains a rebuildable SQLite FTS5 cache. Path resolution lives in [`paths.rs`][paths-rs] and the data model lives in [`model.rs`][model-rs].

## Project Keys

Every workspace resolves to a stable `<slug>-<sha256_12>` project key in the following priority order:

| Priority | Source (`project_key.source`) | Identity Input                                                                |
| -------- | ----------------------------- | ----------------------------------------------------------------------------- |
| 1        | `env_override`                | Canonicalized `AGENT_MEMORY_DIR` override path                                |
| 2        | `git_origin`                  | Normalized `origin` remote URL (`host/org/repo`, lowercased, `.git` stripped) |
| 3        | `git_worktree`                | Canonicalized shared Git common directory (`git rev-parse --git-common-dir`)  |
| 4        | `directory`                   | Canonicalized working directory outside Git                                   |

Linked Git worktrees of the same repository share one project store automatically. Moving or re-cloning a repository with the same normalized `origin` remote also maps to the same project key.

## Directory Layout

Scope is derived from the directory (`projects/<project-key>/` for `project` scope, `global/` for `user` scope) and is omitted from frontmatter.

- **Project store**: `$XDG_DATA_HOME/agent-memory/projects/<project-key>/` (or `$AGENT_MEMORY_DIR` when set)

  - `MEMORY.md`: generated compact index of project memories
  - `memories/<slug>.md`: individual project memory documents
  - `.store.lock`: advisory file lock serializing store mutations
  - `dream-state.json`: last consolidation timestamp and session counters
  - `consolidate.lock`: non-blocking advisory lock serializing `dream --preflight` and `dream --complete` calls
  - `backups/`: rolling pre-consolidation snapshots (count bounded by `dream.backup_keep`)
  - `config.toml`: optional project-store configuration overlay

- **User store**: `$XDG_DATA_HOME/agent-memory/global/`

  - `MEMORY.md`: generated compact index of user memories
  - `memories/<slug>.md`: individual user memory documents
  - `.store.lock`: advisory file lock for user-scope mutations

- **SQLite FTS5 cache**: `$XDG_CACHE_HOME/agent-memory/` (or `$AGENT_MEMORY_CACHE_DIR` when set)

  - `<project-key>/index.sqlite`: combined project and user search cache for trusted workspaces
  - `global/index.sqlite`: user-only search cache used in untrusted workspaces
  - `.index.lock`: advisory file lock beside each `index.sqlite` serializing index initialization and corruption recovery

## Document Schema

Each memory file is `<slug>.md` where `<slug>` is non-empty lowercase ASCII `[a-z0-9-]` with no leading or trailing hyphen. YAML frontmatter precedes the Markdown body:

<!-- prettier-ignore -->

```markdown
---
name: Build Hooks
description: Run repository hooks before pushing
kind: project
tags:
  - ci
updated_at: "2026-04-01T12:00:00Z"
---

Run `nix develop -c run-hooks` before pushing.
```

### Frontmatter

| Field         | Type           | Default   | Description                                                                         |
| ------------- | -------------- | --------- | ----------------------------------------------------------------------------------- |
| `name`        | `string`       | Required  | Human-readable title                                                                |
| `description` | `string`       | Required  | One-line summary rendered in `MEMORY.md` and search listings                        |
| `kind`        | `enum`         | `project` | `user`, `feedback`, `project`, or `reference`                                       |
| `tags`        | `list<string>` | None      | Topic and metadata tags (`role:*`, `host:*`, `migrated-from-*`), omitted when empty |
| `updated_at`  | `timestamp`    | Required  | RFC 3339 last update time                                                           |

### Body Conventions

Keep the five-field YAML frontmatter minimal and put supporting context in the Markdown body:

- **Core fact or rule**: lead with the durable decision, constraint, or preference in one or two direct sentences.
- **Rationale and scope**: explain why the rule holds and when it applies, using absolute ISO dates (`YYYY-MM-DD`) for time-sensitive notes so later sessions can evaluate freshness directly.
- **Codebase hints (optional)**: include soft file / symbol / command / grep-keyword hints in the body so agents can verify claims semantically against the repository with normal file and search tools.

## Size Advisories

`MEMORY.md` renders all memories in the scope intact, ordered by `updated_at DESC` (breaking ties by `slug ASC`). Regenerate both scope indexes with:

```bash
agent-memory index --memory-md
```

`agent-memory status`, `agent-memory dream --preflight`, and the [Oxide Code] plugin's `/memory status` command inspect both project and user scopes symmetrically and flag large `MEMORY.md` indexes and topic files under `memories/<slug>.md` as soft size advisories using the thresholds configured in [Configuration]. Advisories guide pruning or splitting during consolidation without truncating `MEMORY.md` or rejecting writes.

## Search Index

The search cache at `index.sqlite` indexes memories into a pre-tokenized SQLite FTS5 `unicode61` table. Pre-tokenization splits identifiers on connectors and case boundaries and emits CJK unigrams and overlapping bigrams. Queries rank results with AND-first weighted BM25 (`name`, `description`, `tags`, `body`) plus coverage-weighted OR backfill when AND hits fall short of the limit, apply a gentle 90-day recency decay, and extract snippets directly from the raw Markdown text.

Both CLI and tool searches synchronize `index.sqlite` incrementally before querying. Because all canonical state lives in Markdown files, `index.sqlite` can also be synced manually with `agent-memory index`, deleted, or rebuilt from scratch at any time:

```bash
agent-memory index --rebuild
```

## Dream Preflight

`agent-memory dream --preflight` coordinates safe consolidation:

1. Acquires `consolidate.lock` for the duration of preflight if that file already exists or the project has memory files or `dream-state.json`. User memory files also trigger locking when the user scope is included. A dry run skips the lock and backup.
2. With the lock held and `dream.backup_keep` above zero, snapshots any `MEMORY.md` and `memories/*.md` files in the selected scopes under `backups/`. It prunes older snapshots beyond the configured limit only after creating a snapshot.
3. Runs deterministic oversized topic file detection and store health checks.
4. Emits deterministic preflight telemetry summarizing store health, backup location, oversized topic files, and `[[graduation.targets]]`, followed by a one-line pointer to the bundled `memory-dream` skill. The skill owns the consolidation workflow, read-only transcript inspection, shrink-or-hold pruning rules, and `dream --complete` completion step.

After consolidation finishes, `agent-memory dream --complete` acquires `consolidate.lock` again to update `dream-state.json` (resetting `sessions_since_last`, recording `last_consolidated_at`, and incrementing `consolidated_count`) and releases the lock on return. Because `consolidate.lock` serializes `--preflight` and `--complete` calls (and is not held across the agent consolidation pass), individual store mutations remain serialized by `.store.lock`.

[Configuration]: configuration.md#advisories
[model-rs]: ../../crates/agent-memory/src/model.rs
[Oxide Code]: https://github.com/hakulab/oxide-code
[paths-rs]: ../../crates/agent-memory/src/paths.rs
