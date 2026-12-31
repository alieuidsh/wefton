//! ACCEPTANCE:

#![cfg(target_os = "linux")]

use crate::harness;

use wefton_foundation::core_error::{JsonNumber, JsonValue};

const PROJECT: &str = "project_0000000000000000000000000000ab21";
const TASK: &str = "task_0000000000000000000000000000ab22";
const AUTHOR: &str = "agent_0000000000000000000000000000ab23";
const REVIEWER: &str = "agent_0000000000000000000000000000ab24";
const LEADER: &str = "agent_0000000000000000000000000000ab25";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn args(rest: &[&str]) -> Vec<String> {
    let mut argv = vec!["review".to_owned()];
    argv.extend(rest.iter().map(|item| item.to_string()));
    argv
}

fn record_fail(h: &harness::Prod, actor: &str, request: &str) -> serde_json::Value {
    let out = h
        .review(&args(&[
            "record",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            actor,
            "--reviewer",
            REVIEWER,
            "--verdict",
            "FAIL",
            "--request",
            request,
        ]))
        .expect("production review record succeeds");
    serde_json::from_str(&out).expect("record prints JSON")
}

fn loop_u32(record: &wefton_state_ports::store::StoredRecord, key: &str) -> u64 {
    match record.fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
        other => panic!("loop field {key} must be a number, got {other:?}"),
    }
}

fn loop_record(h: &harness::Prod) -> wefton_state_ports::store::StoredRecord {
    let state = h.state_inputs().state.clone();
    let store = state.project_store(PROJECT).expect("harness project store");
    store
        .get("review_fix_loops", TASK)
        .expect("loop record read")
        .unwrap_or_else(|| panic!("loop record must exist after FAIL for {TASK}"))
}

#[test]
fn acceptance_first_fail_opens_loop_record() {
    let h = harness::Prod::new();
    h.seed_review_task(PROJECT, TASK, AUTHOR, REVIEWER, LEADER);
    let assigned = h
        .review(&args(&[
            "assign",
            TASK,
            "--project",
            PROJECT,
            "--actor",
            "human:operator",
            "--reviewer",
            REVIEWER,
            "--json",
        ]))
        .expect("production review assign succeeds");
    let request = serde_json::from_str::<serde_json::Value>(&assigned).expect("assign prints JSON")
        ["review_request"]["message_id"]
        .as_str()
        .expect("assign returns the review request")
        .to_owned();
    let signer = format!("agent:{REVIEWER}");
    let outcome = h.review(&args(&[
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
    ]));
    assert!(
        outcome.is_ok(),
        "the first FAIL must create and synchronize its loop: {outcome:?}"
    );
    let failed: serde_json::Value = serde_json::from_str(&outcome.unwrap()).unwrap();
    assert_eq!(failed["reworkRound"], 1);
    let record = loop_record(&h);
    assert_eq!(loop_u32(&record, "limit"), 3);
    assert_eq!(loop_u32(&record, "charged"), 1);
    assert_eq!(loop_u32(&record, "next_round"), 1);
    assert_eq!(record.fields["status"], text("open"));
    assert!(
        !record.fields.contains_key("syncPending"),
        "syncPending must be absent after a clean sync"
    );
    let _ = record_fail(&h, signer.as_str(), request.as_str());
    assert_eq!(
        loop_u32(&loop_record(&h), "charged"),
        1,
        "a duplicate FAIL on the same request must not recharge the loop"
    );
}
