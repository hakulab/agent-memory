# agent-memory

[![CI](https://github.com/hakulab/agent-memory/actions/workflows/ci.yml/badge.svg)][ci]
[![Coverage](https://codecov.io/gh/hakulab/agent-memory/graph/badge.svg)][codecov]
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)][license]

`agent-memory` is a local-first, harness-agnostic Rust memory and auto-dream engine for AI coding agents.

> [!NOTE]
> `agent-memory` is in early development. The Markdown single-source-of-truth store and derived SQLite FTS5 search index are implemented, while the CLI subcommands and `dream` / `auto-dream` consolidation workflows are planned.

## Overview

Long-lived agent memory tends to accumulate append-only notes that drift out of date and bloat the context window. Today, `agent-memory` provides a Markdown store with YAML frontmatter, a bounded `MEMORY.md` index, project-key resolution, and a rebuildable SQLite FTS5 search cache. Planned `dream` and `auto-dream` workflows will build on this foundation to merge duplicates, supersede contradicted facts, prune expired or stale notes, and graduate durable rules into `AGENTS.md`, skills, or plugins.

## Development

[`AGENTS.md`][agents] is the contributor entry point for both people and coding agents.

## License

Copyright (c) 2026 [Hakula]. Licensed under the [MIT License][license].

[agents]: AGENTS.md
[ci]: https://github.com/hakulab/agent-memory/actions/workflows/ci.yml
[codecov]: https://codecov.io/gh/hakulab/agent-memory
[Hakula]: https://hakula.xyz
[license]: LICENSE
