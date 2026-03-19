pub mod repo;
pub mod sanitize;
pub mod session;

use std::path::PathBuf;

use anyhow::Result;
use git2::Oid;

#[derive(Debug, Clone, Copy)]
pub enum BaselineSpec<'a> {
    MergeBase(&'a str),
    SinceRev(&'a str),
}

/// All information gathered during the discovery phase.
#[derive(Debug)]
pub struct DiscoveryContext {
    pub repo_root: PathBuf,
    pub project_dir_name: String,
    pub session_dir: PathBuf,
    pub session_files: Vec<PathBuf>,
    pub baseline: Oid,
    pub baseline_label: String,
}

/// Run the full discovery pipeline: locate the repo, session files, and baseline commit.
pub fn discover(
    baseline_spec: BaselineSpec<'_>,
    session_dir_override: Option<&std::path::Path>,
) -> Result<DiscoveryContext> {
    let (repository, repo_root) = repo::open_repo()?;
    let project_dir_name = sanitize::sanitize_path(&repo_root);
    let session_dir = session::find_session_dir(&repo_root, session_dir_override)?;
    let session_files = session::find_session_files(&session_dir)?;
    let (baseline, baseline_label) = match baseline_spec {
        BaselineSpec::MergeBase(base_branch) => (
            repo::merge_base(&repository, base_branch)?,
            base_branch.to_string(),
        ),
        BaselineSpec::SinceRev(revision) => (
            repo::resolve_revision(&repository, revision)?,
            revision.to_string(),
        ),
    };

    Ok(DiscoveryContext {
        repo_root,
        project_dir_name,
        session_dir,
        session_files,
        baseline,
        baseline_label,
    })
}
