use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudePatch {
    pub file: PathBuf,
    pub kind: PatchKind,
    pub timestamp: String,
    pub tool_use_id: String,
    pub session_file: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchKind {
    Edit {
        old_string: String,
        new_string: String,
        replace_all: bool,
    },
    Write {
        content: String,
    },
}

#[derive(Debug)]
struct PendingPatch {
    file_path: String,
    kind: PatchKind,
    timestamp: String,
    tool_use_id: String,
    session_file: PathBuf,
    cwd: Option<PathBuf>,
    assistant_line_no: usize,
    tool_use_index: usize,
}

#[derive(Clone, Copy)]
struct RecordContext<'a> {
    session_file: &'a Path,
    line_no: usize,
}

#[derive(Debug)]
struct OrderedPatch {
    patch: ClaudePatch,
    assistant_line_no: usize,
    tool_use_index: usize,
}

pub fn parse_session_files(
    session_files: &[PathBuf],
    repo_root: &Path,
) -> Result<Vec<ClaudePatch>> {
    let normalized_repo_root = normalize_for_prefix(repo_root);
    let mut patches = Vec::new();

    for session_file in session_files {
        let mut pending = HashMap::new();
        let file = File::open(session_file)
            .with_context(|| format!("failed to open session file: {}", session_file.display()))?;
        let reader = BufReader::new(file);

        for (idx, line) in reader.lines().enumerate() {
            let ctx = RecordContext {
                session_file,
                line_no: idx + 1,
            };
            let line = line.with_context(|| line_error(ctx, "failed to read line"))?;
            let record: Value = serde_json::from_str(&line)
                .with_context(|| line_error(ctx, "failed to parse JSON"))?;

            match record.get("type").and_then(Value::as_str) {
                Some("assistant") => parse_assistant_record(ctx, &record, &mut pending)?,
                Some("user") => {
                    parse_user_record(
                        ctx,
                        &record,
                        &mut pending,
                        &normalized_repo_root,
                        &mut patches,
                    )?;
                }
                _ => {}
            }
        }
    }

    patches.sort_by(|left, right| {
        left.patch
            .timestamp
            .cmp(&right.patch.timestamp)
            .then_with(|| left.patch.session_file.cmp(&right.patch.session_file))
            .then_with(|| left.assistant_line_no.cmp(&right.assistant_line_no))
            .then_with(|| left.tool_use_index.cmp(&right.tool_use_index))
    });

    Ok(patches.into_iter().map(|ordered| ordered.patch).collect())
}

fn parse_assistant_record(
    ctx: RecordContext<'_>,
    record: &Value,
    pending: &mut HashMap<String, PendingPatch>,
) -> Result<()> {
    let Some(content) = message_content(record) else {
        return Ok(());
    };

    for (tool_use_index, block) in content.iter().enumerate() {
        if block.get("type").and_then(Value::as_str) != Some("tool_use") {
            continue;
        }

        let Some(tool_name) = block.get("name").and_then(Value::as_str) else {
            continue;
        };
        if !matches!(tool_name, "Edit" | "Write") {
            continue;
        }

        let tool_use_id = required_string(block, "id", ctx, "tool_use")?;
        let timestamp = required_string(record, "timestamp", ctx, "assistant record")?;
        let input = block
            .get("input")
            .and_then(Value::as_object)
            .ok_or_else(|| {
                anyhow!(line_error(
                    ctx,
                    &format!("missing object field 'input' for {tool_name} tool use"),
                ))
            })?;

        let kind = match tool_name {
            "Edit" => PatchKind::Edit {
                old_string: required_string_in_object(input, "old_string", ctx, "Edit tool use")?,
                new_string: required_string_in_object(input, "new_string", ctx, "Edit tool use")?,
                replace_all: optional_bool_in_object(
                    input,
                    "replace_all",
                    false,
                    ctx,
                    "Edit tool use",
                )?,
            },
            "Write" => PatchKind::Write {
                content: required_string_in_object(input, "content", ctx, "Write tool use")?,
            },
            _ => unreachable!(),
        };

        let file_path = required_string_in_object(input, "file_path", ctx, tool_name)?;
        let cwd = record.get("cwd").and_then(Value::as_str).map(PathBuf::from);

        pending.insert(
            tool_use_id.clone(),
            PendingPatch {
                file_path,
                kind,
                timestamp,
                tool_use_id,
                session_file: ctx.session_file.to_path_buf(),
                cwd,
                assistant_line_no: ctx.line_no,
                tool_use_index,
            },
        );
    }

    Ok(())
}

