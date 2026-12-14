# Codex Source Reference

Scan Codex user-global instructions, overrides, and memory directories, then migrate durable personal and project-local memories into `agent-memory`.

## Source Paths to Scan

Check both user-global and project-local locations:

- **User-global**:

  - `~/.codex/AGENTS.md`
  - `~/.codex/AGENTS.override.md`
  - `~/.codex/memories/` (if present)

- **Project-local**:

  - `<repo>/AGENTS.override.md`
  - `<repo>/.codex/` (local memory or note files, skipping auth or config files)
  - `<repo>/AGENTS.md` (inspect only for context and leave shared checked-in team rules in place)

## Kind and Scope Mapping

| Source Artifact                            | `agent-memory` `kind`    | Default `scope` | Notes                                                    |
| ------------------------------------------ | ------------------------ | --------------- | -------------------------------------------------------- |
| `~/.codex/memories/*.md`                   | `semantic`               | `user`          | Use `project` when the note is specific to one repo      |
| `~/.codex/AGENTS.md`, `AGENTS.override.md` | `feedback` or `semantic` | `user`          | Split distinct durable preferences into focused memories |
| `<repo>/AGENTS.override.md`, `.codex/`     | `feedback` or `semantic` | `project`       | Capture local overrides and repository-specific habits   |
| External tool or URL pointers              | `reference`              | `project`       | Use `user` when the reference applies across repos       |

## What to Migrate and What to Leave in Place

- **Migrate**:

  - Durable notes from `~/.codex/memories/` and personal guidance from `~/.codex/AGENTS.md`, `~/.codex/AGENTS.override.md`, and `<repo>/AGENTS.override.md`.

- **Skip or leave in place**:

  - Checked-in `<repo>/AGENTS.md`: keep shared repository instructions in place as the version-controlled source of truth.
  - `~/.codex/sessions/`: inspect Codex session transcripts read-only during Auto-Dream via the `memory-dream` skill, and do not import raw transcripts as memories.
  - `~/.codex/auth.json`, `~/.codex/config.toml`, and any token or credential files.

## Provenance

Attach these flags on every migrated entry:

- `--tag migrated-from-codex`
- `--source codex:<path>` (use `~` for `$HOME` prefixes, for example `codex:~/.codex/AGENTS.override.md`)
