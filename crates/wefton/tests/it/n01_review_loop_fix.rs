#![cfg(feature = "test-runtime")]

use crate::harness::review_loop::*;
use std::path::{Path, PathBuf};
use std::process::Output;

use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::StorePort;
use wefton_storage::st_store::FileStore;

#[path = "support/git_repo.rs"]
mod git_repo;

const SAME_MODEL: &str = "agent_0000000000000000000000000000aa10";
const ALT_SAME_VENDOR: &str = "agent_0000000000000000000000000000aa11";
const EXPLICIT_VENDOR: &str = "agent_0000000000000000000000000000aa12";

fn run_with_env(root: &Path, args: &[&str], env: &[(&str, &str)]) -> Output {
    let mut command = crate::harness::ext::wefton_command();
    command.args(args).arg("--data-dir").arg(root);
    for (key, value) in env {
        command.env(key, value);
    }
    command.output().unwrap()
}

fn spawn(
    root: &Path,
    args: &[&str],
    env: &[(&str, &str)],
) -> wefton_process::test_guard::ChildGuard {
    use std::process::Stdio;
    let mut command = crate::harness::ext::wefton_command();
    command.args(args).arg("--data-dir").arg(root);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    for (key, value) in env {
        command.env(key, value);
    }
    wefton_process::test_guard::ChildGuard::spawn(&mut command).unwrap()
}

fn setup_dir() -> (TempRoot, PathBuf) {
    let root = TempRoot(tempfile::tempdir().unwrap());
    let dir = root.path().join("loop fix 審查 資料");
    std::fs::create_dir_all(&dir).unwrap();
    println!("data dir: {}", dir.display());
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

fn put_agent(
    store: &FileStore,
    worktree: &str,
    id: &str,
    role: &str,
    model: &str,
    effort: &str,
    vendor: Option<&str>,
) {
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
    if let Some(vendor) = vendor {
        store
            .update("agents", id, None, &mut |row| {
                row.fields.insert("vendor".into(), text(vendor));
                Ok(Some(row.clone()))
            })
            .unwrap();
    }
}

fn seed_agents(store: &FileStore, worktree: &str, with_fresh: bool) {
    let mut agents: Vec<(&str, &str, &str, &str, Option<&str>)> = vec![
        (AUTHOR, "worker", "gpt-5.6-terra", "high", None),
        (REVIEWER, "reviewer", "gpt-5.6-sol", "high", None),
        (LEADER, "leader", "gpt-5.6-terra", "high", None),
    ];
    if with_fresh {
        agents.push((FRESH, "reviewer", "claude-opus-4-6", "high", None));
    }
    for (id, role, model, effort, vendor) in agents {
        put_agent(store, worktree, id, role, model, effort, vendor);
    }
}

fn seed_project(dir: &Path, max_rounds: Option<u32>, with_fresh: bool, tasks: &[&str]) {
    seed_project_with(dir, max_rounds, tasks, &[], with_fresh);
}

fn seed_project_with(
    dir: &Path,
    max_rounds: Option<u32>,
    tasks: &[&str],
    extra: &[(&str, &str, &str, &str, Option<&str>)],
    with_fresh: bool,
) {
    let worktree = dir.join("worker");
    put(
        &bind(dir),
        "projects",
        PROJECT,
        [
            ("repo", text(worktree.to_str().unwrap())),
            // No background runner: record/assign children queue work,
            // which would otherwise start a detached runner that outlives
            // the test's temp dir and recreates the database after cleanup.
            // The vendor answer is `prefer`: this rig predates the vendor
            // question, and its tests are about loops, not vendors.
            (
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
                            JsonValue::Object(
                                [("diversity".into(), JsonValue::String("prefer".into()))].into(),
                            ),
                        ),
                    ]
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
    for (id, role, model, effort, vendor) in extra {
        put_agent(
            &store,
            worktree.to_str().unwrap(),
            id,
            role,
            model,
            effort,
            *vendor,
        );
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
                ("description", text("repair the file")),
                ("summary", text("original report")),
                ("reportRevision", number(1)),
                ("mod", wefton_mods::core::builtin_selection().to_json()),
            ],
        );
        seed_runner_evidence(&store, task, 1, 2);
    }
}

