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

Run periodic memory consolidation for `agent-memory` using the `agent-memory` CLI or the equivalent MCP tools (`memory_list`, `memory_read`, `memory_write`, `memory_supersede`, `memory_search`, and `memory_index`). Pass `--cwd <PATH>` on CLI invocations when consolidating a workspace other than the current directory.

## Safety Invariants

- **Preflight before mutation**: always run `agent-memory dream --preflight` before writing, superseding, deleting, or pruning any memory so `agent-memory` serializes preflight with `consolidate.lock` and creates a rolling backup snapshot under `backups/`. Because `consolidate.lock` is released before `--preflight` returns and re-acquired during `dream --complete`, re-read entries before rewriting them in Layer 3.

- **Per-target graduation delivery**: follow each configured graduation target's `delivery` and `auto_merge` policy when promoting mature memories:

  - `proposal` (default): stay read-only and report the proposal in the final summary without modifying repository files.
  - `pr` with `auto_merge = false`: open a pull request targeting the destination file and wait for user approval.
  - `pr` with `auto_merge = true`: open a pull request targeting the destination file and merge it automatically once review and CI pass.
  - `direct`: edit the destination file directly.

- **Shrink-or-hold bias**: aim for net-negative or net-zero memory growth. Prioritize merging duplicates, superseding outdated entries, and pruning stale or one-off noise, and add a new memory only when recent sessions reveal a durable, non-obvious fact not already covered by code or checked-in docs.

- **Secret safety**: never copy plaintext API keys, tokens, passwords, private keys, or credential blobs from transcripts or working files into memories.

## Three-Layer Auto-Dream Workflow

### Layer 1: Deterministic Zero-Token Preflight

Run preflight first to create a backup snapshot, mark expired entries, check `MEMORY.md` and store health, and load configured graduation targets:

```bash
agent-memory dream --preflight
```

Use `--dry-run` first if you want to preview expiry and store health without acquiring `consolidate.lock` or writing a backup, and pass `--json` when structured output is easier to inspect:

```bash
agent-memory dream --preflight --dry-run --json
```

Review the preflight report before taking further action:

- Note the backup path and `dream_state` (`last_consolidated_at` and `sessions_since_last`).
- Inspect any memories marked `expired` by `gc` or already marked `stale`.
- Check `MEMORY.md` line and byte counts against the index size budget.
- Check any oversized topic files surfaced in the preflight report (`health.oversized_memories` / `## Oversized Memories`).
- Read the configured `graduation_targets` criteria, `delivery` modes, and `auto_merge` flags so you can handle mature memories at the end.

### Layer 2: Read-Only Transcript Inspection

Inspect recent session transcripts from the user's coding-agent harnesses since `last_consolidated_at` to spot repeated corrections, durable architectural facts, or resolved investigations that belong in memory. Match all worktrees of the current repository using Git's worktree list, since linked worktrees may live outside the main checkout.

Common harness transcript locations include:

| Harness             | Approximate Transcript Location                                                                                                     |
| ------------------- | ----------------------------------------------------------------------------------------------------------------------------------- |
| `oxide-code` (`ox`) | `${XDG_DATA_HOME:-~/.local/share}/ox/sessions.db` (SQLite database)                                                                 |
| Claude Code         | `~/.claude/projects/<encoded-cwd>/*.jsonl` (one directory per worktree path)                                                        |
| Codex               | `~/.codex/memories/rollout_summaries/*.md` (condensed summaries with `cwd:` and `rollout_path:` headers under `~/.codex/sessions/`) |
| Pi / OMP            | `~/.omp/agent/sessions/*/*.jsonl` (session header records `cwd`)                                                                    |

Treat all transcript locations and natively managed stores (`~/.codex/memories/`, `~/.omp/agent/agent.db`) as strictly read-only:

- Check which locations exist on this machine and filter sessions to the current repository's worktree paths modified since `last_consolidated_at`.
- For Codex, start with condensed `~/.codex/memories/rollout_summaries/*.md` filtered by `cwd:` and inspect raw rollouts under `~/.codex/sessions/` only when a summary lacks needed detail.
- Choose whatever read-only inspection method fits each harness's on-disk format and avoid loading entire raw transcripts into context.
- Skip transcripts if none exist for this repository or if recent sessions add no durable facts.

