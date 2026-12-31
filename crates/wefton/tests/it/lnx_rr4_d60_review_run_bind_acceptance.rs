//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::InsertRecord;

const PROJECT: &str = "project_5123456789abcdef0123456789abcdef";
const TASK: &str = "task_5123456789abcdef0123456789abcdef";
const TASK2: &str = "task_6123456789abcdef0123456789abcdef";
const AUTHOR: &str = "agent_5123456789abcdef0123456789abcdef";
const REVIEWER: &str = "agent_6123456789abcdef0123456789abcdef";
const LEADER: &str = "agent_7123456789abcdef0123456789abcdef";
const ACTOR: &str = "human:operator";

fn text(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}

fn seed(h: &harness::Prod) {
    h.seed_runtime("openai.codex");
    h.seed_review_task(PROJECT, TASK, AUTHOR, REVIEWER, LEADER);
    let state = h.state_inputs().state.clone();
    // The installed session run authorizes the effect and preflights the
    // launch plan before the turn, so the seed carries the same rows the
    // binary session-run tests use (opt_m7m14): an activated effect
    // authorization and a project launch policy.
    state
        .store()
        .insert(
            "effect-authorization",
            &InsertRecord {
                id: "current".into(),
                fields: [
                    (
                        "authorizationRevision".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                    ("roleGrants".into(), JsonValue::Object(Default::default())),
                ]
                .into(),
            },
        )
        .expect("seed effect authorization");
    let worktree = h.data_dir().join("worker");
    state
        .store()
        .update("projects", PROJECT, None, &mut |row| {
            let revision = row.version + 1;
            row.fields
                .insert("repo".into(), text(worktree.to_str().expect("repo path")));
            row.fields.insert(
                "policy".into(),
                JsonValue::Object(
                    [
                        (
                            "sandbox".into(),
                            JsonValue::Object(
                                [
                                    ("network".into(), text("none")),
                                    ("runtime".into(), text("bubblewrap")),
                                ]
                                .into(),
                            ),
                        ),
                        // The fixture exercises binding with a single vendor.
                        (
                            "review".into(),
                            JsonValue::Object([("diversity".into(), text("prefer"))].into()),
                        ),
                    ]
                    .into(),
                ),
            );
            row.fields.insert(
                "policyRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(revision)),
            );
            Ok(None)
        })
        .expect("seed launch policy");
    let store = h
        .state_inputs()
        .state
        .project_store(PROJECT)
        .expect("project store");
    let mut task_fields = std::collections::BTreeMap::new();
    task_fields.insert("projectId".into(), text(PROJECT));
    task_fields.insert("assignee".into(), text(AUTHOR));
    task_fields.insert("state".into(), text("REPORTED"));
    task_fields.insert("description".into(), text("repair the other file"));
    task_fields.insert("summary".into(), text("second report"));
    task_fields.insert(
        "reportRevision".into(),
        JsonValue::Number(JsonNumber::Unsigned(1)),
    );
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: TASK2.into(),
                fields: task_fields,
            },
        )
        .expect("seed second review task");
}

fn assign(h: &harness::Prod, task: &str) -> String {
    let assigned = h
        .review(&[
            "review".to_owned(),
            "assign".to_owned(),
            task.to_owned(),
            "--project".to_owned(),
            PROJECT.to_owned(),
            "--actor".to_owned(),
            "human:operator".to_owned(),
            "--reviewer".to_owned(),
            REVIEWER.to_owned(),
            "--json".to_owned(),
        ])
        .expect("production review assign succeeds");
    let assigned: serde_json::Value = serde_json::from_str(&assigned).expect("assign prints JSON");
    assigned["review_request"]["message_id"]
        .as_str()
        .expect("assign returns the review request")
        .to_owned()
}

fn run_for_message(h: &harness::Prod, message: &str) -> String {
    let store = h
        .state_inputs()
        .state
        .project_store(PROJECT)
        .expect("project store");
    let rows = store
        .list("runs", &|row| {
            row.fields.get("requestMessageId") == Some(&text(message))
        })
        .expect("runs list");
    assert_eq!(rows.len(), 1, "exactly one run row for request {message}");
    match &rows[0].fields["runId"] {
        JsonValue::String(run) => run.clone(),
        other => panic!("run row has no runId: {other:?}"),
    }
}

fn set_delivery_state(h: &harness::Prod, message: &str, delivery_state: &str) {
    let store = h
        .state_inputs()
        .state
        .project_store(PROJECT)
        .expect("project store");
    store
        .update("messages", message, None, &mut |row| {
            row.fields
                .insert("delivery_state".into(), text(delivery_state));
            Ok(None)
        })
        .expect("set delivery state");
}

fn session_run_bound_runs(h: &harness::Prod) -> Vec<String> {
    let audit = h
        .state_inputs()
        .state
        .audit()
        .read_tail(64, &mut |_| {})
        .expect("audit tail");
    audit
        .iter()
        .filter(|record| record.action == "session.run")
        .filter_map(|record| match &record.correlation_id {
            JsonValue::String(run) => Some(run.clone()),
            _ => None,
        })
        .collect()
}

