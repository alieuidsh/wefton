//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use harness::sessions::host_request;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::store::InsertRecord;

const PROJECT: &str = "project_7123456789abcdef0123456789abcdef";
const WORKER: &str = "agent_8123456789abcdef0123456789abcdef";
const LEADER: &str = "agent_9123456789abcdef0123456789abcdef";
const ACTOR: &str = "human:operator";
const RUNTIME: &str = "openai.codex";

fn text(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}

fn agent_fields(role: &str, worktree: &str) -> Vec<(String, JsonValue)> {
    vec![
        ("projectId".into(), text(PROJECT)),
        ("role".into(), text(role)),
        ("name".into(), text(role)),
        ("status".into(), text("IDLE")),
        ("runtimePluginId".into(), text(RUNTIME)),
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
    h.seed_project(PROJECT);
    h.seed_runtime(RUNTIME);
    let state = h.state_inputs().state.clone();
    state
        .store()
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert("openedBy".into(), text(ACTOR));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let worktree = h.data_dir().join("worker");
    std::fs::create_dir_all(&worktree).unwrap();
    std::fs::create_dir_all(worktree.join(".git")).unwrap();
    let catalog = ["gpt-5.6-terra", "gpt-5.6-sol"]
        .map(|model| {
            JsonValue::Object(
                [
                    ("model".into(), text(model)),
                    ("cli".into(), text("openai.codex")),
                    ("cliId".into(), text(model)),
                    (
                        "efforts".into(),
                        JsonValue::Array([text("low"), text("high")].into()),
                    ),
                ]
                .into(),
            )
        })
        .to_vec();
    state
        .store()
        .insert(
            "model-policy",
            &InsertRecord {
                id: "policy".into(),
                fields: [("catalog".into(), JsonValue::Array(catalog))].into(),
            },
        )
        .unwrap();
    let store = state.project_store(PROJECT).unwrap();
    let worktree = worktree.to_str().unwrap().to_owned();
    for (id, role) in [(LEADER, "leader"), (WORKER, "worker")] {
        let fields: std::collections::BTreeMap<String, JsonValue> =
            agent_fields(role, &worktree).into_iter().collect();
        store
            .insert(
                "agents",
                &InsertRecord {
                    id: id.into(),
                    fields,
                },
            )
            .unwrap();
    }
    let _ = JsonNumber::Unsigned(0);
}

fn trigger(h: &harness::Prod) {
    h.send(&wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: PROJECT.into(),
        from: LEADER.into(),
        to: WORKER.into(),
        message_type: wefton_contracts::proto_vocab::MessageType::Info,
        body: [("text".into(), text("start"))].into(),
        idempotency_key: "harness-qrl-1".into(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    })
    .expect("production send queues the trigger");
}

fn relay(
    state: &std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    root: &std::path::Path,
) -> impl FnMut() -> Result<(), wefton_foundation::core_error::WeftonError> + use<> {
    let state = state.clone();
    let root = root.to_path_buf();
    move || {
        let mut budget = wefton_state_ports::audit::AuditRelayBudget {
            max_clear_attempts: 10,
            max_rows: 10,
            max_steps: 100,
            max_elapsed: std::time::Duration::from_secs(10),
            rows_used: 0,
            steps_used: 0,
            cleared: 0,
            last_elapsed: std::time::Duration::ZERO,
        };
        wefton_state_ports::audit::relay_audit_obligations(
            state.as_ref(),
            &root.join("locks/audit-obligations.lock"),
            None,
            &wefton_foundation::redact::held_value_registry(),
            &mut budget,
            &|| std::time::Duration::ZERO,
        )
    }
}

#[test]
fn qrl_completed_turn_resets_rate_streak_through_run_host() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed(&h);
    trigger(&h);
    let state = h.state_inputs().state.clone();
    let hold = wefton_usage::runtime_holds::RuntimeHold {
        key: wefton_usage::runtime_holds::HoldKey::new(RUNTIME, "default").unwrap(),
        set_at: 10,
        reason: "rate".into(),
        kind: wefton_usage::runtime_holds::HoldKind::Rate {
            attempt: 2,
            next_eligible: 20,
            retry_after: None,
        },
        notice_sent: false,
    };
    let mut flush = relay(&state, h.data_dir());
    assert!(wefton_usage::runtime_holds::set(state.store(), hold, "system", &mut flush).unwrap());
    assert_eq!(
        wefton_usage::runtime_holds::next_rate_attempt(
            state.store(),
            &wefton_usage::runtime_holds::HoldKey::new(RUNTIME, "default").unwrap()
        )
        .unwrap(),
        3
    );

    let result = h.run_host(&host_request(WORKER, PROJECT, ACTOR));
    assert!(result.is_ok(), "production run_host succeeds: {result:?}");
    assert_eq!(
        wefton_usage::runtime_holds::next_rate_attempt(
            state.store(),
            &wefton_usage::runtime_holds::HoldKey::new(RUNTIME, "default").unwrap()
        )
        .unwrap(),
        1,
        "expired streak reset to attempt 0 by production record_failure"
    );
}

#[test]
fn qrl_rate_limited_turn_records_hold_through_run_host() {
    let h = harness::Prod::new_with_scripted_runtime();
    seed(&h);

    h.send(&wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: PROJECT.into(),
        from: LEADER.into(),
        to: WORKER.into(),
        message_type: wefton_contracts::proto_vocab::MessageType::Info,
        body: [(
            "text".into(),
            text("please harness-fail:rate-limited:reset now"),
        )]
        .into(),
        idempotency_key: "harness-qrl-fail-1".into(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    })
    .expect("production send queues the failing trigger");
    let state = h.state_inputs().state.clone();
    let error = h
        .run_host(&host_request(WORKER, PROJECT, ACTOR))
        .expect_err("rate-limited turn fails the run");
    assert!(
        error.message.contains("turn_not_completed")
            || error.code == wefton_foundation::core_error::ErrorCode::Unsupported,
        "production turn failure surfaces: {error:?}"
    );

    assert_eq!(
        wefton_usage::runtime_holds::next_rate_attempt(
            state.store(),
            &wefton_usage::runtime_holds::HoldKey::new(RUNTIME, "default").unwrap()
        )
        .unwrap(),
        2,
        "production record_failure wrote the rate hold"
    );
    let store = state.project_store(PROJECT).unwrap();
    let records = store.list("host-run-records", &|_| true).unwrap();
    assert!(
        records.iter().any(|row| row.fields.get("failure_class")
            == Some(&JsonValue::String("rate_limited".into()))),
        "production run record carries the rate_limited class"
    );
}