fn parse_user_record(
    ctx: RecordContext<'_>,
    record: &Value,
    pending: &mut HashMap<String, PendingPatch>,
    repo_root: &Path,
    patches: &mut Vec<OrderedPatch>,
) -> Result<()> {
    let Some(content) = message_content(record) else {
        return Ok(());
    };

    for block in content {
        if block.get("type").and_then(Value::as_str) != Some("tool_result") {
            continue;
        }

        let Some(tool_use_id) = block.get("tool_use_id").and_then(Value::as_str) else {
            continue;
        };
        let Some(pending_patch) = pending.remove(tool_use_id) else {
            continue;
        };

        let is_error = optional_bool(block, "is_error", false, ctx, "tool_result")?;
        if is_error {
            continue;
        }

        if let Some(patch) = build_patch(pending_patch, repo_root, ctx)? {
            patches.push(patch);
        }
    }

    Ok(())
}

fn build_patch(
    pending: PendingPatch,
    repo_root: &Path,
    ctx: RecordContext<'_>,
) -> Result<Option<OrderedPatch>> {
    let file_path = PathBuf::from(&pending.file_path);
    let absolute_path = if file_path.is_absolute() {
        normalize_for_prefix(&file_path)
    } else {
        let cwd = pending.cwd.as_ref().ok_or_else(|| {
            anyhow!(line_error(
                ctx,
                "missing 'cwd' needed to resolve relative file_path",
            ))
        })?;
        normalize_for_prefix(&cwd.join(file_path))
    };

    let Ok(relative_path) = absolute_path.strip_prefix(repo_root) else {
        return Ok(None);
    };

    Ok(Some(OrderedPatch {
        patch: ClaudePatch {
            file: relative_path.to_path_buf(),
            kind: pending.kind,
            timestamp: pending.timestamp,
            tool_use_id: pending.tool_use_id,
            session_file: pending.session_file,
        },
        assistant_line_no: pending.assistant_line_no,
        tool_use_index: pending.tool_use_index,
    }))
}

fn message_content(record: &Value) -> Option<&[Value]> {
    record
        .get("message")?
        .get("content")?
        .as_array()
        .map(Vec::as_slice)
}

fn required_string(
    value: &Value,
    field: &str,
    ctx: RecordContext<'_>,
    subject: &str,
) -> Result<String> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            anyhow!(line_error(
                ctx,
                &format!("missing string field '{field}' for {subject}"),
            ))
        })
}

fn required_string_in_object(
    value: &serde_json::Map<String, Value>,
    field: &str,
    ctx: RecordContext<'_>,
    subject: &str,
) -> Result<String> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .ok_or_else(|| {
            anyhow!(line_error(
                ctx,
                &format!("missing string field '{field}' for {subject}"),
            ))
        })
}

fn optional_bool(
    value: &Value,
    field: &str,
    default: bool,
    ctx: RecordContext<'_>,
    subject: &str,
) -> Result<bool> {
    match value.get(field) {
        Some(raw) => raw.as_bool().ok_or_else(|| {
            anyhow!(line_error(
                ctx,
                &format!("expected boolean field '{field}' for {subject}"),
            ))
        }),
        None => Ok(default),
    }
}

fn optional_bool_in_object(
    value: &serde_json::Map<String, Value>,
    field: &str,
    default: bool,
    ctx: RecordContext<'_>,
    subject: &str,
) -> Result<bool> {
    match value.get(field) {
        Some(raw) => raw.as_bool().ok_or_else(|| {
            anyhow!(line_error(
                ctx,
                &format!("expected boolean field '{field}' for {subject}"),
            ))
        }),
        None => Ok(default),
    }
}

fn line_error(ctx: RecordContext<'_>, message: &str) -> String {
    format!(
        "{message} in {} at line {}",
        ctx.session_file.display(),
        ctx.line_no
    )
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();

    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(Path::new("/")),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() && !path.is_absolute() {
                    normalized.push("..");
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }

    normalized
}

