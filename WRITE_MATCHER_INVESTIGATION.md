# Write Matcher Investigation

## Context

This branch implements phases 4 and 5 of `cc-ratio`, including:

- matching Claude-authored hunks against `HEAD`
- classifying added branch-diff lines as Claude or human

The remaining known correctness problem is in the `Write` tool path inside
`src/attribution/mod.rs`.

The motivating real-world case comes from:

- repo: `/Users/marvin/Documents/Private/Projects/cc-ratio-example`
- file: `src/components/FileBreakdownSection.tsx`

In that example repo, commit subjects include `(claude)` and `(human)` only as a
local oracle for validation. Production logic must not use commit metadata.

## Exact Problem

The current `Write` matcher undercounts surviving Claude lines after a large
human rewrite of a file that still retains many repeated structural lines.

Known current mismatch:

- expected Claude-surviving lines in `FileBreakdownSection.tsx`: `49`
- current CLI result for that file: `46`

The other Claude-touched files in the example repo match the oracle:

- `src/components/HeroSection.tsx`: `36`
- `src/App.tsx`: `4`
- `src/components/InstallSection.tsx`: `108`

So the problem is localized to the `Write` path, not the overall classification
pipeline.

## Why This Is Hard

`Write` means Claude produced a full-file snapshot. Later, a human may rewrite
the file heavily while preserving some original lines.

The hard case is when the preserved lines are low-information and repeated:

- blank lines
- `</div>`
- `}`
- `)`

In `FileBreakdownSection.tsx`, the human rewrote a large middle section into a
different terminal-style layout. The file still contains repeated closing tags
and blank lines. A naive whole-file diff/LCS drifts and matches the wrong
occurrence of those repeated lines.

## Current Matcher State

Relevant code is in `src/attribution/mod.rs`.

Current `Write` matcher flow:

1. Build unique anchor blocks of length 1-3 between Claude’s written file and
   `HEAD`.
2. Keep a monotonic chain of those anchors.
3. Run LCS only inside the unmatched regions between anchors.
4. Apply extra heuristics for low-information runs:
   - drop isolated weak matches
   - stabilize adjacent weak matches around informative runs
   - try to recover unmatched weak runs of length >= 2

This still misses the oracle on the real-world case.

## Exact Failing Rust Tests

Two focused regression tests were added to `src/attribution/mod.rs`:

- `write_hunk_matches_real_world_file_breakdown_oracle`
- `write_hunk_keeps_problematic_real_world_terminal_lines`

They embed:

- the exact Claude-written `FileBreakdownSection.tsx` content from commit
  `3029017`
- the exact final `HEAD` content from the example repo
- the expected surviving Claude line numbers from the commit-label oracle

Current failure details:

- actual matcher result:
  `{1,2,3,4,5,6,7,8,9,10,11,46,92,108,109,110,111,112,113,114,115,135,136,137,138,139,140,141,142,143,144,145,146,147,148,149,150,151,152,162,163,214,215,216,217,218}`
- expected oracle result:
  `{1,2,3,4,5,6,7,8,9,10,11,46,92,108,109,110,111,112,113,114,115,116,136,137,138,139,140,141,142,143,144,145,146,147,148,149,150,151,152,153,162,163,179,180,214,215,216,217,218}`

So the current matcher:

- incorrectly includes: `135`
- misses: `116`, `153`, `179`, `180`

The second test specifically checks the problematic middle region:

- line `179` should be Claude
- line `180` should be Claude
- line `187` should not be Claude

Current behavior fails that expectation.

## Things Already Tried

### 1. Whole-file LCS for `Write`

Initial implementation treated `Write` as file-wide LCS between the original
Claude-written file and `HEAD`.

Result:

- overcounted `FileBreakdownSection.tsx` as `51` Claude lines

Failure mode:

- matched repeated closing tags / blank lines to the wrong region

### 2. Anchor-guided `Write` matching with regional LCS

Tried:

- exact unique line anchors
- then unique 2-line / 3-line anchor blocks
- monotonic anchor chain
- regional LCS between anchors

Result:

- improved some false positives
- still missed oracle lines in the rewritten terminal-report section

### 3. Low-information filtering

Tried heuristics to treat low-information lines specially:

- require informative content for singleton matches
- extend weak lines only when adjacent to informative runs
- recover unmatched low-information runs of length >= 2

Result:

- avoided some bad matches
- still did not recover the correct `179/180` pair

### 4. Patience diff experiment

Tried replacing the `Write` matcher with patience diff.

Result:

- did not improve the real case
- helper was removed because it became dead code

### 5. Tightening “informative line” rules

Tried not treating bare tag-only lines like `</div>` as strong anchors.

Result:

- reduced some bad anchor choices
- still not enough to make the real file pass

## What Seems True So Far

- The bug is in `Write` matching, not `Edit` matching.
- The overall classification pipeline is working.
- The hard case is one large anchor-poor rewritten region containing repeated
  structural lines.
- Synthetic tests were not sufficient; the embedded real-world regression is the
  important source of truth now.

## Suggested Directions For Other Agents

Promising avenues:

1. Replace the current `Write` heuristics with a cleaner recursive region
   matcher:
   - find strongest unique anchors
   - split into smaller regions
   - recurse until regions are small
   - only then use LCS

2. Use a custom scoring model for matches in `Write` regions:
   - heavily prefer informative lines
   - penalize blank lines and generic closing tags
   - require weak lines to attach to a nearby strong match

3. Investigate whether the right unit of matching is not pure lines but
   “runs” or “blocks”, especially in JSX-heavy files where structure-only lines
   repeat frequently.

4. Keep working against the embedded regression tests first, then validate again
   against the example repo CLI output.

## Commands

Focused failing regression tests:

```bash
cargo test --lib attribution::tests::write_hunk_ -- --nocapture
```

Example repo validation:

```bash
cargo run -- --session-dir "$HOME/.claude/projects/-Users-marvin-Documents-Private-Projects-cc-ratio-example"
```

Run from:

```bash
/Users/marvin/Documents/Private/Projects/cc-ratio-example
```
