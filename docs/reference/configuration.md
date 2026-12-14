# Configuration Reference

`agent-memory` loads layered TOML configuration for dream consolidation thresholds and memory graduation targets. Defaults and validation rules live in [`config.rs`][config-rs].

## Layer Precedence

Configuration layers load in ascending precedence order, with later layers overriding earlier ones:

1. Built-in defaults in [`config.rs`][config-rs]
2. User global config at `$XDG_CONFIG_HOME/agent-memory/config.toml`, falling back to `$HOME/.config/agent-memory/config.toml`
3. Project store config at `<project-store>/config.toml`
4. Repository config at `<repo-root>/.agent-memory.toml`

Missing files are ignored. Partial overlays merge `[dream]` keys individually, while any layer that defines `[[graduation.targets]]` replaces the entire target list from lower layers.

## `[dream]`

Controls auto-dream gate thresholds and pre-consolidation backup retention:

| Key                  | Type      | Default | Description                                                   |
| -------------------- | --------- | ------- | ------------------------------------------------------------- |
| `min_interval_hours` | `integer` | `24`    | Minimum hours elapsed since the last consolidation            |
| `min_sessions`       | `integer` | `5`     | Minimum completed sessions since the last consolidation       |
| `backup_keep`        | `integer` | `5`     | Number of rolling pre-consolidation backup snapshots retained |

## `[[graduation.targets]]`

Defines ordered destinations consulted when promoting mature memories out of the memory store into permanent documentation or configuration:

| Field         | Type      | Default    | Description                                                                             |
| ------------- | --------- | ---------- | --------------------------------------------------------------------------------------- |
| `name`        | `string`  | Required   | Unique case-insensitive identifier for the target                                       |
| `when`        | `string`  | Required   | Criteria describing which memories qualify for this destination                         |
| `destination` | `string`  | Required   | Target file path or description where promoted rules should land                        |
| `delivery`    | `string`  | `proposal` | Delivery mode (`proposal`, `pr`, or `direct`) recorded in `dream --preflight` telemetry |
| `auto_merge`  | `boolean` | `false`    | Automatic merge after review and CI pass, valid only when `delivery = "pr"`             |

Validation rejects empty `name`, `when`, or `destination` values, case-insensitive duplicate target names, and `auto_merge = true` when `delivery` is not `"pr"`.

### Delivery Policies

Each target's `delivery` and `auto_merge` fields control how `memory-dream` promotes qualifying memories and are surfaced in `agent-memory dream --preflight` telemetry:

- `proposal` (default): stay read-only and report candidates in the summary without modifying repository files.
- `pr` with `auto_merge = false` (default): open a pull request targeting the destination file and wait for user approval.
- `pr` with `auto_merge = true`: open a pull request targeting the destination file and merge it automatically once review and CI pass.
- `direct`: edit the destination file directly.

Built-in defaults use `delivery = "proposal"` so repository files remain untouched unless a user or repository explicitly configures `pr` or `direct`.

### Built-In Defaults

```toml
[dream]
min_interval_hours = 24
min_sessions = 5
backup_keep = 5

[[graduation.targets]]
name = "repo"
when = "Project-specific conventions, build workflows, or architectural decisions that apply to every contributor in this repository."
destination = "AGENTS.md or project documentation in the current repository"
delivery = "proposal"

[[graduation.targets]]
name = "global"
when = "Cross-project habits, tool preferences, or workflow rules that apply across multiple repositories."
destination = "User-level agent instructions or shared configuration"
delivery = "proposal"
```

## Environment Variables

| Variable                 | Effect                                                                               |
| ------------------------ | ------------------------------------------------------------------------------------ |
| `XDG_DATA_HOME`          | Base data directory for memory stores, defaulting to `$HOME/.local/share`            |
| `XDG_CACHE_HOME`         | Base cache directory for SQLite search indexes, defaulting to `$HOME/.cache`         |
| `XDG_CONFIG_HOME`        | Base config directory for `agent-memory/config.toml`, defaulting to `$HOME/.config`  |
| `HOME`                   | Fallback root for XDG data, cache, and config paths                                  |
| `AGENT_MEMORY_DIR`       | Explicit project store directory override bypassing automatic project-key resolution |
| `AGENT_MEMORY_CACHE_DIR` | Explicit cache root override for `<project-key>/index.sqlite`                        |

[config-rs]: ../../crates/agent-memory/src/config.rs