fn normalize_for_prefix(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return normalize_path(&canonical);
    }

    if let Some(parent) = path.parent()
        && let Ok(canonical_parent) = std::fs::canonicalize(parent)
        && let Some(file_name) = path.file_name()
    {
        return normalize_path(&canonical_parent.join(file_name));
    }

    normalize_path(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use tempfile::TempDir;

    fn write_session_file(path: &Path, records: &[Value]) {
        let body = records
            .iter()
            .map(serde_json::to_string)
            .collect::<std::result::Result<Vec<_>, _>>()
            .unwrap()
            .join("\n");
        fs::write(path, body).unwrap();
    }

    fn assistant_tool_use(timestamp: &str, cwd: &Path, tool_use: Value) -> Value {
        json!({
            "type": "assistant",
            "timestamp": timestamp,
            "cwd": cwd,
            "message": {
                "content": [tool_use]
            }
        })
    }

    fn user_tool_result(tool_use_id: &str, is_error: Option<bool>) -> Value {
        let mut block = json!({
            "type": "tool_result",
            "tool_use_id": tool_use_id,
            "content": "ok"
        });
        if let Some(is_error) = is_error {
            block["is_error"] = json!(is_error);
        }

        json!({
            "type": "user",
            "message": {
                "content": [block]
            }
        })
    }

    fn assistant_tool_uses(timestamp: &str, cwd: &Path, tool_uses: Vec<Value>) -> Value {
        json!({
            "type": "assistant",
            "timestamp": timestamp,
            "cwd": cwd,
            "message": {
                "content": tool_uses
            }
        })
    }

    fn edit_tool_use(id: &str, file_path: &Path) -> Value {
        json!({
            "type": "tool_use",
            "id": id,
            "name": "Edit",
            "input": {
                "file_path": file_path,
                "old_string": "before",
                "new_string": "after",
                "replace_all": false
            }
        })
    }

    fn write_tool_use(id: &str, file_path: &Path) -> Value {
        json!({
            "type": "tool_use",
            "id": id,
            "name": "Write",
            "input": {
                "file_path": file_path,
                "content": "hello\nworld"
            }
        })
    }

    #[test]
    fn parses_successful_edit_patch() {
        let tmp = TempDir::new().unwrap();
        let repo_root = tmp.path().join("repo");
        fs::create_dir_all(repo_root.join("src")).unwrap();
        let session_file = tmp.path().join("session.jsonl");
        let file_path = repo_root.join("src").join("lib.rs");

        write_session_file(
            &session_file,
            &[
                assistant_tool_use(
                    "2026-03-14T12:00:00Z",
                    &repo_root,
                    edit_tool_use("toolu_edit", &file_path),
                ),
                user_tool_result("toolu_edit", None),
            ],
        );

        let patches = parse_session_files(std::slice::from_ref(&session_file), &repo_root).unwrap();

        assert_eq!(
            patches,
            vec![ClaudePatch {
                file: PathBuf::from("src/lib.rs"),
                kind: PatchKind::Edit {
                    old_string: "before".into(),
                    new_string: "after".into(),
                    replace_all: false,
                },
                timestamp: "2026-03-14T12:00:00Z".into(),
                tool_use_id: "toolu_edit".into(),
                session_file,
            }]
        );
    }

    #[test]
    fn parses_successful_write_patch() {
        let tmp = TempDir::new().unwrap();
        let repo_root = tmp.path().join("repo");
        fs::create_dir_all(repo_root.join("tests")).unwrap();
        let session_file = tmp.path().join("session.jsonl");
        let file_path = repo_root.join("tests").join("sample.jsonl");

        write_session_file(
            &session_file,
            &[
                assistant_tool_use(
                    "2026-03-14T12:00:00Z",
                    &repo_root,
                    write_tool_use("toolu_write", &file_path),
                ),
                user_tool_result("toolu_write", Some(false)),
            ],
        );

        let patches = parse_session_files(std::slice::from_ref(&session_file), &repo_root).unwrap();

        assert_eq!(
            patches,
            vec![ClaudePatch {
                file: PathBuf::from("tests/sample.jsonl"),
                kind: PatchKind::Write {
                    content: "hello\nworld".into(),
                },
                timestamp: "2026-03-14T12:00:00Z".into(),
                tool_use_id: "toolu_write".into(),
                session_file,
            }]
        );
    }

    #[test]
    fn drops_rejected_tool_use() {
        let tmp = TempDir::new().unwrap();
        let repo_root = tmp.path().join("repo");
        fs::create_dir_all(repo_root.join("src")).unwrap();
        let session_file = tmp.path().join("session.jsonl");
        let file_path = repo_root.join("src").join("lib.rs");

        write_session_file(
            &session_file,
            &[
                assistant_tool_use(
                    "2026-03-14T12:00:00Z",
                    &repo_root,
                    edit_tool_use("toolu_edit", &file_path),
                ),
                user_tool_result("toolu_edit", Some(true)),
            ],
        );

        let patches = parse_session_files(&[session_file], &repo_root).unwrap();
        assert!(patches.is_empty());
    }

    #[test]
    fn drops_unconfirmed_tool_use() {
        let tmp = TempDir::new().unwrap();
        let repo_root = tmp.path().join("repo");
        fs::create_dir_all(repo_root.join("src")).unwrap();
        let session_file = tmp.path().join("session.jsonl");
        let file_path = repo_root.join("src").join("lib.rs");

        write_session_file(
            &session_file,
            &[assistant_tool_use(
                "2026-03-14T12:00:00Z",
                &repo_root,
                edit_tool_use("toolu_edit", &file_path),
            )],
        );

        let patches = parse_session_files(&[session_file], &repo_root).unwrap();
        assert!(patches.is_empty());
    }

    #[test]
    fn drops_patch_outside_repo_root() {
        let tmp = TempDir::new().unwrap();
        let repo_root = tmp.path().join("repo");
        let other_root = tmp.path().join("other");
        fs::create_dir_all(repo_root.join("src")).unwrap();
        fs::create_dir_all(&other_root).unwrap();
        let session_file = tmp.path().join("session.jsonl");
        let file_path = other_root.join("lib.rs");

        write_session_file(
            &session_file,
            &[
                assistant_tool_use(
                    "2026-03-14T12:00:00Z",
                    &repo_root,
                    write_tool_use("toolu_write", &file_path),
                ),
                user_tool_result("toolu_write", None),
            ],
        );

        let patches = parse_session_files(&[session_file], &repo_root).unwrap();
        assert!(patches.is_empty());
    }

    #[test]
    fn resolves_relative_path_from_cwd() {
        let tmp = TempDir::new().unwrap();
        let repo_root = tmp.path().join("repo");
        let src_dir = repo_root.join("src");
        fs::create_dir_all(&src_dir).unwrap();
        let session_file = tmp.path().join("session.jsonl");

        let relative_tool_use = json!({
            "type": "tool_use",
            "id": "toolu_edit",
            "name": "Edit",
            "input": {
                "file_path": "../Cargo.toml",
                "old_string": "before",
                "new_string": "after"
            }
        });

        write_session_file(
            &session_file,
            &[
                assistant_tool_use("2026-03-14T12:00:00Z", &src_dir, relative_tool_use),
                user_tool_result("toolu_edit", None),
            ],
        );

        let patches = parse_session_files(std::slice::from_ref(&session_file), &repo_root).unwrap();

        assert_eq!(patches.len(), 1);
        assert_eq!(patches[0].file, PathBuf::from("Cargo.toml"));
        assert_eq!(patches[0].session_file, session_file);
    }

    #[test]
    fn ignores_top_level_progress_records() {
        let tmp = TempDir::new().unwrap();
        let repo_root = tmp.path().join("repo");
        fs::create_dir_all(repo_root.join("src")).unwrap();
        let session_file = tmp.path().join("session.jsonl");
        let file_path = repo_root.join("src").join("lib.rs");

        write_session_file(
            &session_file,
            &[
                json!({
                    "type": "progress",
                    "data": {
                        "message": {
                            "type": "assistant",
                            "message": {
                                "content": [edit_tool_use("toolu_progress", &file_path)]
                            }
                        }
                    }
                }),
                user_tool_result("toolu_progress", None),
            ],
        );

        let patches = parse_session_files(&[session_file], &repo_root).unwrap();
        assert!(patches.is_empty());
    }

    #[test]
    fn preserves_deterministic_sort_order() {
        let tmp = TempDir::new().unwrap();
        let repo_root = tmp.path().join("repo");
        fs::create_dir_all(repo_root.join("src")).unwrap();
        let session_a = tmp.path().join("a.jsonl");
        let session_b = tmp.path().join("b.jsonl");
        let file_a = repo_root.join("src").join("a.rs");
        let file_b = repo_root.join("src").join("b.rs");

        write_session_file(
            &session_b,
            &[
                assistant_tool_use(
                    "2026-03-14T12:00:00Z",
                    &repo_root,
                    edit_tool_use("toolu_b", &file_b),
                ),
                user_tool_result("toolu_b", None),
            ],
        );
        write_session_file(
            &session_a,
            &[
                assistant_tool_use(
                    "2026-03-14T12:00:00Z",
                    &repo_root,
                    edit_tool_use("toolu_a", &file_a),
                ),
                user_tool_result("toolu_a", None),
            ],
        );

        let patches = parse_session_files(&[session_b, session_a], &repo_root).unwrap();

        assert_eq!(patches.len(), 2);
        assert_eq!(patches[0].file, PathBuf::from("src/a.rs"));
        assert_eq!(patches[1].file, PathBuf::from("src/b.rs"));
    }

    #[test]
    fn preserves_tool_use_order_when_timestamps_match() {
        let tmp = TempDir::new().unwrap();
        let repo_root = tmp.path().join("repo");
        fs::create_dir_all(repo_root.join("src")).unwrap();
        let session_file = tmp.path().join("session.jsonl");
        let first_file = repo_root.join("src").join("first.rs");
        let second_file = repo_root.join("src").join("second.rs");

        write_session_file(
            &session_file,
            &[
                assistant_tool_uses(
                    "2026-03-14T12:00:00Z",
                    &repo_root,
                    vec![
                        edit_tool_use("toolu_z", &first_file),
                        edit_tool_use("toolu_a", &second_file),
                    ],
                ),
                json!({
                    "type": "user",
                    "message": {
                        "content": [
                            {
                                "type": "tool_result",
                                "tool_use_id": "toolu_a",
                                "content": "ok"
                            },
                            {
                                "type": "tool_result",
                                "tool_use_id": "toolu_z",
                                "content": "ok"
                            }
                        ]
                    }
                }),
            ],
        );

        let patches = parse_session_files(std::slice::from_ref(&session_file), &repo_root).unwrap();

        assert_eq!(patches.len(), 2);
        assert_eq!(patches[0].tool_use_id, "toolu_z");
        assert_eq!(patches[0].file, PathBuf::from("src/first.rs"));
        assert_eq!(patches[1].tool_use_id, "toolu_a");
        assert_eq!(patches[1].file, PathBuf::from("src/second.rs"));
    }

    #[test]
    fn does_not_match_tool_results_across_session_files() {
        let tmp = TempDir::new().unwrap();
        let repo_root = tmp.path().join("repo");
        fs::create_dir_all(repo_root.join("src")).unwrap();
        let session_a = tmp.path().join("a.jsonl");
        let session_b = tmp.path().join("b.jsonl");
        let file_path = repo_root.join("src").join("lib.rs");

        write_session_file(
            &session_a,
            &[assistant_tool_use(
                "2026-03-14T12:00:00Z",
                &repo_root,
                edit_tool_use("toolu_shared", &file_path),
            )],
        );
        write_session_file(&session_b, &[user_tool_result("toolu_shared", None)]);

        let patches = parse_session_files(&[session_a, session_b], &repo_root).unwrap();

        assert!(patches.is_empty());
    }

    #[test]
    fn errors_on_malformed_json_with_line_number() {
        let tmp = TempDir::new().unwrap();
        let repo_root = tmp.path().join("repo");
        fs::create_dir_all(&repo_root).unwrap();
        let session_file = tmp.path().join("session.jsonl");
        fs::write(&session_file, "{}\n{not-json").unwrap();

        let error =
            parse_session_files(std::slice::from_ref(&session_file), &repo_root).unwrap_err();
        let message = error.to_string();

        assert!(message.contains(&session_file.display().to_string()));
        assert!(message.contains("line 2"));
    }

    #[test]
    fn errors_on_missing_required_tool_use_field() {
        let tmp = TempDir::new().unwrap();
        let repo_root = tmp.path().join("repo");
        fs::create_dir_all(&repo_root).unwrap();
        let session_file = tmp.path().join("session.jsonl");

        write_session_file(
            &session_file,
            &[json!({
                "type": "assistant",
                "timestamp": "2026-03-14T12:00:00Z",
                "cwd": repo_root,
                "message": {
                    "content": [{
                        "type": "tool_use",
                        "id": "toolu_edit",
                        "name": "Edit",
                        "input": {
                            "file_path": "/tmp/example.rs",
                            "old_string": "before"
                        }
                    }]
                }
            })],
        );

        let error =
            parse_session_files(std::slice::from_ref(&session_file), tmp.path()).unwrap_err();
        let message = error.to_string();

        assert!(message.contains(&session_file.display().to_string()));
        assert!(message.contains("line 1"));
        assert!(message.contains("new_string"));
    }
}