### Layer 3: Shrink-or-Hold Consolidation and Completion

`agent-memory dream --preflight` emits deterministic telemetry and delegates the consolidation procedure to this skill. Execute these steps in order:

1. **Audit existing memories and active instructions.**

   List current memories across project and user scopes to find overlaps, outdated entries, and noise:

   ```bash
   agent-memory list --json
   ```

   Read full entries with `agent-memory read <slug>` (or `memory_read`) whenever titles and descriptions are not enough to judge overlap or accuracy. Check memory freshness semantically against the codebase with your file and search tools to confirm whether referenced files, symbols, commands, and workflows still match the repository. Compare existing memories against the repository's `AGENTS.md` and loaded global instructions so duplicates already codified there can be deleted.

2. **Merge, supersede, refresh, and prune.**

   Apply targeted mutations while keeping total active entries flat or smaller. Re-read an entry immediately before rewriting it so concurrent sessions do not lose updates, and update or remove broken `[[wikilinks]]` whenever a merge, rename, or deletion retires a slug.

   - **Merge duplicates**: combine overlapping memories into one focused entry with `agent-memory write` (or `memory_write`) and remove redundant duplicates with `agent-memory delete <slug>`.
   - **Deduplicate against active instructions**: delete memories whose rules are already recorded in the repository's `AGENTS.md` or loaded global instructions.
   - **Resolve relative dates**: resolve relative dates against when the memory was written (using its text or `updated_at` / file mtime). Once the date has passed, delete the memory if the event is done or no longer applies. Otherwise, rewrite it with the absolute date.
   - **Apply the trigger-recurrence test**: delete memories whose triggering situation can no longer recur (a finished migration, a removed file, or a one-off incident), even when the recorded facts remain accurate. Keep memories that still describe live behavior or an ongoing constraint.
   - **Supersede contradictions and outdated entries**: check claims against the current repository with your file and search tools, then replace any `stale` or outdated entry with `agent-memory supersede <old-slug>` (or `memory_supersede`) so the replacement entry is `active`. Reserve in-place `agent-memory write` (or `memory_write`) updates for entries that are still `active`, since `write` preserves an existing `stale` status.
   - **Prune expired and inactive noise**: delete one-off scratch notes and run `agent-memory gc --prune` when appropriate.
   - **Prune or split oversized topic files**: when preflight flags an oversized topic file, trim stale detail or split distinct topics into focused entries so individual memories stay concise.
   - **Add durable net-new findings sparingly**: only record facts from Layer 2 that will prevent repeated mistakes or save non-obvious discovery work, assigning the right `--scope`, `--kind`, and `--ttl` (for time-bounded notes), and citing concrete file paths or symbols in the body when relevant.

3. **Keep `MEMORY.md` concise and rebuild indexes.**

   Rebuild the SQLite FTS5 index and regenerate `MEMORY.md` for both scopes, ensuring each `MEMORY.md` stays well within its size budget:

   ```bash
   agent-memory index --rebuild --memory-md
   ```

4. **Record consolidation completion.**

   Advance `dream-state.json` (resetting `sessions_since_last` and updating `last_consolidated_at`) once all store updates are finished:

   ```bash
   agent-memory dream --complete
   ```

   Never call `agent-memory dream --complete` if the pass aborts early.

5. **Graduate qualifying memories and report results.**

   Present a concise summary covering:

   - **Store changes**: report counts of merged, updated, superseded, deleted, pruned, and newly added memories, plus before / after active counts and `MEMORY.md` budget usage.

   - **Freshness check**: report any outdated claims corrected or pruned after checking against the codebase, plus any remaining stale entries or broken references that need human input.

   - **Graduation**: handle each qualifying memory according to the per-target delivery rules in [Safety Invariants](#safety-invariants), then report its destination, action taken, and rationale in the summary. A memory qualifies for graduation only when all of these hold:

     - Its kind is `feedback` or `user`.
     - It contains no model- or snapshot-specific task evidence, since those observations stay in project memory.
     - It has proven durable across independent contexts, where sessions from the same task do not establish broader applicability, or states an explicit user preference within the scope the user gave it.
     - It routes to the most specific canonical source file matching configured `[[graduation.targets]]`, and never targets a generated file.
     - It does not depend on private material when targeting a public repository, since private-only rules stay in memory.
