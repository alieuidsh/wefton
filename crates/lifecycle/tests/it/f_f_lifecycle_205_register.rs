//! ACCEPTANCE:

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use wefton_contracts::{
    activity_event, platform_records as records, platform_recovery_records as recovery,
    platform_tree_records as tree,
};
use wefton_execution_ports::{
    clock::ClockPort, http, isolation_backend as backend, os_events, platform, process,
    runner_host, transport,
};
use wefton_feature_ports::lifecycle_events::LifecycleEvents;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::{credentials, filesystem, store::StatePorts};

type R<T> = Result<T, WeftonError>;

#[derive(Default)]
struct RefusingState(AtomicUsize);

impl StatePorts for RefusingState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected state access")
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected state access")
    }
    fn filesystem(&self) -> &dyn filesystem::FilesystemPort {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected state access")
    }
    fn credentials(&self) -> &dyn credentials::CredentialPort {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected state access")
    }
    fn project_store(&self, _: &str) -> R<&dyn wefton_state_ports::store::StorePort> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected state access")
    }
}

#[derive(Default)]
struct QuietClock(AtomicUsize);

impl ClockPort for QuietClock {
    fn now(&self) -> std::time::SystemTime {
        self.0.fetch_add(1, Ordering::SeqCst);
        std::time::SystemTime::UNIX_EPOCH
    }
    fn sleep(&self, _: u64) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> R<wefton_contracts::platform_policy_records::ClockReconcileResult> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected clock use")
    }
}

#[derive(Default)]
struct RefusingExec(AtomicUsize);

impl process::ProcessPort for RefusingExec {
    fn wait_exit(
        &self,
        _: &tree::ProcessTreeIdentity,
        _: &records::PlatformDeadline,
    ) -> R<Option<process::ChildExit>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn spawn_detached(&self, _: &process::ProcessSpawnRequest) -> R<tree::ProcessTreeIdentity> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn spawn(&self, _: &process::ProcessSpawnRequest) -> R<process::ChildHandle> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn check_fresh_identity(&self, _: &tree::TreeLivenessRequest) -> R<tree::TreeLivenessResult> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn sample_activity(
        &self,
        _: &tree::ProcessTreeIdentity,
    ) -> R<activity_event::ProcessActivitySample> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn close_tree(&self, _: &tree::TreeCloseRequest) -> R<tree::TreeCloseResult> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
}

impl process::LocalProbePort for RefusingExec {
    fn probe_local_executable(
        &self,
        _: &process::LocalProbeRequest,
    ) -> R<process::LocalProbeResult> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn is_pid_alive(&self, _: u32) -> R<bool> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
}

