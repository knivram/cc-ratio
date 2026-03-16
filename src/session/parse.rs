use std::path::{Path, PathBuf};

use serde_json::Value;

use super::{ClaudePatch, PatchKind};

/// Extract `ClaudePatch` entries from a single JSONL line.
///
/// Returns an empty `Vec` if the line is not relevant (not a tool_use, wrong
/// tool name, etc.).  Malformed JSON is silently skipped with an stderr
/// warning.
pub(super) fn extract_patches_from_line(
    line: &str,
    repo_root: &Path,
    sequence: &mut u64,
) -> Vec<ClaudePatch> {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        eprintln!("warning: skipping malformed JSON line");
        return Vec::new();
    };

    let mut patches = Vec::new();

    // Pattern A: assistant message with content array
    if let Some(content) = value.get("content").and_then(|c| c.as_array()) {
        for item in content {
            if let Some(patch) = try_extract_tool_use(item, repo_root, sequence) {
                patches.push(patch);
            }
        }
    }

    // Pattern B: bare tool_use object (fallback)
    if patches.is_empty() {
        if let Some(patch) = try_extract_tool_use(&value, repo_root, sequence) {
            patches.push(patch);
        }
    }

    patches
}

/// Try to extract a single `ClaudePatch` from a JSON value that may be a
/// tool_use block.
fn try_extract_tool_use(
    value: &Value,
    repo_root: &Path,
    sequence: &mut u64,
) -> Option<ClaudePatch> {
    let ty = value.get("type")?.as_str()?;
    if ty != "tool_use" {
        return None;
    }

    let name = value.get("name")?.as_str()?;
    let input = value.get("input")?;

    let (file, kind) = match name {
        "Edit" | "edit" => {
            let file_path = input.get("file_path")?.as_str()?;
            let old_string = input.get("old_string")?.as_str()?.to_string();
            let new_string = input.get("new_string")?.as_str()?.to_string();
            let file = normalize_path(file_path, repo_root);
            (
                file,
                PatchKind::Edit {
                    old_string,
                    new_string,
                },
            )
        }
        "Write" | "write" => {
            let file_path = input.get("file_path")?.as_str()?;
            let content = input.get("content")?.as_str()?.to_string();
            let file = normalize_path(file_path, repo_root);
            (file, PatchKind::Write { content })
        }
        _ => return None,
    };

    let seq = *sequence;
    *sequence += 1;
    Some(ClaudePatch {
        file,
        kind,
        sequence: seq,
    })
}

