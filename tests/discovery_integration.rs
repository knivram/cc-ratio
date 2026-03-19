use std::fs;

use assert_cmd::Command as AssertCommand;
use git2::{Repository, Signature};
use predicates::prelude::*;
use tempfile::TempDir;

fn init_repo_with_commit(dir: &std::path::Path) -> Repository {
    let repo = Repository::init(dir).unwrap();
    let sig = Signature::now("Test", "test@test.com").unwrap();

    // Write a file so we have something to commit
    fs::write(dir.join("README.md"), "# test").unwrap();
    let tree_id = {
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new("README.md")).unwrap();
        index.write().unwrap();
        index.write_tree().unwrap()
    };
    {
        let tree = repo.find_tree(tree_id).unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "initial", &tree, &[])
            .unwrap();
    }
    {
        let head = repo.head().unwrap().peel_to_commit().unwrap();
        repo.branch("main", &head, false).unwrap();
    }
    repo
}

#[test]
fn test_merge_base_simple() {
    let tmp = TempDir::new().unwrap();
    let repo = init_repo_with_commit(tmp.path());
    let sig = Signature::now("Test", "test@test.com").unwrap();

    let initial_oid = repo.head().unwrap().peel_to_commit().unwrap().id();

    // Create feature branch with a new commit
    {
        let initial = repo.head().unwrap().peel_to_commit().unwrap();
        repo.branch("feature", &initial, false).unwrap();
    }
    repo.set_head("refs/heads/feature").unwrap();

    fs::write(tmp.path().join("feature.txt"), "feature work").unwrap();
    let tree_id = {
        let mut index = repo.index().unwrap();
        index.add_path(std::path::Path::new("feature.txt")).unwrap();
        index.write().unwrap();
        index.write_tree().unwrap()
    };
    {
        let tree = repo.find_tree(tree_id).unwrap();
        let initial = repo.find_commit(initial_oid).unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "feature work", &tree, &[&initial])
            .unwrap();
    }

    let mb = cc_ratio::discovery::repo::merge_base(&repo, "main").unwrap();
    assert_eq!(mb, initial_oid);
}

#[test]
fn test_merge_base_nonexistent_branch() {
    let tmp = TempDir::new().unwrap();
    let repo = init_repo_with_commit(tmp.path());
    let result = cc_ratio::discovery::repo::merge_base(&repo, "nonexistent");
    assert!(result.is_err());
    let err_msg = format!("{}", result.unwrap_err());
    assert!(err_msg.contains("nonexistent"));
}

#[test]
fn test_merge_base_same_commit() {
    let tmp = TempDir::new().unwrap();
    let repo = init_repo_with_commit(tmp.path());
    let head_oid = repo.head().unwrap().peel_to_commit().unwrap().id();
    let mb = cc_ratio::discovery::repo::merge_base(&repo, "main").unwrap();
    assert_eq!(mb, head_oid);
}

#[test]
fn test_full_discovery_with_override() {
    let repo_tmp = TempDir::new().unwrap();
    let _repo = init_repo_with_commit(repo_tmp.path());

    // Create a fake session directory with some .jsonl files
    let session_tmp = TempDir::new().unwrap();
    fs::write(session_tmp.path().join("session.jsonl"), "{}").unwrap();
    let sub = session_tmp.path().join("uuid-1").join("subagents");
    fs::create_dir_all(&sub).unwrap();
    fs::write(sub.join("agent.jsonl"), "{}").unwrap();

    // Run discovery from the temp repo directory
    let original_dir = std::env::current_dir().unwrap();
    std::env::set_current_dir(repo_tmp.path()).unwrap();

    let ctx = cc_ratio::discovery::discover(
        cc_ratio::discovery::BaselineSpec::MergeBase("main"),
        Some(session_tmp.path()),
    )
    .unwrap();

    // Restore directory
    std::env::set_current_dir(&original_dir).unwrap();

    assert_eq!(
        ctx.repo_root.canonicalize().unwrap(),
        repo_tmp.path().canonicalize().unwrap()
    );
    assert_eq!(
        ctx.session_dir.canonicalize().unwrap(),
        session_tmp.path().canonicalize().unwrap()
    );
    assert_eq!(ctx.session_files.len(), 2);
    assert_eq!(ctx.baseline_label, "main");
}

#[test]
fn test_cli_help() {
    AssertCommand::cargo_bin("cc-ratio")
        .unwrap()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("--base"))
        .stdout(predicate::str::contains("--since"))
        .stdout(predicate::str::contains("--session-dir"));
}

#[test]
fn test_cli_not_in_git_repo() {
    let tmp = TempDir::new().unwrap();
    AssertCommand::cargo_bin("cc-ratio")
        .unwrap()
        .current_dir(tmp.path())
        .assert()
        .failure()
        .stderr(predicate::str::contains("git"));
}

#[test]
fn test_cli_rejects_base_and_since_together() {
    let tmp = TempDir::new().unwrap();
    let _repo = init_repo_with_commit(tmp.path());

    AssertCommand::cargo_bin("cc-ratio")
        .unwrap()
        .current_dir(tmp.path())
        .args(["--base", "main", "--since", "HEAD~1"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("cannot be used with"));
}

#[test]
fn test_cli_base_mode_no_changes_message() {
    let repo_tmp = TempDir::new().unwrap();
    let _repo = init_repo_with_commit(repo_tmp.path());
    let session_tmp = TempDir::new().unwrap();

    AssertCommand::cargo_bin("cc-ratio")
        .unwrap()
        .current_dir(repo_tmp.path())
        .args(["--base", "main", "--session-dir"])
        .arg(session_tmp.path())
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "No changes to analyze relative to main. Switch to a feature branch or use --since <rev>.",
        ));
}

#[test]
fn test_cli_since_mode_no_changes_message() {
    let repo_tmp = TempDir::new().unwrap();
    let _repo = init_repo_with_commit(repo_tmp.path());
    let session_tmp = TempDir::new().unwrap();

    AssertCommand::cargo_bin("cc-ratio")
        .unwrap()
        .current_dir(repo_tmp.path())
        .args(["--since", "HEAD", "--session-dir"])
        .arg(session_tmp.path())
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "No changes to analyze between HEAD and HEAD.",
        ));
}
