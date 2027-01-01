//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness::review_loop::*;
use crate::harness::time_fmt::iso_ms;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::StorePort;
use wefton_storage::st_store::FileStore;

use crate::harness::git_repo;

const NEW_WORKER: &str = "agent_0000000000000000000000000000aa20";
const OTHER_WORKER: &str = "agent_0000000000000000000000000000aa21";
const DIFF_TIP: &str = "diff-tip-marker-0123abcdef";

fn setup_dir() -> (TempRoot, PathBuf) {
    let root = TempRoot(tempfile::tempdir().unwrap());
    let dir = root.path().join("wf12 審查");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let worktree = dir.join("worker");
    std::fs::create_dir(&worktree).unwrap();
    std::fs::write(worktree.join(SOURCE), "initial").unwrap();
    git_repo::git(
        &worktree,
        &["init", "-b", &git_repo::worker_branch(PROJECT, "worker")],
    );
    git_repo::init_git_repo_with_commit(&worktree);
    (root, dir)
}

fn put_agent(store: &FileStore, worktree: &str, id: &str, role: &str, model: &str) {
    put(
        store,
        "agents",
        id,
        [
            ("projectId", text(PROJECT)),
            ("role", text(role)),
            ("name", text(role)),
            ("status", text("IDLE")),
            ("paused", JsonValue::Bool(true)),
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
            ("worktree", text(worktree)),
        ],
    );
}

fn seed_project(
    dir: &Path,
    max_rounds: Option<u32>,
    with_fresh_worker: bool,
    with_fresh_reviewer: bool,
    tasks: &[&str],
) {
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
    let wt = worktree.to_str().unwrap();
    put_agent(&store, wt, AUTHOR, "worker", "gpt-5.6-terra");
    put_agent(&store, wt, REVIEWER, "reviewer", "gpt-5.6-sol");
    put_agent(&store, wt, LEADER, "leader", "gpt-5.6-terra");
    if with_fresh_reviewer {
        put_agent(&store, wt, FRESH, "reviewer", "claude-opus-4-6");
    }
    if with_fresh_worker {
        // Insert the larger id first: selection must be by sorted id, not insertion order.
        put_agent(&store, wt, OTHER_WORKER, "worker", "gpt-5.6-terra");
        put_agent(&store, wt, NEW_WORKER, "worker", "gpt-5.6-terra");
    }
    for task in tasks {
        put(
            &store,
            "tasks",
            task,
            [
                ("projectId", text(PROJECT)),
                ("assignee", text(AUTHOR)),
                ("state", text("REPORTED")),
                ("description", text("brief-marker repair the file")),
                ("summary", text("prior-conversation-marker")),
                ("priorConversation", text("prior-conversation-marker")),
                ("tip", text(DIFF_TIP)),
                ("reportRevision", number(1)),
                ("mod", wefton_mods::core::builtin_selection().to_json()),
            ],
        );
        seed_runner_evidence(&store, task, 1, 2);
    }
}

fn report_as(dir: &Path, task: &str, revision: u64, worker: &str) {
    let actor = format!("agent:{worker}");
    // A swap moves the owner epoch with the seat: carry the current one, as
    // a worker reads it from its assignment. Epoch 0 carries as before.
    let epoch = project_store(dir)
        .get("tasks", task)
        .ok()
        .flatten()
        .and_then(|row| match row.fields.get("ownerEpoch") {
            Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(value.to_string()),
            _ => None,
        })
        .unwrap_or_else(|| "0".to_string());
    git_repo::init_git_repo_with_commit(&dir.join("worker"));
    let summary = git_repo::worker_report(
        &dir.join("worker"),
        task,
        &format!("report revision {revision}"),
    );
    let reported = json(successful(
        dir,
        &[
            "task",
            "report",
            task,
            "--actor",
            &actor,
            "--summary",
            &summary,
            "--owner-epoch",
            &epoch,
        ],
    ));
    assert_eq!(reported["reportRevision"], revision, "report by {worker}");
    seed_runner_evidence(&project_store(dir), task, revision, 2);
}

