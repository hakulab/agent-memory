# DeepSeek Harness (DSH) Source Reference

Scan DeepSeek Harness (`DSH`) user-global and workspace-local directories for durable notes, memory files, and personal instructions, then migrate them into `agent-memory`.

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

| Source Artifact                                           | `agent-memory` `kind`    | Default `scope` | Notes                                                |
| --------------------------------------------------------- | ------------------------ | --------------- | ---------------------------------------------------- |
| User-global memory files or personal instruction notes    | `semantic` or `feedback` | `user`          | Split independent preferences into separate memories |
| Project-local notes under `.dsh/` or `.deepseek-harness/` | `semantic` or `feedback` | `project`       | Attach `--verify-path` when referencing repo files   |
| External service, relay, or doc pointers (non-secret)     | `reference`              | `project`       | Never copy API keys, tokens, or signing secrets      |

## What to Migrate and What to Leave in Place

- **Migrate**:

  - Durable memory notes and personal workflow guidance stored under DSH config, data, `.dsh/`, or `.deepseek-harness/` directories.

- **Skip or leave in place**:

  - Checked-in `<repo>/AGENTS.md` and `.agents/skills/<name>/SKILL.md`.
  - Provider relay configs (`cordis.patch.yml`, `config.yml`, `settings.json`), signing files, API keys, tokens, Cordis plugins, and raw session databases.

## Provenance

Attach these flags on every migrated entry:

- `--tag migrated-from-dsh`
- `--source dsh:<path>` (use `~` for `$HOME` prefixes, for example `dsh:~/.config/deepseek-harness/memory/notes.md`)
