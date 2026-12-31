use wefton_contracts::platform_records::{BackendProbeResult, BackendProbeStatus};
use wefton_execution_ports::isolation_backend::IsolationBackend;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostOs {
    Windows,
    Linux,
}

pub fn detect_os()
-> Result<crate::backend_registry::HostOs, wefton_foundation::core_error::WeftonError> {
    detect_os_name(std::env::consts::OS)
}

fn detect_os_name(name: &str) -> Result<HostOs, WeftonError> {
    match name {
        "linux" => Ok(HostOs::Linux),
        "windows" => Ok(HostOs::Windows),
        _ => Err(unsupported_os()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IsolationBackendKind {
    ProcessContainer,
    Bubblewrap,
}

pub fn fallback_order(
    os: crate::backend_registry::HostOs,
) -> Vec<crate::backend_registry::IsolationBackendKind> {
    use IsolationBackendKind::{Bubblewrap, ProcessContainer};
    match os {
        HostOs::Linux => vec![Bubblewrap],
        HostOs::Windows => vec![ProcessContainer],
    }
}

pub fn select_backend(
    os: crate::backend_registry::HostOs,
    image_backed: bool,
    request: &wefton_contracts::platform_records::BackendProbeRequest,
) -> Result<
    (
        crate::backend_registry::IsolationBackendKind,
        wefton_contracts::platform_records::BackendProbeResult,
    ),
    wefton_foundation::core_error::WeftonError,
> {
    if image_backed && os == HostOs::Linux {
        return Err(image_backed_unsupported(&os));
    }
    select_with(os, |kind| {
        let request = candidate_request(request, &kind);
        match kind {
            IsolationBackendKind::Bubblewrap => {
                crate::linux_bubblewrap::BubblewrapBackend.probe(&request)
            }
            IsolationBackendKind::ProcessContainer => Err(unsupported_os()),
        }
    })
}

fn image_backed_unsupported(os: &HostOs) -> WeftonError {
    let supported: &[&str] = match os {
        HostOs::Linux => &["bubblewrap"],
        HostOs::Windows => &["process-container"],
    };
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "image-backed launch refused: this release supports bubblewrap on Linux and the Windows process container on Windows".to_string(),
        details: std::collections::BTreeMap::from([
            (
                "reason".to_string(),
                JsonValue::String("image_backed_unsupported".to_string()),
            ),
            (
                "os".to_string(),
                JsonValue::String(format!("{os:?}").to_lowercase()),
            ),
            (
                "supported_backends".to_string(),
                JsonValue::Array(
                    supported
                        .iter()
                        .map(|name| JsonValue::String(name.to_string()))
                        .collect(),
                ),
            ),
        ]),
    }
}

fn candidate_request(
    request: &wefton_contracts::platform_records::BackendProbeRequest,
    kind: &IsolationBackendKind,
) -> wefton_contracts::platform_records::BackendProbeRequest {
    let mut candidate = request.clone();
    let binary = match kind {
        IsolationBackendKind::Bubblewrap => Some("bwrap_binaries"),
        IsolationBackendKind::ProcessContainer => None,
    };
    if let Some(binary) = binary
        && !candidate.required_capabilities.is_empty()
        && !candidate
            .required_capabilities
            .iter()
            .any(|value| value == binary)
    {
        candidate.required_capabilities.push(binary.into());
    }
    candidate
}

pub fn startup_self_probe(
    request: &wefton_contracts::platform_records::BackendProbeRequest,
) -> Result<
    wefton_contracts::platform_records::BackendProbeResult,
    wefton_foundation::core_error::WeftonError,
> {
    select_backend(detect_os()?, false, request).map(|(_, result)| result)
}

fn select_with(
    os: HostOs,
    mut probe: impl FnMut(IsolationBackendKind) -> Result<BackendProbeResult, WeftonError>,
) -> Result<(IsolationBackendKind, BackendProbeResult), WeftonError> {
    let mut evidence = Vec::new();
    for kind in fallback_order(os) {
        let result = probe(kind.clone())?;
        if result.status == BackendProbeStatus::Supported {
            return Ok((kind, result));
        }
        evidence.push(JsonValue::Object(std::collections::BTreeMap::from([
            (
                "backend".to_string(),
                JsonValue::String(format!("{kind:?}")),
            ),
            (
                "status".to_string(),
                JsonValue::String(format!("{:?}", result.status)),
            ),
            (
                "capabilities".to_string(),
                JsonValue::String(format!("{:?}", result.capabilities)),
            ),
            (
                "fix_keys".to_string(),
                JsonValue::Array(result.fix_keys.into_iter().map(JsonValue::String).collect()),
            ),
        ])));
    }
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: "isolated launch refused: backend probe unsupported".to_string(),
        details: std::collections::BTreeMap::from([(
            "candidates".to_string(),
            JsonValue::Array(evidence),
        )]),
    })
}

