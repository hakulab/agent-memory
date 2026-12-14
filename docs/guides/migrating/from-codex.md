# Migrating from Codex

Use the bundled `memory-migrate` skill to inspect Codex instruction overrides and memory directories and migrate durable memories into `agent-memory`.

## Source-to-`agent-memory` Mapping

| Codex Source                                  | `agent-memory` Target                              | Notes                                                     |
| --------------------------------------------- | -------------------------------------------------- | --------------------------------------------------------- |
| `~/.codex/memories/*.md`                      | `kind = semantic`, `scope = user`                  | Use `project` when the note applies to one repository     |
| `~/.codex/AGENTS.md`, `AGENTS.override.md`    | `kind = feedback` or `semantic`, `scope = user`    | Split distinct personal preferences into separate entries |
| `<repo>/AGENTS.override.md`, `<repo>/.codex/` | `kind = feedback` or `semantic`, `scope = project` | Local project overrides and repository-specific habits    |

Every migrated memory receives `--tag migrated-from-codex` and `--source codex:<path>`.

## What to Migrate and What to Leave in Place

- **Migrate**: durable notes from `~/.codex/memories/` and personal guidance in `~/.codex/AGENTS.md`, `~/.codex/AGENTS.override.md`, and `<repo>/AGENTS.override.md`.
- **Leave in place**: shared checked-in `<repo>/AGENTS.md` team rules, `~/.codex/sessions/` transcripts (inspected read-only during Auto-Dream via the `memory-dream` skill), `~/.codex/config.toml`, and `~/.codex/auth.json`.

## Running the Migration

1. Install the bundled `memory-migrate` skill (see [Migrating Memories](index.md)).
2. In your target repository, invoke `/memory-migrate` and specify Codex.
3. Confirm the grouped plan, then verify the imported entries with `agent-memory list --tag migrated-from-codex`.
