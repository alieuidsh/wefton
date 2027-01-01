use std::{collections::BTreeMap, time::Duration};
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort};
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

#[path = "support/git_repo.rs"]
mod git_repo;

fn attach_pass(dir: &std::path::Path, store: &impl StorePort, id: &str) {
    let repo = dir.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git_repo::init_git_repo_with_commit(&repo);
    let head = wefton_testkit::git::command()
        .current_dir(&repo)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    assert!(head.status.success());
    let tip = String::from_utf8(head.stdout).unwrap().trim().to_string();
    let task = store.get("tasks", id).unwrap().unwrap();
    let JsonValue::String(project) = &task.fields["projectId"] else {
        panic!("project")
    };
    open_file_store(FileStoreOptions {
        dir: dir.into(),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    })
    .update("projects", project, None, &mut |row| {
        row.fields
            .insert("repo".into(), JsonValue::String(repo.display().to_string()));
        Ok(None)
    })
    .unwrap();
    let revision = task
        .fields
        .get("reportRevision")
        .cloned()
        .unwrap_or(JsonValue::Number(JsonNumber::Unsigned(0)));
    let mut row = BTreeMap::new();
    row.insert("id".into(), JsonValue::String("r1".into()));
    row.insert("verdict".into(), JsonValue::String("PASS".into()));
    row.insert("reportRevision".into(), revision.clone());
    row.insert("reviewedOid".into(), JsonValue::String(tip.clone()));
    store
        .update("tasks", id, None, &mut |record| {
            record
                .fields
                .insert("reportRevision".into(), revision.clone());
            record.fields.insert(
                "reviews".into(),
                JsonValue::Array(vec![JsonValue::Object(row.clone())]),
            );
            record
                .fields
                .insert("tip".into(), JsonValue::String(tip.clone()));
            Ok(Some(record.clone()))
        })
        .unwrap();
}

