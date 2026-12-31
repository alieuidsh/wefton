//! ACCEPTANCE:

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use wefton_contracts::{
    activity_event, platform_records as records, platform_tree_records as tree,
};
use wefton_execution_ports::{clock::ClockPort, isolation_backend as backend, process};
use wefton_feature_ports::lifecycle::LifecycleService;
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

fn scope() -> records::PlatformScope {
    records::PlatformScope {
        os: "linux".to_string(),
        user_identity: "test-user".to_string(),
        data_dir_identity: "test-root".to_string(),
        project_id: Some("test-project".to_string()),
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

struct Fixture {
    supervisor: wefton_lifecycle::supervisor::Supervisor,
    state: Arc<RefusingState>,
    clock: Arc<QuietClock>,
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
        state.clone(),
        exec.clone(),
        exec.clone(),
        handles.clone(),
        handles.clone(),
        handles.clone(),
        ledger,
    );
    Fixture {
        supervisor,
        state,
        clock,
        exec,
    }
}

#[test]
fn lifecycle_register_tree_refuses_unverified_identity_fail_closed() {
    let fixture = fixture();
    let tree = tree_identity();
    let error = <wefton_lifecycle::supervisor::Supervisor as LifecycleService>::register_tree(
        &fixture.supervisor,
        &tree,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("lifecycle_tree_identity_invalid".into()))
    );
    assert_eq!(fixture.state.0.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.clock.0.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.exec.0.load(Ordering::SeqCst), 0);
}

#[test]
fn lifecycle_register_tree_requires_held_claim_fail_closed() {
    let fixture = fixture();
    let mut tree = tree_identity();
    tree.assignment_status = tree::AssignmentStatus::NotApplicable;
    let error = <wefton_lifecycle::supervisor::Supervisor as LifecycleService>::register_tree(
        &fixture.supervisor,
        &tree,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("lifecycle_claim_not_held".into()))
    );
    assert_eq!(fixture.state.0.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.clock.0.load(Ordering::SeqCst), 0);
    assert_eq!(fixture.exec.0.load(Ordering::SeqCst), 0);
}
