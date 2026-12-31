use wefton_contracts::platform_records::{
    BackendLaunchResult, BackendProbeRequest, BackendProbeResult, BackendSpawnRequest,
    BoundedExecRequest, NetworkApplyRequest, PlatformError, PlatformErrorClass, StartedTree,
};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism,
};
use wefton_execution_ports::isolation_backend::{
    BoundedExecResult, IsolationBackend, NetworkApplyResult,
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

pub(crate) const INTERFACE_REVISION: &str = "S15-IF-2";
pub(crate) const SCHEMA_VERSION: u32 = 1;

pub(crate) fn refusal_for(
    request: &BackendSpawnRequest,
    class: PlatformErrorClass,
    reason: &str,
) -> PlatformError {
    refusal_error(
        &request.request_id,
        &request.scope,
        &request.reason_code,
        &request.deadline.phase,
        class,
        reason,
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsMxcBackend;

impl IsolationBackend for WindowsMxcBackend {
    fn run_check(
        &self,
        _request: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
        _clock: &dyn wefton_execution_ports::clock::ClockPort,
        _cancel: &dyn Fn() -> Result<bool, wefton_foundation::core_error::WeftonError>,
        _on_output: &mut wefton_execution_ports::isolation_backend::CheckOutputCallback<'_>,
    ) -> Result<
        wefton_execution_ports::isolation_backend::CheckExecutionResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(crate::runtime_owner_common::run_check_unavailable())
    }

    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), wefton_foundation::core_error::WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "windows-mxc has no engine command; the MXC integration is embedded".into(),
            details: std::collections::BTreeMap::from([(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String("engine_unsupported".into()),
            )]),
        })
    }
    fn probe(
        &self,
        request: &BackendProbeRequest,
    ) -> Result<BackendProbeResult, wefton_foundation::core_error::WeftonError> {
        crate::win_probe_launch::check_deadline(&request.deadline)?;
        let budget_ms = request
            .deadline
            .remaining_ms
            .min(crate::win_probe_launch::win_launch_probe_bound_ms());
        let outcome =
            crate::win_probe_launch::collect_win_launch_checks(&request.request_id, budget_ms);
        crate::win_probe_launch::map_win_launch_probe(request, &outcome)
    }
    fn preflight_retained(
        &self,
        request: &BackendProbeRequest,
        _isolated_network: bool,
    ) -> Result<(), WeftonError> {
        let probe = self.probe(request)?;
        if probe.status == wefton_contracts::platform_records::BackendProbeStatus::Supported {
            return Ok(());
        }
        let bound_ms = crate::win_probe_launch::win_launch_probe_bound_ms();
        Err(crate::win_probe_launch::launch_check_refusal(
            &probe,
            request.deadline.remaining_ms.min(bound_ms),
            bound_ms,
        ))
    }
    fn spawn(&self, request: &BackendSpawnRequest) -> BackendLaunchResult {
        spawn_mxc(request)
    }
    fn network_apply(
        &self,
        request: &NetworkApplyRequest,
    ) -> Result<NetworkApplyResult, wefton_foundation::core_error::WeftonError> {
        Ok(NetworkApplyResult::Refused {
            interface_revision: INTERFACE_REVISION.to_string(),
            schema_version: SCHEMA_VERSION,
            request_id: request.request_id.clone(),
            scope: copy_scope(&request.scope),
            reason_code: request.reason_code.clone(),
            tree: copy_tree(&request.tree),
            effective_policy_revision: request.policy_revision,
            operation_id: request.deadline.operation_id.clone(),
            error: refusal_error(
                &request.request_id,
                &request.scope,
                &request.reason_code,
                &request.deadline.phase,
                PlatformErrorClass::Unsupported,
                "network_apply_owned_by_w4",
            ),
        })
    }
    fn exec_bounded(
        &self,
        request: &BoundedExecRequest,
    ) -> Result<BoundedExecResult, wefton_foundation::core_error::WeftonError> {
        if request.deadline.remaining_ms == 0 {
            return Ok(exec_refused(request, PlatformErrorClass::Deadline));
        }
        Ok(exec_refused(request, PlatformErrorClass::InvalidInput))
    }

    fn run_usage_query(
        &self,
        request: &wefton_execution_ports::isolation_backend::UsageQueryLaunchRequest,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        run_windows_usage_query(None, request)
    }
}

