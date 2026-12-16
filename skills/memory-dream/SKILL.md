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

Run periodic memory consolidation for `agent-memory` using the `agent-memory` CLI or the equivalent MCP tools (`memory_list`, `memory_read`, `memory_write`, `memory_delete`, and `memory_search`). Pass `--cwd <PATH>` on CLI invocations when consolidating a workspace other than the current directory.

## Safety Invariants

- **Preflight before mutation**: always run `agent-memory dream --preflight` before writing or deleting any memory so `agent-memory` serializes preflight with `consolidate.lock` and creates a rolling backup snapshot under `backups/`. Because `consolidate.lock` is released before `--preflight` returns and re-acquired during `dream --complete`, re-read entries before rewriting them in Layer 3.

- **Per-target graduation delivery**: follow each configured graduation target's `delivery` and `auto_merge` policy when promoting mature memories:

  - `proposal` (default): stay read-only and report the proposal in the final summary without modifying repository files.
  - `pr` with `auto_merge = false`: open a pull request targeting the destination file and wait for user approval.
  - `pr` with `auto_merge = true`: open a pull request targeting the destination file and merge it automatically once review and CI pass.
  - `direct`: edit the destination file directly.

- **Shrink-or-hold bias**: aim for net-negative or net-zero memory growth. Prioritize merging duplicates, updating or deleting outdated entries, and pruning one-off noise, and add a new memory only when recent sessions reveal a durable, non-obvious fact not already covered by code or checked-in docs.

- **Secret safety**: never copy plaintext API keys, tokens, passwords, private keys, or credential blobs from transcripts or working files into memories.

## Three-Layer Auto-Dream Workflow

### Layer 1: Deterministic Zero-Token Preflight

Run preflight first to create a backup snapshot, check `MEMORY.md` and store health, and load configured graduation targets:

```bash
agent-memory dream --preflight
```

Use `--dry-run` first if you want to preview store health without acquiring `consolidate.lock` or writing a backup, and pass `--json` when structured output is easier to inspect:

```bash
agent-memory dream --preflight --dry-run --json
```

Review the preflight report before taking further action:

- Note the backup path and `dream_state` (`last_consolidated_at` and `sessions_since_last`).
- Check `MEMORY.md` line and byte size advisories for both project and user scopes.
- Check any oversized topic file advisories surfaced in the preflight report across both project and user scopes.
- Read the configured `graduation_targets` criteria, `delivery` modes, and `auto_merge` flags so you can handle mature memories at the end.

### Layer 2: Read-Only Transcript Inspection

Inspect recent session transcripts from the user's coding-agent harnesses since `last_consolidated_at` to spot repeated corrections, durable architectural facts, or resolved investigations that belong in memory. Match all worktrees of the current repository using Git's worktree list, since linked worktrees may live outside the main checkout.

Common harness transcript locations include:

| Harness                | Approximate Transcript Location                                                                                                                                                                 |
| ---------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Claude Code            | `~/.claude/projects/<encoded-cwd>/*.jsonl` (one directory per worktree path)                                                                                                                    |
| Codex                  | `~/.codex/state_5.sqlite` (`threads` table) and `~/.codex/sessions/`                                                                                                                            |
| `agy` (Antigravity)    | `~/.gemini/<surface>/conversation_summaries.db` (`antigravity-cli`, `antigravity`, `antigravity-ide`) and `~/.gemini/<surface>/brain/<conversation-id>/.system_generated/logs/transcript.jsonl` |
| OpenCode               | `${XDG_DATA_HOME:-~/.local/share}/opencode/project/<project-hash>/storage/` (macOS: `~/Library/Application Support/opencode/project/<project-hash>/storage/`)                                   |
| Pi / OMP               | `~/.pi/agent/sessions/--<encoded-cwd>--/*.jsonl` (Pi) and `~/.omp/agent/sessions/*/*.jsonl` (OMP)                                                                                               |
| DSH (DeepSeek Harness) | `~/.dsh/sessions/--<normalized-cwd>--/<id>/session.v3.jsonl.zstd` (or `session.v3.jsonl`, with optional SQLite at `~/.dsh/sessions/.segments/sessions.sqlite`)                                  |
| Oxide Code (`ox`)      | `${XDG_DATA_HOME:-~/.local/share}/ox/sessions.db`                                                                                                                                               |

