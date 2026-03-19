use std::fs;
use std::path::Path;

use assert_cmd::Command as AssertCommand;
use cc_ratio::{attribution, diff, discovery, session};
use git2::{Oid, Repository, Signature};
use predicates::prelude::*;
use serde_json::json;
use tempfile::TempDir;

fn init_repo_with_files(dir: &Path, files: &[(&str, &str)]) -> Repository {
    let repo = Repository::init(dir).unwrap();
    let sig = Signature::now("Test", "test@test.com").unwrap();

    for (path, content) in files {
        let full_path = dir.join(path);
        if let Some(parent) = full_path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(full_path, content).unwrap();
    }

    let tree_id = {
        let mut index = repo.index().unwrap();
        for (path, _) in files {
            index.add_path(Path::new(path)).unwrap();
        }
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

fn create_feature_branch(repo: &Repository) {
    let main = repo
        .find_reference("refs/heads/main")
        .unwrap()
        .peel_to_commit()
        .unwrap();
    repo.branch("feature", &main, false).unwrap();
    repo.set_head("refs/heads/feature").unwrap();
}

fn write_files(dir: &Path, files: &[(&str, &str)]) {
    for (path, content) in files {
        let full_path = dir.join(path);
        if let Some(parent) = full_path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(full_path, content).unwrap();
    }
}

fn commit_paths(repo: &Repository, paths: &[&str], message: &str) -> Oid {
    let sig = Signature::now("Test", "test@test.com").unwrap();
    let tree_id = {
        let mut index = repo.index().unwrap();
        for path in paths {
            index.add_path(Path::new(path)).unwrap();
        }
        index.write().unwrap();
        index.write_tree().unwrap()
    };
    let tree = repo.find_tree(tree_id).unwrap();
    let parent = repo.head().unwrap().peel_to_commit().unwrap();
    repo.commit(Some("HEAD"), &sig, &sig, message, &tree, &[&parent])
        .unwrap()
}

fn write_session_file(path: &Path, records: &[serde_json::Value]) {
    let body = records
        .iter()
        .map(serde_json::to_string)
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap()
        .join("\n");
    fs::write(path, body).unwrap();
}

fn assistant_tool_use(
    timestamp: &str,
    cwd: &Path,
    tool_use: serde_json::Value,
) -> serde_json::Value {
    json!({
        "type": "assistant",
        "timestamp": timestamp,
        "cwd": cwd,
        "message": {
            "content": [tool_use]
        }
    })
}

fn user_tool_result(tool_use_id: &str) -> serde_json::Value {
    json!({
        "type": "user",
        "message": {
            "content": [{
                "type": "tool_result",
                "tool_use_id": tool_use_id,
                "content": "ok"
            }]
        }
    })
}

fn edit_tool_use(
    id: &str,
    file_path: &Path,
    old_string: &str,
    new_string: &str,
) -> serde_json::Value {
    json!({
        "type": "tool_use",
        "id": id,
        "name": "Edit",
        "input": {
            "file_path": file_path,
            "old_string": old_string,
            "new_string": new_string,
            "replace_all": false
        }
    })
}

fn write_tool_use(id: &str, file_path: &Path, content: &str) -> serde_json::Value {
    json!({
        "type": "tool_use",
        "id": id,
        "name": "Write",
        "input": {
            "file_path": file_path,
            "content": content
        }
    })
}

fn run_pipeline(repo_root: &Path, session_dir: &Path) -> attribution::ClassificationReport {
    let repo = Repository::discover(repo_root).unwrap();
    let session_files = discovery::session::find_session_files(session_dir).unwrap();
    let patches = session::parse_session_files(&session_files, repo_root).unwrap();
    let hunks = diff::extract_authored_hunks(&patches);
    let head_attribution = attribution::attribute_head(&repo, &hunks).unwrap();
    let merge_base = discovery::repo::merge_base(&repo, "main").unwrap();
    attribution::classify_branch_diff(&repo, merge_base, &head_attribution).unwrap()
}

fn run_pipeline_since(
    repo_root: &Path,
    session_dir: &Path,
    since_rev: &str,
) -> attribution::ClassificationReport {
    let repo = Repository::discover(repo_root).unwrap();
    let session_files = discovery::session::find_session_files(session_dir).unwrap();
    let patches = session::parse_session_files(&session_files, repo_root).unwrap();
    let hunks = diff::extract_authored_hunks(&patches);
    let head_attribution = attribution::attribute_head(&repo, &hunks).unwrap();
    let baseline = discovery::repo::resolve_revision(&repo, since_rev).unwrap();
    attribution::classify_branch_diff(&repo, baseline, &head_attribution).unwrap()
}

fn file_report<'a>(
    report: &'a attribution::ClassificationReport,
    file: &str,
) -> &'a attribution::ClassifiedFile {
    report
        .files
        .iter()
        .find(|entry| entry.file == Path::new(file))
        .unwrap()
}

