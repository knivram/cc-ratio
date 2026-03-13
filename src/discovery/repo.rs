use std::path::PathBuf;

use anyhow::{Context, Result};
use git2::{Oid, Repository};

/// Open the git repository that contains the current working directory.
/// Returns the repository and its root path.
pub fn open_repo() -> Result<(Repository, PathBuf)> {
    let repo = Repository::discover(".")
        .context("not inside a git repository")?;
    let root = repo
        .workdir()
        .context("repository has no working directory (bare repo)")?
        .to_path_buf();
    Ok((repo, root))
}

/// Compute the merge-base between `base_branch` and HEAD.
pub fn merge_base(repo: &Repository, base_branch: &str) -> Result<Oid> {
    let base_ref = repo
        .resolve_reference_from_short_name(base_branch)
        .with_context(|| format!("could not resolve branch '{base_branch}'"))?;
    let base_commit = base_ref
        .peel_to_commit()
        .with_context(|| format!("could not peel '{base_branch}' to a commit"))?;

    let head_ref = repo.head().context("could not resolve HEAD")?;
    let head_commit = head_ref
        .peel_to_commit()
        .context("could not peel HEAD to a commit")?;

    let mb = repo
        .merge_base(base_commit.id(), head_commit.id())
        .with_context(|| {
            format!(
                "could not find merge-base between '{base_branch}' and HEAD"
            )
        })?;

    Ok(mb)
}

#[cfg(test)]
mod tests {
    use super::*;
    use git2::Signature;
    use tempfile::TempDir;

    fn init_repo_with_commit(dir: &std::path::Path) -> Repository {
        let repo = Repository::init(dir).unwrap();
        let sig = Signature::now("Test", "test@test.com").unwrap();
        let tree_id = {
            let mut index = repo.index().unwrap();
            index.write_tree().unwrap()
        };
        {
            let tree = repo.find_tree(tree_id).unwrap();
            repo.commit(Some("HEAD"), &sig, &sig, "initial", &tree, &[])
                .unwrap();
        }
        // Create a "main" branch pointing to the initial commit
        {
            let head = repo.head().unwrap().peel_to_commit().unwrap();
            repo.branch("main", &head, false).unwrap();
        }
        repo
    }

    #[test]
    fn merge_base_simple() {
        let tmp = TempDir::new().unwrap();
        let repo = init_repo_with_commit(tmp.path());
        let sig = Signature::now("Test", "test@test.com").unwrap();

        let initial_oid = repo.head().unwrap().peel_to_commit().unwrap().id();

        // Create a feature branch and add a commit
        {
            let initial = repo.head().unwrap().peel_to_commit().unwrap();
            repo.branch("feature", &initial, false).unwrap();
        }
        repo.set_head("refs/heads/feature").unwrap();

        let tree_id = {
            let mut index = repo.index().unwrap();
            index.write_tree().unwrap()
        };
        {
            let tree = repo.find_tree(tree_id).unwrap();
            let initial = repo.find_commit(initial_oid).unwrap();
            repo.commit(Some("HEAD"), &sig, &sig, "feature work", &tree, &[&initial])
                .unwrap();
        }

        let mb = merge_base(&repo, "main").unwrap();
        assert_eq!(mb, initial_oid);
    }

    #[test]
    fn merge_base_nonexistent_branch() {
        let tmp = TempDir::new().unwrap();
        let repo = init_repo_with_commit(tmp.path());
        let result = merge_base(&repo, "nonexistent");
        assert!(result.is_err());
    }

    #[test]
    fn merge_base_same_commit() {
        let tmp = TempDir::new().unwrap();
        let repo = init_repo_with_commit(tmp.path());
        // HEAD is on the same commit as main
        let head_oid = repo.head().unwrap().peel_to_commit().unwrap().id();
        let mb = merge_base(&repo, "main").unwrap();
        assert_eq!(mb, head_oid);
    }
}
