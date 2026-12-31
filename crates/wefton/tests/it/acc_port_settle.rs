//! ACCEPTANCE:
#![cfg(target_os = "linux")]

use crate::harness;

const PROJECT: &str = "project_a123456789abcdef0123456789abcdef";

#[test]
fn d_settle_reconcile_holds_unknown_work_without_effects() {
    let h = harness::Prod::new();
    h.seed_project(PROJECT);

    let request = wefton_contracts::platform_recovery_records::RecoveryReconcileRequest {
        interface_revision: "test".into(),
        schema_version: 1,
        request_id: "harness-d-settle-1".into(),
        scope: wefton_contracts::platform_records::PlatformScope {
            os: "linux".into(),
            user_identity: "harness".into(),
            data_dir_identity: h.data_dir().to_string_lossy().into_owned(),
            project_id: Some(PROJECT.into()),
        },
        reason_code: "harness".into(),
        recovery_id: "recovery-1".into(),
        event_id: "event-1".into(),
        owner_epoch: 1,
        work_ids: vec!["work-1".into()],
        checkpoint_revision: 1,
        stop_intent_revision: 0,
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "harness-d-settle".into(),
            phase: "reconcile".into(),
            remaining_ms: 5_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
        cancel_ref: "harness".into(),
    };
    let items = h
        .reconcile_work(&request)
        .expect("production reconcile holds unknown work");
    assert_eq!(items.len(), 1, "one item per work id");
    assert_eq!(
        items[0].work_identity_ref, "work-1",
        "unknown work keeps its identity"
    );
    assert_eq!(items[0].reason_code, "unknown_work");
    assert_eq!(
        items[0].disposition, None,
        "held items carry no disposition"
    );
    let state = h.state_inputs().state.clone();
    let store = state.project_store(PROJECT).unwrap();
    for collection in ["reply-settlements", "settled-replies", "messages"] {
        assert!(
            store
                .list(collection, &|_| true)
                .expect("store readable")
                .is_empty(),
            "no production side effects in {collection}"
        );
    }
}
