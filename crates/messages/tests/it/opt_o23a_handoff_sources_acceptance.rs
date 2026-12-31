//! ACCEPTANCE:
use crate::task_lifecycle_fakes::{
    Fx, HUMAN, LEAD, audit_events, fx, must_create, raw_set, report_req, req, stored_field,
};

use std::collections::BTreeMap;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_messages::task_lifecycle::{
    DeadEndForgetRequest, delegate_task, forget_dead_end, report_task,
};

fn entry_fields(entry: &JsonValue) -> BTreeMap<String, String> {
    let JsonValue::Object(map) = entry else {
        panic!("deadEnds entry must be an object, got {entry:?}");
    };
    map.iter()
        .filter_map(|(key, value)| match value {
            JsonValue::String(text) => Some((key.clone(), text.clone())),
            _ => None,
        })
        .collect()
}

fn entries(fx: &Fx, task_id: &str) -> Vec<BTreeMap<String, String>> {
    match stored_field(fx, task_id, "deadEnds") {
        JsonValue::Array(items) => items.iter().map(entry_fields).collect(),
        other => panic!("deadEnds must be an array, got {other:?}"),
    }
}

#[test]
fn opt_o23a_handoff_sources_acceptance() {
    let f = fx();
    let mut request = req(HUMAN);
    request.assignee_agent_id = Some("worker-1".into());
    let task = must_create(&f, &request);
    // An old-format entry (no source/state) already on the task.
    raw_set(
        &f,
        &task.id,
        "deadEnds",
        JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([
            (
                "producerAgentId".to_string(),
                JsonValue::String("worker-0".to_string()),
            ),
            (
                "text".to_string(),
                JsonValue::String("legacy stuck".to_string()),
            ),
        ]))]),
    );
    raw_set(
        &f,
        &task.id,
        "reworkRound",
        JsonValue::Number(JsonNumber::Unsigned(2)),
    );
    raw_set(
        &f,
        &task.id,
        "lastReworkFindings",
        JsonValue::String("gate red\nneeds rerun".into()),
    );
    report_task(
        &f.tasks,
        &task.id,
        &report_req(
            "agent:worker-1",
            "PARTIAL BLOCKED: stuck\nNOT DONE: wire gate\nBLOCKERS: quota reset",
        ),
    )
    .unwrap();

    // (1) Move after a rework FAIL: findings are reviewed with a review
    // source; report lines are unverified with a report source.
    delegate_task(&f.tasks, &task.id, LEAD, "worker-2", None).unwrap();
    let got = entries(&f, &task.id);
    let by_text = |text: &str| {
        got.iter()
            .find(|entry| entry.get("text").map(String::as_str) == Some(text))
            .unwrap_or_else(|| panic!("entry {text:?} missing from {got:?}"))
    };
    for text in ["gate red", "needs rerun"] {
        let entry = by_text(text);
        assert_eq!(
            entry.get("source").map(String::as_str),
            Some(format!("review:{}:2", task.id).as_str()),
            "{entry:?}"
        );
        assert_eq!(entry.get("state").map(String::as_str), Some("reviewed"));
        assert_eq!(
            entry.get("producerAgentId").map(String::as_str),
            Some("worker-1")
        );
    }
    for text in ["NOT DONE: wire gate", "BLOCKERS: quota reset"] {
        let entry = by_text(text);
        let source = entry.get("source").expect("report source");
        assert!(
            source.starts_with(&format!("report:{}", task.id)),
            "{entry:?}"
        );
        assert_eq!(entry.get("state").map(String::as_str), Some("unverified"));
    }
    // (3) Old-format entry has no source/state injected and did not break the move.
    let legacy = by_text("legacy stuck");
    assert!(!legacy.contains_key("source"), "{legacy:?}");
    assert!(!legacy.contains_key("state"), "{legacy:?}");

    // (4) Forget removes the entry, writes one audit record with the actor,
    // stores the fingerprint, and a later move does not bring the text back.
    let audit_before = audit_events(&f).len();
    forget_dead_end(
        &f.tasks,
        &task.id,
        &DeadEndForgetRequest {
            actor: LEAD.to_string(),
            text: Some("gate red".to_string()),
            index: None,
        },
    )
    .unwrap();
    let got = entries(&f, &task.id);
    assert!(
        !got.iter()
            .any(|entry| entry.get("text").map(String::as_str) == Some("gate red")),
        "{got:?}"
    );
    let fingerprint = wefton_foundation::sha256_hex(b"gate red");
    match stored_field(&f, &task.id, "deadEndsForgotten") {
        JsonValue::Array(items) => assert!(
            items
                .iter()
                .any(|item| *item == JsonValue::String(fingerprint.clone())),
            "fingerprint missing"
        ),
        other => panic!("deadEndsForgotten must be an array, got {other:?}"),
    }
    let events = audit_events(&f);
    let forget_events: Vec<&JsonValue> = events[audit_before..]
        .iter()
        .filter(|event| {
            matches!(event, JsonValue::Object(map)
                if map.get("action") == Some(&JsonValue::String("task.dead_end_forget".into())))
        })
        .collect();
    assert_eq!(forget_events.len(), 1, "{events:?}");
    let JsonValue::Object(forget_map) = forget_events[0] else {
        panic!("audit event must be an object");
    };
    assert_eq!(
        forget_map.get("actor"),
        Some(&JsonValue::String(LEAD.to_string()))
    );

    raw_set(
        &f,
        &task.id,
        "lastReworkFindings",
        JsonValue::String("gate red\nfresh blocker".into()),
    );
    delegate_task(&f.tasks, &task.id, LEAD, "other-1", None).unwrap();
    let got = entries(&f, &task.id);
    assert!(
        !got.iter()
            .any(|entry| entry.get("text").map(String::as_str) == Some("gate red")),
        "forgotten text came back: {got:?}"
    );
    assert!(
        got.iter()
            .any(|entry| entry.get("text").map(String::as_str) == Some("fresh blocker")),
        "{got:?}"
    );

    // Forget also works by index, and a missing entry is an error.
    let before = entries(&f, &task.id);
    let target_index = before
        .iter()
        .position(|entry| entry.get("text").map(String::as_str) == Some("needs rerun"))
        .expect("needs rerun present")
        .try_into()
        .unwrap();
    forget_dead_end(
        &f.tasks,
        &task.id,
        &DeadEndForgetRequest {
            actor: LEAD.to_string(),
            text: None,
            index: Some(target_index),
        },
    )
    .unwrap();
    assert!(
        !entries(&f, &task.id)
            .iter()
            .any(|entry| entry.get("text").map(String::as_str) == Some("needs rerun"))
    );
    assert!(
        forget_dead_end(
            &f.tasks,
            &task.id,
            &DeadEndForgetRequest {
                actor: LEAD.to_string(),
                text: Some("never recorded".to_string()),
                index: None,
            },
        )
        .is_err()
    );
}
