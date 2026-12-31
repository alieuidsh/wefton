#[path = "../../../service/tests/it/u_c4_service_b2_orch_service.rs"]
mod service_fixture;

use std::sync::Arc;
use wefton_execution_ports::clock::ClockPort;
use wefton_feature_ports::intake::{EffectAuthorization, EffectScope};
use wefton_foundation::core_error::{JsonValue, WeftonError};

struct Clock;
impl ClockPort for Clock {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH
    }
    fn sleep(&self, _: u64) {}
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        unreachable!()
    }
}
fn reason(e: &WeftonError) -> Option<&JsonValue> {
    e.details.get("reason")
}
#[test]
fn authority_issuance_and_verified_handoff() {
    let (state, service) = service_fixture::verifier_fixture::setup();
    let scope = EffectScope {
        project_id: Some("p1".into()),
        task_id: None,
        workspace_root: None,
        workspace_identity: None,
        resource: Some("target".into()),
        runtime_id: Some("runtime.r".into()),
        plugin_id: None,
        run_id: None,
    };
    let unavailable = JsonValue::String("authorization_unavailable".into());
    assert_eq!(
        reason(
            &service
                .authorize_effect("agent:leader", "session.run", &scope)
                .unwrap_err()
        ),
        Some(&unavailable)
    );
    let no_verifier = service.clone();
    let service = service.with_session_run_verifier(
        wefton_sessions::session_command::session_run_verifier(state, Arc::new(Clock)),
    );
    let evidence = service
        .authorize_effect("agent:leader", "session.run", &scope)
        .unwrap();
    assert_eq!(
        reason(
            &service
                .authorize_effect("agent:other", "session.run", &scope)
                .unwrap_err()
        ),
        Some(&unavailable)
    );
    let mut calls = 0;
    let error = no_verifier
        .with_effect(
            &evidence,
            "agent:leader",
            "session.run",
            &scope,
            &mut || {
                calls += 1;
                Ok(())
            },
        )
        .unwrap_err();
    // The verifier issued this decision into its own table; a service without
    // a verifier has never seen the id, so it is an unknown-decision refusal,
    // not a blanket "not implemented yet".
    let unknown = JsonValue::String("evidence_unknown".into());
    assert_eq!(reason(&error), Some(&unknown));
    service
        .with_effect(
            &evidence,
            "agent:leader",
            "session.run",
            &scope,
            &mut || {
                calls += 1;
                Ok(())
            },
        )
        .unwrap();
    let mut forged = evidence.clone();
    forged.authorization_revision += 1;
    // The verifier reports the precise refusal reason; nothing here runs.
    for (candidate, actor, expected) in [
        (&forged, "agent:leader", "evidence_mismatch"),
        (&evidence, "agent:other", "principal_mismatch"),
    ] {
        let error = service
            .with_effect(candidate, actor, "session.run", &scope, &mut || {
                calls += 1;
                Ok(())
            })
            .unwrap_err();
        assert_eq!(
            reason(&error),
            Some(&JsonValue::String(expected.into())),
            "actor {actor}"
        );
    }
    assert_eq!(calls, 1);
}
