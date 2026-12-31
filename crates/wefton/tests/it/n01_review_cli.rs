//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;
use crate::harness::review_loop::*;

use std::path::Path;
use std::time::Duration;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::StorePort;
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

const PROJECT: &str = "project_00000000000000000000000000000021";
const TASK: &str = "task_00000000000000000000000000000022";
const AUTHOR: &str = "agent_00000000000000000000000000000023";
const REVIEWER: &str = "agent_00000000000000000000000000000024";
const LEADER: &str = "agent_00000000000000000000000000000025";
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

fn run(root: &Path, args: &[&str]) -> harness::ext::CliOutput {
    harness::ext::run_wefton(root, args)
}

/// Like [`run`], but the child sees a fake home under the data dir, so
/// presence-based sign-in (Copilot's login file) is the fixture's own.
fn run_home(root: &Path, args: &[&str]) -> harness::ext::CliOutput {
    harness::ext::run_wefton_with_home(root, args, &root.join("home"))
}

fn successful_home(root: &Path, args: &[&str]) -> harness::ext::CliOutput {
    let output = run_home(root, args);
    assert!(
        output.status.success(),
        "command failed: {args:?}\n{}",
        output.stderr_str()
    );
    output
}

/// A signed-in Copilot: the presence file the sign-in check reads.
fn seed_copilot_presence(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let logins = dir.join("logins");
    let vendor = logins.join("github.copilot");
    std::fs::create_dir_all(&vendor).unwrap();
    for folder in [&logins, &vendor] {
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let fixture = vendor.join("config.json");
    std::fs::write(&fixture, "{}").unwrap();
    std::fs::set_permissions(fixture, std::fs::Permissions::from_mode(0o600)).unwrap();
}

fn git(worktree: &Path, args: &[&str]) {
    let status = wefton_testkit::git::command()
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
            "user.email=n01@example.invalid",
            "-c",
            "user.name=n01",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            message,
        ],
    );
}

