# Migrating from Claude Code

Use the bundled `memory-migrate` skill to inspect Claude Code's per-project auto-memory files and personal instructions, then migrate durable memories into `agent-memory`.

## Source-to-`agent-memory` Mapping

| Claude Code Source                                                   | `agent-memory` Target                              | Notes                                                                  |
| -------------------------------------------------------------------- | -------------------------------------------------- | ---------------------------------------------------------------------- |
| `~/.claude/projects/<encoded-cwd>/memory/*.md` (`user`)              | `kind = semantic`, `scope = user`                  | Cross-project user profile, role, and preferences                      |
| `~/.claude/projects/<encoded-cwd>/memory/*.md` (`feedback`)          | `kind = feedback`, `scope = project`               | Use `user` scope for rules that apply across all repos                 |
| `~/.claude/projects/<encoded-cwd>/memory/*.md` (`reference`)         | `kind = reference`, `scope = project`              | External dashboards, docs, or issue tracker pointers                   |
| `~/.claude/projects/<encoded-cwd>/memory/*.md` (`project` or absent) | `kind = semantic`, `scope = project`               | Repository architecture, conventions, and context                      |
| `~/.claude/CLAUDE.md`                                                | `kind = feedback` or `semantic`, `scope = user`    | Migrate durable personal rules, leaving static harness config in place |
| `<repo>/CLAUDE.local.md`                                             | `kind = feedback` or `semantic`, `scope = project` | Local private project notes                                            |

Claude Code encodes `<cwd>` into `<encoded-cwd>` by keeping ASCII alphanumeric characters and `-`, and replacing every other character with `-` (for example `/home/u/src/my_app` → `-home-u-src-my-app`). Every migrated memory receives `--tag migrated-from-claude-code` and `--source claude-code:<path>`.

## What to Migrate and What to Leave in Place

- **Migrate**: topic files under `~/.claude/projects/<encoded-cwd>/memory/*.md` and durable personal notes in `~/.claude/CLAUDE.md` or `<repo>/CLAUDE.local.md`.
- **Leave in place**: checked-in `<repo>/CLAUDE.md` team instructions, generated `MEMORY.md` indexes (unless they contain standalone unlinked notes), and raw `~/.claude/projects/<encoded-cwd>/*.jsonl` transcripts (inspected read-only during Auto-Dream via the `memory-dream` skill).

## Running the Migration

1. Install the bundled `memory-migrate` skill (see [Migrating Memories](index.md)).
2. In your target repository, invoke `/memory-migrate` (or ask your agent to run `memory-migrate` for Claude Code).
3. Confirm the grouped plan, then verify the imported entries with `agent-memory list --tag migrated-from-claude-code`.
