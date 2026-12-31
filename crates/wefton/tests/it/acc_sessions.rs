//! ACCEPTANCE:
#![cfg(target_os = "linux")]
#![allow(dead_code)]

use crate::harness;

use harness::sessions::host_request;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::{InsertRecord, StorePort};

const PROJECT: &str = "project_0123456789abcdef0123456789abcdef";
const WORKER: &str = "agent_0123456789abcdef0123456789abcdef";
const LEADER: &str = "agent_1123456789abcdef0123456789abcdef";
const ACTOR: &str = "human:operator";

fn text(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}

fn put(store: &dyn StorePort, collection: &str, id: &str, fields: Vec<(String, JsonValue)>) {
    store
        .insert(
            collection,
            &InsertRecord {
                id: id.into(),
                fields: fields.into_iter().collect(),
            },
        )
        .unwrap();
}

fn agent_fields(role: &str, worktree: &str) -> Vec<(String, JsonValue)> {
    vec![
        ("projectId".into(), text(PROJECT)),
        ("role".into(), text(role)),
        ("name".into(), text(role)),
        ("status".into(), text("IDLE")),
        ("runtimePluginId".into(), text("openai.codex")),
        ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
        (
            "modelSelection".into(),
            JsonValue::Object(
                [
                    ("model".into(), text("explicit")),
                    ("effort".into(), text("explicit")),
                ]
                .into(),
            ),
        ),
        ("worktree".into(), text(worktree)),
    ]
}

fn seed(h: &harness::Prod) {
    h.seed_session_host(PROJECT, LEADER, WORKER);
    let _ = JsonNumber::Unsigned(0);
}

fn trigger(id: &str) -> wefton_contracts::proto_envelope::EnvelopeInput {
    wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: PROJECT.into(),
        from: LEADER.into(),
        to: WORKER.into(),
        message_type: wefton_contracts::proto_vocab::MessageType::Info,
        body: [("text".into(), text("start"))].into(),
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
fn sessions_example_reports_one_settlement() {
    let h = harness::Prod::new_with_scripted_runtime();
    h.seed_session_host("project_0123456789abcdef0123456789abcdef", "agent_1123456789abcdef0123456789abcdef", "agent_0123456789abcdef0123456789abcdef");
    h.send(&wefton_contracts::proto_envelope::EnvelopeInput { project_id: "project_0123456789abcdef0123456789abcdef".into(), from: "agent_1123456789abcdef0123456789abcdef".into(), to: "agent_0123456789abcdef0123456789abcdef".into(), message_type: wefton_contracts::proto_vocab::MessageType::Info, body: [("text".into(), wefton_foundation::core_error::JsonValue::String("start".into()))].into(), idempotency_key: "harness-example-1".into(), task_id: None, thread_id: None, correlation_id: None, priority: None, response_required: None, message_id: None, context_policy: None }).expect("production send queues the trigger");
    h.run_host(&harness::sessions::host_request("agent_0123456789abcdef0123456789abcdef", "project_0123456789abcdef0123456789abcdef", "human:operator")).expect("production run_host succeeds");
    assert_eq!(h.state_inputs().state.project_store("project_0123456789abcdef0123456789abcdef").unwrap().list("reply-settlements", &|_| true).unwrap().len(), 1, "one production settlement");
}

#[test]
fn sessions_run_host_records_through_production() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed(&h);

    let sent = h
        .send(&wefton_contracts::proto_envelope::EnvelopeInput {
            project_id: PROJECT.into(),
            from: LEADER.into(),
            to: WORKER.into(),
            message_type: wefton_contracts::proto_vocab::MessageType::Info,
            body: [("text".into(), text("start"))].into(),
            idempotency_key: "harness-turn-1".into(),
            task_id: None,
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: None,
            message_id: None,
            context_policy: None,
        })
        .expect("production send queues the trigger");
    let request = host_request(WORKER, PROJECT, ACTOR);
    let result = h.run_host(&request);
    let state = h.state_inputs().state.clone();
    let store = state.project_store(PROJECT).unwrap();
    let attempts = store.list("budget-attempt-map", &|_| true).unwrap();
    let evidence = store.list("turn-dispatch-evidence", &|_| true).unwrap();
    let settled = store.list("reply-settlements", &|_| true).unwrap();
    let bindings = store.list("runtime-session-bindings", &|_| true).unwrap();
    eprintln!(
        "run_host result: {result:?}\nattempts={} evidence={} settled={} bindings={}",
        attempts.len(),
        evidence.len(),
        settled.len(),
        bindings.len()
    );
    assert!(
        result.is_ok(),
        "production run_host succeeds with scripted runtime: {result:?}"
    );

    assert_eq!(attempts.len(), 1, "one production budget attempt");
    assert_eq!(evidence.len(), 1, "one production dispatch evidence");
    assert_eq!(settled.len(), 1, "one production settlement");
    assert_eq!(
        settled[0].fields.get("settled"),
        Some(&JsonValue::Bool(true)),
        "settlement is settled"
    );
    assert_eq!(
        settled[0].fields.get("reply"),
        Some(&JsonValue::String("msg1\n\nVERDICT FAIL: msg2".into())),
        "settled reply text"
    );
    assert_eq!(bindings.len(), 1, "one production runtime binding");
    assert_eq!(
        bindings[0].fields.get("runtime_session_id"),
        Some(&JsonValue::String("runtime-thread".into())),
        "scripted runtime session bound"
    );
    assert_eq!(sent.to, WORKER);
}