fn successful(root: &Path, args: &[&str]) -> harness::ext::CliOutput {
    let output = run(root, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn json(output: harness::ext::CliOutput) -> serde_json::Value {
    serde_json::from_slice(&output.stdout).unwrap()
}

fn seed_runner_evidence(store: &FileStore, revision: u64, exit: i32) {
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
        .update("tasks", TASK, None, &mut |task| {
            task.fields.extend(fields.clone());
            Ok(Some(task.clone()))
        })
        .unwrap();
}

fn assert_runner_request(store: &FileStore, id: &str, revision: u64, exit: i32, summary: &str) {
    let row = store.get("messages", id).unwrap().unwrap();
    let body: serde_json::Value = serde_json::from_str(
        &wefton_storage::st_audit_log::canonical_json(&row.fields["body"]),
    )
    .unwrap();
    let checks = &body["runnerChecks"];
    let expected = serde_json::json!([{
        "name": "n01-sh-check",
        "argv": ["sh", "-n", SOURCE],
        "exitCode": exit,
        "logSha256": revision.to_string().repeat(64),
        "sourceHash": (revision + 2).to_string().repeat(64)
    }]);
    assert_eq!(body["reportRevision"], revision);
    assert_eq!(body["reportSummary"], summary);
    assert_eq!(checks, &expected);
    let prompt = body["text"].as_str().unwrap();
    for part in [
        summary,
        "n01-sh-check",
        &format!(r#""exitCode":{exit}"#),
        &revision.to_string().repeat(64),
        &(revision + 2).to_string().repeat(64),
        "VERDICT PASS: <reason>",
    ] {
        assert!(prompt.contains(part), "{part}: {prompt}");
    }
    assert!(!prompt.contains("forged-check"));
    assert!(!prompt.contains("runner log should not enter the prompt"));
}

fn review_fail_repair_rereview_and_human_close() -> Root {
    review_flow("worker", None)
}

/// Writes settings that name a program into a worker's repository.
fn plant_programs(worktree: &Path, marker: &Path) {
    let run = format!("sh -c 'echo ran > {}; cat'", marker.display());
    for (key, value) in [
        ("filter.planted.clean", run.as_str()),
        ("diff.planted.textconv", run.as_str()),
        ("diff.external", run.as_str()),
        ("core.fsmonitor", run.as_str()),
    ] {
        git(worktree, &["config", key, value]);
    }
    std::fs::create_dir_all(worktree.join(".git/info")).unwrap();
    std::fs::write(
        worktree.join(".git/info/attributes"),
        "* filter=planted diff=planted\n",
    )
    .unwrap();
}

/// The whole flow with the worker's folder at `relative` inside the data folder. With
/// `marker`, the worker's repository names programs that must never run on the host.
fn review_flow(relative: &str, marker: Option<&Path>) -> Root {
    let root = temp_root();
    let dir = root.path();
    let worktree = dir.join(relative);
    std::fs::create_dir_all(&worktree).unwrap();
    let nothing_ran = |at: &str| {
        if let Some(marker) = marker {
            assert!(
                !marker.exists(),
                "{at}: a program named by the copy ran on the host"
            );
        }
    };
    std::fs::write(worktree.join(SOURCE), "initial").unwrap();
    git(
        &worktree,
        &[
            "init",
            "-b",
            &harness::git_repo::worker_branch(PROJECT, "worker"),
        ],
    );
    git_commit(&worktree, "initial");
    git(&worktree, &["branch", "main"]);
    if let Some(marker) = marker {
        plant_programs(&worktree, marker);
    }
    put(
        &bind(dir),
        "projects",
        PROJECT,
        [
            ("repo", text(worktree.to_str().unwrap())),
            // Run-count assertions need a quiet runner: opt out of auto-start.
            (
                "policy",
                JsonValue::Object(
                    [
                        (
                            "review".into(),
                            JsonValue::Object([("diversity".into(), text("off"))].into()),
                        ),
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
                    ]
                    .into(),
                ),
            ),
        ],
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
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
            ("mod", wefton_mods::core::builtin_selection().to_json()),
        ],
    );

    seed_runner_evidence(&store, 1, 2);
    let assign = [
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
    ];
    let mut unknown = assign;
    unknown[2] = "task_00000000000000000000000000000000";
    assert!(!run(dir, &unknown).status.success());
    let mut refused = assign;
    refused[8] = AUTHOR;
    assert!(!run(dir, &refused).status.success());
    assert!(store.list("runs", &|_| true).unwrap().is_empty());

    let assigned = successful(dir, &assign);
    let said = String::from_utf8_lossy(&assigned.stderr).into_owned();
    assert!(said.contains("use the same vendor"), "{said}");
    let first = json(assigned);
    nothing_ran("review assign");
    assert_eq!(first["independence"], "same_vendor");
    let first_request = first["review_request"]["message_id"].as_str().unwrap();
    assert_runner_request(&store, first_request, 1, 2, "original report");
    let first_run = first["review_request"]["runId"]
        .as_str()
        .expect("assign must return the bound run");
    assert!(!first_run.is_empty());
    let first_copy = Path::new(first["reviewCopy"]["dir"].as_str().unwrap());
    assert_eq!(
        std::fs::read_to_string(first_copy.join(SOURCE)).unwrap(),
        "initial"
    );
    assert!(!first_copy.join(".git").exists());
    let duplicate = json(successful(dir, &assign));
    assert!(duplicate.get("review_request").is_none());
    assert_eq!(duplicate["runId"], first_run);
    // The packet names the same next step with or without --json, so a
    // caller that reads stdout only (MCP) gets it too.
    let plain = json(successful(dir, &assign[..assign.len() - 1]));
    for receipt in [&first, &duplicate, &plain] {
        let next = receipt["next"].as_str().unwrap();
        assert!(next.starts_with(&format!("wefton wait --project {PROJECT} --actor human:operator --agent {REVIEWER} --for run --since ")), "{next}");
        assert!(next.contains("--timeout 540"), "{next}");
    }
    assert_eq!(store.list("messages", &|_| true).unwrap().len(), 1);
    let runs = store.list("runs", &|_| true).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].fields["runId"], text(first_run));
    assert_eq!(runs[0].fields["requestMessageId"], text(first_request));
    assert_eq!(runs[0].fields["status"], text("queued"));

    let signer = format!("agent:{REVIEWER}");
    let author = format!("agent:{AUTHOR}");
    let record = |actor, verdict, request| {
        [
            "review",
            "record",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            actor,
            "--reviewer",
            REVIEWER,
            "--verdict",
            verdict,
            "--request",
            request,
        ]
    };
    let rejected = run(dir, &record(author.as_str(), "FAIL", first_request));
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("review_signer_mismatch"));
    let fail_args = record(signer.as_str(), "FAIL", first_request);
    let failed = json(successful(dir, &fail_args));
    assert_eq!(failed["state"], "IN_PROGRESS");
    assert_eq!(failed["reworkRound"], 1);
    assert!(!first_copy.exists());
    successful(dir, &fail_args);
    let messages = store.list("messages", &|_| true).unwrap();
    assert_eq!(messages.len(), 2);
    assert!(messages.iter().any(|message| {
        matches!(message.fields.get("body"), Some(JsonValue::Object(body))
            if body.get("kind") == Some(&text("rework_request")))
    }));

    std::fs::write(worktree.join(SOURCE), "corrected").unwrap();
    git_commit(&worktree, "corrected");
    let summary = harness::git_repo::worker_report(&worktree, TASK, "corrected the file");
    // The test's own git calls above read the settings; only wefton's calls are judged.
    if let Some(marker) = marker {
        let _ = std::fs::remove_file(marker);
        let refused = run(
            dir,
            &[
                "task",
                "report",
                TASK,
                "--actor",
                &author,
                "--summary",
                &summary,
            ],
        );
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(
            !refused.status.success(),
            "task report must refuse planted filter: {stderr}"
        );
        assert!(
            stderr.contains("git_driver_refused")
                && stderr.contains("filter.planted.clean")
                && stderr.contains("work.txt"),
            "refusal must name reason, filter, and path: {stderr}"
        );
        assert!(
            !marker.exists(),
            "task report: a program named by the copy ran on the host"
        );
        return root;
    }
    let repaired = json(successful(
        dir,
        &[
            "task",
            "report",
            TASK,
            "--actor",
            &author,
            "--summary",
            &summary,
        ],
    ));
    assert_eq!(repaired["reportRevision"], 2);
    assert!(repaired["independence"].is_null());
    seed_runner_evidence(&store, 2, 0);
    store
        .update("agents", REVIEWER, None, &mut |reviewer| {
            reviewer
                .fields
                .insert("modelId".into(), text("gpt-5.6-terra"));
            Ok(Some(reviewer.clone()))
        })
        .unwrap();
    nothing_ran("record and report");
    let fresh = json(successful(dir, &assign));
    nothing_ran("second review assign");
    let second_request = fresh["review_request"]["message_id"].as_str().unwrap();
    assert_runner_request(&store, second_request, 2, 0, &summary);
    assert_ne!(first_request, second_request);
    let second_run = fresh["review_request"]["runId"].as_str().unwrap();
    assert_ne!(first_run, second_run);
    let rows = store
        .list("runs", &|row| {
            row.fields.get("runId") == Some(&text(second_run))
        })
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].fields["requestMessageId"], text(second_request));
    assert_eq!(rows[0].fields["status"], text("queued"));
    let fresh_message = store.get("messages", second_request).unwrap().unwrap();
    assert_eq!(fresh_message.fields["contextPolicy"], text("fresh"));
    let fresh_copy = Path::new(fresh["reviewCopy"]["dir"].as_str().unwrap());
    assert_eq!(
        std::fs::read_to_string(fresh_copy.join(SOURCE)).unwrap(),
        "corrected"
    );
    let stale = run(dir, &record(signer.as_str(), "PASS", first_request));
    assert!(!stale.status.success());
    let stderr = String::from_utf8_lossy(&stale.stderr);
    assert!(stderr.contains("review_request_stale"), "{stderr}");
    let passed = json(successful(
        dir,
        &record(signer.as_str(), "PASS", second_request),
    ));
    assert_eq!(passed["reviews"][0]["verdict"], "PASS");
    assert_eq!(passed["independence"], "same_vendor");
    assert_eq!(passed["reviews"][0]["independence"], "same_vendor");
    let pass_id = passed["reviews"][0]["id"].as_str().unwrap();
    assert!(!fresh_copy.exists());
    git(&worktree, &["update-ref", "refs/heads/main", "HEAD"]);

    successful(
        dir,
        &[
            "task",
            "close",
            TASK,
            "--actor",
            "human:operator",
            "--reason",
            "verified",
        ],
    );
    let closed = store.get("tasks", TASK).unwrap().unwrap();
    assert_eq!(closed.fields["state"], text("DONE"));
    assert_eq!(
        closed.fields["closeNote"],
        text(&format!(
            "closed by human:operator after review {pass_id} passed"
        ))
    );
    let verdicts = store.list("review_records", &|_| true).unwrap();
    assert_eq!(verdicts.len(), 2);
    assert!(
        verdicts
            .iter()
            .all(|row| row.fields["independence"] == text("same_vendor"))
    );
    assert_eq!(store.list("quality_events", &|_| true).unwrap().len(), 2);
    let audit = std::fs::read_to_string(dir.join("audit.log")).unwrap();
    let events: Vec<serde_json::Value> = audit
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(events.iter().any(|event| {
        event["action"] == "task.review"
            && event["actor"] == signer
            && event["data"]["reviewId"] == pass_id
            && event["data"]["independence"] == "same_vendor"
            && event["hash"].is_string()
    }));
    assert!(events.iter().any(|event| {
        event["action"] == "task.close"
            && event["actor"] == "human:operator"
            && event["data"]["reviewId"] == pass_id
    }));
    // The completed run anchors its ledger at close, so live verification
    // works without a manual export first.
    let anchors = store.list("ledger-anchors", &|_| true).unwrap();
    assert_eq!(anchors.len(), 1, "close must append one ledger anchor");
    assert_eq!(anchors[0].fields["task_id"], text(TASK));
    let verified = run(
        dir,
        &[
            "review",
            "ledger",
            "verify",
            "--project",
            PROJECT,
            "--task",
            TASK,
        ],
    );
    assert!(
        verified.status.success()
            && String::from_utf8_lossy(&verified.stdout).contains("chain intact"),
        "completed run must verify live: status={} out={} err={}",
        verified.status,
        String::from_utf8_lossy(&verified.stdout),
        verified.stderr_str()
    );
    drop(store);
    root
}