fn unsupported_os() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "isolation backend unsupported on this operating system".to_string(),
        details: std::collections::BTreeMap::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_contracts::platform_records::{InteractiveSessionStatus, PlatformScope};

    fn result(status: BackendProbeStatus, name: &str) -> BackendProbeResult {
        BackendProbeResult {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "request".into(),
            scope: PlatformScope {
                os: "linux".into(),
                user_identity: "user".into(),
                data_dir_identity: "data".into(),
                project_id: None,
            },
            reason_code: "test".into(),
            status,
            backend_id: name.into(),
            observed_integration: None,
            os_version: None,
            interactive_session: InteractiveSessionStatus::Unconfirmed,
            capabilities: vec![],
            observed_at: std::time::UNIX_EPOCH,
            fix_keys: vec![format!("fix.{name}")],
        }
    }

    #[test]
    fn selection_requires_the_candidate_binary_without_changing_the_caller_request() {
        use wefton_contracts::platform_records::{
            BackendIntegrationIdentity, BackendProbeRequest, ClockEvidence, PlatformDeadline,
        };
        let request = BackendProbeRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "test".into(),
            scope: result(BackendProbeStatus::Unconfirmed, "test").scope,
            reason_code: "test".into(),
            required_capabilities: vec!["namespaces".into()],
            integration_identity: BackendIntegrationIdentity {
                backend_id: String::new(),
                sdk_or_helper_version: String::new(),
                policy_contract_version: String::new(),
            },
            deadline: PlatformDeadline {
                operation_id: "test".into(),
                phase: "probe".into(),
                remaining_ms: 1000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
            cancel_ref: "test".into(),
        };
        let bubblewrap = candidate_request(&request, &IsolationBackendKind::Bubblewrap);
        assert_eq!(request.required_capabilities, ["namespaces"]);
        assert_eq!(
            bubblewrap.required_capabilities,
            ["namespaces", "bwrap_binaries"]
        );
        assert_eq!(
            candidate_request(&bubblewrap, &IsolationBackendKind::Bubblewrap).required_capabilities,
            bubblewrap.required_capabilities
        );
    }

    #[test]
    fn order_and_first_supported() {
        use IsolationBackendKind::*;
        assert_eq!(fallback_order(HostOs::Linux), vec![Bubblewrap]);
        assert_eq!(fallback_order(HostOs::Windows), vec![ProcessContainer]);
        let expected = result(BackendProbeStatus::Supported, "bubblewrap");
        let mut calls = Vec::new();
        let actual = select_with(HostOs::Linux, |kind| {
            calls.push(kind);
            Ok(expected.clone())
        });
        assert_eq!(actual, Ok((Bubblewrap, expected)));
        assert_eq!(calls, vec![Bubblewrap]);
    }

    #[test]
    fn image_backed_names_supported_backends() {
        use wefton_contracts::platform_records::{
            BackendIntegrationIdentity, BackendProbeRequest, ClockEvidence, PlatformDeadline,
        };
        let request = BackendProbeRequest {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "test".into(),
            scope: result(BackendProbeStatus::Unconfirmed, "test").scope,
            reason_code: "test".into(),
            required_capabilities: vec![],
            integration_identity: BackendIntegrationIdentity {
                backend_id: String::new(),
                sdk_or_helper_version: String::new(),
                policy_contract_version: String::new(),
            },
            deadline: PlatformDeadline {
                operation_id: "test".into(),
                phase: "probe".into(),
                remaining_ms: 1000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
            cancel_ref: "test".into(),
        };
        let error = select_backend(HostOs::Linux, true, &request).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("image_backed_unsupported".into()))
        );
        assert_eq!(
            error.details.get("supported_backends"),
            Some(&JsonValue::Array(vec![JsonValue::String(
                "bubblewrap".into()
            )]))
        );
    }

    #[test]
    fn refusal_carries_the_single_candidate() {
        let actual = select_with(HostOs::Linux, |kind| {
            Ok(result(
                BackendProbeStatus::Unsupported,
                &format!("{kind:?}"),
            ))
        });
        let entry = |name: &str| {
            JsonValue::Object(std::collections::BTreeMap::from([
                ("backend".into(), JsonValue::String(name.into())),
                ("status".into(), JsonValue::String("Unsupported".into())),
                ("capabilities".into(), JsonValue::String("[]".into())),
                (
                    "fix_keys".into(),
                    JsonValue::Array(vec![JsonValue::String(format!("fix.{name}"))]),
                ),
            ]))
        };
        assert_eq!(
            actual,
            Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "isolated launch refused: backend probe unsupported".into(),
                details: std::collections::BTreeMap::from([(
                    "candidates".into(),
                    JsonValue::Array(vec![entry("Bubblewrap")]),
                )]),
            })
        );
    }
    #[test]
    fn probe_error_is_propagated() {
        let error = WeftonError {
            code: ErrorCode::IoError,
            message: "probe failed".into(),
            details: [("reason".into(), JsonValue::String("deadline".into()))].into(),
        };
        assert_eq!(
            select_with(HostOs::Linux, |_| Err(error.clone())),
            Err(error)
        );
        assert_eq!(detect_os_name("macos"), Err(unsupported_os()));
        assert_eq!(detect_os_name("unsupported"), Err(unsupported_os()));
    }
}
