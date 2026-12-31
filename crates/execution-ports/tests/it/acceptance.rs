use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use wefton_contracts::platform_policy_records::{
    ClockReconcileResult, ClockReconcileStatus, NetworkMode, OperationClock,
};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_recovery_records::{RegistrationKind, RelaunchAccounting};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism,
};
use wefton_contracts::proto_vocab::ContextPolicy;
use wefton_contracts::steer::{SteerOutcome, SteerRequest};
use wefton_contracts::turn_contract::{
    CancellationRequest, CleanupStatus, CloseRequest, CloseResult, TurnDeadline, TurnEvent,
    TurnEventKind, TurnRequest, TurnResult, TurnStatus, TurnTimeouts,
};
use wefton_execution_ports::clock::{ClockPort, clock_reconcile_bound_ms};
use wefton_execution_ports::http::HttpTransferResult;
use wefton_execution_ports::isolation_backend::{
    BoundedExecResult, NetworkApplyResult, ProxyPosture,
};
use wefton_execution_ports::platform::{
    RegistrationApplyRequest, RegistrationDisableRequest, RegistrationPlanRequest,
    RegistrationRemoveRequest,
};
use wefton_execution_ports::transport::{RuntimeOpenRequest, TransportPort};
use wefton_foundation::core_error::{ErrorCode, WeftonError};

const SUPPLIED_SHA256: &str = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08";

fn scope() -> PlatformScope {
    PlatformScope {
        os: "windows".to_string(),
        user_identity: "user-1".to_string(),
        data_dir_identity: "data-dir-1".to_string(),
        project_id: None,
    }
}

fn platform_deadline() -> PlatformDeadline {
    PlatformDeadline {
        operation_id: "op-deadline-1".to_string(),
        phase: "setup".to_string(),
        remaining_ms: 2000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Verified,
    }
}

fn tree_identity() -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-tree-1".to_string(),
        scope: scope(),
        reason_code: "tree_identity".to_string(),
        tree_id: "tree-1".to_string(),
        work_identity_ref: "work-1".to_string(),
        owner_epoch: 1,
        boot_identity: "boot-1".to_string(),
        root_pid: 4242,
        root_start_identity: "start-1".to_string(),
        supervision_ref: "supervision-1".to_string(),
        supervision_mechanism: SupervisionMechanism::Job,
        assignment_status: AssignmentStatus::Verified,
        mechanism_evidence_ref: "evidence-1".to_string(),
        lifecycle_claim_ref: "claim-1".to_string(),
        backend_invocation_id: "invocation-1".to_string(),
        launch_version_ref: "launch-1".to_string(),
        created_at: SystemTime::UNIX_EPOCH,
        last_verified_at: SystemTime::UNIX_EPOCH,
    }
}

fn unused_error(method: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("fake transport: {method} is not used by this test"),
        details: BTreeMap::new(),
    }
}

struct ClockOnlyFake {
    remaining_ms: u64,
}

impl ClockPort for ClockOnlyFake {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH
    }

    fn sleep(&self, _ms: u64) {}

    fn reconcile_clock(&self, clock: &OperationClock) -> Result<ClockReconcileResult, WeftonError> {
        Ok(ClockReconcileResult {
            interface_revision: clock.interface_revision.clone(),
            schema_version: clock.schema_version,
            request_id: clock.request_id.clone(),
            scope: scope(),
            reason_code: clock.reason_code.clone(),
            status: ClockReconcileStatus::WithinDeadline,
            remaining_ms: self.remaining_ms,
            elapsed_awake_ms: clock.elapsed_awake_ms,
            elapsed_suspend_ms: clock.elapsed_suspend_ms,
            clock_evidence: ClockEvidence::Verified,
            evidence_ref: None,
        })
    }
}

struct FakeTransport;

impl TransportPort for FakeTransport {
    fn open_runtime(&self, _request: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        Err(unused_error("open_runtime"))
    }

