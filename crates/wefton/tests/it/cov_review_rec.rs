#![cfg(target_os = "linux")]

use crate::harness::review_loop::*;
use std::path::Path;
use std::time::Duration;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::StorePort;
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

#[path = "support/git_repo.rs"]
mod git_repo;

const PROJECT: &str = "project_00000000000000000000000000000031";
const TASK: &str = "task_00000000000000000000000000000032";
const AUTHOR: &str = "agent_00000000000000000000000000000033";
const REVIEWER: &str = "agent_00000000000000000000000000000034";
const LEADER: &str = "agent_00000000000000000000000000000035";
const SOURCE: &str = "work.txt";

fn text(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}

fn bind(path: &Path) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: path.into(),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 0,
    })
}

#[test]
fn cov_review_rec_record_fail_moves_task_and_audits() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    std::fs::write(dir.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let worktree = dir.join("worker");
    std::fs::create_dir(&worktree).unwrap();
    std::fs::write(worktree.join(SOURCE), "initial").unwrap();
    git_repo::init_git_repo_with_commit(&worktree);
    // No background runner: a CLI child that queues work must not start a
    // detached runner that outlives the test's temp dir.
    // The vendor question is answered yes: this test is about
    // recording, not the wait.
    put(
        &bind(dir),
        "projects",
        PROJECT,
        [(
            "policy",
            JsonValue::Object(
                [
                    (
                        "limits".into(),
                        JsonValue::Object(
                            [(
                                "runner".into(),
                                JsonValue::Object(
                                    [("auto_start".into(), JsonValue::Bool(false))].into(),
                                ),
                            )]
                            .into(),
                        ),
                    ),
                    (
                        "review".into(),
                        JsonValue::Object([("diversity".into(), text("off"))].into()),
                    ),
                ]
                .into(),
            ),
        )],
    );
    let catalog = ["gpt-5.6-terra", "gpt-5.6-sol"].map(|model| {
        JsonValue::Object(
            [
                ("model".into(), text(model)),
                ("cli".into(), text("openai.codex")),
                ("cliId".into(), text(model)),
                (
                    "efforts".into(),
                    JsonValue::Array([text("low"), text("high")].into()),
                ),
            ]
            .into(),
        )
    });
    put(
        &bind(dir),
        "model-policy",
        "policy",
        [("catalog", JsonValue::Array(catalog.into()))],
    );
    let store = bind(&dir.join("projects").join(PROJECT));
    for (id, role, model) in [
        (AUTHOR, "worker", "gpt-5.6-terra"),
        (REVIEWER, "reviewer", "gpt-5.6-sol"),
        (LEADER, "leader", "gpt-5.6-terra"),
    ] {
        put(
            &store,
            "agents",
            id,
            [
                ("projectId", text(PROJECT)),
                ("role", text(role)),
                ("name", text(role)),
                ("status", text("IDLE")),
                ("runtimePluginId", text("openai.codex")),
                (
                    "vendor",
                    text(if role == "reviewer" {
                        "another"
                    } else {
                        "openai"
                    }),
                ),
                ("modelId", text(model)),
                ("effort", text("high")),
                ("createdAt", text("2025-01-01T00:00:00.000Z")),
                (
                    "modelSelection",
                    JsonValue::Object(
                        [
                            ("model".into(), text("explicit")),
                            ("effort".into(), text("explicit")),
                        ]
                        .into(),
                    ),
                ),
                ("worktree", text(worktree.to_str().unwrap())),
            ],
        );
    }
    put(
        &store,
        "tasks",
        TASK,
        [
            ("projectId", text(PROJECT)),
            ("assignee", text(AUTHOR)),
            ("state", text("REPORTED")),
            ("description", text("repair the file")),
            ("summary", text("original report")),
            ("mod", wefton_mods::core::builtin_selection().to_json()),
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
        ],
    );

    let assign = successful(
        dir,
        &[
            "review",
            "assign",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--reviewer",
            REVIEWER,
            "--json",
        ],
    );
    let assigned: serde_json::Value = serde_json::from_slice(&assign.stdout).unwrap();
    let request_id = assigned["review_request"]["message_id"]
        .as_str()
        .expect("assign returns the review request")
        .to_owned();

    let signer = format!("agent:{REVIEWER}");
    let recorded = successful(
        dir,
        &[
            "review",
            "record",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            signer.as_str(),
            "--reviewer",
            REVIEWER,
            "--verdict",
            "FAIL",
            "--request",
            request_id.as_str(),
        ],
    );
    let outcome: serde_json::Value = serde_json::from_slice(&recorded.stdout).unwrap();
    assert_eq!(outcome["state"], "IN_PROGRESS");
    assert_eq!(outcome["reworkRound"], 1);
    assert_eq!(outcome["reviews"][0]["verdict"], "FAIL");

    let task = store.get("tasks", TASK).unwrap().unwrap();
    assert_eq!(task.fields["state"], text("IN_PROGRESS"));
    assert_eq!(
        task.fields["lastReworkFindings"],
        text(outcome["reviews"][0]["summary"].as_str().unwrap_or(""))
    );

    let verdicts = store.list("review_records", &|_| true).unwrap();
    assert_eq!(verdicts.len(), 1);
    assert_eq!(verdicts[0].fields["verdict"], text("FAIL"));

    let audit = std::fs::read_to_string(dir.join("audit.log")).unwrap();
    assert!(
        audit.lines().any(|line| {
            let event: serde_json::Value = serde_json::from_str(line).unwrap();
            event["action"] == "task.review" && event["actor"] == signer
        }),
        "audit log records the task.review event"
    );
}