fn diverged_audits(dir: &Path, task: &str) -> Vec<serde_json::Value> {
    let audit = std::fs::read_to_string(dir.join("audit.log")).unwrap();
    audit
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|event| {
            event["action"] == "review.fix_loop_diverged" && event["data"]["taskId"] == task
        })
        .collect()
}

#[test]
fn loop_first_fail_opens_record() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK]);
    let first = assign(&dir, TASK, REVIEWER);
    let request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let output = record(&dir, TASK, REVIEWER, "FAIL", &request);
    assert!(
        output.status.success(),
        "the first FAIL must create and synchronize its loop: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let failed = json(output);
    assert_eq!(failed["reworkRound"], 1);
    let record = loop_record(&dir, TASK);
    assert_eq!(loop_u32(&record, "limit"), 3);
    assert_eq!(loop_u32(&record, "charged"), 1);
    assert_eq!(loop_u32(&record, "next_round"), 1);
    assert_eq!(loop_str(&record, "status"), "open");
}

#[test]
fn review_record_keeps_brief_restrictions_in_rework() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK]);
    project_store(&dir)
        .update("tasks", TASK, None, &mut |task| {
            task.fields.insert(
                "brief".into(),
                text("goal: repair\nchecks: test\nlimits: - NO NETWORK:\n# NEVER DELETE:\nKeep the original data.\nreport: done"),
            );
            Ok(Some(task.clone()))
        })
        .unwrap();
    let first = assign(&dir, TASK, REVIEWER);
    let request = first["review_request"]["message_id"].as_str().unwrap();
    record_ok(&dir, TASK, REVIEWER, "FAIL", request);
    let messages = messages_with_kind(&dir, "rework_request");
    assert_eq!(messages.len(), 1);
    let body = format!("{:?}", messages[0].fields.get("body"));
    assert!(body.contains("NO NETWORK:"), "{body}");
    assert!(body.contains("NEVER DELETE:"), "{body}");
    assert!(body.contains("Keep the original data."), "{body}");
    assert!(!body.contains("report: done"), "{body}");
    record_ok(&dir, TASK, REVIEWER, "FAIL", request);
    assert_eq!(messages_with_kind(&dir, "rework_request").len(), 1);
}

#[test]
fn loop_fail_round_k_advances() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK]);
    let first = assign(&dir, TASK, REVIEWER);
    let request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let failed = record_ok(&dir, TASK, REVIEWER, "FAIL", &request);
    assert_eq!(failed["reworkRound"], 1);
    let record = loop_record(&dir, TASK);
    assert_eq!(loop_str(&record, "status"), "open");
    assert_eq!(loop_u32(&record, "charged"), 1);
    assert_eq!(loop_u32(&record, "next_round"), 1);
    let failed = record_ok(&dir, TASK, REVIEWER, "FAIL", &request);
    assert_eq!(failed["reworkRound"], 1);
    let still = loop_record(&dir, TASK);
    assert_eq!(loop_u32(&still, "charged"), 1);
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
    let takeover = match record.fields.get("takeover") {
        Some(JsonValue::Object(map)) => map.clone(),
        other => panic!("takeover pair must be stored, got {other:?}"),
    };
    assert_eq!(takeover.get("reviewer"), Some(&text(FRESH)));
    assert_eq!(takeover.get("worker"), Some(&text(AUTHOR)));
    report(&dir, TASK, 5, "report revision 5");
    let rerouted = assign(&dir, TASK, REVIEWER);
    assert_eq!(
        rerouted["reviewerAgentId"].as_str().unwrap(),
        FRESH,
        "the round-4 review must go to the stored takeover reviewer"
    );
}

