//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_contracts::proto_vocab::{DeliveryState, MessageType};
use wefton_feature_ports::messages::MessageService;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_messages::msg_failures::{
    message_failures, message_failures_store, record_message_failure,
};
use wefton_state_ports::store::StoredRecord;

const PROJECT: &str = "project_1123456789abcdef0123456789abcdef";
const ALICE: &str = "agent_2123456789abcdef0123456789abcdef";
const BOB: &str = "agent_3123456789abcdef0123456789abcdef";
const HUMAN: &str = "human:operator";

fn text(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}

fn send(h: &harness::Prod) -> String {
    h.seed_project(PROJECT);
    h.seed_message_agents(PROJECT, ALICE, BOB);
    h.send(&EnvelopeInput {
        project_id: PROJECT.into(),
        from: ALICE.into(),
        to: BOB.into(),
        message_type: MessageType::Info,
        body: [("text".into(), text("P33 delivery"))].into(),
        idempotency_key: "p33-delivery".into(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    })
    .unwrap()
    .message_id
}

/// Opt the fixture project out of automatic runner starts: the CLI retry
/// below re-queues the message, which would otherwise start a detached
/// runner that outlives the fixture's temp dir and recreates the database
/// after cleanup. No test here asserts on the runner.
fn quiet_runner(h: &harness::Prod) {
    h.state_inputs()
        .state
        .store()
        .update("projects", PROJECT, None, &mut |row| {
            let policy = row
                .fields
                .entry("policy".to_string())
                .or_insert_with(|| JsonValue::Object(Default::default()));
            if let JsonValue::Object(policy) = policy {
                let limits = policy
                    .entry("limits".to_string())
                    .or_insert_with(|| JsonValue::Object(Default::default()));
                if let JsonValue::Object(limits) = limits {
                    let runner = limits
                        .entry("runner".to_string())
                        .or_insert_with(|| JsonValue::Object(Default::default()));
                    if let JsonValue::Object(runner) = runner {
                        runner.insert("auto_start".to_string(), JsonValue::Bool(false));
                    }
                }
            }
            Ok(None)
        })
        .unwrap();
}

fn row(h: &harness::Prod, id: &str) -> StoredRecord {
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap()
        .get("messages", id)
        .unwrap()
        .unwrap()
}

fn assert_audited(h: &harness::Prod, action: &str) {
    let records = h
        .state_inputs()
        .state
        .audit()
        .read_tail(20, &mut |_| {})
        .unwrap();
    assert_eq!(records.iter().filter(|row| row.action == action).count(), 1);
}

fn withdraw(routed: bool) {
    let h = harness::Prod::new();
    let id = send(&h);
    let service = h.handles();
    if routed {
        service
            .advance_delivery(&id, HUMAN, DeliveryState::Routed, None)
            .unwrap();
    }
    let before = row(&h, &id);
    let denied = service
        .withdraw_message(&id, &format!("agent:{BOB}"), "unused")
        .unwrap_err();
    assert_eq!(denied.code, ErrorCode::Forbidden);
    assert_eq!(denied.details.get("reason"), Some(&text("not_sender")));
    assert_eq!(row(&h, &id), before);
    service
        .withdraw_message(&id, &format!("agent:{ALICE}"), "unused")
        .unwrap();
    let after = row(&h, &id);
    assert_eq!(after.fields.get("delivery_state"), Some(&text("WITHDRAWN")));
    assert_eq!(after.fields.get("outcome"), Some(&text("withdrawn")));
    assert!(after.fields.contains_key("withdrawn_at"));
    assert_audited(&h, "message.withdrawn");
}

#[test]
fn withdraw_queued() {
    withdraw(false);
}

#[test]
fn withdraw_routed() {
    withdraw(true);
}

#[test]
fn retry_failed() {
    let h = harness::Prod::new();
    let id = send(&h);
    let service = h.handles();
    service
        .advance_delivery(&id, HUMAN, DeliveryState::Failed, Some("dead letter"))
        .unwrap();
    let failures = message_failures_store(
        h.state_inputs().state.clone(),
        h.execution_inputs().clock.clone(),
    );
    assert_eq!(
        record_message_failure(&failures, &id, "dead letter").unwrap(),
        1
    );
    let before = row(&h, &id);
    let actor = format!("agent:{ALICE}");
    quiet_runner(&h);
    let retried = h.run_cli(&["message", "retry", &id, "--actor", &actor, "--json"]);
    assert!(retried.status.success(), "{}", retried.stderr_str());
    let after = row(&h, &id);
    assert_eq!(after.fields.get("delivery_state"), Some(&text("QUEUED")));
    assert_eq!(after.fields.get("outcome"), Some(&text("retried")));
    assert_eq!(
        after.fields.get("failed_at"),
        before.fields.get("failed_at")
    );
    assert_eq!(message_failures(&failures, &id).unwrap().count, 0);
    let refused = service.retry_message(&id, HUMAN).unwrap_err();
    assert_eq!(refused.details.get("reason"), Some(&text("not_retryable")));
    assert_audited(&h, "message.retried");
}

/// A message that somebody else sent and that failed: the project's leader sends it again, any
/// other agent does not.
#[test]
fn retry_failed_by_the_leader() {
    const LEAD: &str = "agent_4123456789abcdef0123456789abcdef";
    let h = harness::Prod::new();
    let id = send(&h);
    quiet_runner(&h);
    h.handles()
        .advance_delivery(&id, HUMAN, DeliveryState::Failed, Some("refused"))
        .unwrap();
    let retry = |actor: &str| h.run_cli(&["message", "retry", &id, "--actor", actor, "--json"]);
    let lead = format!("agent:{LEAD}");
    let refused = retry(&lead);
    assert!(!refused.status.success(), "not the leader yet");
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .unwrap()
        .insert(
            wefton_state_ports::leader_inbox::LEADER_RECORD,
            &wefton_state_ports::store::InsertRecord {
                id: PROJECT.into(),
                fields: [("leaderId".to_owned(), text(LEAD))].into(),
            },
        )
        .unwrap();
    let refused = retry(&format!("agent:{BOB}"));
    assert!(!refused.status.success(), "another agent may not");
    let sent = retry(&lead);
    assert!(sent.status.success(), "{}", sent.stderr_str());
    assert_eq!(
        row(&h, &id).fields.get("delivery_state"),
        Some(&text("QUEUED"))
    );
}
