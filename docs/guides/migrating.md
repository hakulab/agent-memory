# Migrating Memories into `agent-memory`

`agent-memory` ships a self-contained, harness-agnostic migration skill (`skills/memory-migrate/`) so any coding agent can inspect existing memory stores, separate durable memories from checked-in team instructions and secrets, deduplicate against existing entries, and write confirmed memories through the `agent-memory` CLI or MCP tools.

## Why Model-Driven Migration

Real-world harness memory directories mix free-form Markdown notes, personal rules, project-local overrides, stale reminders, and overlapping entries across multiple tools. A coding agent running `memory-migrate` classifies each note into `user`, `feedback`, `project`, or `reference`, assigns `project` or `user` scope, extracts `--verify-path` and `--verify-symbol` targets from repository references, filters out secrets and checked-in team rules, and presents a confirmation plan before mutating disk. Re-running the skill skips already-migrated entries and merges net-new updates incrementally.

## Installing the Bundled `memory-migrate` Skill

`skills/memory-migrate/` is self-contained (all links stay inside the directory), so copying or symlinking it into any harness's skills directory works from any workspace.

### Harness Skill Directories

| Harness                | User-Global Skills Directory                                                | Project-Local Skills Directory                                 |
| ---------------------- | --------------------------------------------------------------------------- | -------------------------------------------------------------- |
| Claude Code            | `~/.claude/skills/memory-migrate`                                           | `.claude/skills/memory-migrate`                                |
| Codex                  | `~/.codex/skills/memory-migrate`                                            | `.agents/skills/memory-migrate`                                |
| Pi / OMP               | `~/.omp/agent/skills/memory-migrate` or `~/.pi/agent/skills/memory-migrate` | `.agents/skills/memory-migrate`                                |
| OpenCode               | `${XDG_CONFIG_HOME:-~/.config}/opencode/skills/memory-migrate`              | `.opencode/skills/memory-migrate`                              |
| DeepSeek Harness (DSH) | `${XDG_CONFIG_HOME:-~/.config}/deepseek-harness/skills/memory-migrate`      | `.agents/skills/memory-migrate`                                |
| `oxide-code` (`ox`)    | `${XDG_CONFIG_HOME:-~/.config}/ox/skills/memory-migrate`                    | `.agents/skills/memory-migrate` or `.ox/skills/memory-migrate` |

### From Nix

Both `packages.${system}.default` (full `agent-memory` package) and `packages.${system}.skills` (skills-only derivation) install the skill at `$out/share/agent-memory/skills/memory-migrate`.

With Home Manager, link the skill into one or more harnesses declaratively:

```nix
{ inputs, pkgs, ... }:
let
  memorySkills = inputs.agent-memory.packages.${pkgs.stdenv.hostPlatform.system}.skills;
  migrateSkill = "${memorySkills}/share/agent-memory/skills/memory-migrate";
in
{
  # XDG-based harnesses (oxide-code, OpenCode, DSH)
  xdg.configFile."ox/skills/memory-migrate".source = migrateSkill;
  xdg.configFile."opencode/skills/memory-migrate".source = migrateSkill;
  xdg.configFile."deepseek-harness/skills/memory-migrate".source = migrateSkill;

  # Home-directory harnesses (Claude Code, Codex, OMP)
  home.file.".claude/skills/memory-migrate".source = migrateSkill;
  home.file.".codex/skills/memory-migrate".source = migrateSkill;
  home.file.".omp/agent/skills/memory-migrate".source = migrateSkill;

  # Or expose under XDG data for manual linking
  xdg.dataFile."agent-memory/skills/memory-migrate".source = migrateSkill;
}
```

### From Homebrew or a Release Tarball

Homebrew installs the skill under `$(brew --prefix agent-memory)/share/agent-memory/skills/memory-migrate`, and extracted GitHub release tarballs contain `skills/memory-migrate/`. Symlink or copy it into your harness's skills directory:

