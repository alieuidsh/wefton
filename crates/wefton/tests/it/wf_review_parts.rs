#[path = "../../../sessions/tests/it/run_host_launch_support/mod.rs"]
mod run_host_launch_support;
#[path = "split_findings.rs"]
mod split_findings;
#[path = "verdict_intake/mod.rs"]
mod verdict_harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{StorePort, StoredRecord};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

const PROJECT: &str = "project_0000000000000000000000000000bb01";
const AUTHOR: &str = "agent_0000000000000000000000000000bb02";
const REVIEWER_A: &str = "agent_0000000000000000000000000000bb03";
const REVIEWER_B: &str = "agent_0000000000000000000000000000bb04";
const REVIEWER_C: &str = "agent_0000000000000000000000000000bb08";
const LEADER: &str = "agent_0000000000000000000000000000bb05";
const TASK_PASS: &str = "task_0000000000000000000000000000bb06";
const TASK_FAIL: &str = "task_0000000000000000000000000000bb07";
const SOURCE: &str = "work.txt";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

struct Root(tempfile::TempDir);
impl Root {
    fn path(&self) -> &Path {
        self.0.path()
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        crate::harness::review_loop::remove_tree(self.0.path());
    }
}

fn temp_root() -> Root {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("sandbox.json"),
        r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#,
    )
    .unwrap();
    Root(dir)
}

fn bind(path: &Path) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: path.into(),
        lock_timeout: std::time::Duration::from_secs(10),
        max_cache_bytes: 0,
    })
}

fn project_store(dir: &Path) -> FileStore {
    bind(&dir.join("projects").join(PROJECT))
}

fn run(dir: &Path, args: &[&str]) -> crate::harness::ext::CliOutput {
    crate::harness::ext::run_wefton(dir, args)
}