impl backend::IsolationBackend for RefusingExec {
    fn engine_command(&self, _: &[String], _: std::time::Duration) -> R<(i32, Vec<u8>, Vec<u8>)> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn probe(&self, _: &records::BackendProbeRequest) -> R<records::BackendProbeResult> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn spawn(&self, _: &records::BackendSpawnRequest) -> records::BackendLaunchResult {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn network_apply(&self, _: &records::NetworkApplyRequest) -> R<backend::NetworkApplyResult> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn exec_bounded(&self, _: &records::BoundedExecRequest) -> R<backend::BoundedExecResult> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn run_check(
        &self,
        _: &backend::CheckExecutionRequest,
        _: &dyn ClockPort,
        _: &dyn Fn() -> R<bool>,
        _: &mut backend::CheckOutputCallback<'_>,
    ) -> R<backend::CheckExecutionResult> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn engine_command_tail(
        &self,
        _: &[String],
        _: std::time::Duration,
        _: usize,
    ) -> R<(i32, Vec<u8>, bool)> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
}

impl platform::RegistrationPort for RefusingExec {
    fn plan(&self, _: &platform::RegistrationPlanRequest) -> R<recovery::RegistrationResult> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn apply(
        &self,
        _: &platform::RegistrationApplyRequest,
        _: &tree::LifecycleClaim,
    ) -> R<recovery::RegistrationResult> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn disable(
        &self,
        _: &platform::RegistrationDisableRequest,
        _: &tree::LifecycleClaim,
    ) -> R<recovery::RegistrationResult> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn remove(
        &self,
        _: &platform::RegistrationRemoveRequest,
        _: &tree::LifecycleClaim,
    ) -> R<recovery::RegistrationResult> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
}

impl http::HttpPort for RefusingExec {
    fn transfer_from_hosts(
        &self,
        _: &http::HttpTransferRequest,
        _: &[String],
        _: Option<&dyn wefton_contracts::turn_contract::CancellationState>,
    ) -> R<http::HttpTransferResult> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn transfer(&self, _: &http::HttpTransferRequest) -> R<http::HttpTransferResult> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
}

impl filesystem::FilesystemPort for RefusingExec {
    fn disk_space(&self, _: &std::path::Path) -> R<(u64, u64)> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn allocate_disposable_copy(
        &self,
        _: &filesystem::AcquisitionRequest,
        _: &std::path::Path,
        _: &std::path::Path,
    ) -> R<filesystem::DisposableCopy> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn entry_stat(&self, _: &std::path::Path) -> R<filesystem::EntryStat> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn real_path(&self, _: &std::path::Path) -> R<std::path::PathBuf> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn readable_dir(&self, _: &std::path::Path) -> R<bool> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn checked_path(&self, _: &std::path::Path, _: bool) -> R<Box<dyn filesystem::PinnedEntry>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn acquire(
        &self,
        _: &filesystem::AcquisitionRequest,
    ) -> R<Box<dyn filesystem::FilesystemBoundary>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
}

impl filesystem::LocalFolderGuard for RefusingExec {
    fn assert_local_folder(&self, _: &std::path::Path) -> R<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
}

impl credentials::AgentTokenIssuer for RefusingExec {
    fn issue_agent_token(&self, _: &str, _: &str, _: u64) -> R<String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
}

impl credentials::AgentTokenVerifier for RefusingExec {
    fn verify_agent_token(&self, _: &str) -> R<credentials::AgentTokenClaims> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
}

impl os_events::OsEventSource for RefusingExec {
    fn observe_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> R<wefton_contracts::platform_policy_records::OperationClock> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn run(
        &self,
        _: &records::PlatformScope,
        _: &records::PlatformDeadline,
        _: &mut dyn FnMut(recovery::LifecycleEvent),
    ) -> R<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
}

impl process::StatusExclusionPort for RefusingExec {
    fn exclude_from_status(
        &self,
        _: &std::path::Path,
        _: &str,
        _: &wefton_foundation::git_repo::GitRepo,
    ) -> process::StatusExcludeOutcome {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
}

impl runner_host::RunnerHostPort for RefusingExec {
    fn daemon_spawn_request(&self, _: &str) -> R<process::ProcessSpawnRequest> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn self_pid(&self) -> R<u32> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn process_start_identity(
        &self,
        _: u32,
        _: std::time::Duration,
    ) -> R<Option<std::time::SystemTime>> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
    fn terminate_tree(
        &self,
        _: u32,
        _: Option<std::time::SystemTime>,
        _: runner_host::RunnerTerminationPolicy,
        _: std::time::Duration,
    ) -> R<runner_host::RunnerTerminationOutcome> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
}

impl transport::RuntimeProbeInputPort for RefusingExec {
    fn context(&self, _: &str) -> R<wefton_contracts::usage_records::RuntimeProbeContextInput> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected execution port call")
    }
}

fn scope() -> records::PlatformScope {
    records::PlatformScope {
        os: "linux".to_string(),
        user_identity: "test-user".to_string(),
        data_dir_identity: "test-root".to_string(),
        project_id: Some("test-project".to_string()),
    }
}

fn deadline() -> records::PlatformDeadline {
    records::PlatformDeadline {
        operation_id: "test-op".to_string(),
        phase: "test".to_string(),
        remaining_ms: 1000,
        absolute_not_after_utc: None,
        clock_evidence: records::ClockEvidence::Verified,
    }
}

fn reconcile() -> recovery::RecoveryReconcileRequest {
    recovery::RecoveryReconcileRequest {
        interface_revision: "test-v1".to_string(),
        schema_version: 1,
        request_id: "test-request".to_string(),
        scope: scope(),
        reason_code: "test-resume".to_string(),
        recovery_id: "test-recovery".to_string(),
        event_id: "test-event".to_string(),
        owner_epoch: 1,
        work_ids: vec!["test-work".to_string()],
        checkpoint_revision: 1,
        stop_intent_revision: 1,
        deadline: deadline(),
        cancel_ref: "test-cancel".to_string(),
    }
}

struct Fixture {
    supervisor: wefton_lifecycle::supervisor::Supervisor,
    exec: Arc<RefusingExec>,
}

fn fixture() -> Fixture {
    let state = Arc::new(RefusingState::default());
    let clock = Arc::new(QuietClock::default());
    let exec = Arc::new(RefusingExec::default());
    let graph = wefton_feature_ports::compose::service_graph(64).unwrap();
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let ledger = Arc::new(wefton_lifecycle::relaunch_ledger::relaunch_ledger(
        state.clone(),
        clock.clone(),
    ));
    let supervisor = wefton_lifecycle::supervisor::supervisor(
        state,
        exec.clone(),
        exec.clone(),
        handles.clone(),
        handles.clone(),
        handles.clone(),
        ledger,
    );
    Fixture { supervisor, exec }
}

fn lifecycle_event(
    kind: recovery::LifecycleEventKind,
    event_id: &str,
    event_sequence: u64,
) -> recovery::LifecycleEvent {
    recovery::LifecycleEvent {
        interface_revision: "test-v1".into(),
        schema_version: 1,
        request_id: "test-request".into(),
        scope: scope(),
        reason_code: "test-event".into(),
        event_id: event_id.into(),
        event_sequence,
        boot_identity: "test-boot".into(),
        login_session_identity: "test-login".into(),
        event: kind,
        observed_at: std::time::UNIX_EPOCH,
        notice_deadline: None,
        clock_evidence: records::ClockEvidence::Verified,
        stop_intent_revision: 0,
        relaunch_attempt_ledger_ref: None,
    }
}

fn attempt_record(status: recovery::RelaunchAdmissionStatus) -> recovery::RelaunchAttemptRecord {
    recovery::RelaunchAttemptRecord {
        interface_revision: "test-v1".into(),
        schema_version: 1,
        request_id: "test-request".into(),
        scope: scope(),
        reason_code: "test-relaunch".into(),
        attempt_id: "test-attempt".into(),
        started_at_utc: std::time::UNIX_EPOCH,
        boot_identity: "test-boot".into(),
        owner_epoch: 1,
        admission_status: status,
        ledger_revision: 1,
    }
}

fn tree_identity() -> tree::ProcessTreeIdentity {
    tree::ProcessTreeIdentity {
        interface_revision: "test-v1".into(),
        schema_version: 1,
        request_id: "test-request".into(),
        scope: scope(),
        reason_code: "test-tree".into(),
        tree_id: "test-tree".into(),
        work_identity_ref: "test-work".into(),
        owner_epoch: 1,
        boot_identity: "test-boot".into(),
        root_pid: 1,
        root_start_identity: "test-start".into(),
        supervision_ref: "test-supervision".into(),
        supervision_mechanism: tree::SupervisionMechanism::ProcessGroup,
        assignment_status: tree::AssignmentStatus::Unverified,
        mechanism_evidence_ref: "test-evidence".into(),
        lifecycle_claim_ref: "test-claim".into(),
        backend_invocation_id: "test-invocation".into(),
        launch_version_ref: "test-launch".into(),
        created_at: std::time::UNIX_EPOCH,
        last_verified_at: std::time::UNIX_EPOCH,
    }
}

#[test]
fn lifecycle_dispatch_event_refuses_missing_project_scope() {
    use recovery::LifecycleEventKind as Kind;
    let fixture = fixture();
    for (index, kind) in [
        Kind::SuspendNotice,
        Kind::Resume,
        Kind::ShutdownNotice,
        Kind::SignOut,
        Kind::EligibleStart,
        Kind::AppFailure,
        Kind::IntentionalStop,
    ]
    .into_iter()
    .enumerate()
    {
        let mut event = lifecycle_event(kind, "test-event", index as u64);
        event.scope.project_id = None;
        let error = <wefton_lifecycle::supervisor::Supervisor as LifecycleEvents>::dispatch_event(
            &fixture.supervisor,
            &event,
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("lifecycle_scope_invalid".into()))
        );
    }
}