pub struct OneShotEvent<'a> {
    pub action: &'a str,
    pub identity: &'a str,
    pub grants: Vec<String>,
}

pub type OneShotAudit =
    std::sync::Arc<dyn Fn(&OneShotEvent<'_>) -> Result<(), WeftonError> + Send + Sync>;

pub struct WindowsDataBackend {
    data_dir: std::path::PathBuf,
    audit: Option<OneShotAudit>,
}

impl WindowsDataBackend {
    pub fn new(data_dir: std::path::PathBuf) -> Self {
        Self {
            data_dir,
            audit: None,
        }
    }

    pub fn with_audit(mut self, audit: OneShotAudit) -> Self {
        self.audit = Some(audit);
        self
    }
}

impl IsolationBackend for WindowsDataBackend {
    fn run_check(
        &self,
        request: &wefton_execution_ports::isolation_backend::CheckExecutionRequest,
        clock: &dyn wefton_execution_ports::clock::ClockPort,
        cancel: &dyn Fn() -> Result<bool, WeftonError>,
        on_output: &mut wefton_execution_ports::isolation_backend::CheckOutputCallback<'_>,
    ) -> Result<wefton_execution_ports::isolation_backend::CheckExecutionResult, WeftonError> {
        WindowsMxcBackend.run_check(request, clock, cancel, on_output)
    }

    fn engine_command(
        &self,
        argv: &[String],
        timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        WindowsMxcBackend.engine_command(argv, timeout)
    }

    fn probe(&self, request: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> {
        WindowsMxcBackend.probe(request)
    }

    fn preflight_retained(
        &self,
        request: &BackendProbeRequest,
        isolated_network: bool,
    ) -> Result<(), WeftonError> {
        WindowsMxcBackend.preflight_retained(request, isolated_network)
    }

    fn spawn(&self, request: &BackendSpawnRequest) -> BackendLaunchResult {
        WindowsMxcBackend.spawn(request)
    }

    fn network_apply(
        &self,
        request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult, WeftonError> {
        WindowsMxcBackend.network_apply(request)
    }

    fn exec_bounded(&self, request: &BoundedExecRequest) -> Result<BoundedExecResult, WeftonError> {
        WindowsMxcBackend.exec_bounded(request)
    }

    fn run_usage_query(
        &self,
        request: &wefton_execution_ports::isolation_backend::UsageQueryLaunchRequest,
    ) -> Result<String, WeftonError> {
        run_windows_usage_query(Some((&self.data_dir, self.audit.as_ref())), request)
    }
}

pub(crate) fn win_usage_query_error(code: ErrorCode, reason: &str, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(reason.into()),
        )]),
    }
}

#[cfg(target_os = "windows")]
fn run_windows_usage_query(
    data: Option<(&std::path::Path, Option<&OneShotAudit>)>,
    request: &wefton_execution_ports::isolation_backend::UsageQueryLaunchRequest,
) -> Result<String, WeftonError> {
    let has_nul = |value: &str| value.as_bytes().contains(&0);
    if has_nul(&request.launch_context_ref)
        || has_nul(&request.effective_os_identity)
        || has_nul(&request.executable)
        || request.args.iter().any(|arg| has_nul(arg))
        || request.stdin.iter().any(|line| has_nul(line))
        || request.credential_reference.as_deref().is_some_and(has_nul)
    {
        return Err(win_usage_query_error(
            ErrorCode::InvalidInput,
            "usage_source_context_invalid",
            "Usage query launch input contains invalid bytes / 用量查詢啟動輸入包含無效位元組",
        ));
    }
    if !request
        .launch_context_ref
        .starts_with("wefton-usage-launch:")
        || !request
            .access_requirements
            .iter()
            .any(|req| req == "isolated-usage-query")
    {
        return Err(win_usage_query_error(
            ErrorCode::Unsupported,
            "usage_scoped_launcher_unavailable",
            "Scoped usage launcher is unavailable / 範圍限定的用量啟動器不可用",
        ));
    }
    let exe_path = std::path::Path::new(&request.executable);
    if !exe_path.is_absolute() || !exe_path.is_file() {
        return Err(win_usage_query_error(
            ErrorCode::Unsupported,
            "usage_scoped_launcher_unavailable",
            "Scoped usage launcher is unavailable / 範圍限定的用量啟動器不可用",
        ));
    }
    let Some((data, audit)) = data else {
        return Err(win_usage_query_error(
            ErrorCode::Unsupported,
            "usage_scoped_launcher_unavailable",
            "Scoped usage launcher is unavailable / 範圍限定的用量啟動器不可用",
        ));
    };
    // No lock here: run locks are Linux-only (OFD); like every other
    // off-Linux entry this one runs unprotected, exactly as main has it.
    crate::win_usage_query::run(data, request, audit)
}

