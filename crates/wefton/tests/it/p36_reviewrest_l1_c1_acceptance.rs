//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use std::sync::Arc;

use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_review::review_copy::archive_copy::review_copies_with_git;
use wefton_review::review_history::review_history;
use wefton_review::review_verify_cli::{AdhocRequest, adhoc_review, review_cli};

const PROJECT: &str = "project_5123456789abcdef0123456789abcdef";
const TASK: &str = "task_5123456789abcdef0123456789abcdef";
const AUTHOR: &str = "agent_5123456789abcdef0123456789abcdef";
const REVIEWER: &str = "agent_6123456789abcdef0123456789abcdef";
const LEADER: &str = "agent_7123456789abcdef0123456789abcdef";

fn argv(args: &[&str]) -> Vec<String> {
    args.iter().map(|word| (*word).to_owned()).collect()
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

#[test]
fn review_record_deduplicates_normalized_findings() {
    let h = harness::Prod::new();
    h.seed_review_task(PROJECT, TASK, AUTHOR, REVIEWER, LEADER);
    let assigned = h
        .review(&argv(&[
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
        ]))
        .expect("assign through the installed review handler");
    let assigned: serde_json::Value = serde_json::from_str(&assigned).unwrap();
    let request_id = assigned["review_request"]["message_id"].as_str().unwrap();
    let finding = |text: &str, class: &str| {
        serde_json::json!({
            "text": text,
            "class": class,
            "severity": "blocking",
            "fault": "engineer",
            "evidence": "work.txt:1"
        })
    };
    let path = h.data_dir().join("findings.json");
    let findings = [
        finding("  cafe\u{301}\r\n  test ", "test-weak"),
        finding("café test", "test-weak"),
        finding("Café test", "test-weak"),
        finding("café test", "edge-case"),
    ];
    std::fs::write(&path, serde_json::to_vec(&findings).unwrap()).unwrap();
    let signer = format!("agent:{REVIEWER}");
    let record = argv(&[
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
        request_id,
        "--findings-file",
        path.to_str().unwrap(),
    ]);
    h.review(&record)
        .expect("commit the findings through the installed verdict handler");

    let store = h.state_inputs().state.project_store(PROJECT).unwrap();
    let events = store.list("quality-events", &|_| true).unwrap();
    let [event] = events.as_slice() else {
        panic!("one verdict event must be committed");
    };
    let JsonValue::Array(findings) = &event.fields["findings"] else {
        panic!("missing persisted findings");
    };
    let links: Vec<_> = findings
        .iter()
        .map(|finding| match finding {
            JsonValue::Object(fields) => &fields["rule_id"],
            _ => panic!("persisted finding is not an object"),
        })
        .collect();
    let [decomposed, composed, uppercase, other_class] = links.as_slice() else {
        panic!("all four findings must link to rules");
    };
    assert_eq!(
        decomposed, composed,
        "equivalent finding text must share the rule recorded by the verdict"
    );
    assert_ne!(composed, uppercase);
    assert_ne!(composed, other_class);
    let rules = store.list("review-feedback-rules", &|_| true).unwrap();
    assert_eq!(rules.len(), 3);
    let shared = rules
        .iter()
        .find(|rule| &text(&rule.id) == *composed)
        .expect("the shared rule exists in the project store");
    assert_eq!(
        shared.fields["finding_ids"],
        JsonValue::Array(vec![text("finding-1"), text("finding-2")])
    );
    assert_eq!(
        shared.fields["event_ids"],
        JsonValue::Array(vec![event.fields["event_id"].clone()])
    );
    assert_eq!(shared.fields["included"], JsonValue::Bool(false));

    h.review(&record).expect("replay the same signed verdict");
    assert_eq!(store.list("quality-events", &|_| true).unwrap(), events);
    assert_eq!(
        store.list("review-feedback-rules", &|_| true).unwrap(),
        rules
    );
}

#[test]
fn adhoc_rejects_empty_subject_and_nonhuman_actor_before_effects() {
    let h = harness::Prod::new();
    h.seed_project(PROJECT);
    let state = h.state_inputs();
    let execution = h.execution_inputs();
    let handles = h.handles();
    let copies = review_copies_with_git(
        state.state.clone(),
        PROJECT.into(),
        execution.clock.clone(),
        execution.git_run.clone(),
    );
    let history = review_history(execution.process.clone(), state.filesystem.clone());
    let cli = review_cli(
        state.state.clone(),
        handles.clone(),
        handles,
        Arc::new(history),
        Arc::new(copies),
    );
    let before = state.state.audit().read_since(0, &mut |_| {}).unwrap();
    for (what, actor) in [
        (" ", "human:owner"),
        ("review it", "agent:worker"),
        ("review it", "human:"),
    ] {
        let error = adhoc_review(
            &cli,
            &AdhocRequest {
                what: what.into(),
                project_id: PROJECT.into(),
                worker: None,
                actor: actor.into(),
            },
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.details.get("reason"),
            Some(&text("invalid_review_request"))
        );
    }
    let store = state.state.project_store(PROJECT).unwrap();
    assert!(store.list("agents", &|_| true).unwrap().is_empty());
    assert!(store.list("messages", &|_| true).unwrap().is_empty());
    assert_eq!(
        state.state.audit().read_since(0, &mut |_| {}).unwrap(),
        before
    );
}
