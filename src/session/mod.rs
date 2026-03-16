mod parse;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// The kind of mutation Claude performed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchKind {
    Edit {
        old_string: String,
        new_string: String,
    },
    Write {
        content: String,
    },
}

/// A single file-mutating action extracted from a Claude Code session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudePatch {
    /// Path relative to the repo root.
    pub file: PathBuf,
    /// What kind of mutation.
    pub kind: PatchKind,
    /// Global ordering index (monotonically increasing across all session files).
    pub sequence: u64,
}

/// Parse all session files and extract Claude patches.
///
/// Files are processed in modification-time order so that patches from earlier
/// sessions get lower sequence numbers.  Within each file, line order is
/// preserved.
pub fn parse_sessions(session_files: &[PathBuf], repo_root: &Path) -> Result<Vec<ClaudePatch>> {
    let mut patches = Vec::new();
    let mut sequence: u64 = 0;

    // Sort session files by modification time for cross-file ordering.
    let mut sorted_files = session_files.to_vec();
    sorted_files.sort_by_key(|f| {
        std::fs::metadata(f)
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH)
    });

    for file_path in &sorted_files {
        let content = std::fs::read_to_string(file_path)
            .with_context(|| format!("failed to read session file: {}", file_path.display()))?;

        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let mut line_patches = parse::extract_patches_from_line(line, repo_root, &mut sequence);
            patches.append(&mut line_patches);
        }
    }

    Ok(patches)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use tempfile::TempDir;

    use super::*;

    fn write_jsonl(dir: &Path, name: &str, lines: &[&str]) -> PathBuf {
        let path = dir.join(name);
        let mut f = std::fs::File::create(&path).unwrap();
        for line in lines {
            writeln!(f, "{line}").unwrap();
        }
        path
    }

    #[test]
    fn parse_sessions_from_temp_files() {
        let tmp = TempDir::new().unwrap();
        let repo_root = PathBuf::from("/home/user/project");

        let f1 = write_jsonl(
            tmp.path(),
            "session1.jsonl",
            &[
                r#"{"type":"assistant","content":[{"type":"tool_use","name":"Edit","input":{"file_path":"/home/user/project/a.rs","old_string":"old","new_string":"new"}}]}"#,
            ],
        );
        let f2 = write_jsonl(
            tmp.path(),
            "session2.jsonl",
            &[
                r#"{"type":"assistant","content":[{"type":"tool_use","name":"Write","input":{"file_path":"/home/user/project/b.rs","content":"hello"}}]}"#,
            ],
        );

        let patches = parse_sessions(&[f1, f2], &repo_root).unwrap();
        assert_eq!(patches.len(), 2);
        assert_eq!(patches[0].file, PathBuf::from("a.rs"));
        assert_eq!(patches[1].file, PathBuf::from("b.rs"));
    }

    #[test]
    fn empty_session_files() {
        let patches = parse_sessions(&[], &PathBuf::from("/tmp")).unwrap();
        assert!(patches.is_empty());
    }

    #[test]
    fn file_with_mixed_valid_invalid_lines() {
        let tmp = TempDir::new().unwrap();
        let repo_root = PathBuf::from("/repo");

        let f = write_jsonl(
            tmp.path(),
            "mixed.jsonl",
            &[
                r#"{"type":"user","content":"hi"}"#,
                "not json at all",
                "",
                r#"{"type":"assistant","content":[{"type":"tool_use","name":"Write","input":{"file_path":"/repo/x.rs","content":"x"}}]}"#,
                r#"{"type":"assistant","content":[{"type":"text","text":"done"}]}"#,
            ],
        );

        let patches = parse_sessions(&[f], &repo_root).unwrap();
        assert_eq!(patches.len(), 1);
        assert_eq!(patches[0].file, PathBuf::from("x.rs"));
    }

    #[test]
    fn ordering_across_files() {
        let tmp = TempDir::new().unwrap();
        let repo_root = PathBuf::from("/repo");

        // Create first file (will have earlier mtime)
        let f1 = write_jsonl(
            tmp.path(),
            "first.jsonl",
            &[
                r#"{"type":"tool_use","name":"Write","input":{"file_path":"/repo/first.rs","content":"1"}}"#,
            ],
        );

        // Small delay to ensure different mtime
        std::thread::sleep(std::time::Duration::from_millis(50));

        let f2 = write_jsonl(
            tmp.path(),
            "second.jsonl",
            &[
                r#"{"type":"tool_use","name":"Write","input":{"file_path":"/repo/second.rs","content":"2"}}"#,
            ],
        );

        let patches = parse_sessions(&[f2.clone(), f1.clone()], &repo_root).unwrap();
        assert_eq!(patches.len(), 2);
        // first.jsonl has earlier mtime, so its patch comes first regardless of input order
        assert_eq!(patches[0].file, PathBuf::from("first.rs"));
        assert_eq!(patches[0].sequence, 0);
        assert_eq!(patches[1].file, PathBuf::from("second.rs"));
        assert_eq!(patches[1].sequence, 1);
    }
}