#[cfg(not(target_os = "windows"))]
fn run_windows_usage_query(
    _data: Option<(&std::path::Path, Option<&OneShotAudit>)>,
    _request: &wefton_execution_ports::isolation_backend::UsageQueryLaunchRequest,
) -> Result<String, WeftonError> {
    Err(win_usage_query_error(
        ErrorCode::Unsupported,
        "usage_scoped_launcher_unavailable",
        "Scoped usage launcher is unavailable / 範圍限定的用量啟動器不可用",
    ))
}

pub fn launch_control_bound_ms() -> u64 {
    crate::win_mxc_plan::LAUNCH_CONTROL_BOUND_MS
}

#[derive(Debug)]
pub struct MuseOneShotStarted {
    pub tree: StartedTree,
    pub stdio_refs: [String; 3],
}

pub fn spawn_checked_muse_oneshot(
    checked: crate::win_mxc_plan::CheckedMuseOneShot,
) -> Result<MuseOneShotStarted, wefton_foundation::core_error::WeftonError> {
    drop(checked);
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "the Muse one-shot spawn waits for retained piped streams".into(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String("oneshot_streams_pending".to_string()),
        )]),
    })
}

#[cfg(all(test, windows))]
fn close_mxc_tree_verified(_tree_id: &str) -> Result<(), WeftonError> {
    let (code, reason, message) = if cfg!(windows) {
        (
            ErrorCode::NotFound,
            "unknown_tree",
            "no owned Windows Job can prove that this tree is dead",
        )
    } else {
        (
            ErrorCode::Unsupported,
            "windows_only",
            "Windows tree close needs Windows",
        )
    };
    Err(crate::win_mxc_plan::refusal(code, reason, message))
}

