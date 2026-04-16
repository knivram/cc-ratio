use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::Hash;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use git2::{DiffOptions, Oid, Repository};

use crate::diff::{AuthoredHunk, AuthoredHunkKind};
use crate::ignore_paths::IgnoreMatcher;

const SINGLE_ANCHOR_WINDOW_MULTIPLIER: usize = 3;
const SINGLE_ANCHOR_WINDOW_MIN: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadFileAttribution {
    pub file: PathBuf,
    pub claude_head_lines: BTreeSet<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ClassifiedFile {
    pub file: PathBuf,
    pub claude_lines: usize,
    pub human_lines: usize,
    pub total_changed_lines: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ClassificationReport {
    pub files: Vec<ClassifiedFile>,
    pub total_claude_lines: usize,
    pub total_human_lines: usize,
    pub total_changed_lines: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CandidateRange {
    start: usize,
    end: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AnchorBlock {
    left_start: usize,
    right_start: usize,
    len: usize,
}

pub fn attribute_head(
    repo: &Repository,
    hunks: &[AuthoredHunk],
    ignore: &IgnoreMatcher,
) -> Result<Vec<HeadFileAttribution>> {
    let mut grouped = BTreeMap::<PathBuf, Vec<AuthoredHunk>>::new();
    for hunk in hunks {
        if ignore.is_ignored(&hunk.file) {
            continue;
        }
        grouped
            .entry(hunk.file.clone())
            .or_default()
            .push(hunk.clone());
    }

    let mut results = Vec::new();
    for (file, mut file_hunks) in grouped {
        file_hunks.sort_by_key(|hunk| hunk.patch_index);
        let Some(head_lines) = load_head_file_lines(repo, &file)? else {
            continue;
        };

        let mut claimed = HashMap::<usize, usize>::new();
        for hunk in file_hunks {
            let matches = match hunk.kind {
                AuthoredHunkKind::Edit => match_edit_hunk(&head_lines, &hunk),
                AuthoredHunkKind::Write => match_write_hunk(&head_lines, &hunk),
            };

            for line_no in matches {
                claimed.insert(line_no, hunk.patch_index);
            }
        }

        let claude_head_lines = claimed.into_keys().collect::<BTreeSet<_>>();
        if !claude_head_lines.is_empty() {
            results.push(HeadFileAttribution {
                file,
                claude_head_lines,
            });
        }
    }

    Ok(results)
}

pub fn classify_branch_diff(
    repo: &Repository,
    merge_base: Oid,
    attributions: &[HeadFileAttribution],
    ignore: &IgnoreMatcher,
) -> Result<ClassificationReport> {
    let base_tree = repo
        .find_commit(merge_base)
        .with_context(|| format!("could not resolve merge-base commit {merge_base}"))?
        .tree()
        .context("could not load merge-base tree")?;
    let head_tree = repo
        .head()
        .context("could not resolve HEAD")?
        .peel_to_commit()
        .context("could not peel HEAD to a commit")?
        .tree()
        .context("could not load HEAD tree")?;

    let line_ownership = attributions
        .iter()
        .map(|entry| (entry.file.clone(), entry.claude_head_lines.clone()))
        .collect::<HashMap<_, _>>();

    let mut file_counts = BTreeMap::<PathBuf, ClassifiedFile>::new();
    let mut diff_options = DiffOptions::new();
    let diff = repo
        .diff_tree_to_tree(Some(&base_tree), Some(&head_tree), Some(&mut diff_options))
        .context("could not diff merge-base against HEAD")?;

    diff.foreach(
        &mut |_delta, _progress| true,
        None,
        None,
        Some(&mut |delta, _hunk, line| {
            if line.origin() != '+' {
                return true;
            }

            let Some(new_lineno) = line.new_lineno().map(|line| line as usize) else {
                return true;
            };
            let Some(path) = delta
                .new_file()
                .path()
                .or_else(|| delta.old_file().path())
                .map(Path::to_path_buf)
            else {
                return true;
            };

            if ignore.is_ignored(&path) {
                return true;
            }

            let entry = file_counts
                .entry(path.clone())
                .or_insert_with(|| ClassifiedFile {
                    file: path.clone(),
                    claude_lines: 0,
                    human_lines: 0,
                    total_changed_lines: 0,
                });

            if line_ownership
                .get(&path)
                .is_some_and(|owned| owned.contains(&new_lineno))
            {
                entry.claude_lines += 1;
            } else {
                entry.human_lines += 1;
            }
            entry.total_changed_lines += 1;
            true
        }),
    )
    .context("could not iterate branch diff")?;

    let files = file_counts.into_values().collect::<Vec<_>>();
    let total_claude_lines = files.iter().map(|file| file.claude_lines).sum();
    let total_human_lines = files.iter().map(|file| file.human_lines).sum();
    let total_changed_lines = files.iter().map(|file| file.total_changed_lines).sum();

    Ok(ClassificationReport {
        files,
        total_claude_lines,
        total_human_lines,
        total_changed_lines,
    })
}

fn match_edit_hunk(head_lines: &[String], hunk: &AuthoredHunk) -> Vec<usize> {
    if hunk.lines.is_empty() {
        return Vec::new();
    }

    if let Some(range) = exact_context_range(head_lines, hunk) {
        return line_numbers(range.start, hunk.lines.len());
    }

    if let Some(range) = exact_unique_authored_range(head_lines, &hunk.lines) {
        return line_numbers(range.start, hunk.lines.len());
    }

    let range = anchor_candidate_range(head_lines, hunk).unwrap_or(CandidateRange {
        start: 0,
        end: head_lines.len(),
    });
    lcs_line_numbers(
        &hunk.lines,
        &head_lines[range.start..range.end],
        range.start,
    )
}

fn match_write_hunk(head_lines: &[String], hunk: &AuthoredHunk) -> Vec<usize> {
    if hunk.lines.is_empty() || head_lines.is_empty() {
        return Vec::new();
    }

    let mut matched = initial_write_pairs(&hunk.lines, head_lines);
    matched.extend(recover_shape_gap_pairs(&hunk.lines, head_lines, &matched));
    matched.sort_unstable();
    matched.dedup();

    matched
        .into_iter()
        .map(|(_, right_idx)| right_idx + 1)
        .collect()
}

fn load_head_file_lines(repo: &Repository, path: &Path) -> Result<Option<Vec<String>>> {
    let head_commit = repo
        .head()
        .context("could not resolve HEAD")?
        .peel_to_commit()
        .context("could not peel HEAD to a commit")?;
    let head_tree = head_commit.tree().context("could not load HEAD tree")?;

    let entry = match head_tree.get_path(path) {
        Ok(entry) => entry,
        Err(_) => return Ok(None),
    };

    let blob = repo
        .find_blob(entry.id())
        .with_context(|| format!("could not load blob for {}", path.display()))?;
    let content = std::str::from_utf8(blob.content())
        .with_context(|| format!("HEAD blob is not valid UTF-8: {}", path.display()))?;
    Ok(Some(normalized_lines(content)))
}

fn exact_context_range(head_lines: &[String], hunk: &AuthoredHunk) -> Option<CandidateRange> {
    if hunk.lines.is_empty()
        || (hunk.leading_context.is_empty() && hunk.trailing_context.is_empty())
    {
        return None;
    }

    let mut block = Vec::with_capacity(
        hunk.leading_context.len() + hunk.lines.len() + hunk.trailing_context.len(),
    );
    block.extend(hunk.leading_context.iter().cloned());
    block.extend(hunk.lines.iter().cloned());
    block.extend(hunk.trailing_context.iter().cloned());

    let starts = find_subsequence_occurrences(head_lines, &block);
    if starts.len() != 1 {
        return None;
    }

    let start = starts[0] + hunk.leading_context.len();
    Some(CandidateRange {
        start,
        end: start + hunk.lines.len(),
    })
}

fn exact_unique_authored_range(
    head_lines: &[String],
    authored_lines: &[String],
) -> Option<CandidateRange> {
    let starts = find_subsequence_occurrences(head_lines, authored_lines);
    if starts.len() != 1 {
        return None;
    }

    Some(CandidateRange {
        start: starts[0],
        end: starts[0] + authored_lines.len(),
    })
}

fn anchor_candidate_range(head_lines: &[String], hunk: &AuthoredHunk) -> Option<CandidateRange> {
    let leading_matches = if hunk.leading_context.is_empty() {
        Vec::new()
    } else {
        find_subsequence_occurrences(head_lines, &hunk.leading_context)
            .into_iter()
            .map(|start| start + hunk.leading_context.len())
            .collect::<Vec<_>>()
    };
    let trailing_matches = if hunk.trailing_context.is_empty() {
        Vec::new()
    } else {
        find_subsequence_occurrences(head_lines, &hunk.trailing_context)
            .into_iter()
            .collect::<Vec<_>>()
    };

    if !leading_matches.is_empty() && !trailing_matches.is_empty() {
        return narrowest_anchor_window(&leading_matches, &trailing_matches).or_else(|| {
            let start = *leading_matches.last()?;
            let end = *trailing_matches.first()?;
            if start < end {
                Some(CandidateRange { start, end })
            } else {
                None
            }
        });
    }

    if let Some(start) = leading_matches.last().copied() {
        return Some(CandidateRange {
            start,
            end: (start + single_anchor_window_size(hunk.lines.len())).min(head_lines.len()),
        });
    }

    trailing_matches.first().copied().map(|end| CandidateRange {
        start: end.saturating_sub(single_anchor_window_size(hunk.lines.len())),
        end,
    })
}

fn narrowest_anchor_window(
    leading_matches: &[usize],
    trailing_matches: &[usize],
) -> Option<CandidateRange> {
    let mut best = None::<CandidateRange>;
    let mut best_width = usize::MAX;

    for &start in leading_matches {
        for &end in trailing_matches {
            if start > end {
                continue;
            }
            let width = end - start;
            if width < best_width {
                best_width = width;
                best = Some(CandidateRange { start, end });
            }
        }
    }

    best
}

fn single_anchor_window_size(authored_len: usize) -> usize {
    (authored_len * SINGLE_ANCHOR_WINDOW_MULTIPLIER).max(SINGLE_ANCHOR_WINDOW_MIN)
}

fn find_subsequence_occurrences(haystack: &[String], needle: &[String]) -> Vec<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return Vec::new();
    }

    haystack
        .windows(needle.len())
        .enumerate()
        .filter_map(|(idx, window)| (window == needle).then_some(idx))
        .collect()
}

fn line_numbers(start: usize, len: usize) -> Vec<usize> {
    (start + 1..=start + len).collect()
}

fn lcs_line_numbers(left: &[String], right: &[String], right_offset: usize) -> Vec<usize> {
    lcs_pairs(left, right)
        .into_iter()
        .map(|(_, right_idx)| right_offset + right_idx + 1)
        .collect()
}

fn filtered_lcs_pairs(left: &[String], right: &[String]) -> Vec<(usize, usize)> {
    stabilize_low_information_pairs(
        filter_low_information_pairs(&lcs_pairs(left, right), left),
        left,
        right,
    )
}

fn initial_write_pairs(left: &[String], right: &[String]) -> Vec<(usize, usize)> {
    let anchors = select_write_anchor_blocks(left, right);
    if anchors.is_empty() {
        return filtered_lcs_pairs(left, right);
    }

    let mut matched = Vec::new();
    let mut left_start = 0;
    let mut right_start = 0;

    for anchor in anchors {
        matched.extend(offset_pairs(
            filtered_lcs_pairs(
                &left[left_start..anchor.left_start],
                &right[right_start..anchor.right_start],
            ),
            left_start,
            right_start,
        ));
        matched.extend(
            (0..anchor.len).map(|offset| (anchor.left_start + offset, anchor.right_start + offset)),
        );
        left_start = anchor.left_start + anchor.len;
        right_start = anchor.right_start + anchor.len;
    }

    matched.extend(offset_pairs(
        filtered_lcs_pairs(&left[left_start..], &right[right_start..]),
        left_start,
        right_start,
    ));

    matched.sort_unstable();
    matched.dedup();
    matched
}

fn recover_shape_gap_pairs(
    left: &[String],
    right: &[String],
    matched_pairs: &[(usize, usize)],
) -> Vec<(usize, usize)> {
    let mut recovered = Vec::new();
    let mut previous = None::<(usize, usize)>;

    for current in matched_pairs
        .iter()
        .copied()
        .chain(std::iter::once((left.len(), right.len())))
    {
        let left_start = previous.map_or(0, |(left_idx, _)| left_idx + 1);
        let right_start = previous.map_or(0, |(_, right_idx)| right_idx + 1);
        let left_end = current.0;
        let right_end = current.1;

        if left_start < left_end && right_start < right_end {
            recovered.extend(offset_pairs(
                recover_shape_pairs_in_gap(
                    &left[left_start..left_end],
                    &right[right_start..right_end],
                    false,
                ),
                left_start,
                right_start,
            ));
        }

        previous = Some(current);
    }

    recovered
}

fn recover_shape_pairs_in_gap(
    left: &[String],
    right: &[String],
    allow_raw_fallback: bool,
) -> Vec<(usize, usize)> {
    if left.is_empty() || right.is_empty() {
        return Vec::new();
    }

    let anchors = select_shape_anchor_blocks(left, right);
    if anchors.is_empty() {
        return if allow_raw_fallback {
            lcs_pairs(left, right)
        } else {
            Vec::new()
        };
    }

    let mut recovered = Vec::new();
    let mut left_start = 0;
    let mut right_start = 0;

    for anchor in anchors {
        recovered.extend(offset_pairs(
            recover_shape_pairs_in_gap(
                &left[left_start..anchor.left_start],
                &right[right_start..anchor.right_start],
                true,
            ),
            left_start,
            right_start,
        ));
        recovered.extend(offset_pairs(
            lcs_pairs(
                &left[anchor.left_start..anchor.left_start + anchor.len],
                &right[anchor.right_start..anchor.right_start + anchor.len],
            ),
            anchor.left_start,
            anchor.right_start,
        ));
        left_start = anchor.left_start + anchor.len;
        right_start = anchor.right_start + anchor.len;
    }

    recovered.extend(offset_pairs(
        recover_shape_pairs_in_gap(&left[left_start..], &right[right_start..], true),
        left_start,
        right_start,
    ));

    recovered
}

fn offset_pairs(
    pairs: Vec<(usize, usize)>,
    left_offset: usize,
    right_offset: usize,
) -> Vec<(usize, usize)> {
    pairs
        .into_iter()
        .map(|(left_idx, right_idx)| (left_offset + left_idx, right_offset + right_idx))
        .collect()
}

fn lcs_pairs(left: &[String], right: &[String]) -> Vec<(usize, usize)> {
    if left.is_empty() || right.is_empty() {
        return Vec::new();
    }

    let mut dp = vec![vec![0usize; right.len() + 1]; left.len() + 1];
    for left_idx in (0..left.len()).rev() {
        for right_idx in (0..right.len()).rev() {
            dp[left_idx][right_idx] = if left[left_idx] == right[right_idx] {
                dp[left_idx + 1][right_idx + 1] + 1
            } else {
                dp[left_idx + 1][right_idx].max(dp[left_idx][right_idx + 1])
            };
        }
    }

    let mut pairs = Vec::new();
    let mut left_idx = 0;
    let mut right_idx = 0;
    while left_idx < left.len() && right_idx < right.len() {
        if left[left_idx] == right[right_idx] {
            pairs.push((left_idx, right_idx));
            left_idx += 1;
            right_idx += 1;
        } else if dp[left_idx + 1][right_idx] >= dp[left_idx][right_idx + 1] {
            left_idx += 1;
        } else {
            right_idx += 1;
        }
    }

    pairs
}

fn select_write_anchor_blocks(left: &[String], right: &[String]) -> Vec<AnchorBlock> {
    let mut candidates = Vec::new();
    for block_len in (1..=3).rev() {
        candidates.extend(unique_anchor_blocks(left, right, block_len));
    }

    candidates.sort_unstable_by_key(|block| (block.left_start, block.right_start, block.len));
    candidates.dedup();
    longest_increasing_anchor_blocks(&candidates)
}

fn unique_anchor_blocks(left: &[String], right: &[String], block_len: usize) -> Vec<AnchorBlock> {
    if block_len == 0 || block_len > left.len() || block_len > right.len() {
        return Vec::new();
    }

    let left_positions = block_positions(left, block_len);
    let right_positions = block_positions(right, block_len);
    let mut blocks = Vec::new();

    for (block, left_starts) in left_positions {
        if left_starts.len() != 1 || !is_informative_block(&block) {
            continue;
        }
        let Some(right_starts) = right_positions.get(&block) else {
            continue;
        };
        if right_starts.len() != 1 {
            continue;
        }

        if let Some(anchor) = trim_exact_anchor_block(&block, left_starts[0], right_starts[0]) {
            blocks.push(anchor);
        }
    }

    blocks
}

fn trim_exact_anchor_block(
    block: &[String],
    left_start: usize,
    right_start: usize,
) -> Option<AnchorBlock> {
    let mut start = 0usize;
    let mut end = block.len();

    while start < end && !is_informative_line(&block[start]) {
        start += 1;
    }
    while end > start && !is_informative_line(&block[end - 1]) {
        end -= 1;
    }

    (start < end).then_some(AnchorBlock {
        left_start: left_start + start,
        right_start: right_start + start,
        len: end - start,
    })
}

fn select_shape_anchor_blocks(left: &[String], right: &[String]) -> Vec<AnchorBlock> {
    let left_shapes = left.iter().map(|line| line_shape(line)).collect::<Vec<_>>();
    let right_shapes = right
        .iter()
        .map(|line| line_shape(line))
        .collect::<Vec<_>>();
    let mut candidates = Vec::new();

    for block_len in (3..=5).rev() {
        candidates.extend(unique_shape_anchor_blocks(
            left,
            right,
            &left_shapes,
            &right_shapes,
            block_len,
        ));
    }

    longest_increasing_anchor_blocks(&candidates)
}

fn unique_shape_anchor_blocks(
    left: &[String],
    right: &[String],
    left_shapes: &[String],
    right_shapes: &[String],
    block_len: usize,
) -> Vec<AnchorBlock> {
    if block_len == 0 || block_len > left.len() || block_len > right.len() {
        return Vec::new();
    }

    let left_positions = block_positions(left_shapes, block_len);
    let right_positions = block_positions(right_shapes, block_len);
    let mut blocks = Vec::new();

    for (shape_block, left_starts) in left_positions {
        if left_starts.len() != 1 {
            continue;
        }
        let Some(right_starts) = right_positions.get(&shape_block) else {
            continue;
        };
        if right_starts.len() != 1 {
            continue;
        }

        let left_start = left_starts[0];
        let right_start = right_starts[0];
        if !is_informative_block(&left[left_start..left_start + block_len]) {
            continue;
        }

        let exact_overlap = left[left_start..left_start + block_len]
            .iter()
            .zip(&right[right_start..right_start + block_len])
            .any(|(left_line, right_line)| left_line == right_line);
        if !exact_overlap {
            continue;
        }

        blocks.push(AnchorBlock {
            left_start,
            right_start,
            len: block_len,
        });
    }

    blocks
}

fn line_shape(line: &str) -> String {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return "blank".to_string();
    }
    if trimmed.starts_with("{/*") {
        return "comment".to_string();
    }
    if trimmed.starts_with("</") && trimmed.ends_with('>') {
        return format!("close:{}", &trimmed[2..trimmed.len() - 1]);
    }
    if let Some(stripped) = trimmed.strip_prefix('<') {
        let tag = stripped
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .trim_end_matches('/')
            .trim_end_matches('>');
        let kind = if trimmed.contains("</") {
            "inline"
        } else if trimmed.ends_with("/>") {
            "self"
        } else {
            "open"
        };
        return format!("{kind}:{tag}");
    }
    if matches!(trimmed, "}" | ")" | "]))}" | "]") {
        return format!("punct:{trimmed}");
    }
    if trimmed.starts_with("export function ") {
        return "export-fn".to_string();
    }
    if trimmed.starts_with("function ") {
        return "fn".to_string();
    }
    if trimmed.starts_with("return") {
        return "return".to_string();
    }
    if trimmed.starts_with("const ") {
        return "const".to_string();
    }
    if trimmed.starts_with("type ") {
        return "type".to_string();
    }
    if trimmed.starts_with("if ") || trimmed.starts_with("if(") || trimmed.starts_with("if (") {
        return "if".to_string();
    }
    if trimmed.starts_with("{files.map") {
        return "map".to_string();
    }

    "text".to_string()
}

fn block_positions<T>(items: &[T], block_len: usize) -> HashMap<Vec<T>, Vec<usize>>
where
    T: Clone + Eq + Hash,
{
    let mut positions = HashMap::<Vec<T>, Vec<usize>>::new();
    for start in 0..=items.len() - block_len {
        positions
            .entry(items[start..start + block_len].to_vec())
            .or_default()
            .push(start);
    }
    positions
}

fn longest_increasing_anchor_blocks(blocks: &[AnchorBlock]) -> Vec<AnchorBlock> {
    if blocks.is_empty() {
        return Vec::new();
    }

    let mut blocks = blocks.to_vec();
    blocks.sort_by(|left, right| {
        left.left_start
            .cmp(&right.left_start)
            .then_with(|| left.right_start.cmp(&right.right_start))
            .then_with(|| right.len.cmp(&left.len))
    });

    let mut lengths = blocks.iter().map(|block| block.len).collect::<Vec<_>>();
    let mut previous = vec![None::<usize>; blocks.len()];
    let mut best_idx = 0usize;

    for idx in 0..blocks.len() {
        for prev_idx in 0..idx {
            if blocks[prev_idx].left_start + blocks[prev_idx].len > blocks[idx].left_start
                || blocks[prev_idx].right_start + blocks[prev_idx].len > blocks[idx].right_start
            {
                continue;
            }
            if lengths[prev_idx] + blocks[idx].len > lengths[idx] {
                lengths[idx] = lengths[prev_idx] + blocks[idx].len;
                previous[idx] = Some(prev_idx);
            }
        }

        if lengths[idx] > lengths[best_idx] {
            best_idx = idx;
        }
    }

    let mut result = Vec::new();
    let mut cursor = Some(best_idx);
    while let Some(idx) = cursor {
        result.push(blocks[idx]);
        cursor = previous[idx];
    }
    result.reverse();
    result
}

fn filter_low_information_pairs(pairs: &[(usize, usize)], left: &[String]) -> Vec<(usize, usize)> {
    if pairs.is_empty() {
        return Vec::new();
    }

    let mut filtered = Vec::new();
    let mut run_start = 0usize;

    while run_start < pairs.len() {
        let mut run_end = run_start + 1;
        while run_end < pairs.len()
            && pairs[run_end].0 == pairs[run_end - 1].0 + 1
            && pairs[run_end].1 == pairs[run_end - 1].1 + 1
        {
            run_end += 1;
        }

        let run = &pairs[run_start..run_end];
        let keep_run = run.len() > 1
            || run
                .iter()
                .any(|(left_idx, _)| is_informative_line(&left[*left_idx]));
        if keep_run {
            filtered.extend_from_slice(run);
        }

        run_start = run_end;
    }

    filtered
}

fn stabilize_low_information_pairs(
    pairs: Vec<(usize, usize)>,
    left: &[String],
    right: &[String],
) -> Vec<(usize, usize)> {
    if pairs.is_empty() {
        return pairs;
    }

    let mut stabilized = pairs.clone();
    let mut occupied = pairs.iter().copied().collect::<BTreeSet<_>>();
    let mut run_start = 0usize;

    while run_start < pairs.len() {
        let mut run_end = run_start + 1;
        while run_end < pairs.len()
            && pairs[run_end].0 == pairs[run_end - 1].0 + 1
            && pairs[run_end].1 == pairs[run_end - 1].1 + 1
        {
            run_end += 1;
        }

        let run = &pairs[run_start..run_end];
        let informative_run = run
            .iter()
            .any(|(left_idx, _)| is_informative_line(&left[*left_idx]));
        if informative_run {
            let mut left_idx = run[0].0;
            let mut right_idx = run[0].1;
            while left_idx > 0
                && right_idx > 0
                && left[left_idx - 1] == right[right_idx - 1]
                && !is_informative_line(&left[left_idx - 1])
                && !occupied.contains(&(left_idx - 1, right_idx - 1))
            {
                left_idx -= 1;
                right_idx -= 1;
                occupied.insert((left_idx, right_idx));
                stabilized.push((left_idx, right_idx));
            }

            let mut left_idx = run[run.len() - 1].0;
            let mut right_idx = run[run.len() - 1].1;
            while left_idx + 1 < left.len()
                && right_idx + 1 < right.len()
                && left[left_idx + 1] == right[right_idx + 1]
                && !is_informative_line(&left[left_idx + 1])
                && !occupied.contains(&(left_idx + 1, right_idx + 1))
            {
                left_idx += 1;
                right_idx += 1;
                occupied.insert((left_idx, right_idx));
                stabilized.push((left_idx, right_idx));
            }
        }

        run_start = run_end;
    }

    stabilized.sort_unstable();
    recover_low_information_runs(stabilized, left, right)
}

fn recover_low_information_runs(
    pairs: Vec<(usize, usize)>,
    left: &[String],
    right: &[String],
) -> Vec<(usize, usize)> {
    if pairs.is_empty() {
        return pairs;
    }

    let mut recovered = pairs;
    let mut occupied_left = recovered
        .iter()
        .map(|(left_idx, _)| *left_idx)
        .collect::<BTreeSet<_>>();
    let mut occupied_right = recovered
        .iter()
        .map(|(_, right_idx)| *right_idx)
        .collect::<BTreeSet<_>>();
    let mut left_idx = 0usize;

    while left_idx < left.len() {
        if is_informative_line(&left[left_idx]) {
            left_idx += 1;
            continue;
        }

        let run_start = left_idx;
        while left_idx < left.len() && !is_informative_line(&left[left_idx]) {
            left_idx += 1;
        }
        let run_end = left_idx;
        if run_end - run_start < 2 || (run_start..run_end).any(|idx| occupied_left.contains(&idx)) {
            continue;
        }

        let run = &left[run_start..run_end];
        for right_start in find_subsequence_occurrences(right, run) {
            let right_end = right_start + run.len();
            if (right_start..right_end).any(|idx| occupied_right.contains(&idx)) {
                continue;
            }

            for offset in 0..run.len() {
                recovered.push((run_start + offset, right_start + offset));
                occupied_left.insert(run_start + offset);
                occupied_right.insert(right_start + offset);
            }
            break;
        }
    }

    recovered.sort_unstable();
    recovered
}

fn is_informative_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with('<') && trimmed.ends_with('>') && !trimmed.contains(char::is_whitespace)
    {
        return false;
    }

    trimmed.chars().filter(|ch| ch.is_alphanumeric()).count() >= 3
}

