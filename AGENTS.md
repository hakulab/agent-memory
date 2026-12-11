# AGENTS.md: agent-memory

`agent-memory` is a local-first, harness-agnostic Rust memory and auto-dream engine for AI coding agents. This file adds repository-specific pointers on top of the shared instructions in `devkit` and `agents.nix`.

## Verification

Run after implementation and before review:

```bash
nix develop -c run-hooks                          # Format, spelling, and Clippy across all targets
cargo test                                        # Run tests
cargo clippy --all-targets                        # Lint all targets
cargo doc --no-deps                               # Check rustdoc lints
cargo llvm-cov --workspace --show-missing-lines   # Check test coverage
cargo deny check                                  # Check dependencies when Cargo.toml or Cargo.lock changes
nix build                                         # Build the Nix package
```
