use std::path::PathBuf;

use similar::{ChangeTag, TextDiff};

use crate::session::{ClaudePatch, PatchKind};

const CONTEXT_RADIUS: usize = 3;

/// A contiguous Claude-authored region extracted from a patch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthoredHunk {
    pub file: PathBuf,
    pub patch_index: usize,
    pub kind: AuthoredHunkKind,
    pub lines: Vec<String>,
    pub leading_context: Vec<String>,
    pub trailing_context: Vec<String>,
}

/// The patch origin for an authored hunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthoredHunkKind {
    Edit,
    Write,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectedChangeTag {
    Equal,
    Insert,
}

#[derive(Debug)]
struct ProjectedChange {
    tag: ProjectedChangeTag,
    line: String,
}

/// Extract ordered authored hunks from Claude patches.
pub fn extract_authored_hunks(patches: &[ClaudePatch]) -> Vec<AuthoredHunk> {
    patches
        .iter()
        .enumerate()
        .flat_map(|(patch_index, patch)| match &patch.kind {
            PatchKind::Edit {
                old_string,
                new_string,
                ..
            } => extract_edit_hunks(&patch.file, patch_index, old_string, new_string),
            PatchKind::Write { content } => vec![AuthoredHunk {
                file: patch.file.clone(),
                patch_index,
                kind: AuthoredHunkKind::Write,
                lines: normalized_lines(content),
                leading_context: Vec::new(),
                trailing_context: Vec::new(),
            }],
        })
        .collect()
}

fn extract_edit_hunks(
    file: &std::path::Path,
    patch_index: usize,
    old_text: &str,
    new_text: &str,
) -> Vec<AuthoredHunk> {
    let diff = TextDiff::from_lines(old_text, new_text);
    let projected_changes: Vec<ProjectedChange> = diff
        .iter_all_changes()
        .filter_map(|change| match change.tag() {
            ChangeTag::Equal => Some(ProjectedChange {
                tag: ProjectedChangeTag::Equal,
                line: normalize_line(change.value()),
            }),
            ChangeTag::Insert => Some(ProjectedChange {
                tag: ProjectedChangeTag::Insert,
                line: normalize_line(change.value()),
            }),
            ChangeTag::Delete => None,
        })
        .collect();
    let mut hunks = Vec::new();
    let mut idx = 0;

    while idx < projected_changes.len() {
        if projected_changes[idx].tag != ProjectedChangeTag::Insert {
            idx += 1;
            continue;
        }

        let start = idx;
        while idx < projected_changes.len()
            && projected_changes[idx].tag == ProjectedChangeTag::Insert
        {
            idx += 1;
        }
        let end = idx;

        hunks.push(AuthoredHunk {
            file: file.to_path_buf(),
            patch_index,
            kind: AuthoredHunkKind::Edit,
            lines: projected_changes[start..end]
                .iter()
                .map(|change| change.line.clone())
                .collect(),
            leading_context: collect_leading_context(&projected_changes, start),
            trailing_context: collect_trailing_context(&projected_changes, end),
        });
    }

    hunks
}

fn collect_leading_context(projected_changes: &[ProjectedChange], start: usize) -> Vec<String> {
    let mut context = Vec::new();
    let mut idx = start;

    while idx > 0 && context.len() < CONTEXT_RADIUS {
        idx -= 1;
        if projected_changes[idx].tag != ProjectedChangeTag::Equal {
            break;
        }
        context.push(projected_changes[idx].line.clone());
    }

    context.reverse();
    context
}

fn collect_trailing_context(projected_changes: &[ProjectedChange], end: usize) -> Vec<String> {
    let mut context = Vec::new();
    let mut idx = end;

    while idx < projected_changes.len() && context.len() < CONTEXT_RADIUS {
        if projected_changes[idx].tag != ProjectedChangeTag::Equal {
            break;
        }
        context.push(projected_changes[idx].line.clone());
        idx += 1;
    }

    context
}

fn normalized_lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_owned).collect()
}