#[test]
fn fix_m1_round_five_keeps_takeover() {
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
    report(&dir, TASK, 5, "report revision 5");
    let rerouted = assign(&dir, TASK, REVIEWER);
    assert_eq!(rerouted["reviewerAgentId"].as_str().unwrap(), FRESH);
    let request5 = rerouted["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let failed = record_ok(&dir, TASK, FRESH, "FAIL", &request5);
    assert_eq!(failed["reworkRound"], 5);
    let record = loop_record(&dir, TASK);
    assert_eq!(loop_str(&record, "status"), "open");
    let takeover = match record.fields.get("takeover") {
        Some(JsonValue::Object(map)) => map.clone(),
        other => panic!("takeover pair must be retained through round 5, got {other:?}"),
    };
    assert_eq!(
        takeover.get("reviewer"),
        Some(&text(FRESH)),
        "the round-4 takeover reviewer must stay pinned through round 5"
    );
    let stronger_audits = project_store(&dir)
        .list("notice-audit", &|row| {
            row.fields.get("kind") == Some(&text("stronger_pair"))
                && row.fields.get("taskId") == Some(&text(TASK))
        })
        .unwrap();
    assert_eq!(
        stronger_audits.len(),
        1,
        "no second stronger-pair notice may be audited at round 5"
    );
    assert_eq!(
        stronger_audits[0].fields.get("idempotencyKey"),
        Some(&text(&format!("fix-loop-stronger:{TASK}:4"))),
        "the one audited stronger-pair notice belongs to round 4"
    );
    report(&dir, TASK, 6, "report revision 6");
    let rerouted = assign(&dir, TASK, REVIEWER);
    assert_eq!(
        rerouted["reviewerAgentId"].as_str().unwrap(),
        FRESH,
        "the round-6 assign must route to the pinned takeover reviewer"
    );
}

#[test]
fn fix_m1_round_five_no_false_capacity() {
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
    project_store(&dir)
        .update("agents", REVIEWER, None, &mut |row| {
            row.fields.insert("status".into(), text("RETIRED"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    report(&dir, TASK, 5, "report revision 5");
    let rerouted = assign(&dir, TASK, REVIEWER);
    assert_eq!(rerouted["reviewerAgentId"].as_str().unwrap(), FRESH);
    let request5 = rerouted["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let failed = record_ok(&dir, TASK, FRESH, "FAIL", &request5);
    assert_eq!(failed["reworkRound"], 5);
    let record = loop_record(&dir, TASK);
    assert_eq!(
        loop_str(&record, "status"),
        "open",
        "the round-5 FAIL must keep the open loop instead of stranding it as needs_owner"
    );
    let takeover = match record.fields.get("takeover") {
        Some(JsonValue::Object(map)) => map.clone(),
        other => panic!("takeover pair must be retained through round 5, got {other:?}"),
    };
    assert_eq!(takeover.get("reviewer"), Some(&text(FRESH)));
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
    assert_eq!(failed["reworkLimitReached"], true);
    let record = loop_record(&dir, TASK_LIMIT);
    assert_eq!(loop_str(&record, "status"), "needs_owner");
    assert_eq!(loop_u32(&record, "limit"), 1);
    assert_eq!(loop_u32(&record, "charged"), 1);
    assert_eq!(messages_with_kind(&dir, "owner_notice").len(), 0);
    assert_eq!(messages_with_kind(&dir, "rework_limit").len(), 1);
    record_ok(&dir, TASK_LIMIT, REVIEWER, "FAIL", &request2);
    assert_eq!(messages_with_kind(&dir, "owner_notice").len(), 0);
    assert_eq!(messages_with_kind(&dir, "rework_limit").len(), 1);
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
    report(&dir, TASK, 2, "corrected the file");
    let second = assign(&dir, TASK, REVIEWER);
    let request2 = second["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(&dir, TASK, REVIEWER, "PASS", &request2);
    let passed = loop_record(&dir, TASK);
    assert_eq!(loop_str(&passed, "status"), "passed");
    let flip = record(&dir, TASK, REVIEWER, "FAIL", &request2);
    assert!(!flip.status.success());
    assert!(
        String::from_utf8_lossy(&flip.stderr).contains("review_findings_conflict"),
        "a verdict flip on the same request must conflict: {}",
        String::from_utf8_lossy(&flip.stderr)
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
    assert_eq!(messages_with_kind(&dir, "owner_notice").len(), 1);
}

#[test]
fn fix_s2_explicit_vendor_preferred() {
    let (_root, dir) = setup_dir();
    seed_project_with(
        &dir,
        Some(5),
        &[TASK],
        &[
            (ALT_SAME_VENDOR, "reviewer", "gpt-5.6-sol", "high", None),
            (
                EXPLICIT_VENDOR,
                "reviewer",
                "claude-opus-4-6",
                "high",
                Some("other"),
            ),
        ],
        false,
    );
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
    let takeover = match record.fields.get("takeover") {
        Some(JsonValue::Object(map)) => map.clone(),
        other => panic!("takeover pair must be stored, got {other:?}"),
    };
    assert_eq!(
        takeover.get("reviewer"),
        Some(&text(EXPLICIT_VENDOR)),
        "the takeover must pin the explicit-vendor reviewer"
    );
}

#[test]
fn fix_s2_same_model_only_capacity() {
    let (_root, dir) = setup_dir();
    seed_project_with(
        &dir,
        Some(5),
        &[TASK],
        &[(SAME_MODEL, "reviewer", "gpt-5.6-terra", "high", None)],
        false,
    );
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
    assert_eq!(
        loop_str(&record, "status"),
        "needs_owner",
        "only same-vendor same-model reviewers must escalate as capacity_unavailable"
    );
}

fn set_loop_ahead(
    dir: &Path,
    task: &str,
    next: u64,
    charged: u64,
    verdict_round: u64,
    dispatch_round: u64,
) {
    project_store(dir)
        .update("review_fix_loops", task, None, &mut |record| {
            record.fields.insert("next_round".into(), number(next));
            record.fields.insert("charged".into(), number(charged));
            record.fields.insert(
                "verdicts".into(),
                JsonValue::Object(
                    [(verdict_round.to_string(), text("stale"))]
                        .into_iter()
                        .collect(),
                ),
            );
            record.fields.insert(
                "dispatches".into(),
                JsonValue::Object(
                    [(dispatch_round.to_string(), JsonValue::Bool(true))]
                        .into_iter()
                        .collect(),
                ),
            );
            Ok(Some(record.clone()))
        })
        .unwrap();
}

#[test]
fn fix_m2_diverge_ahead_counters_match() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK]);
    let first = assign(&dir, TASK, REVIEWER);
    let request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(&dir, TASK, REVIEWER, "FAIL", &request);
    set_loop_ahead(&dir, TASK, 3, 3, 1, 2);
    report(&dir, TASK, 2, "corrected the file");
    let second = assign(&dir, TASK, REVIEWER);
    let request2 = second["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let failed = record_ok(&dir, TASK, REVIEWER, "FAIL", &request2);
    assert_eq!(failed["reworkRound"], 2);
    let record = loop_record(&dir, TASK);
    assert_eq!(
        loop_u32(&record, "charged"),
        2,
        "the diverged loop must recharge to the lifecycle round"
    );
    assert_eq!(loop_u32(&record, "next_round"), 2);
    assert_eq!(record.fields.get("diverged"), Some(&JsonValue::Bool(true)));
}

#[test]
fn fix_m3_second_divergence_records() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK]);
    let first = assign(&dir, TASK, REVIEWER);
    let request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(&dir, TASK, REVIEWER, "FAIL", &request);
    assert_eq!(diverged_audits(&dir, TASK).len(), 0);
    set_loop_ahead(&dir, TASK, 3, 3, 1, 2);
    report(&dir, TASK, 2, "corrected the file");
    let second = assign(&dir, TASK, REVIEWER);
    let request2 = second["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let failed = record_ok(&dir, TASK, REVIEWER, "FAIL", &request2);
    assert_eq!(failed["reworkRound"], 2);
    assert_eq!(diverged_audits(&dir, TASK).len(), 1);
    set_loop_ahead(&dir, TASK, 5, 5, 4, 4);
    report(&dir, TASK, 3, "corrected the file again");
    let third = assign(&dir, TASK, REVIEWER);
    let request3 = third["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let output = record(&dir, TASK, REVIEWER, "FAIL", &request3);
    assert!(
        output.status.success(),
        "the second divergence must commit cleanly: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let audits = diverged_audits(&dir, TASK);
    assert_eq!(audits.len(), 2);
    let first_key = audits[0]["data"]["outboxKey"].as_str().unwrap().to_string();
    let second_key = audits[1]["data"]["outboxKey"].as_str().unwrap().to_string();
    assert_ne!(
        first_key, second_key,
        "the two divergence audits must carry distinct outbox keys"
    );
}

fn failpoint_record(dir: &Path, task: &str, reviewer: &str, request: &str) -> Output {
    let signer = format!("agent:{reviewer}");
    run_with_env(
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
            "FAIL",
            "--request",
            request,
        ],
        &[("WEFTON_TEST_LOOP_SYNC_FAIL", "after_verdict")],
    )
}

fn task_rework_round(dir: &Path, task: &str) -> u64 {
    match project_store(dir)
        .get("tasks", task)
        .unwrap()
        .unwrap()
        .fields
        .get("reworkRound")
    {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
        other => panic!("task reworkRound must be a number, got {other:?}"),
    }
}

#[test]
fn p15_unknown_review_lock_holder_times_out_without_verdict() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK]);
    let assigned = assign(&dir, TASK, REVIEWER);
    let request = assigned["review_request"]["message_id"].as_str().unwrap();
    let store = project_store(&dir);
    let path = PathBuf::from(format!("locks/review-{PROJECT}.lock"));
    let held = store
        .acquire_file_lock(&path, &wefton_state_ports::store::default_lock_options())
        .unwrap();
    let output = record(&dir, TASK, REVIEWER, "FAIL", request);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("lock_timeout"));
    held.release().unwrap();
    assert!(
        project_store(&dir)
            .list("review-records", &|_| true)
            .unwrap()
            .is_empty()
    );
    assert!(messages_with_kind(&dir, "rework_request").is_empty());
    assert!(
        project_store(&dir)
            .get("review_fix_loops", TASK)
            .unwrap()
            .is_none()
    );
}

#[test]
fn p15_dead_review_record_process_releases_lock() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK]);
    let assigned = assign(&dir, TASK, REVIEWER);
    let request = assigned["review_request"]["message_id"].as_str().unwrap();
    let pause_root = tempfile::tempdir().unwrap();
    let signer = format!("agent:{REVIEWER}");
    let mut child = spawn(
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
        ],
        &[(
            "WEFTON_TEST_LOOP_SYNC_PAUSE",
            pause_root.path().to_str().unwrap(),
        )],
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !pause_root.path().join("paused").exists() {
        assert!(std::time::Instant::now() < deadline, "record did not pause");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let store = project_store(&dir);
    let path = PathBuf::from(format!("locks/review-{PROJECT}.lock"));
    let options = wefton_state_ports::store::LockOptions {
        timeout: std::time::Duration::from_millis(200),
        stale_after: std::time::Duration::from_secs(5),
    };
    assert!(
        store.acquire_file_lock(&path, &options).is_err(),
        "recorder must hold lock"
    );
    child.kill().unwrap();
    child.wait().unwrap();
    store
        .acquire_file_lock(&path, &options)
        .unwrap()
        .release()
        .unwrap();
    record_ok(&dir, TASK, REVIEWER, "FAIL", request);
    assert_eq!(loop_u32(&loop_record(&dir, TASK), "charged"), 1);
}

