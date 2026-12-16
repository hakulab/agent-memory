# Configuration Reference

`agent-memory` loads layered TOML configuration for soft size advisories, dream consolidation thresholds, and memory graduation targets. Defaults and validation rules live in [`config.rs`][config-rs].

## Layer Precedence

Configuration layers load in ascending precedence order (later layers override earlier ones):

1. Built-in defaults in [`config.rs`][config-rs]
2. User global config: `$XDG_CONFIG_HOME/agent-memory/config.toml`
3. Project store config: `<project-store>/config.toml`

Missing files are ignored. Partial overlays merge `[advisories]` and `[dream]` keys individually. Entries in `[[graduation.targets]]` merge across layers by case-insensitive `name`: a matching `name` overrides the earlier target in place, and new target names append in layer order. Setting `targets = []` under `[graduation]` clears inherited targets from earlier layers (including built-in defaults). Unknown configuration keys and duplicate target names within a single config file are rejected.

## `[advisories]`

Controls soft size advisory thresholds evaluated symmetrically across both project and user scopes. Advisories surface in `agent-memory status`, the [Oxide Code] plugin's `/memory status` command, and `agent-memory dream --preflight` without truncating `MEMORY.md` or rejecting writes. Setting any key to `0` disables that advisory:

| Key               | Type      | Default | Description                                                     |
| ----------------- | --------- | ------- | --------------------------------------------------------------- |
| `index_max_lines` | `integer` | `150`   | Maximum `MEMORY.md` line count before flagging a size advisory  |
| `index_max_bytes` | `integer` | `8192`  | Maximum `MEMORY.md` UTF-8 byte size before flagging an advisory |
| `topic_max_bytes` | `integer` | `8192`  | Maximum topic file UTF-8 byte size before flagging an advisory  |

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
| `name`        | `string`  | Required   | Unique identifier for the target                                                        |
| `when`        | `string`  | Required   | Criteria describing which memories qualify for this destination                         |
| `destination` | `string`  | Required   | Target file path or description where promoted rules should land                        |
| `delivery`    | `string`  | `proposal` | Delivery mode (`proposal`, `pr`, or `direct`) recorded in `dream --preflight` telemetry |
| `auto_merge`  | `boolean` | `false`    | Automatic merge after review and CI pass, valid only when `delivery = "pr"`             |

Validation rejects empty `name`, `when`, or `destination` values, case-insensitive duplicate target names within a single config file, and `auto_merge = true` when `delivery` is not `"pr"`.

### Delivery Policies

Each target's `delivery` and `auto_merge` fields control how `memory-dream` promotes qualifying memories and are surfaced in `agent-memory dream --preflight` telemetry:

- `proposal` (default): stay read-only and report candidates in the summary without modifying repository files.
- `pr` with `auto_merge = false` (default): open a pull request targeting the destination file and wait for user approval.
- `pr` with `auto_merge = true`: open a pull request targeting the destination file and merge it automatically once review and CI pass.
- `direct`: edit the destination file directly.

Built-in defaults in [`config.rs`][config-rs] define `repo` and `global` targets using `delivery = "proposal"`, so repository files stay untouched unless a user explicitly configures `pr` or `direct`.

### Example Override

```toml
[advisories]
index_max_lines = 200
topic_max_bytes = 0

[dream]
min_sessions = 10

[[graduation.targets]]
name = "docs"
when = "Stable repository conventions or architectural decisions."
destination = "AGENTS.md"
delivery = "pr"
auto_merge = true
```

## Environment Variables

| Variable                 | Effect                                                                                |
| ------------------------ | ------------------------------------------------------------------------------------- |
| `XDG_DATA_HOME`          | Base data directory for memory stores (defaults to `$HOME/.local/share`)              |
| `XDG_CACHE_HOME`         | Base cache directory for SQLite search indexes (defaults to `$HOME/.cache`)           |
| `XDG_CONFIG_HOME`        | Base config directory for `agent-memory/config.toml` (defaults to `$HOME/.config`)    |
| `HOME`                   | Fallback root for XDG data, cache, and config paths                                   |
| `AGENT_MEMORY_DIR`       | Explicit project store directory override (bypasses automatic project-key resolution) |
| `AGENT_MEMORY_CACHE_DIR` | Explicit cache root override for `<project-key>/index.sqlite`                         |

[config-rs]: ../../crates/agent-memory/src/config.rs
[Oxide Code]: https://github.com/hakulab/oxide-code
