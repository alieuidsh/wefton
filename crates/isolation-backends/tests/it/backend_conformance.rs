#[cfg(target_os = "linux")]
use wefton_contracts::platform_records::*;
#[cfg(target_os = "linux")]
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[cfg(target_os = "linux")]
fn assert_supported(result: BackendProbeResult, request: &BackendProbeRequest) {
    assert_eq!(result.status, BackendProbeStatus::Supported);
    assert_eq!(result.backend_id.as_str(), "linux-bubblewrap");
    assert_eq!(result.request_id, request.request_id);
    assert_eq!(result.scope, request.scope);
    assert_eq!(result.reason_code, request.reason_code);
    assert_eq!(result.interface_revision, "S15-IF-2");
    assert_eq!(result.schema_version, 1);
    assert!(result.fix_keys.is_empty());
    assert!(result.capabilities.iter().any(|entry| {
        entry.name == "namespaces" && entry.level == EnforcementCapabilityLevel::Native
    }));
}

#[cfg(target_os = "linux")]
fn assert_candidate(entry: &JsonValue, name: &str, binary: &str) {
    let JsonValue::Object(fields) = entry else {
        panic!("candidate is not an object: {entry:?}");
    };
    assert!(fields.keys().map(String::as_str).eq([
        "backend",
        "capabilities",
        "fix_keys",
        "status"
    ]));
    assert_eq!(fields.get("backend"), Some(&JsonValue::String(name.into())));
    let Some(JsonValue::String(status)) = fields.get("status") else {
        panic!("missing status for {name}");
    };
    assert!(["Unsupported", "Unconfirmed"].contains(&status.as_str()));
    let Some(JsonValue::String(capabilities)) = fields.get("capabilities") else {
        panic!("missing capabilities for {name}");
    };
    for capability in [binary, "namespaces", "mappings", "kernel_policy"] {
        assert!(capabilities.contains(&format!("name: \"{capability}\"")));
    }
    let Some(JsonValue::Array(fixes)) = fields.get("fix_keys") else {
        panic!("missing fix keys for {name}");
    };
    assert!(!fixes.is_empty());
}

#[cfg(target_os = "linux")]
fn assert_refusal(error: WeftonError) {
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.message,
        "isolated launch refused: backend probe unsupported"
    );
    assert!(error.details.keys().map(String::as_str).eq(["candidates"]));
    let Some(JsonValue::Array(entries)) = error.details.get("candidates") else {
        panic!("missing candidate evidence");
    };
    let [bubblewrap] = entries.as_slice() else {
        panic!("expected the single candidate record: {entries:?}");
    };
    assert_candidate(bubblewrap, "Bubblewrap", "bwrap_binaries");
}

#[cfg(target_os = "linux")]
#[test]
fn real_linux_startup_probe() {
    use wefton_isolation_backends::backend_registry::startup_self_probe;

    let request = BackendProbeRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "startup-test".into(),
        scope: PlatformScope {
            os: "linux".into(),
            user_identity: "test".into(),
            data_dir_identity: "test".into(),
            project_id: None,
        },
        reason_code: "startup".into(),
        required_capabilities: vec!["namespaces".into()],
        integration_identity: BackendIntegrationIdentity {
            backend_id: "test".into(),
            sdk_or_helper_version: "test".into(),
            policy_contract_version: "test".into(),
        },
        deadline: PlatformDeadline {
            operation_id: "startup".into(),
            phase: "probe".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: "test".into(),
    };
    match startup_self_probe(&request) {
        Ok(result) => assert_supported(result, &request),
        Err(error) => assert_refusal(error),
    }
}
