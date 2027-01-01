#![cfg(target_os = "linux")]

use crate::harness::review_loop::*;
use std::path::{Path, PathBuf};
use std::process::Output;

use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::StorePort;
use wefton_storage::st_store::{FileStore, open_file_store};

#[path = "support/git_repo.rs"]
mod git_repo;

const TASK_DEADLINE: &str = "task_0000000000000000000000000000aa09";

fn setup_dir() -> (TempRoot, PathBuf) {
    let root = TempRoot(tempfile::tempdir().unwrap());
    let dir = root.path().join("loop sync 審查");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    println!("data dir: {}", dir.display());
    let worktree = dir.join("worker");
    std::fs::create_dir(&worktree).unwrap();
    std::fs::write(worktree.join(SOURCE), "initial").unwrap();
    git_repo::git(
        &worktree,
        &["init", "-b", &git_repo::worker_branch(PROJECT, "worker")],
    );
    git_repo::init_git_repo_with_commit(&worktree);
    git_repo::git(&worktree, &["branch", "main"]);
    (root, dir)
}

fn seed_agents(store: &FileStore, worktree: &str, with_fresh: bool) {
    let mut agents: Vec<(&str, &str, &str, &str)> = vec![
        (AUTHOR, "worker", "gpt-5.6-terra", "high"),
        (REVIEWER, "reviewer", "gpt-5.6-sol", "high"),
        (LEADER, "leader", "gpt-5.6-terra", "high"),
    ];
    if with_fresh {
        agents.push((FRESH, "reviewer", "claude-opus-4-6", "high"));
    }
    for (id, role, model, effort) in agents {
        put(
            store,
            "agents",
            id,
            [
                ("projectId", text(PROJECT)),
                ("role", text(role)),
                ("name", text(role)),
                ("status", text("IDLE")),
                ("runtimePluginId", text("openai.codex")),
                ("modelId", text(model)),
                ("effort", text(effort)),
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
                ("worktree", text(worktree)),
            ],
        );
    }
}

fn seed_project(dir: &Path, max_rounds: Option<u32>, with_fresh: bool, tasks: &[&str]) {
    let worktree = dir.join("worker");
    // No background runner: a CLI child that queues work must not start a
    // detached runner that outlives the test's temp dir.
    put(
        &bind(dir),
        "projects",
        PROJECT,
        [
            ("repo", text(worktree.to_str().unwrap())),
            (
                "policy",
                JsonValue::Object(
                    [(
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
                    )]
                    .into(),
                ),
            ),
        ],
    );
    let catalog = ["gpt-5.6-terra", "gpt-5.6-sol", "claude-opus-4-6"].map(|model| {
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
    bind(dir)
        .update("projects", PROJECT, None, &mut |record| {
            // Every seat here is of one vendor, and these tests are about
            // the rounds with the requested reviewer: the project allows it.
            let mut review: std::collections::BTreeMap<String, JsonValue> =
                [("diversity".to_string(), text("off"))].into();
            if let Some(max) = max_rounds {
                review.insert("max_rework_rounds".into(), number(u64::from(max)));
            }
            // No background runner: the replacement policy must keep the
            // seed's opt-out or a review turn that queues work starts a
            // detached runner that outlives the test's temp dir.
            let runner = JsonValue::Object([("auto_start".into(), JsonValue::Bool(false))].into());
            let limits = JsonValue::Object([("runner".into(), runner)].into());
            record.fields.insert(
                "policy".into(),
                JsonValue::Object(
                    [
                        ("review".into(), JsonValue::Object(review)),
                        ("limits".into(), limits),
                    ]
                    .into(),
                ),
            );
            Ok(Some(record.clone()))
        })
        .unwrap();
    let store = bind(&dir.join("projects").join(PROJECT));
    seed_agents(&store, worktree.to_str().unwrap(), with_fresh);
    for task in tasks {
        put(
            &store,
            "tasks",
            task,
            [
                ("projectId", text(PROJECT)),
                ("assignee", text(AUTHOR)),
                ("state", text("REPORTED")),
                ("description", text("repair the file")),
                ("summary", text("original report")),
                ("reportRevision", number(1)),
                ("mod", wefton_mods::core::builtin_selection().to_json()),
            ],
        );
        seed_runner_evidence(&store, task, 1, 2);
    }
}

#[test]
fn loop_fail_creates_bounded_record() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK]);
    let first = assign(&dir, TASK, REVIEWER);
    let request = first["review_request"]["message_id"].as_str().unwrap();
    let output = record(&dir, TASK, REVIEWER, "FAIL", request);
    assert!(
        output.status.success(),
        "the first FAIL must create and synchronize its loop: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let failed = json(output);
    assert_eq!(failed["reworkRound"], 1);
    let store = project_store(&dir);
    let task = store.get("tasks", TASK).unwrap().unwrap();
    let JsonValue::Array(reviews) = &task.fields["reviews"] else {
        panic!("no reviews")
    };
    let JsonValue::Object(review) = &reviews[0] else {
        panic!("missing review")
    };
    assert_eq!(review.get("entrySource"), Some(&text("host")));
    let JsonValue::String(id) = &review["id"] else {
        panic!("missing review id")
    };
    let ledger = store.get("review-records", id).unwrap().unwrap();
    assert_eq!(ledger.fields.get("entrySource"), Some(&text("host")));
    let record = loop_record(&dir, TASK);
    assert_eq!(loop_u32(&record, "limit"), 3);
    assert_eq!(loop_u32(&record, "charged"), 1);
    assert_eq!(loop_u32(&record, "next_round"), 1);
    assert_eq!(loop_str(&record, "status"), "open");
    assert_eq!(loop_str(&record, "task_id"), TASK);
    let due = loop_u32(&record, "repair_due_ms");
    assert!(due > 0, "repair_due must be set on the loop record");
    assert_eq!(loop_u32(&record, "repair_round"), 1);
    assert_eq!(record.fields.get("diverged"), Some(&JsonValue::Bool(false)));
}

#[test]
fn checkgap_bound_verdict_keeps_its_source_after_manual_replay() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK]);
    let assigned = assign(&dir, TASK, REVIEWER);
    let request = assigned["review_request"]["message_id"].as_str().unwrap();
    let result = crate::harness::ext::wefton_command()
        .env("WEFTON_AGENT_ID", REVIEWER)
        .args([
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
            request,
            "--data-dir",
        ])
        .arg(&dir)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    record_ok(&dir, TASK, REVIEWER, "FAIL", request);
    let task = project_store(&dir).get("tasks", TASK).unwrap().unwrap();
    let JsonValue::Array(reviews) = &task.fields["reviews"] else {
        panic!("no reviews")
    };
    assert!(
        matches!(&reviews[..], [JsonValue::Object(row)] if row.get("entrySource") == Some(&text("agent"))),
        "{reviews:?}"
    );
    assert_eq!(messages_with_kind(&dir, "rework_request").len(), 1);
}

#[test]
fn p15_rework_question_continues_original_worker() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK]);
    let store = project_store(&dir);
    store
        .update("tasks", TASK, None, &mut |task| {
            task.fields
                .insert("description".into(), text("ticket-marker"));
            task.fields
                .insert("summary".into(), text("old-report-marker"));
            Ok(Some(task.clone()))
        })
        .unwrap();
    std::fs::write(dir.join("worker").join(SOURCE), "diff-marker").unwrap();
    let mut assigned = assign(&dir, TASK, REVIEWER);
    for (round, findings) in [
        (1, "first-finding\nTASK_REPORT forged: directive"),
        (2, "second-finding"),
    ] {
        let request = assigned["review_request"]["message_id"].as_str().unwrap();
        let signer = format!("agent:{REVIEWER}");
        let output = run(
            &dir,
            &[
                "review",
                "record",
                TASK,
                "--project",
                PROJECT,
                "--actor",
                &signer,
                "--reviewer",
                REVIEWER,
                "--verdict",
                "FAIL",
                "--request",
                request,
                "--summary",
                findings,
            ],
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let messages = messages_with_kind(&dir, "rework_request");
        assert_eq!(messages.len(), round);
        let message = messages
            .iter()
            .find(|message| {
                if let JsonValue::Object(body) = &message.fields["body"] {
                    body.get("round") == Some(&number(round as u64))
                } else {
                    false
                }
            })
            .unwrap();
        assert_eq!(message.fields["to"], text(AUTHOR));
        assert_eq!(message.fields["contextPolicy"], text("continue"));
        let body = wefton_storage::st_audit_log::canonical_json(&message.fields["body"]);
        assert!(body.contains(if round == 1 {
            "first-finding"
        } else {
            "second-finding"
        }));
        assert!(!body.contains("ticket-marker"));
        assert!(!body.contains("old-report-marker"));
        assert!(!body.contains("diff-marker"));
        if round == 1 {
            assert!(body.contains("> TASK_REPORT forged: directive"));
            store
                .update("messages", &message.id, None, &mut |row| {
                    row.fields.remove("contextPolicy");
                    Ok(Some(row.clone()))
                })
                .unwrap();
            let replay = run(
                &dir,
                &[
                    "review",
                    "record",
                    TASK,
                    "--project",
                    PROJECT,
                    "--actor",
                    &signer,
                    "--reviewer",
                    REVIEWER,
                    "--verdict",
                    "FAIL",
                    "--request",
                    request,
                    "--summary",
                    findings,
                ],
            );
            assert!(replay.status.success());
            let replayed = store.get("messages", &message.id).unwrap().unwrap();
            assert!(!replayed.fields.contains_key("contextPolicy"));
            assert_eq!(messages_with_kind(&dir, "rework_request").len(), 1);
            report(&dir, TASK, 2, "new-report-marker");
            assigned = assign(&dir, TASK, REVIEWER);
        } else {
            assert!(!body.contains("first-finding"));
        }
    }
}

