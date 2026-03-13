pub mod repo;
pub mod sanitize;
pub mod session;

use std::path::PathBuf;

use anyhow::Result;
use git2::Oid;

/// All information gathered during the discovery phase.
#[derive(Debug)]
pub struct DiscoveryContext {
    pub repo_root: PathBuf,
    pub project_dir_name: String,
    pub session_dir: PathBuf,
    pub session_files: Vec<PathBuf>,
    pub merge_base: Oid,
    pub base_branch: String,
}

/// Run the full discovery pipeline: locate the repo, session files, and merge-base.
pub fn discover(
    base_branch: &str,
    session_dir_override: Option<&std::path::Path>,
) -> Result<DiscoveryContext> {
    let (repository, repo_root) = repo::open_repo()?;
    let project_dir_name = sanitize::sanitize_path(&repo_root);
    let session_dir = session::find_session_dir(&repo_root, session_dir_override)?;
    let session_files = session::find_session_files(&session_dir)?;
    let merge_base = repo::merge_base(&repository, base_branch)?;

    Ok(DiscoveryContext {
        repo_root,
        project_dir_name,
        session_dir,
        session_files,
        merge_base,
        base_branch: base_branch.to_string(),
    })
}