fn fail_with(dir: &Path, task: &str, request: &str, summary: &str) -> serde_json::Value {
    let signer = format!("agent:{REVIEWER}");
    let output = run(
        dir,
        &[
            "review",
            "record",
            task,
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
            summary,
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    json(output)
}

fn rework_round_msg(dir: &Path, round: u64) -> wefton_state_ports::store::StoredRecord {
    messages_with_kind(dir, "rework_request").into_iter().find(|m| {
        matches!(&m.fields["body"], JsonValue::Object(body) if body.get("round") == Some(&number(round)))
    }).unwrap_or_else(|| panic!("rework round {round} message must exist"))
}

fn body_json(message: &wefton_state_ports::store::StoredRecord) -> String {
    wefton_storage::st_audit_log::canonical_json(&message.fields["body"])
}

fn body_text(message: &wefton_state_ports::store::StoredRecord) -> String {
    match &message.fields["body"] {
        JsonValue::Object(body) => match body.get("text") {
            Some(JsonValue::String(s)) => s.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

fn task_field(dir: &Path, task: &str, key: &str) -> JsonValue {
    project_store(dir)
        .get("tasks", task)
        .unwrap()
        .unwrap()
        .fields
        .get(key)
        .cloned()
        .unwrap_or(JsonValue::Null)
}

fn swap_audits(dir: &Path, task: &str) -> Vec<wefton_state_ports::store::StoredRecord> {
    project_store(dir)
        .list("notice-audit", &|row| {
            row.fields.get("kind") == Some(&text("worker_swap"))
                && row.fields.get("taskId") == Some(&text(task))
        })
        .unwrap()
}

/// Drive initial FAIL (round1) and FAIL (round2), both to AUTHOR.
/// Returns nothing; the next FAIL (of round 2) enters round 3.
fn drive_rounds_1_2(dir: &Path, task: &str) {
    let assigned = assign(dir, task, REVIEWER);
    let req1 = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    fail_with(dir, task, &req1, "finding-initial");
    report_as(dir, task, 2, AUTHOR);
    let assigned = assign(dir, task, REVIEWER);
    let req2 = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    fail_with(dir, task, &req2, "finding-round1");
    report_as(dir, task, 3, AUTHOR);
}

fn age_message_minutes_ago(dir: &Path, message_id: &str, minutes: i64) {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let stamp = iso_ms(now_ms - minutes * 60_000);
    project_store(dir)
        .update("messages", message_id, None, &mut |row| {
            row.fields.insert("queued_at".into(), text(&stamp));
            Ok(Some(row.clone()))
        })
        .unwrap();
}

fn timer_sweep(dir: &Path) {
    let output = run(dir, &["runner", "run", "--once", "--project", PROJECT]);
    assert!(
        output.status.success(),
        "runner sweep: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn timer_alert_for(dir: &Path, key: &str) -> wefton_state_ports::store::StoredRecord {
    let store = project_store(dir);
    assert!(
        store.get("runner-alerts", key).unwrap().is_some(),
        "alert key {key} must be recorded"
    );
    store
        .list("messages", &|_| true)
        .unwrap()
        .into_iter()
        .find(|m| m.fields.get("idempotency_key") == Some(&text(key)))
        .unwrap_or_else(|| panic!("alert message {key} must exist"))
}

#[test]
fn r1_initial_fail_rework_to_author_continue() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, true, false, &[TASK]);
    bind(&dir.join("projects").join(PROJECT))
        .update("tasks", TASK, None, &mut |record| {
            record.fields.insert(
                "brief".into(),
                text(
                    "GOAL: repair the file\nLIMITS:\nKeep the offline parser.\nCHECKS: run locally",
                ),
            );
            Ok(Some(record.clone()))
        })
        .unwrap();
    let assigned = assign(&dir, TASK, REVIEWER);
    let req = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    fail_with(&dir, TASK, &req, "first-finding");
    let msg = rework_round_msg(&dir, 1);
    assert_eq!(msg.fields["to"], text(AUTHOR));
    assert_eq!(msg.fields["contextPolicy"], text("continue"));
    let body = body_json(&msg);
    assert!(body.contains("first-finding"), "{body}");
    let prompt = body_text(&msg);
    assert!(prompt.contains("Keep the offline parser."), "{prompt}");
    assert!(!prompt.contains("CHECKS: run locally"), "{prompt}");
    assert!(!body.contains("prior-conversation-marker"), "{body}");
}

#[test]
fn r2_round1_fail_rework_to_author_continue() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, true, false, &[TASK]);
    drive_rounds_1_2(&dir, TASK);
    let msg = rework_round_msg(&dir, 2);
    assert_eq!(msg.fields["to"], text(AUTHOR));
    assert_eq!(msg.fields["contextPolicy"], text("continue"));
    let body = body_json(&msg);
    assert!(body.contains("finding-round1"), "{body}");
    assert!(!body.contains("finding-initial"), "{body}");
}

#[test]
fn r3_leader_handoff_after_three_admitted_repairs() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, true, false, &[TASK]);
    drive_rounds_1_2(&dir, TASK);
    let assigned = assign(&dir, TASK, REVIEWER);
    let req3 = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    fail_with(&dir, TASK, &req3, "finding-round2-latest");
    // Admitted; report it as whoever the current assignee is
    // (AUTHOR on the base, the fresh worker after the swap) and FAIL round 3.
    let current = match task_field(&dir, TASK, "assignee") {
        JsonValue::String(s) => s,
        other => panic!("assignee {other:?}"),
    };
    report_as(&dir, TASK, 4, &current);
    let assigned = assign(&dir, TASK, REVIEWER);
    let req4 = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    // FAIL by reviewer through the plain harness (no summary needed).
    let failed = record_ok(&dir, TASK, REVIEWER, "FAIL", &req4);
    assert_eq!(failed["reworkLimitReached"], true);
    let record = loop_record(&dir, TASK);
    assert_eq!(loop_str(&record, "status"), "needs_owner");
    assert_eq!(loop_u32(&record, "charged"), 3);
    let verdicts = match &record.fields["verdicts"] {
        JsonValue::Object(map) => map.len(),
        other => panic!("verdicts {other:?}"),
    };
    // Observed base behaviour: verdicts are keyed by reviewed round 0,1,2,3
    // (initial FAIL plus rounds 1-3), while charged counts admitted repairs (3).
    assert_eq!(
        verdicts, 4,
        "FAIL verdicts for reviewed rounds 0..3 in loop record"
    );
    assert_eq!(messages_with_kind(&dir, "rework_request").len(), 3);
    assert_eq!(messages_with_kind(&dir, "rework_limit").len(), 1);
    // One leader message: the loop closes silently because the route already
    // told the leader about this limited FAIL.
    assert_eq!(messages_with_kind(&dir, "owner_notice").len(), 0);
    // Duplicate FAIL adds neither notice.
    record_ok(&dir, TASK, REVIEWER, "FAIL", &req4);
    assert_eq!(messages_with_kind(&dir, "owner_notice").len(), 0);
    assert_eq!(messages_with_kind(&dir, "rework_limit").len(), 1);
    assert_eq!(loop_u32(&loop_record(&dir, TASK), "charged"), 3);
}