fn successful(dir: &Path, args: &[&str]) -> crate::harness::ext::CliOutput {
    let output = run(dir, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn json(output: crate::harness::ext::CliOutput) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap()
}

#[cfg(feature = "test-runtime")]
fn run_with_env(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> crate::harness::ext::CliOutput {
    let mut command = wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"));
    command.args(args).arg("--data-dir").arg(dir);
    for (key, value) in env {
        command.env(key, value);
    }
    let output = command.output().expect("wefton spawn");
    crate::harness::ext::CliOutput {
        status: output.status,
        stdout: output.stdout,
        stderr: output.stderr,
    }
}

#[cfg(feature = "test-runtime")]
fn part_state(store: &FileStore, task: &str, part: &str) -> Option<String> {
    let task = store.get("tasks", task).unwrap().unwrap();
    match task.fields.get("reviewParts") {
        Some(JsonValue::Object(parts)) => match parts.get(part) {
            Some(JsonValue::Object(entry)) => match entry.get("state") {
                Some(JsonValue::String(state)) => Some(state.clone()),
                None => Some("queued".to_owned()),
                _ => None,
            },
            _ => None,
        },
        _ => None,
    }
}

#[cfg(any(target_os = "linux", feature = "test-runtime"))]
fn runs_for_task_reviewer(store: &FileStore, task: &str, reviewer: &str) -> usize {
    store
        .list("runs", &|_| true)
        .unwrap()
        .into_iter()
        .filter(|run| {
            run.fields.get("taskId") == Some(&text(task))
                && run.fields.get("agentId") == Some(&text(reviewer))
        })
        .count()
}

fn git(worktree: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(worktree)
        .args(args)
        .status()
        .expect("git spawn");
    assert!(status.success(), "git {args:?} failed");
}

fn git_commit(worktree: &Path, message: &str) {
    git(worktree, &["add", "-A"]);
    git(
        worktree,
        &[
            "-c",
            "user.email=wf-review@example.invalid",
            "-c",
            "user.name=wf-review",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            message,
        ],
    );
}

/// True when the task carries a published review. A report seeded straight
/// into the store has no `reviews` field; a report made through the task
/// lifecycle starts with an empty list.
fn has_published_review(task: &StoredRecord) -> bool {
    matches!(task.fields.get("reviews"), Some(JsonValue::Array(reviews)) if !reviews.is_empty())
}

/// True when the task holds no value for `field`: absent from a seeded report,
/// null after a report made through the task lifecycle.
fn unset(task: &StoredRecord, field: &str) -> bool {
    matches!(task.fields.get(field), None | Some(JsonValue::Null))
}

fn put(
    store: &FileStore,
    collection: &str,
    id: &str,
    fields: impl IntoIterator<Item = (&'static str, JsonValue)>,
) {
    use wefton_state_ports::store::InsertRecord;
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: fields.into_iter().map(|(k, v)| (k.into(), v)).collect(),
            },
        )
        .unwrap();
}

fn seed_two_area_project(dir: &Path) -> PathBuf {
    let worktree = dir.join("worker");
    std::fs::create_dir(&worktree).unwrap();
    std::fs::create_dir(worktree.join("docs")).unwrap();
    std::fs::create_dir(worktree.join("lib")).unwrap();
    std::fs::write(worktree.join("docs/a.txt"), "area docs v1").unwrap();
    std::fs::write(worktree.join("lib/b.txt"), "area lib v1").unwrap();
    std::fs::write(worktree.join(SOURCE), "initial").unwrap();
    git(&worktree, &["init", "-b", "worker-branch"]);
    git_commit(&worktree, "initial");
    git(&worktree, &["branch", "main"]);
    put(
        &bind(dir),
        "projects",
        PROJECT,
        [
            ("repo", text(worktree.to_str().unwrap())),
            // One part's reviewer shares the author's vendor; these tests
            // are about the parts, so the project allows it.
            (
                "policy",
                JsonValue::Object(
                    [(
                        "review".into(),
                        JsonValue::Object([("diversity".into(), text("off"))].into()),
                    )]
                    .into(),
                ),
            ),
        ],
    );
    let catalog = ["gpt-5.6-terra", "claude-opus-4"].map(|model| {
        JsonValue::Object(
            [
                ("model".into(), text(model)),
                ("cli".into(), text("test.cli")),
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
    let store = project_store(dir);
    for (id, role, model, vendor) in [
        (AUTHOR, "worker", "gpt-5.6-terra", "openai"),
        (REVIEWER_A, "reviewer", "gpt-5.6-terra", "openai"),
        (REVIEWER_B, "reviewer", "claude-opus-4", "anthropic"),
        (REVIEWER_C, "reviewer", "gpt-5.6-terra", "openai"),
        (LEADER, "leader", "gpt-5.6-terra", "openai"),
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
                ("runtimePluginId", text("test.cli")),
                ("modelId", text(model)),
                ("vendor", text(vendor)),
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
    for task in [TASK_PASS, TASK_FAIL] {
        put(
            &store,
            "tasks",
            task,
            [
                ("projectId", text(PROJECT)),
                ("assignee", text(AUTHOR)),
                ("state", text("REPORTED")),
                ("description", text("two area change")),
                ("summary", text("original report")),
                ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
                ("mod", wefton_mods::core::builtin_selection().to_json()),
            ],
        );
    }
    worktree
}

/// The two REPORTED tasks of `seed_two_area_project`, reviewable on every
/// platform. On Windows each report is a native report sealed the way the
/// product seals it (see `wf_review_windows_report.rs`); elsewhere this is
/// `seed_two_area_project`. Returns the reporting worker's checkout.
fn seed_reviewable_project(dir: &Path) -> PathBuf {
    seed_reviewable_project_with(dir, |_| ()).0
}

/// `seed_reviewable_project`, running `prepare` in the reporting worker's
/// checkout: on Windows before the report is sealed, elsewhere after the seed.
fn seed_reviewable_project_with<T>(dir: &Path, prepare: impl FnOnce(&Path) -> T) -> (PathBuf, T) {
    #[cfg(windows)]
    {
        windows_report::seed_two_area_project_with(dir, prepare)
    }
    #[cfg(not(windows))]
    {
        let worktree = seed_two_area_project(dir);
        let prepared = prepare(&worktree);
        (worktree, prepared)
    }
}

/// A report written straight into the store carries no sealed candidate. On
/// Windows review assignment, whole or per part, refuses it and changes
/// nothing: no task field, message or run.
#[cfg(windows)]
#[test]
fn review_assign_refuses_an_unsealed_report() {
    let root = temp_root();
    let dir = root.path();
    seed_two_area_project(dir);
    let store = project_store(dir);
    let before = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let whole = [
        "review",
        "assign",
        TASK_PASS,
        "--project",
        PROJECT,
        "--actor",
        "human:operator",
        "--reviewer",
        REVIEWER_A,
    ];
    let part = [&whole[..], &["--part", "p1", "--area", "docs"][..]].concat();
    for args in [&whole[..], &part[..]] {
        let output = run(dir, args);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{args:?}: {stderr}");
        assert!(
            stderr.contains("sealed candidate") && stderr.contains("windows_review_candidate_"),
            "{args:?}: {stderr}"
        );
    }
    let after = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert_eq!(
        after.fields, before.fields,
        "a refused review changes nothing"
    );
    assert!(store.list("messages", &|_| true).unwrap().is_empty());
    assert!(store.list("runs", &|_| true).unwrap().is_empty());
}

/// Runner turns are not available on Windows builds in this release. On
/// Windows, check that `runner run` refuses explicitly with that reason, print
/// it, and return true so the caller stops. Elsewhere return false.
fn windows_runner_turns_unavailable(dir: &Path, project: &str) -> bool {
    if !cfg!(windows) {
        return false;
    }
    let output = run(
        dir,
        &[
            "runner",
            "run",
            "--once",
            "--project",
            project,
            "--actor",
            "human:operator",
        ],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains("reason=windows_turns_not_available"),
        "{stderr}"
    );
    eprintln!("PRODUCT GAP: runner turns are not available on Windows in this release");
    true
}

fn assign_part(
    dir: &Path,
    task: &str,
    reviewer: &str,
    part: &str,
    area: &str,
) -> serde_json::Value {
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
            "--part",
            part,
            "--area",
            area,
            "--json",
        ],
    ))
}

fn record_part(
    dir: &Path,
    task: &str,
    reviewer: &str,
    verdict: &str,
    request: &str,
    summary: &str,
) -> crate::harness::ext::CliOutput {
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
            "--summary",
            summary,
            "--request",
            request,
        ],
    )
}

fn record_part_ok(
    dir: &Path,
    task: &str,
    reviewer: &str,
    verdict: &str,
    request: &str,
    summary: &str,
) -> serde_json::Value {
    let output = record_part(dir, task, reviewer, verdict, request, summary);
    assert!(
        output.status.success(),
        "{verdict} {request}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    json(output)
}

#[cfg(windows)]
#[test]
fn windows_review_record_refuses_only_an_actual_repair() {
    for (verdict, edited, expected) in [
        ("PASS", false, "pass"),
        ("FAIL", false, "fail"),
        ("PASS", true, "pass_repair_refused"),
    ] {
        let root = temp_root();
        let dir = root.path();
        seed_reviewable_project(dir);
        let assigned = json(successful(
            dir,
            &[
                "review",
                "assign",
                TASK_PASS,
                "--project",
                PROJECT,
                "--actor",
                "human:operator",
                "--reviewer",
                REVIEWER_A,
                "--json",
            ],
        ));
        if edited {
            let copy = Path::new(assigned["reviewCopy"]["dir"].as_str().unwrap());
            std::fs::write(copy.join(SOURCE), "the reviewer repaired the content\n").unwrap();
        }
        let request = assigned["review_request"]["message_id"].as_str().unwrap();
        record_part_ok(
            dir,
            TASK_PASS,
            REVIEWER_A,
            verdict,
            request,
            "ordinary verdict",
        );
        let row = project_store(dir).get("tasks", TASK_PASS).unwrap().unwrap();
        let JsonValue::Array(reviews) = &row.fields["reviews"] else {
            panic!("no verdict");
        };
        let JsonValue::Object(review) = &reviews[0] else {
            panic!("bad verdict");
        };
        assert_eq!(review["outcome"], text(expected), "{review:?}");
        if edited {
            let JsonValue::String(refusal) = &review["repairRefused"] else {
                panic!("no refusal");
            };
            assert!(
                refusal.contains("reviewer repairs are not applied on Windows"),
                "{review:?}"
            );
        } else {
            assert!(!review.contains_key("repairRefused"), "{review:?}");
        }
    }
}

#[test]
fn manual_parts_reject_a_second_open_assignment_and_infer_the_earlier_request() {
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    let store = project_store(dir);
    let first = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let request = first["review_request"]["message_id"].as_str().unwrap();
    let conflict = run(
        dir,
        &[
            "review",
            "assign",
            TASK_PASS,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--reviewer",
            REVIEWER_A,
            "--part",
            "p2",
            "--area",
            "lib",
        ],
    );
    assert!(!conflict.status.success());
    assert!(
        conflict.stderr_str().contains("only one open part"),
        "{}",
        conflict.stderr_str()
    );
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(
        matches!(&task.fields["reviewParts"], JsonValue::Object(parts) if !parts.contains_key("p2"))
    );
    assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let signer = format!("agent:{REVIEWER_A}");
    let args = [
        "review",
        "record",
        TASK_PASS,
        "--project",
        PROJECT,
        "--actor",
        &signer,
        "--reviewer",
        REVIEWER_A,
        "--verdict",
        "PASS",
        "--summary",
        "docs look good",
    ];
    successful(dir, &args);
    successful(dir, &args);
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let JsonValue::Object(done) = &task.fields["reviewPartVerdicts"] else {
        panic!()
    };
    assert_eq!(done.len(), 1);
    assert!(matches!(&done["p1"], JsonValue::Object(row) if row["request"] == text(request)));
}

#[test]
fn review_parallel_parts_one_outcome() {
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    let store = project_store(dir);

    let first = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    assert_eq!(first["reason"], "review_part_assigned");
    let message = first["message"].as_str().unwrap();
    assert!(message.contains("all parts must settle"), "{message}");
    assert!(message.contains("所有分區"), "{message}");
    let first_request = first["review_request"]["message_id"].as_str().unwrap();
    let received = store.get("messages", first_request).unwrap().unwrap();
    assert!(
        matches!(&received.fields["body"],JsonValue::Object(b) if b.get("reviewArea")==Some(&text("docs")) && matches!(b.get("text"),Some(JsonValue::String(s)) if s.contains("docs")))
    );
    let first_copy = first["reviewCopy"]["dir"].as_str().unwrap().to_owned();
    assert!(!first_copy.is_empty());

    let second = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    assert_eq!(second["reason"], "review_part_assigned");
    let second_request = second["review_request"]["message_id"].as_str().unwrap();
    let second_copy = second["reviewCopy"]["dir"].as_str().unwrap().to_owned();
    assert_ne!(first_request, second_request, "distinct requests");
    assert_ne!(first_copy, second_copy, "distinct copies");
    assert!(
        Path::new(&first_copy).exists(),
        "first copy survives second assignment"
    );
    assert!(Path::new(&second_copy).exists(), "second copy exists");
    let first_run = first["review_request"]["runId"].as_str().unwrap();
    let second_run = second["review_request"]["runId"].as_str().unwrap();
    assert_ne!(first_run, second_run);

    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let parts = task.fields.get("reviewParts").expect("parts manifest");
    let JsonValue::Object(parts) = parts else {
        panic!("parts manifest must be an object: {parts:?}");
    };
    assert_eq!(parts.len(), 2);
    assert!(parts.contains_key("p1"));
    assert!(parts.contains_key("p2"));

    let pending = record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        first_request,
        "docs look good",
    );
    assert_eq!(pending["reason"], "review_parts_pending");
    let pending_message = pending["message"].as_str().unwrap();
    assert!(
        pending_message.contains("waiting for remaining"),
        "{pending_message}"
    );
    assert!(
        pending_message.contains("等待其餘分區"),
        "{pending_message}"
    );
    assert!(
        Path::new(&first_copy).exists() && Path::new(&second_copy).exists(),
        "pending parts keep every isolated copy"
    );
    let request_after = store.get("messages", first_request).unwrap().unwrap();
    assert_eq!(
        request_after.fields.get("delivery_state"),
        Some(&text("ACKNOWLEDGED")),
        "a recorded part must release its request"
    );
    store
        .insert(
            "review-part-notes",
            &wefton_state_ports::store::InsertRecord {
                id: "note-test".into(),
                fields: [
                    ("taskId".into(), text(TASK_PASS)),
                    ("part".into(), text("p1")),
                    ("text".into(), text("late observation")),
                ]
                .into(),
            },
        )
        .unwrap();
    let shown = json(successful(
        dir,
        &[
            "task",
            "show",
            TASK_PASS,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--json",
        ],
    ));
    assert!(
        shown["reviewPartNotes"]
            .as_array()
            .is_some_and(|notes| notes.iter().any(|note| note["text"] == "late observation"))
    );
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert_eq!(task.fields.get("state"), Some(&text("REPORTED")));
    assert!(
        !has_published_review(&task),
        "single part PASS must not publish a final review"
    );
    assert!(
        !task.fields.contains_key("reportDeliveries"),
        "single part PASS must not deliver"
    );
    let close_attempt = run(
        dir,
        &[
            "task",
            "close",
            TASK_PASS,
            "--actor",
            "human:operator",
            "--reason",
            "early",
        ],
    );
    assert!(!close_attempt.status.success(), "pending parts block close");

    let done = record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_B,
        "PASS",
        second_request,
        "lib look good",
    );
    assert!(
        done.get("reason") != Some(&serde_json::Value::String("review_parts_pending".into())),
        "final part settles the set"
    );
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let reviews = match task.fields.get("reviews") {
        Some(JsonValue::Array(reviews)) => reviews.clone(),
        other => panic!("final PASS must publish one review: {other:?}"),
    };
    assert_eq!(reviews.len(), 1, "one final outcome: {reviews:?}");
    let JsonValue::Object(entry) = &reviews[0] else {
        panic!("review entry must be an object");
    };
    assert_eq!(
        entry.get("verdict"),
        Some(&JsonValue::String("PASS".into()))
    );
    match entry.get("summary") {
        Some(JsonValue::String(summary)) => {
            assert!(summary.contains("p1"), "{summary}");
            assert!(summary.contains("p2"), "{summary}");
        }
        other => panic!("consolidated summary is required: {other:?}"),
    }
    successful(
        dir,
        &[
            "task",
            "close",
            TASK_PASS,
            "--actor",
            "human:operator",
            "--reason",
            "verified",
        ],
    );
    let closed = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert_eq!(closed.fields.get("state"), Some(&text("DONE")));
    assert!(
        !Path::new(&first_copy).exists() && !Path::new(&second_copy).exists(),
        "final settlement releases every part copy"
    );

    let fail_first = assign_part(dir, TASK_FAIL, REVIEWER_A, "p1", "docs");
    let fail_second = assign_part(dir, TASK_FAIL, REVIEWER_B, "p2", "lib");
    let fail_req_a = fail_first["review_request"]["message_id"].as_str().unwrap();
    let fail_req_b = fail_second["review_request"]["message_id"]
        .as_str()
        .unwrap();
    let fail_copy_a = fail_first["reviewCopy"]["dir"].as_str().unwrap().to_owned();
    let fail_copy_b = fail_second["reviewCopy"]["dir"]
        .as_str()
        .unwrap()
        .to_owned();
    let fail_pending = record_part_ok(
        dir,
        TASK_FAIL,
        REVIEWER_A,
        "FAIL",
        fail_req_a,
        "docs broken",
    );
    assert_eq!(fail_pending["reason"], "review_parts_pending");
    let task = store.get("tasks", TASK_FAIL).unwrap().unwrap();
    assert_eq!(task.fields.get("state"), Some(&text("REPORTED")));
    assert!(
        !task.fields.contains_key("reworkRound"),
        "pending FAIL must not charge a round"
    );
    record_part_ok(dir, TASK_FAIL, REVIEWER_B, "FAIL", fail_req_b, "lib broken");
    assert!(
        !Path::new(&fail_copy_a).exists() && !Path::new(&fail_copy_b).exists(),
        "consolidated FAIL releases every part copy"
    );
    let task = store.get("tasks", TASK_FAIL).unwrap().unwrap();
    assert_eq!(task.fields.get("state"), Some(&text("IN_PROGRESS")));
    assert_eq!(
        task.fields.get("reworkRound"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1))),
        "two FAILs charge exactly one round"
    );
    let reviews = match task.fields.get("reviews") {
        Some(JsonValue::Array(reviews)) => reviews.clone(),
        other => panic!("consolidated FAIL must publish one review: {other:?}"),
    };
    assert_eq!(reviews.len(), 1);
    let JsonValue::Object(entry) = &reviews[0] else {
        panic!("review entry must be an object");
    };
    assert_eq!(
        entry.get("verdict"),
        Some(&JsonValue::String("FAIL".into()))
    );
    let rework: Vec<_> = store
        .list("messages", &|_| true)
        .unwrap()
        .into_iter()
        .filter(|message| {
            message.fields.get("body").and_then(|body| match body {
                JsonValue::Object(body) => body.get("kind"),
                _ => None,
            }) == Some(&text("rework_request"))
                && message.fields.get("task_id") == Some(&text(TASK_FAIL))
        })
        .collect();
    assert_eq!(rework.len(), 1, "one consolidated rework");
}