#[test]
fn lifecycle_admit_relaunch_requires_held_claim() {
    let fixture = fixture();
    let record = attempt_record(recovery::RelaunchAdmissionStatus::Unconfirmed);
    let error = <wefton_lifecycle::supervisor::Supervisor as LifecycleEvents>::admit_relaunch(
        &fixture.supervisor,
        &record,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("lifecycle_claim_not_held".into()))
    );
}

#[test]
fn lifecycle_supervisor_refuses_unverified_owner_tree() {
    let fixture = fixture();
    let owner = tree_identity();
    let error = wefton_lifecycle::supervisor::run_supervisor(
        &fixture.supervisor,
        std::path::Path::new("test-data-dir"),
        fixture.exec.as_ref(),
        &owner,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("lifecycle_tree_identity_invalid".into()))
    );
}

#[test]
fn lifecycle_coordinator_refuses_missing_project_scope() {
    use wefton_lifecycle::supervisor::CoordinatorReason as Reason;
    let fixture = fixture();
    let mut missing = scope();
    missing.project_id = None;
    for reason in [Reason::ExplicitStart, Reason::WorkArrival] {
        let error = wefton_lifecycle::supervisor::request_coordinator(
            &fixture.supervisor,
            &missing,
            reason,
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("lifecycle_scope_invalid".into()))
        );
    }
}