#[test]
fn p15_a_record_killed_before_its_commit_leaves_nothing() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK]);
    let assigned = assign(&dir, TASK, REVIEWER);
    let request = assigned["review_request"]["message_id"].as_str().unwrap();
    let pause_root = tempfile::tempdir().unwrap();
    let signer = format!("agent:{REVIEWER}");
    let mut child = spawn(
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
        ],
        &[(
            "WEFTON_TEST_LOOP_SYNC_PAUSE",
            pause_root.path().to_str().unwrap(),
        )],
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !pause_root.path().join("paused").exists() {
        assert!(std::time::Instant::now() < deadline, "record did not pause");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    let store = project_store(&dir);
    assert!(store.list("review-records", &|_| true).unwrap().is_empty());
    assert!(messages_with_kind(&dir, "rework_request").is_empty());
    assert!(store.get("review_fix_loops", TASK).unwrap().is_none());
    let task = store.get("tasks", TASK).unwrap().unwrap();
    assert_eq!(task.fields.get("state"), Some(&text("REPORTED")));
    record_ok(&dir, TASK, REVIEWER, "FAIL", request);
    let after = loop_record(&dir, TASK);
    assert_eq!(loop_u32(&after, "charged"), 1);
    assert_eq!(store.list("review-records", &|_| true).unwrap().len(), 1);
    assert_eq!(messages_with_kind(&dir, "rework_request").len(), 1);
}

