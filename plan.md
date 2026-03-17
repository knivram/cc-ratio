# cc-ratio — Claude Code Attribution Tracker

A Rust CLI tool that analyzes a feature branch and determines what proportion of the code diff was authored by Claude Code vs. the human developer.

## Problem

When working with Claude Code, edits are interleaved — human, Claude, human — and often land in a single commit. Git metadata cannot distinguish authorship within a commit. We need a tool that works at line level using the actual patch content from Claude Code session files.

## Source of Truth

- **Claude Code session files**: JSONL files stored under `~/.claude/projects/<sanitized-path>/` (where the sanitized path replaces `/` with `-`, e.g. `/Users/foo/project` → `-Users-foo-project`). Each line is a JSON message containing tool use blocks. File-mutating tool calls (`Edit`, `Write`, `Bash` writes) capture exact before/after content — these are Claude's fingerprints.
- **Git**: Provides the base state (merge-base) and HEAD. Nothing more. Git does not know who wrote what within a commit.

## Core Insight

Each Claude patch (`old_str` → `new_str`) is self-contained. You don't need to replay patches on top of each other or track full file state. Instead:

1. Diff `old_str` vs `new_str` → extract the lines Claude authored
2. Match those lines against HEAD → see what survived
3. Everything else in the branch diff → human

This works regardless of how interleaved the edits are or how many land in one commit.

## CLI Interface

```
cc-ratio [--base <branch>] [--session-dir <path>]
```

- Runs from within a git repo
- Defaults to `main` as base branch
- Auto-detects session directory from repo root

### Example Output

```
Feature branch: feat/auth-flow (12 files changed)

  src/auth/mod.rs        82 lines   64% claude  36% human
  src/auth/tokens.rs     45 lines  100% claude   0% human
  src/handlers/login.rs  38 lines   21% claude  79% human
  src/main.rs             5 lines    0% claude 100% human
  ...

  Total: 312 lines changed — 58% claude, 42% human
```

## Architecture

### Phase 1 — Discover

1. Get repo root via `git rev-parse --show-toplevel`
2. Compute the Claude Code project directory name (sanitized path: replace `/` with `-`, e.g. `/Users/foo/project` → `-Users-foo-project`)
3. Locate session directory under `~/.claude/projects/<sanitized-path>/`
4. Determine merge-base: `git merge-base <base-branch> HEAD`

### Phase 2 — Parse Session Files

1. Read all `.jsonl` files in the session directory
2. For each line, check if it's a tool use block of type:
   - `Edit`: extract `file_path`, `old_string`, `new_string`
   - `Write`: extract `file_path`, `content`
   - Optionally: `Bash` commands that write files (low priority, edge case)
3. Normalize paths relative to repo root
4. Output: ordered list of `ClaudePatch` records

```
ClaudePatch {
    file: PathBuf,
    kind: Edit { old_string: String, new_string: String } | Write { content: String },
    timestamp: DateTime,  // from session message
}
```

### Phase 3 — Extract Claude's Authored Lines

For each `ClaudePatch`:

- **`Edit`**: Diff `old_string` vs `new_string` (standard line diff). The `+` lines in this diff are what Claude authored. Store them as `ClaudeContribution { file, lines: Vec<String> }`.
- **`Write`**: Every line in `content` is Claude-authored.

This step doesn't touch git or the filesystem at all. It's purely derived from the session files.

### Phase 4 — Match Against HEAD

This is the core algorithmic challenge. For each file touched by Claude:

1. Get the file content at HEAD
2. For each Claude patch on this file, find the region in HEAD that corresponds to `new_str`
3. Diff `new_str` against that region:
   - Lines present in both → **Claude** (survived)
   - Lines only in HEAD → **Human** (added/modified)
   - Lines only in `new_str` → removed by human (not in HEAD, doesn't count)

For `create_file` patches: diff the full original content against HEAD. Same logic.

#### Region Matching Strategy

Finding where `new_str` ended up in HEAD after human edits shifted things around:

- **Exact match**: search for the full `new_str` block in HEAD. If found, trivial.
- **Anchor-based**: use unchanged lines at the start/end of `new_str` as anchors to locate the region, then diff the interior.
- **Longest common subsequence**: when anchors fail, fall back to LCS between `new_str` lines and HEAD lines in the surrounding area.

Start with exact and anchor-based. Add LCS only if needed.

### Phase 5 — Classify All Lines

For each file in the branch diff (`git diff <merge-base>..HEAD`):

1. Get all lines added in the diff (the `+` lines)
2. Check each line against the Phase 4 results:
   - Matched as surviving Claude line → **Claude**
   - Everything else → **Human**

Lines that existed at merge-base and are unchanged are not part of the branch diff and are ignored (they're neither Claude nor human — they're pre-existing).

### Phase 6 — Report

Aggregate results:

- Per-file: lines changed, % Claude, % human
- Total: sum across all files
- Optional: per-function breakdown (nice to have, needs tree-sitter)

## Edge Cases

| Case | Handling |
|---|---|
| Claude writes, human modifies a few chars | Line-level diff: modified lines are Human, unchanged are Claude |
| Claude writes, human deletes some lines | Deleted lines don't exist in HEAD, ignored. Remaining lines keep Claude tag |
| Multiple Claude patches on same file region | Process patches in order. Later patch overwrites earlier attribution |
| Human edits between two Claude sessions | Each patch is self-contained, interleaving doesn't matter |
| Claude deletes a file via `Bash` (e.g. `rm src/foo.rs`) | **Not tracked.** The session parser only recognizes `Edit` and `Write` tool names. Deletions happen via the `Bash` tool and are currently ignored. The deleted file will show up in the git diff but all its removed lines will be attributed to Human. Skip for v1. |
| Claude writes via `Bash` (e.g. `cat > file`) | Low priority. Could parse bash commands, but skip for v1 |
| Session files from a different branch | Filter by checking if patch content appears in the branch diff at all |
| Fuzzy matches (whitespace changes, reformatting) | v1: strict matching. v2: normalize whitespace before comparison |

## Crates

- `clap` — CLI argument parsing
- `serde` / `serde_json` — JSONL parsing
- `git2` — libgit2 bindings for repo operations (merge-base, blame, diff)
- `similar` — diff algorithm (Myers) for comparing old_str/new_str and matching against HEAD

## Milestones

### M1 — Session Parsing
Parse JSONL, extract Claude patches, print them. Validates that auto-detection and parsing works.

### M2 — Patch Diffing
For each patch, diff old_str vs new_str. Output Claude's authored lines per file. No git involved yet.

### M3 — HEAD Matching
Match Claude's lines against HEAD. Classify each line in the branch diff as Claude or Human. Output per-file stats.

### M4 — Polish
Colored terminal output, error handling, edge cases, multiple session files, `--json` output flag.