fn spawn_mxc(request: &BackendSpawnRequest) -> BackendLaunchResult {
    let error = match crate::win_mxc_plan::build_mxc_plan(request) {
        Err(error) => error,
        Ok(_) if cfg!(windows) => crate::win_mxc_plan::refusal(
            ErrorCode::Forbidden,
            "windows_launch_owner_unverified",
            "Windows launch needs its bound retained owner",
        ),
        Ok(_) => crate::win_mxc_plan::refusal(
            ErrorCode::Unsupported,
            "windows_only",
            "Windows launch needs Windows",
        ),
    };
    BackendLaunchResult::Refused(Box::new(platform_error_from(
        &request.request_id,
        &request.scope,
        &request.reason_code,
        &request.deadline.phase,
        &error,
    )))
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn spawn_error_result(
    request: &BackendSpawnRequest,
    tag: &str,
    retained: bool,
    error: &WeftonError,
) -> BackendLaunchResult {
    use wefton_contracts::platform_records::PendingPlatformOperation;
    let termination_unconfirmed = matches!(
        error.details.get("child_terminated"),
        Some(wefton_foundation::core_error::JsonValue::String(terminated))
            if terminated == "false"
    );
    if termination_unconfirmed {
        let owned = match (
            error.details.get("child_pid"),
            error.details.get("child_creation"),
        ) {
            (
                Some(wefton_foundation::core_error::JsonValue::String(pid)),
                Some(wefton_foundation::core_error::JsonValue::String(created)),
            ) if pid.parse::<u32>().is_ok_and(|value| value > 0) => {
                wefton_contracts::platform_records::OwnedIdentity::Tree(Box::new(
                    ProcessTreeIdentity {
                        interface_revision: request.interface_revision.clone(),
                        schema_version: request.schema_version,
                        request_id: request.request_id.clone(),
                        scope: copy_scope(&request.scope),
                        reason_code: request.reason_code.clone(),
                        tree_id: tag.to_string(),
                        work_identity_ref: request.work.attempt_id.clone(),
                        owner_epoch: request.work.owner_epoch,
                        boot_identity: "windows-mxc".to_string(),
                        root_pid: pid.parse::<u32>().unwrap_or_default(),
                        root_start_identity: created.clone(),
                        supervision_ref: "win-job".to_string(),
                        supervision_mechanism: SupervisionMechanism::Job,
                        assignment_status: AssignmentStatus::Unverified,
                        mechanism_evidence_ref: "jobobject-nested-assign+kill-on-close".to_string(),
                        lifecycle_claim_ref: request.lease.lease_id.clone(),
                        backend_invocation_id: request.request_id.clone(),
                        launch_version_ref: request.lease.version_identity_ref.clone(),
                        created_at: std::time::SystemTime::now(),
                        last_verified_at: std::time::SystemTime::now(),
                    },
                ))
            }
            _ => wefton_contracts::platform_records::OwnedIdentity::Operation(tag.to_string()),
        };
        return BackendLaunchResult::Pending(Box::new(PendingPlatformOperation {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            operation_id: request.deadline.operation_id.clone(),
            poll_route: "retained".into(),
            reconcile_route: "retained".into(),
            attempt_id: request.work.attempt_id.clone(),
            deadline: request.deadline.clone(),
            last_owned_identity: Some(owned),
        }));
    }
    let reason = match error.details.get("reason") {
        Some(wefton_foundation::core_error::JsonValue::String(reason)) if retained => reason,
        _ => "spawn_failed",
    };
    if retained {
        return BackendLaunchResult::Refused(Box::new(refusal_for(
            request,
            PlatformErrorClass::Unsupported,
            reason,
        )));
    }
    BackendLaunchResult::Refused(Box::new(refusal_error(
        &request.request_id,
        &request.scope,
        &request.reason_code,
        &request.deadline.phase,
        PlatformErrorClass::Unsupported,
        reason,
    )))
}

#[cfg(windows)]
pub(crate) fn live_tag(request_id: &str) -> String {
    retained_profile_tag(request_id, std::process::id())
}

#[cfg(windows)]
pub fn retained_profile_tag(request_id: &str, owner_pid: u32) -> String {
    let kept: String = request_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(16)
        .collect();
    let kept = if kept.is_empty() { "spawn" } else { &kept };
    let digest = wefton_foundation::sha256_hex(request_id.as_bytes());
    format!("wefton-mxc-{kept}-{owner_pid}-{}", &digest[..16])
}

fn exec_refused(request: &BoundedExecRequest, class: PlatformErrorClass) -> BoundedExecResult {
    BoundedExecResult::Refused {
        interface_revision: INTERFACE_REVISION.to_string(),
        schema_version: SCHEMA_VERSION,
        request_id: request.request_id.clone(),
        scope: copy_scope(&request.scope),
        reason_code: request.reason_code.clone(),
        operation_id: request.operation_id.clone(),
        tree: copy_tree(&request.tree),
        error: refusal_error(
            &request.request_id,
            &request.scope,
            &request.reason_code,
            &request.deadline.phase,
            class,
            "exec_needs_retained_tree",
        ),
    }
}

fn copy_scope(
    scope: &wefton_contracts::platform_records::PlatformScope,
) -> wefton_contracts::platform_records::PlatformScope {
    wefton_contracts::platform_records::PlatformScope {
        os: scope.os.clone(),
        user_identity: scope.user_identity.clone(),
        data_dir_identity: scope.data_dir_identity.clone(),
        project_id: scope.project_id.clone(),
    }
}

fn copy_tree(tree: &ProcessTreeIdentity) -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: tree.interface_revision.clone(),
        schema_version: tree.schema_version,
        request_id: tree.request_id.clone(),
        scope: copy_scope(&tree.scope),
        reason_code: tree.reason_code.clone(),
        tree_id: tree.tree_id.clone(),
        work_identity_ref: tree.work_identity_ref.clone(),
        owner_epoch: tree.owner_epoch,
        boot_identity: tree.boot_identity.clone(),
        root_pid: tree.root_pid,
        root_start_identity: tree.root_start_identity.clone(),
        supervision_ref: tree.supervision_ref.clone(),
        supervision_mechanism: match tree.supervision_mechanism {
            SupervisionMechanism::Job => SupervisionMechanism::Job,
            SupervisionMechanism::Watchdog => SupervisionMechanism::Watchdog,
            SupervisionMechanism::JobAndWatchdog => SupervisionMechanism::JobAndWatchdog,
            SupervisionMechanism::ProcessGroup => SupervisionMechanism::ProcessGroup,
            SupervisionMechanism::PlatformNative => SupervisionMechanism::PlatformNative,
        },
        assignment_status: match tree.assignment_status {
            AssignmentStatus::Verified => AssignmentStatus::Verified,
            AssignmentStatus::NotApplicable => AssignmentStatus::NotApplicable,
            AssignmentStatus::Unverified => AssignmentStatus::Unverified,
            AssignmentStatus::Failed => AssignmentStatus::Failed,
            AssignmentStatus::ProcessGroup => AssignmentStatus::ProcessGroup,
        },
        mechanism_evidence_ref: tree.mechanism_evidence_ref.clone(),
        lifecycle_claim_ref: tree.lifecycle_claim_ref.clone(),
        backend_invocation_id: tree.backend_invocation_id.clone(),
        launch_version_ref: tree.launch_version_ref.clone(),
        created_at: tree.created_at,
        last_verified_at: tree.last_verified_at,
    }
}

