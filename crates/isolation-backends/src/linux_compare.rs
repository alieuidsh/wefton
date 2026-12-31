use crate::backend_registry::IsolationBackendKind;
use crate::linux_probe::{gather_prerequisites, map_to_i01};
use wefton_contracts::platform_records::{
    BackendIntegrationIdentity, BackendProbeRequest, BackendProbeStatus, PlatformDeadline,
    PlatformScope,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::core_ids::{new_id, opaque_id_text};
use wefton_foundation::redact::held_value_registry;

const WORKLOAD_WINDOW_MS: u64 = 60_000;
const FIXTURE_CONTROL_BOUND_MS: u64 = 10_000;
const INTERFACE_REVISION: &str = "S15-IF-2";
const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinuxFixtureCase {
    Namespaces,
    MissingComponent,
    Network,
    ReadOnly,
    Environment,
    ResourceCaps,
    ProcessTree,
    StateIsolation,
    Resources,
    Foreground,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FixtureExecutionStatus {
    Planned,
    Passed,
    Failed,
    NotRun,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LinuxFixtureRun {
    pub case: crate::linux_compare::LinuxFixtureCase,
    pub candidate: crate::backend_registry::IsolationBackendKind,
    pub records: Vec<wefton_execution_ports::platform::ResourceObservation>,
    pub execution_status: crate::linux_compare::FixtureExecutionStatus,
}

pub fn run_fixture(
    case: crate::linux_compare::LinuxFixtureCase,
    candidate: crate::backend_registry::IsolationBackendKind,
    deadline: &wefton_contracts::platform_records::PlatformDeadline,
) -> Result<crate::linux_compare::LinuxFixtureRun, wefton_foundation::core_error::WeftonError> {
    if deadline.remaining_ms == 0 {
        return Err(deadline_error());
    }
    let backend = match linux_backend_id(&candidate) {
        Some(id) => id,
        None => return Err(non_linux_candidate_error()),
    };
    let bound = FIXTURE_CONTROL_BOUND_MS.min(deadline.remaining_ms);

    let gather_request = probe_request(backend, copy_deadline(deadline, bound), Vec::new())?;
    let evidence = gather_prerequisites(copy_kind(&candidate), &gather_request)?;
    let required: Vec<String> = evidence.iter().map(|e| e.name.clone()).collect();
    let map_request = probe_request(backend, copy_deadline(deadline, bound), required)?;
    let mapped = map_to_i01(copy_kind(&candidate), &map_request, &evidence)?;
    let execution_status = match mapped.status {
        BackendProbeStatus::Supported => crate::linux_compare::FixtureExecutionStatus::Planned,
        BackendProbeStatus::Unsupported | BackendProbeStatus::Unconfirmed => {
            crate::linux_compare::FixtureExecutionStatus::Unsupported
        }
    };
    Ok(crate::linux_compare::LinuxFixtureRun {
        case,
        candidate,
        records: Vec::new(),
        execution_status,
    })
}

pub fn compare_candidates(
    cases: &[crate::linux_compare::LinuxFixtureCase],
    deadline: &wefton_contracts::platform_records::PlatformDeadline,
) -> Result<Vec<crate::linux_compare::LinuxFixtureRun>, wefton_foundation::core_error::WeftonError>
{
    if deadline.remaining_ms == 0 {
        return Err(deadline_error());
    }
    let mut runs = Vec::with_capacity(cases.len());
    for case in cases {
        runs.push(run_fixture(
            copy_case(case),
            IsolationBackendKind::Bubblewrap,
            deadline,
        )?);
    }
    Ok(runs)
}

pub fn workload_window_ms() -> u64 {
    WORKLOAD_WINDOW_MS
}

pub fn fixture_control_bound_ms() -> u64 {
    FIXTURE_CONTROL_BOUND_MS
}

fn linux_backend_id(candidate: &IsolationBackendKind) -> Option<&'static str> {
    match candidate {
        IsolationBackendKind::Bubblewrap => Some("linux-bubblewrap"),
        IsolationBackendKind::ProcessContainer => None,
    }
}

fn copy_kind(candidate: &IsolationBackendKind) -> IsolationBackendKind {
    match candidate {
        IsolationBackendKind::ProcessContainer => IsolationBackendKind::ProcessContainer,
        IsolationBackendKind::Bubblewrap => IsolationBackendKind::Bubblewrap,
    }
}

fn copy_case(case: &LinuxFixtureCase) -> LinuxFixtureCase {
    match case {
        LinuxFixtureCase::Namespaces => LinuxFixtureCase::Namespaces,
        LinuxFixtureCase::MissingComponent => LinuxFixtureCase::MissingComponent,
        LinuxFixtureCase::Network => LinuxFixtureCase::Network,
        LinuxFixtureCase::ReadOnly => LinuxFixtureCase::ReadOnly,
        LinuxFixtureCase::Environment => LinuxFixtureCase::Environment,
        LinuxFixtureCase::ResourceCaps => LinuxFixtureCase::ResourceCaps,
        LinuxFixtureCase::ProcessTree => LinuxFixtureCase::ProcessTree,
        LinuxFixtureCase::StateIsolation => LinuxFixtureCase::StateIsolation,
        LinuxFixtureCase::Resources => LinuxFixtureCase::Resources,
        LinuxFixtureCase::Foreground => LinuxFixtureCase::Foreground,
    }
}

fn copy_deadline(deadline: &PlatformDeadline, remaining_ms: u64) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: deadline.operation_id.clone(),
        phase: deadline.phase.clone(),
        remaining_ms: remaining_ms.min(deadline.remaining_ms),
        absolute_not_after_utc: deadline.absolute_not_after_utc,
        clock_evidence: deadline.clock_evidence.clone(),
    }
}

fn probe_request(
    backend: &str,
    deadline: PlatformDeadline,
    required: Vec<String>,
) -> Result<BackendProbeRequest, WeftonError> {
    let request_id = new_id("linuxfixture")?;
    Ok(BackendProbeRequest {
        interface_revision: INTERFACE_REVISION.to_string(),
        schema_version: SCHEMA_VERSION,
        request_id: opaque_id_text(&request_id).to_string(),
        scope: PlatformScope {
            os: std::env::consts::OS.to_string(),
            user_identity: String::new(),
            data_dir_identity: String::new(),
            project_id: None,
        },
        reason_code: "linux_fixture_run".to_string(),
        required_capabilities: required,
        integration_identity: BackendIntegrationIdentity {
            backend_id: backend.to_string(),
            sdk_or_helper_version: String::new(),
            policy_contract_version: String::new(),
        },
        deadline,
        cancel_ref: String::new(),
    })
}

fn deadline_error() -> WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("deadline".to_string()),
    );
    wefton_error(
        ErrorCode::IoError,
        "fixture deadline already expired",
        &details,
        &held_value_registry(),
    )
}

fn non_linux_candidate_error() -> WeftonError {
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("invalid_input".to_string()),
    );
    wefton_error(
        ErrorCode::InvalidInput,
        "fixture candidate is not a Linux backend",
        &details,
        &held_value_registry(),
    )
}
