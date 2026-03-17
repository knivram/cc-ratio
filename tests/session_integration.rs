use std::fs;

use assert_cmd::Command as AssertCommand;
use git2::{Repository, Signature};
use predicates::prelude::*;
use serde_json::json;
use tempfile::TempDir;

fn init_repo_with_commit(dir: &std::path::Path) -> Repository {
    let repo = Repository::init(dir).unwrap();
    let sig = Signature::now("Test", "test@test.com").unwrap();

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

fn write_session_file(path: &std::path::Path, records: &[serde_json::Value]) {
    let body = records
        .iter()
        .map(serde_json::to_string)
        .collect::<std::result::Result<Vec<_>, _>>()
        .unwrap()
        .join("\n");
    fs::write(path, body).unwrap();
}

#[test]
fn test_cli_prints_parsed_patch_summary() {
    let repo_tmp = TempDir::new().unwrap();
    let _repo = init_repo_with_commit(repo_tmp.path());
    let repo_root = repo_tmp.path().canonicalize().unwrap();
    fs::create_dir_all(repo_root.join("src")).unwrap();

    let session_tmp = TempDir::new().unwrap();
    let session_file = session_tmp.path().join("session.jsonl");
    let target_file = repo_root.join("src").join("lib.rs");

    write_session_file(
        &session_file,
        &[
            json!({
                "type": "assistant",
                "timestamp": "2026-03-14T12:00:00Z",
                "cwd": repo_root,
                "message": {
                    "content": [{
                        "type": "tool_use",
                        "id": "toolu_edit",
                        "name": "Edit",
                        "input": {
                            "file_path": target_file,
                            "old_string": "before",
                            "new_string": "after"
                        }
                    }]
                }
            }),
            json!({
                "type": "user",
                "message": {
                    "content": [{
                        "type": "tool_result",
                        "tool_use_id": "toolu_edit",
                        "content": "updated successfully"
                    }]
                }
            }),
        ],
    );

    AssertCommand::cargo_bin("cc-ratio")
        .unwrap()
        .current_dir(repo_tmp.path())
        .arg("--session-dir")
        .arg(session_tmp.path())
        .assert()
        .success()
        .stdout(predicate::str::contains("Claude patches: 1"))
        .stdout(predicate::str::contains("EDIT"))
        .stdout(predicate::str::contains("src/lib.rs"));
}