    fn send_turn(
        &self,
        request: &TurnRequest,
        on_event: &mut dyn FnMut(TurnEvent),
    ) -> Result<TurnResult, WeftonError> {
        for turn_id in ["e1", "e2", "e3"] {
            on_event(TurnEvent {
                turn_id: turn_id.to_string(),
                runtime_session_id: request.runtime_session_id.clone(),
                request_message_ids: Vec::new(),
                observed_at: SystemTime::UNIX_EPOCH,
                event: TurnEventKind::Started,
            });
        }
        Ok(TurnResult {
            failure_class: None,
            failure_detail: None,
            failure_retry_after_ms: None,
            quota_windows: Vec::new(),
            refusals: Vec::new(),
            ok: true,
            status: TurnStatus::Completed,
            reply: Some("reply".to_string()),
            reason: None,
            turn_id: request.turn_id.clone(),
            runtime_session_id: request.runtime_session_id.clone(),
            request_message_ids: Vec::new(),
            addressed_message_ids: Vec::new(),
            duration_ms: 0,
            exit_code: Some(0),
            os_error_code: None,
            cleanup: CleanupStatus::VerifiedStopped,
            usage: None,
        })
    }

    fn steer(&self, _request: &SteerRequest) -> Result<SteerOutcome, WeftonError> {
        Err(unused_error("steer"))
    }

    fn interrupt(&self, _request: &CancellationRequest) -> Result<TurnResult, WeftonError> {
        Err(unused_error("interrupt"))
    }

    fn resume_runtime(
        &self,
        _runtime_session_id: &str,
        _request: &RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        Err(unused_error("resume_runtime"))
    }

    fn drain(&self, request: &CloseRequest) -> CloseResult {
        CloseResult {
            runtime_session_id: request.runtime_session_id.clone(),
            cleanup: CleanupStatus::CleanupUnconfirmed,
            reason: Some("fake transport: drain is not used by this test".to_string()),
        }
    }
}

fn turn_request() -> TurnRequest {
    TurnRequest {
        effort: None,
        project_id: "project".into(),
        agent_id: "agent".into(),
        message_id: "msg-1".to_string(),
        turn_id: "req-turn-1".to_string(),
        runtime_session_id: "session-1".to_string(),
        context_policy: ContextPolicy::Fresh,
        text: "hello".to_string(),
        prompt_member_ids: Vec::new(),
        timeouts: TurnTimeouts {
            idle_ms: 1000,
            tool_ms: 1000,
            total_ms: 5000,
            first_event_ms: 1000,
        },
        deadline: TurnDeadline {
            expires_at: Instant::now(),
            cleanup_budget: Duration::from_secs(1),
        },
        cancellation_ref: "cancel-1".to_string(),
    }
}

#[test]
fn i09_clock_reconcile_bound_is_2000_ms() {
    assert_eq!(clock_reconcile_bound_ms(), 2000);
}

#[test]
fn e1_22_clock_port_reconcile_clock_only_shape() {
    let port: Arc<dyn ClockPort> = Arc::new(ClockOnlyFake { remaining_ms: 5000 });
    let clock = OperationClock {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-clock-1".to_string(),
        scope: scope(),
        reason_code: "clock_reconcile".to_string(),
        operation_id: "op-clock-1".to_string(),
        boot_identity: "boot-1".to_string(),
        owner_epoch: 1,
        started_utc: SystemTime::UNIX_EPOCH,
        remaining_ms: 6000,
        elapsed_awake_ms: 800,
        elapsed_suspend_ms: 200,
        absolute_not_after_utc: None,
        phase: "run".to_string(),
        cancel_revision: 0,
        clock_evidence: ClockEvidence::Verified,
    };
    let result = match port.reconcile_clock(&clock) {
        Ok(result) => result,
        Err(error) => panic!("reconcile_clock failed: {}", error.message),
    };
    assert_eq!(result.remaining_ms, 5000);
    assert!(matches!(
        result.status,
        ClockReconcileStatus::WithinDeadline
    ));
}

#[test]
fn e1_1_http_transfer_result_fields_shape() {
    let result = HttpTransferResult {
        source_ref: "source-1".to_string(),
        staged_path: PathBuf::from("stage/source-1.bin"),
        bytes_written: 12,
        sha256: SUPPLIED_SHA256.to_string(),
    };
    assert_eq!(result.bytes_written, 12);
    assert_eq!(result.sha256, SUPPLIED_SHA256);
}

