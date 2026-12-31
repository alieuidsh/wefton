//! ACCEPTANCE:
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_foundation::core_error::{ErrorCode, JsonValue};

fn scope() -> PlatformScope {
    PlatformScope {
        os: "windows".to_string(),
        user_identity: "user-fixture".to_string(),
        data_dir_identity: "data-fixture".to_string(),
        project_id: Some("project-fixture".to_string()),
    }
}

fn deadline() -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "op-fixture".to_string(),
        phase: "fixture".to_string(),
        remaining_ms: 10_000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    }
}

fn observation_request() -> wefton_execution_ports::platform::ResourceObservationRequest {
    wefton_execution_ports::platform::ResourceObservationRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-fixture".to_string(),
        scope: scope(),
        reason_code: "reason-fixture".to_string(),
        runtime_id: "runtime-fixture".to_string(),
        mode: "mode-fixture".to_string(),
        tree_ids: vec![],
        sample_period_ms: 1_000,
        window_ms: 60_000,
        deadline: deadline(),
    }
}

#[test]
fn observe_resources_not_in_first_release() {
    let error = wefton_isolation_backends::win_measure::observe_resources(&observation_request())
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "windows_resource_observation_not_in_first_release".into()
        ))
    );
}

#[test]
fn measure_disk_categories_not_in_first_release() {
    let error =
        wefton_isolation_backends::win_measure::measure_disk_categories(&observation_request())
            .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "windows_disk_measurement_not_in_first_release".into()
        ))
    );
}

#[test]
fn validate_cidr_policy_not_in_first_release() {
    let policy = wefton_isolation_backends::win_network::NativeCidrPolicy {
        direction: wefton_isolation_backends::win_network::CidrDirection::Egress,
        rules: Vec::new(),
    };
    let error = wefton_isolation_backends::win_network::validate_cidr_policy(&policy).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "windows_native_cidr_policy_not_in_first_release".into()
        ))
    );
}