fn is_informative_block(block: &[String]) -> bool {
    block.iter().any(|line| is_informative_line(line))
}

fn normalized_lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use git2::Signature;
    use std::fs;
    use tempfile::TempDir;

    fn init_repo(dir: &Path) -> Repository {
        let repo = Repository::init(dir).unwrap();
        let sig = Signature::now("Test", "test@test.com").unwrap();
        fs::write(dir.join("README.md"), "# test\n").unwrap();
        let tree_id = {
            let mut index = repo.index().unwrap();
            index.add_path(Path::new("README.md")).unwrap();
            index.write().unwrap();
            index.write_tree().unwrap()
        };
        {
            let tree = repo.find_tree(tree_id).unwrap();
            repo.commit(Some("HEAD"), &sig, &sig, "initial", &tree, &[])
                .unwrap();
        }
        repo
    }

    fn commit_file(repo: &Repository, dir: &Path, path: &str, content: &str, message: &str) -> Oid {
        let sig = Signature::now("Test", "test@test.com").unwrap();
        let full_path = dir.join(path);
        if let Some(parent) = full_path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(&full_path, content).unwrap();

        let tree_id = {
            let mut index = repo.index().unwrap();
            index.add_path(Path::new(path)).unwrap();
            index.write().unwrap();
            index.write_tree().unwrap()
        };
        let tree = repo.find_tree(tree_id).unwrap();
        let parent = repo.head().unwrap().peel_to_commit().unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, message, &tree, &[&parent])
            .unwrap()
    }

    fn edit_hunk(
        lines: &[&str],
        leading_context: &[&str],
        trailing_context: &[&str],
        patch_index: usize,
    ) -> AuthoredHunk {
        AuthoredHunk {
            file: PathBuf::from("src/example.rs"),
            patch_index,
            kind: AuthoredHunkKind::Edit,
            lines: lines.iter().map(|line| (*line).to_string()).collect(),
            leading_context: leading_context
                .iter()
                .map(|line| (*line).to_string())
                .collect(),
            trailing_context: trailing_context
                .iter()
                .map(|line| (*line).to_string())
                .collect(),
        }
    }

    fn write_hunk(lines: &[&str], patch_index: usize) -> AuthoredHunk {
        AuthoredHunk {
            file: PathBuf::from("src/example.rs"),
            patch_index,
            kind: AuthoredHunkKind::Write,
            lines: lines.iter().map(|line| (*line).to_string()).collect(),
            leading_context: Vec::new(),
            trailing_context: Vec::new(),
        }
    }

    #[test]
    fn exact_context_match_marks_all_lines() {
        let head = vec!["a", "b", "c", "d"]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let hunk = edit_hunk(&["b", "c"], &["a"], &["d"], 0);

        assert_eq!(match_edit_hunk(&head, &hunk), vec![2, 3]);
    }

    #[test]
    fn anchor_window_handles_shifted_hunk() {
        let head = vec!["intro", "a", "human", "b", "c", "tail"]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let hunk = edit_hunk(&["b", "c"], &["a"], &["tail"], 0);

        assert_eq!(match_edit_hunk(&head, &hunk), vec![4, 5]);
    }

    #[test]
    fn lcs_keeps_only_surviving_lines_after_human_edit() {
        let head = vec!["a", "b", "human", "d"]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let hunk = edit_hunk(&["b", "c"], &["a"], &["d"], 0);

        assert_eq!(match_edit_hunk(&head, &hunk), vec![2]);
    }

    #[test]
    fn repeated_lines_require_unique_or_anchored_match() {
        let head = vec!["x", "before", "x", "tail"]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let hunk = edit_hunk(&["x"], &["before"], &["tail"], 0);

        assert_eq!(match_edit_hunk(&head, &hunk), vec![3]);
    }

    #[test]
    fn write_hunk_uses_file_wide_lcs() {
        let head = vec!["alpha", "beta", "human", "delta"]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let hunk = write_hunk(&["alpha", "beta", "gamma", "delta"], 0);

        assert_eq!(match_write_hunk(&head, &hunk), vec![1, 2, 4]);
    }

    fn file_breakdown_fixture() -> (AuthoredHunk, Vec<String>, BTreeSet<usize>) {
        let claude_written = r#"const files = [
  { path: 'src/scanner/diff.rs', lines: 94, human: 12, claude: 82, mixed: 0 },
  { path: 'src/scanner/classify.rs', lines: 67, human: 67, claude: 0, mixed: 0 },
  { path: 'src/report/summary.rs', lines: 48, human: 5, claude: 38, mixed: 5 },
  { path: 'src/main.rs', lines: 112, human: 92, claude: 14, mixed: 6 },
  { path: 'src/cli/args.rs', lines: 31, human: 31, claude: 0, mixed: 0 },
  { path: 'web/src/App.tsx', lines: 58, human: 22, claude: 28, mixed: 8 },
  { path: 'web/src/components/Chart.tsx', lines: 41, human: 38, claude: 0, mixed: 3 },
  { path: 'tests/integration.rs', lines: 71, human: 51, claude: 10, mixed: 10 },
]