#[test]
fn r4_timer_sweep_recognises_queued_rework_request() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, true, false, &[TASK]);
    let assigned = assign(&dir, TASK, REVIEWER);
    let req = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    fail_with(&dir, TASK, &req, "first-finding");
    let msg = rework_round_msg(&dir, 1);
    age_message_minutes_ago(&dir, &msg.id, 17);
    timer_sweep(&dir);
    let key = format!("rework_request:{}:15", msg.id);
    let alert = timer_alert_for(&dir, &key);
    let text = body_text(&alert);
    assert!(
        text.contains(AUTHOR),
        "alert must name worker {AUTHOR}: {text}"
    );
    assert!(text.contains("重做"), "{text}");
}

/// The new worker has a folder of its own that moved on since it was cut.
/// Returns the commit it stands at.
fn own_folder_that_moved(dir: &Path) -> String {
    let fresh = dir.join("fresh");
    std::fs::create_dir(&fresh).unwrap();
    std::fs::write(fresh.join(SOURCE), "later main").unwrap();
    git_repo::git(&fresh, &["init", "-b", "main"]);
    git_repo::init_git_repo_with_commit(&fresh);
    let head = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&fresh)
        .output()
        .unwrap();
    let head = String::from_utf8(head.stdout).unwrap().trim().to_owned();
    project_store(dir)
        .update("agents", NEW_WORKER, None, &mut |record| {
            let folder = text(fresh.to_str().unwrap());
            record.fields.insert("worktree".into(), folder);
            record.fields.insert("base".into(), text(&"1".repeat(40)));
            Ok(Some(record.clone()))
        })
        .unwrap();
    head
}

