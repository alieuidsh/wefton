//! ACCEPTANCE:

use std::time::{Duration, UNIX_EPOCH};

use wefton_contracts::platform_records::{
    ClockEvidence, PlatformDeadline, PlatformScope, interface_revision, schema_version,
};
use wefton_contracts::platform_recovery_records::RecoveryReconcileRequest;
use wefton_feature_ports::recovery::RecoveryService;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_sessions::sessions::recovery_provider::RecoveryProvider;

fn assert_typed_refusal(error: &WeftonError) {
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("recovery_evidence_missing".to_string()))
    );
    assert!(
        error.message.contains("Held:"),
        "message missing English portion: {}",
        error.message
    );
    assert!(
        error.message.contains("已暫停"),
        "message missing zh-TW portion: {}",
        error.message
    );
}

#[test]
fn recovery_evidence_missing() {
    let request = RecoveryReconcileRequest {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "s15-request-1".into(),
        scope: PlatformScope {
            os: "linux".into(),
            user_identity: "alice".into(),
            data_dir_identity: "data-1".into(),
            project_id: Some("s15-project".into()),
        },
        reason_code: "recovery".into(),
        recovery_id: "recovery-1".into(),
        event_id: "event-1".into(),
        owner_epoch: 7,
        work_ids: vec!["task-1".into()],
        checkpoint_revision: 1,
        stop_intent_revision: 1,
        deadline: PlatformDeadline {
            operation_id: "op-1".into(),
            phase: "recovery".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: Some(UNIX_EPOCH + Duration::from_secs(3600)),
            clock_evidence: ClockEvidence::Verified,
        },
        cancel_ref: "cancel-1".into(),
    };
    let error = RecoveryService::reconcile(&RecoveryProvider, &request).unwrap_err();
    assert_typed_refusal(&error);
}

#[test]
fn session_recovery_duplicate_request_stays_refused() {
    let first_request = RecoveryReconcileRequest {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "s15-request-1".into(),
        scope: PlatformScope {
            os: "linux".into(),
            user_identity: "alice".into(),
            data_dir_identity: "data-1".into(),
            project_id: Some("s15-project".into()),
        },
        reason_code: "recovery".into(),
        recovery_id: "recovery-1".into(),
        event_id: "event-1".into(),
        owner_epoch: 7,
        work_ids: vec!["task-1".into()],
        checkpoint_revision: 1,
        stop_intent_revision: 1,
        deadline: PlatformDeadline {
            operation_id: "op-1".into(),
            phase: "recovery".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: Some(UNIX_EPOCH + Duration::from_secs(3600)),
            clock_evidence: ClockEvidence::Verified,
        },
        cancel_ref: "cancel-1".into(),
    };
    let first = RecoveryService::reconcile(&RecoveryProvider, &first_request).unwrap_err();
    assert_typed_refusal(&first);
    let second_request = RecoveryReconcileRequest {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "s15-request-1".into(),
        scope: PlatformScope {
            os: "linux".into(),
            user_identity: "alice".into(),
            data_dir_identity: "data-1".into(),
            project_id: Some("s15-project".into()),
        },
        reason_code: "recovery".into(),
        recovery_id: "recovery-1".into(),
        event_id: "event-1".into(),
        owner_epoch: 7,
        work_ids: vec!["task-1".into()],
        checkpoint_revision: 1,
        stop_intent_revision: 1,
        deadline: PlatformDeadline {
            operation_id: "op-1".into(),
            phase: "recovery".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: Some(UNIX_EPOCH + Duration::from_secs(3600)),
            clock_evidence: ClockEvidence::Verified,
        },
        cancel_ref: "cancel-1".into(),
    };
    let second = RecoveryService::reconcile(&RecoveryProvider, &second_request).unwrap_err();
    assert_typed_refusal(&second);
}