fn refusal_error(
    request_id: &str,
    scope: &wefton_contracts::platform_records::PlatformScope,
    reason_code: &str,
    phase: &str,
    class: PlatformErrorClass,
    reason: &str,
) -> PlatformError {
    let wire = wefton_contracts::platform_records::platform_error_class_wire(&class).to_string();
    PlatformError {
        interface_revision: INTERFACE_REVISION.to_string(),
        schema_version: SCHEMA_VERSION,
        request_id: request_id.to_string(),
        scope: copy_scope(scope),
        class,
        reason_code: reason_code.to_string(),
        retryable: false,
        phase: phase.to_string(),
        deadline_exceeded: false,
        owned_identity: None,
        message_key: wire.clone(),
        message_args: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(reason.to_string()),
        )]),
        remedy_key: wire,
    }
}

fn platform_error_from(
    request_id: &str,
    scope: &wefton_contracts::platform_records::PlatformScope,
    reason_code: &str,
    phase: &str,
    error: &WeftonError,
) -> PlatformError {
    let reason = error
        .details
        .get("reason")
        .and_then(|value| match value {
            wefton_foundation::core_error::JsonValue::String(text) => Some(text.as_str()),
            _ => None,
        })
        .unwrap_or("invalid_input");
    let class = match (reason, &error.code) {
        ("deadline" | "launch_deadline", _) => PlatformErrorClass::Deadline,
        (_, ErrorCode::Forbidden) => PlatformErrorClass::PolicyDenied,
        (_, ErrorCode::Unsupported) => PlatformErrorClass::Unsupported,
        _ => PlatformErrorClass::InvalidInput,
    };
    refusal_error(request_id, scope, reason_code, phase, class, reason)
}

#[cfg(test)]
#[path = "win_launch_tests.rs"]
pub(crate) mod tests;