#[test]
fn n1_swap_entering_round3_assigns_fresh_worker_new_conversation() {
    swap_in_round_three(false);
}

// The new worker's folder is in the data folder: asking it where it stands
// needs the sandbox.
#[test]
fn real_iso_n1_swap_takes_the_start_commit_from_the_new_workers_folder() {
    swap_in_round_three(true);
}

fn swap_in_round_three(own_folder: bool) {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, true, false, &[TASK]);
    let head = own_folder.then(|| own_folder_that_moved(&dir));
    drive_rounds_1_2(&dir, TASK);
    let assigned = assign(&dir, TASK, REVIEWER);
    let req3 = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    fail_with(&dir, TASK, &req3, "finding-round2-latest");
    if let Some(head) = &head {
        assert_eq!(task_field(&dir, TASK, "assignedBase"), text(head));
    }
    // Exactly one message, to the fresh worker, fresh policy.
    let round3: Vec<_> = messages_with_kind(&dir, "rework_request").into_iter().filter(|m| {
        matches!(&m.fields["body"], JsonValue::Object(b) if b.get("round") == Some(&number(3)))
    }).collect();
    assert_eq!(round3.len(), 1);
    let msg = &round3[0];
    assert_eq!(msg.fields["to"], text(NEW_WORKER));
    assert_eq!(msg.fields["contextPolicy"], text("fresh"));
    let review_id = match &msg.fields["body"] {
        JsonValue::Object(body) => match body.get("reviewId") {
            Some(JsonValue::String(id)) => id.clone(),
            other => panic!("round-3 request names no review: {other:?}"),
        },
        other => panic!("round-3 request has no body: {other:?}"),
    };
    let expected_key = wefton_review_rules::review_directives::rework_request_key(TASK, &review_id);
    assert_eq!(
        msg.fields.get("idempotency_key"),
        Some(&text(&expected_key))
    );
    // Body: L3 brief + diff reference + latest findings only.
    let body = body_json(msg);
    assert!(body.contains("brief-marker"), "{body}");
    let current_tip = match task_field(&dir, TASK, "tip") {
        JsonValue::String(s) => s,
        other => panic!("tip {other:?}"),
    };
    assert!(
        !current_tip.is_empty() && body.contains(&current_tip),
        "diff reference must name current tip {current_tip}: {body}"
    );
    assert!(body.contains("finding-round2-latest"), "{body}");
    assert!(!body.contains("finding-initial"), "{body}");
    assert!(!body.contains("finding-round1"), "{body}");
    assert!(!body.contains("prior-conversation-marker"), "{body}");
    let text_body = body_text(msg);
    assert!(
        text_body.contains("新工作者"),
        "zh-TW handover text required: {text_body}"
    );
    assert!(
        text_body.contains("New worker"),
        "EN handover text required: {text_body}"
    );
    // Task reassigned, counter not reset.
    assert_eq!(task_field(&dir, TASK, "assignee"), text(NEW_WORKER));
    assert_eq!(task_field(&dir, TASK, "reworkRound"), number(3));
    let record = loop_record(&dir, TASK);
    assert_eq!(loop_u32(&record, "charged"), 3);
    assert_eq!(loop_str(&record, "status"), "open");
    // Exactly one swap audit naming old and new worker.
    let audits = swap_audits(&dir, TASK);
    assert_eq!(audits.len(), 1);
    assert_eq!(
        audits[0].fields.get("idempotencyKey"),
        Some(&text(&format!("fix-loop-worker-swap:{TASK}:{review_id}")))
    );
    assert_eq!(audits[0].fields.get("oldWorker"), Some(&text(AUTHOR)));
    assert_eq!(audits[0].fields.get("newWorker"), Some(&text(NEW_WORKER)));
    // Replay of the same FAIL: no duplicate message or audit.
    fail_with(&dir, TASK, &req3, "finding-round2-latest");
    assert_eq!(swap_audits(&dir, TASK).len(), 1);
    assert_eq!(messages_with_kind(&dir, "rework_request").len(), 3);
    assert_eq!(task_field(&dir, TASK, "assignee"), text(NEW_WORKER));
    // Timer sweep still fires for the message and names the new worker.
    age_message_minutes_ago(&dir, &msg.id, 17);
    timer_sweep(&dir);
    let key = format!("rework_request:{}:15", msg.id);
    let alert = timer_alert_for(&dir, &key);
    let text = body_text(&alert);
    assert!(
        text.contains(NEW_WORKER),
        "alert must name new worker: {text}"
    );
}

