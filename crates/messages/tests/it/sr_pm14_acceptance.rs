//! ACCEPTANCE:

use crate::dispatch_harness::{
    Fx, LEAD, LEAD_ID, WORKER_ID, WORKER2_ID, fx_custom, must_create, raw_set, report_req, req,
    stored_field, stored_has_field,
};
use std::collections::BTreeMap;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_foundation::redact::{held_value_registry, scrub_secrets};
use wefton_messages::task_lifecycle::{
    DispatchPlan, delegate_task, dispatch_task, report_task, return_task,
};

fn setup_dispatch() -> (Fx, String) {
    let f = fx_custom(Some(LEAD_ID), &[LEAD_ID, WORKER_ID, WORKER2_ID, "d1", "r1"]);
    let mut request = req(LEAD);
    request.assignee_agent_id = Some("d1".into());
    let task = must_create(&f, &request);
    (f, task.id)
}

fn plan(seat: &str, tier: &str) -> DispatchPlan {
    DispatchPlan {
        seat: seat.into(),
        tier: tier.into(),
        review: "full".into(),
        reviewer: "any".into(),
        skills: Vec::new(),
    }
}

fn entry_texts(f: &Fx, task_id: &str) -> Vec<(String, String)> {
    match stored_field(f, task_id, "deadEnds") {
        JsonValue::Array(items) => items
            .iter()
            .filter_map(|item| match item {
                JsonValue::Object(map) => {
                    let producer = match map.get("producerAgentId") {
                        Some(JsonValue::String(text)) => text.clone(),
                        _ => return None,
                    };
                    let text = match map.get("text") {
                        Some(JsonValue::String(text)) => text.clone(),
                        _ => return None,
                    };
                    Some((producer, text))
                }
                _ => None,
            })
            .collect(),
        other => panic!("deadEnds must be an array, got {other:?}"),
    }
}

#[test]
fn sr_pm14_n2_return_then_redispatch_preserves_worker_dead_ends() {
    let (f, id) = setup_dispatch();
    dispatch_task(&f.tasks, &id, "agent:d1", plan(WORKER_ID, "T1")).unwrap();
    raw_set(
        &f,
        &id,
        "lastReworkFindings",
        JsonValue::String("gate red\nneeds rerun".into()),
    );
    report_task(
        &f.tasks,
        &id,
        &report_req(
            &format!("agent:{WORKER_ID}"),
            "PARTIAL BLOCKED: stuck\nNOT DONE: wire gate\nBLOCKERS: quota reset",
        ),
    )
    .unwrap();
    // Dispatcher holds the failed ticket to return it to leader before redispatch.
    raw_set(&f, &id, "state", JsonValue::String("ASSIGNED".into()));
    raw_set(&f, &id, "assignee", JsonValue::String("d1".into()));
    raw_set(
        &f,
        &id,
        "tierLastWorker",
        JsonValue::String(WORKER_ID.into()),
    );
    raw_set(
        &f,
        &id,
        "tierFailCount",
        JsonValue::Number(JsonNumber::Unsigned(2)),
    );

    return_task(&f.tasks, &id, "agent:d1", "Needs redesign").unwrap();
    assert!(
        stored_has_field(&f, &id, "deadEnds"),
        "return_task must harvest worker-1 dead ends before clearing findings"
    );
    assert_eq!(
        stored_field(&f, &id, "deadEndsFrom"),
        JsonValue::String(WORKER_ID.into())
    );
    assert_eq!(stored_field(&f, &id, "lastReworkFindings"), JsonValue::Null);

    // Leader hands back to dispatcher and dispatcher assigns worker-2 (T2).
    delegate_task(&f.tasks, &id, LEAD, "d1", None).unwrap();
    dispatch_task(&f.tasks, &id, "agent:d1", plan(WORKER2_ID, "T2")).unwrap();

    assert_eq!(
        stored_field(&f, &id, "deadEndsFrom"),
        JsonValue::String(WORKER_ID.into())
    );
    assert_eq!(
        entry_texts(&f, &id),
        vec![
            (WORKER_ID.into(), "gate red".into()),
            (WORKER_ID.into(), "needs rerun".into()),
            (WORKER_ID.into(), "NOT DONE: wire gate".into()),
            (WORKER_ID.into(), "BLOCKERS: quota reset".into()),
        ]
    );
}