#[test]
fn i02_na_t1_applied_fields_shape() {
    let result = NetworkApplyResult::Applied {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-na-1".to_string(),
        scope: scope(),
        reason_code: "network_apply".to_string(),
        tree: tree_identity(),
        effective_policy_revision: 7,
        operation_id: "op-na-1".to_string(),
        applied_network_mode: NetworkMode::Allowlist,
        applied_at: SystemTime::UNIX_EPOCH,
        proxy_posture: ProxyPosture::LoopbackProxy,
        native_cidr_policy_ref: None,
    };
    match result {
        NetworkApplyResult::Applied {
            applied_network_mode,
            proxy_posture,
            effective_policy_revision,
            ..
        } => {
            assert!(matches!(applied_network_mode, NetworkMode::Allowlist));
            assert!(matches!(proxy_posture, ProxyPosture::LoopbackProxy));
            assert_eq!(effective_policy_revision, 7);
        }
        NetworkApplyResult::Refused { .. } => panic!("expected Applied, got Refused"),
        NetworkApplyResult::Pending { .. } => panic!("expected Applied, got Pending"),
        NetworkApplyResult::Unconfirmed { .. } => panic!("expected Applied, got Unconfirmed"),
    }
}

#[test]
fn i02_ex_t1_completed_fields_shape() {
    let result = BoundedExecResult::Completed {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-ex-1".to_string(),
        scope: scope(),
        reason_code: "exec_bounded".to_string(),
        operation_id: "op-ex-1".to_string(),
        tree: tree_identity(),
        exit_code: 143,
        signal: Some("SIGTERM".to_string()),
        stdio_refs: vec!["stdio:op-ex-1:out".to_string()],
        started_at: SystemTime::UNIX_EPOCH,
        ended_at: SystemTime::UNIX_EPOCH + Duration::from_millis(2000),
        elapsed_ms: 2000,
        deadline_hit: true,
    };
    match result {
        BoundedExecResult::Completed {
            deadline_hit,
            elapsed_ms,
            ..
        } => {
            assert!(deadline_hit);
            assert_eq!(elapsed_ms, 2000);
        }
        BoundedExecResult::Refused { .. } => panic!("expected Completed, got Refused"),
        BoundedExecResult::Unconfirmed { .. } => panic!("expected Completed, got Unconfirmed"),
    }
}

#[test]
fn fx_b1a_09_plan_request_fields_shape() {
    let request = RegistrationPlanRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-plan-1".to_string(),
        scope: scope(),
        reason_code: "registration_plan".to_string(),
        operation_id: "op-plan-1".to_string(),
        requester_identity: "requester-1".to_string(),
        deadline: platform_deadline(),
        registration_id: "reg-1".to_string(),
        install_record_id: "install-1".to_string(),
        kind: RegistrationKind::LogonTask,
        os_object_identity: "os-object-1".to_string(),
        owner_user_or_service_account: "owner-1".to_string(),
        executable_identity: "exe-1".to_string(),
        argv_template_ref: "argv-ref-1".to_string(),
        working_directory_identity: "cwd-1".to_string(),
        active_install_pointer_ref: "pointer-1".to_string(),
        restart_policy_ref: "restart-ref-1".to_string(),
        relaunch_attempt_ledger_ref: "ledger-ref-1".to_string(),
        relaunch_accounting: RelaunchAccounting::Native,
        desired_enabled: true,
        confirmed_choice_revision: 1,
        privilege_requirement: "user".to_string(),
        setup_resume: false,
    };
    assert!(!request.setup_resume);
}