#[test]
fn p15_request_read_error_records_nothing() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, None, false, &[TASK]);
    let assigned = assign(&dir, TASK, REVIEWER);
    let request = assigned["review_request"]["message_id"].as_str().unwrap();
    let db =
        rusqlite::Connection::open(dir.join("projects").join(PROJECT).join("wefton.db")).unwrap();
    let body: String = db
        .query_row(
            "SELECT body FROM records WHERE collection = 'messages' AND id = ?1",
            [request],
            |row| row.get(0),
        )
        .unwrap();
    db.execute(
        "UPDATE records SET body = ?1 WHERE collection = 'messages' AND id = ?2",
        rusqlite::params!["{invalid", request],
    )
    .unwrap();
    let output = record(&dir, TASK, REVIEWER, "FAIL", request);
    assert!(!output.status.success(), "invalid request must fail");
    assert!(String::from_utf8_lossy(&output.stderr).contains("invalid stored record"));
    let store = project_store(&dir);
    assert!(store.list("review-records", &|_| true).unwrap().is_empty());
    let record = loop_record(&dir, TASK);
    assert_eq!(loop_u32(&record, "charged"), 0);
    db.execute(
        "UPDATE records SET body = ?1 WHERE collection = 'messages' AND id = ?2",
        rusqlite::params![body, request],
    )
    .unwrap();
    assert!(messages_with_kind(&dir, "rework_request").is_empty());
    record_ok(&dir, TASK, REVIEWER, "FAIL", request);
}

