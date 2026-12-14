---
name: memory-dream
description: >-
  Run three-layer Auto-Dream memory consolidation for agent-memory:
  deterministic preflight, read-only transcript inspection, and shrink-or-hold
  consolidation.
activation: on-demand
user-invocable: true
---

# Consolidate Memories with Auto-Dream

Run periodic memory consolidation for `agent-memory` using the `agent-memory` CLI or the equivalent MCP tools (`memory_list`, `memory_read`, `memory_write`, `memory_supersede`, `memory_search`, `memory_verify`, and `memory_index`). Pass `--cwd <PATH>` on CLI invocations when consolidating a workspace other than the current directory.

## Safety Invariants

- **Preflight before mutation**: always run `agent-memory dream --preflight` before writing, superseding, deleting, or pruning any memory so `agent-memory` acquires `consolidate.lock` and creates a rolling backup snapshot under `backups/`.
- **Read-only on Git repositories**: never silently edit repository files (`AGENTS.md`, `CLAUDE.md`, documentation, or source files), create branches, or open pull requests during consolidation. Report graduation candidates in the final summary for the user to review and act on.
- **Shrink-or-hold bias**: aim for net-negative or net-zero memory growth. Prioritize merging duplicates, superseding drifted entries, and pruning stale or one-off noise, and add a new memory only when recent sessions reveal a durable, non-obvious fact not already covered by code or checked-in docs.
- **Secret safety**: never copy plaintext API keys, tokens, passwords, private keys, or credential blobs from transcripts or working files into memories.

## Three-Layer Auto-Dream Workflow

### Layer 1: Deterministic Zero-Token Preflight

Run preflight first to create a backup snapshot, verify tracked paths, symbols, and commits, mark expired entries, check `MEMORY.md` and store health, and load configured graduation targets:

```bash
agent-memory dream --preflight
```

Use `--dry-run` first if you want to preview drift, expiry, and store health without acquiring `consolidate.lock` or writing a backup, and pass `--json` when structured output is easier to inspect:

```bash
agent-memory dream --preflight --dry-run --json
```

Review the preflight report before taking further action:

- Note the backup path and `dream_state` (`last_consolidated_at` and `sessions_since_last`).
- Inspect any memories marked `stale` by `verify` or `expired` by `gc`.
- Check `MEMORY.md` line and byte counts against the 150-line / 8 KiB budget.
- Check any oversized (`> 8 KiB`) topic files surfaced in the preflight report (`health.oversized_memories` / `## Oversized Memories`).
- Read the configured `graduation_targets` criteria so you can flag mature memories at the end.

### Layer 2: Read-Only Transcript Inspection

Inspect recent session transcripts from the user's coding-agent harnesses since `last_consolidated_at` to spot repeated corrections, durable architectural facts, or resolved investigations that belong in memory. Common harness locations include:

| Harness      | Approximate Transcript Location                                     |
| ------------ | ------------------------------------------------------------------- |
| `oxide-code` | `${XDG_DATA_HOME:-~/.local/share}/ox/sessions.db` (SQLite database) |
| Claude Code  | `~/.claude/projects/<encoded-cwd>/*.jsonl`                          |
| Codex        | `~/.codex/sessions/`                                                |
| Pi / OMP     | `~/.omp/agent/sessions/`                                            |

Treat all transcript stores as strictly read-only:

- Check which locations exist on this machine and focus on sessions matching the current workspace since the last consolidation timestamp.
- Choose whatever read-only inspection method fits each harness's on-disk format (such as read-only SQLite queries or targeted JSONL filtering) and avoid loading entire raw transcripts into context.
- Skip transcripts if none exist for this workspace or if recent sessions add no durable facts.

### Layer 3: Shrink-or-Hold Consolidation and Completion

1. **Audit existing memories.**

   List current memories across project and user scopes to find overlaps, drifted entries, and noise:

   ```bash
   agent-memory list --json
   ```

   Read full entries with `agent-memory read <slug>` (or `memory_read`) whenever titles and descriptions are not enough to judge overlap or accuracy.

2. **Merge, supersede, refresh, and prune.**

   Apply targeted mutations while keeping total active entries flat or smaller:

   - **Merge duplicates**: combine overlapping memories into one focused entry with `agent-memory write` (or `memory_write`) and remove redundant duplicates with `agent-memory delete <slug>`.
   - **Supersede contradictions and drifted entries**: verify stale claims against the current repository and replace any `stale` or outdated entry with `agent-memory supersede <old-slug>` (or `memory_supersede`) so the replacement entry is `active` with refreshed `--verify-path`, `--verify-symbol`, and `--verified-commit` targets. Reserve in-place `agent-memory write` (or `memory_write`) updates for entries that are still `active`, since `write` preserves an existing `stale` status.
   - **Prune expired and inactive noise**: delete one-off scratch notes and run `agent-memory gc --prune` when appropriate.
   - **Prune or split oversized topic files**: when preflight flags a topic file over 8 KiB, trim stale detail or split distinct topics into focused entries so individual memories stay concise.
   - **Add durable net-new findings sparingly**: only record facts from Layer 2 that will prevent repeated mistakes or save non-obvious discovery work, assigning the right `--scope`, `--kind` (`user`, `feedback`, `project`, or `reference`), `--ttl` (for time-bounded notes), and verification targets.

3. **Keep `MEMORY.md` concise and rebuild indexes.**

   Verify updated entries, rebuild the SQLite FTS5 index, and regenerate `MEMORY.md` for both scopes, ensuring each `MEMORY.md` stays well within the 150-line / 8 KiB budget:

   ```bash
   agent-memory verify --refresh-commit
   agent-memory index --rebuild --memory-md
   ```

4. **Record consolidation completion.**

   Advance `dream-state.json` (resetting `sessions_since_last` and updating `last_consolidated_at`) once all store updates are finished:

   ```bash
   agent-memory dream --complete
   ```

5. **Report results and graduation candidates.**

   Present a concise summary covering:

   - Store changes: counts of merged, updated, superseded, deleted, pruned, and newly added memories, plus before / after active counts and `MEMORY.md` budget usage.
   - Verification status: any remaining stale entries or broken references that need human input.
   - **Graduation candidates**: mature memories that match configured `[[graduation.targets]]` rules (such as project conventions for `AGENTS.md` or global habits for user config), listed as proposals with target destination and rationale for the user to review without modifying repository files.