#[cfg(windows)]
#[path = "wf_review_windows_report.rs"]
mod windows_report;

#[path = "wf_review_rotation.rs"]
mod rotation;

#[path = "wf_review_reservation.rs"]
mod reservation;

#[path = "wf_review_dispatch.rs"]
mod dispatch;

#[path = "wf_review_round4.rs"]
mod round4;

#[cfg(target_os = "linux")]
#[path = "wf_integrator_invariants.rs"]
pub(crate) mod invariants;

#[cfg(all(not(windows), feature = "test-runtime"))]
#[path = "wf_review_parts_waits.rs"]
mod waits;

#[cfg(target_os = "linux")]
#[test]
fn review_split_repairs_apply_nothing_to_worker() {
    let root = temp_root();
    let dir = root.path();
    let worktree = seed_reviewable_project(dir);
    let head = || {
        let output = wefton_testkit::git::command()
            .current_dir(&worktree)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_string()
    };
    let base = head();
    std::fs::write(worktree.join("docs/a.txt"), "docs workr\n").unwrap();
    std::fs::write(worktree.join("lib/b.txt"), "lib workr\n").unwrap();
    git_commit(&worktree, "task");
    let submitted = head();
    let store = project_store(dir);
    store
        .update("tasks", TASK_PASS, None, &mut |row| {
            row.fields.insert("assignedBase".into(), text(&base));
            row.fields.insert("tip".into(), text(&submitted));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let first = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let second = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let first_request = first["review_request"]["message_id"].as_str().unwrap();
    let second_request = second["review_request"]["message_id"].as_str().unwrap();
    let first_copy = first["reviewCopy"]["dir"].as_str().unwrap();
    let second_copy = second["reviewCopy"]["dir"].as_str().unwrap();
    std::fs::write(Path::new(first_copy).join("docs/a.txt"), "docs worker\n").unwrap();
    std::fs::write(Path::new(second_copy).join("lib/b.txt"), "lib worker\n").unwrap();
    let mod_identity = store.get("tasks", TASK_PASS).unwrap().unwrap().fields["mod"].clone();
    store
        .update("tasks", TASK_PASS, None, &mut |row| {
            row.fields.remove("mod");
            Ok(Some(row.clone()))
        })
        .unwrap();
    let refused = record_part(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        first_request,
        "repair docs\nCHECK unit: exit 0",
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("invalid task mod"));
    assert_eq!(
        std::fs::read(Path::new(first_copy).join("docs/a.txt")).unwrap(),
        b"docs worker\n"
    );
    assert_eq!(head(), submitted);
    store
        .update("tasks", TASK_PASS, None, &mut |row| {
            row.fields.insert("mod".into(), mod_identity.clone());
            Ok(Some(row.clone()))
        })
        .unwrap();
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        first_request,
        "repair docs\nCHECK unit: exit 0",
    );
    assert_eq!(head(), submitted);
    let pending = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let Some(JsonValue::Object(parts)) = pending.fields.get("reviewPartVerdicts") else {
        panic!("missing part verdicts");
    };
    let JsonValue::Object(first_verdict) = &parts["p1"] else {
        panic!("missing first verdict");
    };
    let JsonValue::Object(evidence) = &first_verdict["repairEvidence"] else {
        panic!("missing repair evidence");
    };
    let JsonValue::Object(repair) = &evidence["repair"] else {
        panic!("missing saved repair");
    };
    assert!(
        matches!(&repair["diff"], JsonValue::String(diff) if diff.contains("docs/a.txt") && diff.contains("docs worker"))
    );
    std::fs::write(Path::new(first_copy).join("docs/a.txt"), "later edit\n").unwrap();
    #[cfg(feature = "test-runtime")]
    {
        let actor = format!("agent:{REVIEWER_B}");
        let faulted = run_with_env(
            dir,
            &[
                "review",
                "record",
                TASK_PASS,
                "--project",
                PROJECT,
                "--actor",
                &actor,
                "--reviewer",
                REVIEWER_B,
                "--verdict",
                "PASS",
                "--summary",
                "repair lib\nCHECK unit: exit 0",
                "--request",
                second_request,
            ],
            &[("WEFTON_TEST_PART_AGGREGATE_FAULT", "1")],
        );
        assert!(!faulted.status.success());
        assert!(String::from_utf8_lossy(&faulted.stderr).contains("review_part_aggregate_fault"));
        let before_recovery = store.get("tasks", TASK_PASS).unwrap().unwrap();
        assert!(!has_published_review(&before_recovery));
        std::fs::remove_dir_all(first_copy).unwrap();
        std::fs::remove_dir_all(second_copy).unwrap();
    }
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_B,
        "PASS",
        second_request,
        "repair lib\nCHECK unit: exit 0",
    );
    assert_eq!(head(), submitted);
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let JsonValue::Array(reviews) = &task.fields["reviews"] else {
        panic!("missing reviews")
    };
    let JsonValue::Object(review) = &reviews[0] else {
        panic!("missing review")
    };
    let JsonValue::Object(repair) = &review["repair"] else {
        panic!("missing repair")
    };
    let JsonValue::String(diff) = &repair["diff"] else {
        panic!("missing diff")
    };
    assert!(
        diff.contains("docs/a.txt"),
        "earlier part repair missing: {diff}"
    );
    assert!(
        diff.contains("lib/b.txt"),
        "finishing part repair missing: {diff}"
    );
    let JsonValue::String(commit) = &task.fields["repairCommit"] else {
        panic!("aggregate repair commit was not published");
    };
    for (file, expected) in [
        ("docs/a.txt", "docs worker\n"),
        ("lib/b.txt", "lib worker\n"),
    ] {
        let output = wefton_testkit::git::command()
            .current_dir(&worktree)
            .args(["show", &format!("{commit}:{file}")])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
    }
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_B,
        "PASS",
        second_request,
        "repair lib\nCHECK unit: exit 0",
    );
    let replayed = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert_eq!(replayed.fields.get("repairCommit"), Some(&text(commit)));
    assert!(wefton_feature_ports::review_freshness::repair_confirmation_pending(&replayed.fields));
    // While the combined split repair awaits confirmation, replaying the other part's PASS
    // changes nothing, a FAIL for it is refused as conflicting, and another review request
    // for the same task is refused in plain words.
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        first_request,
        "repair docs\nCHECK unit: exit 0",
    );
    let after_other_pass = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert_eq!(
        after_other_pass.fields.get("repairCommit"),
        Some(&text(commit))
    );
    assert_eq!(
        after_other_pass.fields.get("reviews"),
        replayed.fields.get("reviews")
    );
    assert!(
        wefton_feature_ports::review_freshness::repair_confirmation_pending(
            &after_other_pass.fields
        )
    );
    let other_fail = record_part(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "FAIL",
        first_request,
        "late fail\nCHECK unit: exit 1",
    );
    assert!(!other_fail.status.success());
    let fail_err = String::from_utf8_lossy(&other_fail.stderr);
    assert!(
        fail_err.contains("review_parts_conflict"),
        "expected review_parts_conflict for other part FAIL while awaiting confirmation: {fail_err}"
    );
    let after_other_fail = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert_eq!(
        after_other_fail.fields.get("repairCommit"),
        Some(&text(commit))
    );
    assert_eq!(
        after_other_fail.fields.get("reviews"),
        replayed.fields.get("reviews")
    );
    assert!(
        wefton_feature_ports::review_freshness::repair_confirmation_pending(
            &after_other_fail.fields
        )
    );
    let assign_refused = run(
        dir,
        &[
            "review",
            "assign",
            TASK_PASS,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--reviewer",
            REVIEWER_A,
        ],
    );
    assert!(!assign_refused.status.success());
    let assign_err = String::from_utf8_lossy(&assign_refused.stderr);
    assert!(
        assign_err.contains("awaiting confirmation"),
        "expected plain-words confirmation refusal for review assign: {assign_err}"
    );
    let after_assign = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert_eq!(after_assign.fields.get("repairCommit"), Some(&text(commit)));
    assert_eq!(
        after_assign.fields.get("reviews"),
        replayed.fields.get("reviews")
    );
    assert!(
        wefton_feature_ports::review_freshness::repair_confirmation_pending(&after_assign.fields)
    );
    successful(
        dir,
        &[
            "review",
            "record",
            "--task",
            TASK_PASS,
            "--project",
            PROJECT,
            "--reviewer",
            REVIEWER_B,
            "--verdict",
            "PASS",
            "--summary",
            "CONFIRM",
            "--actor",
            "human:operator",
        ],
    );
    let confirmed = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(
        !wefton_feature_ports::review_freshness::repair_confirmation_pending(&confirmed.fields)
    );
    git(&worktree, &["update-ref", "refs/heads/main", commit]);
    successful(
        dir,
        &[
            "task",
            "close",
            TASK_PASS,
            "--actor",
            "human:operator",
            "--reason",
            "verified",
        ],
    );
    assert_eq!(
        std::fs::read_to_string(worktree.join("docs/a.txt")).unwrap(),
        "docs workr\n"
    );
    assert_eq!(
        std::fs::read_to_string(worktree.join("lib/b.txt")).unwrap(),
        "lib workr\n"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn review_part_repairs_on_same_line_fail_together() {
    let root = temp_root();
    let dir = root.path();
    let worktree = seed_reviewable_project(dir);
    let head = || {
        let output = wefton_testkit::git::command()
            .current_dir(&worktree)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    };
    let base = head();
    std::fs::write(worktree.join("docs/a.txt"), "docs workr\n").unwrap();
    std::fs::write(worktree.join("lib/b.txt"), "lib workr\n").unwrap();
    git_commit(&worktree, "task");
    let submitted = head();
    let store = project_store(dir);
    store
        .update("tasks", TASK_PASS, None, &mut |row| {
            row.fields.insert("assignedBase".into(), text(&base));
            row.fields.insert("tip".into(), text(&submitted));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    for (assigned, content) in [(&a, "first\n"), (&b, "second\n")] {
        let copy = Path::new(assigned["reviewCopy"]["dir"].as_str().unwrap());
        std::fs::write(copy.join("docs/a.txt"), content).unwrap();
    }
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        a["review_request"]["message_id"].as_str().unwrap(),
        "first\nCHECK unit: exit 0",
    );
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_B,
        "PASS",
        b["review_request"]["message_id"].as_str().unwrap(),
        "second\nCHECK unit: exit 0",
    );
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let JsonValue::Array(reviews) = &task.fields["reviews"] else {
        panic!("missing reviews")
    };
    let JsonValue::Object(review) = &reviews[0] else {
        panic!("missing review")
    };
    assert_eq!(review.get("verdict"), Some(&text("FAIL")));
    assert!(
        matches!(review.get("summary"), Some(JsonValue::String(s)) if s.contains("p1") && s.contains("p2") && s.contains("docs/a.txt"))
    );
    assert!(!review.contains_key("repair"));
    assert!(
        matches!(review.get("summary"), Some(JsonValue::String(s)) if s.contains("one reviewer") && s.contains("一位審查者"))
    );
    assert!(wefton_feature_ports::review_freshness::selected_pass(&task.fields).is_none());
    assert!(!task.fields.contains_key("repairCommit"));
    let JsonValue::Object(parts) = &task.fields["reviewPartVerdicts"] else {
        panic!("parts")
    };
    assert_eq!(parts.len(), 2);
    for part in parts.values() {
        let JsonValue::Object(part) = part else {
            panic!("part")
        };
        let JsonValue::Object(repair) = &part["repairEvidence"] else {
            panic!("repair evidence")
        };
        assert!(
            repair.contains_key("repair"),
            "a taken repair conflicts, not a refused proposal"
        );
        assert_eq!(part["verdict"], text("PASS"));
    }
    let fix = store.get("review_fix_loops", TASK_PASS).unwrap().unwrap();
    assert_eq!(fix.fields["status"], text("open"));
    assert_eq!(
        fix.fields["charged"],
        JsonValue::Number(JsonNumber::Unsigned(1))
    );
    assert_eq!(head(), submitted);
    assert_eq!(
        std::fs::read_to_string(worktree.join("docs/a.txt")).unwrap(),
        "docs workr\n"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn conflicting_pass_repairs_at_the_limit_tell_the_leader_once() {
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    bind(dir)
        .update("projects", PROJECT, None, &mut |row| {
            let Some(JsonValue::Object(policy)) = row.fields.get_mut("policy") else {
                panic!("missing policy")
            };
            let Some(JsonValue::Object(review)) = policy.get_mut("review") else {
                panic!("missing review policy")
            };
            review.insert(
                "max_rework_rounds".into(),
                JsonValue::Number(JsonNumber::Unsigned(0)),
            );
            Ok(None)
        })
        .unwrap();
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    for (assigned, content) in [(&a, "first\n"), (&b, "second\n")] {
        let copy = Path::new(assigned["reviewCopy"]["dir"].as_str().unwrap());
        std::fs::write(copy.join("docs/a.txt"), content).unwrap();
    }
    let first = a["reviewRequestMessageId"].as_str().unwrap();
    let last = b["reviewRequestMessageId"].as_str().unwrap();
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        first,
        "first\nCHECK unit: exit 0",
    );
    let store = project_store(dir);
    for _ in 0..2 {
        let result = record_part_ok(
            dir,
            TASK_PASS,
            REVIEWER_B,
            "PASS",
            last,
            "second\nCHECK unit: exit 0",
        );
        assert_eq!(result["recorded_review"]["verdict"], "FAIL");
        assert_eq!(result["reworkLimitReached"], true);
        let fix = store.get("review_fix_loops", TASK_PASS).unwrap().unwrap();
        assert_eq!(fix.fields["status"], text("needs_owner"));
        assert_eq!(
            fix.fields["charged"],
            JsonValue::Number(JsonNumber::Unsigned(0))
        );
        let wefton_state_ports::store::Bounded::Complete(notices) = store
            .list_bounded(
                "messages",
                &|row| {
                    matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                    if body.get("kind") == Some(&text("rework_limit")))
                },
                2,
                32,
            )
            .unwrap()
        else {
            panic!("notice scan exceeded its bound")
        };
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].fields["to"], text(LEADER));
    }
}

