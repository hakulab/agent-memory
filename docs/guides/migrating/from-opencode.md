# Migrating from OpenCode

Use the bundled `memory-migrate` skill to inspect OpenCode XDG configuration, data directories, and project-local `.opencode/` notes and migrate durable memories into `agent-memory`.

## Source-to-`agent-memory` Mapping

| OpenCode Source                                                        | `agent-memory` Target                              | Notes                                                   |
| ---------------------------------------------------------------------- | -------------------------------------------------- | ------------------------------------------------------- |
| `${XDG_CONFIG_HOME:-~/.config}/opencode/AGENTS.md`                     | `kind = feedback` or `semantic`, `scope = user`    | Split distinct cross-project rules into focused entries |
| `${XDG_CONFIG_HOME:-~/.config}/opencode/` (memory / instruction files) | `kind = semantic` or `reference`, `scope = user`   | Includes local files referenced by `opencode.json`      |
| `${XDG_DATA_HOME:-~/.local/share}/opencode/` (note files)              | `kind = semantic` or `episodic`, `scope = user`    | Skip caches, auth files, and binary databases           |
| `<repo>/.opencode/` and local `opencode.json` instruction files        | `kind = semantic` or `feedback`, `scope = project` | Attach `--verify-path` when citing repository files     |

Every migrated memory receives `--tag migrated-from-opencode` and `--source opencode:<path>`.

## What to Migrate and What to Leave in Place

- **Migrate**: durable user preferences, workflow corrections, and local project notes from OpenCode config, data, and `.opencode/` directories.
- **Leave in place**: checked-in `<repo>/AGENTS.md`, shared `opencode.json`, `node_modules/`, installed plugins, caches, and credential files.

## Running the Migration

1. Install the bundled `memory-migrate` skill (see [Migrating Memories](index.md)).
2. In your target repository, invoke `/memory-migrate` and specify OpenCode.
3. Confirm the grouped plan, then verify the imported entries with `agent-memory list --tag migrated-from-opencode`.
