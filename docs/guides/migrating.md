# Migrating Memories

`agent-memory` ships a self-contained, harness-agnostic migration skill (`skills/memory-migrate/`) so any coding agent can inspect existing memory stores, separate durable memories from checked-in team instructions and secrets, deduplicate against existing entries, and write confirmed memories through the `agent-memory` CLI or MCP tools.

## Model-Driven Migration

Real-world harness memory directories mix free-form Markdown notes, personal rules, project-local overrides, outdated reminders, and overlapping entries across multiple tools. A coding agent running `memory-migrate` assigns each note a [memory kind][Storage] and scope, filters out secrets and checked-in team rules, and presents a confirmation plan before mutating disk. Re-running the skill skips already-migrated entries and merges net-new updates incrementally.

## Installation

Install `memory-migrate` (alongside `memory-dream`) into your coding-agent harness via Nix, a GitHub release tarball, or a Git checkout following [Bundled Skills].

## Quick Start

1. Ensure `agent-memory` is on your `PATH` (or connected as an MCP server following [Integrations]).

2. Open your coding agent in the target repository and invoke `/memory-migrate` (or ask the agent to run the `memory-migrate` skill, naming the source harness if you want to migrate only one).

3. Review the **Create**, **Update**, **Skip**, and **Manual follow-up** plan, then confirm to write the memories.

4. Inspect the post-migration `agent-memory status` summary. Source files are left untouched for you to archive or delete when ready. To filter imported entries by harness:

   ```bash
   agent-memory list --tag migrated-from-<harness>
   ```

## Harness References

Detailed source paths, kind and scope mappings, and skip boundaries live in the bundled `memory-migrate` skill references:

- [Claude Code] — `~/.claude/projects/<encoded-cwd>/memory/`, path encoding, 1:1 `type` → `kind` mapping, and `CLAUDE.md`
- [Codex] — `~/.codex/AGENTS.md`, `AGENTS.override.md`, and `~/.codex/memories/`
- [OpenCode] — XDG OpenCode config and data directories, `.opencode/`, and `opencode.json`
- [Pi / OMP] — `~/.pi/agent/`, `~/.omp/agent/`, `.agents/`, and transcript separation
- [DSH (DeepSeek Harness)] — DSH config and data directories, `.dsh/`, `.deepseek-harness/`, and secret boundaries

[`agy`][agy] (Antigravity) stores durable rules in standard `AGENTS.md`, `GEMINI.md`, `rules/*.md`, and skills without a separate memory store, and [Oxide Code] (`ox`) uses `agent-memory` natively.

[agy]: https://antigravity.google
[Bundled Skills]: ../reference/integrations.md#bundled-skills
[Claude Code]: ../../skills/memory-migrate/references/claude-code.md
[Codex]: ../../skills/memory-migrate/references/codex.md
[DSH (DeepSeek Harness)]: ../../skills/memory-migrate/references/dsh.md
[Integrations]: ../reference/integrations.md#mcp-server
[OpenCode]: ../../skills/memory-migrate/references/opencode.md
[Oxide Code]: https://github.com/hakulab/oxide-code
[Pi / OMP]: ../../skills/memory-migrate/references/pi.md
[Storage]: ../reference/storage.md