Treat all transcript locations and natively managed stores (`~/.codex/`, `~/.omp/agent/agent.db`) as strictly read-only:

- Check which locations exist on this machine and filter sessions to the current repository's worktree paths modified since `last_consolidated_at`.
- Query SQLite session indexes (Codex `state_5.sqlite`, `agy` `conversation_summaries.db`, DSH `sessions.sqlite`, and Oxide Code `sessions.db`) with `sqlite3 -readonly`, filtering by worktree path and modification time since `last_consolidated_at`. Read JSONL files directly, and decompress Codex `.jsonl.zst` or DSH `.jsonl.zstd` frames through `zstdcat`.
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

2. **Merge, refresh, and delete.**

   Apply targeted mutations while keeping total memory entries flat or smaller. Re-read an entry immediately before rewriting it so concurrent sessions do not lose updates, and update or remove broken `[[wikilinks]]` whenever a merge, rename, or deletion retires a slug.

   - **Merge duplicates**: combine overlapping memories into one focused entry with `agent-memory write` (or `memory_write`) and remove redundant duplicates with `agent-memory delete <slug>` (or `memory_delete`).
   - **Deduplicate against active instructions**: delete memories whose rules are already recorded in the repository's `AGENTS.md` or loaded global instructions.
   - **Resolve relative dates**: resolve relative dates against when the memory was written (using its text or `updated_at` / file mtime). Once the date has passed, delete the memory if the event is done or no longer applies. Otherwise, rewrite it with the absolute date.
   - **Apply the trigger-recurrence test**: delete memories whose triggering situation can no longer recur (a finished migration, a removed file, or a one-off incident), even when the recorded facts remain accurate. Keep memories that still describe live behavior or an ongoing constraint.
   - **Update or delete contradictions and outdated entries**: check claims against the current repository with your file and search tools, update entries in place with `agent-memory write` (or `memory_write`) when the topic still applies, and remove obsolete or contradicted entries with `agent-memory delete <slug>` (or `memory_delete`).
   - **Prune one-off noise**: delete transient scratch notes and obsolete reminders with `agent-memory delete <slug>` (or `memory_delete`).
   - **Prune or split oversized topic files**: when preflight flags an oversized topic file in either project or user scope, trim outdated detail or split distinct topics into focused entries so individual memories stay concise.
   - **Normalize topic file bodies**: structure each Markdown body consistently without adding custom frontmatter fields (`agent-memory write` manages the standard frontmatter automatically). Lead with the core fact or rule, follow with rationale and scope (using absolute ISO dates for time-sensitive notes), and include optional soft file / symbol / command / grep-keyword hints in the body so future sessions can verify freshness semantically.
   - **Add durable net-new findings sparingly**: only record facts from Layer 2 that will prevent repeated mistakes or save non-obvious discovery work, assigning the right `--scope` and `--kind` and following the same structured body format.

3. **Keep `MEMORY.md` concise and rebuild indexes.**

   Rebuild the SQLite FTS5 index and regenerate `MEMORY.md` for both scopes, keeping each `MEMORY.md` concise relative to its configured size advisory thresholds:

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

   - **Store changes**: report counts of merged, updated, deleted, and newly added memories, plus before / after total counts and any remaining `MEMORY.md` or topic file size advisories across project and user scopes.

   - **Freshness check**: report any outdated claims updated or deleted after checking against the codebase, plus any unresolved ambiguities or broken references that need human input.

   - **Graduation**: handle each qualifying memory according to the per-target delivery rules in [Safety Invariants](#safety-invariants), then report its destination, action taken, and rationale in the summary. A memory qualifies for graduation only when all of these hold:

     - Its kind matches the configured target's criteria: `feedback` and `project` memories can graduate to repository targets (such as `AGENTS.md` or project documentation), and `feedback` and `user` memories can graduate to user-global instruction targets, while `reference` memories stay in memory.
     - It contains no model- or snapshot-specific task evidence, since those observations stay in project memory.
     - It has proven durable across independent contexts, where sessions from the same task do not establish broader applicability, or states an explicit user preference within the scope the user gave it.
     - It routes to the most specific canonical source file matching configured `[[graduation.targets]]`, and never targets a generated file.
     - It does not depend on private material when targeting a public repository, since private-only rules stay in memory.