#[test]
fn fix_s1_a_failed_loop_step_leaves_the_round_as_it_was() {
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
    report(&dir, TASK, 4, "report revision 4");
    let fourth = assign(&dir, TASK, REVIEWER);
    let request4 = fourth["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let failed = failpoint_record(&dir, TASK, REVIEWER, &request4);
    assert!(
        !failed.status.success(),
        "the failpoint must fail the record"
    );
    assert!(
        String::from_utf8_lossy(&failed.stderr).contains("loop_sync_failpoint"),
        "the failure must carry the stable reason: {}",
        String::from_utf8_lossy(&failed.stderr)
    );
    assert_eq!(
        task_rework_round(&dir, TASK),
        3,
        "the verdict is not recorded without its loop"
    );
    assert_eq!(loop_u32(&loop_record(&dir, TASK), "charged"), 3);
    assert_eq!(messages_with_kind(&dir, "rework_request").len(), 3);
    let replayed = record_ok(&dir, TASK, REVIEWER, "FAIL", &request4);
    assert_eq!(replayed["reworkRound"], 4);
    let record = loop_record(&dir, TASK);
    assert_eq!(loop_u32(&record, "charged"), 4);
    assert_eq!(loop_u32(&record, "next_round"), 4);
    assert_eq!(task_rework_round(&dir, TASK), 4);
    let stronger_audits = project_store(&dir)
        .list("notice-audit", &|row| {
            row.fields.get("kind") == Some(&text("stronger_pair"))
                && row.fields.get("taskId") == Some(&text(TASK))
        })
        .unwrap();
    assert_eq!(
        stronger_audits.len(),
        1,
        "the second record tells of the stronger pair once"
    );
    assert_eq!(
        stronger_audits[0].fields.get("idempotencyKey"),
        Some(&text(&format!("fix-loop-stronger:{TASK}:4"))),
        "the one audited stronger-pair notice belongs to round 4"
    );
}

#[test]
fn fix_s1_assign_waits_for_loop_sync() {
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
    report(&dir, TASK, 4, "report revision 4");
    let fourth = assign(&dir, TASK, REVIEWER);
    let request = fourth["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    let pause_root = tempfile::tempdir().unwrap();
    let pause_dir = pause_root.path().join("pause");
    std::fs::create_dir(&pause_dir).unwrap();
    let signer = format!("agent:{REVIEWER}");
    let mut child = spawn(
        &dir,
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
            request.as_str(),
        ],
        &[("WEFTON_TEST_LOOP_SYNC_PAUSE", pause_dir.to_str().unwrap())],
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        if pause_dir.join("paused").exists() {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the record child must reach the pause seam"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    // Nothing of the verdict is seen before its one commit.
    assert_eq!(task_rework_round(&dir, TASK), 3);
    assert_eq!(loop_u32(&loop_record(&dir, TASK), "charged"), 3);
    let mut assigning = spawn(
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
        &[],
    );
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert!(
        assigning.try_wait().unwrap().is_none(),
        "assign must wait while the record holds the review lock"
    );
    std::fs::write(pause_dir.join("release"), "go\n").unwrap();
    let recorded = child.wait_with_output().unwrap();
    assert!(
        recorded.status.success(),
        "the paused record must complete after the release: {}",
        String::from_utf8_lossy(&recorded.stderr)
    );
    let assigned = assigning.wait_with_output().unwrap();
    assert!(
        !assigned.status.success(),
        "the waiting assign sees the verdict: the task is being repaired"
    );
    report(&dir, TASK, 5, "report revision 5");
    assert_eq!(
        assign(&dir, TASK, REVIEWER)["reviewerAgentId"],
        FRESH,
        "the next assign routes per the updated loop"
    );
    let record = loop_record(&dir, TASK);
    assert_eq!(loop_u32(&record, "charged"), 4);
    assert_eq!(loop_str(&record, "status"), "open");
}

#[test]
fn fix_s1_unknown_status_blocks_record() {
    let (_root, dir) = setup_dir();
    seed_project(&dir, Some(5), false, &[TASK]);
    let first = assign(&dir, TASK, REVIEWER);
    let request = first["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    record_ok(&dir, TASK, REVIEWER, "FAIL", &request);
    report(&dir, TASK, 2, "corrected the file");
    let second = assign(&dir, TASK, REVIEWER);
    let request2 = second["review_request"]["message_id"]
        .as_str()
        .unwrap()
        .to_string();
    project_store(&dir)
        .update("review_fix_loops", TASK, None, &mut |record| {
            record.fields.insert("status".into(), text("bogus"));
            Ok(Some(record.clone()))
        })
        .unwrap();
    let refused = record(&dir, TASK, REVIEWER, "FAIL", &request2);
    assert!(
        !refused.status.success(),
        "a record with an unknown loop status must be refused"
    );
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("review_loop_status_unknown"),
        "the refusal must carry the stable reason: {}",
        String::from_utf8_lossy(&refused.stderr)
    );
    assert_eq!(
        task_rework_round(&dir, TASK),
        1,
        "no verdict may be written when the loop status is unknown"
    );
    let audit = std::fs::read_to_string(dir.join("audit.log")).unwrap();
    assert_eq!(
        audit
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|event| event["action"] == "task.review" && event["data"]["taskId"] == TASK)
            .count(),
        1,
        "the refused record must leave no new task.review audit"
    );
}

#[test]
fn zzz_p0_zero_children() {
    wefton_process::test_guard::assert_no_leftover_children();
}