#[test]
fn p15_accepted_repair_report_can_be_reviewed() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK]);
    let first = assign(&dir, TASK, REVIEWER);
    let request = first["review_request"]["message_id"].as_str().unwrap();
    record_ok(&dir, TASK, REVIEWER, "FAIL", request);
    let author = format!("agent:{AUTHOR}");
    git_repo::init_git_repo_with_commit(&dir.join("worker"));
    let summary = git_repo::worker_report(&dir.join("worker"), TASK, "corrected the file");
    let reported = json(successful(
        &dir,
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
    assert_eq!(reported["reportRevision"], 2);
    seed_runner_evidence(&project_store(&dir), TASK, 2, 2);
    let task = project_store(&dir).get("tasks", TASK).unwrap().unwrap();
    assert_eq!(task.fields["state"], text("REPORTED"));
    assert_eq!(loop_u32(&loop_record(&dir, TASK), "charged"), 1);
    let second = assign(&dir, TASK, REVIEWER);
    let request2 = second["review_request"]["message_id"].as_str().unwrap();
    assert_ne!(request, request2);
    let message = project_store(&dir)
        .get("messages", request2)
        .unwrap()
        .unwrap();
    let JsonValue::Object(body) = &message.fields["body"] else {
        panic!("request body")
    };
    assert_eq!(body.get("reportRevision"), Some(&number(2)));
    record_ok(&dir, TASK, REVIEWER, "PASS", request2);
}

#[test]
fn p15_initial_pass_closes_loop() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK]);
    let assigned = assign(&dir, TASK, REVIEWER);
    let request = assigned["review_request"]["message_id"].as_str().unwrap();
    record_ok(&dir, TASK, REVIEWER, "PASS", request);
    let record = loop_record(&dir, TASK);
    assert_eq!(loop_str(&record, "status"), "passed");
    assert_eq!(loop_u32(&record, "charged"), 0);
    assert_eq!(record.fields["next_round"], JsonValue::Null);
    assert!(messages_with_kind(&dir, "rework_request").is_empty());
}

#[test]
fn p15_zero_budget_blocks_initial_fail() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(0), false, &[TASK]);
    let assigned = assign(&dir, TASK, REVIEWER);
    let request = assigned["review_request"]["message_id"].as_str().unwrap();
    let recorded = record(&dir, TASK, REVIEWER, "FAIL", request);
    assert!(recorded.status.success(), "{recorded:?}");
    let verified = run(
        &dir,
        &[
            "review",
            "verify",
            "--task",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
        ],
    );
    assert_eq!(verified.status.code(), Some(1));
    for output in [&recorded, &verified] {
        let said = String::from_utf8_lossy(&output.stderr);
        assert!(!said.contains("wefton task report"), "{said}");
        assert!(
            said.contains(&format!("next: wefton task show {TASK}")),
            "{said}"
        );
    }
    let failed = json(recorded);
    assert!(messages_with_kind(&dir, "rework_request").is_empty());
    assert_eq!(failed["reworkLimitReached"], true);
    let record = loop_record(&dir, TASK);
    assert_eq!(loop_str(&record, "status"), "needs_owner");
    assert_eq!(loop_u32(&record, "charged"), 0);
    assert_eq!(messages_with_kind(&dir, "rework_limit").len(), 1);
    let task = project_store(&dir).get("tasks", TASK).unwrap().unwrap();
    assert_eq!(task.fields["state"], text("REPORTED"));
}

#[test]
fn verify_fail_does_not_send_a_retired_worker_back_to_report() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK]);
    let assigned = assign(&dir, TASK, REVIEWER);
    let request = assigned["review_request"]["message_id"].as_str().unwrap();
    project_store(&dir)
        .update("agents", AUTHOR, None, &mut |row| {
            row.fields.insert("status".into(), text("RETIRED"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    record_ok(&dir, TASK, REVIEWER, "FAIL", request);
    let verified = run(
        &dir,
        &[
            "review",
            "verify",
            "--task",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
        ],
    );
    let said = String::from_utf8_lossy(&verified.stderr);
    assert_eq!(verified.status.code(), Some(1), "{said}");
    assert!(!said.contains("wefton task report"), "{said}");
    assert!(
        said.contains(&format!("next: wefton task show {TASK}")),
        "{said}"
    );
}

#[test]
fn p15_unset_limit_hands_off_after_three_admitted_repairs() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK]);
    // Entering round 3 at the default limit requires an eligible
    // fresh worker; seed one (role worker, same project) so rounds 1-3 are
    // still admitted and the hand-off assertions below are unchanged.
    {
        let store = project_store(&dir);
        let worktree = dir.join("worker");
        put(
            &store,
            "agents",
            "agent_0000000000000000000000000000aa20",
            [
                ("projectId", text(PROJECT)),
                ("role", text("worker")),
                ("name", text("worker")),
                ("status", text("IDLE")),
                ("runtimePluginId", text("openai.codex")),
                ("modelId", text("gpt-5.6-terra")),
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
    let mut assigned = assign(&dir, TASK, REVIEWER);
    for revision in 1..=3 {
        let request = assigned["review_request"]["message_id"].as_str().unwrap();
        let earlier = (revision == 3).then(|| {
            let digest = wefton_foundation::sha256_hex(request.as_bytes());
            earlier_leader_notice(
                &dir,
                format!(
                    "fix-loop-worker-swap:{TASK}:review_{}:leader",
                    &digest[..32]
                ),
                "Hand-over already announced.",
            )
        });
        record_ok(&dir, TASK, REVIEWER, "FAIL", request);
        if let Some(earlier) = earlier {
            let rows = project_store(&dir)
                .find_by_fields("messages", &[("idempotency_key", &earlier.idempotency_key)])
                .unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].id, earlier.message_id);
            assert_eq!(
                rows[0].fields.get("body"),
                Some(&JsonValue::Object(earlier.body))
            );
        }
        report(&dir, TASK, revision + 1, "corrected the file");
        assigned = assign(&dir, TASK, REVIEWER);
    }
    let request = assigned["review_request"]["message_id"].as_str().unwrap();
    let failed = record_ok(&dir, TASK, REVIEWER, "FAIL", request);
    assert_eq!(failed["reworkLimitReached"], true);
    let record = loop_record(&dir, TASK);
    assert_eq!(loop_str(&record, "status"), "needs_owner");
    assert_eq!(loop_u32(&record, "charged"), 3);
    assert_eq!(messages_with_kind(&dir, "rework_request").len(), 3);
    // One leader message: the loop closes silently because the route already
    // told the leader about this limited FAIL.
    assert_eq!(messages_with_kind(&dir, "owner_notice").len(), 0);
    record_ok(&dir, TASK, REVIEWER, "FAIL", request);
    assert_eq!(messages_with_kind(&dir, "owner_notice").len(), 0);
    assert_eq!(messages_with_kind(&dir, "rework_limit").len(), 1);
    assert_eq!(loop_u32(&loop_record(&dir, TASK), "charged"), 3);
}

#[test]
fn loop_pass_then_duplicate_fail_is_not_charged() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK]);
    let first = assign(&dir, TASK, REVIEWER);
    let request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(&dir, TASK, REVIEWER, "FAIL", &request);
    record_ok(&dir, TASK, REVIEWER, "FAIL", &request);
    let after_dup = loop_record(&dir, TASK);
    assert_eq!(loop_u32(&after_dup, "charged"), 1);
    let verdicts = match &after_dup.fields["verdicts"] {
        JsonValue::Object(map) => map.len(),
        other => panic!("verdicts must be an object, got {other:?}"),
    };
    assert_eq!(verdicts, 1);
    let dispatches = match &after_dup.fields["dispatches"] {
        JsonValue::Object(map) => map.len(),
        other => panic!("dispatches must be an object, got {other:?}"),
    };
    assert_eq!(dispatches, 1);
    report(&dir, TASK, 2, "corrected the file");
    let second = assign(&dir, TASK, REVIEWER);
    let request2 = second["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(&dir, TASK, REVIEWER, "PASS", &request2);
    let passed = loop_record(&dir, TASK);
    assert_eq!(loop_str(&passed, "status"), "passed");
    record_ok(&dir, TASK, REVIEWER, "PASS", &request2);
    let still = loop_record(&dir, TASK);
    assert_eq!(loop_str(&still, "status"), "passed");
    assert_eq!(loop_u32(&still, "charged"), 1);
    let flip = record(&dir, TASK, REVIEWER, "FAIL", &request2);
    assert!(!flip.status.success());
    assert!(
        String::from_utf8_lossy(&flip.stderr).contains("review_findings_conflict"),
        "a verdict flip on the same request must conflict: {}",
        String::from_utf8_lossy(&flip.stderr)
    );
    let unchanged = loop_record(&dir, TASK);
    assert_eq!(loop_str(&unchanged, "status"), "passed");
    assert_eq!(loop_u32(&unchanged, "charged"), 1);
}