#[test]
fn sr_pm14_n2_third_fail_auto_return_preserves_dead_ends_and_same_worker_resume_stays_quiet() {
    // 1st FAIL resume to same worker writes no deadEnds.
    let (f1, id1) = setup_dispatch();
    raw_set(&f1, &id1, "tier", JsonValue::String("T1".into()));
    raw_set(
        &f1,
        &id1,
        "tierFailCount",
        JsonValue::Number(JsonNumber::Unsigned(1)),
    );
    raw_set(
        &f1,
        &id1,
        "tierLastWorker",
        JsonValue::String(WORKER_ID.into()),
    );
    raw_set(
        &f1,
        &id1,
        "lastReworkFindings",
        JsonValue::String("same worker retry".into()),
    );
    dispatch_task(&f1.tasks, &id1, "agent:d1", plan(WORKER_ID, "T1")).unwrap();
    assert!(!stored_has_field(&f1, &id1, "deadEnds"));
    assert!(!stored_has_field(&f1, &id1, "deadEndsFrom"));

    // 3rd FAIL auto-return to leader harvests deadEnds from tierLastWorker.
    let (f3, id3) = setup_dispatch();
    raw_set(&f3, &id3, "tier", JsonValue::String("T1".into()));
    raw_set(
        &f3,
        &id3,
        "tierFailCount",
        JsonValue::Number(JsonNumber::Unsigned(3)),
    );
    raw_set(
        &f3,
        &id3,
        "tierLastWorker",
        JsonValue::String(WORKER_ID.into()),
    );
    raw_set(
        &f3,
        &id3,
        "lastReworkFindings",
        JsonValue::String("third fail dead end".into()),
    );
    let err = dispatch_task(&f3.tasks, &id3, "agent:d1", plan(WORKER_ID, "T1")).unwrap_err();
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("dispatch_returned_to_leader".into()))
    );
    assert_eq!(
        stored_field(&f3, &id3, "deadEndsFrom"),
        JsonValue::String(WORKER_ID.into())
    );
    assert_eq!(
        entry_texts(&f3, &id3),
        vec![(WORKER_ID.into(), "third fail dead end".into())]
    );
}

#[test]
fn sr_pm14_n3_secret_scrubbed_at_harvest_before_storing_dead_ends() {
    let f = fx_custom(Some(LEAD_ID), &[LEAD_ID, WORKER_ID, WORKER2_ID, "d1", "r1"]);
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.into());
    let task = must_create(&f, &request);

    let api_secret = "sk\x2dsentinel-deadend-secret-9876543210";
    let bearer_secret = "bearer-sentinel-deadend-xyz7890123";
    let finding = format!("staging auth failed api_key={api_secret} check perms");
    let blocker =
        format!("BLOCKERS: upstream rejected Authorization: Bearer {bearer_secret} on staging");

    // Prove both sentinels are redacted by foundation::redact::scrub_secrets.
    let held = held_value_registry();
    assert!(!scrub_secrets(&finding, &held).contains(api_secret));
    assert!(!scrub_secrets(&blocker, &held).contains(bearer_secret));

    raw_set(
        &f,
        &task.id,
        "lastReworkFindings",
        JsonValue::String(finding),
    );
    report_task(
        &f.tasks,
        &task.id,
        &report_req(
            &format!("agent:{WORKER_ID}"),
            &format!("PARTIAL BLOCKED: auth\n{blocker}"),
        ),
    )
    .unwrap();

    delegate_task(&f.tasks, &task.id, LEAD, WORKER2_ID, None).unwrap();

    let stored = entry_texts(&f, &task.id);
    assert_eq!(stored.len(), 2, "expected 2 dead ends, got {stored:?}");
    let joined: String = stored
        .iter()
        .map(|(_, text)| text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        !joined.contains(api_secret),
        "stored deadEnds leaked api_key sentinel: {joined}"
    );
    assert!(
        !joined.contains(bearer_secret),
        "stored deadEnds leaked bearer sentinel: {joined}"
    );
    assert!(
        joined.contains("staging auth failed") && joined.contains("check perms"),
        "non-secret finding remainder lost: {joined}"
    );
    assert!(
        joined.contains("BLOCKERS: upstream rejected") && joined.contains("on staging"),
        "non-secret blocker remainder lost: {joined}"
    );

    // Verify stored JSON object structure retains source and state metadata.
    let JsonValue::Array(items) = stored_field(&f, &task.id, "deadEnds") else {
        panic!("deadEnds must be an array");
    };
    let mut states = BTreeMap::new();
    for item in items {
        if let JsonValue::Object(map) = item
            && let (Some(JsonValue::String(text)), Some(JsonValue::String(state))) =
                (map.get("text"), map.get("state"))
        {
            states.insert(text.clone(), state.clone());
        }
    }
    assert!(states.values().any(|s| s == "reviewed"));
    assert!(states.values().any(|s| s == "unverified"));
}

#[test]
fn skill_dispatch_replaces_saved_role_choices() {
    use wefton_state_ports::store::{InsertRecord, StatePorts};
    let (f, id) = setup_dispatch();
    let store = f.state.store();
    store
        .insert(
            "skills",
            &InsertRecord {
                id: "new-skill".into(),
                fields: [("hash".into(), JsonValue::String("approved".into()))].into(),
            },
        )
        .unwrap();
    store
        .insert(
            "task-skill-choices",
            &InsertRecord {
                id: id.clone(),
                fields: [(
                    "worker".into(),
                    JsonValue::Array(vec![JsonValue::String("old-skill".into())]),
                )]
                .into(),
            },
        )
        .unwrap();
    let mut choice = plan(WORKER_ID, "T1");
    choice.skills = vec!["new-skill".into()];
    dispatch_task(&f.tasks, &id, "agent:d1", choice).unwrap();
    assert!(store.get("task-skill-choices", &id).unwrap().is_none());
    assert_eq!(
        stored_field(&f, &id, "skills"),
        JsonValue::Array(vec![JsonValue::String("new-skill".into())])
    );
}
