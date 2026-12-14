# Migrating Memories

`agent-memory` ships a self-contained, harness-agnostic migration skill (`skills/memory-migrate/`) so any coding agent can inspect existing memory stores, separate durable memories from checked-in team instructions and secrets, deduplicate against existing entries, and write confirmed memories through the `agent-memory` CLI or MCP tools.

## Model-Driven Migration

Real-world harness memory directories mix free-form Markdown notes, personal rules, project-local overrides, stale reminders, and overlapping entries across multiple tools. A coding agent running `memory-migrate` assigns each note a [memory kind][Storage] and scope, extracts `--verify-path` and `--verify-symbol` targets from repository references, filters out secrets and checked-in team rules, and presents a confirmation plan before mutating disk. Re-running the skill skips already-migrated entries and merges net-new updates incrementally.

## Installation

Install `memory-migrate` alongside `memory-dream` into your coding-agent harness via Nix, a GitHub release tarball, or a Git checkout following [Bundled Skills].

## Quick Start

1. Ensure `agent-memory` is on your `PATH`, or configure it as an MCP server following [Integrations].

2. Open your coding agent in the target repository and invoke `/memory-migrate`, or ask the agent to run the `memory-migrate` skill and name the source harness if you want to migrate only one.

3. Review the **Create**, **Update / Supersede**, **Skip**, and **Manual follow-up** plan, then confirm to write the memories.

4. Inspect verification results, store status, or imported entries after migration:

   ```bash
   agent-memory verify
   agent-memory status
   agent-memory list --tag migrated-from-<harness>
   ```

   Source files are left untouched for you to archive or delete when ready.

## Harness References

Detailed source paths, kind and scope mappings, and skip boundaries live in the bundled `memory-migrate` skill references:

- [Claude Code] — `~/.claude/projects/<encoded-cwd>/memory/`, path encoding, 1:1 `type` → `kind` mapping, and `CLAUDE.md`
- [Codex] — `~/.codex/AGENTS.md`, `AGENTS.override.md`, and `~/.codex/memories/`
- [OpenCode] — XDG OpenCode config and data directories, `.opencode/`, and `opencode.json`
- [Pi / OMP] — `~/.omp/agent/`, `~/.pi/agent/`, `.agents/`, and transcript separation
- [DeepSeek Harness (DSH)] — DSH config and data directories, `.dsh/`, `.deepseek-harness/`, and secret boundaries

[Bundled Skills]: ../reference/integrations.md#bundled-skills
[Claude Code]: ../../skills/memory-migrate/references/claude-code.md
[Codex]: ../../skills/memory-migrate/references/codex.md
[DeepSeek Harness (DSH)]: ../../skills/memory-migrate/references/dsh.md
[Integrations]: ../reference/integrations.md#mcp-server
[OpenCode]: ../../skills/memory-migrate/references/opencode.md
[Pi / OMP]: ../../skills/memory-migrate/references/pi.md
[Storage]: ../reference/storage.md