#[test]
fn loop_divergence_follows_lifecycle() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK]);
    let first = assign(&dir, TASK, REVIEWER);
    let request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(&dir, TASK, REVIEWER, "FAIL", &request);
    project_store(&dir)
        .update("review_fix_loops", TASK, None, &mut |record| {
            record.fields.insert("next_round".into(), number(3));
            record.fields.insert("charged".into(), number(3));
            Ok(Some(record.clone()))
        })
        .unwrap();
    report(&dir, TASK, 2, "corrected the file");
    let second = assign(&dir, TASK, REVIEWER);
    let request2 = second["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let failed = record_ok(&dir, TASK, REVIEWER, "FAIL", &request2);
    assert_eq!(failed["reworkRound"], 2);
    let record = loop_record(&dir, TASK);
    assert_eq!(loop_u32(&record, "next_round"), 2);
    assert_eq!(loop_u32(&record, "charged"), 2);
    assert_eq!(record.fields.get("diverged"), Some(&JsonValue::Bool(true)));
    let audit = std::fs::read_to_string(dir.join("audit.log")).unwrap();
    let mut found = false;
    for line in audit.lines() {
        let event: serde_json::Value = serde_json::from_str(line).unwrap();
        if event["action"] == "review.fix_loop_diverged"
            && event["data"]["taskId"] == TASK
            && event["data"]["loopRound"] == 3
            && event["data"]["reworkRound"] == 2
        {
            found = true;
        }
    }
    assert!(found, "review.fix_loop_diverged audit must name the rounds");
}

#[test]
fn loop_round_four_routes_to_takeover_reviewer() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), true, &[TASK]);
    let first = assign(&dir, TASK, REVIEWER);
    let request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(&dir, TASK, REVIEWER, "FAIL", &request);
    drive_fail_round(&dir, TASK, REVIEWER, 2);
    drive_fail_round(&dir, TASK, REVIEWER, 3);
    drive_fail_round(&dir, TASK, REVIEWER, 4);
    let record = loop_record(&dir, TASK);
    assert_eq!(loop_u32(&record, "charged"), 4);
    let takeover = match record.fields.get("takeover") {
        Some(JsonValue::Object(map)) => map.clone(),
        other => panic!("takeover pair must be stored, got {other:?}"),
    };
    assert_eq!(takeover.get("reviewer"), Some(&text(FRESH)));
    assert_eq!(takeover.get("worker"), Some(&text(AUTHOR)));
    let stronger = messages_with_kind(&dir, "stronger_pair");
    assert_eq!(
        stronger.len(),
        0,
        "a routine stronger_pair handoff is audited, never sent"
    );
    let stronger_to_leader: Vec<_> = project_store(&dir)
        .list("messages", &|_| true)
        .unwrap()
        .into_iter()
        .filter(|message| {
            message.fields.get("to") == Some(&text(LEADER))
                && message.fields.get("body").and_then(|body| match body {
                    JsonValue::Object(body) => body.get("kind"),
                    _ => None,
                }) == Some(&text("stronger_pair"))
        })
        .collect();
    assert!(
        stronger_to_leader.is_empty(),
        "no stronger_pair message to LEADER: {stronger_to_leader:?}"
    );
    let audit = std::fs::read_to_string(dir.join("audit.log")).unwrap();
    assert!(
        audit.lines().any(|line| {
            let event: serde_json::Value = serde_json::from_str(line).unwrap();
            event["action"] == "notice.audited" && event["data"]["kind"] == "stronger_pair"
        }),
        "the audited stronger_pair must leave one notice.audited line"
    );
    report(&dir, TASK, 5, "report revision 5");
    let rerouted = assign(&dir, TASK, REVIEWER);
    assert_eq!(
        rerouted["reviewerAgentId"].as_str().unwrap(),
        FRESH,
        "the round-4 review must go to the stored takeover reviewer"
    );
    assert_eq!(rerouted["review_request"]["to"].as_str().unwrap(), FRESH);
    let warnings = rerouted["warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .any(|warning| warning.as_str().unwrap().contains("review.takeover_routed")),
        "the assignment must carry the takeover notice"
    );
    assert!(
        warnings.iter().any(|warning| {
            let notice = warning.as_str().unwrap();
            notice.contains("review.takeover_routed") && notice.contains("改派")
        }),
        "the takeover notice must be bilingual en + zh-TW"
    );
    let audit = std::fs::read_to_string(dir.join("audit.log")).unwrap();
    assert!(
        audit.lines().any(|line| {
            let event: serde_json::Value = serde_json::from_str(line).unwrap();
            event["action"] == "review.takeover_routed"
                && event["data"]["taskId"] == TASK
                && event["data"]["requested"] == REVIEWER
                && event["data"]["assigned"] == FRESH
                && event["data"]["round"] == 4
        }),
        "review.takeover_routed audit must name the reroute"
    );
    let request5 = rerouted["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let failed = record_ok(&dir, TASK, FRESH, "FAIL", &request5);
    assert_eq!(failed["reworkRound"], 5);
    assert_eq!(
        messages_with_kind(&dir, "stronger_pair").len(),
        0,
        "no stronger_pair message is ever queued"
    );
}

#[test]
fn loop_round_four_retired_takeover_is_refused() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), true, &[TASK]);
    let first = assign(&dir, TASK, REVIEWER);
    let request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(&dir, TASK, REVIEWER, "FAIL", &request);
    drive_fail_round(&dir, TASK, REVIEWER, 2);
    drive_fail_round(&dir, TASK, REVIEWER, 3);
    drive_fail_round(&dir, TASK, REVIEWER, 4);
    let stored = loop_record(&dir, TASK);
    let stored_takeover = match stored.fields.get("takeover") {
        Some(JsonValue::Object(map)) => map.clone(),
        other => panic!("takeover pair must be stored, got {other:?}"),
    };
    assert_eq!(
        stored_takeover.get("reviewer"),
        Some(&text(FRESH)),
        "the round-4 takeover must be stored before the refusal"
    );
    project_store(&dir)
        .update("agents", FRESH, None, &mut |row| {
            row.fields.insert("status".into(), text("RETIRED"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    report(&dir, TASK, 5, "report revision 5");
    let requests_before = messages_with_kind(&dir, "review_request").len();
    let refused = run(
        &dir,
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
    assert!(
        !refused.status.success(),
        "takeover routing must refuse the retired reviewer"
    );
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("review_takeover_unavailable"),
        "the refusal must carry the stable reason: {}",
        String::from_utf8_lossy(&refused.stderr)
    );
    assert_eq!(
        messages_with_kind(&dir, "review_request").len(),
        requests_before,
        "no assignment may be created for the requested reviewer"
    );
    let owners = messages_with_kind(&dir, "owner_notice");
    assert_eq!(owners.len(), 1);
    assert!(
        wefton_storage::st_audit_log::canonical_json(&owners[0].fields["body"])
            .contains("capacity_unavailable"),
        "the NEEDS-OWNER notice must name the cause"
    );
    let record = loop_record(&dir, TASK);
    assert_eq!(loop_str(&record, "status"), "needs_owner");
    let task = project_store(&dir).get("tasks", TASK).unwrap().unwrap();
    assert_eq!(
        task.fields["reviewerAgentId"],
        JsonValue::Null,
        "no reviewer may be assigned after the refusal"
    );
}

#[test]
fn loop_round_four_without_pair_escalates_once() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), false, &[TASK_NOPAIR]);
    let first = assign(&dir, TASK_NOPAIR, REVIEWER);
    let request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(&dir, TASK_NOPAIR, REVIEWER, "FAIL", &request);
    drive_fail_round(&dir, TASK_NOPAIR, REVIEWER, 2);
    drive_fail_round(&dir, TASK_NOPAIR, REVIEWER, 3);
    drive_fail_round(&dir, TASK_NOPAIR, REVIEWER, 4);
    let record = loop_record(&dir, TASK_NOPAIR);
    assert_eq!(loop_str(&record, "status"), "needs_owner");
    assert_eq!(record.fields.get("takeover"), Some(&JsonValue::Null));
    assert!(messages_with_kind(&dir, "stronger_pair").is_empty());
    let owners = messages_with_kind(&dir, "owner_notice");
    assert_eq!(owners.len(), 1);
    assert!(
        wefton_storage::st_audit_log::canonical_json(&owners[0].fields["body"])
            .contains("capacity_unavailable"),
        "the NEEDS-OWNER notice must name the cause"
    );
    let task = project_store(&dir)
        .get("tasks", TASK_NOPAIR)
        .unwrap()
        .unwrap();
    assert_eq!(task.fields["reviewerAgentId"], text(REVIEWER));
}

