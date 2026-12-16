# Documentation

Documentation for `agent-memory` is organized into migration guides and exact reference specifications:

- **`guides/`**: Model-driven migration workflows using the bundled `memory-migrate` skill
- **`reference/`**: Specifications for the CLI, layered configuration, on-disk storage, and harness integrations

## Guides

| Document             | Topic                                                            |
| -------------------- | ---------------------------------------------------------------- |
| [Migrating Memories] | Model-driven migration workflow and per-harness reference guides |

## Reference

| Document        | Topic                                                                                      |
| --------------- | ------------------------------------------------------------------------------------------ |
| [CLI]           | Subcommands, global flags, filtering, dream preflight, and serve                           |
| [Configuration] | Layered TOML precedence, `[advisories]`, `[dream]`, `[[graduation.targets]]`, and env vars |
| [Storage]       | Project keys, directory layout, frontmatter schema, `MEMORY.md`, and FTS5                  |
| [Integrations]  | Native plugins, MCP server, lifecycle hooks, and bundled skills                            |

[CLI]: reference/cli.md
[Configuration]: reference/configuration.md
[Integrations]: reference/integrations.md
[Migrating Memories]: guides/migrating.md
[Storage]: reference/storage.md
