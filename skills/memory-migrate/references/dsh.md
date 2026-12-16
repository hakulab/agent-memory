# DSH (DeepSeek Harness) Source Reference

Scan DSH (DeepSeek Harness) user-global and workspace-local directories for durable notes, memory files, and personal instructions, then migrate them into `agent-memory`.

## Source Paths to Scan

Check both user-global and project-local paths (in the target workspace, or the current directory when unspecified):

- **User-global directories**:

  - `${XDG_CONFIG_HOME:-~/.config}/deepseek-harness/`
  - `${XDG_DATA_HOME:-~/.local/share}/deepseek-harness/`
  - `~/.dsh/`
  - `~/Library/Application Support/deepseek-harness/` (macOS, which stores both config and data under this directory)

- **Project-local**:

  - `<repo>/.dsh/`
  - `<repo>/.deepseek-harness/`
  - `<repo>/AGENTS.md` (inspect only for context and leave checked-in team rules in place)

## Kind and Scope Mapping

| Source Artifact                                           | `agent-memory` `kind`   | Default `scope` | Notes                                                     |
| --------------------------------------------------------- | ----------------------- | --------------- | --------------------------------------------------------- |
| User-global memory files or personal instruction notes    | `user` or `feedback`    | `user`          | Split independent preferences into separate memories.     |
| Project-local notes under `.dsh/` or `.deepseek-harness/` | `project` or `feedback` | `project`       | Cite concrete repository paths in the body when relevant. |
| External service, relay, or doc pointers (non-secret)     | `reference`             | `project`       | Never copy API keys, tokens, or signing secrets.          |

## What to Migrate and What to Leave in Place

- **Migrate**:

  - Durable memory notes and personal workflow guidance stored under DSH config, data, `.dsh/`, or `.deepseek-harness/` directories

- **Skip or leave in place**:

  - Checked-in `<repo>/AGENTS.md`, `.agents/skills/<name>/SKILL.md`, `~/.dsh/skills/`, and `<repo>/.dsh/skills/`
  - Session transcripts under `~/.dsh/sessions/` (inspected read-only during Auto-Dream via `memory-dream`)
  - Provider relay configs (`cordis.patch.yml`, `config.yml`, `settings.json`), signing files, API keys, tokens, Cordis plugins, and raw session databases

## Provenance

Attach `--tag migrated-from-dsh` on every migrated entry, preserving any useful topic tags.
