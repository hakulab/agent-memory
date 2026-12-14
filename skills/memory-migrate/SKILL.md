---
name: memory-migrate
description: >-
  Inspect existing harness memory stores and incrementally migrate durable
  memories into agent-memory with user confirmation.
activation: on-demand
user-invocable: true
---

# Migrate Memories into `agent-memory`

Inspect existing coding-agent harness memory stores and incrementally migrate durable memories into `agent-memory` using the `agent-memory` CLI or the equivalent MCP tools (`memory_list`, `memory_read`, `memory_write`, `memory_supersede`, `memory_search`, `memory_verify`, and `memory_index`). Pass `--cwd <PATH>` on CLI invocations when migrating a workspace other than the current directory.

## Supported Harnesses

Read the matching reference before scanning or translating any source store:

| Harness                | Reference                                              | Provenance Tag              |
| ---------------------- | ------------------------------------------------------ | --------------------------- |
| Claude Code            | [references/claude-code.md](references/claude-code.md) | `migrated-from-claude-code` |
| Pi / OMP               | [references/pi.md](references/pi.md)                   | `migrated-from-pi`          |
| Codex                  | [references/codex.md](references/codex.md)             | `migrated-from-codex`       |
| OpenCode               | [references/opencode.md](references/opencode.md)       | `migrated-from-opencode`    |
| DeepSeek Harness (DSH) | [references/dsh.md](references/dsh.md)                 | `migrated-from-dsh`         |

## Target Model

Map each durable memory to the `agent-memory` schema:

- **Scopes**: `project` (stored under `<project-store>/memories/`) for repository-specific facts, decisions, and feedback, or `user` (stored under `$XDG_DATA_HOME/agent-memory/global/memories/`) for cross-project preferences and habits. Scope is encoded by directory location and omitted from frontmatter.
- **Kinds**: `user` (cross-project user profile, role, preferences, and habits), `feedback` (behavioral corrections and working preferences), `project` (default, for repository facts, architecture, decisions, and ongoing context), and `reference` (pointers to external docs, dashboards, tickets, or tools).
- **Slugs**: lowercase ASCII `[a-z0-9-]` with no leading or trailing hyphen (for example `build-hooks`). Leave `--slug` omitted to derive it from `--name`, or pass an explicit slug when updating an existing entry.
- **Expiration**: attach `--ttl` (`<n>h`, `<n>d`, or `<n>w`) for time-bounded or temporary notes (stored as `expires_at` in frontmatter). Omit `--ttl` for durable memories.
- **Provenance**: attach `--tag migrated-from-<harness>` on every migrated entry, preserving any useful topic or metadata tags (such as `role:*` or `host:*`).
- **Verification**: when an entry references specific repository files or symbols, attach `--verify-path <repo-relative-path>` and `--verify-symbol <symbol>`, plus `--verified-commit <sha>` when the entry is verified against the current working tree.

## Safety and Re-Run Contract

- **Read-only scan first**: inspect the target `agent-memory` store and all source paths without mutating files until the user confirms the plan.
- **Secret safety**: never copy, store, or print plaintext API keys, bearer tokens, passwords, private keys, or credential blobs. Skip secret-bearing notes or strip secret values while keeping only non-sensitive references (such as environment variable names or secret file paths).
- **Semantic deduplication**: compare every candidate against existing `agent-memory` entries (by slug, title, description, and body) so re-runs skip already-migrated or duplicate memories and propose updates or supersessions only when content materially changed.
- **Non-destructive source handling**: never delete, truncate, or modify source harness files automatically. Leave cleanup to the user after verification.

## Workflow

1. **Inspect the target `agent-memory` store.**

   Run read-only inspection commands (or call `memory_list` via MCP) to confirm resolved paths and existing memories:

   ```bash
   agent-memory resolve --json
   agent-memory status --json
   agent-memory list --json
   ```

   Pass `--cwd <PATH>` if the user named another workspace.

2. **Select source harness(es) and read their references.**

   Determine which harness stores exist for the user or target workspace (or use the harness the user named), then read every matching file under `references/` before scanning.

3. **Scan source paths read-only and classify candidates.**

   Read the source files listed in the harness reference and separate durable memories from non-memory artifacts:

   - Keep durable facts, architectural notes, user preferences, feedback, and external pointers.
   - Leave static checked-in team instructions (`AGENTS.md`, checked-in `CLAUDE.md`) in place.
   - Drop secrets, transient scratchpads, raw session transcripts, and exact duplicates of existing `agent-memory` entries.

4. **Ask brief preference questions only when ambiguous.**

   Skip questions when defaults are clear. Ask only when needed, such as:

   - Scope override when a candidate could be either `user` or `project`.
   - Whether to migrate user-global memories, project-local memories, or both.
   - Whether to supersede, update in place, or skip when a candidate semantically overlaps an existing `agent-memory` entry.

5. **Present a concise migration plan and wait for confirmation.**

   Group every item under four headings without dumping raw diffs before confirmation:

   - **Create**: new memories to write, listing target slug, scope, kind, brief description, and source path.
   - **Update / Supersede**: existing memories to update or supersede, noting the existing slug and reason.
   - **Skip**: duplicates, checked-in team rules left in place, transient scratch, or secret-bearing files with a one-line reason.
   - **Manual follow-up**: ambiguous notes, broken references, or harness-specific rules the user should review by hand.

   Wait for explicit user confirmation before writing any memory.

6. **Apply confirmed entries.**

   Create or update each confirmed memory with `agent-memory write` or `agent-memory supersede` (or MCP `memory_write` and `memory_supersede`). Use `--body-file -` for multiline bodies:

   ```bash
   agent-memory write \
     --name "<Title>" \
     --description "<One-line summary>" \
     --scope <project|user> \
     --kind <user|feedback|project|reference> \
     --tag migrated-from-<harness> \
     --verify-path "<repo-relative-path>" \
     --verify-symbol "<symbol>" \
     --body-file - <<'EOF'
   <Markdown body>
   EOF
   ```

   Use `agent-memory supersede <old-slug>` when replacing an existing memory whose history should stay linked.

7. **Verify and report.**

   Run verification, rebuild the SQLite FTS5 index and `MEMORY.md`, and inspect final store status (or call `memory_verify` and `memory_index` via MCP):

   ```bash
   agent-memory verify
   agent-memory index --rebuild --memory-md
   agent-memory status --json
   ```

   Report the counts of created, updated or superseded, and skipped entries, flag any drift reported by `verify`, and remind the user that all source harness files were left untouched.