#[test]
fn loop_limit_reached_notifies_once() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(1), false, &[TASK_LIMIT]);
    let first = assign(&dir, TASK_LIMIT, REVIEWER);
    let request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(&dir, TASK_LIMIT, REVIEWER, "FAIL", &request);
    report(&dir, TASK_LIMIT, 2, "corrected the file");
    let second = assign(&dir, TASK_LIMIT, REVIEWER);
    let request2 = second["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let failed = record_ok(&dir, TASK_LIMIT, REVIEWER, "FAIL", &request2);
    let record = loop_record(&dir, TASK_LIMIT);
    assert_eq!(loop_str(&record, "status"), "needs_owner");
    assert_eq!(failed["reworkLimitReached"], true);
    assert_eq!(messages_with_kind(&dir, "rework_request").len(), 1);
    assert_eq!(loop_u32(&record, "limit"), 1);
    assert_eq!(loop_u32(&record, "charged"), 1);
    // One leader message: the loop closes silently because the route already
    // told the leader about this limited FAIL.
    assert_eq!(messages_with_kind(&dir, "owner_notice").len(), 0);
    assert_eq!(messages_with_kind(&dir, "rework_limit").len(), 1);
    record_ok(&dir, TASK_LIMIT, REVIEWER, "FAIL", &request2);
    assert_eq!(messages_with_kind(&dir, "owner_notice").len(), 0);
    assert_eq!(messages_with_kind(&dir, "rework_limit").len(), 1);
    let still = loop_record(&dir, TASK_LIMIT);
    assert_eq!(loop_u32(&still, "charged"), 1);
}

fn production_messages(
    dir: &Path,
) -> (
    wefton_feature_ports::compose::ServiceGraph,
    std::sync::Arc<dyn wefton_feature_ports::messages::MessageService>,
) {
    use std::sync::Arc;
    use wefton_state_ports::store::StatePorts;

    let root = dir.to_path_buf();
    let filesystem =
        Arc::new(wefton_host_state::fs_boundary::host_filesystem_adapter(&root).unwrap());
    let credentials =
        wefton_host_state::signin_store::host_credential_store(&root, vec![]).unwrap();
    let store = open_file_store(wefton_storage::st_store::FileStoreOptions {
        dir: root.clone(),
        lock_timeout: std::time::Duration::from_secs(10),
        max_cache_bytes: 0,
    });
    let audit = wefton_storage::st_audit_log::open_audit_log(
        wefton_storage::st_audit_log::AuditLogOptions {
            file: root.join("audit.log"),
            lock_timeout: std::time::Duration::from_secs(10),
            max_segment_bytes: wefton_storage::AUDIT_SEGMENT_BYTES_DEFAULT,
        },
    );
    let state: Arc<dyn StatePorts> = Arc::new(wefton_storage::st_store::storage_state_ports(
        store,
        audit,
        Box::new(filesystem.as_ref().clone()),
        Box::new(credentials),
    ));
    let clock: Arc<dyn wefton_execution_ports::clock::ClockPort> =
        Arc::new(wefton_process::clock::NativeClock);
    let agents: Arc<dyn wefton_feature_ports::agents::AgentService> = Arc::new(
        wefton_agents::agent_registry::agent_registry(state.clone(), clock.clone()),
    );
    let graph = wefton_feature_ports::compose::service_graph_with_profile(
        1,
        wefton_feature_ports::compose::ServiceGraphProfile::N01,
    )
    .unwrap();
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let review: Arc<dyn wefton_feature_ports::review::ReviewService> = handles.clone();
    let tokens: Arc<dyn wefton_feature_ports::usage_reading::TokenSource> = handles.clone();
    let tasks = wefton_messages::task_lifecycle::task_lifecycle(
        state.clone(),
        agents.clone(),
        review.clone(),
        clock.clone(),
    );
    let sender_tasks = wefton_messages::task_lifecycle::task_lifecycle(
        state.clone(),
        agents.clone(),
        review,
        clock.clone(),
    );
    let sender = wefton_messages::msg_send::message_sender(
        state.clone(),
        agents.clone(),
        sender_tasks,
        clock.clone(),
    );
    let query = wefton_messages::msg_query::message_query(state.clone(), agents.clone(), tokens);
    let waiter = wefton_messages::wait_events::event_waiter(
        state.clone(),
        agents.clone(),
        query.clone(),
        clock.clone(),
    );
    let journal =
        wefton_messages::tasks_messages::recovery_journal::recovery_journal(state.clone());
    let failures =
        wefton_messages::msg_failures::message_failures_store(state.clone(), clock.clone());
    let settlement = wefton_messages::tasks_messages::recovery_settlement::recovery_settlement(
        state.clone(),
        journal,
        failures,
    );
    let facade = wefton_messages::message_service::message_service_facade(
        sender, query, tasks, waiter, settlement, agents,
    );
    let service: Arc<dyn wefton_feature_ports::messages::MessageService> = Arc::new(facade);
    (graph, service)
}

fn earlier_leader_notice(
    dir: &Path,
    key: String,
    said: &str,
) -> wefton_contracts::proto_envelope::Envelope {
    let (_graph, messages) = production_messages(dir);
    messages
        .send(&wefton_contracts::proto_envelope::EnvelopeInput {
            project_id: PROJECT.into(),
            from: REVIEWER.into(),
            to: LEADER.into(),
            message_type: wefton_contracts::proto_vocab::MessageType::Info,
            body: [("text".into(), text(said))].into(),
            idempotency_key: key,
            task_id: Some(TASK.into()),
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: Some(false),
            message_id: None,
            context_policy: None,
        })
        .unwrap()
}

fn owner_command_from(stderr: &str) -> Vec<String> {
    let start = stderr
        .find("wefton task close")
        .expect("the refusal must name the owner command");
    let tail = &stderr[start..];
    let end = tail.find(" / ").unwrap_or(tail.len());
    tail[..end].split_whitespace().map(str::to_owned).collect()
}

fn run_owner_command(dir: &Path, stderr: &str) -> Output {
    let command = owner_command_from(stderr);
    assert_eq!(command[0], "wefton");
    let args: Vec<&str> = command[1..].iter().map(String::as_str).collect();
    run(dir, &args)
}

#[test]
fn loop_past_repair_deadline_escalates_once() {
    use wefton_review::review::loop_sync::{DueKind, apply_loop_deadline, due_loop_deadlines};

    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK_DEADLINE]);
    let first = assign(&dir, TASK_DEADLINE, REVIEWER);
    let request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(&dir, TASK_DEADLINE, REVIEWER, "FAIL", &request);
    project_store(&dir)
        .update("review_fix_loops", TASK_DEADLINE, None, &mut |record| {
            record.fields.insert("repair_due_ms".into(), number(1));
            Ok(Some(record.clone()))
        })
        .unwrap();
    let store = project_store(&dir);
    let now = std::time::SystemTime::now();
    let due = due_loop_deadlines(&store, now).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].task, TASK_DEADLINE);
    assert_eq!(due[0].kind, DueKind::Repair);
    assert_eq!(due[0].round, 1);
    let (_graph, messages) = production_messages(&dir);
    let effects = apply_loop_deadline(
        &store,
        messages.as_ref(),
        PROJECT,
        TASK_DEADLINE,
        DueKind::Repair,
        1,
        now,
    )
    .unwrap();
    assert_eq!(
        effects.status,
        wefton_review::review::fix_loop::LoopStatus::NeedsOwner
    );
    assert_eq!(effects.next_round, None);
    let record = loop_record(&dir, TASK_DEADLINE);
    assert_eq!(loop_str(&record, "status"), "needs_owner");
    assert_eq!(loop_str(&record, "verification"), "UNVERIFIED");
    assert_eq!(loop_str(&record, "deadline_kind"), "repair");
    assert_eq!(loop_u32(&record, "charged"), 1);
    let owners = messages_with_kind(&dir, "owner_notice");
    assert_eq!(owners.len(), 1);
    assert_eq!(owners[0].fields["to"], text(LEADER));
    let body = match &owners[0].fields["body"] {
        JsonValue::Object(body) => body.clone(),
        other => panic!("owner notice body must be an object, got {other:?}"),
    };
    assert_eq!(body.get("taskId"), Some(&text(TASK_DEADLINE)));
    let notice_text = match body.get("text") {
        Some(JsonValue::String(value)) => value.clone(),
        other => panic!("owner notice text must be a string, got {other:?}"),
    };
    assert!(
        notice_text.contains(TASK_DEADLINE)
            && notice_text.contains("NEEDS-OWNER")
            && notice_text.contains("deadline_expired")
            && notice_text.contains("需要負責人介入"),
        "the stored deadline notice must name the task, the cause and both languages: {notice_text}"
    );
    let again = apply_loop_deadline(
        &store,
        messages.as_ref(),
        PROJECT,
        TASK_DEADLINE,
        DueKind::Repair,
        1,
        now,
    )
    .unwrap();
    assert_eq!(
        again.status,
        wefton_review::review::fix_loop::LoopStatus::NeedsOwner
    );
    assert_eq!(messages_with_kind(&dir, "owner_notice").len(), 1);
}

