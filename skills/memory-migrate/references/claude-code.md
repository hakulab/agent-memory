# Claude Code Source Reference

Scan Claude Code's per-project auto-memory files and personal instruction files, then migrate durable memories into `agent-memory`.

## Source Paths to Scan

Check both user-global and workspace-local locations for the target directory (`<cwd>`):

- **Project auto-memory directory**: `~/.claude/projects/<encoded-cwd>/memory/*.md`
- **User-global instructions**: `~/.claude/CLAUDE.md`
- **Project-local private instructions**: `<repo>/CLAUDE.local.md`
- **Checked-in repository instructions**: `<repo>/CLAUDE.md` (inspect only for context and leave checked-in team rules in place)

### Project Directory Path Encoding

Claude Code encodes the absolute workspace path into `<encoded-cwd>` by keeping ASCII alphanumeric characters (`A-Z`, `a-z`, `0-9`) and `-` verbatim, and replacing every other character (such as `/`, `_`, `.`, or spaces) with `-`.

Examples:

- `/home/u/src/my_app` → `-home-u-src-my-app`
- `/Users/alice/work/foo.bar` → `-Users-alice-work-foo-bar`

Check symlinked or canonical paths if the first encoded path does not exist, and scan linked worktree encodings if the user previously ran Claude Code in another worktree of the same repository.

## Frontmatter and Type Mapping

Claude Code memory files under `memory/*.md` use optional YAML frontmatter with `name`, `description`, and `type`. Claude Code `type` values map 1:1 to `agent-memory` `kind` values:

| Claude Code `type` | `agent-memory` `kind` | Default `scope` | Notes                                                                      |
| ------------------ | --------------------- | --------------- | -------------------------------------------------------------------------- |
| `user`             | `user`                | `user`          | Cross-project user profile, role, or habits                                |
| `feedback`         | `feedback`            | `project`       | Behavioral corrections (`user` scope when cross-repo)                      |
| `project`          | `project`             | `project`       | Repository facts, decisions, or ongoing context                            |
| `reference`        | `reference`           | `project`       | Pointers to external docs, dashboards, or issue trackers                   |
| _(absent)_         | `project`             | `project`       | Default fallback (infer `user`, `feedback`, or `reference` when indicated) |

## What to Migrate and What to Leave in Place

- **Migrate**:

  - Topic files in `~/.claude/projects/<encoded-cwd>/memory/*.md` (excluding `MEMORY.md`)
  - Durable personal preferences or recurring workflow notes in `~/.claude/CLAUDE.md` (`user` scope) and `<repo>/CLAUDE.local.md` (`project` scope) when they represent learned memories

- **Skip or leave in place**:

  - `MEMORY.md` inside `memory/`: skip the generated index file unless it contains standalone unlinked notes that do not appear in any topic file.
  - Checked-in `<repo>/CLAUDE.md`: leave repository-wide team rules in place so version-controlled instructions stay the single source of truth.
  - Session transcripts under `~/.claude/projects/<encoded-cwd>/*.jsonl`: inspect these read-only during Auto-Dream via the `memory-dream` skill, and do not import raw transcripts as memories.

## Provenance

Attach `--tag migrated-from-claude-code` on every migrated entry, preserving any useful topic tags.