#[cfg(target_os = "linux")]
#[test]
fn last_part_pass_prints_rework_for_a_consolidated_fail() {
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "FAIL",
        a["reviewRequestMessageId"].as_str().unwrap(),
        "docs broken",
    );
    let out = record_part(
        dir,
        TASK_PASS,
        REVIEWER_B,
        "PASS",
        b["reviewRequestMessageId"].as_str().unwrap(),
        "lib ok",
    );
    assert!(out.status.success(), "{}", out.stderr_str());
    let said = out.stderr_str();
    assert_eq!(json(out)["recorded_review"]["verdict"], "FAIL");
    assert!(
        said.contains(&format!("next: wefton task report {TASK_PASS}")),
        "{said}"
    );
    assert!(!said.contains("next: wefton review verify"), "{said}");
}

#[cfg(target_os = "linux")]
#[test]
fn review_three_parts_publish_all_repairs() {
    const THIRD: &str = "agent_0000000000000000000000000000bb0c";
    let root = temp_root();
    let dir = root.path();
    let worktree = seed_reviewable_project(dir);
    let head = || {
        let out = wefton_testkit::git::command()
            .current_dir(&worktree)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let base = head();
    for (path, content) in [
        ("docs/a.txt", "docs workr\n"),
        ("lib/b.txt", "lib workr\n"),
        (SOURCE, "workr\n"),
    ] {
        std::fs::write(worktree.join(path), content).unwrap();
    }
    git_commit(&worktree, "task");
    let submitted = head();
    let store = project_store(dir);
    let agent = store.get("agents", REVIEWER_B).unwrap().unwrap();
    store
        .insert(
            "agents",
            &wefton_state_ports::store::InsertRecord {
                id: THIRD.into(),
                fields: agent.fields,
            },
        )
        .unwrap();
    store
        .update("tasks", TASK_PASS, None, &mut |row| {
            row.fields.insert("assignedBase".into(), text(&base));
            row.fields.insert("tip".into(), text(&submitted));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let c = assign_part(dir, TASK_PASS, THIRD, "p3", "work");
    for (assigned, path, content) in [
        (&a, "docs/a.txt", "docs worker\n"),
        (&b, "lib/b.txt", "lib worker\n"),
        (&c, SOURCE, "worker\n"),
    ] {
        std::fs::write(
            Path::new(assigned["reviewCopy"]["dir"].as_str().unwrap()).join(path),
            content,
        )
        .unwrap();
    }
    for (assigned, reviewer) in [(&a, REVIEWER_A), (&b, REVIEWER_B), (&c, THIRD)] {
        record_part_ok(
            dir,
            TASK_PASS,
            reviewer,
            "PASS",
            assigned["review_request"]["message_id"].as_str().unwrap(),
            "repair\nCHECK unit: exit 0",
        );
    }
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let JsonValue::String(commit) = &task.fields["repairCommit"] else {
        panic!("no aggregate commit")
    };
    for (path, expected) in [
        ("docs/a.txt", "docs worker\n"),
        ("lib/b.txt", "lib worker\n"),
        (SOURCE, "worker\n"),
    ] {
        let out = wefton_testkit::git::command()
            .current_dir(&worktree)
            .args(["show", &format!("{commit}:{path}")])
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(String::from_utf8(out.stdout).unwrap(), expected);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn review_part_repair_that_no_longer_applies_fails() {
    let root = temp_root();
    let dir = root.path();
    let worktree = seed_reviewable_project(dir);
    let head = || {
        let out = wefton_testkit::git::command()
            .current_dir(&worktree)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let base = head();
    std::fs::write(worktree.join("docs/a.txt"), "docs workr\n").unwrap();
    std::fs::write(worktree.join("lib/b.txt"), "lib workr\n").unwrap();
    git_commit(&worktree, "task");
    let submitted = head();
    let store = project_store(dir);
    store
        .update("tasks", TASK_PASS, None, &mut |row| {
            row.fields.insert("assignedBase".into(), text(&base));
            row.fields.insert("tip".into(), text(&submitted));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    for (assigned, path, content) in [
        (&a, "docs/a.txt", "docs worker\n"),
        (&b, "lib/b.txt", "lib worker\n"),
    ] {
        std::fs::write(
            Path::new(assigned["reviewCopy"]["dir"].as_str().unwrap()).join(path),
            content,
        )
        .unwrap();
    }
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        a["review_request"]["message_id"].as_str().unwrap(),
        "repair\nCHECK unit: exit 0",
    );
    store
        .update("tasks", TASK_PASS, None, &mut |row| {
            let JsonValue::Object(parts) = row.fields.get_mut("reviewPartVerdicts").unwrap() else {
                panic!()
            };
            let JsonValue::Object(first) = parts.get_mut("p1").unwrap() else {
                panic!()
            };
            let JsonValue::Object(evidence) = first.get_mut("repairEvidence").unwrap() else {
                panic!()
            };
            let JsonValue::Object(repair) = evidence.get_mut("repair").unwrap() else {
                panic!()
            };
            let JsonValue::String(diff) = repair.get("diff").unwrap() else {
                panic!()
            };
            let diff = diff.replace("-docs workr", "-does not match");
            repair.insert(
                "diffSha256".into(),
                text(&wefton_foundation::sha256_hex(diff.as_bytes())),
            );
            repair.insert("diff".into(), text(&diff));
            Ok(Some(row.clone()))
        })
        .unwrap();
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_B,
        "PASS",
        b["review_request"]["message_id"].as_str().unwrap(),
        "repair\nCHECK unit: exit 0",
    );
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let JsonValue::Array(reviews) = &task.fields["reviews"] else {
        panic!()
    };
    let JsonValue::Object(review) = &reviews[0] else {
        panic!()
    };
    assert_eq!(review.get("verdict"), Some(&text("FAIL")));
    assert!(
        matches!(review.get("summary"), Some(JsonValue::String(s)) if s.contains("p1") && s.contains("p2") && s.contains("docs/a.txt"))
    );
    assert!(!review.contains_key("repair"));
    assert!(
        matches!(review.get("summary"), Some(JsonValue::String(s)) if s.contains("one reviewer") && s.contains("一位審查者"))
    );
    assert!(wefton_feature_ports::review_freshness::selected_pass(&task.fields).is_none());
    assert_eq!(head(), submitted);
}

#[test]
fn revised_part_verdict_counts_while_another_part_is_pending() {
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let ra = a["review_request"]["message_id"].as_str().unwrap();
    let rb = b["review_request"]["message_id"].as_str().unwrap();
    record_part_ok(dir, TASK_PASS, REVIEWER_A, "PASS", ra, "docs initially ok");
    record_part_ok(dir, TASK_PASS, REVIEWER_A, "FAIL", ra, "docs need rework");
    record_part_ok(dir, TASK_PASS, REVIEWER_B, "PASS", rb, "lib ok");
    let task = project_store(dir).get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(has_published_review(&task));
    let JsonValue::Array(reviews) = &task.fields["reviews"] else {
        panic!("reviews")
    };
    let JsonValue::Object(review) = reviews.last().unwrap() else {
        panic!("review")
    };
    assert_eq!(review.get("verdict"), Some(&text("FAIL")));
}

#[cfg(target_os = "linux")]
#[test]
fn rvq_probe_one_export_failure_wedges_split_review() {
    use std::os::unix::fs::PermissionsExt;
    let root = temp_root();
    let dir = root.path();
    let worktree = seed_reviewable_project(dir);
    let head = || {
        let o = wefton_testkit::git::command()
            .current_dir(&worktree)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        String::from_utf8(o.stdout).unwrap().trim().to_owned()
    };
    let base = head();
    std::fs::write(worktree.join("docs/a.txt"), "docs workr\n").unwrap();
    std::fs::write(worktree.join("lib/b.txt"), "lib workr\n").unwrap();
    git_commit(&worktree, "task");
    let submitted = head();
    let store = project_store(dir);
    store
        .update("tasks", TASK_PASS, None, &mut |row| {
            row.fields.insert("assignedBase".into(), text(&base));
            row.fields.insert("tip".into(), text(&submitted));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let ra = a["review_request"]["message_id"].as_str().unwrap();
    let rb = b["review_request"]["message_id"].as_str().unwrap();
    let file = Path::new(a["reviewCopy"]["dir"].as_str().unwrap()).join("docs/a.txt");
    std::fs::write(&file, "docs fixed\n").unwrap();
    let original_permissions = std::fs::metadata(&file).unwrap().permissions();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        ra,
        "docs\nCHECK unit: exit 0",
    );
    let pending = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let JsonValue::Object(parts) = &pending.fields["reviewPartVerdicts"] else {
        panic!("parts")
    };
    let JsonValue::Object(part) = &parts["p1"] else {
        panic!("part")
    };
    assert!(!part.contains_key("repairEvidence"));
    std::fs::set_permissions(&file, original_permissions).unwrap();
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_B,
        "PASS",
        rb,
        "lib\nCHECK unit: exit 0",
    );
    let t = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(
        has_published_review(&t),
        "part export should be retried and joined: {:?}",
        t.fields.get("reviewPartVerdicts")
    );
    let JsonValue::Array(reviews) = &t.fields["reviews"] else {
        panic!("reviews")
    };
    let JsonValue::Object(review) = &reviews[0] else {
        panic!("review")
    };
    let Some(JsonValue::Object(repair)) = review.get("repair") else {
        panic!("missing repair: {review:?}")
    };
    assert!(matches!(&repair["diff"], JsonValue::String(diff) if diff.contains("docs fixed")));
}

#[cfg(target_os = "linux")]
#[test]
fn failed_part_export_does_not_block_a_fail_verdict() {
    use std::os::unix::fs::PermissionsExt;
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let ra = a["review_request"]["message_id"].as_str().unwrap();
    let rb = b["review_request"]["message_id"].as_str().unwrap();
    let file = Path::new(a["reviewCopy"]["dir"].as_str().unwrap()).join("docs/a.txt");
    std::fs::write(&file, "docs fixed\n").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        ra,
        "docs\nCHECK unit: exit 0",
    );
    record_part_ok(dir, TASK_PASS, REVIEWER_B, "FAIL", rb, "lib broken");
    let task = project_store(dir).get("tasks", TASK_PASS).unwrap().unwrap();
    let JsonValue::Array(reviews) = &task.fields["reviews"] else {
        panic!("reviews")
    };
    assert!(
        matches!(&reviews[0], JsonValue::Object(review) if review.get("verdict") == Some(&text("FAIL")))
    );
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn runner_retries_split_join_after_verdict_commit_fault() {
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let ra = a["review_request"]["message_id"].as_str().unwrap();
    let rb = b["review_request"]["message_id"].as_str().unwrap();
    record_part_ok(dir, TASK_PASS, REVIEWER_A, "PASS", ra, "docs ok");
    let actor = format!("agent:{REVIEWER_B}");
    let out = run_with_env(
        dir,
        &[
            "review",
            "record",
            TASK_PASS,
            "--project",
            PROJECT,
            "--actor",
            &actor,
            "--reviewer",
            REVIEWER_B,
            "--verdict",
            "PASS",
            "--summary",
            "lib ok",
            "--request",
            rb,
        ],
        &[("WEFTON_TEST_PART_AGGREGATE_FAULT", "1")],
    );
    assert!(!out.status.success());
    let store = project_store(dir);
    assert!(!has_published_review(
        &store.get("tasks", TASK_PASS).unwrap().unwrap()
    ));
    successful(
        dir,
        &[
            "runner",
            "run",
            "--once",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
        ],
    );
    let first = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(
        has_published_review(&first),
        "runner must retry the committed split join"
    );
    successful(
        dir,
        &[
            "runner",
            "run",
            "--once",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
        ],
    );
    let second = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert_eq!(first.fields.get("reviews"), second.fields.get("reviews"));
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
fn assign_single(dir: &Path, task: &str, reviewer: &str) -> serde_json::Value {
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

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
fn record_single_ok(dir: &Path, task: &str, reviewer: &str, verdict: &str, request: &str) {
    let signer = format!("agent:{reviewer}");
    let output = run(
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
    );
    assert!(
        output.status.success(),
        "{verdict} {request}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

/// The loop row in the shape an earlier version left when it stopped between
/// the recorded verdict and its loop. Mirrors the n01 recovery rig.
#[cfg(all(target_os = "linux", feature = "test-runtime"))]
fn half_record_task(dir: &Path, task: &str, reviewer: &str, verdict: &str) {
    crate::harness::review_loop::seed_runner_evidence(&project_store(dir), task, 1, 2);
    let assigned = assign_single(dir, task, reviewer);
    let request = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_owned();
    record_single_ok(dir, task, reviewer, verdict, &request);
    let store = project_store(dir);
    let review_id = match store
        .get("tasks", task)
        .unwrap()
        .unwrap()
        .fields
        .get("reviews")
    {
        Some(JsonValue::Array(reviews)) => reviews
            .iter()
            .filter_map(|entry| match entry {
                JsonValue::Object(entry) => match (entry.get("id"), entry.get("reviewerAgentId")) {
                    (Some(JsonValue::String(id)), Some(JsonValue::String(agent)))
                        if agent == reviewer =>
                    {
                        Some(id.clone())
                    }
                    _ => None,
                },
                _ => None,
            })
            .next()
            .unwrap(),
        other => panic!("task reviews must be an array, got {other:?}"),
    };
    let fail = verdict == "FAIL";
    let leftover = [
        ("kind", text(if fail { "fail" } else { "pass" })),
        ("reviewId", text(&review_id)),
        (
            "cycle",
            JsonValue::Number(JsonNumber::Unsigned(u64::from(fail))),
        ),
        ("seat", text(AUTHOR)),
        ("ownerEpoch", JsonValue::Number(JsonNumber::Unsigned(0))),
        (
            "round",
            JsonValue::Number(JsonNumber::Unsigned(u64::from(fail))),
        ),
        ("base", JsonValue::Number(JsonNumber::Unsigned(0))),
    ];
    let empty = || JsonValue::Object(Default::default());
    store
        .update("review_fix_loops", task, None, &mut |row| {
            row.fields.insert("syncPending".into(), text(&review_id));
            row.fields.insert(
                "pendingLeftover".into(),
                JsonValue::Object(
                    leftover
                        .iter()
                        .map(|(key, value)| ((*key).to_string(), value.clone()))
                        .collect(),
                ),
            );
            row.fields.insert("status".into(), text("open"));
            row.fields
                .insert("charged".into(), JsonValue::Number(JsonNumber::Unsigned(0)));
            row.fields.insert("dispatches".into(), empty());
            row.fields.insert("verdicts".into(), empty());
            row.fields.insert("next_round".into(), JsonValue::Null);
            for key in ["verdict_due_ms", "verdict_round", "repair_due_ms"] {
                row.fields.remove(key);
            }
            Ok(Some(row.clone()))
        })
        .unwrap();
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn busyzero_r2_pending_work_defers_per_task_and_finishes() {
    // BOTH recovery scans (the split-review join scan and the
    // half-recorded scan) read on the normal budget, and a busy review
    // lock puts off only the single task, to be tried again next round.
    // The meeting is structural: another thread holds the review lock for
    // the whole call, so every per-task write answers busy deterministically.
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    // A pending split-review join on TASK_PASS: verdicts committed, the
    // aggregate join faulted before publishing.
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let ra = a["review_request"]["message_id"].as_str().unwrap();
    let rb = b["review_request"]["message_id"].as_str().unwrap();
    record_part_ok(dir, TASK_PASS, REVIEWER_A, "PASS", ra, "docs ok");
    let actor = format!("agent:{REVIEWER_B}");
    let out = run_with_env(
        dir,
        &[
            "review",
            "record",
            TASK_PASS,
            "--project",
            PROJECT,
            "--actor",
            &actor,
            "--reviewer",
            REVIEWER_B,
            "--verdict",
            "PASS",
            "--summary",
            "lib ok",
            "--request",
            rb,
        ],
        &[("WEFTON_TEST_PART_AGGREGATE_FAULT", "1")],
    );
    assert!(!out.status.success());
    // A half-recorded review on TASK_FAIL.
    half_record_task(dir, TASK_FAIL, REVIEWER_A, "PASS");
    let store = project_store(dir);
    assert!(!has_published_review(
        &store.get("tasks", TASK_PASS).unwrap().unwrap()
    ));
    assert!(
        store
            .get("review_fix_loops", TASK_FAIL)
            .unwrap()
            .unwrap()
            .fields
            .contains_key("syncPending")
    );
    drop(store);
    // Another thread holds the review lock: a lock knows its own holder.
    let (release, wait) = std::sync::mpsc::channel::<()>();
    let (taken, ready) = std::sync::mpsc::channel::<()>();
    let folder = dir.to_path_buf();
    let holder = std::thread::spawn(move || {
        let held = project_store(&folder)
            .acquire_file_lock(
                &PathBuf::from(format!("locks/review-{PROJECT}.lock")),
                &wefton_state_ports::store::default_lock_options(),
            )
            .unwrap();
        taken.send(()).unwrap();
        wait.recv().unwrap();
        held.release().unwrap();
    });
    ready
        .recv_timeout(std::time::Duration::from_secs(60))
        .unwrap();
    let set = invariants::services(dir, PROJECT);
    let handles = set.handles();
    let started = std::time::Instant::now();
    let under_lock =
        wefton_feature_ports::review::ReviewService::finish_half_recorded(&*handles, PROJECT);
    let spent = started.elapsed();
    assert!(
        under_lock.is_ok(),
        "busy locks must defer, not fail: {:?}",
        under_lock.err()
    );
    assert!(
        spent < std::time::Duration::from_secs(60),
        "a busy review lock must not stall the round: {spent:?}"
    );
    // Both still pending, nothing half done, and both deferrals counted.
    let attempts = |task: &str| {
        project_store(dir)
            .get("review-recovery-deferrals", task)
            .unwrap()
            .expect("deferral is counted while busy")
    };
    let store = project_store(dir);
    assert!(!has_published_review(
        &store.get("tasks", TASK_PASS).unwrap().unwrap()
    ));
    assert!(
        store
            .get("review_fix_loops", TASK_FAIL)
            .unwrap()
            .unwrap()
            .fields
            .contains_key("syncPending")
    );
    drop(store);
    for (task, kind) in [(TASK_PASS, "part-join"), (TASK_FAIL, "half-recorded")] {
        let row = attempts(task);
        assert_eq!(
            row.fields.get("kind").and_then(|kind| match kind {
                JsonValue::String(kind) => Some(kind.as_str()),
                _ => None,
            }),
            Some(kind),
            "deferral kind: {task}"
        );
        assert!(
            matches!(row.fields.get("attempts"), Some(JsonValue::Number(n)) if n.as_u64() == Some(1)),
            "first deferral is counted once: {task}: {row:?}"
        );
        assert!(
            !row.fields.contains_key("blocked"),
            "not blocked after one deferral: {task}"
        );
    }
    // Nine more rounds: both reach ten in a row and are named once each.
    for round in 2..=10 {
        wefton_feature_ports::review::ReviewService::finish_half_recorded(&*handles, PROJECT)
            .unwrap_or_else(|error| panic!("round {round} must defer, not fail: {error:?}"));
    }
    for task in [TASK_PASS, TASK_FAIL] {
        let row = attempts(task);
        assert!(
            matches!(row.fields.get("attempts"), Some(JsonValue::Number(n)) if n.as_u64() == Some(10)),
            "ten in a row: {task}: {row:?}"
        );
        assert_eq!(
            row.fields.get("blocked"),
            Some(&JsonValue::Bool(true)),
            "blocked after ten: {task}"
        );
    }
    let value = json(successful(
        dir,
        &[
            "runner",
            "status",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--json",
        ],
    ));
    let blocked = value
        .get("reviewRecoveryBlocked")
        .and_then(|blocked| blocked.as_array())
        .expect("blocked recoveries are named in status JSON");
    assert_eq!(blocked.len(), 2, "both named once: {blocked:?}");
    release.send(()).unwrap();
    holder.join().unwrap();
    // The next round finishes both, exactly once.
    wefton_feature_ports::review::ReviewService::finish_half_recorded(&*handles, PROJECT)
        .expect("finish after release");
    let store = project_store(dir);
    assert!(
        has_published_review(&store.get("tasks", TASK_PASS).unwrap().unwrap()),
        "the pending split join must finish"
    );
    let loop_row = store.get("review_fix_loops", TASK_FAIL).unwrap().unwrap();
    for key in ["syncPending", "pendingLeftover"] {
        assert!(!loop_row.fields.contains_key(key), "{key}: {loop_row:?}");
    }
    assert_eq!(
        loop_row.fields.get("status"),
        Some(&text("passed")),
        "a PASS closes the loop: {loop_row:?}"
    );
    for task in [TASK_PASS, TASK_FAIL] {
        assert!(
            store
                .get("review-recovery-deferrals", task)
                .unwrap()
                .is_none(),
            "deferral count is forgotten once finished: {task}"
        );
    }
    drop(store);
    wefton_feature_ports::review::ReviewService::finish_half_recorded(&*handles, PROJECT)
        .expect("settled stays settled");
    let value = json(successful(
        dir,
        &[
            "runner",
            "status",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--json",
        ],
    ));
    assert!(
        value
            .get("reviewRecoveryBlocked")
            .is_none_or(|blocked| blocked.as_array().is_some_and(|rows| rows.is_empty())),
        "finished work leaves status: {value}"
    );
}

#[cfg(all(target_os = "linux", feature = "test-runtime"))]
#[test]
fn rvbz_writer_split() {
    // A writer holding the project
    // database during every split-join recovery attempt must not
    // suppress the warning either. Same structural meeting as
    // rvbz_writer: BEGIN IMMEDIATE is held across each whole call.
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    // A pending split-review join on TASK_PASS: verdicts committed, the
    // aggregate join faulted before publishing.
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let ra = a["review_request"]["message_id"].as_str().unwrap();
    let rb = b["review_request"]["message_id"].as_str().unwrap();
    record_part_ok(dir, TASK_PASS, REVIEWER_A, "PASS", ra, "docs ok");
    let actor = format!("agent:{REVIEWER_B}");
    let out = run_with_env(
        dir,
        &[
            "review",
            "record",
            TASK_PASS,
            "--project",
            PROJECT,
            "--actor",
            &actor,
            "--reviewer",
            REVIEWER_B,
            "--verdict",
            "PASS",
            "--summary",
            "lib ok",
            "--request",
            rb,
        ],
        &[("WEFTON_TEST_PART_AGGREGATE_FAULT", "1")],
    );
    assert!(!out.status.success());
    assert!(!has_published_review(
        &project_store(dir).get("tasks", TASK_PASS).unwrap().unwrap()
    ));
    let set = invariants::services(dir, PROJECT);
    let handles = set.handles();
    let ledger = || {
        dir.join("projects")
            .join(PROJECT)
            .join("review-recovery-deferrals.local.json")
    };
    let held =
        rusqlite::Connection::open(dir.join("projects").join(PROJECT).join("wefton.db")).unwrap();
    for round in 1..=10 {
        held.execute_batch("BEGIN IMMEDIATE").unwrap();
        wefton_feature_ports::review::ReviewService::finish_half_recorded(&*handles, PROJECT)
            .unwrap_or_else(|error| panic!("round {round} must defer, not fail: {error:?}"));
        held.execute_batch("ROLLBACK").unwrap();
        assert!(
            !has_published_review(&project_store(dir).get("tasks", TASK_PASS).unwrap().unwrap()),
            "round {round}: the join stays pending while busy"
        );
    }
    let value = json(successful(
        dir,
        &[
            "runner",
            "status",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--json",
        ],
    ));
    let blocked = value
        .get("reviewRecoveryBlocked")
        .and_then(|blocked| blocked.as_array())
        .expect("the split join is named in status JSON");
    assert_eq!(blocked.len(), 1, "named once: {blocked:?}");
    assert_eq!(blocked[0]["taskId"].as_str(), Some(TASK_PASS));
    assert_eq!(blocked[0]["kind"].as_str(), Some("part-join"));
    // The next round finishes the join, exactly once, and both counts
    // are forgotten.
    wefton_feature_ports::review::ReviewService::finish_half_recorded(&*handles, PROJECT)
        .expect("finish after release");
    let store = project_store(dir);
    assert!(
        has_published_review(&store.get("tasks", TASK_PASS).unwrap().unwrap()),
        "the pending split join must finish"
    );
    assert!(
        store
            .get("review-recovery-deferrals", TASK_PASS)
            .unwrap()
            .is_none(),
        "stored count is forgotten once finished"
    );
    drop(store);
    assert!(
        !ledger().exists(),
        "ledger count is forgotten once finished"
    );
    let value = json(successful(
        dir,
        &[
            "runner",
            "status",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--json",
        ],
    ));
    assert!(
        value
            .get("reviewRecoveryBlocked")
            .is_none_or(|blocked| blocked.as_array().is_some_and(|rows| rows.is_empty())),
        "finished work leaves status: {value}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn runner_retries_failed_export_while_other_part_is_pending() {
    use std::os::unix::fs::PermissionsExt;
    let root = temp_root();
    let dir = root.path();
    let worktree = seed_reviewable_project(dir);
    let head = || {
        let out = wefton_testkit::git::command()
            .current_dir(&worktree)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    let base = head();
    std::fs::write(worktree.join("docs/a.txt"), "docs workr\n").unwrap();
    std::fs::write(worktree.join("lib/b.txt"), "lib workr\n").unwrap();
    git_commit(&worktree, "task");
    let submitted = head();
    let store = project_store(dir);
    store
        .update("tasks", TASK_PASS, None, &mut |row| {
            row.fields.insert("assignedBase".into(), text(&base));
            row.fields.insert("tip".into(), text(&submitted));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let ra = a["review_request"]["message_id"].as_str().unwrap();
    let rb = b["review_request"]["message_id"].as_str().unwrap();
    let file = Path::new(a["reviewCopy"]["dir"].as_str().unwrap()).join("docs/a.txt");
    std::fs::write(&file, "docs fixed\n").unwrap();
    let permissions = std::fs::metadata(&file).unwrap().permissions();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        ra,
        "docs\nCHECK unit: exit 0",
    );
    std::fs::set_permissions(&file, permissions).unwrap();
    successful(
        dir,
        &[
            "runner",
            "run",
            "--once",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
        ],
    );
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let JsonValue::Object(parts) = &task.fields["reviewPartVerdicts"] else {
        panic!("parts")
    };
    let JsonValue::Object(part) = &parts["p1"] else {
        panic!("part")
    };
    let Some(JsonValue::Object(evidence)) = part.get("repairEvidence") else {
        panic!("runner did not retry export")
    };
    assert!(evidence.contains_key("repair"));
    record_part_ok(dir, TASK_PASS, REVIEWER_B, "PASS", rb, "lib ok");
    assert!(has_published_review(
        &store.get("tasks", TASK_PASS).unwrap().unwrap()
    ));
}

#[cfg(target_os = "linux")]
#[test]
fn new_worker_report_supersedes_split_with_unavailable_export() {
    use std::os::unix::fs::PermissionsExt;
    for notice_first in [false, true] {
        let root = temp_root();
        let dir = root.path();
        let worktree = seed_reviewable_project(dir);
        let branch = format!("wefton/{}/worker", &PROJECT[..16]);
        git(&worktree, &["branch", "-m", &branch]);
        let head = || {
            let out = wefton_testkit::git::command()
                .current_dir(&worktree)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap();
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        let store = project_store(dir);
        let old_tip = head();
        store
            .update("tasks", TASK_PASS, None, &mut |row| {
                row.fields.insert("tip".into(), text(&old_tip));
                Ok(Some(row.clone()))
            })
            .unwrap();
        let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
        let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
        let ra = a["review_request"]["message_id"].as_str().unwrap();
        let rb = b["review_request"]["message_id"].as_str().unwrap();
        let file = Path::new(a["reviewCopy"]["dir"].as_str().unwrap()).join("docs/a.txt");
        std::fs::write(&file, "docs fixed\n").unwrap();
        let old_mode = std::fs::metadata(&file).unwrap().permissions();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        record_part_ok(
            dir,
            TASK_PASS,
            REVIEWER_A,
            "PASS",
            ra,
            "docs\nCHECK unit: exit 0",
        );
        let _last = record_part(dir, TASK_PASS, REVIEWER_B, "PASS", rb, "lib ok");
        if notice_first {
            std::fs::remove_dir_all(
                Path::new(a["reviewCopy"]["dir"].as_str().unwrap())
                    .parent()
                    .unwrap()
                    .parent()
                    .unwrap(),
            )
            .unwrap();
            successful(dir, ONE_ROUND);
            assert_eq!(export_notices(dir).len(), 1);
        }
        std::fs::write(worktree.join("docs/a.txt"), "updated worker work\n").unwrap();
        git_commit(&worktree, "new report");
        let summary = if notice_first {
            "DONE".to_string()
        } else {
            format!("DONE tip={}", head())
        };
        let actor = format!("agent:{AUTHOR}");
        let report = run(
            dir,
            &[
                "task",
                "report",
                TASK_PASS,
                "--project",
                PROJECT,
                "--actor",
                &actor,
                "--summary",
                &summary,
            ],
        );
        std::fs::set_permissions(&file, old_mode).ok();
        assert!(
            report.status.success(),
            "new report: {}",
            String::from_utf8_lossy(&report.stderr)
        );
        let task = project_store(dir).get("tasks", TASK_PASS).unwrap().unwrap();
        assert_eq!(
            task.fields.get("reportRevision"),
            Some(&JsonValue::Number(JsonNumber::Unsigned(2)))
        );
        assert_ne!(
            task.fields.get("reviewPartsRevision"),
            task.fields.get("reportRevision")
        );
        let fresh = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
        assert_ne!(fresh["review_request"]["message_id"].as_str().unwrap(), ra);
        let fresh_b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
        let fresh_task = store.get("tasks", TASK_PASS).unwrap().unwrap();
        assert_eq!(
            fresh_task.fields.get("reviewPartsRevision"),
            fresh_task.fields.get("reportRevision")
        );
        assert!(!fresh_task.fields.contains_key("reviewExportReask"));
        record_part_ok(
            dir,
            TASK_PASS,
            REVIEWER_A,
            "PASS",
            fresh["review_request"]["message_id"].as_str().unwrap(),
            "new docs reviewed",
        );
        record_part_ok(
            dir,
            TASK_PASS,
            REVIEWER_B,
            "PASS",
            fresh_b["review_request"]["message_id"].as_str().unwrap(),
            "new lib reviewed",
        );
        assert!(has_published_review(
            &store.get("tasks", TASK_PASS).unwrap().unwrap()
        ));
        successful(
            dir,
            &[
                "task",
                "report",
                TASK_PASS,
                "--project",
                PROJECT,
                "--actor",
                &actor,
                "--summary",
                &summary,
            ],
        );
        let replayed = store.get("tasks", TASK_PASS).unwrap().unwrap();
        assert_eq!(
            replayed.fields.get("reportRevision"),
            Some(&JsonValue::Number(JsonNumber::Unsigned(2)))
        );
    }
}

#[cfg(target_os = "linux")]
#[test]
fn missing_part_copy_asks_again_and_notifies_leader_once() {
    use std::os::unix::fs::PermissionsExt;
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let ra = a["review_request"]["message_id"].as_str().unwrap();
    let rb = b["review_request"]["message_id"].as_str().unwrap();
    let copy = Path::new(a["reviewCopy"]["dir"].as_str().unwrap());
    let file = copy.join("docs/a.txt");
    std::fs::write(&file, "docs fixed\n").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        ra,
        "docs\nCHECK unit: exit 0",
    );
    let root_copy = copy.parent().unwrap().parent().unwrap();
    std::fs::remove_dir_all(root_copy).unwrap();
    for _ in 0..2 {
        successful(
            dir,
            &[
                "runner",
                "run",
                "--once",
                "--project",
                PROJECT,
                "--actor",
                "human:operator",
            ],
        );
    }
    let store = project_store(dir);
    let messages = store.list("messages", &|row| matches!(row.fields.get("body"), Some(JsonValue::Object(body)) if body.get("kind") == Some(&text("review_repair_unavailable")))).unwrap();
    assert_eq!(messages.len(), 1, "leader must be notified once");
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        ra,
        "docs\nCHECK unit: exit 0",
    );
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    assert!(
        !matches!(task.fields.get("reviewPartVerdicts"), Some(JsonValue::Object(parts)) if parts.contains_key("p1")),
        "replaying the old verdict must not undo the re-review handoff"
    );
    let JsonValue::Object(parts) = &task.fields["reviewParts"] else {
        panic!("parts")
    };
    let JsonValue::Object(other) = &parts["p2"] else {
        panic!("other part")
    };
    assert_eq!(other.get("request"), Some(&text(rb)));
    let reassigned = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let new_request = reassigned["review_request"]["message_id"].as_str().unwrap();
    assert_ne!(new_request, ra);
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        new_request,
        "docs reviewed again",
    );
    record_part_ok(dir, TASK_PASS, REVIEWER_B, "PASS", rb, "lib ok");
    assert!(has_published_review(
        &store.get("tasks", TASK_PASS).unwrap().unwrap()
    ));
}

#[cfg(target_os = "linux")]
#[test]
fn three_export_failures_reask_only_that_part() {
    use std::os::unix::fs::PermissionsExt;
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let ra = a["review_request"]["message_id"].as_str().unwrap();
    let rb = b["review_request"]["message_id"].as_str().unwrap();
    let file = Path::new(a["reviewCopy"]["dir"].as_str().unwrap()).join("docs/a.txt");
    std::fs::write(&file, "docs fixed\n").unwrap();
    let permissions = std::fs::metadata(&file).unwrap().permissions();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        ra,
        "docs\nCHECK unit: exit 0",
    );
    let first = project_store(dir).get("tasks", TASK_PASS).unwrap().unwrap();
    let JsonValue::Object(initial) = &first.fields["reviewExportAttempts"] else {
        panic!("attempts")
    };
    assert_eq!(
        initial.get("p1"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(1)))
    );
    assert!(!first.fields.contains_key("reviewExportReask"));
    record_part_ok(dir, TASK_PASS, REVIEWER_B, "PASS", rb, "lib ok");
    for _ in 0..3 {
        successful(
            dir,
            &[
                "runner",
                "run",
                "--once",
                "--project",
                PROJECT,
                "--actor",
                "human:operator",
            ],
        );
    }
    std::fs::set_permissions(&file, permissions).ok();
    let store = project_store(dir);
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let JsonValue::Object(attempts) = &task.fields["reviewExportAttempts"] else {
        panic!("attempts")
    };
    assert_eq!(
        attempts.get("p1"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(3)))
    );
    let JsonValue::Object(waiting) = &task.fields["reviewExportReask"] else {
        panic!("waiting")
    };
    assert_eq!(waiting.len(), 1);
    assert!(waiting.contains_key("p1"));
    let JsonValue::Object(parts) = &task.fields["reviewParts"] else {
        panic!("parts")
    };
    assert!(matches!(&parts["p2"], JsonValue::Object(p) if p.get("request") == Some(&text(rb))));
    let JsonValue::Object(verdicts) = &task.fields["reviewPartVerdicts"] else {
        panic!("verdicts")
    };
    assert!(
        matches!(&verdicts["p2"], JsonValue::Object(v) if v.get("verdict") == Some(&text("PASS")))
    );
    let notices = store.list("messages", &|row| matches!(row.fields.get("body"), Some(JsonValue::Object(body)) if body.get("kind") == Some(&text("review_repair_unavailable")))).unwrap();
    assert_eq!(notices.len(), 1);
}

#[cfg(target_os = "linux")]
#[test]
fn missing_copy_automatically_requeues_only_the_failed_part() {
    use std::os::unix::fs::PermissionsExt;
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    successful(
        dir,
        &[
            "leader",
            "acquire",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--agent",
            LEADER,
        ],
    );
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let ra = a["review_request"]["message_id"].as_str().unwrap();
    let rb = b["review_request"]["message_id"].as_str().unwrap();
    let copy = Path::new(a["reviewCopy"]["dir"].as_str().unwrap());
    let file = copy.join("docs/a.txt");
    std::fs::write(&file, "docs fixed\n").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        ra,
        "docs\nCHECK unit: exit 0",
    );
    let root_copy = copy.parent().unwrap().parent().unwrap();
    std::fs::remove_dir_all(root_copy).unwrap();
    for round in 0..4 {
        successful(
            dir,
            &[
                "runner",
                "run",
                "--once",
                "--project",
                PROJECT,
                "--actor",
                "human:operator",
            ],
        );
        if round == 1 {
            let store = project_store(dir);
            assert!(
                store.get("review-rotation-pending", ra).unwrap().is_some(),
                "notice and rotation handoff must survive a runner restart"
            );
        }
    }
    let store = project_store(dir);
    let messages = store.list("messages", &|row| matches!(row.fields.get("body"), Some(JsonValue::Object(body)) if body.get("kind") == Some(&text("review_repair_unavailable")))).unwrap();
    assert_eq!(messages.len(), 1, "leader must be notified once");
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let JsonValue::Object(parts) = &task.fields["reviewParts"] else {
        panic!("parts")
    };
    let JsonValue::Object(other) = &parts["p2"] else {
        panic!("other part")
    };
    assert_eq!(other.get("request"), Some(&text(rb)));
    let JsonValue::Object(fresh) = &parts["p1"] else {
        panic!("part")
    };
    let Some(JsonValue::String(new_request)) = fresh.get("request") else {
        panic!("request")
    };
    assert_ne!(
        new_request, ra,
        "runner must ask the part again with a fresh request"
    );
    let requests = store
        .list("messages", &|row| row.id == *new_request)
        .unwrap();
    assert_eq!(requests.len(), 1);
    assert!(
        matches!(task.fields.get("reviewPreviousPartVerdicts"), Some(JsonValue::Object(prior)) if prior.contains_key("p1"))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn reviewer_can_correct_verdict_after_missing_copy_is_noticed() {
    use std::os::unix::fs::PermissionsExt;
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let ra = a["review_request"]["message_id"].as_str().unwrap();
    let rb = b["review_request"]["message_id"].as_str().unwrap();
    let copy = Path::new(a["reviewCopy"]["dir"].as_str().unwrap());
    let file = copy.join("docs/a.txt");
    std::fs::write(&file, "docs fixed\n").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        ra,
        "docs\nCHECK unit: exit 0",
    );
    let root_copy = copy.parent().unwrap().parent().unwrap();
    std::fs::remove_dir_all(root_copy).unwrap();
    for _ in 0..2 {
        successful(
            dir,
            &[
                "runner",
                "run",
                "--once",
                "--project",
                PROJECT,
                "--actor",
                "human:operator",
            ],
        );
    }
    let store = project_store(dir);
    let messages = store.list("messages", &|row| matches!(row.fields.get("body"), Some(JsonValue::Object(body)) if body.get("kind") == Some(&text("review_repair_unavailable")))).unwrap();
    assert_eq!(messages.len(), 1, "leader must be notified once");
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let JsonValue::Object(parts) = &task.fields["reviewParts"] else {
        panic!("parts")
    };
    let JsonValue::Object(other) = &parts["p2"] else {
        panic!("other part")
    };
    assert_eq!(other.get("request"), Some(&text(rb)));
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "FAIL",
        ra,
        "docs broken on second look",
    );
    record_part_ok(dir, TASK_PASS, REVIEWER_B, "PASS", rb, "lib ok");
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let JsonValue::Array(reviews) = &task.fields["reviews"] else {
        panic!("reviews")
    };
    assert!(
        matches!(&reviews[0], JsonValue::Object(review) if review.get("verdict") == Some(&text("FAIL")))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn force_close_cancels_despite_unavailable_part_export() {
    use std::os::unix::fs::PermissionsExt;
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let _b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let request = a["review_request"]["message_id"].as_str().unwrap();
    let file = Path::new(a["reviewCopy"]["dir"].as_str().unwrap()).join("docs/a.txt");
    std::fs::write(&file, "docs fixed\n").unwrap();
    let permissions = std::fs::metadata(&file).unwrap().permissions();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        request,
        "docs\nCHECK unit: exit 0",
    );
    let out = run(
        dir,
        &[
            "task",
            "close",
            TASK_PASS,
            "--project",
            PROJECT,
            "--force",
            "--actor",
            "human:operator",
        ],
    );
    std::fs::set_permissions(&file, permissions).ok();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let task = project_store(dir).get("tasks", TASK_PASS).unwrap().unwrap();
    assert_eq!(task.fields.get("state"), Some(&text("CANCELLED")));
}

#[cfg(target_os = "linux")]
#[test]
fn corrected_verdict_gets_a_distinct_reask_episode() {
    use std::os::unix::fs::PermissionsExt;
    let root = temp_root();
    let dir = root.path();
    seed_reviewable_project(dir);
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", "docs");
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let ra = a["review_request"]["message_id"].as_str().unwrap();
    let rb = b["review_request"]["message_id"].as_str().unwrap();
    let file = Path::new(a["reviewCopy"]["dir"].as_str().unwrap()).join("docs/a.txt");
    std::fs::write(&file, "docs fixed\n").unwrap();
    let permissions = std::fs::metadata(&file).unwrap().permissions();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        ra,
        "docs\nCHECK unit: exit 0",
    );
    for _ in 0..3 {
        successful(
            dir,
            &[
                "runner",
                "run",
                "--once",
                "--project",
                PROJECT,
                "--actor",
                "human:operator",
            ],
        );
    }
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        ra,
        "docs corrected\nCHECK unit: exit 0",
    );
    for _ in 0..3 {
        successful(
            dir,
            &[
                "runner",
                "run",
                "--once",
                "--project",
                PROJECT,
                "--actor",
                "human:operator",
            ],
        );
    }
    std::fs::set_permissions(&file, permissions).ok();
    let store = project_store(dir);
    let notices = store.list("messages", &|row| matches!(row.fields.get("body"), Some(JsonValue::Object(body)) if body.get("kind") == Some(&text("review_repair_unavailable")))).unwrap();
    assert_eq!(notices.len(), 2, "each distinct verdict needs one notice");
    let task = store.get("tasks", TASK_PASS).unwrap().unwrap();
    let JsonValue::Object(parts) = &task.fields["reviewParts"] else {
        panic!("parts")
    };
    assert!(matches!(&parts["p2"], JsonValue::Object(p) if p.get("request") == Some(&text(rb))));
}

/// Two parts; the repair of part p1 cannot be read. Returns both requests and
/// the copy of p1.
#[cfg(target_os = "linux")]
fn unreadable_first_part(dir: &Path, area: &str) -> (String, String, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    seed_reviewable_project(dir);
    let a = assign_part(dir, TASK_PASS, REVIEWER_A, "p1", area);
    let b = assign_part(dir, TASK_PASS, REVIEWER_B, "p2", "lib");
    let copy = PathBuf::from(a["reviewCopy"]["dir"].as_str().unwrap());
    let file = copy.join("docs/a.txt");
    std::fs::write(&file, "docs fixed\n").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    (
        a["review_request"]["message_id"].as_str().unwrap().into(),
        b["review_request"]["message_id"].as_str().unwrap().into(),
        copy,
    )
}

#[cfg(target_os = "linux")]
#[test]
fn part_verdict_replayed_before_the_reask_notice_succeeds() {
    let root = temp_root();
    let dir = root.path();
    let (ra, rb, _copy) = unreadable_first_part(dir, "docs");
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        &ra,
        "docs\nCHECK unit: exit 0",
    );
    record_part_ok(dir, TASK_PASS, REVIEWER_B, "PASS", &rb, "lib ok");
    record_part_ok(dir, TASK_PASS, REVIEWER_B, "PASS", &rb, "lib ok");
}

/// Words of a printed POSIX command line: single quotes group, `\'` is a quote.
#[cfg(target_os = "linux")]
fn printed_words(line: &str) -> Vec<String> {
    let (mut words, mut word, mut quoted, mut open) = (Vec::new(), String::new(), false, false);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => (quoted, open) = (!quoted, true),
            '\\' if !quoted => word.extend(chars.next()),
            ' ' if !quoted => {
                if open || !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                open = false;
            }
            other => word.push(other),
        }
    }
    if open || !word.is_empty() {
        words.push(word);
    }
    words
}

#[cfg(target_os = "linux")]
fn export_notices(dir: &Path) -> Vec<String> {
    project_store(dir)
        .list("messages", &|row| matches!(row.fields.get("body"), Some(JsonValue::Object(body)) if body.get("kind") == Some(&text("review_repair_unavailable"))))
        .unwrap()
        .iter()
        .filter_map(|row| match row.fields.get("body") {
            Some(JsonValue::Object(body)) => match body.get("text") {
                Some(JsonValue::String(said)) => Some(said.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

#[cfg(target_os = "linux")]
const ONE_ROUND: &[&str] = &[
    "runner",
    "run",
    "--once",
    "--project",
    PROJECT,
    "--actor",
    "human:operator",
];

#[cfg(target_os = "linux")]
#[test]
fn part_reask_notice_command_runs_as_printed() {
    let root = temp_root();
    let dir = root.path();
    let (ra, _rb, copy) = unreadable_first_part(dir, "docs and notes");
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        &ra,
        "docs\nCHECK unit: exit 0",
    );
    std::fs::remove_dir_all(copy.parent().unwrap().parent().unwrap()).unwrap();
    successful(dir, ONE_ROUND);
    let said = export_notices(dir).remove(0);
    let words = printed_words(
        &said
            .split('`')
            .nth(1)
            .unwrap()
            .replace("<agent>", REVIEWER_A),
    );
    let args: Vec<&str> = words.iter().skip(1).map(String::as_str).collect();
    // The leader the notice went to takes the lease, as before any command.
    successful(
        dir,
        &[
            "leader",
            "acquire",
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--agent",
            LEADER,
        ],
    );
    successful(dir, &args);
}

#[cfg(target_os = "linux")]
#[test]
fn part_reask_reaches_the_leader_after_the_reviewer_retired() {
    let root = temp_root();
    let dir = root.path();
    let (ra, rb, _copy) = unreadable_first_part(dir, "docs");
    record_part_ok(dir, TASK_PASS, REVIEWER_B, "PASS", &rb, "lib ok");
    record_part_ok(
        dir,
        TASK_PASS,
        REVIEWER_A,
        "PASS",
        &ra,
        "docs\nCHECK unit: exit 0",
    );
    successful(
        dir,
        &[
            "agent",
            "retire",
            REVIEWER_A,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
        ],
    );
    for _ in 0..3 {
        let output = run(dir, ONE_ROUND);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains("audit_key_collision"), "{stderr}");
    }
    assert_eq!(export_notices(dir).len(), 1, "the leader is told once");
}