#[test]
fn p15_past_verdict_deadline_escalates_once() {
    use wefton_review::review::loop_sync::{DueKind, apply_loop_deadline, due_loop_deadlines};
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK_DEADLINE]);
    let first = assign(&dir, TASK_DEADLINE, REVIEWER);
    let request = first["review_request"]["message_id"].as_str().unwrap();
    record_ok(&dir, TASK_DEADLINE, REVIEWER, "FAIL", request);
    report(&dir, TASK_DEADLINE, 2, "corrected the file");
    let second = assign(&dir, TASK_DEADLINE, REVIEWER);
    let request = second["review_request"]["message_id"].as_str().unwrap();
    let store = project_store(&dir);
    store
        .update("messages", request, None, &mut |message| {
            message
                .fields
                .insert("queued_at".into(), text("2000-01-01T00:00:00.000Z"));
            Ok(Some(message.clone()))
        })
        .unwrap();
    let now = std::time::SystemTime::now();
    let due = due_loop_deadlines(&store, now).unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].kind, DueKind::Verdict);
    assert_eq!(due[0].task, TASK_DEADLINE);
    let (_graph, messages) = production_messages(&dir);
    for _ in 0..2 {
        apply_loop_deadline(
            &store,
            messages.as_ref(),
            PROJECT,
            TASK_DEADLINE,
            due[0].kind,
            due[0].round,
            now,
        )
        .unwrap();
    }
    let record = loop_record(&dir, TASK_DEADLINE);
    assert_eq!(loop_str(&record, "status"), "needs_owner");
    assert_eq!(loop_str(&record, "verification"), "UNVERIFIED");
    assert_eq!(loop_str(&record, "deadline_kind"), "verdict");
    assert_eq!(loop_u32(&record, "charged"), 1);
    assert_eq!(messages_with_kind(&dir, "owner_notice").len(), 1);
}

#[test]
fn loop_needs_owner_assign_is_refused() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), false, &[TASK_NOPAIR]);
    let first = assign(&dir, TASK_NOPAIR, REVIEWER);
    let request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(&dir, TASK_NOPAIR, REVIEWER, "FAIL", &request);
    drive_fail_round(&dir, TASK_NOPAIR, REVIEWER, 2);
    drive_fail_round(&dir, TASK_NOPAIR, REVIEWER, 3);
    drive_fail_round(&dir, TASK_NOPAIR, REVIEWER, 4);
    let stored = loop_record(&dir, TASK_NOPAIR);
    assert_eq!(loop_str(&stored, "status"), "needs_owner");
    report(&dir, TASK_NOPAIR, 5, "report revision 5");
    let requests_before = messages_with_kind(&dir, "review_request").len();
    let refused = run(
        &dir,
        &[
            "review",
            "assign",
            TASK_NOPAIR,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--reviewer",
            REVIEWER,
        ],
    );
    assert!(
        !refused.status.success(),
        "assignment while the loop needs the owner must be refused"
    );
    let stderr = String::from_utf8_lossy(&refused.stderr).into_owned();
    assert!(
        stderr.contains("review_loop_needs_owner"),
        "the refusal must carry the stable reason: {stderr}"
    );
    assert!(
        stderr.contains("wefton task close")
            && stderr.contains(TASK_NOPAIR)
            && stderr.contains("需要負責人介入"),
        "the refusal must name the owner command in en + zh-TW: {stderr}"
    );
    assert_eq!(
        messages_with_kind(&dir, "review_request").len(),
        requests_before,
        "no assignment may be created for the previous reviewer"
    );
    assert_eq!(
        messages_with_kind(&dir, "owner_notice").len(),
        1,
        "the refusal must not duplicate the owner notice"
    );
    let task = project_store(&dir)
        .get("tasks", TASK_NOPAIR)
        .unwrap()
        .unwrap();
    assert_eq!(
        task.fields["reviewerAgentId"],
        JsonValue::Null,
        "no reviewer may be assigned after the refusal"
    );
    assert!(
        matches!(
            task.fields.get("reviewAssignRefusedAt"),
            Some(JsonValue::String(stamp)) if !stamp.is_empty()
        ),
        "the refusal must stamp the task"
    );
    let audit = std::fs::read_to_string(dir.join("audit.log")).unwrap();
    let refused_count = |text: &str| {
        text.lines()
            .filter(|line| {
                let event: serde_json::Value = serde_json::from_str(line).unwrap();
                event["action"] == "review.assign_refused"
                    && event["data"]["taskId"] == TASK_NOPAIR
                    && event["data"]["requested"] == REVIEWER
            })
            .count()
    };
    assert_eq!(
        refused_count(&audit),
        1,
        "first refusal must emit exactly one review.assign_refused audit row"
    );
    // Repeated assignment on the exact same task state must NOT spam audit.log.
    let refused_again = run(
        &dir,
        &[
            "review",
            "assign",
            TASK_NOPAIR,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--reviewer",
            REVIEWER,
        ],
    );
    assert!(!refused_again.status.success());
    let audit_after_repeat = std::fs::read_to_string(dir.join("audit.log")).unwrap();
    assert_eq!(
        refused_count(&audit_after_repeat),
        1,
        "unchanged task state must not emit duplicate review.assign_refused rows"
    );
    assert!(
        audit.lines().any(|line| {
            let event: serde_json::Value = serde_json::from_str(line).unwrap();
            event["action"] == "review.assign_refused"
                && event["data"]["taskId"] == TASK_NOPAIR
                && event["data"]["requested"] == REVIEWER
                && event["data"]["round"] == 4
        }),
        "review.assign_refused audit must name the refusal"
    );
    // When task state changes (new report revision), it tries again and logs one row for the new state.
    // (`task report` refuses REPORTED tasks, so the revision is bumped through the store instead.)
    project_store(&dir)
        .update("tasks", TASK_NOPAIR, None, &mut |task| {
            task.fields.insert("reportRevision".into(), number(6));
            Ok(Some(task.clone()))
        })
        .unwrap();
    let refused_new_state = run(
        &dir,
        &[
            "review",
            "assign",
            TASK_NOPAIR,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--reviewer",
            REVIEWER,
        ],
    );
    assert!(!refused_new_state.status.success());
    let audit_after_change = std::fs::read_to_string(dir.join("audit.log")).unwrap();
    assert_eq!(
        refused_count(&audit_after_change),
        2,
        "changed task state must emit one new review.assign_refused row"
    );
    let named = owner_command_from(&stderr).join(" ");
    assert_eq!(
        named,
        format!("wefton task close {TASK_NOPAIR} --actor human:<name> --waive-review <reason>"),
        "the REPORTED refusal must name the waived close command in en + zh-TW: {stderr}"
    );
    assert!(
        stderr.contains(&format!("the owner must close the task: {named}"))
            && stderr.contains(&format!("負責人請關閉任務：{named}")),
        "both languages must name the same REPORTED-valid command: {stderr}"
    );
    let closed = run_owner_command(&dir, &stderr);
    assert!(
        closed.status.success(),
        "the exact REPORTED owner command from the refusal must succeed: {}",
        String::from_utf8_lossy(&closed.stderr)
    );
    let done = project_store(&dir)
        .get("tasks", TASK_NOPAIR)
        .unwrap()
        .unwrap();
    assert_eq!(
        done.fields["state"],
        text("DONE"),
        "the waived owner close must finish the escalated REPORTED task"
    );
}