fn temp_root() -> Root {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    Root(dir)
}
#[test]
fn installed_assign_review() {
    let root = temp_root();
    let output = run(
        root.path(),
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
        ],
    );
    assert!(!output.status.success());
    assert!(
        !output
            .stderr_str()
            .contains("service slot Review is not bound"),
        "{}",
        output.stderr_str()
    );
    review_fail_repair_rereview_and_human_close();
}

#[test]
fn installed_record_review() {
    let root = temp_root();
    let output = run(
        root.path(),
        &[
            "review",
            "record",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--reviewer",
            REVIEWER,
            "--verdict",
            "PASS",
            "--request",
            "missing",
        ],
    );
    assert!(!output.status.success());
    assert!(
        !output
            .stderr_str()
            .contains("service slot Review is not bound"),
        "{}",
        output.stderr_str()
    );
    review_fail_repair_rereview_and_human_close();
}

#[test]
fn installed_close_reviewed_task() {
    let root = temp_root();
    let output = run(
        root.path(),
        &[
            "task",
            "close",
            TASK,
            "--actor",
            "human:operator",
            "--reason",
            "verified",
        ],
    );
    assert!(!output.status.success());
    assert!(
        !output
            .stderr_str()
            .contains("service slot Review is not bound"),
        "{}",
        output.stderr_str()
    );
    review_fail_repair_rereview_and_human_close();
}

