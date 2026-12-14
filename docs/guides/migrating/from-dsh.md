# Migrating from DeepSeek Harness (DSH)

Use the bundled `memory-migrate` skill to scan DeepSeek Harness (`DSH`) user-global and workspace-local directories and migrate durable memories into `agent-memory`.

## Source-to-`agent-memory` Mapping

| DeepSeek Harness (DSH) Source                                              | `agent-memory` Target                              | Notes                                              |
| -------------------------------------------------------------------------- | -------------------------------------------------- | -------------------------------------------------- |
| `${XDG_CONFIG_HOME:-~/.config}/deepseek-harness/`, `~/.dsh/`               | `kind = semantic` or `feedback`, `scope = user`    | Durable user notes and personal instructions only  |
| `~/Library/Application Support/deepseek-harness/` (macOS)                  | `kind = semantic` or `feedback`, `scope = user`    | Inspect both config and data subdirectories        |
| `${XDG_DATA_HOME:-~/.local/share}/deepseek-harness/` (memory / note files) | `kind = semantic` or `reference`, `scope = user`   | Skip raw session stores and credentials            |
| `<repo>/.dsh/`, `<repo>/.deepseek-harness/`                                | `kind = semantic` or `feedback`, `scope = project` | Attach `--verify-path` when referencing repo files |

Every migrated memory receives `--tag migrated-from-dsh` and `--source dsh:<path>`.

## What to Migrate and What to Leave in Place

- **Migrate**: durable memory files and personal workflow notes stored under DSH config, data, `.dsh/`, and `.deepseek-harness/` directories.
- **Leave in place**: checked-in `<repo>/AGENTS.md`, `.agents/skills/`, provider relay configs (`cordis.patch.yml`, `config.yml`, `settings.json`), signing files, API keys, Cordis plugins, and session databases.

## Running the Migration

1. Install the bundled `memory-migrate` skill (see [Migrating Memories](index.md)).
2. In your target repository, invoke `/memory-migrate` and specify DeepSeek Harness (DSH).
3. Confirm the grouped plan, then verify the imported entries with `agent-memory list --tag migrated-from-dsh`.