function AuthorBar({ human, claude, mixed }: { human: number; claude: number; mixed: number }) {
  const total = human + claude + mixed
  return (
    <div className="flex h-2 w-full overflow-hidden rounded-full bg-white/10" aria-hidden="true">
      {human > 0 && (
        <div className="bg-human" style={{ width: `${(human / total) * 100}%` }} />
      )}
      {claude > 0 && (
        <div className="bg-claude" style={{ width: `${(claude / total) * 100}%` }} />
      )}
      {mixed > 0 && (
        <div className="bg-mixed" style={{ width: `${(mixed / total) * 100}%` }} />
      )}
    </div>
  )
}

function pct(n: number, total: number) {
  const v = Math.round((n / total) * 100)
  return v === 0 && n > 0 ? '<1' : String(v)
}

export function FileBreakdownSection() {
  return (
    <section className="mx-auto max-w-7xl px-4 py-6 sm:px-6 lg:px-8" id="files">
      <div className="section-frame animate-reveal rounded-[2.3rem] px-5 py-8 sm:px-8 sm:py-10">
        <div className="max-w-2xl">
          <p className="mb-3 text-[0.72rem] uppercase tracking-[0.34em] text-signal">
            Per-file detail
          </p>
          <h2 className="font-display text-4xl leading-tight text-ink sm:text-5xl">
            Every file, attributed.
          </h2>
          <p className="mt-4 max-w-xl text-sm leading-7 text-ink/70 sm:text-base">
            The summary is useful, but reviewers want to know which files to
            scrutinize. The file-level view shows exactly where Claude
            contributed.
          </p>
        </div>

        <div className="mt-8 overflow-hidden rounded-[1.8rem] border border-black/10 bg-[#1a1714] text-paper shadow-[0_20px_70px_rgba(34,27,19,0.18)]">
          {/* Table header */}
          <div className="grid grid-cols-[1fr_4rem_4rem_4rem_4rem_8rem] items-center gap-2 border-b border-white/8 px-5 py-3 text-[0.62rem] uppercase tracking-[0.24em] text-paper/40 max-sm:hidden">
            <span>File</span>
            <span className="text-right">Lines</span>
            <span className="text-right text-human">Human</span>
            <span className="text-right text-claude">Claude</span>
            <span className="text-right text-mixed">Mixed</span>
            <span>Ratio</span>
          </div>

          {/* Rows */}
          {files.map((f) => (
            <div
              key={f.path}
              className="grid grid-cols-[1fr_4rem_4rem_4rem_4rem_8rem] items-center gap-2 border-b border-white/6 px-5 py-3 text-sm transition-colors last:border-b-0 hover:bg-white/4 max-sm:grid-cols-[1fr] max-sm:gap-1"
            >
              <code className="truncate text-[0.8rem] text-paper/80">{f.path}</code>

              <span className="text-right text-paper/50 max-sm:hidden">{f.lines}</span>
              <span className="text-right text-human/80 max-sm:hidden">
                {pct(f.human, f.lines)}%
              </span>
              <span className="text-right text-claude/80 max-sm:hidden">
                {pct(f.claude, f.lines)}%
              </span>
              <span className="text-right text-mixed/80 max-sm:hidden">
                {pct(f.mixed, f.lines)}%
              </span>

              <AuthorBar human={f.human} claude={f.claude} mixed={f.mixed} />

              {/* Mobile-only compact stats */}
              <div className="flex gap-3 text-[0.68rem] text-paper/50 sm:hidden">
                <span>{f.lines} lines</span>
                <span className="text-human/70">{pct(f.human, f.lines)}% human</span>
                <span className="text-claude/70">{pct(f.claude, f.lines)}% claude</span>
              </div>
            </div>
          ))}

          {/* Legend */}
          <div className="flex flex-wrap gap-4 border-t border-white/8 px-5 py-3 text-[0.62rem] uppercase tracking-[0.24em] text-paper/40">
            <span className="flex items-center gap-1.5">
              <span className="inline-block size-2 rounded-full bg-human" /> Human
            </span>
            <span className="flex items-center gap-1.5">
              <span className="inline-block size-2 rounded-full bg-claude" /> Claude
            </span>
            <span className="flex items-center gap-1.5">
              <span className="inline-block size-2 rounded-full bg-mixed" /> Mixed
            </span>
          </div>
        </div>
      </div>
    </section>
  )
}
"#;

        let head = r#"const files = [
  { path: 'src/scanner/diff.rs', lines: 94, human: 12, claude: 82, mixed: 0 },
  { path: 'src/scanner/classify.rs', lines: 67, human: 67, claude: 0, mixed: 0 },
  { path: 'src/report/summary.rs', lines: 48, human: 5, claude: 38, mixed: 5 },
  { path: 'src/main.rs', lines: 112, human: 92, claude: 14, mixed: 6 },
  { path: 'src/cli/args.rs', lines: 31, human: 31, claude: 0, mixed: 0 },
  { path: 'web/src/App.tsx', lines: 58, human: 22, claude: 28, mixed: 8 },
  { path: 'web/src/components/Chart.tsx', lines: 41, human: 38, claude: 0, mixed: 3 },
  { path: 'tests/integration.rs', lines: 71, human: 51, claude: 10, mixed: 10 },
]