```bash
# Homebrew example (symlink into Claude Code and ox)
SKILL_SRC="$(brew --prefix agent-memory)/share/agent-memory/skills/memory-migrate"
mkdir -p ~/.claude/skills "${XDG_CONFIG_HOME:-$HOME/.config}/ox/skills"
ln -sfn "$SKILL_SRC" ~/.claude/skills/memory-migrate
ln -sfn "$SKILL_SRC" "${XDG_CONFIG_HOME:-$HOME/.config}/ox/skills/memory-migrate"

# Extracted release tarball example (copy into Codex)
mkdir -p ~/.codex/skills
cp -R ./skills/memory-migrate ~/.codex/skills/memory-migrate
```

### From a Git Checkout

Clone or use an existing checkout of `agent-memory` and symlink or copy `skills/memory-migrate`:

```bash
REPO="/path/to/agent-memory"

# Claude Code
mkdir -p ~/.claude/skills
ln -sfn "$REPO/skills/memory-migrate" ~/.claude/skills/memory-migrate

# Codex
mkdir -p ~/.codex/skills
ln -sfn "$REPO/skills/memory-migrate" ~/.codex/skills/memory-migrate

# Pi / OMP
mkdir -p ~/.omp/agent/skills
ln -sfn "$REPO/skills/memory-migrate" ~/.omp/agent/skills/memory-migrate

# OpenCode
mkdir -p "${XDG_CONFIG_HOME:-$HOME/.config}/opencode/skills"
ln -sfn "$REPO/skills/memory-migrate" "${XDG_CONFIG_HOME:-$HOME/.config}/opencode/skills/memory-migrate"

# DeepSeek Harness (DSH)
mkdir -p "${XDG_CONFIG_HOME:-$HOME/.config}/deepseek-harness/skills"
ln -sfn "$REPO/skills/memory-migrate" "${XDG_CONFIG_HOME:-$HOME/.config}/deepseek-harness/skills/memory-migrate"

# oxide-code (ox)
mkdir -p "${XDG_CONFIG_HOME:-$HOME/.config}/ox/skills"
ln -sfn "$REPO/skills/memory-migrate" "${XDG_CONFIG_HOME:-$HOME/.config}/ox/skills/memory-migrate"
```

## Quick Start

1. Ensure `agent-memory` is on your `PATH` (or connected as an MCP server via `agent-memory serve --mcp`).
2. Open your coding agent in the target repository and invoke `/memory-migrate` (or ask the agent to run the `memory-migrate` skill, naming the source harness if you want to migrate only one).
3. Review the **Create**, **Update / Supersede**, **Skip**, and **Manual follow-up** plan, then confirm to write the memories.
4. Inspect the post-migration `agent-memory verify` and `agent-memory status` summary (or filter imported entries with `agent-memory list --tag migrated-from-<harness>`). Source files are left untouched for you to archive or delete when ready.

## Per-Harness Source References

Detailed source paths, kind and scope mappings, and skip boundaries live in the bundled `memory-migrate` skill references:

- [Claude Code] — `~/.claude/projects/<encoded-cwd>/memory/`, path encoding, 1:1 `type` → `kind` mapping, and `CLAUDE.md`
- [Pi / OMP] — `~/.omp/agent/`, `~/.pi/agent/`, `.agents/`, and transcript separation
- [Codex] — `~/.codex/AGENTS.md`, `AGENTS.override.md`, and `~/.codex/memories/`
- [OpenCode] — XDG OpenCode config and data directories, `.opencode/`, and `opencode.json`
- [DeepSeek Harness (DSH)] — DSH config and data directories, `.dsh/`, `.deepseek-harness/`, and secret boundaries

[Claude Code]: ../../skills/memory-migrate/references/claude-code.md
[Codex]: ../../skills/memory-migrate/references/codex.md
[DeepSeek Harness (DSH)]: ../../skills/memory-migrate/references/dsh.md
[OpenCode]: ../../skills/memory-migrate/references/opencode.md
[Pi / OMP]: ../../skills/memory-migrate/references/pi.md
