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
    let new_lines = normalized_lines(new_text);
    let mut hunks = Vec::new();
    let mut current_start = None;
    let mut current_lines = Vec::new();

    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => {
                let new_index = change
                    .new_index()
                    .expect("insert changes from new text always have a new index");

                if current_start.is_none() {
                    current_start = Some(new_index);
                }

                current_lines.push(normalize_line(change.to_string()));
            }
            ChangeTag::Equal => {
                finalize_current_hunk(
                    &mut hunks,
                    file,
                    patch_index,
                    &new_lines,
                    &mut current_start,
                    &mut current_lines,
                );
            }
            ChangeTag::Delete => {}
        }
    }

    finalize_current_hunk(
        &mut hunks,
        file,
        patch_index,
        &new_lines,
        &mut current_start,
        &mut current_lines,
    );

    hunks
}

fn finalize_current_hunk(
    hunks: &mut Vec<AuthoredHunk>,
    file: &std::path::Path,
    patch_index: usize,
    new_lines: &[String],
    current_start: &mut Option<usize>,
    current_lines: &mut Vec<String>,
) {
    let Some(start) = current_start.take() else {
        return;
    };

    if current_lines.is_empty() {
        return;
    }

    let line_count = current_lines.len();
    let end = start + line_count;
    let leading_start = start.saturating_sub(CONTEXT_RADIUS);
    let trailing_end = usize::min(new_lines.len(), end + CONTEXT_RADIUS);

    hunks.push(AuthoredHunk {
        file: file.to_path_buf(),
        patch_index,
        kind: AuthoredHunkKind::Edit,
        lines: std::mem::take(current_lines),
        leading_context: new_lines[leading_start..start].to_vec(),
        trailing_context: new_lines[end..trailing_end].to_vec(),
    });
}

fn normalized_lines(text: &str) -> Vec<String> {
    text.lines().map(str::to_owned).collect()
}

fn normalize_line(line: String) -> String {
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
        assert_eq!(hunks[0].trailing_context, vec!["c", "D", "e"]);
        assert_eq!(hunks[1].lines, vec!["D"]);
        assert_eq!(hunks[1].leading_context, vec!["a", "B", "c"]);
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
}
