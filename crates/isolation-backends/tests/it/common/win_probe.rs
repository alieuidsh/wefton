use wefton_contracts::platform_records::{
    BackendIntegrationIdentity, BackendProbeRequest, ClockEvidence, PlatformDeadline, PlatformScope,
};
use wefton_isolation_backends::win_probe_launch::BACKEND_ID;

pub fn deadline(remaining_ms: u64) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "w1-op-1".to_string(),
        phase: "probe".to_string(),
        remaining_ms,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Verified,
    }
}

pub fn request(
    id: &str,
    required: &[&str],
    remaining_ms: u64,
    policy_contract_version: &str,
) -> BackendProbeRequest {
    BackendProbeRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: id.to_string(),
        scope: PlatformScope {
            os: std::env::consts::OS.to_string(),
            user_identity: "w1-user".to_string(),
            data_dir_identity: "w1-data".to_string(),
            project_id: None,
        },
        reason_code: "probe".to_string(),
        required_capabilities: required.iter().map(|s| s.to_string()).collect(),
        integration_identity: BackendIntegrationIdentity {
            backend_id: BACKEND_ID.to_string(),
            sdk_or_helper_version: "unknown".to_string(),
            policy_contract_version: policy_contract_version.to_string(),
        },
        deadline: deadline(remaining_ms),
        cancel_ref: "none".to_string(),
    }
}
