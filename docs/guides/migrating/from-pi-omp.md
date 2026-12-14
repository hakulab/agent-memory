# Migrating from Pi / OMP

Use the bundled `memory-migrate` skill to inspect Pi (`~/.pi/`) and Oh My Pi (`~/.omp/`) user-global and workspace-local directories and migrate durable memories into `agent-memory`.

## Source-to-`agent-memory` Mapping

| Pi / OMP Source                                   | `agent-memory` Target                               | Notes                                                |
| ------------------------------------------------- | --------------------------------------------------- | ---------------------------------------------------- |
| `~/.omp/agent/` (`AGENTS.md`, `SYSTEM.md`, notes) | `kind = feedback` or `semantic`, `scope = user`     | Split distinct durable habits into focused entries   |
| `~/.pi/agent/` (`AGENTS.md`, `SYSTEM.md`, notes)  | `kind = feedback` or `semantic`, `scope = user`     | Cross-project personal guidance                      |
| `<repo>/.omp/`, `<repo>/.pi/`                     | `kind = semantic` or `feedback`, `scope = project`  | Attach `--verify-path` when citing repository files  |
| `<repo>/.agents/` (local memory notes)            | `kind = semantic` or `reference`, `scope = project` | Skip `.agents/skills/` and checked-in shared prompts |

Every migrated memory receives `--tag migrated-from-pi-omp` and `--source pi-omp:<path>`.

## What to Migrate and What to Leave in Place

- **Migrate**: durable personal rules and project-local memory notes under `~/.omp/agent/`, `~/.pi/agent/`, `.omp/`, `.pi/`, and `.agents/`.
- **Leave in place**: `~/.omp/agent/sessions/` transcripts (inspected read-only during Auto-Dream via the `memory-dream` skill), checked-in repository `AGENTS.md`, reusable `.agents/skills/`, extension code, and provider credentials.

## Running the Migration

1. Install the bundled `memory-migrate` skill (see [Migrating Memories](index.md)).
2. In your target repository, invoke `/memory-migrate` and specify Pi / OMP.
3. Confirm the grouped plan, then verify the imported entries with `agent-memory list --tag migrated-from-pi-omp`.
