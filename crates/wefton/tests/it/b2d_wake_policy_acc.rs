//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use std::collections::BTreeMap;
use wefton_feature_ports::messages::MessageService;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort};

const PROJECT: &str = "project_0000000000000000000000000000cc01";
const OWNER: &str = "agent_0000000000000000000000000000cc02";
const REQUESTER: &str = "agent_0000000000000000000000000000cc03";
const REVIEWER: &str = "agent_0000000000000000000000000000cc04";
const TASK: &str = "task_0000000000000000000000000000cc05";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn seed_agent(store: &dyn StorePort, id: &str, role: &str) {
    let mut fields = BTreeMap::new();
    fields.insert("projectId".into(), text(PROJECT));
    fields.insert("role".into(), text(role));
    fields.insert("name".into(), text(role));
    fields.insert("status".into(), text("IDLE"));
    fields.insert("runtimePluginId".into(), text("openai.codex"));
    fields.insert("modelId".into(), text("gpt-5.6-terra"));
    fields.insert("effort".into(), text("high"));
    fields.insert("createdAt".into(), text("2025-01-01T00:00:00.000Z"));
    fields.insert(
        "modelSelection".into(),
        JsonValue::Object(
            [
                ("model".into(), text("explicit")),
                ("effort".into(), text("explicit")),
            ]
            .into(),
        ),
    );
    store
        .insert(
            "agents",
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .expect("harness agent seed");
}

fn seed_task(store: &dyn StorePort, creator: &str) {
    let mut fields = BTreeMap::new();
    fields.insert("projectId".into(), text(PROJECT));
    fields.insert("creator".into(), text(creator));
    fields.insert("state".into(), text("REPORTED"));
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: TASK.into(),
                fields,
            },
        )
        .expect("harness task seed");
}

fn input(
    to: &str,
    kind: &str,
    reason: Option<&str>,
) -> wefton_contracts::proto_envelope::EnvelopeInput {
    let mut body = BTreeMap::from([
        ("text".to_string(), text("notice")),
        ("kind".to_string(), text(kind)),
        ("taskId".to_string(), text(TASK)),
        (
            "hops".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(0)),
        ),
    ]);
    if let Some(reason) = reason {
        body.insert("reason".to_string(), text(reason));
    }
    wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: PROJECT.to_string(),
        from: REVIEWER.to_string(),
        to: to.to_string(),
        message_type: wefton_contracts::proto_vocab::MessageType::Blocker,
        body,
        idempotency_key: format!("b2d-acc:{kind}"),
        task_id: Some(TASK.to_string()),
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: Some(true),
        message_id: None,
        context_policy: None,
    }
}

fn audit_lines(dir: &std::path::Path, action: &str, kind: &str) -> Vec<serde_json::Value> {
    let text = std::fs::read_to_string(dir.join("audit.log")).unwrap_or_default();
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .filter(|event: &serde_json::Value| {
            event["action"] == action && event["data"]["kind"] == kind
        })
        .collect()
}

#[test]
fn b2d_wake_policy_acceptance_audit_journals_once() {
    let h = harness::Prod::new();
    h.seed_project(PROJECT);
    let store = h
        .state_inputs()
        .state
        .project_store(PROJECT)
        .expect("harness project store");
    let handles = h.handles();
    let service: &dyn MessageService = handles.as_ref();
    let first = wefton_feature_ports::notice_policy::send_notice(
        service,
        store,
        input(REQUESTER, "stronger_pair", None),
    )
    .expect("first audit writes");
    assert!(
        matches!(
            first,
            wefton_feature_ports::notice_policy::NoticeOutcome::Audited { duplicate: false }
        ),
        "first call audits, got {first:?}"
    );
    let second = wefton_feature_ports::notice_policy::send_notice(
        service,
        store,
        input(REQUESTER, "stronger_pair", None),
    )
    .expect("replay is a duplicate");
    assert!(
        matches!(
            second,
            wefton_feature_ports::notice_policy::NoticeOutcome::Audited { duplicate: true }
        ),
        "replay must report duplicate, got {second:?}"
    );
    assert_eq!(
        store.list("notice-audit", &|_| true).unwrap().len(),
        1,
        "exactly one notice-audit row"
    );
    assert_eq!(
        audit_lines(h.data_dir(), "notice.audited", "stronger_pair").len(),
        1,
        "exactly one notice.audited line"
    );
}

#[test]
fn b2d_wake_policy_acceptance_user_notice_goes_to_owner() {
    let h = harness::Prod::new();
    h.seed_project(PROJECT);
    let store = h
        .state_inputs()
        .state
        .project_store(PROJECT)
        .expect("harness project store");
    seed_agent(store, OWNER, "leader");
    seed_agent(store, REQUESTER, "worker");
    seed_agent(store, REVIEWER, "worker");
    seed_task(store, &format!("agent:{OWNER}"));
    let handles = h.handles();
    let service: &dyn MessageService = handles.as_ref();
    let outcome = wefton_feature_ports::notice_policy::send_notice(
        service,
        store,
        input(REQUESTER, "owner_notice", Some("max_rounds_reached")),
    )
    .expect("owner notice sends");
    let to = match outcome {
        wefton_feature_ports::notice_policy::NoticeOutcome::Sent { to } => to,
        other => panic!("user notice must send, got {other:?}"),
    };
    assert_eq!(to, OWNER, "a limit notice reaches the task owner");
}