/// The installed `session run` exactly as n01_wire_routes runs the binary
/// (argv plus `--data-dir`), with the language switch the CLI tests use
/// (`WEFTON_LANG`), executed through the harness wait helper sr_rp_14 uses.
fn session_run_lang(h: &harness::Prod, lang: &str) -> std::process::Output {
    let mut command = crate::harness::ext::wefton_command();
    command
        .args([
            "session",
            "run",
            "--agent",
            REVIEWER,
            "--once",
            "--actor",
            ACTOR,
            "--project",
            PROJECT,
        ])
        .arg("--data-dir")
        .arg(h.data_dir())
        .env("WEFTON_LANG", lang);
    harness::ext::run_command_timeout(&mut command, std::time::Duration::from_secs(120))
        .expect("installed session run finishes")
}

#[test]
fn review_run_bind_acceptance_single_assigned_binds() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed(&h);
    let request = assign(&h, TASK);
    let run = run_for_message(&h, &request);
    let out = h.run_cli(&[
        "session",
        "run",
        "--agent",
        REVIEWER,
        "--once",
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
    ]);
    assert!(
        !out.status.success(),
        "installed session run without --run-id must stop at the launch boundary after binding the single assigned review request: stdout={} stderr={}",
        out.stdout_str(),
        out.stderr_str()
    );
    assert!(
        out.stderr_str()
            .contains("current_policy_agent_unconfirmed"),
        "the launch boundary reason must name the unconfirmed agent policy: {}",
        out.stderr_str()
    );
    assert!(
        session_run_bound_runs(&h).contains(&run),
        "the session.run audit in the store must be bound to the assigned run {run} for request {request}, got {:?}",
        session_run_bound_runs(&h)
    );
}

#[test]
fn review_run_bind_acceptance_two_assigned_ambiguous_bilingual() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed(&h);
    let first_request = assign(&h, TASK);
    let second_request = assign(&h, TASK2);
    let first = run_for_message(&h, &first_request);
    let second = run_for_message(&h, &second_request);
    for lang in ["en", "zh-TW"] {
        let output = session_run_lang(&h, lang);
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(
            !output.status.success(),
            "two assigned review requests must refuse without --run-id [{lang}]: {stderr}"
        );
        assert!(
            stderr.contains("review_run_request_ambiguous"),
            "[{lang}] reason missing: {stderr}"
        );
        assert!(
            stderr.contains("Several pending review requests"),
            "[{lang}] EN text missing: {stderr}"
        );
        assert!(
            stderr.contains("有多個待處理的審查請求"),
            "[{lang}] zh-TW text missing: {stderr}"
        );
        assert!(
            stderr.contains(&first) && stderr.contains(&second),
            "[{lang}] both run ids must be listed: {stderr}"
        );
        assert!(
            stderr.contains(&format!("wefton session run --agent {REVIEWER} --run-id")),
            "[{lang}] --run-id command hint missing: {stderr}"
        );
    }
}

#[test]
fn review_run_bind_acceptance_none_assigned_bilingual() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed(&h);
    for lang in ["en", "zh-TW"] {
        let output = session_run_lang(&h, lang);
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(
            !output.status.success(),
            "no assigned review request must refuse [{lang}]: {stderr}"
        );
        assert!(
            stderr.contains("review_run_request_none"),
            "[{lang}] reason missing: {stderr}"
        );
        assert!(
            stderr.contains("No pending review requests"),
            "[{lang}] EN text missing: {stderr}"
        );
        assert!(
            stderr.contains("沒有待處理的審查請求"),
            "[{lang}] zh-TW text missing: {stderr}"
        );
    }
}

#[test]
fn review_run_bind_acceptance_queued_plus_completed_binds_queued() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed(&h);
    let queued_request = assign(&h, TASK);
    let completed_request = assign(&h, TASK2);
    let queued_run = run_for_message(&h, &queued_request);
    // ACKNOWLEDGED is the terminal delivery state of a completed request.
    set_delivery_state(&h, &completed_request, "ACKNOWLEDGED");
    let out = h.run_cli(&[
        "session",
        "run",
        "--agent",
        REVIEWER,
        "--once",
        "--actor",
        ACTOR,
        "--project",
        PROJECT,
    ]);
    assert!(
        !out.status.success(),
        "installed session run without --run-id must stop at the launch boundary after binding the QUEUED review request: stdout={} stderr={}",
        out.stdout_str(),
        out.stderr_str()
    );
    assert!(
        out.stderr_str()
            .contains("current_policy_agent_unconfirmed"),
        "the launch boundary reason must name the unconfirmed agent policy: {}",
        out.stderr_str()
    );
    assert!(
        session_run_bound_runs(&h).contains(&queued_run),
        "the session.run audit in the store must be bound to the QUEUED run {queued_run}, got {:?}",
        session_run_bound_runs(&h)
    );
}
