//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

use harness::sessions::host_request;
use wefton_foundation::core_error::{ErrorCode, JsonValue};

const PROJECT: &str = "project_aacc0000000000000000000000000003";
const LEADER: &str = "agent_aacc0000000000000000000000000006";
const WORKER: &str = "agent_aacc0000000000000000000000000007";
const ACTOR: &str = "human:operator";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

#[test]
fn auto_testrt_default_refuses_unknown_stub_runtime() {
    let h = harness::Prod::new();
    h.seed_session_host(PROJECT, LEADER, WORKER);
    h.state_inputs()
        .state
        .project_store(PROJECT)
        .expect("harness session store")
        .update("agents", WORKER, None, &mut |record| {
            // test.stub is a known runtime under test-runtime, so the unknown
            // id must stay unknown in both builds.
            record
                .fields
                .insert("runtimePluginId".into(), text("test.unknown-stub"));
            Ok(None)
        })
        .expect("point worker at the unknown runtime");
    // The project policy is present, so the unknown runtime is the only blocker.
    h.state_inputs()
        .state
        .store()
        .update("projects", PROJECT, None, &mut |record| {
            record.fields.insert(
                "policy".into(),
                JsonValue::Object(
                    [("sandbox".into(), JsonValue::Object(Default::default()))].into(),
                ),
            );
            record.fields.insert(
                "policyRevision".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
            );
            Ok(None)
        })
        .expect("give the project a launch policy");
    h.send(&wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: PROJECT.into(),
        from: LEADER.into(),
        to: WORKER.into(),
        message_type: wefton_contracts::proto_vocab::MessageType::Info,
        body: [("text".into(), text("start"))].into(),
        idempotency_key: "harness-auto-testrt-1".into(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    })
    .expect("production send queues the trigger");
    let error = h
        .run_host(&host_request(WORKER, PROJECT, ACTOR))
        .expect_err("the default build must refuse the unknown runtime");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("runtime_mode_missing".into()))
    );

    assert!(
        wefton_transports::runtime_identity::production_table()
            .lookup("test.stub")
            .is_none()
    );
}