fn normalize_line(line: &str) -> String {
    line.trim_end_matches(['\r', '\n']).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{ClaudePatch, PatchKind};

    fn patch(kind: PatchKind) -> ClaudePatch {
        ClaudePatch {
            file: PathBuf::from("src/example.rs"),
            kind,
            timestamp: "2026-03-17T12:00:00Z".to_string(),
            tool_use_id: "toolu_test".to_string(),
            session_file: PathBuf::from("session.jsonl"),
        }
    }

    fn edit_patch(old_text: &str, new_text: &str) -> ClaudePatch {
        patch(PatchKind::Edit {
            old_string: old_text.to_string(),
            new_string: new_text.to_string(),
            replace_all: false,
        })
    }

    fn write_patch(content: &str) -> ClaudePatch {
        patch(PatchKind::Write {
            content: content.to_string(),
        })
    }

    #[test]
    fn extracts_single_insertion() {
        let hunks = extract_authored_hunks(&[edit_patch("a\nb\n", "a\nb\nc\n")]);

        assert_eq!(
            hunks,
            vec![AuthoredHunk {
                file: PathBuf::from("src/example.rs"),
                patch_index: 0,
                kind: AuthoredHunkKind::Edit,
                lines: vec!["c".to_string()],
                leading_context: vec!["a".to_string(), "b".to_string()],
                trailing_context: Vec::new(),
            }]
        );
    }

    #[test]
    fn extracts_replacement_lines() {
        let hunks = extract_authored_hunks(&[edit_patch("one\ntwo\nthree\n", "one\nTWO\nTHREE\n")]);

        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].lines, vec!["TWO", "THREE"]);
        assert_eq!(hunks[0].leading_context, vec!["one"]);
        assert!(hunks[0].trailing_context.is_empty());
    }

    #[test]
    fn extracts_multiple_hunks_from_one_edit() {
        let hunks = extract_authored_hunks(&[edit_patch("a\nb\nc\nd\ne\n", "a\nB\nc\nD\ne\n")]);

        assert_eq!(hunks.len(), 2);
        assert_eq!(hunks[0].lines, vec!["B"]);
        assert_eq!(hunks[0].leading_context, vec!["a"]);
        assert_eq!(hunks[0].trailing_context, vec!["c"]);
        assert_eq!(hunks[1].lines, vec!["D"]);
        assert_eq!(hunks[1].leading_context, vec!["c"]);
        assert_eq!(hunks[1].trailing_context, vec!["e"]);
    }

    #[test]
    fn ignores_pure_deletions() {
        let hunks = extract_authored_hunks(&[edit_patch("a\nb\nc\n", "a\nc\n")]);

        assert!(hunks.is_empty());
    }

    #[test]
    fn preserves_repeated_identical_lines() {
        let hunks = extract_authored_hunks(&[edit_patch("a\nkeep\n", "a\nx\nx\nkeep\n")]);

        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].lines, vec!["x", "x"]);
    }

    #[test]
    fn preserves_blank_lines() {
        let hunks = extract_authored_hunks(&[edit_patch("a\nb\n", "a\n\nb\n")]);

        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].lines, vec![""]);
        assert_eq!(hunks[0].leading_context, vec!["a"]);
        assert_eq!(hunks[0].trailing_context, vec!["b"]);
    }

    #[test]
    fn does_not_create_synthetic_line_for_trailing_newline() {
        let hunks = extract_authored_hunks(&[write_patch("alpha\nbeta\n")]);

        assert_eq!(hunks.len(), 1);
        assert_eq!(hunks[0].lines, vec!["alpha", "beta"]);
    }

    #[test]
    fn write_emits_single_full_file_hunk() {
        let hunks = extract_authored_hunks(&[write_patch("alpha\nbeta\ngamma")]);

        assert_eq!(
            hunks,
            vec![AuthoredHunk {
                file: PathBuf::from("src/example.rs"),
                patch_index: 0,
                kind: AuthoredHunkKind::Write,
                lines: vec!["alpha".to_string(), "beta".to_string(), "gamma".to_string()],
                leading_context: Vec::new(),
                trailing_context: Vec::new(),
            }]
        );
    }

    #[test]
    fn successive_patches_remain_separate() {
        let patches = vec![
            edit_patch("a\n", "a\nb\n"),
            edit_patch("a\nb\n", "a\nb\nc\n"),
        ];

        let hunks = extract_authored_hunks(&patches);

        assert_eq!(hunks.len(), 2);
        assert_eq!(hunks[0].patch_index, 0);
        assert_eq!(hunks[0].lines, vec!["b"]);
        assert_eq!(hunks[1].patch_index, 1);
        assert_eq!(hunks[1].lines, vec!["c"]);
    }

    #[test]
    fn context_is_clipped_at_file_edges() {
        let hunks = extract_authored_hunks(&[edit_patch(
            "top\nmiddle\nbottom\n",
            "NEW\ntop\nmiddle\nbottom\nTAIL\n",
        )]);

        assert_eq!(hunks.len(), 2);
        assert_eq!(hunks[0].lines, vec!["NEW"]);
        assert!(hunks[0].leading_context.is_empty());
        assert_eq!(hunks[0].trailing_context, vec!["top", "middle", "bottom"]);
        assert_eq!(hunks[1].lines, vec!["TAIL"]);
        assert_eq!(hunks[1].leading_context, vec!["top", "middle", "bottom"]);
        assert!(hunks[1].trailing_context.is_empty());
    }

    #[test]
    fn context_excludes_authored_lines_from_neighboring_hunks() {
        let hunks = extract_authored_hunks(&[edit_patch(
            "start\nold-a\nmiddle\nold-b\nend\n",
            "start\nnew-a\nmiddle\nnew-b\nend\n",
        )]);

        assert_eq!(hunks.len(), 2);
        assert_eq!(hunks[0].lines, vec!["new-a"]);
        assert_eq!(hunks[0].leading_context, vec!["start"]);
        assert_eq!(hunks[0].trailing_context, vec!["middle"]);
        assert_eq!(hunks[1].lines, vec!["new-b"]);
        assert_eq!(hunks[1].leading_context, vec!["middle"]);
        assert_eq!(hunks[1].trailing_context, vec!["end"]);
    }
}