#[test]
fn session_recovery_changed_revisions_stay_refused() {
    let request = RecoveryReconcileRequest {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "s15-request-1".into(),
        scope: PlatformScope {
            os: "linux".into(),
            user_identity: "alice".into(),
            data_dir_identity: "data-1".into(),
            project_id: Some("s15-project".into()),
        },
        reason_code: "recovery".into(),
        recovery_id: "recovery-1".into(),
        event_id: "event-1".into(),
        owner_epoch: 7,
        work_ids: vec!["task-1".into()],
        checkpoint_revision: 1,
        stop_intent_revision: 1,
        deadline: PlatformDeadline {
            operation_id: "op-1".into(),
            phase: "recovery".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: Some(UNIX_EPOCH + Duration::from_secs(3600)),
            clock_evidence: ClockEvidence::Verified,
        },
        cancel_ref: "cancel-1".into(),
    };
    let error = RecoveryService::reconcile(&RecoveryProvider, &request).unwrap_err();
    assert_typed_refusal(&error);
    let changed = RecoveryReconcileRequest {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "s15-request-1".into(),
        scope: PlatformScope {
            os: "linux".into(),
            user_identity: "alice".into(),
            data_dir_identity: "data-1".into(),
            project_id: Some("s15-project".into()),
        },
        reason_code: "recovery".into(),
        recovery_id: "recovery-1".into(),
        event_id: "event-1".into(),
        owner_epoch: 6,
        work_ids: vec!["task-1".into()],
        checkpoint_revision: 1,
        stop_intent_revision: 2,
        deadline: PlatformDeadline {
            operation_id: "op-1".into(),
            phase: "recovery".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: Some(UNIX_EPOCH + Duration::from_secs(3600)),
            clock_evidence: ClockEvidence::Verified,
        },
        cancel_ref: "cancel-1".into(),
    };
    let error = RecoveryService::reconcile(&RecoveryProvider, &changed).unwrap_err();
    assert_typed_refusal(&error);
}

#[test]
fn session_recovery_zero_budget_stays_refused() {
    let request = RecoveryReconcileRequest {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "s15-request-1".into(),
        scope: PlatformScope {
            os: "linux".into(),
            user_identity: "alice".into(),
            data_dir_identity: "data-1".into(),
            project_id: Some("s15-project".into()),
        },
        reason_code: "recovery".into(),
        recovery_id: "recovery-1".into(),
        event_id: "event-1".into(),
        owner_epoch: 7,
        work_ids: vec!["task-1".into()],
        checkpoint_revision: 1,
        stop_intent_revision: 1,
        deadline: PlatformDeadline {
            operation_id: "op-1".into(),
            phase: "recovery".into(),
            remaining_ms: 0,
            absolute_not_after_utc: Some(UNIX_EPOCH + Duration::from_secs(3600)),
            clock_evidence: ClockEvidence::Verified,
        },
        cancel_ref: "cancel-1".into(),
    };
    let error = RecoveryService::reconcile(&RecoveryProvider, &request).unwrap_err();
    assert_typed_refusal(&error);
}

#[test]
fn session_recovery_unconfirmed_clock_stays_refused() {
    let request = RecoveryReconcileRequest {
        interface_revision: interface_revision(),
        schema_version: schema_version(),
        request_id: "s15-request-1".into(),
        scope: PlatformScope {
            os: "linux".into(),
            user_identity: "alice".into(),
            data_dir_identity: "data-1".into(),
            project_id: Some("s15-project".into()),
        },
        reason_code: "recovery".into(),
        recovery_id: "recovery-1".into(),
        event_id: "event-1".into(),
        owner_epoch: 7,
        work_ids: vec!["task-1".into()],
        checkpoint_revision: 1,
        stop_intent_revision: 1,
        deadline: PlatformDeadline {
            operation_id: "op-1".into(),
            phase: "recovery".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: Some(UNIX_EPOCH + Duration::from_secs(3600)),
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: "cancel-1".into(),
    };
    let error = RecoveryService::reconcile(&RecoveryProvider, &request).unwrap_err();
    assert_typed_refusal(&error);
}
