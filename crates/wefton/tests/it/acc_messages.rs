//! ACCEPTANCE:
#![cfg(target_os = "linux")]
#![allow(dead_code)]

use crate::harness;

use wefton_contracts::proto_vocab::MessageType;
use wefton_foundation::core_error::{JsonNumber, JsonValue};

const PROJECT: &str = "project_1123456789abcdef0123456789abcdef";
const ALICE: &str = "agent_2123456789abcdef0123456789abcdef";
const BOB: &str = "agent_3123456789abcdef0123456789abcdef";

fn text(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}

fn seed(h: &harness::Prod) {
    h.seed_project(PROJECT);
    h.seed_message_agents(PROJECT, ALICE, BOB);
    let _ = JsonNumber::Unsigned(0);
}

fn envelope(id: &str) -> wefton_contracts::proto_envelope::EnvelopeInput {
    wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: PROJECT.into(),
        from: ALICE.into(),
        to: BOB.into(),
        message_type: MessageType::Info,
        body: [("text".into(), text("hello production"))].into(),
        idempotency_key: id.into(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    }
}

#[test]
#[rustfmt::skip]
fn messages_example_persists_sent_row() {
    let h = harness::Prod::new();
    h.seed_project("project_1123456789abcdef0123456789abcdef"); h.seed_message_agents("project_1123456789abcdef0123456789abcdef", "agent_2123456789abcdef0123456789abcdef", "agent_3123456789abcdef0123456789abcdef");
    let sent = h.send(&wefton_contracts::proto_envelope::EnvelopeInput { project_id: "project_1123456789abcdef0123456789abcdef".into(), from: "agent_2123456789abcdef0123456789abcdef".into(), to: "agent_3123456789abcdef0123456789abcdef".into(), message_type: wefton_contracts::proto_vocab::MessageType::Info, body: [("text".into(), wefton_foundation::core_error::JsonValue::String("hello production".into()))].into(), idempotency_key: "harness-msg-example".into(), task_id: None, thread_id: None, correlation_id: None, priority: None, response_required: None, message_id: None, context_policy: None }).expect("production send succeeds");
    let row = h.state_inputs().state.project_store("project_1123456789abcdef0123456789abcdef").unwrap().get("messages", &sent.message_id).expect("production message read").expect("row exists");
    assert!(row.fields.contains_key("body"), "stored body present");
}

#[test]
fn messages_send_persists_through_production() {
    let h = harness::Prod::new();
    seed(&h);
    let envelope = h
        .send(&wefton_contracts::proto_envelope::EnvelopeInput {
            project_id: PROJECT.into(),
            from: ALICE.into(),
            to: BOB.into(),
            message_type: MessageType::Info,
            body: [("text".into(), text("hello production"))].into(),
            idempotency_key: "harness-msg-1".into(),
            task_id: None,
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: None,
            message_id: None,
            context_policy: None,
        })
        .expect("production send succeeds");
    assert_eq!(envelope.from, ALICE);
    assert_eq!(envelope.to, BOB);
    let state = h.state_inputs().state.clone();
    let store = state.project_store(PROJECT).unwrap();
    let row = store
        .get("messages", &envelope.message_id)
        .expect("production message read")
        .expect("production message row exists");
    assert!(row.fields.contains_key("body"), "stored body present");
}

#[test]
fn messages_reconcile_uses_production_settlement() {
    let h = harness::Prod::new();
    seed(&h);

    let request = wefton_contracts::platform_recovery_records::RecoveryReconcileRequest {
        interface_revision: "test".into(),
        schema_version: 1,
        request_id: "harness-reconcile-1".into(),
        scope: wefton_contracts::platform_records::PlatformScope {
            os: "linux".into(),
            user_identity: "harness".into(),
            data_dir_identity: h.data_dir().to_string_lossy().into_owned(),
            project_id: Some(PROJECT.into()),
        },
        reason_code: "harness".into(),
        recovery_id: "harness".into(),
        event_id: "harness".into(),
        owner_epoch: 0,
        work_ids: Vec::new(),
        checkpoint_revision: 0,
        stop_intent_revision: 0,
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "harness-reconcile".into(),
            phase: "reconcile".into(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
        cancel_ref: "harness".into(),
    };
    let items = h
        .reconcile_work(&request)
        .expect("production reconcile handles empty work");
    assert!(items.is_empty(), "no work means no items, not a refusal");
    let state = h.state_inputs().state.clone();
    let store = state.project_store(PROJECT).unwrap();
    assert!(
        store
            .list("reply-settlements", &|_| true)
            .expect("settlement read")
            .is_empty(),
        "no settlement side effects"
    );
}
