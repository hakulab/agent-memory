# Pi / OMP Source Reference

Scan Pi (`~/.pi/`) and Oh My Pi (`~/.omp/`) user-global and workspace-local directories for durable notes and personal rules, then migrate them into `agent-memory`.

## Source Paths to Scan

Check both user-global and project-local locations:

- **User-global directories**:

  - `~/.omp/agent/` (personal `AGENTS.md`, `SYSTEM.md`, and any memory or note Markdown files)
  - `~/.pi/agent/` (personal `AGENTS.md`, `SYSTEM.md`, and any memory or note Markdown files)

- **Project-local directories**:

  - `<repo>/.omp/`
  - `<repo>/.pi/`
  - `<repo>/.agents/` (personal notes or local memory files, skipping reusable `skills/` and checked-in shared prompts)

## Kind and Scope Mapping

| Source Artifact                                     | `agent-memory` `kind` | Default `scope` | Notes                                                                     |
| --------------------------------------------------- | --------------------- | --------------- | ------------------------------------------------------------------------- |
| Personal rules in `~/.omp/agent/` or `~/.pi/agent/` | `feedback` or `user`  | `user`          | Use `feedback` for behavioral corrections.                                |
| Project notes in `.omp/`, `.pi/`, or `.agents/`     | `project`             | `project`       | Use `reference` for links to external systems.                            |
| Time-bounded task or debugging notes                | `project`             | `project`       | Record absolute dates in the body so Auto-Dream can prune them once done. |

## What to Migrate and What to Leave in Place

- **Migrate**:

  - Durable memory files and personal workflow preferences under `~/.omp/agent/`, `~/.pi/agent/`, `.omp/`, `.pi/`, and `.agents/`

- **Skip or leave in place**:

  - `~/.omp/agent/sessions/`: inspect these session transcripts read-only during Auto-Dream via the `memory-dream` skill, and do not import raw transcripts directly as memories.
  - Checked-in repository `AGENTS.md`, `.agents/skills/`, and shared team configuration files: leave shared version-controlled instructions and reusable skills in place.
  - Extension source code, `node_modules/`, and provider credential files: skip code, dependencies, and secrets.

## Provenance

Attach `--tag migrated-from-pi` on every migrated entry, preserving any useful topic tags.