type FileEntry = (typeof files)[number]

function toSegments(parts: number[], width: number) {
  const scaled = parts.map((value) => (value / 100) * width)
  const base = scaled.map((value) => Math.floor(value))
  let remainder = width - base.reduce((sum, value) => sum + value, 0)

  const order = scaled
    .map((value, index) => ({ index, fraction: value - Math.floor(value) }))
    .sort((a, b) => b.fraction - a.fraction)

  for (const item of order) {
    if (remainder === 0) {
      break
    }

    base[item.index] += 1
    remainder -= 1
  }

  return base
}

function barParts({
  human,
  claude,
  mixed,
  width,
}: {
  human: number
  claude: number
  mixed: number
  width: number
}) {
  const total = human + claude + mixed
  const [humanUnits, claudeUnits, mixedUnits] = toSegments(
    [
      Math.round((human / total) * 100),
      Math.round((claude / total) * 100),
      Math.round((mixed / total) * 100),
    ],
    width,
  )
  const emptyUnits = Math.max(0, width - humanUnits - claudeUnits - mixedUnits)

  return {
    human: '='.repeat(humanUnits),
    claude: '#'.repeat(claudeUnits),
    mixed: ':'.repeat(mixedUnits),
    empty: '.'.repeat(emptyUnits),
  }
}