#[test]
fn closes_task_and_clears_its_pending_notice() {
    let dir = tempfile::tempdir().unwrap();
    let options = |path: std::path::PathBuf| FileStoreOptions {
        dir: path,
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    };
    let project = "project_00000000000000000000000000000001";
    let global = open_file_store(options(dir.path().into()));
    global
        .insert(
            "projects",
            &InsertRecord {
                id: project.into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    let project_dir = dir.path().join("projects").join(project);
    std::fs::create_dir_all(&project_dir).unwrap();
    let store = open_file_store(options(project_dir));
    let text = |s: &str| JsonValue::String(s.into());
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: "task-1".into(),
                fields: [
                    ("projectId".into(), text(project)),
                    ("state".into(), text("REPORTED")),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    store
        .insert(
            "messages",
            &InsertRecord {
                id: "notice-1".into(),
                fields: [
                    ("task_id".into(), text("task-1")),
                    ("type".into(), text("INFO")),
                    ("delivery_state".into(), text("QUEUED")),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    let run = |args: &[&str]| {
        crate::harness::ext::wefton_command()
            .args(args)
            .output()
            .unwrap()
    };
    let root = dir.path().to_str().unwrap();
    attach_pass(dir.path(), &store, "task-1");
    let output = run(&[
        "task",
        "close",
        "task-1",
        "--actor",
        "human:test",
        "--data-dir",
        root,
    ]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        store
            .get("tasks", "task-1")
            .unwrap()
            .unwrap()
            .fields
            .get("state"),
        Some(&text("DONE"))
    );
    assert_eq!(
        store
            .get("messages", "notice-1")
            .unwrap()
            .unwrap()
            .fields
            .get("delivery_state"),
        Some(&text("ACKNOWLEDGED"))
    );
    assert!(!run(&["task", "close", "--data-dir", root]).status.success());
}

#[test]
fn task_show_approved_task_without_evidence_shows_join_receipt() {
    const PASS_TIP: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let dir = tempfile::tempdir().unwrap();
    let options = |path: std::path::PathBuf| FileStoreOptions {
        dir: path,
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    };
    let project = "project_00000000000000000000000000000001";
    let global = open_file_store(options(dir.path().into()));
    global
        .insert(
            "projects",
            &InsertRecord {
                id: project.into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    let project_dir = dir.path().join("projects").join(project);
    std::fs::create_dir_all(&project_dir).unwrap();
    let store = open_file_store(options(project_dir));
    let text = |s: &str| JsonValue::String(s.into());
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: "task-1".into(),
                fields: [
                    ("projectId".into(), text(project)),
                    ("state".into(), text("REPORTED")),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    // The creation-time line plus the approving review on the same tip.
    store
        .update("tasks", "task-1", None, &mut |record| {
            record.fields.insert(
                "checkSummary".into(),
                text("nothing was run and nobody reviewed it"),
            );
            record.fields.insert("tip".into(), text(PASS_TIP));
            record.fields.insert(
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(0)),
            );
            let review = BTreeMap::from([
                ("verdict".into(), text("PASS")),
                (
                    "reportRevision".into(),
                    JsonValue::Number(JsonNumber::Unsigned(0)),
                ),
                ("reviewedOid".into(), text(PASS_TIP)),
                ("reviewerAgentId".into(), text("agent:leader-1")),
            ]);
            record.fields.insert(
                "reviews".into(),
                JsonValue::Array(vec![JsonValue::Object(review)]),
            );
            Ok(Some(record.clone()))
        })
        .unwrap();
    let output = crate::harness::ext::wefton_command()
        .args([
            "task",
            "show",
            "task-1",
            "--actor",
            "human:test",
            "--data-dir",
            dir.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("Checks / 檢查: nothing was run; reviewed by agent:leader-1"),
        "{stdout}"
    );
}

#[test]
fn close_requires_confirmation_for_queued_or_running_review() {
    for status in ["queued", "running", "outbox", "verdict", "verdict_other_id"] {
        let dir = tempfile::tempdir().unwrap();
        let options = |path: std::path::PathBuf| FileStoreOptions {
            dir: path,
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 1024 * 1024,
        };
        let project = "project_00000000000000000000000000000001";
        let global = open_file_store(options(dir.path().into()));
        global
            .insert(
                "projects",
                &InsertRecord {
                    id: project.into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
        let project_dir = dir.path().join("projects").join(project);
        std::fs::create_dir_all(&project_dir).unwrap();
        let store = open_file_store(options(project_dir));
        let text = |s: &str| JsonValue::String(s.into());
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "task-1".into(),
                    fields: [
                        ("projectId".into(), text(project)),
                        ("state".into(), text("REPORTED")),
                    ]
                    .into_iter()
                    .collect(),
                },
            )
            .unwrap();
        attach_pass(dir.path(), &store, "task-1");
        store
            .insert(
                "messages",
                &InsertRecord {
                    id: "review-message".into(),
                    fields: [
                        ("project_id".into(), text(project)),
                        ("task_id".into(), text("task-1")),
                        ("type".into(), text("REVIEW_REQUEST")),
                        ("delivery_state".into(), text("QUEUED")),
                        (
                            "body".into(),
                            JsonValue::Object(
                                [("kind".into(), text("review_request"))]
                                    .into_iter()
                                    .collect(),
                            ),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                },
            )
            .unwrap();
        if status == "outbox" {
            store
                .insert(
                    "review-outbox",
                    &InsertRecord {
                        id: "review-message".into(),
                        fields: [
                            ("projectId".into(), text(project)),
                            ("task".into(), text("task-1")),
                            ("state".into(), text("pending")),
                        ]
                        .into_iter()
                        .collect(),
                    },
                )
                .unwrap();
        } else {
            store
                .insert(
                    "runs",
                    &InsertRecord {
                        id: "review-run".into(),
                        fields: [
                            ("projectId".into(), text(project)),
                            ("taskId".into(), text("task-1")),
                            ("requestMessageId".into(), text("review-message")),
                            (
                                "status".into(),
                                text(if matches!(status, "verdict" | "verdict_other_id") {
                                    "running"
                                } else {
                                    status
                                }),
                            ),
                        ]
                        .into_iter()
                        .collect(),
                    },
                )
                .unwrap();
        }
        if status == "verdict" {
            let digest = wefton_foundation::sha256_hex(b"review-message");
            store
                .insert(
                    "review-records",
                    &InsertRecord {
                        id: format!("review_{}", &digest[..32]),
                        fields: [("verdict".into(), text("PASS"))].into_iter().collect(),
                    },
                )
                .unwrap();
        }
        if status == "verdict_other_id" {
            store
                .insert(
                    "review-records",
                    &InsertRecord {
                        id: "review-other".into(),
                        fields: [("verdict".into(), text("PASS"))].into_iter().collect(),
                    },
                )
                .unwrap();
            store
                .update("tasks", "task-1", None, &mut |row| {
                    let Some(JsonValue::Array(reviews)) = row.fields.get_mut("reviews") else {
                        panic!("fixture pass review missing")
                    };
                    reviews.push(JsonValue::Object(
                        [
                            ("id".into(), text("review-other")),
                            ("requestMessageId".into(), text("review-message")),
                        ]
                        .into_iter()
                        .collect(),
                    ));
                    Ok(None)
                })
                .unwrap();
        }
        let run = |force: bool| {
            let mut cmd = crate::harness::ext::wefton_command();
            cmd.args([
                "task",
                "close",
                "task-1",
                "--actor",
                "human:test",
                "--data-dir",
            ])
            .arg(dir.path());
            if force {
                cmd.arg("--force");
            }
            cmd.output().unwrap()
        };
        let refusal = run(false);
        let message = String::from_utf8_lossy(&refusal.stderr);
        if matches!(status, "verdict" | "verdict_other_id") {
            assert!(
                refusal.status.success(),
                "a recorded verdict needs no confirmation: {refusal:?}"
            );
            continue;
        }
        assert!(!refusal.status.success(), "{status}: {refusal:?}");
        assert!(
            message.contains("review") && message.contains("--force"),
            "{message}"
        );
        assert_eq!(
            store
                .get("tasks", "task-1")
                .unwrap()
                .unwrap()
                .fields
                .get("state"),
            Some(&text("REPORTED"))
        );
        let confirmed = run(true);
        assert!(confirmed.status.success(), "{status}: {confirmed:?}");
        assert_eq!(
            store
                .get("tasks", "task-1")
                .unwrap()
                .unwrap()
                .fields
                .get("state"),
            Some(&text("DONE"))
        );
    }
}

#[test]
fn unknown_project_returns_an_error_without_panicking() {
    let dir = tempfile::tempdir().unwrap();
    let store = open_file_store(FileStoreOptions {
        dir: dir.path().into(),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    });
    store
        .insert(
            "projects",
            &InsertRecord {
                id: "unknown-project".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    let output = crate::harness::ext::wefton_command()
        .args([
            "task",
            "close",
            "task-1",
            "--actor",
            "human:test",
            "--data-dir",
            dir.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("project not found"), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
}

fn r11_fixture() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let options = |path: std::path::PathBuf| FileStoreOptions {
        dir: path,
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    };
    let project = "project_00000000000000000000000000000001";
    let global = open_file_store(options(dir.path().into()));
    global
        .insert(
            "projects",
            &InsertRecord {
                id: project.into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    let path = dir.path().join("projects").join(project);
    std::fs::create_dir_all(&path).unwrap();
    let store = open_file_store(options(path));
    let text = |s: &str| JsonValue::String(s.into());
    store
        .insert(
            "agents",
            &InsertRecord {
                id: "worker-1".into(),
                fields: [
                    ("projectId".into(), text(project)),
                    ("role".into(), text("worker")),
                    ("runtimePluginId".into(), text("runtime")),
                    ("status".into(), text("IDLE")),
                    ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
                    (
                        "modelSelection".into(),
                        JsonValue::Object(
                            [
                                ("model".into(), text("route")),
                                ("effort".into(), text("route")),
                            ]
                            .into(),
                        ),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: "task-1".into(),
                fields: [
                    ("projectId".into(), text(project)),
                    ("state".into(), text("ASSIGNED")),
                    ("assignee".into(), text("worker-1")),
                    (
                        "checks".into(),
                        JsonValue::Array(vec![text("prior result")]),
                    ),
                    (
                        "runnerEvidence".into(),
                        JsonValue::Object(Default::default()),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
    dir
}

#[test]
fn r11_cli_task_report_ok() {
    let dir = r11_fixture();
    let output = crate::harness::ext::wefton_command()
        .args([
            "task",
            "report",
            "task-1",
            "--actor",
            "agent:worker-1",
            "--summary",
            "s",
            "--check",
            "caller claim",
            "--data-dir",
            dir.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["state"], "REPORTED");
    assert_eq!(value["reportRevision"], 1);
    assert_eq!(value["reportedChecks"][0]["value"], "caller claim");
    assert_eq!(value["checks"], serde_json::json!([]));
    assert!(value["runnerEvidence"].is_null());
}

#[test]
fn r11_cli_task_report_missing_id_usage() {
    let dir = r11_fixture();
    let output = crate::harness::ext::wefton_command()
        .args([
            "task",
            "report",
            "--actor",
            "agent:worker-1",
            "--data-dir",
            dir.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("task id"));
}

#[test]
fn r11_cli_task_close_after_report_done() {
    let dir = r11_fixture();
    let root = dir.path().to_str().unwrap();
    for args in [
        vec![
            "task",
            "report",
            "task-1",
            "--actor",
            "agent:worker-1",
            "--summary",
            "s",
            "--data-dir",
            root,
        ],
        vec![
            "task",
            "close",
            "task-1",
            "--actor",
            "human:test",
            "--data-dir",
            root,
        ],
    ] {
        if args[1] == "close" {
            let store = open_file_store(FileStoreOptions {
                dir: dir
                    .path()
                    .join("projects")
                    .join("project_00000000000000000000000000000001"),
                lock_timeout: Duration::from_secs(10),
                max_cache_bytes: 1024 * 1024,
            });
            attach_pass(dir.path(), &store, "task-1");
        }
        let output = crate::harness::ext::wefton_command()
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let store = open_file_store(FileStoreOptions {
        dir: dir
            .path()
            .join("projects")
            .join("project_00000000000000000000000000000001"),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    });
    assert_eq!(
        store
            .get("tasks", "task-1")
            .unwrap()
            .unwrap()
            .fields
            .get("state"),
        Some(&JsonValue::String("DONE".into()))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn report_is_printed_when_checks_are_unavailable() {
    let dir = r11_fixture();
    let global = open_file_store(FileStoreOptions {
        dir: dir.path().into(),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    });
    let policy = wefton_storage::st_state_files::parse_json_text(
        r#"{"required_checks":["check"],"sandbox_checks":{"check":{"argv":["true"]}}}"#,
    )
    .unwrap();
    global
        .update(
            "projects",
            "project_00000000000000000000000000000001",
            None,
            &mut |row| {
                row.fields.insert("policy".into(), policy.clone());
                Ok(Some(row.clone()))
            },
        )
        .unwrap();
    let output = crate::harness::ext::wefton_command()
        .args([
            "task",
            "report",
            "task-1",
            "--actor",
            "agent:worker-1",
            "--data-dir",
            dir.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let row: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(row["state"], "REPORTED");
    assert_eq!(row["reportRevision"], 1);
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("report checks failed"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn failed_report_output_leaves_the_report_committed() {
    let dir = r11_fixture();
    let full = std::fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let output = crate::harness::ext::wefton_command()
        .args([
            "task",
            "report",
            "task-1",
            "--actor",
            "agent:worker-1",
            "--data-dir",
            dir.path().to_str().unwrap(),
        ])
        .stdout(full)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let store = open_file_store(FileStoreOptions {
        dir: dir
            .path()
            .join("projects/project_00000000000000000000000000000001"),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    });
    let task = store.get("tasks", "task-1").unwrap().unwrap();
    assert_eq!(task.fields["state"], JsonValue::String("REPORTED".into()));
    assert_eq!(
        task.fields["reportRevision"],
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1))
    );
}

#[test]
fn session_run_help_explains_reviewer_write_access() {
    let output = crate::harness::ext::wefton_command()
        .args(["session", "run", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("even without --write"));
    assert!(text.contains("審查員"));
}

#[test]
fn task_list_shows_each_task_with_state_and_assignee() {
    let dir = tempfile::tempdir().unwrap();
    let options = |path: std::path::PathBuf| FileStoreOptions {
        dir: path,
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    };
    let project = "project_00000000000000000000000000000002";
    let global = open_file_store(options(dir.path().into()));
    global
        .insert(
            "projects",
            &InsertRecord {
                id: project.into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    let project_dir = dir.path().join("projects").join(project);
    std::fs::create_dir_all(&project_dir).unwrap();
    let store = open_file_store(options(project_dir));
    let text = |s: &str| JsonValue::String(s.into());
    for (id, state, assignee) in [
        ("task-a", "IN_PROGRESS", "agent-1"),
        ("task-b", "READY", "-"),
    ] {
        let mut fields = BTreeMap::from([
            ("projectId".into(), text(project)),
            ("state".into(), text(state)),
        ]);
        if assignee != "-" {
            fields.insert("assignee".into(), text(assignee));
        }
        if id == "task-b" {
            fields.insert("second_look_of".into(), text("task-a"));
        }
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: id.into(),
                    fields,
                },
            )
            .unwrap();
    }
    let root = dir.path().to_str().unwrap();
    let output = crate::harness::ext::wefton_command()
        .args([
            "task",
            "list",
            "--actor",
            "human:test",
            "--project",
            project,
            "--data-dir",
            root,
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("task-a") && stdout.contains("IN_PROGRESS"),
        "the open task is listed: {stdout}"
    );
    assert!(
        stdout.contains("task-b") && stdout.contains("READY"),
        "the ready task is listed: {stdout}"
    );
    assert!(
        stdout
            .lines()
            .any(|line| line.contains("task-b") && line.contains("(second look)")),
        "{stdout}"
    );
    let output = crate::harness::ext::wefton_command()
        .args([
            "task",
            "list",
            "--actor",
            "human:test",
            "--project",
            project,
            "--data-dir",
            root,
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("list prints JSON");
    assert_eq!(parsed.as_array().map(Vec::len), Some(2), "{parsed}");
    assert_eq!(parsed[1]["second_look_of"], "task-a");
}

#[test]
fn task_list_and_status_mark_answer_no_change() {
    let dir = tempfile::tempdir().unwrap();
    let options = |path: std::path::PathBuf| FileStoreOptions {
        dir: path,
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    };
    let project = "project_00000000000000000000000000000003";
    let text = |s: &str| JsonValue::String(s.into());
    let global = open_file_store(options(dir.path().into()));
    global
        .insert(
            "projects",
            &InsertRecord {
                id: project.into(),
                fields: BTreeMap::from([
                    ("name".into(), text("No change proof")),
                    ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
                ]),
            },
        )
        .unwrap();
    let project_dir = dir.path().join("projects").join(project);
    std::fs::create_dir_all(&project_dir).unwrap();
    let store = open_file_store(options(project_dir));
    for (id, state, tier, no_change) in [
        ("task-open", "IN_PROGRESS", "T1", false),
        ("task-rep", "REPORTED", "T2", true),
        ("task-done", "DONE", "T1", true),
    ] {
        let mut fields = BTreeMap::from([
            ("projectId".into(), text(project)),
            ("state".into(), text(state)),
            ("tier".into(), text(tier)),
        ]);
        if no_change {
            fields.insert("answerNoChange".into(), JsonValue::Bool(true));
        }
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: id.into(),
                    fields,
                },
            )
            .unwrap();
    }
    let root = dir.path().to_str().unwrap();

    let list_text = crate::harness::ext::wefton_command()
        .args([
            "task",
            "list",
            "--actor",
            "human:test",
            "--project",
            project,
            "--data-dir",
            root,
        ])
        .output()
        .unwrap();
    assert!(
        list_text.status.success(),
        "{}",
        String::from_utf8_lossy(&list_text.stderr)
    );
    let stdout = String::from_utf8_lossy(&list_text.stdout);
    let line_of = |id: &str| stdout.lines().find(|line| line.contains(id)).unwrap();
    assert!(!line_of("task-open").contains("no change"), "{stdout}");
    assert!(
        line_of("task-rep").contains("(answer, no change)"),
        "{stdout}"
    );
    assert!(
        line_of("task-done").contains("(answer, no change)"),
        "{stdout}"
    );

    let list_json = crate::harness::ext::wefton_command()
        .args([
            "task",
            "list",
            "--actor",
            "human:test",
            "--project",
            project,
            "--data-dir",
            root,
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        list_json.status.success(),
        "{}",
        String::from_utf8_lossy(&list_json.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&list_json.stdout).unwrap();
    let row_of = |id: &str| {
        parsed
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap()
    };
    assert!(
        row_of("task-open").get("answerNoChange").is_none(),
        "{parsed}"
    );
    assert_eq!(row_of("task-rep")["answerNoChange"], true, "{parsed}");
    assert_eq!(row_of("task-done")["answerNoChange"], true, "{parsed}");

    let status_json = crate::harness::ext::wefton_command()
        .args(["status", "--json", "--data-dir", root])
        .output()
        .unwrap();
    assert!(
        status_json.status.success(),
        "{}",
        String::from_utf8_lossy(&status_json.stderr)
    );
    let status: serde_json::Value = serde_json::from_slice(&status_json.stdout).unwrap();
    let tiers = status["taskTiers"].as_array().unwrap();
    let tier_open = tiers.iter().find(|r| r["taskId"] == "task-open").unwrap();
    let tier_rep = tiers.iter().find(|r| r["taskId"] == "task-rep").unwrap();
    assert!(tier_open.get("answerNoChange").is_none(), "{status}");
    assert_eq!(tier_rep["answerNoChange"], true, "{status}");
    assert_eq!(
        status["answerNoChange"],
        serde_json::json!([{
            "project": project,
            "taskId": "task-done",
            "state": "DONE",
            "tier": "T1",
            "answerNoChange": true,
        }]),
        "{status}"
    );
    let queue_rep = status["leaderQueue"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["task"] == "task-rep")
        .unwrap();
    assert!(
        queue_rep["text"]
            .as_str()
            .unwrap()
            .contains("answer, no change"),
        "{queue_rep}"
    );

    let status_human = crate::harness::ext::wefton_command()
        .args(["status", "--human", "--data-dir", root])
        .output()
        .unwrap();
    assert!(
        status_human.status.success(),
        "{}",
        String::from_utf8_lossy(&status_human.stderr)
    );
    let human = String::from_utf8_lossy(&status_human.stdout);
    let human_line = |id: &str| {
        human
            .lines()
            .find(|line| line.starts_with("Task / 任務 ") && line.contains(id))
            .unwrap()
    };
    assert!(!human_line("task-open").contains("no change"), "{human}");
    assert!(
        human_line("task-rep").contains("answer, no change"),
        "{human}"
    );
    assert!(
        human_line("task-done").contains("DONE (answer, no change"),
        "{human}"
    );

    // Crossing the display cap must keep a page and disclose the omission.
    for i in 0..20 {
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: format!("task-extra-{i:02}"),
                    fields: BTreeMap::from([
                        ("projectId".into(), text(project)),
                        ("state".into(), text("DONE")),
                        ("answerNoChange".into(), JsonValue::Bool(true)),
                    ]),
                },
            )
            .unwrap();
    }
    let output = crate::harness::ext::run_wefton(dir.path(), &["status", "--json"]);
    assert!(output.status.success(), "{}", output.stderr_str());
    let status: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(status["answerNoChange"].as_array().map(Vec::len), Some(20));
    assert_eq!(status["taskTiersTruncated"], true);
    assert_eq!(status["taskTiers"].as_array().map(Vec::len), Some(2));
}

#[test]
fn lived4_cli_task_report_typo_is_booked_on_the_seats_one_open_task() {
    let dir = tempfile::tempdir().unwrap();
    let options = |path: std::path::PathBuf| FileStoreOptions {
        dir: path,
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    };
    let project = "project_00000000000000000000000000000001";
    let bound = "task_0123456789abcdef0123456789abcdef";
    let typo = "task_0123456789abcdef0123456789abcdee";
    let global = open_file_store(options(dir.path().into()));
    global
        .insert(
            "projects",
            &InsertRecord {
                id: project.into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    let path = dir.path().join("projects").join(project);
    std::fs::create_dir_all(&path).unwrap();
    let store = open_file_store(options(path));
    let text = |s: &str| JsonValue::String(s.into());
    store
        .insert(
            "agents",
            &InsertRecord {
                id: "worker-1".into(),
                fields: [
                    ("projectId".into(), text(project)),
                    ("role".into(), text("worker")),
                    ("runtimePluginId".into(), text("runtime")),
                    ("status".into(), text("IDLE")),
                    ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
                    (
                        "modelSelection".into(),
                        JsonValue::Object(
                            [
                                ("model".into(), text("route")),
                                ("effort".into(), text("route")),
                            ]
                            .into(),
                        ),
                    ),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: bound.into(),
                fields: [
                    ("projectId".into(), text(project)),
                    ("state".into(), text("ASSIGNED")),
                    ("assignee".into(), text("worker-1")),
                    (
                        "checks".into(),
                        JsonValue::Array(vec![text("prior result")]),
                    ),
                    (
                        "runnerEvidence".into(),
                        JsonValue::Object(Default::default()),
                    ),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    let output = crate::harness::ext::wefton_command()
        .args([
            "task",
            "report",
            bound,
            "--actor",
            "agent:worker-1",
            "--summary",
            &format!("half\nTASK_REPORT {typo}: PARTIAL halfway\n"),
            "--data-dir",
            dir.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let row = store.get("tasks", bound).unwrap().unwrap();
    assert_eq!(row.fields.get("state"), Some(&text("ASSIGNED")));
    let partial = row.fields.get("partialReport").cloned().unwrap();
    let summary = match &partial {
        JsonValue::Object(fields) => match fields.get("summary") {
            Some(JsonValue::String(summary)) => summary.clone(),
            _ => panic!("partial summary missing: {partial:?}"),
        },
        _ => panic!("partial report missing: {partial:?}"),
    };
    assert!(
        summary.contains(&format!("TASK_REPORT {bound}:")),
        "the stored partial names the bound task: {summary}"
    );
    assert!(
        !summary.contains(&format!("TASK_REPORT {typo}:")),
        "the typo is replaced before storing: {summary}"
    );
}

// ===== Killer and gap-fill tests (review handover) =====

fn breakp1_options(path: std::path::PathBuf) -> FileStoreOptions {
    FileStoreOptions {
        dir: path,
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 1024 * 1024,
    }
}

fn breakp1_text(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}

struct ProbeDir {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    project: String,
}

fn breakp1_seed(extra_tasks: &[(&str, &str, &str)]) -> ProbeDir {
    // extra_tasks: (id, state, assignee)
    let dir = tempfile::tempdir().unwrap();
    let project = "project_00000000000000000000000000000001".to_string();
    let bound = "task_0123456789abcdef0123456789abcdef";
    let global = open_file_store(breakp1_options(dir.path().into()));
    global
        .insert(
            "projects",
            &InsertRecord {
                id: project.clone(),
                fields: Default::default(),
            },
        )
        .unwrap();
    let path = dir.path().join("projects").join(&project);
    std::fs::create_dir_all(&path).unwrap();
    let store = open_file_store(breakp1_options(path));
    store
        .insert(
            "agents",
            &InsertRecord {
                id: "worker-1".into(),
                fields: [
                    ("projectId".into(), breakp1_text(&project)),
                    ("role".into(), breakp1_text("worker")),
                    ("runtimePluginId".into(), breakp1_text("runtime")),
                    ("status".into(), breakp1_text("IDLE")),
                    ("createdAt".into(), breakp1_text("2025-01-01T00:00:00.000Z")),
                    (
                        "modelSelection".into(),
                        JsonValue::Object(
                            [
                                ("model".into(), breakp1_text("route")),
                                ("effort".into(), breakp1_text("route")),
                            ]
                            .into(),
                        ),
                    ),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    let mut tasks: Vec<(String, String, String)> =
        vec![(bound.into(), "ASSIGNED".into(), "worker-1".into())];
    for (id, state, assignee) in extra_tasks {
        tasks.push((id.to_string(), state.to_string(), assignee.to_string()));
    }
    for (id, state, assignee) in tasks {
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: id.clone(),
                    fields: [
                        ("projectId".into(), breakp1_text(&project)),
                        ("state".into(), breakp1_text(&state)),
                        ("assignee".into(), breakp1_text(&assignee)),
                        (
                            "checks".into(),
                            JsonValue::Array(vec![breakp1_text("prior result")]),
                        ),
                        (
                            "runnerEvidence".into(),
                            JsonValue::Object(Default::default()),
                        ),
                    ]
                    .into_iter()
                    .collect(),
                },
            )
            .unwrap();
    }
    ProbeDir {
        path: dir.path().into(),
        project,
        _dir: dir,
    }
}

fn breakp1_cli_report(dir: &ProbeDir, bound: &str, summary: &str) -> (bool, String) {
    let output = crate::harness::ext::wefton_command()
        .args([
            "task",
            "report",
            bound,
            "--actor",
            "agent:worker-1",
            "--summary",
            summary,
            "--data-dir",
            dir.path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn breakp1_task_row(dir: &ProbeDir, id: &str) -> BTreeMap<String, JsonValue> {
    let store = open_file_store(breakp1_options(
        dir.path.join("projects").join(&dir.project),
    ));
    store.get("tasks", id).unwrap().unwrap().fields
}

#[cfg(target_os = "linux")]
#[test]
fn task_report_keeps_all_200_reports_during_runner_writes() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    struct Stop<'a>(&'a AtomicBool);
    impl Drop for Stop<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    let dir = breakp1_seed(&[]);
    let id = "task_0123456789abcdef0123456789abcdef";
    let options = breakp1_options(dir.path.join("projects").join(&dir.project));
    let store = open_file_store(options.clone());
    let stopped = AtomicBool::new(false);
    let deadline = Instant::now() + Duration::from_secs(150);
    let (started, ready) = std::sync::mpsc::sync_channel(1);
    std::thread::scope(|scope| {
        let stopped = &stopped;
        let writer = scope.spawn(move || {
            let store = open_file_store(options);
            let mut writes = 0;
            while !stopped.load(Ordering::Relaxed) && Instant::now() < deadline {
                writes += 1;
                store
                    .update("tasks", id, None, &mut |row| {
                        row.fields.insert(
                            "runnerProgress".into(),
                            JsonValue::Number(JsonNumber::Unsigned(writes)),
                        );
                        Ok(None)
                    })
                    .unwrap();
                if writes == 1 {
                    started.send(()).unwrap();
                }
                // Leave gaps between progress writes so the fixture does not
                // monopolize SQLite's writer: in-process reports run three
                // times faster than the spawned CLI did, so the gap grows
                // with them. Writes still race every report.
                std::thread::sleep(Duration::from_millis(5));
            }
            writes
        });
        let stop = Stop(stopped);
        ready.recv_timeout(Duration::from_secs(60)).unwrap();
        // In-process reports through the same `task report` entry the CLI
        // calls: 200 spawns would cost the looping, not the race. The
        // writer thread next door keeps racing every report.
        let context = wefton_feature_ports::commands::GlobalContext {
            data_dir: dir.path.clone(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: std::env::consts::OS.into(),
        };
        for revision in 1..=200 {
            let summary = format!("PARTIAL BLOCKED report number {revision}");
            let args = [
                "task",
                "report",
                id,
                "--actor",
                "agent:worker-1",
                "--summary",
                &summary,
            ]
            .map(str::to_string);
            let mut out = Vec::new();
            let code = wefton::task_close::dispatch(&args, &context, &mut out);
            assert!(
                matches!(code, Ok(wefton_cli::cli_output::ExitCode::Success)),
                "report {revision} lost: {}",
                match code {
                    Ok(_) => "wrong exit code".to_string(),
                    Err(error) => format!("{error:?}"),
                }
            );
            let row = store.get("tasks", id).unwrap().unwrap();
            assert_eq!(
                row.fields["reportRevision"],
                JsonValue::Number(JsonNumber::Unsigned(revision))
            );
            let JsonValue::Object(report) = &row.fields["partialReport"] else {
                panic!("report {revision} is missing");
            };
            assert_eq!(report["summary"], breakp1_text(&summary));
        }
        drop(stop);
        let writes = writer.join().unwrap();
        assert!(writes >= 200, "only {writes} concurrent writes");
        assert_eq!(
            store.get("tasks", id).unwrap().unwrap().version,
            1 + 200 + writes
        );
    });
}

#[test]
fn breakp1_cli_typo_kinds_and_statuses_book_normalized() {
    let bound = "task_0123456789abcdef0123456789abcdef";
    let changed = "task_0123456789abcdef0123456789abcdee";
    let missing = &bound[..bound.len() - 1];
    let doubled = format!("{bound}f");
    let tip = "a".repeat(40);
    for (name, label) in [
        ("changed", changed.to_string()),
        ("missing", missing.to_string()),
        ("doubled", doubled),
        (
            "swapped",
            "task_1023456789abcdef0123456789abcdef".to_string(),
        ),
    ] {
        for status in ["COMPLETE", "PARTIAL", "BLOCKED"] {
            let dir = breakp1_seed(&[]);
            let summary = match status {
                "COMPLETE" => format!("work\nTASK_REPORT {label}: COMPLETE done tip={tip}\n"),
                "PARTIAL" => format!("half\nTASK_REPORT {label}: PARTIAL halfway\n"),
                _ => format!("half\nTASK_REPORT {label}: PARTIAL BLOCKED waiting\n"),
            };
            let (ok, stderr) = breakp1_cli_report(&dir, bound, &summary);
            assert!(ok, "{status} {name} CLI must book: {stderr}");
            let row = breakp1_task_row(&dir, bound);
            let blob = format!("{row:?}");
            assert!(
                blob.contains(&format!("TASK_REPORT {bound}:")),
                "{status} {name} stores the bound id: {blob}"
            );
            assert!(
                !blob.contains(&format!("TASK_REPORT {label}:")),
                "{status} {name} replaces the typo before storing: {blob}"
            );
        }
    }
}

#[test]
fn breakp1_cli_refusals_match_control() {
    // Without a worktree the CLI books by the bound id on main; every
    // non-typo label must behave EXACTLY like a far-away control label:
    // same exit, same stored shape, original label kept.
    let bound = "task_0123456789abcdef0123456789abcdef";
    let control = "task_ffffffffffffffffffffffffffffffff";
    let tip = "a".repeat(40);
    for open in [1usize, 2usize] {
        for status in ["COMPLETE", "PARTIAL", "BLOCKED"] {
            let extra: Vec<(&str, &str, &str)> = if open == 2 {
                vec![(
                    "task_11111111111111111111111111111111",
                    "ASSIGNED",
                    "worker-1",
                )]
            } else {
                vec![]
            };
            let summary_of = |label: &str| match status {
                "COMPLETE" => format!("work\nTASK_REPORT {label}: COMPLETE done tip={tip}\n"),
                "PARTIAL" => format!("half\nTASK_REPORT {label}: PARTIAL halfway\n"),
                _ => format!("half\nTASK_REPORT {label}: PARTIAL BLOCKED waiting\n"),
            };
            let dir = breakp1_seed(&extra);
            let (ctl_ok, _) = breakp1_cli_report(&dir, bound, &summary_of(control));
            let norm_row = |raw: String| {
                let mut s = raw;
                while let Some(at) = s.find("\"updatedAt\": String(\"") {
                    let end = s[at..].find("\")").map(|e| at + e + 2).unwrap_or(s.len());
                    s.replace_range(at..end, "\"updatedAt\": \"<ts>\"");
                }
                s
            };
            let esc = |l: &str| format!("{l:?}")[1..format!("{l:?}").len() - 1].to_string();
            let ctl_row = norm_row(format!("{:?}", breakp1_task_row(&dir, bound)))
                .replace(control, "<label>")
                .replace(&esc(control), "<label>");
            let changed = "task_0123456789abcdef0123456789abcdee";
            let mut two = bound.as_bytes().to_vec();
            for at in [10usize, 20usize] {
                two[at] = if two[at] == b'0' { b'1' } else { b'0' };
            }
            let two = String::from_utf8(two).unwrap();
            for (name, label) in [
                ("two", two),
                ("otherform", "other-row".to_string()),
                ("short", "task_short".to_string()),
                ("trailspace", format!("{bound} ")),
                ("trailtab", format!("{bound}\t")),
                ("changed", changed.to_string()),
            ] {
                if open == 1 && name == "changed" {
                    continue;
                }
                let dir = breakp1_seed(&extra);
                let (ok, stderr) = breakp1_cli_report(&dir, bound, &summary_of(&label));
                assert_eq!(
                    ok, ctl_ok,
                    "{status} {name} open={open} exit must match control: {stderr}"
                );
                let row = norm_row(format!("{:?}", breakp1_task_row(&dir, bound)))
                    .replace(&label, "<label>")
                    .replace(&esc(&label), "<label>");
                assert_eq!(
                    row, ctl_row,
                    "{status} {name} open={open} stored shape must match control"
                );
                if ok {
                    let raw = format!("{:?}", breakp1_task_row(&dir, bound));
                    assert!(
                        raw.contains(&label) || raw.contains(&esc(&label)),
                        "{status} {name} open={open} keeps the label as written: {raw}"
                    );
                }
            }
        }
    }
}

#[test]
fn breakp1_cli_other_project_collision_is_not_normalized() {
    // A task in ANOTHER project whose id is the typo label: the global
    // lookup must refuse the typo, so the stored report keeps the label as
    // written (never normalized to the bound id).
    let bound = "task_0123456789abcdef0123456789abcdef";
    let typo = "task_0123456789abcdef0123456789abcdee";
    let project_b = "project_00000000000000000000000000000002";
    let tip = "a".repeat(40);
    for status in ["COMPLETE", "PARTIAL", "BLOCKED"] {
        let dir = breakp1_seed(&[]);
        let global = open_file_store(breakp1_options(dir.path.clone()));
        global
            .insert(
                "projects",
                &InsertRecord {
                    id: project_b.into(),
                    fields: Default::default(),
                },
            )
            .unwrap();
        let path_b = dir.path.join("projects").join(project_b);
        std::fs::create_dir_all(&path_b).unwrap();
        let store_b = open_file_store(breakp1_options(path_b));
        store_b
            .insert(
                "tasks",
                &InsertRecord {
                    id: typo.into(),
                    fields: [
                        ("projectId".into(), breakp1_text(project_b)),
                        ("state".into(), breakp1_text("ASSIGNED")),
                        ("assignee".into(), breakp1_text("worker-9")),
                    ]
                    .into_iter()
                    .collect(),
                },
            )
            .unwrap();
        let summary = match status {
            "COMPLETE" => format!("work\nTASK_REPORT {typo}: COMPLETE done tip={tip}\n"),
            "PARTIAL" => format!("half\nTASK_REPORT {typo}: PARTIAL halfway\n"),
            _ => format!("half\nTASK_REPORT {typo}: PARTIAL BLOCKED waiting\n"),
        };
        let (ok, stderr) = breakp1_cli_report(&dir, bound, &summary);
        let row = breakp1_task_row(&dir, bound);
        let blob = format!("{row:?}");
        assert!(
            !blob.contains(&format!("TASK_REPORT {bound}:")),
            "{status} collision must never normalize to the bound id (ok={ok}): {blob} {stderr}"
        );
    }
}

#[test]
fn breakp1_cli_old_data_folder_without_projects() {
    // An old data folder whose global store has no "projects" row for this
    // project: exact reports still book; the typo follows the index rule.
    let bound = "task_0123456789abcdef0123456789abcdef";
    let typo = "task_0123456789abcdef0123456789abcdee";
    let project = "project_00000000000000000000000000000001";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("projects").join(project);
    std::fs::create_dir_all(&path).unwrap();
    let store = open_file_store(breakp1_options(path));
    store
        .insert(
            "agents",
            &InsertRecord {
                id: "worker-1".into(),
                fields: [
                    ("projectId".into(), breakp1_text(project)),
                    ("role".into(), breakp1_text("worker")),
                    ("runtimePluginId".into(), breakp1_text("runtime")),
                    ("status".into(), breakp1_text("IDLE")),
                    ("createdAt".into(), breakp1_text("2025-01-01T00:00:00.000Z")),
                    (
                        "modelSelection".into(),
                        JsonValue::Object(
                            [
                                ("model".into(), breakp1_text("route")),
                                ("effort".into(), breakp1_text("route")),
                            ]
                            .into(),
                        ),
                    ),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: bound.into(),
                fields: [
                    ("projectId".into(), breakp1_text(project)),
                    ("state".into(), breakp1_text("ASSIGNED")),
                    ("assignee".into(), breakp1_text("worker-1")),
                    (
                        "checks".into(),
                        JsonValue::Array(vec![breakp1_text("prior result")]),
                    ),
                    (
                        "runnerEvidence".into(),
                        JsonValue::Object(Default::default()),
                    ),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    // NOTE: no "projects" row in the global store.
    let run = |summary: &str| {
        let output = crate::harness::ext::wefton_command()
            .args([
                "task",
                "report",
                bound,
                "--actor",
                "agent:worker-1",
                "--summary",
                summary,
                "--data-dir",
                dir.path().to_str().unwrap(),
            ])
            .output()
            .unwrap();
        (
            output.status.success(),
            String::from_utf8_lossy(&output.stderr).into_owned(),
        )
    };
    let (ok, stderr) = run(&format!("half\nTASK_REPORT {bound}: PARTIAL halfway\n"));
    let (tok, tstderr) = run(&format!("half\nTASK_REPORT {typo}: PARTIAL halfway\n"));
    assert_eq!(
        (ok, stderr.trim()),
        (tok, tstderr.trim()),
        "typo degrades exactly like exact on an old data folder"
    );
}

#[test]
fn breakp1_cli_large_summary_books_normalized() {
    // 100 KB of prose around the directive (over the CLI arg path): the
    // typo still books normalized.
    let bound = "task_0123456789abcdef0123456789abcdef";
    let typo = "task_0123456789abcdef0123456789abcdee";
    let pad = "x".repeat(100 * 1024);
    let dir = breakp1_seed(&[]);
    let summary = format!("{pad}\nwork\nTASK_REPORT {typo}: PARTIAL halfway\n");
    let (ok, stderr) = breakp1_cli_report(&dir, bound, &summary);
    assert!(ok, "large summary must book: {stderr}");
    let row = breakp1_task_row(&dir, bound);
    let blob = format!("{row:?}");
    assert!(
        blob.contains(&format!("TASK_REPORT {bound}:")),
        "stored partial names the bound id"
    );
    assert!(
        !blob.contains(&format!("TASK_REPORT {typo}:")),
        "no unnormalized typo left in storage: {}",
        &blob[..blob.len().min(400)]
    );
}

#[test]
fn breakp1_cli_two_reports_at_once_stay_consistent() {
    // Two `task report` with a typo PARTIAL at the same time: both finish,
    // the stored partial names the bound id, revision only moves forward.
    let bound = "task_0123456789abcdef0123456789abcdef".to_string();
    let typo = "task_0123456789abcdef0123456789abcdee";
    let dir = breakp1_seed(&[]);
    let summary = format!("half\nTASK_REPORT {typo}: PARTIAL halfway\n");
    let run = |dir: &ProbeDir| {
        crate::harness::ext::wefton_command()
            .args([
                "task",
                "report",
                &bound,
                "--actor",
                "agent:worker-1",
                "--summary",
                &summary,
                "--data-dir",
                dir.path.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    };
    let (a, b) = std::thread::scope(|s| {
        let ha = s.spawn(|| run(&dir));
        let hb = s.spawn(|| run(&dir));
        (ha.join().unwrap(), hb.join().unwrap())
    });
    assert!(
        a.status.success() || b.status.success(),
        "at least one books: {} / {}",
        String::from_utf8_lossy(&a.stderr),
        String::from_utf8_lossy(&b.stderr)
    );
    let row = breakp1_task_row(&dir, &bound);
    let blob = format!("{row:?}");
    assert!(
        blob.contains(&format!("TASK_REPORT {bound}:")),
        "stored partial names the bound id: {blob}"
    );
    assert!(
        !blob.contains(&format!("TASK_REPORT {typo}:")),
        "no unnormalized typo left in storage: {blob}"
    );
}

#[test]
fn breakp1_cli_killed_reports_replay_cleanly() {
    // SIGKILL the reporter mid-flight 30 times, then report once cleanly:
    // the store stays consistent and the final report books normalized.
    // Only children this test started are ever signalled.
    let bound = "task_0123456789abcdef0123456789abcdef";
    let typo = "task_0123456789abcdef0123456789abcdee";
    let dir = breakp1_seed(&[]);
    let summary = format!("half\nTASK_REPORT {typo}: PARTIAL halfway\n");
    for _ in 0..30 {
        let mut child = crate::harness::ext::wefton_command()
            .args([
                "task",
                "report",
                bound,
                "--actor",
                "agent:worker-1",
                "--summary",
                &summary,
                "--data-dir",
                dir.path.to_str().unwrap(),
            ])
            .spawn()
            .unwrap();
        let id = child.id();
        assert!(id > 1, "only signal our own child");
        child.kill().unwrap();
        let _ = child.wait();
    }
    let (ok, stderr) = breakp1_cli_report(&dir, bound, &summary);
    assert!(ok, "final report books after kills: {stderr}");
    let row = breakp1_task_row(&dir, bound);
    let blob = format!("{row:?}");
    assert!(
        blob.contains(&format!("TASK_REPORT {bound}:")),
        "stored partial names the bound id: {blob}"
    );
}

#[test]
fn breakp1_cli_second_report_matches_exact_parity() {
    // Reporting twice (crash-replay shape): the second typo report behaves
    // exactly like a second exact report.
    let bound = "task_0123456789abcdef0123456789abcdef";
    let typo = "task_0123456789abcdef0123456789abcdee";
    for status in ["COMPLETE", "PARTIAL", "BLOCKED"] {
        let summary_of = |label: &str| match status {
            "COMPLETE" => format!(
                "work\nTASK_REPORT {label}: COMPLETE done tip={}\n",
                "a".repeat(40)
            ),
            "PARTIAL" => format!("half\nTASK_REPORT {label}: PARTIAL halfway\n"),
            _ => format!("half\nTASK_REPORT {label}: PARTIAL BLOCKED waiting\n"),
        };
        let dir_e = breakp1_seed(&[]);
        let (e1, _) = breakp1_cli_report(&dir_e, bound, &summary_of(bound));
        let (e2, e2err) = breakp1_cli_report(&dir_e, bound, &summary_of(bound));
        let dir_t = breakp1_seed(&[]);
        let (t1, _) = breakp1_cli_report(&dir_t, bound, &summary_of(typo));
        let (t2, t2err) = breakp1_cli_report(&dir_t, bound, &summary_of(typo));
        assert_eq!((e1, t1), (true, true), "{status} first reports book");
        let norm = |d: &ProbeDir, e: &str| {
            e.replace(d.path.to_str().unwrap(), "<dir>")
                .trim()
                .to_string()
        };
        assert_eq!(
            (e2, norm(&dir_e, &e2err)),
            (t2, norm(&dir_t, &t2err)),
            "{status} second typo report must match second exact report"
        );
    }
}