#[test]
fn lifecycle_recover_refuses_missing_project_scope() {
    let fixture = fixture();
    let mut request = reconcile();
    request.scope.project_id = None;
    let error = wefton_lifecycle::supervisor::recover(&fixture.supervisor, &request).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("lifecycle_scope_invalid".into()))
    );
}

#[test]
fn lifecycle_quiesce_refuses_missing_project() {
    use recovery::LifecycleEventKind as Kind;
    let fixture = fixture();
    for kind in [Kind::SuspendNotice, Kind::ShutdownNotice, Kind::SignOut] {
        let mut event = lifecycle_event(kind, "test-event", 1);
        event.scope.project_id = None;
        let error = wefton_lifecycle::supervisor::quiesce(&fixture.supervisor, &event).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("lifecycle_scope_invalid".into()))
        );
    }
}

#[test]
fn lifecycle_stop_intent_refuses_missing_project() {
    use wefton_lifecycle::supervisor::StopIntentReason as Reason;
    let fixture = fixture();
    let mut missing = scope();
    missing.project_id = None;
    for reason in [
        Reason::AppExit,
        Reason::SessionStop,
        Reason::TaskCancel,
        Reason::UserPause,
    ] {
        let error = wefton_lifecycle::supervisor::persist_stop_intent(
            &fixture.supervisor,
            &missing,
            reason,
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("lifecycle_scope_invalid".into()))
        );
    }
}

#[test]
fn lifecycle_resume_intent_refuses_missing_project() {
    let fixture = fixture();
    let mut missing = scope();
    missing.project_id = None;
    let error =
        wefton_lifecycle::supervisor::resume_intent(&fixture.supervisor, &missing).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("lifecycle_scope_invalid".into()))
    );
}

#[test]
fn register_tree_refuses_unverified_without_claim() {
    use wefton_feature_ports::lifecycle::LifecycleService;
    let fixture = fixture();
    let error = fixture
        .supervisor
        .register_tree(&tree_identity())
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("lifecycle_tree_identity_invalid".into()))
    );
}