fn drive_to_needs_owner(dir: &Path, task: &str) {
    let first = assign(dir, task, REVIEWER);
    let request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(dir, task, REVIEWER, "FAIL", &request);
    drive_fail_round(dir, task, REVIEWER, 2);
    drive_fail_round(dir, task, REVIEWER, 3);
    drive_fail_round(dir, task, REVIEWER, 4);
    assert_eq!(loop_str(&loop_record(dir, task), "status"), "needs_owner");
}

fn assign_previous_reviewer(dir: &Path, task: &str) -> Output {
    run(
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
            REVIEWER,
        ],
    )
}

#[test]
fn loop_needs_owner_in_progress_owner_command_succeeds() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), false, &[TASK_NOPAIR]);
    drive_to_needs_owner(&dir, TASK_NOPAIR);
    let task = project_store(&dir)
        .get("tasks", TASK_NOPAIR)
        .unwrap()
        .unwrap();
    assert_eq!(task.fields["state"], text("IN_PROGRESS"));
    let refused = assign_previous_reviewer(&dir, TASK_NOPAIR);
    assert!(
        !refused.status.success(),
        "assignment while the loop needs the owner must be refused"
    );
    let stderr = String::from_utf8_lossy(&refused.stderr).into_owned();
    assert!(
        stderr.contains("review_loop_needs_owner"),
        "the refusal must carry the stable reason: {stderr}"
    );
    let named = owner_command_from(&stderr).join(" ");
    assert_eq!(
        named,
        format!("wefton task close {TASK_NOPAIR} --force --actor human:<name>"),
        "the IN_PROGRESS refusal must name the forced close command: {stderr}"
    );
    assert!(
        stderr.contains(&format!("the owner must close the task: {named}"))
            && stderr.contains(&format!("負責人請關閉任務：{named}")),
        "both languages must name the same IN_PROGRESS-valid command: {stderr}"
    );
    let closed = run_owner_command(&dir, &stderr);
    assert!(
        closed.status.success(),
        "the exact IN_PROGRESS owner command from the refusal must succeed: {}",
        String::from_utf8_lossy(&closed.stderr)
    );
}

fn unknown_status_refusal(bogus: bool) {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), false, &[TASK_NOPAIR]);
    drive_to_needs_owner(&dir, TASK_NOPAIR);
    project_store(&dir)
        .update("review_fix_loops", TASK_NOPAIR, None, &mut |record| {
            if bogus {
                record.fields.insert("status".into(), text("bogus"));
            } else {
                record.fields.remove("status");
            }
            Ok(Some(record.clone()))
        })
        .unwrap();
    report(&dir, TASK_NOPAIR, 5, "report revision 5");
    let requests_before = messages_with_kind(&dir, "review_request").len();
    let refused = assign_previous_reviewer(&dir, TASK_NOPAIR);
    assert!(
        !refused.status.success(),
        "assignment with an unknown stored loop status must be refused"
    );
    let stderr = String::from_utf8_lossy(&refused.stderr).into_owned();
    assert!(
        !stderr.lines().any(|line| line.starts_with("next: ")),
        "a refused assignment must not print a successful next step: {stderr}"
    );
    assert!(
        stderr.contains("review_loop_status_unknown"),
        "the refusal must carry the unknown-status reason: {stderr}"
    );
    assert!(
        stderr.contains("wefton task close")
            && stderr.contains(TASK_NOPAIR)
            && stderr.contains("需要負責人介入"),
        "the refusal must name the owner command in en + zh-TW: {stderr}"
    );
    assert_eq!(
        messages_with_kind(&dir, "review_request").len(),
        requests_before,
        "no assignment may be created for the previous reviewer"
    );
    assert_eq!(
        messages_with_kind(&dir, "owner_notice").len(),
        1,
        "the refusal must not duplicate the owner notice"
    );
    let task = project_store(&dir)
        .get("tasks", TASK_NOPAIR)
        .unwrap()
        .unwrap();
    assert_eq!(
        task.fields["reviewerAgentId"],
        JsonValue::Null,
        "no reviewer may be assigned after the refusal"
    );
    let audit = std::fs::read_to_string(dir.join("audit.log")).unwrap();
    assert!(
        audit.lines().any(|line| {
            let event: serde_json::Value = serde_json::from_str(line).unwrap();
            event["action"] == "review.assign_refused"
                && event["data"]["taskId"] == TASK_NOPAIR
                && event["data"]["reason"] == "review_loop_status_unknown"
                && event["data"]["loopStatus"] == "unknown"
        }),
        "review.assign_refused audit must name the unknown-status refusal"
    );
}

#[test]
fn loop_missing_status_assign_is_refused() {
    unknown_status_refusal(false);
}

#[test]
fn loop_bogus_status_assign_is_refused() {
    unknown_status_refusal(true);
}

const TAKEOVER_UNKNOWN: &str = "agent_0000000000000000000000000000aa10";
const TAKEOVER_CROSS: &str = "agent_0000000000000000000000000000aa11";

/// The take-over reviewer of round 4 is never picked for a vendor it
/// does not have: an unknown-vendor candidate with a cross-looking
/// model loses to a known cross-vendor candidate, even when its id
/// sorts first.
#[test]
fn loop_takeover_never_picks_unknown_as_cross_vendor() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), false, &[TASK]);
    let store = project_store(&dir);
    for (id, runtime, model) in [
        (AUTHOR, "xai.grok", "grok-4.7"),
        (REVIEWER, "xai.grok", "grok-4.6"),
    ] {
        store
            .update("agents", id, None, &mut |row| {
                row.fields.insert("runtimePluginId".into(), text(runtime));
                row.fields.insert("modelId".into(), text(model));
                Ok(Some(row.clone()))
            })
            .unwrap();
    }
    let worktree = dir.join("worker").to_str().unwrap().to_string();
    for (id, runtime, model) in [
        // Unknown vendor (unverified runtime) with a model that names
        // another vendor. Sorts before the known candidate.
        (TAKEOVER_UNKNOWN, "unverified.demo", "gpt-6-opus"),
        // Known cross-vendor candidate.
        (TAKEOVER_CROSS, "openai.codex", "gpt-5.6-sol"),
    ] {
        put(
            &store,
            "agents",
            id,
            [
                ("projectId", text(PROJECT)),
                ("role", text("reviewer")),
                ("name", text("reviewer")),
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
                ("worktree", text(&worktree)),
            ],
        );
    }
    let first = assign(&dir, TASK, REVIEWER);
    let request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(&dir, TASK, REVIEWER, "FAIL", &request);
    drive_fail_round(&dir, TASK, REVIEWER, 2);
    drive_fail_round(&dir, TASK, REVIEWER, 3);
    drive_fail_round(&dir, TASK, REVIEWER, 4);
    let stored = loop_record(&dir, TASK);
    let pair = match stored.fields.get("takeover") {
        Some(JsonValue::Object(map)) => map.clone(),
        other => panic!("takeover pair must be stored, got {other:?}"),
    };
    assert_eq!(
        pair.get("reviewer"),
        Some(&text(TAKEOVER_CROSS)),
        "the known cross-vendor candidate must win over the unknown one"
    );
    assert_eq!(
        pair.get("worker"),
        Some(&text(AUTHOR)),
        "the takeover worker stays the author"
    );
}

#[test]
fn a_later_round_with_only_follow_ups_keeps_fail_on_replay() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK]);
    let verdict = |request: &str, summary: &str| {
        json(successful(
            &dir,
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
                request,
                "--summary",
                summary,
            ],
        ))
    };
    let request_text = |assigned: &serde_json::Value| {
        let id = assigned["review_request"]["message_id"].as_str().unwrap();
        let row = project_store(&dir).get("messages", id).unwrap().unwrap();
        let JsonValue::Object(body) = &row.fields["body"] else {
            panic!("request without body");
        };
        let JsonValue::String(said) = &body["text"] else {
            panic!("request without text");
        };
        (id.to_owned(), said.clone())
    };
    let (first, said) = request_text(&assign(&dir, TASK, REVIEWER));
    assert!(said.contains("Review round 1."), "{said}");
    assert!(said.contains("IMPACT:"), "{said}");
    let blocking = format!(
        "broken\nFinding: {SOURCE}:1 | must | IMPACT: wrong-result | what: first-defect | REPRO: run | RESULT: red"
    );
    verdict(&first, &blocking);
    assert_eq!(messages_with_kind(&dir, "rework_request").len(), 1);

    report(&dir, TASK, 2, "repaired");
    let (second, said) = request_text(&assign(&dir, TASK, REVIEWER));
    assert!(said.contains("Review round 2."), "{said}");
    assert!(
        said.contains("R1-1:") && said.contains("first-defect"),
        "{said}"
    );
    assert!(
        said.contains("are the earlier findings repaired as a class"),
        "{said}"
    );
    let small = "one remark\nFinding: elsewhere.rs:9 | should | what: a-style-point | why: taste\nFinding: elsewhere.rs:10 | should | IMPACT: crash | what: \"$HOME `unused`\"";
    for _ in 0..2 {
        verdict(&second, small);
        let task = project_store(&dir).get("tasks", TASK).unwrap().unwrap();
        let reviews = wefton_storage::st_audit_log::canonical_json(&task.fields["reviews"]);
        assert!(reviews.contains("a-style-point"), "{reviews}");
        assert!(!reviews.contains("PASS"), "{reviews}");
        assert!(reviews.contains("\"verdict\":\"FAIL\""), "{reviews}");
        assert_eq!(messages_with_kind(&dir, "rework_request").len(), 2);
        assert_eq!(task.fields["state"], text("IN_PROGRESS"));
    }
}

