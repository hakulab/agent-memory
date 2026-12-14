# Migrating from Legacy `ox` Memory

Use the bundled `memory-migrate` skill to move legacy built-in `ox` (`oxide-code`) memory files created before `ox-plugin-memory` into `agent-memory`. Once migrated, `ox-plugin-memory` serves those memories via `prompt/sections` and `/memory` while other harnesses can share them over MCP and the CLI.

## Source-to-`agent-memory` Mapping

| Legacy `ox` Source                                          | `agent-memory` Target                                        | Notes                                                      |
| ----------------------------------------------------------- | ------------------------------------------------------------ | ---------------------------------------------------------- |
| `${XDG_DATA_HOME:-~/.local/share}/ox/` (legacy memory dirs) | `kind = semantic` or `feedback`, `scope = project` or `user` | Match scope to whether the note is repo-specific or global |
| `${XDG_CONFIG_HOME:-~/.config}/ox/` (personal memory notes) | `kind = feedback` or `semantic`, `scope = user`              | Served in both trusted and untrusted `ox` workspaces       |
| `<repo>/.ox/` (legacy project memory notes)                 | `kind = semantic` or `feedback`, `scope = project`           | Served in trusted `ox` workspaces via `prompt/sections`    |

Every migrated memory receives `--tag migrated-from-ox-legacy` and `--source ox-legacy:<path>`.

## What to Migrate and What to Leave in Place

- **Migrate**: durable memory notes from legacy `${XDG_DATA_HOME:-~/.local/share}/ox/`, `${XDG_CONFIG_HOME:-~/.config}/ox/`, and `<repo>/.ox/` memory directories.
- **Leave in place**: `${XDG_DATA_HOME:-~/.local/share}/ox/sessions.db` (inspected read-only during Auto-Dream via the `memory-dream` skill), `ox` configuration (`config.toml`, `config.d/*.toml`, `mcp.toml`, `trusted.toml`), skills, checked-in `.ox/prompts/*.md`, `AGENTS.md`, and any `api_key_file` targets.

## Running the Migration

1. Configure `ox-plugin-memory` in `oxide-code` (see [Integrations](../../reference/integrations.md)) and install the bundled `memory-migrate` skill (see [Migrating Memories](index.md)).
2. In your target repository, invoke `/memory-migrate` and specify legacy `ox` memory.
3. Confirm the grouped plan, then verify with `agent-memory list --tag migrated-from-ox-legacy` or `/memory list` inside `ox`.
