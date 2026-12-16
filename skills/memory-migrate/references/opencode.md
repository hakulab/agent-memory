# OpenCode Source Reference

Scan OpenCode XDG configuration, data directories, and workspace-local files for durable memories and instruction notes, then migrate them into `agent-memory`.

## Source Paths to Scan

Check user-global and project-local locations:

- **User-global configuration**:

  - `${XDG_CONFIG_HOME:-~/.config}/opencode/AGENTS.md`
  - `${XDG_CONFIG_HOME:-~/.config}/opencode/` (instruction and memory Markdown files, plus any paths referenced by `instructions` in `opencode.json`)

- **User-global data**:

  - `${XDG_DATA_HOME:-~/.local/share}/opencode/` (any stored memory or note files, skipping auth, cache, and database blobs unless explicitly requested)

- **Project-local**:

  - `<repo>/.opencode/` (memory or note Markdown files)
  - `<repo>/opencode.json` (read-only check for `instructions` file paths pointing to local notes)
  - `<repo>/AGENTS.md` (inspect only for context and leave checked-in team rules in place)

## Kind and Scope Mapping

| Source Artifact                                        | `agent-memory` `kind`   | Default `scope` | Notes                                                     |
| ------------------------------------------------------ | ----------------------- | --------------- | --------------------------------------------------------- |
| Global `AGENTS.md` or user instruction files           | `feedback` or `user`    | `user`          | Split distinct preferences into focused entries.          |
| Project-local `.opencode/` notes or local instructions | `project` or `feedback` | `project`       | Cite concrete repository paths in the body when relevant. |
| External dashboard, issue, or documentation pointers   | `reference`             | `project`       | Use `user` scope for cross-project references.            |

## What to Migrate and What to Leave in Place

- **Migrate**:

  - Durable user preferences, workflow corrections, and project notes from OpenCode config, data, and `.opencode/` directories

- **Skip or leave in place**:

  - Checked-in `<repo>/AGENTS.md` and shared project `opencode.json` files
  - Session transcripts under `storage/message/` and `storage/part/` (inspected read-only during Auto-Dream via `memory-dream`)
  - `node_modules/`, installed plugins, caches, and any provider credential or OAuth files under `${XDG_DATA_HOME:-~/.local/share}/opencode/`

## Provenance

Attach `--tag migrated-from-opencode` on every migrated entry, preserving any useful topic tags.