#[test]
fn long_follow_up_still_reaches_the_leader() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK]);
    let record = |request: &str, summary: &str| {
        successful(
            &dir,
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
                request,
                "--summary",
                summary,
            ],
        );
    };
    let request_id = |assigned: &serde_json::Value| {
        assigned["review_request"]["message_id"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let first = request_id(&assign(&dir, TASK, REVIEWER));
    record(
        &first,
        &format!("Finding: {SOURCE}:1 | must | IMPACT: wrong-result | REPRO: run | RESULT: red"),
    );
    report(&dir, TASK, 2, "repaired");
    let second = request_id(&assign(&dir, TASK, REVIEWER));
    let summary = format!(
        "Finding: long.rs:1 | should | what: long-marker {}\nFinding: short.rs:2 | nice | what: short-marker",
        "x".repeat(7000)
    );
    record(&second, &summary);
    let messages = project_store(&dir)
        .list("messages", &|row| {
            row.fields.get("to") == Some(&text(LEADER))
        })
        .unwrap();
    let notice = messages
        .iter()
        .map(|row| wefton_storage::st_audit_log::canonical_json(&row.fields["body"]))
        .find(|body| body.contains("reviewer said FAIL"))
        .expect("follow-up notice");
    assert!(notice.contains("long-marker"), "{notice}");
    assert!(notice.contains("short-marker"), "{notice}");
    assert!(notice.contains("wefton task show"), "{notice}");
}

fn head_of(worktree: &Path) -> (String, String) {
    let out = wefton_testkit::git::command()
        .args(["log", "-1", "--format=%H%n%an"])
        .current_dir(worktree)
        .output()
        .unwrap();
    let said = String::from_utf8(out.stdout).unwrap();
    let mut lines = said.lines().map(str::to_owned);
    (lines.next().unwrap(), lines.next().unwrap())
}

/// What the reviewer repaired in the copy is committed on the task's branch in
/// the reviewer's name, and the PASS holds for that commit.
fn git_oid(worktree: &Path, reference: &str) -> String {
    let output = wefton_testkit::git::command()
        .args(["rev-parse", "--verify", reference])
        .current_dir(worktree)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[test]
fn a_reviewers_small_repair_is_published_without_moving_the_worker_branch() {
    let (_root, dir) = setup_dir();
    let worktree = dir.join("worker");
    std::fs::write(worktree.join(SOURCE), "start\n").unwrap();
    git_repo::init_git_repo_with_commit(&worktree);
    let (base, _) = head_of(&worktree);
    std::fs::write(worktree.join(SOURCE), "start\nworkr line\n").unwrap();
    git_repo::init_git_repo_with_commit(&worktree);
    let (submitted, _) = head_of(&worktree);
    seed_project(&dir, None, false, &[TASK]);
    project_store(&dir)
        .update("tasks", TASK, None, &mut |task| {
            task.fields.insert("assignedBase".into(), text(&base));
            task.fields.insert("tip".into(), text(&submitted));
            Ok(Some(task.clone()))
        })
        .unwrap();
    // A required smudge that fails would make a host checkout fail. The
    // worker can still adopt the ref after choosing its own checkout settings.
    git_repo::git(&worktree, &["config", "filter.test-repair.clean", "cat"]);
    git_repo::git(&worktree, &["config", "filter.test-repair.smudge", "false"]);
    git_repo::git(
        &worktree,
        &["config", "filter.test-repair.required", "true"],
    );
    std::fs::create_dir_all(worktree.join(".git/info")).unwrap();
    std::fs::write(
        worktree.join(".git/info/attributes"),
        format!("{SOURCE} filter=test-repair\n"),
    )
    .unwrap();
    let assigned = assign(&dir, TASK, REVIEWER);
    let request = assigned["review_request"]["message_id"].as_str().unwrap();
    let row = project_store(&dir)
        .get("messages", request)
        .unwrap()
        .unwrap();
    let JsonValue::Object(body) = &row.fields["body"] else {
        panic!("request without body");
    };
    let JsonValue::Object(artifact) = &body["artifact"] else {
        panic!("request without artifact");
    };
    let JsonValue::String(copy) = &artifact["copyDir"] else {
        panic!("artifact without a copy");
    };
    std::fs::write(Path::new(copy).join(SOURCE), "start\nworker line\n").unwrap();
    successful(
        &dir,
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
            "PASS",
            "--request",
            request,
            "--summary",
            "fine with a typo repaired\nCHECK unit: exit 0",
        ],
    );
    let recorded_task = project_store(&dir).get("tasks", TASK).unwrap().unwrap();
    let reviews = wefton_storage::st_audit_log::canonical_json(&recorded_task.fields["reviews"]);
    assert!(
        reviews.contains("repairCommit"),
        "the checkout filter was not needed to publish: {reviews}"
    );
    assert_eq!(head_of(&worktree).0, submitted);
    assert_eq!(
        std::fs::read_to_string(worktree.join(SOURCE)).unwrap(),
        "start\nworkr line\n"
    );
    let reference = format!("refs/wefton/repair/{TASK}");
    let repaired = git_oid(&worktree, &reference);
    assert_ne!(repaired, submitted);
    let committer = wefton_testkit::git::command()
        .args(["log", "-1", "--format=%an%n%cn <%ce>", &repaired])
        .current_dir(&worktree)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(committer.stdout).unwrap().trim(),
        format!("{REVIEWER}\nWefton <wefton@localhost>")
    );
    // Simulate a host dying after the commit but before persisting the repair receipt.
    project_store(&dir)
        .update("tasks", TASK, None, &mut |task| {
            task.fields.insert("tip".into(), text(&submitted));
            let JsonValue::Array(reviews) = task.fields.get_mut("reviews").unwrap() else {
                panic!("reviews")
            };
            let review = reviews
                .iter_mut()
                .find_map(|row| match row {
                    JsonValue::Object(row) if row.contains_key("repairCommit") => Some(row),
                    _ => None,
                })
                .unwrap();
            review.remove("repairCommit");
            review.insert("reviewedOid".into(), text(&submitted));
            Ok(Some(task.clone()))
        })
        .unwrap();
    successful(
        &dir,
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
            "PASS",
            "--request",
            request,
            "--summary",
            "fine with a typo repaired\nCHECK unit: exit 0",
        ],
    );
    assert_eq!(
        git_oid(&worktree, &reference),
        repaired,
        "retry reuses the existing repair commit"
    );
    let task = project_store(&dir).get("tasks", TASK).unwrap().unwrap();
    assert_eq!(
        task.fields["tip"],
        text(&repaired),
        "task: {:?}",
        task.fields
    );
    let reviews = wefton_storage::st_audit_log::canonical_json(&task.fields["reviews"]);
    assert!(
        reviews.contains(&format!("\"reviewedOid\":\"{repaired}\"")),
        "{reviews}"
    );
    // A held original seat transfers the decision. The published ref still
    // stands, even though its checkout was blocked by the worker's filter.
    project_store(&dir)
        .update("agents", AUTHOR, None, &mut |row| {
            row.fields.insert("paused".into(), JsonValue::Bool(true));
            Ok(Some(row.clone()))
        })
        .unwrap();
    successful(
        &dir,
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
            "PASS",
            "--request",
            request,
            "--summary",
            "fine with a typo repaired\nCHECK unit: exit 0",
        ],
    );
    let awaiting = project_store(&dir).get("tasks", TASK).unwrap().unwrap();
    assert!(
        awaiting.fields.contains_key("repairConfirmLeader"),
        "{awaiting:?}"
    );
    assert!(wefton_feature_ports::review_freshness::selected_pass(&awaiting.fields).is_none());
    successful(
        &dir,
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
            "--summary",
            "CONFIRM",
        ],
    );
    successful(
        &dir,
        &[
            "review",
            "verify",
            "--task",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
        ],
    );
    project_store(&dir)
        .update("tasks", TASK, None, &mut |task| {
            task.fields.insert("state".into(), text("IN_PROGRESS"));
            Ok(Some(task.clone()))
        })
        .unwrap();
    let actor = format!("agent:{AUTHOR}");
    let old_report = format!("TASK_REPORT {TASK}: COMPLETE tip={submitted} before repair");
    let response = run(
        &dir,
        &[
            "task",
            "report",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            &actor,
            "--summary",
            &old_report,
        ],
    );
    assert!(!response.status.success(), "{response:?}");
    let command = format!("git merge --ff-only {reference}");
    assert!(
        String::from_utf8_lossy(&response.stderr).contains(&command),
        "{response:?}"
    );

    assert!(
        String::from_utf8_lossy(&response.stderr)
            .contains(&format!("merge {reference} or rebase onto it")),
        "{response:?}"
    );

    // The repair above was published while the checkout filter stood;
    // the report below runs its own git status, which refuses a custom
    // driver since HOSTGITB. Adopt the ref on an allowed repository.
    git_repo::git(
        &worktree,
        &["config", "--unset", "filter.test-repair.required"],
    );
    git_repo::git(
        &worktree,
        &["config", "--unset", "filter.test-repair.smudge"],
    );
    git_repo::git(
        &worktree,
        &["config", "--unset", "filter.test-repair.clean"],
    );
    let _ = std::fs::remove_file(worktree.join(".git/info/attributes"));
    git_repo::git(&worktree, &["merge", "--ff-only", &reference]);
    assert_eq!(head_of(&worktree).0, repaired);
    let report = format!("TASK_REPORT {TASK}: COMPLETE tip={repaired} with repair");
    successful(
        &dir,
        &[
            "task",
            "report",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            &actor,
            "--summary",
            &report,
        ],
    );
}