#[test]
fn review_assign_copies_committed_content_only() {
    let root = temp_root();
    let dir = root.path();
    let worktree = dir.join("worker");
    std::fs::create_dir(&worktree).unwrap();
    std::fs::write(worktree.join(SOURCE), "base").unwrap();
    git(&worktree, &["init", "-b", "main"]);
    git_commit(&worktree, "base");
    std::fs::write(worktree.join(SOURCE), "uncommitted").unwrap();
    std::fs::write(worktree.join("untracked.txt"), "untracked").unwrap();
    // No background runner: a CLI child that queues work must not start a
    // detached runner that outlives the test's temp dir.
    put(
        &bind(dir),
        "projects",
        PROJECT,
        [(
            "policy",
            JsonValue::Object(
                [
                    (
                        "review".into(),
                        JsonValue::Object([("diversity".into(), text("off"))].into()),
                    ),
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
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
            ("mod", wefton_mods::core::builtin_selection().to_json()),
        ],
    );
    seed_runner_evidence(&store, 1, 2);
    let assigned = json(successful(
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
    ));
    let copy = Path::new(
        assigned["reviewCopy"]["dir"]
            .as_str()
            .expect("assigned review copy"),
    );
    assert_eq!(
        std::fs::read_to_string(copy.join(SOURCE)).expect("copy holds the commit"),
        "base"
    );
    assert!(
        !copy.join("untracked.txt").exists(),
        "untracked file must not be copied"
    );
    assert!(!copy.join(".git").exists());
}

fn export_run(dir: &Path, out: &Path, json_output: bool) -> harness::ext::CliOutput {
    let mut args = vec![
        "review",
        "ledger",
        "export",
        "--project",
        PROJECT,
        "--task",
        TASK,
        "--out",
        out.to_str().unwrap(),
    ];
    if json_output {
        args.push("--json");
    }
    run(dir, &args)
}

fn verify_live(dir: &Path) -> harness::ext::CliOutput {
    run(
        dir,
        &[
            "review",
            "ledger",
            "verify",
            "--project",
            PROJECT,
            "--task",
            TASK,
        ],
    )
}

#[test]
fn completed_run_export_refuses_after_an_unchained_field_is_edited() {
    let root = review_fail_repair_rereview_and_human_close();
    let dir = root.path();
    let store = bind(&dir.join("projects").join(PROJECT));
    let anchors = || store.list("ledger-anchors", &|_| true).unwrap().len();
    assert_eq!(anchors(), 1, "the close sealed the run once");
    // The task's assignee is collected into the ledger but is not a chained
    // row: edit it after completion, then export through the real command.
    store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("assignee".into(), text(LEADER));
            Ok(None)
        })
        .unwrap();
    let out = dir.join("run-after-edit.json");
    for attempt in 0..2 {
        let export = export_run(dir, &out, false);
        let stdout = String::from_utf8_lossy(&export.stdout).to_string();
        assert!(
            !export.status.success(),
            "attempt {attempt}: an edited completed run was exported: {stdout}"
        );
        assert_eq!(stdout.lines().count(), 1, "one refusal line: {stdout}");
        assert!(
            stdout.contains("changed after it was completed and sealed")
                && stdout.contains(" / ")
                && stdout.contains("封存後遭到變更"),
            "the refusal names the tamper in both languages: {stdout}"
        );
        assert!(!out.exists(), "a refused export wrote a bundle");
        assert_eq!(anchors(), 1, "a refused export appended an anchor");
        let verified = verify_live(dir);
        assert!(
            !verified.status.success(),
            "attempt {attempt}: live verification passed after the edit: {}",
            String::from_utf8_lossy(&verified.stdout)
        );
    }
}

#[test]
fn completed_run_export_is_the_sealed_snapshot_and_appends_no_anchor() {
    let root = review_fail_repair_rereview_and_human_close();
    let dir = root.path();
    let store = bind(&dir.join("projects").join(PROJECT));
    let anchor = store.list("ledger-anchors", &|_| true).unwrap();
    assert_eq!(anchor.len(), 1);
    let out = dir.join("run.json");
    for _ in 0..2 {
        let export = export_run(dir, &out, false);
        let stdout = String::from_utf8_lossy(&export.stdout).to_string();
        assert!(export.status.success(), "{stdout} {}", export.stderr_str());
        assert!(
            stdout.contains("not chained when written") && stdout.contains("寫入時未納入鏈結"),
            "{stdout}"
        );
        assert!(
            stdout.contains("(sealed at completion)") && stdout.contains("完成時已封存"),
            "{stdout}"
        );
        assert_eq!(
            store.list("ledger-anchors", &|_| true).unwrap().len(),
            1,
            "export appended an anchor after completion"
        );
        let bundle: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
        assert_eq!(bundle["sealed"], true);
        assert_eq!(
            JsonValue::String(bundle["tip"].as_str().unwrap().to_string()),
            anchor[0].fields["tip"],
            "the exported bundle is the snapshot sealed at completion"
        );
    }
    let checked = run(
        dir,
        &[
            "review",
            "ledger",
            "verify",
            "--bundle",
            out.to_str().unwrap(),
            "--project",
            PROJECT,
            "--task",
            TASK,
        ],
    );
    assert!(
        checked.status.success(),
        "the exported bundle verifies against the completion seal: {} {}",
        String::from_utf8_lossy(&checked.stdout),
        checked.stderr_str()
    );
    assert!(
        checked.stdout_str().contains("not chained when written"),
        "{}",
        checked.stdout_str()
    );
    let live = verify_live(dir);
    assert!(live.status.success());
    assert!(
        live.stdout_str().contains("not chained when written"),
        "{}",
        live.stdout_str()
    );
    let verified_json = json(verify_bundle(dir, &out, TASK));
    assert_eq!(
        verified_json["not_chained_at_write"],
        serde_json::json!(["tasks", "messages", "agents"])
    );
    let exported_json = json(export_run(dir, &out, true));
    assert_eq!(
        exported_json["not_chained_at_write"],
        serde_json::json!(["tasks", "messages", "agents"])
    );
    let standalone = run(
        dir,
        &[
            "review",
            "ledger",
            "verify",
            "--bundle",
            out.to_str().unwrap(),
            "--json",
        ],
    );
    assert!(standalone.status.success(), "{}", standalone.stderr_str());
    assert_eq!(
        json(standalone)["not_chained_at_write"],
        serde_json::json!(["tasks", "messages", "agents"])
    );
    let live_json = run(
        dir,
        &[
            "review",
            "ledger",
            "verify",
            "--project",
            PROJECT,
            "--task",
            TASK,
            "--json",
        ],
    );
    assert!(live_json.status.success(), "{}", live_json.stderr_str());
    assert_eq!(
        json(live_json)["not_chained_at_write"],
        serde_json::json!(["tasks", "messages", "agents"])
    );
}

#[test]
fn export_states_turn_evidence_not_recorded_without_attributing_it() {
    let root = temp_root();
    let dir = root.path();
    put(
        &bind(dir),
        "projects",
        PROJECT,
        [(
            "policy",
            JsonValue::Object(
                [(
                    "review".into(),
                    JsonValue::Object([("diversity".into(), text("off"))].into()),
                )]
                .into(),
            ),
        )],
    );
    let store = bind(&dir.join("projects").join(PROJECT));
    put(
        &store,
        "tasks",
        TASK,
        [
            ("projectId", text(PROJECT)),
            ("assignee", text(AUTHOR)),
            ("state", text("ASSIGNED")),
            ("description", text("open work")),
        ],
    );
    // Two turns whose task list was truncated before a task was recorded:
    // they cannot be tied to any run.
    for turn in ["turn_a", "turn_b"] {
        put(
            &store,
            "host-run-records",
            turn,
            [
                ("kind", text("native-rpc")),
                ("action", text("send_turn")),
                ("projectId", text(PROJECT)),
                ("agentId", text(AUTHOR)),
                ("runId", text("run_1")),
                ("turnId", text(turn)),
                ("taskIds", JsonValue::Array(Vec::new())),
                ("taskIdsTotal", JsonValue::Number(JsonNumber::Unsigned(100))),
                ("truncated", JsonValue::Bool(true)),
            ],
        );
    }
    let out = dir.join("open.json");
    let export = export_run(dir, &out, false);
    let stdout = String::from_utf8_lossy(&export.stdout).to_string();
    assert!(export.status.success(), "{stdout} {}", export.stderr_str());
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    assert!(
        stdout.contains("(open - not sealed)")
            && stdout.contains("Turn evidence not recorded: 2 turn record(s)")
            && stdout.contains("回合證據未記錄"),
        "{stdout}"
    );
    let bundle: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(bundle["sealed"], false);
    let records = bundle["records"].as_array().unwrap();
    assert!(
        records.iter().all(|record| record["kind"] != "turn"),
        "a dropped turn was attributed to this run"
    );
    let gaps: Vec<&serde_json::Value> = records
        .iter()
        .filter(|record| record["kind"] == "turn_not_recorded")
        .collect();
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0]["body"]["observed"], "turn_evidence_not_recorded");
    assert_eq!(gaps[0]["body"]["count"], 2);
    for attributed in ["task_id", "task_ids", "agent_id", "turn_id", "run_id"] {
        assert!(gaps[0]["body"].get(attributed).is_none(), "{attributed}");
    }
    let machine = json(export_run(dir, &out, true));
    assert_eq!(machine["turns_not_recorded"], 2);
    assert_eq!(machine["sealed"], false);
    assert!(
        store.list("ledger-anchors", &|_| true).unwrap().is_empty(),
        "an open export sealed the run"
    );
}

