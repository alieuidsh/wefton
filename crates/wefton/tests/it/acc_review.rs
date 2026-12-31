//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use wefton_foundation::core_error::{JsonNumber, JsonValue};

const PROJECT: &str = "project_5123456789abcdef0123456789abcdef";
const TASK: &str = "task_5123456789abcdef0123456789abcdef";
const AUTHOR: &str = "agent_5123456789abcdef0123456789abcdef";
const REVIEWER: &str = "agent_6123456789abcdef0123456789abcdef";
const LEADER: &str = "agent_7123456789abcdef0123456789abcdef";

fn text(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}

fn seed(h: &harness::Prod) {
    h.seed_review_task(PROJECT, TASK, AUTHOR, REVIEWER, LEADER);
    answer_vendor_question(h, PROJECT);
    let _ = JsonNumber::Unsigned(0);
}

// The vendor question is answered yes: these tests are about
// recording, not the wait.
fn answer_vendor_question(h: &harness::Prod, project: &str) {
    h.state_inputs()
        .state
        .store()
        .update("projects", project, None, &mut |row| {
            let policy = row
                .fields
                .entry("policy".into())
                .or_insert_with(|| JsonValue::Object(Default::default()));
            if let JsonValue::Object(policy) = policy {
                let review = policy
                    .entry("review".into())
                    .or_insert_with(|| JsonValue::Object(Default::default()));
                if let JsonValue::Object(review) = review {
                    review.insert("diversity".into(), text("off"));
                }
            }
            Ok(Some(row.clone()))
        })
        .unwrap();
}

#[test]
#[rustfmt::skip]
fn review_example_records_fail_verdict() {
    let h = harness::Prod::new();
    h.seed_review_task("project_5123456789abcdef0123456789abcdef", "task_5123456789abcdef0123456789abcdef", "agent_5123456789abcdef0123456789abcdef", "agent_6123456789abcdef0123456789abcdef", "agent_7123456789abcdef0123456789abcdef");
    answer_vendor_question(&h, "project_5123456789abcdef0123456789abcdef");
    let assigned = h.review(&["review".to_owned(), "assign".to_owned(), "task_5123456789abcdef0123456789abcdef".to_owned(), "--project".to_owned(), "project_5123456789abcdef0123456789abcdef".to_owned(), "--actor".to_owned(), "human:operator".to_owned(), "--reviewer".to_owned(), "agent_6123456789abcdef0123456789abcdef".to_owned(), "--json".to_owned()]).expect("production review assign succeeds");
    let request_id = serde_json::from_str::<serde_json::Value>(&assigned).expect("assign prints JSON")["review_request"]["message_id"].as_str().expect("assign returns the review request").to_owned();
    assert_eq!(serde_json::from_str::<serde_json::Value>(&h.review(&["review".to_owned(), "record".to_owned(), "task_5123456789abcdef0123456789abcdef".to_owned(), "--project".to_owned(), "project_5123456789abcdef0123456789abcdef".to_owned(), "--actor".to_owned(), "agent:agent_6123456789abcdef0123456789abcdef".to_owned(), "--reviewer".to_owned(), "agent_6123456789abcdef0123456789abcdef".to_owned(), "--verdict".to_owned(), "FAIL".to_owned(), "--request".to_owned(), request_id]).expect("production review record succeeds")).expect("record prints JSON")["state"], "IN_PROGRESS", "production task moves to IN_PROGRESS");
}

#[test]
fn review_record_moves_task_through_production() {
    let h = harness::Prod::new();
    seed(&h);

    let args = |rest: &[&str]| {
        let mut argv = vec!["review".to_owned()];
        argv.extend(rest.iter().map(|s| s.to_string()));
        argv
    };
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
    let assigned: serde_json::Value = serde_json::from_str(&assigned).expect("assign prints JSON");
    let request_id = assigned["review_request"]["message_id"]
        .as_str()
        .expect("assign returns the review request")
        .to_owned();
    let signer = format!("agent:{REVIEWER}");
    let recorded = h
        .review(&args(&[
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
        ]))
        .expect("production review record succeeds");
    let outcome: serde_json::Value = serde_json::from_str(&recorded).expect("record prints JSON");
    assert_eq!(outcome["state"], "IN_PROGRESS");
    let state = h.state_inputs().state.clone();
    let store = state.project_store(PROJECT).unwrap();
    let verdicts = store.list("review_records", &|_| true).unwrap();
    assert_eq!(verdicts.len(), 1);
    assert_eq!(verdicts[0].fields["verdict"], text("FAIL"));
    let task = store.get("tasks", TASK).unwrap().unwrap();
    assert_eq!(task.fields["state"], text("IN_PROGRESS"));
    let audit = std::fs::read_to_string(h.data_dir().join("audit.log")).unwrap();
    assert!(
        audit.lines().any(|line| {
            serde_json::from_str::<serde_json::Value>(line)
                .map(|event| event["action"] == "task.review" && event["actor"] == signer)
                .unwrap_or(false)
        }),
        "audit log records the task.review event"
    );
}