function pad(value: string, width: number, direction: 'start' | 'end' = 'end') {
  return direction === 'start' ? value.padStart(width, ' ') : value.padEnd(width, ' ')
}

function truncate(value: string, width: number) {
  if (value.length <= width) {
    return value
  }

  return `${value.slice(0, Math.max(0, width - 3))}...`
}

function TerminalRow({ file, index }: { file: FileEntry; index: number }) {
  const bar = barParts({
    human: file.human,
    claude: file.claude,
    mixed: file.mixed,
    width: 18,
  })
  const rowIndex = pad(String(index + 1), 2, 'start')
  const path = pad(truncate(file.path, 30), 30)
  const lines = pad(String(file.lines), 5, 'start')
  const human = pad(`${pct(file.human, file.lines)}%`, 5, 'start')
  const claude = pad(`${pct(file.claude, file.lines)}%`, 6, 'start')
  const mixed = pad(`${pct(file.mixed, file.lines)}%`, 5, 'start')
  const flag = fileLabel(file).toUpperCase()

  return (
    <div className="whitespace-pre">
      <span className="text-paper/28">@{rowIndex}</span>
      <span className="text-paper/24">  &gt; </span>
      <span className="text-paper/84">{path}</span>
      <span className="text-paper/46">  {lines}</span>
      <span className="text-human/82">  {human}</span>
      <span className="text-claude/82">  {claude}</span>
      <span className="text-mixed/82">  {mixed}</span>
      <span className="text-paper/24">  [</span>
      <span className="text-human">{bar.human}</span>
      <span className="text-claude">{bar.claude}</span>
      <span className="text-mixed">{bar.mixed}</span>
      <span className="text-paper/14">{bar.empty}</span>
      <span className="text-paper/24">]</span>
      <span className="text-paper/42">  {flag}</span>
    </div>
  )
}