#[test]
fn n2_no_fresh_worker_escalates_to_owner_without_round3() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, false, &[TASK]);
    drive_rounds_1_2(&dir, TASK);
    let assigned = assign(&dir, TASK, REVIEWER);
    let req3 = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    fail_with(&dir, TASK, &req3, "finding-round2-latest");
    assert_eq!(
        messages_with_kind(&dir, "rework_request").len(),
        2,
        "no round-3 rework may be admitted"
    );
    assert_eq!(task_field(&dir, TASK, "assignee"), text(AUTHOR));
    assert!(swap_audits(&dir, TASK).is_empty());
    let record = loop_record(&dir, TASK);
    assert_eq!(loop_str(&record, "status"), "needs_owner");
    let owners = messages_with_kind(&dir, "owner_notice");
    assert_eq!(owners.len(), 1);
    assert_eq!(owners[0].fields["to"], text(LEADER));
}

#[test]
fn n3_limit2_has_no_round3_or_swap() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(2), true, false, &[TASK]);
    drive_rounds_1_2(&dir, TASK);
    let assigned = assign(&dir, TASK, REVIEWER);
    let req3 = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let failed = record_ok(&dir, TASK, REVIEWER, "FAIL", &req3);
    assert_eq!(failed["reworkLimitReached"], true);
    assert_eq!(messages_with_kind(&dir, "rework_request").len(), 2);
    assert!(swap_audits(&dir, TASK).is_empty());
    assert_eq!(task_field(&dir, TASK, "assignee"), text(AUTHOR));
}

#[test]
fn n3_limit5_swap_then_round4_takeover_worker_follows_assignee() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), true, true, &[TASK]);
    drive_rounds_1_2(&dir, TASK);
    let assigned = assign(&dir, TASK, REVIEWER);
    let req3 = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    fail_with(&dir, TASK, &req3, "finding-round2-latest");
    assert_eq!(task_field(&dir, TASK, "assignee"), text(NEW_WORKER));
    report_as(&dir, TASK, 4, NEW_WORKER);
    let assigned = assign(&dir, TASK, REVIEWER);
    let req4 = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(&dir, TASK, REVIEWER, "FAIL", &req4);
    let record = loop_record(&dir, TASK);
    let takeover = match record.fields.get("takeover") {
        Some(JsonValue::Object(map)) => map.clone(),
        other => panic!("takeover {other:?}"),
    };
    assert_eq!(
        takeover.get("reviewer"),
        Some(&text(FRESH)),
        "reviewer assertion unchanged"
    );
    assert_eq!(
        takeover.get("worker"),
        Some(&text(NEW_WORKER)),
        "worker follows swapped assignee"
    );
    assert_eq!(swap_audits(&dir, TASK).len(), 1);
}

#[test]
fn n3_limit6_swaps_once_never_again() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(6), true, false, &[TASK]);
    drive_rounds_1_2(&dir, TASK);
    let assigned = assign(&dir, TASK, REVIEWER);
    let req3 = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    fail_with(&dir, TASK, &req3, "finding-round2-latest");
    assert_eq!(task_field(&dir, TASK, "assignee"), text(NEW_WORKER));
    // FAIL round 3 -> round 4; FAIL round 4 -> round 5. No second swap.
    report_as(&dir, TASK, 4, NEW_WORKER);
    let a4 = assign(&dir, TASK, REVIEWER);
    record_ok(
        &dir,
        TASK,
        REVIEWER,
        "FAIL",
        a4["review_request"]["message_id"].as_str().unwrap(),
    );
    report_as(&dir, TASK, 5, NEW_WORKER);
    let a5 = assign(&dir, TASK, REVIEWER);
    record_ok(
        &dir,
        TASK,
        REVIEWER,
        "FAIL",
        a5["review_request"]["message_id"].as_str().unwrap(),
    );
    assert_eq!(swap_audits(&dir, TASK).len(), 1);
    assert_eq!(task_field(&dir, TASK, "assignee"), text(NEW_WORKER));
    let round5 = rework_round_msg(&dir, 5);
    assert_eq!(round5.fields["to"], text(NEW_WORKER));
    assert_eq!(round5.fields["contextPolicy"], text("continue"));
}

