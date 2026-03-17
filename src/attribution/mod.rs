use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use git2::{DiffOptions, Oid, Repository};

use crate::diff::{AuthoredHunk, AuthoredHunkKind};

const SINGLE_ANCHOR_WINDOW_MULTIPLIER: usize = 3;
const SINGLE_ANCHOR_WINDOW_MIN: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadFileAttribution {
    pub file: PathBuf,
    pub claude_head_lines: BTreeSet<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifiedFile {
    pub file: PathBuf,
    pub claude_lines: usize,
    pub human_lines: usize,
    pub total_changed_lines: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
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

pub fn attribute_head(
    repo: &Repository,
    hunks: &[AuthoredHunk],
) -> Result<Vec<HeadFileAttribution>> {
    let mut grouped = BTreeMap::<PathBuf, Vec<AuthoredHunk>>::new();
    for hunk in hunks {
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

    lcs_line_numbers(&hunk.lines, head_lines, 0)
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
            Some(CandidateRange { start, end })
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
        )
        .unwrap();

        assert_eq!(attributions.len(), 1);
        assert_eq!(
            attributions[0].claude_head_lines,
            [2usize].into_iter().collect::<BTreeSet<_>>()
        );
    }

    #[test]
    fn missing_head_file_produces_no_attribution() {
        let tmp = TempDir::new().unwrap();
        let repo = init_repo(tmp.path());

        let attributions = attribute_head(&repo, &[edit_hunk(&["x"], &[], &[], 0)]).unwrap();

        assert!(attributions.is_empty());
    }
}
