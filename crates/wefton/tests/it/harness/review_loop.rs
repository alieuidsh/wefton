use std::path::Path;
use std::process::Output;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

pub const PROJECT: &str = "project_0000000000000000000000000000aa01";
pub const AUTHOR: &str = "agent_0000000000000000000000000000aa02";
pub const REVIEWER: &str = "agent_0000000000000000000000000000aa03";
pub const FRESH: &str = "agent_0000000000000000000000000000aa04";
pub const LEADER: &str = "agent_0000000000000000000000000000aa05";
pub const TASK: &str = "task_0000000000000000000000000000aa06";
pub const TASK_NOPAIR: &str = "task_0000000000000000000000000000aa07";
pub const TASK_LIMIT: &str = "task_0000000000000000000000000000aa08";
pub const SOURCE: &str = "work.txt";
pub struct TempRoot(pub tempfile::TempDir);
impl TempRoot {
    pub fn path(&self) -> &std::path::Path {
        self.0.path()
    }
}
impl Drop for TempRoot {
    fn drop(&mut self) {
        remove_tree(self.0.path());
    }
}
pub fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}
pub fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}
pub fn bind(path: &Path) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: path.into(),
        lock_timeout: std::time::Duration::from_secs(10),
        max_cache_bytes: 0,
    })
}
pub fn put(
    store: &FileStore,
    collection: &str,
    id: &str,
    fields: impl IntoIterator<Item = (&'static str, JsonValue)>,
) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: fields
                    .into_iter()
                    .map(|(key, value)| (key.into(), value))
                    .collect(),
            },
        )
        .unwrap();
}
pub fn run(root: &Path, args: &[&str]) -> Output {
    crate::harness::ext::wefton_command()
        .args(args)
        .arg("--data-dir")
        .arg(root)
        .output()
        .unwrap()
}
pub fn successful(root: &Path, args: &[&str]) -> Output {
    let output = run(root, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}
pub fn json(output: Output) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap()
}
pub fn remove_tree(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut stack = vec![path.to_path_buf()];
        while let Some(cur) = stack.pop() {
            let Ok(meta) = std::fs::symlink_metadata(&cur) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                let _ = std::fs::set_permissions(&cur, std::fs::Permissions::from_mode(0o755));
                if let Ok(rd) = std::fs::read_dir(&cur) {
                    for e in rd.flatten() {
                        stack.push(e.path());
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(path);
}
pub fn seed_runner_evidence(store: &FileStore, task: &str, revision: u64, exit: i32) {
    let row = serde_json::json!({
        "checks": [{
            "name": "n01-sh-check",
            "argv": ["sh", "-n", SOURCE],
            "exitCode": exit,
            "logSha256": revision.to_string().repeat(64),
            "sourceHash": (revision + 2).to_string().repeat(64),
            "stdoutTail": "runner log should not enter the prompt"
        }],
        "runnerEvidence": {
            "reportRevision": revision,
            "outcome": if exit == 0 { "passed" } else { "failed" }
        },
        "reportedChecks": [{"name": "forged-check", "exitCode": 0}]
    });
    let JsonValue::Object(fields) =
        wefton_storage::st_state_files::parse_json_text(&row.to_string()).unwrap()
    else {
        panic!("runner evidence fixture must be an object")
    };
    store
        .update("tasks", task, None, &mut |record| {
            record.fields.extend(fields.clone());
            Ok(Some(record.clone()))
        })
        .unwrap();
}
pub fn assign(dir: &Path, task: &str, reviewer: &str) -> serde_json::Value {
    json(successful(
        dir,
        &[
            "review",
            "assign",
            task,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--reviewer",
            reviewer,
            "--json",
        ],
    ))
}
pub fn record(dir: &Path, task: &str, reviewer: &str, verdict: &str, request: &str) -> Output {
    let signer = format!("agent:{reviewer}");
    run(
        dir,
        &[
            "review",
            "record",
            task,
            "--project",
            PROJECT,
            "--actor",
            signer.as_str(),
            "--reviewer",
            reviewer,
            "--verdict",
            verdict,
            "--request",
            request,
        ],
    )
}
pub fn record_ok(
    dir: &Path,
    task: &str,
    reviewer: &str,
    verdict: &str,
    request: &str,
) -> serde_json::Value {
    let output = record(dir, task, reviewer, verdict, request);
    assert!(
        output.status.success(),
        "{verdict} {request}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    json(output)
}
pub fn report(dir: &Path, task: &str, revision: u64, summary: &str) -> serde_json::Value {
    // Report as the current assignee (a failover may have swapped the worker at
    // rework round 3); unchanged for tasks still assigned to AUTHOR.
    let row = project_store(dir).get("tasks", task).ok().flatten();
    let assignee = row
        .as_ref()
        .and_then(|row| match row.fields.get("assignee") {
            Some(JsonValue::String(value)) => Some(value.clone()),
            _ => None,
        })
        .unwrap_or_else(|| AUTHOR.to_string());
    let author = format!("agent:{assignee}");
    // A swap moves the owner epoch with the seat: carry the current one, as
    // a worker reads it from its assignment. Epoch 0 carries as before.
    let epoch = row
        .as_ref()
        .and_then(|row| match row.fields.get("ownerEpoch") {
            Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(value.to_string()),
            _ => None,
        })
        .unwrap_or_else(|| "0".to_string());
    // A repair is a new commit: the one just failed is not taken again.
    super::git_repo::init_git_repo_with_commit(&dir.join("worker"));
    let summary = super::git_repo::worker_report(&dir.join("worker"), task, summary);
    let repaired = json(successful(
        dir,
        &[
            "task",
            "report",
            task,
            "--actor",
            author.as_str(),
            "--summary",
            &summary,
            "--owner-epoch",
            &epoch,
        ],
    ));
    assert_eq!(repaired["reportRevision"], revision);
    seed_runner_evidence(&project_store(dir), task, revision, 2);
    repaired
}
pub fn project_store(dir: &Path) -> FileStore {
    bind(&dir.join("projects").join(PROJECT))
}
pub fn loop_record(dir: &Path, task: &str) -> wefton_state_ports::store::StoredRecord {
    project_store(dir)
        .get("review_fix_loops", task)
        .unwrap()
        .unwrap_or_else(|| panic!("loop record must exist after FAIL for {task}"))
}
pub fn loop_u32(record: &wefton_state_ports::store::StoredRecord, key: &str) -> u64 {
    match record.fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
        other => panic!("loop field {key} must be a number, got {other:?}"),
    }
}
pub fn loop_str(record: &wefton_state_ports::store::StoredRecord, key: &str) -> String {
    match record.fields.get(key) {
        Some(JsonValue::String(value)) => value.clone(),
        other => panic!("loop field {key} must be a string, got {other:?}"),
    }
}
pub fn messages_with_kind(dir: &Path, kind: &str) -> Vec<wefton_state_ports::store::StoredRecord> {
    project_store(dir)
        .list("messages", &|_| true)
        .unwrap()
        .into_iter()
        .filter(|message| {
            message.fields.get("body").and_then(|body| match body {
                JsonValue::Object(body) => body.get("kind"),
                _ => None,
            }) == Some(&text(kind))
        })
        .collect()
}
pub fn drive_fail_round(dir: &Path, task: &str, reviewer: &str, revision: u64) -> String {
    report(dir, task, revision, &format!("report revision {revision}"));
    let assigned = assign(dir, task, reviewer);
    let request = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let failed = record_ok(dir, task, reviewer, "FAIL", &request);
    assert_eq!(failed["reworkRound"], revision);
    request
}

pub struct Root(pub tempfile::TempDir);
impl Root {
    pub fn path(&self) -> &std::path::Path {
        self.0.path()
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        remove_tree(self.0.path());
    }
}
