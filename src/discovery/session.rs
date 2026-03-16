use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use super::sanitize::sanitize_path;

/// Determine the session directory, either from an explicit override or by
/// auto-detecting from `~/.claude/projects/<sanitized-path>/`.
pub fn find_session_dir(repo_root: &Path, override_dir: Option<&Path>) -> Result<PathBuf> {
    if let Some(dir) = override_dir {
        if !dir.is_dir() {
            bail!("session directory does not exist: {}", dir.display());
        }
        return Ok(dir.to_path_buf());
    }

    let home = dirs::home_dir().context("could not determine home directory")?;
    let project_name = sanitize_path(repo_root);
    let session_dir = home.join(".claude").join("projects").join(&project_name);

    if !session_dir.is_dir() {
        bail!(
            "no Claude Code session directory found at {}",
            session_dir.display()
        );
    }

    Ok(session_dir)
}

/// Find all `.jsonl` session files in the session directory.
///
/// Looks in the root of `session_dir` and in `<uuid>/subagents/` subdirectories.
/// Returns paths sorted alphabetically.
pub fn find_session_files(session_dir: &Path) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();

    // Root-level .jsonl files
    collect_jsonl_files(session_dir, &mut files)?;

    // Look inside subdirectories for subagent files
    let entries = std::fs::read_dir(session_dir).with_context(|| {
        format!(
            "failed to read session directory: {}",
            session_dir.display()
        )
    })?;

    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            // Check for subagents/ subdirectory
            let subagents = path.join("subagents");
            if subagents.is_dir() {
                collect_jsonl_files(&subagents, &mut files)?;
            }
        }
    }

    files.sort();
    Ok(files)
}

fn collect_jsonl_files(dir: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    let entries = std::fs::read_dir(dir)
        .with_context(|| format!("failed to read directory: {}", dir.display()))?;

    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if path.is_file()
            && let Some(ext) = path.extension()
            && ext == "jsonl"
        {
            files.push(path);
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn create_session_structure(dir: &Path) {
        // Root-level jsonl files
        fs::write(dir.join("session1.jsonl"), "{}").unwrap();
        fs::write(dir.join("session2.jsonl"), "{}").unwrap();
        // Non-jsonl file (should be ignored)
        fs::write(dir.join("notes.txt"), "ignore me").unwrap();
        // Subagent directory
        let subagent_dir = dir.join("abc-123").join("subagents");
        fs::create_dir_all(&subagent_dir).unwrap();
        fs::write(subagent_dir.join("sub1.jsonl"), "{}").unwrap();
    }

    #[test]
    fn finds_root_jsonl_files() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("a.jsonl"), "{}").unwrap();
        fs::write(tmp.path().join("b.jsonl"), "{}").unwrap();

        let files = find_session_files(tmp.path()).unwrap();
        assert_eq!(files.len(), 2);
        assert!(files.iter().all(|f| f.extension().unwrap() == "jsonl"));
    }

    #[test]
    fn finds_subagent_jsonl_files() {
        let tmp = TempDir::new().unwrap();
        let sub = tmp.path().join("uuid-1").join("subagents");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("agent.jsonl"), "{}").unwrap();

        let files = find_session_files(tmp.path()).unwrap();
        assert_eq!(files.len(), 1);
    }

    #[test]
    fn finds_both_root_and_subagent() {
        let tmp = TempDir::new().unwrap();
        create_session_structure(tmp.path());

        let files = find_session_files(tmp.path()).unwrap();
        assert_eq!(files.len(), 3); // 2 root + 1 subagent
    }

    #[test]
    fn ignores_non_jsonl() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("notes.txt"), "nope").unwrap();
        fs::write(tmp.path().join("data.json"), "nope").unwrap();

        let files = find_session_files(tmp.path()).unwrap();
        assert!(files.is_empty());
    }

    #[test]
    fn empty_dir() {
        let tmp = TempDir::new().unwrap();
        let files = find_session_files(tmp.path()).unwrap();
        assert!(files.is_empty());
    }

    #[test]
    fn override_dir_works() {
        let tmp = TempDir::new().unwrap();
        let repo_root = Path::new("/fake/repo");
        let result = find_session_dir(repo_root, Some(tmp.path())).unwrap();
        assert_eq!(result, tmp.path());
    }

    #[test]
    fn override_nonexistent_errors() {
        let repo_root = Path::new("/fake/repo");
        let bad_path = Path::new("/nonexistent/session/dir");
        let result = find_session_dir(repo_root, Some(bad_path));
        assert!(result.is_err());
    }
}