#[test]
fn write_patch_new_file_is_classified_as_claude() {
    let repo_tmp = TempDir::new().unwrap();
    let repo = init_repo_with_files(repo_tmp.path(), &[("README.md", "# test\n")]);
    create_feature_branch(&repo);

    write_files(repo_tmp.path(), &[("src/generated.rs", "alpha\nbeta\n")]);
    commit_paths(&repo, &["src/generated.rs"], "feature work");

    let session_tmp = TempDir::new().unwrap();
    let target_file = repo_tmp.path().join("src/generated.rs");
    write_session_file(
        &session_tmp.path().join("session.jsonl"),
        &[
            assistant_tool_use(
                "2026-03-17T12:00:00Z",
                repo_tmp.path(),
                write_tool_use("toolu_write", &target_file, "alpha\nbeta\n"),
            ),
            user_tool_result("toolu_write"),
        ],
    );

    let report = run_pipeline(repo_tmp.path(), session_tmp.path());
    let file = file_report(&report, "src/generated.rs");

    assert_eq!(file.claude_lines, 2);
    assert_eq!(file.human_lines, 0);
    assert_eq!(file.total_changed_lines, 2);
}

#[test]
fn human_edit_after_claude_edit_counts_only_surviving_lines() {
    let repo_tmp = TempDir::new().unwrap();
    let repo = init_repo_with_files(
        repo_tmp.path(),
        &[
            ("src/lib.rs", "start\nold\nend\n"),
            ("README.md", "# test\n"),
        ],
    );
    create_feature_branch(&repo);

    write_files(
        repo_tmp.path(),
        &[("src/lib.rs", "start\nclaude\nhuman\nend\n")],
    );
    commit_paths(&repo, &["src/lib.rs"], "feature work");

    let session_tmp = TempDir::new().unwrap();
    let target_file = repo_tmp.path().join("src/lib.rs");
    write_session_file(
        &session_tmp.path().join("session.jsonl"),
        &[
            assistant_tool_use(
                "2026-03-17T12:00:00Z",
                repo_tmp.path(),
                edit_tool_use(
                    "toolu_edit",
                    &target_file,
                    "start\nold\nend\n",
                    "start\nclaude\nend\n",
                ),
            ),
            user_tool_result("toolu_edit"),
        ],
    );

    let report = run_pipeline(repo_tmp.path(), session_tmp.path());
    let file = file_report(&report, "src/lib.rs");

    assert_eq!(file.claude_lines, 1);
    assert_eq!(file.human_lines, 1);
    assert_eq!(file.total_changed_lines, 2);
}