/// The printed command, run as a shell runs it.
fn run_printed(dir: &Path, printed: &str) -> std::process::Output {
    let bin = std::path::Path::new(env!("CARGO_BIN_EXE_wefton"))
        .parent()
        .unwrap();
    std::process::Command::new("sh")
        .args(["-c", printed])
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .env("WEFTON_DATA_DIR", dir)
        .output()
        .unwrap()
}

fn printed(text: &str) -> &str {
    let start = text.find("`wefton ").unwrap_or_else(|| panic!("{text}")) + 1;
    &text[start..start + text[start..].find('`').unwrap()]
}

#[test]
fn the_leader_hears_of_a_hand_over_and_words_to_the_old_seat_are_refused() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, true, false, &[TASK]);
    let leader = format!("agent:{LEADER}");
    successful(
        &dir,
        &[
            "leader",
            "acquire",
            "--project",
            PROJECT,
            "--agent",
            LEADER,
            "--actor",
            "human:test",
        ],
    );
    drive_rounds_1_2(&dir, TASK);
    let assigned = assign(&dir, TASK, REVIEWER);
    let request = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    fail_with(&dir, TASK, &request, "finding-round2-latest");
    let JsonValue::String(current) = task_field(&dir, TASK, "assignee") else {
        panic!("no assignee");
    };
    assert_ne!(current, AUTHOR);
    let told: Vec<_> = messages_with_kind(&dir, "worker_swap")
        .into_iter()
        .filter(|message| message.fields.get("to") == Some(&text(LEADER)))
        .collect();
    assert_eq!(told.len(), 1, "{told:?}");
    let notice = body_text(&told[0]);
    assert!(
        notice.contains(AUTHOR) && notice.contains(&current),
        "{notice}"
    );

    let to_old = run(
        &dir,
        &[
            "message",
            "send",
            AUTHOR,
            "keep the leader's name",
            "--task",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            &leader,
        ],
    );
    assert!(!to_old.status.success());
    let refusal = String::from_utf8_lossy(&to_old.stderr).into_owned();
    assert!(refusal.contains("nothing was sent"), "{refusal}");
    let sent_to = |seat: &str| {
        messages_with_kind(&dir, "steer")
            .into_iter()
            .filter(|message| message.fields.get("to") == Some(&text(seat)))
            .count()
    };
    assert_eq!(sent_to(AUTHOR), 0);
    let run_it = run_printed(&dir, printed(&refusal));
    assert!(
        run_it.status.success(),
        "{refusal}\n{}",
        String::from_utf8_lossy(&run_it.stderr)
    );
    assert_eq!(sent_to(&current), 1);
    let from_notice = run_printed(&dir, &printed(&notice).replace("<text>", "go on"));
    assert!(
        from_notice.status.success(),
        "{notice}\n{}",
        String::from_utf8_lossy(&from_notice.stderr)
    );
    assert_eq!(sent_to(&current), 2);
}

#[test]
fn the_failed_commit_reported_again_is_refused_without_a_review() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, false, &[TASK]);
    let assigned = assign(&dir, TASK, REVIEWER);
    let request = assigned["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    fail_with(&dir, TASK, &request, "fix the file");
    let actor = format!("agent:{AUTHOR}");
    let report = || {
        let summary = git_repo::worker_report(&dir.join("worker"), TASK, "repaired");
        run(
            &dir,
            &[
                "task",
                "report",
                TASK,
                "--actor",
                &actor,
                "--summary",
                &summary,
            ],
        )
    };
    let again = report();
    assert!(
        !again.status.success(),
        "the failed commit was accepted again"
    );
    let refusal = String::from_utf8_lossy(&again.stderr).into_owned();
    assert!(refusal.contains("commit the repair first"), "{refusal}");
    assert_eq!(task_field(&dir, TASK, "state"), text("IN_PROGRESS"));
    std::fs::write(dir.join("worker").join(SOURCE), "repaired").unwrap();
    let next = report();
    assert!(
        next.status.success(),
        "{}",
        String::from_utf8_lossy(&next.stderr)
    );
}
