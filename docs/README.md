# Documentation

Documentation for `agent-memory` is organized into migration guides and exact reference specifications:

- **`guides/migrating/`**: Model-driven migration workflows using the bundled `memory-migrate` skill and per-harness mappings.
- **`reference/`**: Specifications for the CLI, layered configuration, on-disk storage, and harness integrations.

## Migration Guides

| Document                                | Topic                                                                       |
| --------------------------------------- | --------------------------------------------------------------------------- |
| [Migrating Memories]                    | Installing the bundled `memory-migrate` skill and running migrations        |
| [Migrating from Claude Code]            | Auto-memory files, path encoding, frontmatter mapping, and `CLAUDE.md`      |
| [Migrating from Pi / OMP]               | `~/.omp/agent/`, `~/.pi/agent/`, `.agents/`, and transcript boundaries      |
| [Migrating from Codex]                  | `~/.codex/AGENTS.md`, `AGENTS.override.md`, and `~/.codex/memories/`        |
| [Migrating from OpenCode]               | XDG OpenCode config and data directories, `.opencode/`, and `opencode.json` |
| [Migrating from DeepSeek Harness (DSH)] | DSH config and data paths, `.dsh/`, `.deepseek-harness/`, and secret safety |
| [Migrating from Legacy `ox` Memory]     | Moving pre-plugin `ox` memories to `agent-memory` and `ox-plugin-memory`    |

## Reference

| Document        | Topic                                                                          |
| --------------- | ------------------------------------------------------------------------------ |
| [CLI]           | Subcommands, global flags, filtering, verification, dream preflight, and serve |
| [Configuration] | Layered TOML precedence, `[dream]`, `[[graduation.targets]]`, and env vars     |
| [Storage]       | Project keys, directory layout, frontmatter schema, `MEMORY.md`, and FTS5      |
| [Integrations]  | MCP server, `oxide-code` plugin, lifecycle hooks, and transcript scanners      |

[CLI]: reference/cli.md
[Configuration]: reference/configuration.md
[Integrations]: reference/integrations.md
[Migrating from Claude Code]: guides/migrating/from-claude-code.md
[Migrating from Codex]: guides/migrating/from-codex.md
[Migrating from DeepSeek Harness (DSH)]: guides/migrating/from-dsh.md
[Migrating from Legacy `ox` Memory]: guides/migrating/from-ox-legacy.md
[Migrating from OpenCode]: guides/migrating/from-opencode.md
[Migrating from Pi / OMP]: guides/migrating/from-pi-omp.md
[Migrating Memories]: guides/migrating/index.md
[Storage]: reference/storage.md