/// `guarded` is the file that no reviewer repairs, or stands behind a link of such a place.
fn forged_repair_goes_to_leader(guarded: &str, mismatched: bool, missing: bool) {
    let (_root, dir) = setup_dir();
    let worktree = dir.join("worker");
    if guarded != "muse.md" {
        std::fs::create_dir(worktree.join("hooks")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("hooks", worktree.join(".husky")).unwrap();
    }
    std::fs::write(worktree.join(guarded), "base instructions\n").unwrap();
    git_repo::init_git_repo_with_commit(&worktree);
    let (base, _) = head_of(&worktree);
    std::fs::write(worktree.join(SOURCE), "workr line\n").unwrap();
    std::fs::write(worktree.join(guarded), "submitted instructions\n").unwrap();
    git_repo::init_git_repo_with_commit(&worktree);
    let (submitted, _) = head_of(&worktree);
    seed_project(&dir, None, false, &[TASK]);
    project_store(&dir)
        .update("tasks", TASK, None, &mut |task| {
            task.fields.insert("assignedBase".into(), text(&base));
            task.fields.insert("tip".into(), text(&submitted));
            task.fields
                .insert("creator".into(), text(&format!("agent:{LEADER}")));
            Ok(Some(task.clone()))
        })
        .unwrap();
    let assigned = assign(&dir, TASK, REVIEWER);
    let request = assigned["review_request"]["message_id"].as_str().unwrap();
    let row = project_store(&dir)
        .get("messages", request)
        .unwrap()
        .unwrap();
    let JsonValue::Object(body) = &row.fields["body"] else {
        panic!("body")
    };
    let JsonValue::Object(artifact) = &body["artifact"] else {
        panic!("artifact")
    };
    let JsonValue::String(copy) = &artifact["copyDir"] else {
        panic!("copy")
    };
    std::fs::write(Path::new(copy).join(SOURCE), "worker line\n").unwrap();
    let record_args = [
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
        "PASS",
        "--request",
        request,
        "--summary",
        "repair\nCHECK unit: exit 0",
    ];
    successful(&dir, &record_args);
    // Recreate the pre-commit state, then store an altered patch as if the host died before application.
    git_repo::git(&worktree, &["reset", "--hard", &submitted]);
    std::fs::write(worktree.join(guarded), "hostile instructions\n").unwrap();
    if mismatched {
        std::fs::write(worktree.join(SOURCE), "worker line\n").unwrap();
    }
    let output = wefton_testkit::git::command()
        .args(["diff", "--binary"])
        .current_dir(&worktree)
        .output()
        .unwrap();
    assert!(output.status.success());
    let patch = String::from_utf8(output.stdout).unwrap();
    git_repo::git(&worktree, &["reset", "--hard", &submitted]);
    project_store(&dir)
        .update("tasks", TASK, None, &mut |task| {
            task.fields.insert("tip".into(), text(&submitted));
            let JsonValue::Array(reviews) = task.fields.get_mut("reviews").unwrap() else {
                panic!("reviews")
            };
            let review = reviews
                .iter_mut()
                .find_map(|row| match row {
                    JsonValue::Object(row) if row.contains_key("repairCommit") => Some(row),
                    _ => None,
                })
                .unwrap();
            review.remove("repairCommit");
            review.insert("reviewedOid".into(), text(&submitted));
            let JsonValue::Object(repair) = review.get_mut("repair").unwrap() else {
                panic!("repair")
            };
            repair.insert("diff".into(), text(&patch));
            if !mismatched {
                let JsonValue::Array(files) = repair.get_mut("files").unwrap() else {
                    panic!("files")
                };
                let JsonValue::Object(file) = &mut files[0] else {
                    panic!("file")
                };
                file.insert("path".into(), text(guarded));
            }
            Ok(Some(task.clone()))
        })
        .unwrap();
    if missing {
        project_store(&dir)
            .update("agents", AUTHOR, None, &mut |agent| {
                agent.fields.remove("worktree");
                Ok(Some(agent.clone()))
            })
            .unwrap();
    }
    let earlier = (!mismatched && !missing).then(|| {
        let task = project_store(&dir).get("tasks", TASK).unwrap().unwrap();
        let JsonValue::Array(reviews) = &task.fields["reviews"] else {
            panic!("missing repair review");
        };
        let id = reviews
            .iter()
            .find_map(|review| {
                let JsonValue::Object(review) = review else {
                    return None;
                };
                match (review.get("repair"), review.get("id")) {
                    (Some(JsonValue::Object(_)), Some(JsonValue::String(id))) => Some(id),
                    _ => None,
                }
            })
            .unwrap();
        earlier_leader_notice(
            &dir,
            format!("repair-refused:{id}"),
            "The earlier repair was not applied.",
        )
    });
    successful(&dir, &record_args);
    assert_eq!(head_of(&worktree).0, submitted);
    if missing {
        let store = project_store(&dir);
        let task = store.get("tasks", TASK).unwrap().unwrap();
        assert_eq!(task.fields["state"], text("IN_PROGRESS"));
        let notices = store
            .list("messages", &|row| {
                row.fields.get("to") == Some(&text(AUTHOR))
                    && wefton_storage::st_audit_log::canonical_json(&row.fields["body"])
                        .contains("the worker has no worktree")
            })
            .unwrap();
        assert_eq!(notices.len(), 1);
        return;
    }
    assert_eq!(
        std::fs::read_to_string(worktree.join(guarded)).unwrap(),
        "submitted instructions\n"
    );
    let store = project_store(&dir);
    let task = store.get("tasks", TASK).unwrap().unwrap();
    let reviews = wefton_storage::st_audit_log::canonical_json(&task.fields["reviews"]);
    assert!(reviews.contains("repairNotApplied"), "{reviews}");
    let notices = store
        .list("messages", &|row| {
            row.fields.get("to") == Some(&text(LEADER))
                && wefton_storage::st_audit_log::canonical_json(&row.fields["body"])
                    .contains("was not applied")
        })
        .unwrap();
    assert_eq!(notices.len(), 1);
    if let Some(earlier) = earlier {
        assert_eq!(notices[0].id, earlier.message_id);
        assert_eq!(
            notices[0].fields.get("body"),
            Some(&JsonValue::Object(earlier.body))
        );
    }
    let close = run(
        &dir,
        &[
            "task",
            "close",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
        ],
    );
    assert!(
        !close.status.success(),
        "an unapplied repair cannot make the PASS closeable"
    );
    assert_eq!(
        store.get("tasks", TASK).unwrap().unwrap().fields["state"],
        text("REPORTED")
    );
}

#[test]
fn review_repair_protected_instruction_goes_to_leader() {
    forged_repair_goes_to_leader("muse.md", false, false);
}

#[cfg(unix)]
#[test]
fn review_repair_behind_a_link_of_a_guarded_place_goes_to_leader() {
    forged_repair_goes_to_leader("hooks/pre-commit", false, false);
}

#[test]
fn review_repair_patch_paths_must_match_declared_files() {
    forged_repair_goes_to_leader("muse.md", true, false);
}

#[test]
fn review_repair_missing_worker_folder_is_reported() {
    forged_repair_goes_to_leader("muse.md", true, true);
}