/// Normalize a file path to be relative to the repo root.
///
/// If the path starts with `repo_root`, the prefix is stripped.  Otherwise
/// the path is returned as-is.
fn normalize_path(file_path: &str, repo_root: &Path) -> PathBuf {
    let abs = PathBuf::from(file_path);
    match abs.strip_prefix(repo_root) {
        Ok(rel) => rel.to_path_buf(),
        Err(_) => abs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo_root() -> PathBuf {
        PathBuf::from("/home/user/project")
    }

    #[test]
    fn edit_tool_use_extracted() {
        let line = r#"{"type":"assistant","content":[{"type":"tool_use","name":"Edit","input":{"file_path":"/home/user/project/src/main.rs","old_string":"fn old()","new_string":"fn new()"}}]}"#;
        let mut seq = 0;
        let patches = extract_patches_from_line(line, &repo_root(), &mut seq);
        assert_eq!(patches.len(), 1);
        assert_eq!(patches[0].file, PathBuf::from("src/main.rs"));
        assert_eq!(
            patches[0].kind,
            PatchKind::Edit {
                old_string: "fn old()".into(),
                new_string: "fn new()".into(),
            }
        );
        assert_eq!(patches[0].sequence, 0);
        assert_eq!(seq, 1);
    }

    #[test]
    fn write_tool_use_extracted() {
        let line = r##"{"type":"assistant","content":[{"type":"tool_use","name":"Write","input":{"file_path":"/home/user/project/README.md","content":"# Hello"}}]}"##;
        let mut seq = 0;
        let patches = extract_patches_from_line(line, &repo_root(), &mut seq);
        assert_eq!(patches.len(), 1);
        assert_eq!(patches[0].file, PathBuf::from("README.md"));
        assert_eq!(
            patches[0].kind,
            PatchKind::Write {
                content: "# Hello".into(),
            }
        );
    }

    #[test]
    fn multiple_tool_uses_in_one_message() {
        let line = r#"{"type":"assistant","content":[{"type":"tool_use","name":"Edit","input":{"file_path":"/home/user/project/a.rs","old_string":"a","new_string":"b"}},{"type":"tool_use","name":"Write","input":{"file_path":"/home/user/project/b.rs","content":"new file"}}]}"#;
        let mut seq = 0;
        let patches = extract_patches_from_line(line, &repo_root(), &mut seq);
        assert_eq!(patches.len(), 2);
        assert_eq!(patches[0].sequence, 0);
        assert_eq!(patches[1].sequence, 1);
        assert_eq!(seq, 2);
    }

    #[test]
    fn non_tool_use_content_ignored() {
        let line =
            r#"{"type":"assistant","content":[{"type":"text","text":"Hello, I'll help you."}]}"#;
        let mut seq = 0;
        let patches = extract_patches_from_line(line, &repo_root(), &mut seq);
        assert!(patches.is_empty());
        assert_eq!(seq, 0);
    }

    #[test]
    fn user_message_ignored() {
        let line = r#"{"type":"user","content":"please fix the bug"}"#;
        let mut seq = 0;
        let patches = extract_patches_from_line(line, &repo_root(), &mut seq);
        assert!(patches.is_empty());
    }

    #[test]
    fn malformed_json_skipped() {
        let line = "not valid json {{";
        let mut seq = 0;
        let patches = extract_patches_from_line(line, &repo_root(), &mut seq);
        assert!(patches.is_empty());
        assert_eq!(seq, 0);
    }

    #[test]
    fn missing_input_fields_skipped() {
        // Edit missing old_string
        let line = r#"{"type":"assistant","content":[{"type":"tool_use","name":"Edit","input":{"file_path":"/home/user/project/a.rs","new_string":"b"}}]}"#;
        let mut seq = 0;
        let patches = extract_patches_from_line(line, &repo_root(), &mut seq);
        assert!(patches.is_empty());
    }

    #[test]
    fn bash_tool_ignored() {
        let line = r#"{"type":"assistant","content":[{"type":"tool_use","name":"Bash","input":{"command":"ls -la"}}]}"#;
        let mut seq = 0;
        let patches = extract_patches_from_line(line, &repo_root(), &mut seq);
        assert!(patches.is_empty());
    }

    #[test]
    fn path_normalization() {
        let abs = "/home/user/project/src/lib.rs";
        let result = normalize_path(abs, &repo_root());
        assert_eq!(result, PathBuf::from("src/lib.rs"));
    }

    #[test]
    fn path_already_relative() {
        let rel = "src/lib.rs";
        let result = normalize_path(rel, &repo_root());
        assert_eq!(result, PathBuf::from("src/lib.rs"));
    }

    #[test]
    fn bare_tool_use_object() {
        let line = r#"{"type":"tool_use","name":"Write","input":{"file_path":"/home/user/project/new.rs","content":"fn main() {}"}}"#;
        let mut seq = 0;
        let patches = extract_patches_from_line(line, &repo_root(), &mut seq);
        assert_eq!(patches.len(), 1);
        assert_eq!(patches[0].file, PathBuf::from("new.rs"));
    }

    #[test]
    fn sequence_increments() {
        let line1 = r#"{"type":"tool_use","name":"Write","input":{"file_path":"/home/user/project/a.rs","content":"a"}}"#;
        let line2 = r#"{"type":"tool_use","name":"Write","input":{"file_path":"/home/user/project/b.rs","content":"b"}}"#;
        let mut seq = 0;
        let p1 = extract_patches_from_line(line1, &repo_root(), &mut seq);
        let p2 = extract_patches_from_line(line2, &repo_root(), &mut seq);
        assert_eq!(p1[0].sequence, 0);
        assert_eq!(p2[0].sequence, 1);
    }
}
