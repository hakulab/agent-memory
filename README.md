# agent-memory

`agent-memory` is a local-first, harness-agnostic Rust memory and auto-dream engine for AI coding agents.

## Overview

Long-lived agent memory tends to accumulate append-only notes that drift out of date and bloat the context window. Periodic self-cleaning and refactoring is a core invariant of `dream` and `auto-dream`: the engine shrinks the store, merges duplicates, supersedes contradicted facts, prunes expired, stale, or one-off notes, and graduates mature durable rules into `AGENTS.md`, `agents.nix`, or plugins while keeping the `MEMORY.md` index under its cap.

## Development

See [AGENTS.md][agents] for repository conventions and verification commands.

## License

Copyright (c) 2026 [Hakula]. Licensed under the [MIT License][license].

[agents]: AGENTS.md
[Hakula]: https://hakula.xyz
[license]: LICENSE
