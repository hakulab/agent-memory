# Legacy `ox` Memory Source Reference

Scan legacy built-in `ox` (`oxide-code`) memory files created before `ox-plugin-memory` moved persistent memory into `agent-memory`. Migrating these entries into `agent-memory` makes them available to `ox-plugin-memory` via `prompt/sections` and `/memory` as well as to other harnesses over MCP and the CLI.

## Source Paths to Scan

Check user-global and project-local `ox` directories for legacy memory files:

- **User-global data**:

  - `${XDG_DATA_HOME:-~/.local/share}/ox/` (legacy per-project or user memory directories and Markdown notes, excluding `sessions.db`)

- **User-global configuration**:

  - `${XDG_CONFIG_HOME:-~/.config}/ox/` (personal memory notes or ad-hoc prompt notes, leaving `config.toml`, `config.d/*.toml`, and `skills/` in place)

- **Project-local**:

  - `<repo>/.ox/` (legacy memory files or local notes, leaving `config.toml`, `mcp.toml`, `mcp.json`, and checked-in `prompts/*.md` in place)

## Kind and Scope Mapping

| Source Artifact                             | `agent-memory` `kind`    | Default `scope` | Notes                                                   |
| ------------------------------------------- | ------------------------ | --------------- | ------------------------------------------------------- |
| Legacy user-level `ox` memory notes         | `semantic` or `feedback` | `user`          | Served in both trusted and untrusted `ox` workspaces    |
| Legacy project-level `ox` memory notes      | `semantic` or `feedback` | `project`       | Served in trusted `ox` workspaces via `prompt/sections` |
| External documentation or system pointers   | `reference`              | `project`       | Use `user` scope for cross-project references           |
| Time-bounded investigation or handoff notes | `episodic`               | `project`       | Attach `--ttl` (such as `14d` or `30d`)                 |

## What to Migrate and What to Leave in Place

- **Migrate**:

  - Durable memory notes from legacy `${XDG_DATA_HOME:-~/.local/share}/ox/`, `${XDG_CONFIG_HOME:-~/.config}/ox/`, and `<repo>/.ox/` memory directories.

- **Skip or leave in place**:

  - `${XDG_DATA_HOME:-~/.local/share}/ox/sessions.db`: inspect `sessions.db` read-only during Auto-Dream via the `memory-dream` skill, and do not import raw session transcripts as memories.
  - `ox` configuration (`config.toml`, `config.d/*.toml`, `mcp.toml`, `trusted.toml`), skills, and checked-in `.ox/prompts/*.md` or `AGENTS.md`.
  - Any `api_key_file` targets or credential files.

## Provenance

Attach these flags on every migrated entry:

- `--tag migrated-from-ox-legacy`
- `--source ox-legacy:<path>` (use `~` for `$HOME` prefixes, for example `ox-legacy:~/.local/share/ox/memory/notes.md`)