function pct(n: number, total: number) {
  const v = Math.round((n / total) * 100)
  return v === 0 && n > 0 ? '<1' : String(v)
}

function fileLabel(file: FileEntry) {
  const claudeShare = Math.round((file.claude / file.lines) * 100)
  const mixedShare = Math.round((file.mixed / file.lines) * 100)

  if (claudeShare >= 60) {
    return 'claude-heavy'
  }

  if (mixedShare >= 10) {
    return 'shared-edit'
  }

  if (Math.round((file.human / file.lines) * 100) >= 80) {
    return 'human-led'
  }

  return 'review'
}

export function FileBreakdownSection() {
  return (
    <section className="mx-auto max-w-7xl px-4 py-6 sm:px-6 lg:px-8" id="files">
      <div className="section-frame animate-reveal rounded-[2.3rem] px-5 py-8 sm:px-8 sm:py-10">
        <div className="max-w-2xl">
          <p className="mb-3 text-[0.72rem] uppercase tracking-[0.34em] text-signal">
            Per-file detail
          </p>
          <h2 className="font-display text-4xl leading-tight text-ink sm:text-5xl">
            Every file, attributed.
          </h2>
          <p className="mt-4 max-w-xl text-sm leading-7 text-ink/70 sm:text-base">
            The summary is useful, but reviewers want to know which files to
            scrutinize. The file-level view shows exactly where Claude
            contributed.
          </p>
        </div>

        <div className="mt-8 overflow-hidden rounded-[1.85rem] border border-black/10 bg-[#1a1714] text-paper shadow-[0_24px_80px_rgba(37,29,20,0.2)]">
          <div className="flex items-center gap-2 border-b border-white/8 bg-white/5 px-4 py-2.5">
            <span className="size-3 rounded-full bg-[#ff5f57]" />
            <span className="size-3 rounded-full bg-[#febc2e]" />
            <span className="size-3 rounded-full bg-[#28c840]" />
            <span className="ml-3 text-[0.65rem] text-paper/40">
              cc-ratio --files --style tty
            </span>
          </div>

          <pre className="overflow-x-auto p-5 text-[0.74rem] leading-[1.9] sm:p-6 sm:text-[0.78rem]">
            <code className="block min-w-[74ch]">
              <div className="whitespace-pre">
                <span className="text-paper/32">$</span>{' '}
                <span className="text-paper/90">
                  cc-ratio inspect --base origin/main --group files
                </span>
              </div>
              <div className="whitespace-pre text-paper/45">
                8 files changed . detailed attribution report
              </div>
              <div className="whitespace-pre text-paper/45">
                key: <span className="text-human">= human</span>{' '}
                <span className="text-claude"># claude</span>{' '}
                <span className="text-mixed">: mixed</span>
              </div>

              <div className="whitespace-pre text-paper/30">{`
──────────────────────────────────────────────────────────────────────────────────────
`}</div>

              <div className="whitespace-pre font-semibold text-paper/68">
                FILE BREAKDOWN
              </div>
              <div className="whitespace-pre text-paper/34">
                {'#  PATH'.padEnd(37, ' ')}
                {'LINES'.padStart(7, ' ')}
                {'HUMAN'.padStart(8, ' ')}
                {'CLAUDE'.padStart(9, ' ')}
                {'MIXED'.padStart(8, ' ')}  ATTRIBUTION            FLAG
              </div>

              {files.map((file, index) => (
                <TerminalRow file={file} index={index} key={file.path} />
              ))}

              <div className="whitespace-pre text-paper/30">{`
──────────────────────────────────────────────────────────────────────────────────────
`}</div>

              <div className="whitespace-pre text-paper/45">
                review hint: start with <span className="text-claude">CLAUDE-HEAVY</span>{' '}
                and <span className="text-mixed">SHARED-EDIT</span> files first
              </div>
              <div className="whitespace-pre">
                <span className="text-paper/30">$</span>{' '}
                <span className="inline-block h-[1.1em] w-[0.55em] animate-pulse bg-paper/70 align-middle" />
              </div>
            </code>
          </pre>
        </div>
      </div>
    </section>
  )
}
"#;

        let expected = [
            1usize, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 46, 92, 108, 109, 110, 111, 112, 113, 114, 115,
            116, 136, 137, 138, 139, 140, 141, 142, 143, 144, 145, 146, 147, 148, 149, 150, 151,
            152, 153, 162, 163, 179, 180, 214, 215, 216, 217, 218,
        ]
        .into_iter()
        .collect::<BTreeSet<_>>();

        (
            AuthoredHunk {
                file: PathBuf::from("src/example.rs"),
                patch_index: 0,
                kind: AuthoredHunkKind::Write,
                lines: claude_written.lines().map(str::to_owned).collect(),
                leading_context: Vec::new(),
                trailing_context: Vec::new(),
            },
            head.lines().map(str::to_owned).collect(),
            expected,
        )
    }

    #[test]
    fn write_hunk_matches_real_world_file_breakdown_oracle() {
        let (hunk, head, expected) = file_breakdown_fixture();

        let actual = match_write_hunk(&head, &hunk)
            .into_iter()
            .collect::<BTreeSet<_>>();

        assert_eq!(actual, expected);
    }

    #[test]
    fn write_hunk_keeps_problematic_real_world_terminal_lines() {
        let (hunk, head, _) = file_breakdown_fixture();

        let actual = match_write_hunk(&head, &hunk)
            .into_iter()
            .collect::<BTreeSet<_>>();

        assert!(actual.contains(&179));
        assert!(actual.contains(&180));
        assert!(!actual.contains(&187));
    }

    #[test]
    fn later_patch_overrides_same_head_line() {
        let tmp = TempDir::new().unwrap();
        let repo = init_repo(tmp.path());
        commit_file(
            &repo,
            tmp.path(),
            "src/example.rs",
            "start\nfinal\nend\n",
            "feature",
        );

        let attributions = attribute_head(
            &repo,
            &[
                edit_hunk(&["final"], &["start"], &["end"], 0),
                edit_hunk(&["final"], &["start"], &["end"], 1),
            ],
            &IgnoreMatcher::empty(),
        )
        .unwrap();

        assert_eq!(attributions.len(), 1);
        assert_eq!(
            attributions[0].claude_head_lines,
            [2usize].into_iter().collect::<BTreeSet<_>>()
        );
    }

    #[test]
    fn inverted_anchor_range_does_not_panic() {
        // Leading context matches AFTER trailing context in head, producing
        // start > end which used to panic on slice indexing.
        // Authored lines "x","y" appear twice so exact_unique_authored_range
        // returns None, forcing the code into anchor_candidate_range.
        let head = vec!["trail", "x", "y", "other", "x", "y", "lead"]
            .into_iter()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let hunk = edit_hunk(&["x", "y"], &["lead"], &["trail"], 0);

        // Should not panic — just returns best-effort match.
        let _ = match_edit_hunk(&head, &hunk);
    }

    #[test]
    fn missing_head_file_produces_no_attribution() {
        let tmp = TempDir::new().unwrap();
        let repo = init_repo(tmp.path());

        let attributions = attribute_head(
            &repo,
            &[edit_hunk(&["x"], &[], &[], 0)],
            &IgnoreMatcher::empty(),
        )
        .unwrap();

        assert!(attributions.is_empty());
    }
}
