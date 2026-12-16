# Pi / OMP Source Reference

Scan Pi (`~/.pi/`) and Oh My Pi (`~/.omp/`) user-global and workspace-local directories for durable notes and personal rules, then migrate them into `agent-memory`.

## Source Paths to Scan

Check both user-global and project-local locations:

- **User-global directories**:

  - `~/.pi/agent/` (personal `AGENTS.md`, `SYSTEM.md`, and any memory or note Markdown files)
  - `~/.omp/agent/` (personal `AGENTS.md`, `SYSTEM.md`, and any memory or note Markdown files)

- **Project-local directories**:

  - `<repo>/.pi/`
  - `<repo>/.omp/`
  - `<repo>/.agents/` (personal notes or local memory files, skipping reusable `skills/` and checked-in shared prompts)

## Kind and Scope Mapping

| Source Artifact                                     | `agent-memory` `kind` | Default `scope` | Notes                                                                     |
| --------------------------------------------------- | --------------------- | --------------- | ------------------------------------------------------------------------- |
| Personal rules in `~/.pi/agent/` or `~/.omp/agent/` | `feedback` or `user`  | `user`          | Use `feedback` for behavioral corrections.                                |
| Project notes in `.pi/`, `.omp/`, or `.agents/`     | `project`             | `project`       | Use `reference` for links to external systems.                            |
| Time-bounded task or debugging notes                | `project`             | `project`       | Record absolute dates in the body so Auto-Dream can prune them once done. |

## What to Migrate and What to Leave in Place

- **Migrate**:

  - Durable memory files and personal workflow preferences under `~/.pi/agent/`, `~/.omp/agent/`, `.pi/`, `.omp/`, and `.agents/`

- **Skip or leave in place**:

  - Session transcripts under `~/.pi/agent/sessions/` and `~/.omp/agent/sessions/` (inspected read-only during Auto-Dream via `memory-dream`)
  - Checked-in repository `AGENTS.md`, `.agents/skills/`, and shared team configuration files
  - Extension source code, `node_modules/`, and provider credential files

## Provenance

Attach `--tag migrated-from-pi` on every migrated entry, preserving any useful topic tags.