#[test]
fn export_and_verify_refuse_a_turn_row_that_is_not_linked_in_the_chain() {
    let root = temp_root();
    let dir = root.path();
    put(
        &bind(dir),
        "projects",
        PROJECT,
        [(
            "policy",
            JsonValue::Object(
                [(
                    "review".into(),
                    JsonValue::Object([("diversity".into(), text("off"))].into()),
                )]
                .into(),
            ),
        )],
    );
    let store = bind(&dir.join("projects").join(PROJECT));
    put(
        &store,
        "tasks",
        TASK,
        [
            ("projectId", text(PROJECT)),
            ("assignee", text(AUTHOR)),
            ("state", text("ASSIGNED")),
            ("description", text("open work")),
        ],
    );
    // A turn row that names this run but was stored without a chain link.
    put(
        &store,
        "host-run-records",
        "turn_forged",
        [
            ("kind", text("native-rpc")),
            ("action", text("send_turn")),
            ("projectId", text(PROJECT)),
            ("agentId", text(AUTHOR)),
            ("runId", text("run_1")),
            ("turnId", text("turn_forged")),
            ("taskId", text(TASK)),
            ("taskIds", JsonValue::Array(vec![text(TASK)])),
        ],
    );
    let out = dir.join("refused.json");
    let export = export_run(dir, &out, false);
    let stdout = String::from_utf8_lossy(&export.stdout).to_string();
    assert!(!export.status.success(), "{stdout}");
    assert_eq!(stdout.lines().count(), 1, "{stdout}");
    assert!(
        stdout.contains("a run record is not linked in the run's chain")
            && stdout.contains("wefton review ledger query --task")
            && !stdout.contains("host-run-records/turn_forged"),
        "{stdout}"
    );
    assert!(!out.exists(), "a refused export wrote a bundle");
    let verify = verify_live(dir);
    let stdout = String::from_utf8_lossy(&verify.stdout).to_string();
    assert!(!verify.status.success(), "{stdout}");
    assert!(
        stdout.contains("a run record is not linked in the run's chain")
            && stdout.contains("wefton review ledger query --task")
            && !stdout.contains("host-run-records/turn_forged"),
        "{stdout}"
    );
    assert!(
        store.list("ledger-anchors", &|_| true).unwrap().is_empty(),
        "a refused run was sealed"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn real_iso_gittrust_review_assign_and_record_run_nothing_from_the_copy() {
    let outside = tempfile::tempdir().unwrap();
    let marker = outside.path().join("marker");
    let relative = format!("worktrees/{PROJECT}/worker");
    let _root = review_flow(&relative, Some(&marker));
    assert!(
        !marker.exists(),
        "a program named by the copy ran on the host"
    );
}

#[test]
fn bundle_check_against_the_seal_refuses_a_broken_chain() {
    let root = review_fail_repair_rereview_and_human_close();
    let dir = root.path();
    let out = dir.join("run.json");
    assert!(export_run(dir, &out, false).status.success());
    let store = bind(&dir.join("projects").join(PROJECT));
    let entry = store
        .list("ledger-chain", &|row| row.fields.contains_key("row_hash"))
        .unwrap()
        .remove(0);
    store
        .update("ledger-chain", &entry.id, Some(entry.version), &mut |row| {
            row.fields.insert("row_hash".into(), text("forged"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let checked = run(
        dir,
        &[
            "review",
            "ledger",
            "verify",
            "--bundle",
            out.to_str().unwrap(),
            "--project",
            PROJECT,
            "--task",
            TASK,
        ],
    );
    assert!(
        !checked.status.success(),
        "a bundle verified against a broken chain: {}",
        String::from_utf8_lossy(&checked.stdout)
    );
}

const CROSS: &str = "agent_00000000000000000000000000000026";

/// Rig with an unknown-vendor reviewer (Copilot with an automatic
/// model) next to a known cross-vendor reviewer.
fn unknown_vendor_rig(require: bool) -> Root {
    let root = temp_root();
    let dir = root.path();
    let worktree = dir.join("worker");
    std::fs::create_dir(&worktree).unwrap();
    std::fs::write(worktree.join(SOURCE), "initial").unwrap();
    git(
        &worktree,
        &[
            "init",
            "-b",
            &harness::git_repo::worker_branch(PROJECT, "worker"),
        ],
    );
    git_commit(&worktree, "initial");
    git(&worktree, &["branch", "main"]);
    let mut policy_fields: Vec<(String, JsonValue)> = Vec::new();
    // Without the requirement the named reviewer stays: an unset setting
    // would hand the review to the other vendor's seat.
    let diversity = if require { "require" } else { "off" };
    policy_fields.push((
        "review".into(),
        JsonValue::Object([("diversity".into(), text(diversity))].into()),
    ));
    put(
        &bind(dir),
        "projects",
        PROJECT,
        [
            ("repo", text(worktree.to_str().unwrap())),
            (
                "policy",
                JsonValue::Object(policy_fields.into_iter().collect()),
            ),
        ],
    );
    let catalog = ["gpt-5.6-terra", "gpt-5.6-sol", "grok-4.7"].map(|model| {
        let cli = if model.starts_with("grok") {
            "xai.grok"
        } else {
            "openai.codex"
        };
        JsonValue::Object(
            [
                ("model".into(), text(model)),
                ("cli".into(), text(cli)),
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
    for (id, role, runtime, model) in [
        (AUTHOR, "worker", "openai.codex", "gpt-5.6-terra"),
        (REVIEWER, "reviewer", "github.copilot", "auto"),
        (CROSS, "reviewer", "xai.grok", "grok-4.7"),
        (LEADER, "leader", "openai.codex", "gpt-5.6-terra"),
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
                ("runtimePluginId", text(runtime)),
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
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
            ("mod", wefton_mods::core::builtin_selection().to_json()),
        ],
    );
    seed_runner_evidence(&store, 1, 2);
    root
}

fn assign_args<'a>(task: &'a str, reviewer: &'a str) -> [&'a str; 9] {
    [
        "review",
        "assign",
        task,
        "--project",
        PROJECT,
        "--actor",
        "human:operator",
        "--reviewer",
        reviewer,
    ]
}

/// Through the installed command: under `require`, assigning a
/// reviewer whose vendor is unknown hands the review to the free
/// known cross-vendor seat instead (line 1), visibly: the task names
/// the cross-vendor reviewer. A known cross-vendor reviewer still
/// assigns directly.
#[test]
fn installed_assign_unknown_vendor_reviewer_substitutes_cross() {
    let root = unknown_vendor_rig(true);
    let dir = root.path();
    seed_copilot_presence(dir);
    let output = run_home(dir, &assign_args(TASK, REVIEWER));
    assert!(
        output.status.success(),
        "a free cross-vendor seat must take the review: {}",
        output.stderr_str()
    );
    let task = bind(&dir.join("projects").join(PROJECT))
        .get("tasks", TASK)
        .unwrap()
        .unwrap();
    assert_eq!(
        task.fields.get("reviewerAgentId"),
        Some(&text(CROSS)),
        "the known cross-vendor seat takes it: {task:?}"
    );
    let root = unknown_vendor_rig(true);
    let dir = root.path();
    seed_copilot_presence(dir);
    let output = run_home(dir, &assign_args(TASK, CROSS));
    assert!(
        output.status.success(),
        "a known cross-vendor reviewer must assign: {}",
        output.stderr_str()
    );
}

/// Through the installed command: under `require` with no known
/// cross-vendor seat, assigning a reviewer whose vendor is unknown
/// holds the review with its reason, and the wait names the agent,
/// says that its vendor is not known, and gives the command that sets
/// a model or picks another reviewer.
#[test]
fn installed_assign_unknown_vendor_reviewer_held_without_cross() {
    let root = unknown_vendor_rig(true);
    let dir = root.path();
    seed_copilot_presence(dir);
    bind(&dir.join("projects").join(PROJECT))
        .update("agents", CROSS, None, &mut |row| {
            row.fields.insert("status".into(), text("RETIRED"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let output = run_home(dir, &assign_args(TASK, REVIEWER));
    assert!(!output.status.success(), "unknown vendor was assigned");
    let text = output.stdout_str() + &output.stderr_str();
    assert!(
        text.contains(REVIEWER),
        "the wait must name the agent: {text}"
    );
    assert!(
        text.contains("no known vendor") && text.contains("供應商不明"),
        "the wait must say the vendor is not known, in both languages: {text}"
    );
    assert!(
        text.contains("wefton agent set-model") && text.contains("wefton review assign"),
        "the wait must give the fixing commands: {text}"
    );
    assert!(
        text.contains("review_waits_for_other_vendor"),
        "the wait keeps its reason: {text}"
    );
}

/// Through the installed command: a review taken before the project
/// required diversity is refused at record time once the reviewer's
/// vendor is unknown, with the same naming message.
#[test]
fn installed_record_unknown_vendor_reviewer_is_refused() {
    let root = unknown_vendor_rig(false);
    let dir = root.path();
    seed_copilot_presence(dir);
    let assigned = json(successful_home(dir, &assign_args(TASK, REVIEWER)));
    let request = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    bind(dir)
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert(
                "policy".into(),
                JsonValue::Object(
                    [(
                        "review".into(),
                        JsonValue::Object([("diversity".into(), text("require"))].into()),
                    )]
                    .into(),
                ),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    let output = run_home(
        dir,
        &[
            "review",
            "record",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            &format!("agent:{REVIEWER}"),
            "--reviewer",
            REVIEWER,
            "--verdict",
            "FAIL",
            "--request",
            &request,
            "--summary",
            "needs work",
        ],
    );
    assert!(!output.status.success(), "unknown vendor was recorded");
    let text = output.stdout_str() + &output.stderr_str();
    assert!(
        text.contains(REVIEWER),
        "the refusal must name the agent: {text}"
    );
    assert!(
        text.contains("no known vendor") && text.contains("供應商不明"),
        "the refusal must say the vendor is not known, in both languages: {text}"
    );
    assert!(
        text.contains("wefton agent set-model") && text.contains("wefton review assign"),
        "the refusal must give the fixing commands: {text}"
    );
}

const TASK2: &str = "task_00000000000000000000000000000026";

fn export_task(dir: &Path, task: &str, out: &Path, json_output: bool) -> harness::ext::CliOutput {
    let mut args = vec![
        "review",
        "ledger",
        "export",
        "--project",
        PROJECT,
        "--task",
        task,
        "--out",
        out.to_str().unwrap(),
    ];
    if json_output {
        args.push("--json");
    }
    run(dir, &args)
}

fn verify_bundle(dir: &Path, bundle: &Path, task: &str) -> harness::ext::CliOutput {
    run(
        dir,
        &[
            "review",
            "ledger",
            "verify",
            "--bundle",
            bundle.to_str().unwrap(),
            "--project",
            PROJECT,
            "--task",
            task,
            "--json",
        ],
    )
}

fn read_bundle(path: &Path) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Seeds a second task in the same project and drives it through one
/// review assign, leaving the run open (no seal). Returns the open review
/// request id.
fn open_second_run(dir: &Path) -> String {
    let store = bind(&dir.join("projects").join(PROJECT));
    put(
        &store,
        "tasks",
        TASK2,
        [
            ("projectId", text(PROJECT)),
            ("assignee", text(AUTHOR)),
            ("state", text("REPORTED")),
            ("description", text("repair the second file")),
            ("summary", text("second report")),
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
        ],
    );
    harness::review_loop::seed_runner_evidence(&store, TASK2, 1, 2);
    let assigned = json(successful(
        dir,
        &[
            "review",
            "assign",
            TASK2,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--reviewer",
            REVIEWER,
            "--json",
        ],
    ));
    assigned["review_request"]["message_id"]
        .as_str()
        .expect("assign must return a review request")
        .to_string()
}

#[test]
fn ledger_verify_cross_run_bundle_is_mismatch_not_provenance() {
    let root = review_fail_repair_rereview_and_human_close();
    let dir = root.path();
    open_second_run(dir);
    let sealed = dir.join("sealed-task.json");
    assert!(export_task(dir, TASK, &sealed, false).status.success());
    assert_eq!(read_bundle(&sealed)["sealed"], true);
    let open = dir.join("open-task2.json");
    assert!(export_task(dir, TASK2, &open, false).status.success());
    assert_eq!(read_bundle(&open)["sealed"], false);
    // A sealed bundle for another run against this open run: mismatch.
    let checked = verify_bundle(dir, &sealed, TASK2);
    assert!(
        !checked.status.success(),
        "a cross-run sealed bundle verified with exit 0: {}",
        String::from_utf8_lossy(&checked.stdout)
    );
    assert_eq!(
        json(checked)["reason"],
        "ledger_anchor_mismatch",
        "a cross-run sealed bundle must report a mismatch"
    );
    // An unsealed bundle for another run against this sealed run:
    // mismatch, not "unprovenanced".
    let checked = verify_bundle(dir, &open, TASK);
    assert!(
        !checked.status.success(),
        "a cross-run unsealed bundle verified with exit 0: {}",
        String::from_utf8_lossy(&checked.stdout)
    );
    assert_eq!(
        json(checked)["reason"],
        "ledger_anchor_mismatch",
        "a cross-run unsealed bundle must report a mismatch"
    );
    // Same-run answers are unchanged: the open run has no seal, the
    // sealed bundle matches its own seal.
    let checked = verify_bundle(dir, &open, TASK2);
    assert!(
        checked.status.success(),
        "the open run stopped verifying: {} {}",
        String::from_utf8_lossy(&checked.stdout),
        checked.stderr_str()
    );
    assert_eq!(json(checked)["sealed"], false);
    let checked = verify_bundle(dir, &sealed, TASK);
    assert!(
        checked.status.success(),
        "the sealed bundle stopped matching its seal: {} {}",
        String::from_utf8_lossy(&checked.stdout),
        checked.stderr_str()
    );
}

#[test]
fn ledger_verify_stale_unsealed_bundle_stays_unsealed() {
    let root = review_fail_repair_rereview_and_human_close();
    let dir = root.path();
    let request = open_second_run(dir);
    let stale = dir.join("stale-task2.json");
    assert!(export_task(dir, TASK2, &stale, false).status.success());
    assert_eq!(read_bundle(&stale)["sealed"], false);
    let signer = format!("agent:{REVIEWER}");
    successful(
        dir,
        &[
            "review",
            "record",
            TASK2,
            "--project",
            PROJECT,
            "--actor",
            signer.as_str(),
            "--reviewer",
            REVIEWER,
            "--verdict",
            "PASS",
            "--request",
            request.as_str(),
        ],
    );
    successful(
        dir,
        &[
            "task",
            "close",
            TASK2,
            "--actor",
            "human:operator",
            "--reason",
            "verified",
        ],
    );
    // The pre-seal export is intact and for this run, but it is not the
    // sealed snapshot: unsealed, not a mismatch and not a match.
    let checked = verify_bundle(dir, &stale, TASK2);
    assert!(
        !checked.status.success(),
        "a stale unsealed bundle verified with exit 0: {}",
        String::from_utf8_lossy(&checked.stdout)
    );
    assert_eq!(
        json(checked)["reason"],
        "ledger_bundle_unsealed",
        "a stale same-run bundle must stay unsealed"
    );
    let fresh = dir.join("fresh-task2.json");
    assert!(export_task(dir, TASK2, &fresh, false).status.success());
    assert_eq!(read_bundle(&fresh)["sealed"], true);
    let checked = verify_bundle(dir, &fresh, TASK2);
    assert!(
        checked.status.success(),
        "the post-completion export stopped matching its seal: {} {}",
        String::from_utf8_lossy(&checked.stdout),
        checked.stderr_str()
    );
}

/// The same rig with the worker on another runtime and model; `ran`
/// adds the record of a turn the worker ran with that model.
fn worker_rig(worker: (&str, &str), reviewer: (&str, &str), ran: Option<&str>) -> Root {
    let root = unknown_vendor_rig(true);
    let store = bind(&root.path().join("projects").join(PROJECT));
    for (id, (runtime, model)) in [(AUTHOR, worker), (REVIEWER, reviewer)] {
        let row = store.get("agents", id).unwrap().unwrap();
        store
            .update("agents", id, Some(row.version), &mut |row| {
                row.fields.insert("runtimePluginId".into(), text(runtime));
                row.fields.insert("modelId".into(), text(model));
                Ok(Some(row.clone()))
            })
            .unwrap();
    }
    // A complete project record, and a listed model for the runtime
    // that serves many makers' models.
    let projects = bind(root.path());
    let row = projects.get("projects", PROJECT).unwrap().unwrap();
    projects
        .update("projects", PROJECT, Some(row.version), &mut |row| {
            row.fields.insert("name".into(), text("rig"));
            row.fields
                .insert("createdAt".into(), text("2025-01-01T00:00:00.000Z"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let row = projects.get("model-policy", "policy").unwrap().unwrap();
    projects
        .update("model-policy", "policy", Some(row.version), &mut |row| {
            if let Some(JsonValue::Array(catalog)) = row.fields.get_mut("catalog") {
                for cli in ["github.copilot", "google.agy"] {
                    let listed = [
                        ("model", text("claude-opus-5-5")),
                        ("cli", text(cli)),
                        ("cliId", text("claude-opus-5-5")),
                        ("efforts", JsonValue::Array(vec![text("high")])),
                    ];
                    catalog.push(JsonValue::Object(
                        listed.map(|(key, value)| (key.into(), value)).into(),
                    ));
                }
            }
            Ok(Some(row.clone()))
        })
        .unwrap();
    if let Some(model) = ran {
        put(
            &store,
            "host-run-records",
            "run-record-1",
            [
                ("agentId", text(AUTHOR)),
                ("model", text(model)),
                ("taskIds", JsonValue::Array(vec![text(TASK)])),
                ("at", text("2025-01-02T00:00:00.000Z")),
            ],
        );
    }
    root
}

/// The command a refusal advises, with its placeholders filled.
fn advised(message: &str, start: &str) -> Vec<String> {
    let at = message
        .find(&format!("`wefton {start}"))
        .unwrap_or_else(|| panic!("no `{start}` command in: {message}"));
    let command = message[at + 1..].split('`').next().unwrap();
    shlex::split(command)
        .expect("the printed repair is a shell command")
        .into_iter()
        .skip(1)
        .map(|word| {
            word.replace("<name>", "operator")
                .replace("<agent>", CROSS)
                .replace("<model-id>", "claude-opus-5-5")
                // The advice names both actors that may run it; follow it
                // as the person.
                .replace("agent:<leader>|", "")
        })
        .collect()
}

fn refused(dir: &Path, reviewer: &str) -> String {
    let output = run(dir, &assign_args(TASK, reviewer));
    assert!(!output.status.success(), "the assignment was not refused");
    output.stdout_str() + &output.stderr_str()
}

fn follow(dir: &Path, command: &[String]) {
    let words: Vec<&str> = command.iter().map(String::as_str).collect();
    let output = run(dir, &words);
    assert!(
        output.status.success(),
        "{words:?}: {}{}",
        output.stdout_str(),
        output.stderr_str()
    );
}

/// An agy worker on the default model of no known maker: agy serves
/// many makers' models, so setting a known one removes the refusal, as
/// do the other commands the refusal gives.
#[test]
fn installed_refusal_for_an_agy_worker_advises_set_model() {
    for start in ["agent set-model", "settings set", "review assign"] {
        let root = worker_rig(
            ("google.agy", "antigravity-default"),
            ("github.copilot", "auto"),
            None,
        );
        let dir = root.path();
        let message = refused(dir, CROSS);
        assert!(message.contains("set-model"), "{message}");
        assert!(message.contains("agent:<leader>|human:"), "{message}");
        assert!(!message.contains("pick another reviewer"), "{message}");
        assert!(message.contains("a worker with a known model"), "{message}");
        assert!(message.contains("diversity prefer"), "{message}");
        assert!(message.contains("a person take the review"), "{message}");
        follow(dir, &advised(&message, start));
        if start != "review assign" {
            follow(dir, &assign_args(TASK, CROSS).map(str::to_owned));
        }
    }
}

/// A worker whose seat could take another model and has run no turn:
/// setting the model removes the refusal. Once a turn is recorded, the
/// seat can not change what did the work, so that command is not given.
#[test]
fn installed_refusal_advises_set_model_only_while_it_is_read() {
    let worker = ("github.copilot", "auto");
    let reviewer = ("github.copilot", "auto");
    let root = worker_rig(worker, reviewer, None);
    let dir = root.path();
    let message = refused(dir, CROSS);
    assert!(message.contains("agent:<leader>|human:"), "{message}");
    follow(dir, &advised(&message, "agent set-model"));
    follow(dir, &assign_args(TASK, CROSS).map(str::to_owned));
    let root = worker_rig(worker, reviewer, Some("auto"));
    let message = refused(root.path(), CROSS);
    assert!(!message.contains("set-model"), "{message}");
}

/// The worker is judged by the model its turn ran with, not by what the
/// seat or the policy says now.
#[test]
fn installed_review_counts_the_model_the_work_was_done_with() {
    let worker = ("github.copilot", "claude-opus-5-5");
    let reviewer = ("openai.codex", "gpt-5.6-terra");
    let root = worker_rig(worker, reviewer, None);
    follow(root.path(), &assign_args(TASK, REVIEWER).map(str::to_owned));
    // The turn ran with an openai model, so the worker counts as
    // openai: with no cross-vendor seat left the review is held.
    let root = worker_rig(worker, reviewer, Some("gpt-6.1-terra"));
    bind(&root.path().join("projects").join(PROJECT))
        .update("agents", CROSS, None, &mut |row| {
            row.fields.insert("status".into(), text("RETIRED"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let message = refused(root.path(), REVIEWER);
    assert!(
        message.contains("review_waits_for_other_vendor"),
        "{message}"
    );
}

/// A person's name may hold a space or signs of the shell: the command that
/// `review assign` prints, pasted into a shell, still names that one person
/// and starts nothing else.
#[cfg(unix)]
#[test]
fn installed_assign_prints_a_wait_that_can_be_pasted_for_any_name() {
    for actor in [
        "human:Alice Smith",
        "human:x; touch one $(touch two) `touch three` 'y'",
    ] {
        let root = worker_rig(
            ("github.copilot", "claude-opus-5-5"),
            ("openai.codex", "gpt-5.6-terra"),
            None,
        );
        let mut args = assign_args(TASK, REVIEWER);
        args[6] = actor;
        let assigned = successful(root.path(), &args);
        let said = String::from_utf8_lossy(&assigned.stderr).into_owned();
        let answer = json(assigned);
        let next = answer["next"].as_str().unwrap();
        assert!(said.contains(&format!("next: {next}")), "{next}\n{said}");
        let place = tempfile::tempdir().unwrap();
        let pasted = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("wefton() {{ printf '%s\\n' \"$@\"; }}; {next}"))
            .current_dir(place.path())
            .output()
            .unwrap();
        assert!(pasted.status.success(), "{pasted:?}");
        let words = String::from_utf8_lossy(&pasted.stdout);
        assert!(words.starts_with(&format!("wait\n--project\n{PROJECT}\n--actor\n{actor}\n--agent\n{REVIEWER}\n--for\nrun\n--since\nm0.a")), "{words}");
        assert!(words.contains("\n--timeout\n540\n"), "{words}");
        let made = std::fs::read_dir(place.path()).unwrap().count();
        assert_eq!(made, 0, "{next}");
    }
}

#[test]
fn agentease_assign_tells_leader_to_wait_for_the_reviewer() {
    let root = worker_rig(
        ("github.copilot", "claude-opus-5-5"),
        ("openai.codex", "gpt-5.6-terra"),
        None,
    );
    for _ in 0..2 {
        let out = successful(root.path(), &assign_args(TASK, REVIEWER));
        let words = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            out.stderr_str()
        );
        eprintln!("agentease assign {} bytes", words.len());
        assert!(
            !words.contains("wefton review record") && !words.contains("--verdict"),
            "{words}"
        );
        let answer = json(out);
        let next = answer["next"].as_str().unwrap();
        assert!(
            words.contains(TASK)
                && next.contains("wefton wait")
                && next.contains(&format!("--agent {REVIEWER}"))
                && next.contains("--for run"),
            "{words}"
        );
    }
}
