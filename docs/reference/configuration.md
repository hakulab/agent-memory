# Configuration Reference

`agent-memory` loads layered TOML configuration for dream consolidation thresholds and memory graduation targets. Defaults and validation rules live in [`config.rs`][config-rs].

## Layer Precedence

Configuration layers load in ascending precedence order (later layers override earlier ones):

1. Built-in defaults in [`config.rs`][config-rs].
2. User global config: `$XDG_CONFIG_HOME/agent-memory/config.toml` (falling back to `$HOME/.config/agent-memory/config.toml`).
3. Project store config: `<project-store>/config.toml`.
4. Repository config: `<repo-root>/.agent-memory.toml`.

Missing files are ignored. Partial overlays merge `[dream]` keys individually, while any layer that defines `[[graduation.targets]]` replaces the entire target list from lower layers.

## `[dream]`

Controls auto-dream gate thresholds and pre-consolidation backup retention:

| Key                  | Type      | Default | Description                                                    |
| -------------------- | --------- | ------- | -------------------------------------------------------------- |
| `min_interval_hours` | `integer` | `24`    | Minimum hours elapsed since the last consolidation.            |
| `min_sessions`       | `integer` | `5`     | Minimum completed sessions since the last consolidation.       |
| `backup_keep`        | `integer` | `5`     | Number of rolling pre-consolidation backup snapshots retained. |

## `[[graduation.targets]]`

Defines ordered destinations consulted when promoting mature memories out of the memory store into permanent documentation or configuration:

| Field         | Type     | Default    | Description                                                                                       |
| ------------- | -------- | ---------- | ------------------------------------------------------------------------------------------------- |
| `name`        | `string` | Required   | Unique identifier for the target (case-insensitive uniqueness enforced).                          |
| `when`        | `string` | Required   | Criteria describing which memories qualify for this destination.                                  |
| `destination` | `string` | Required   | Target file path or description where promoted rules should land.                                 |
| `delivery`    | `string` | `proposal` | Intended delivery mode (`proposal`, `pr`, or `direct`) recorded in `dream --preflight` telemetry. |

Validation rejects empty `name`, `when`, or `destination` values as well as case-insensitive duplicate target names.

### Delivery Policies

Each target's `delivery` field records the intended promotion workflow in the telemetry emitted by `agent-memory dream --preflight`:

- `proposal`: report the suggested promotion to the user without editing destination files.
- `pr`: mark the target for a follow-up branch and pull request against the target repository.
- `direct`: mark the target for a direct file edit in a follow-up step.

Unattended `memory-dream` consolidation passes keep Git repositories read-only regardless of `delivery` (never editing repository files, creating branches, or pushing automatically) and report qualifying graduation candidates with their configured destination and `delivery` mode in the final summary for follow-up.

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

| Variable                 | Effect                                                                                 |
| ------------------------ | -------------------------------------------------------------------------------------- |
| `XDG_DATA_HOME`          | Base data directory for memory stores (defaults to `$HOME/.local/share`).              |
| `XDG_CACHE_HOME`         | Base cache directory for SQLite search indexes (defaults to `$HOME/.cache`).           |
| `XDG_CONFIG_HOME`        | Base config directory for `agent-memory/config.toml` (defaults to `$HOME/.config`).    |
| `HOME`                   | Fallback root for XDG data, cache, and config paths.                                   |
| `AGENT_MEMORY_DIR`       | Explicit project store directory override (bypasses automatic project-key resolution). |
| `AGENT_MEMORY_CACHE_DIR` | Explicit cache root override for `<project-key>/index.sqlite`.                         |

[config-rs]: ../../crates/agent-memory/src/config.rs