#[test]
fn direct_commits_on_main_can_be_classified_with_since() {
    let repo_tmp = TempDir::new().unwrap();
    let repo = init_repo_with_files(
        repo_tmp.path(),
        &[
            ("src/lib.rs", "start\nold\nend\n"),
            ("README.md", "# test\n"),
        ],
    );

    write_files(
        repo_tmp.path(),
        &[("src/lib.rs", "start\nclaude\nhuman\nend\n")],
    );
    commit_paths(&repo, &["src/lib.rs"], "main work");

    let session_tmp = TempDir::new().unwrap();
    let target_file = repo_tmp.path().join("src/lib.rs");
    write_session_file(
        &session_tmp.path().join("session.jsonl"),
        &[
            assistant_tool_use(
                "2026-03-17T12:00:00Z",
                repo_tmp.path(),
                edit_tool_use(
                    "toolu_edit",
                    &target_file,
                    "start\nold\nend\n",
                    "start\nclaude\nend\n",
                ),
            ),
            user_tool_result("toolu_edit"),
        ],
    );

    let report = run_pipeline_since(repo_tmp.path(), session_tmp.path(), "HEAD~1");
    let file = file_report(&report, "src/lib.rs");

    assert_eq!(file.claude_lines, 1);
    assert_eq!(file.human_lines, 1);
    assert_eq!(file.total_changed_lines, 2);
}

#[test]
fn multiple_claude_patches_with_human_edits_are_classified_correctly() {
    let repo_tmp = TempDir::new().unwrap();
    let repo = init_repo_with_files(
        repo_tmp.path(),
        &[
            ("src/lib.rs", "top\nbase\nbottom\n"),
            ("README.md", "# test\n"),
        ],
    );
    create_feature_branch(&repo);

    write_files(
        repo_tmp.path(),
        &[("src/lib.rs", "top\nclaude-1\nhuman\nclaude-2\nbottom\n")],
    );
    commit_paths(&repo, &["src/lib.rs"], "feature work");

    let session_tmp = TempDir::new().unwrap();
    let target_file = repo_tmp.path().join("src/lib.rs");
    write_session_file(
        &session_tmp.path().join("session.jsonl"),
        &[
            assistant_tool_use(
                "2026-03-17T12:00:00Z",
                repo_tmp.path(),
                edit_tool_use(
                    "toolu_edit_1",
                    &target_file,
                    "top\nbase\nbottom\n",
                    "top\nclaude-1\nbottom\n",
                ),
            ),
            user_tool_result("toolu_edit_1"),
            assistant_tool_use(
                "2026-03-17T12:01:00Z",
                repo_tmp.path(),
                edit_tool_use(
                    "toolu_edit_2",
                    &target_file,
                    "top\nclaude-1\nbottom\n",
                    "top\nclaude-1\nclaude-2\nbottom\n",
                ),
            ),
            user_tool_result("toolu_edit_2"),
        ],
    );

    let report = run_pipeline(repo_tmp.path(), session_tmp.path());
    let file = file_report(&report, "src/lib.rs");

    assert_eq!(file.claude_lines, 2);
    assert_eq!(file.human_lines, 1);
    assert_eq!(file.total_changed_lines, 3);
}

#[test]
fn cli_prints_summary_for_mixed_authorship() {
    let repo_tmp = TempDir::new().unwrap();
    let repo = init_repo_with_files(
        repo_tmp.path(),
        &[
            ("src/lib.rs", "start\nold\nend\n"),
            ("README.md", "# test\n"),
        ],
    );
    create_feature_branch(&repo);

    write_files(
        repo_tmp.path(),
        &[("src/lib.rs", "start\nclaude\nhuman\nend\n")],
    );
    commit_paths(&repo, &["src/lib.rs"], "feature work");

    let session_tmp = TempDir::new().unwrap();
    let target_file = repo_tmp.path().join("src/lib.rs");
    write_session_file(
        &session_tmp.path().join("session.jsonl"),
        &[
            assistant_tool_use(
                "2026-03-17T12:00:00Z",
                repo_tmp.path(),
                edit_tool_use(
                    "toolu_edit",
                    &target_file,
                    "start\nold\nend\n",
                    "start\nclaude\nend\n",
                ),
            ),
            user_tool_result("toolu_edit"),
        ],
    );

    AssertCommand::cargo_bin("cc-ratio")
        .unwrap()
        .current_dir(repo_tmp.path())
        .arg("--session-dir")
        .arg(session_tmp.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("2 lines in diff"))
        .stdout(predicate::str::contains("Human"))
        .stdout(predicate::str::contains("Claude"))
        .stdout(predicate::str::contains("1 lines"));
}