#[test]
fn fx_b1a_10_apply_request_fields_shape() {
    let request = RegistrationApplyRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-apply-1".to_string(),
        scope: scope(),
        reason_code: "registration_apply".to_string(),
        operation_id: "op-apply-1".to_string(),
        requester_identity: "requester-1".to_string(),
        deadline: platform_deadline(),
        registration_id: "reg-1".to_string(),
        install_record_id: "install-1".to_string(),
        expected_record_revision: 0,
        kind: RegistrationKind::LogonTask,
        os_object_identity: "os-object-1".to_string(),
        owner_user_or_service_account: "owner-1".to_string(),
        created_by_wefton: true,
        executable_identity: "exe-1".to_string(),
        argv_template_ref: "argv-ref-1".to_string(),
        working_directory_identity: "cwd-1".to_string(),
        active_install_pointer_ref: "pointer-1".to_string(),
        restart_policy_ref: "restart-ref-1".to_string(),
        relaunch_attempt_ledger_ref: "ledger-ref-1".to_string(),
        relaunch_accounting: RelaunchAccounting::Native,
        desired_enabled: true,
        confirmed_choice_revision: 1,
        content_identity: "content-1".to_string(),
        setup_resume: false,
        privilege_requirement: "user".to_string(),
    };
    assert_eq!(request.expected_record_revision, 0);
    assert!(request.created_by_wefton);
}

#[test]
fn fx_b1a_11_disable_request_fields_shape() {
    let request = RegistrationDisableRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-disable-1".to_string(),
        scope: scope(),
        reason_code: "registration_disable".to_string(),
        operation_id: "op-disable-1".to_string(),
        requester_identity: "requester-1".to_string(),
        deadline: platform_deadline(),
        registration_id: "reg-1".to_string(),
        install_record_id: "install-1".to_string(),
        expected_record_revision: 1,
        kind: RegistrationKind::LogonTask,
        os_object_identity: "os-object-1".to_string(),
        owner_user_or_service_account: "owner-1".to_string(),
        executable_identity: "exe-1".to_string(),
        active_install_pointer_ref: "pointer-1".to_string(),
        desired_enabled: false,
        confirmed_choice_revision: 2,
        content_identity: "content-1".to_string(),
        setup_resume: false,
        privilege_requirement: "user".to_string(),
    };
    assert!(!request.desired_enabled);
}

#[test]
fn fx_b1a_12_remove_request_fields_shape() {
    let request = RegistrationRemoveRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-remove-1".to_string(),
        scope: scope(),
        reason_code: "registration_remove".to_string(),
        operation_id: "op-remove-1".to_string(),
        requester_identity: "requester-1".to_string(),
        deadline: platform_deadline(),
        registration_id: "reg-1".to_string(),
        install_record_id: "install-1".to_string(),
        expected_record_revision: 1,
        kind: RegistrationKind::LogonTask,
        os_object_identity: "os-object-1".to_string(),
        owner_user_or_service_account: "owner-1".to_string(),
        executable_identity: "exe-1".to_string(),
        active_install_pointer_ref: "pointer-1".to_string(),
        desired_enabled: false,
        confirmed_choice_revision: 2,
        content_identity: "content-1".to_string(),
        setup_resume: false,
        privilege_requirement: "user".to_string(),
        relaunch_attempt_ledger_ref: "ledger-ref-1".to_string(),
    };
    assert_eq!(request.relaunch_attempt_ledger_ref, "ledger-ref-1");
}

#[test]
fn a2_send_turn_sink_is_fnmut_shape() {
    let request = turn_request();
    let mut collected: Vec<String> = Vec::new();
    let mut sink = |event: TurnEvent| collected.push(event.turn_id);
    let outcome = FakeTransport.send_turn(&request, &mut sink);
    let result = match outcome {
        Ok(result) => result,
        Err(error) => panic!("send_turn failed: {}", error.message),
    };
    assert_eq!(collected, ["e1", "e2", "e3"]);
    assert!(result.ok);
    assert!(matches!(result.status, TurnStatus::Completed));
    assert_eq!(result.reply.as_deref(), Some("reply"));
}

#[test]
fn send_turn_valid_request_returns_ok_result() {
    let request = turn_request();
    let outcome = FakeTransport.send_turn(&request, &mut |_event: TurnEvent| {});
    match outcome {
        Ok(result) => {
            assert!(result.ok);
            assert_eq!(result.turn_id, "req-turn-1");
        }
        Err(error) => panic!("send_turn failed: {}", error.message),
    }
}
