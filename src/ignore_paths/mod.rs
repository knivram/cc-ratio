use std::path::Path;

use anyhow::{Context, Result};
use ignore::gitignore::{Gitignore, GitignoreBuilder};

pub const IGNORE_FILE_NAME: &str = ".cc-ratioignore";

pub struct IgnoreMatcher {
    inner: Gitignore,
}

impl IgnoreMatcher {
    pub fn build(repo_root: &Path, cli_patterns: &[String]) -> Result<Self> {
        let mut builder = GitignoreBuilder::new(repo_root);

        let ignore_file = repo_root.join(IGNORE_FILE_NAME);
        if ignore_file.exists() {
            if let Some(err) = builder.add(&ignore_file) {
                return Err(anyhow::Error::new(err)
                    .context(format!("failed to parse {}", ignore_file.display())));
            }
        }

        for (idx, pattern) in cli_patterns.iter().enumerate() {
            builder
                .add_line(None, pattern)
                .with_context(|| format!("invalid --ignore pattern #{}: {pattern}", idx + 1))?;
        }

        let inner = builder.build().context("failed to build ignore matcher")?;
        Ok(Self { inner })
    }

    pub fn empty() -> Self {
        Self {
            inner: Gitignore::empty(),
        }
    }

    pub fn is_ignored(&self, rel_path: &Path) -> bool {
        self.inner
            .matched_path_or_any_parents(rel_path, false)
            .is_ignore()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn no_file_no_cli_ignores_nothing() {
        let tmp = TempDir::new().unwrap();
        let matcher = IgnoreMatcher::build(tmp.path(), &[]).unwrap();

        assert!(!matcher.is_ignored(Path::new("src/main.rs")));
        assert!(!matcher.is_ignored(Path::new("Cargo.lock")));
    }

    #[test]
    fn patterns_from_file_match() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join(IGNORE_FILE_NAME), "Cargo.lock\ndist/\n").unwrap();

        let matcher = IgnoreMatcher::build(tmp.path(), &[]).unwrap();

        assert!(matcher.is_ignored(Path::new("Cargo.lock")));
        assert!(matcher.is_ignored(Path::new("dist/bundle.js")));
        assert!(!matcher.is_ignored(Path::new("src/main.rs")));
    }

    #[test]
    fn cli_only_patterns_match() {
        let tmp = TempDir::new().unwrap();

        let matcher = IgnoreMatcher::build(
            tmp.path(),
            &["*.lock".to_string(), "generated/**".to_string()],
        )
        .unwrap();

        assert!(matcher.is_ignored(Path::new("Cargo.lock")));
        assert!(matcher.is_ignored(Path::new("generated/api.rs")));
        assert!(!matcher.is_ignored(Path::new("src/main.rs")));
    }

    #[test]
    fn file_and_cli_patterns_combine() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join(IGNORE_FILE_NAME), "*.lock\n").unwrap();

        let matcher = IgnoreMatcher::build(tmp.path(), &["generated/**".to_string()]).unwrap();

        assert!(matcher.is_ignored(Path::new("Cargo.lock")));
        assert!(matcher.is_ignored(Path::new("generated/api.rs")));
    }

    #[test]
    fn directory_pattern_matches_nested_files() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join(IGNORE_FILE_NAME), "target/\n").unwrap();

        let matcher = IgnoreMatcher::build(tmp.path(), &[]).unwrap();

        assert!(matcher.is_ignored(Path::new("target/debug/app")));
        assert!(matcher.is_ignored(Path::new("target/release/app.rlib")));
    }

    #[test]
    fn negation_reincludes_file() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join(IGNORE_FILE_NAME), "*.lock\n!keep.lock\n").unwrap();

        let matcher = IgnoreMatcher::build(tmp.path(), &[]).unwrap();

        assert!(matcher.is_ignored(Path::new("Cargo.lock")));
        assert!(!matcher.is_ignored(Path::new("keep.lock")));
    }

    #[test]
    fn empty_matcher_ignores_nothing() {
        let matcher = IgnoreMatcher::empty();

        assert!(!matcher.is_ignored(Path::new("anything")));
        assert!(!matcher.is_ignored(Path::new("dist/bundle.js")));
    }
}
