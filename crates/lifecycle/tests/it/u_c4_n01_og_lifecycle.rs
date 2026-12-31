#[path = "u_c4_n01_og_lifecycle_support/mod.rs"]
pub mod lifecycle_fixtures;
use lifecycle_fixtures::{RecordingClock, RecordingExecution, graph_fixtures, unsupported};

use wefton_lifecycle::relaunch_ledger::{RelaunchPolicy, default_relaunch_policy};

#[test]
fn og_default_policy_is_pure_support() {
    assert_eq!(
        default_relaunch_policy(),
        RelaunchPolicy {
            count: 3,
            window_ms: 600_000,
            spacing_ms: 10_000,
        }
    );
}

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::store::StatePorts;

#[derive(Default)]
struct RecordingState(AtomicUsize);
impl StatePorts for RecordingState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected state access")
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected state access")
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected state access")
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected state access")
    }
    fn project_store(
        &self,
        _: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected state access")
    }
}

#[test]
fn og_ledger_retains_ports_without_calls() {
    let state = Arc::new(RecordingState::default());
    let clock = Arc::new(RecordingClock::default());
    let s = Arc::strong_count(&state);
    let c = Arc::strong_count(&clock);
    let ledger = wefton_lifecycle::relaunch_ledger::relaunch_ledger(state.clone(), clock.clone());
    assert_eq!(Arc::strong_count(&state), s + 1);
    assert_eq!(Arc::strong_count(&clock), c + 1);
    assert_eq!(state.0.load(Ordering::SeqCst), 0);
    assert_eq!(clock.0.load(Ordering::SeqCst), 0);
    drop(ledger);
    assert_eq!(Arc::strong_count(&state), s);
    assert_eq!(Arc::strong_count(&clock), c);
}

use wefton_contracts::{platform_records as records, platform_tree_records as tree};
use wefton_execution_ports::{isolation_backend as backend, process};
type R<T> = Result<T, WeftonError>;

#[test]
fn recording_defaults_count_calls_and_preserve_errors() {
    let fake = RecordingExecution::default();
    assert_eq!(
        process::ProcessPort::cancellation_requested(&fake, "cancel"),
        Err(unsupported(
            "cancellation observation unavailable",
            "cancellation_observation_unavailable"
        ))
    );
    assert_eq!(fake.0.load(Ordering::SeqCst), 1);
    assert_eq!(
        backend::IsolationBackend::engine_command_tail(&fake, &[], std::time::Duration::ZERO, 0),
        Err(unsupported(
            "engine command tail unavailable",
            "engine_command_tail_unavailable"
        ))
    );
    assert_eq!(fake.0.load(Ordering::SeqCst), 2);
    assert_eq!(
        wefton_state_ports::filesystem::FilesystemPort::disk_space(
            &fake,
            std::path::Path::new("/")
        ),
        Err(unsupported(
            "Disk space is unsupported",
            "filesystem_disk_space_unavailable"
        ))
    );
    assert_eq!(fake.0.load(Ordering::SeqCst), 3);
}

#[test]
fn og_supervisor_retains_seven_real_inputs() {
    use wefton_feature_ports::compose::{service_graph, service_handles};
    let state = Arc::new(RecordingState::default());
    let clock = Arc::new(RecordingClock::default());
    let process = Arc::new(RecordingExecution::default());
    let backend = Arc::new(RecordingExecution::default());
    let graph = service_graph(64).unwrap();
    let handles = Arc::new(service_handles(&graph));
    let ledger = Arc::new(wefton_lifecycle::relaunch_ledger::relaunch_ledger(
        state.clone(),
        clock.clone(),
    ));
    let baseline = (
        Arc::strong_count(&state),
        Arc::strong_count(&process),
        Arc::strong_count(&backend),
        Arc::strong_count(&handles),
        Arc::strong_count(&ledger),
        Arc::strong_count(&clock),
    );
    let owner = wefton_lifecycle::supervisor::supervisor(
        state.clone(),
        process.clone(),
        backend.clone(),
        handles.clone(),
        handles.clone(),
        handles.clone(),
        ledger.clone(),
    );
    assert_eq!(
        (
            Arc::strong_count(&state),
            Arc::strong_count(&process),
            Arc::strong_count(&backend),
            Arc::strong_count(&handles),
            Arc::strong_count(&ledger),
            Arc::strong_count(&clock)
        ),
        (
            baseline.0 + 1,
            baseline.1 + 1,
            baseline.2 + 1,
            baseline.3 + 3,
            baseline.4 + 1,
            baseline.5
        )
    );
    assert_eq!(
        (
            state.0.load(Ordering::SeqCst),
            clock.0.load(Ordering::SeqCst),
            process.0.load(Ordering::SeqCst),
            backend.0.load(Ordering::SeqCst)
        ),
        (0, 0, 0, 0)
    );
    drop(owner);
    assert_eq!(
        (
            Arc::strong_count(&state),
            Arc::strong_count(&process),
            Arc::strong_count(&backend),
            Arc::strong_count(&handles),
            Arc::strong_count(&ledger),
            Arc::strong_count(&clock)
        ),
        baseline
    );
}

#[test]
fn og_supervisor_retains_ledger_owned_clock_without_sampling() {
    use wefton_feature_ports::compose::{service_graph, service_handles};
    let state = Arc::new(RecordingState::default());
    let clock = Arc::new(RecordingClock::default());
    let process = Arc::new(RecordingExecution::default());
    let backend = Arc::new(RecordingExecution::default());
    let (s, mut e) = inputs(&state, &clock, &process);
    e.backend = backend.clone();
    let graph = service_graph(64).unwrap();
    let handles = Arc::new(service_handles(&graph));
    let c = Arc::strong_count(&clock);
    let ledger = Arc::new(wefton_lifecycle::relaunch_ledger::relaunch_ledger(
        s.state.clone(),
        e.clock.clone(),
    ));
    assert_eq!(Arc::strong_count(&clock), c + 1);
    let l = Arc::strong_count(&ledger);
    let owner = wefton_lifecycle::supervisor::supervisor(
        s.state.clone(),
        e.process.clone(),
        e.backend.clone(),
        handles.clone(),
        handles.clone(),
        handles.clone(),
        ledger.clone(),
    );
    assert_eq!(Arc::strong_count(&ledger), l + 1);
    assert_eq!(Arc::strong_count(&clock), c + 1);
    drop(ledger);
    assert_eq!(Arc::strong_count(&clock), c + 1);
    drop(owner);
    assert_eq!(Arc::strong_count(&clock), c);
    assert_eq!(
        (
            state.0.load(Ordering::SeqCst),
            clock.0.load(Ordering::SeqCst),
            process.0.load(Ordering::SeqCst),
            backend.0.load(Ordering::SeqCst)
        ),
        (0, 0, 0, 0)
    );
}

fn inputs(
    state: &Arc<RecordingState>,
    clock: &Arc<RecordingClock>,
    exec: &Arc<RecordingExecution>,
) -> (
    wefton_state_ports::compose::StateInputs,
    wefton_execution_ports::compose::ExecutionInputs,
) {
    let s = wefton_state_ports::compose::StateInputs {
        state: state.clone(),
        filesystem: exec.clone(),
        folder_guard: exec.clone(),
        token_issuer: exec.clone(),
        token_verifier: exec.clone(),
        held: Arc::new(wefton_foundation::redact::held_value_registry()),
        data_dir: "/authorized/root".into(),
    };
    struct NoGit;
    impl wefton_execution_ports::process::GitRunPort for NoGit {
        fn run_git(
            &self,
            _: &std::path::Path,
            _: &[String],
            _: &wefton_contracts::child_env::ChildEnvironment,
            _: Option<&[u8]>,
            _repo: &wefton_foundation::git_repo::GitRepo,
        ) -> Result<
            wefton_execution_ports::process::GitRunOutput,
            wefton_foundation::core_error::WeftonError,
        > {
            panic!("unexpected Git call")
        }
    }
    let e = wefton_execution_ports::compose::ExecutionInputs {
        child_environment: Default::default(),
        git_run: Arc::new(NoGit),
        process: exec.clone(),
        probe: exec.clone(),
        backend: exec.clone(),
        verification_probe: None,
        retained_backend: None,
        registration: exec.clone(),
        http: exec.clone(),
        clock: clock.clone(),
        platform_scope: records::PlatformScope {
            os: "test".into(),
            user_identity: "user".into(),
            data_dir_identity: "/authorized/root".into(),
            project_id: None,
        },
        transports: vec![],
        status_exclusion: exec.clone(),
        runner_host: exec.clone(),
        os_events: exec.clone(),
        runtime_probe_inputs: exec.clone(),
    };
    (s, e)
}
#[test]
fn og_construct_with_unbound_siblings_binds_lifecycle() {
    use wefton_feature_ports::compose::{
        BoundService, ServiceSlot, bound_service, service_graph, service_handles,
    };
    let state = Arc::new(RecordingState::default());
    let clock = Arc::new(RecordingClock::default());
    let exec = Arc::new(RecordingExecution::default());
    let (s, e) = inputs(&state, &clock, &exec);
    let graph = service_graph(64).unwrap();
    let handles = Arc::new(service_handles(&graph));
    assert_eq!(
        wefton_lifecycle::supervisor::construct(&s, &e, &handles),
        Ok(())
    );
    assert!(matches!(
        bound_service(&handles, ServiceSlot::Lifecycle),
        Ok(BoundService::Lifecycle(_))
    ));
    assert_eq!(
        (
            state.0.load(Ordering::SeqCst),
            clock.0.load(Ordering::SeqCst),
            exec.0.load(Ordering::SeqCst)
        ),
        (0, 0, 0)
    );
}
#[test]
fn og_closed_graph_rejects_constructor_bind() {
    use wefton_feature_ports::compose::{
        ServiceSlot, bound_service, service_graph, service_handles,
    };
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let state = Arc::new(RecordingState::default());
    let clock = Arc::new(RecordingClock::default());
    let exec = Arc::new(RecordingExecution::default());
    let (s, e) = inputs(&state, &clock, &exec);
    let graph = service_graph(64).unwrap();
    let handles = Arc::new(service_handles(&graph));
    drop(graph);
    let err = wefton_lifecycle::supervisor::construct(&s, &e, &handles).unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(err.message, "service graph is closed");
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("service_graph_closed".into()))
    );
    assert_eq!(err.details.len(), 1);
    assert!(
        matches!(bound_service(&handles, ServiceSlot::Lifecycle), Err(e) if e.code == ErrorCode::Forbidden)
    );
    assert_eq!(
        (
            state.0.load(Ordering::SeqCst),
            clock.0.load(Ordering::SeqCst),
            exec.0.load(Ordering::SeqCst)
        ),
        (0, 0, 0)
    );
}

#[test]
fn og_duplicate_lifecycle_bind_propagates() {
    use wefton_feature_ports::compose::{
        BoundService, ServiceSlot, bind_service, bound_service, service_graph, service_handles,
    };
    use wefton_foundation::core_error::ErrorCode;
    let state = Arc::new(RecordingState::default());
    let clock = Arc::new(RecordingClock::default());
    let exec = Arc::new(RecordingExecution::default());
    let original = Arc::new(RecordingExecution::default());
    let (s, e) = inputs(&state, &clock, &exec);
    let mut graph = service_graph(64).unwrap();
    let handles = Arc::new(service_handles(&graph));
    assert_eq!(
        bind_service(&handles, BoundService::Lifecycle(original.clone())),
        Ok(())
    );
    let err = wefton_lifecycle::supervisor::construct(&s, &e, &handles).unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(err.message, "service slot Lifecycle is already bound");
    assert!(err.details.is_empty());
    let proxy = match bound_service(&handles, ServiceSlot::Lifecycle).unwrap() {
        BoundService::Lifecycle(owner) => owner,
        _ => panic!("wrong slot"),
    };
    assert_eq!(
        (
            state.0.load(Ordering::SeqCst),
            clock.0.load(Ordering::SeqCst),
            exec.0.load(Ordering::SeqCst),
            original.0.load(Ordering::SeqCst)
        ),
        (0, 0, 0, 0)
    );
    let siblings = graph_fixtures::owner();
    let bindings = graph_fixtures::bindings(&siblings);
    assert_eq!(bindings.len(), 28, "all graph slots");
    for (slot, service) in bindings {
        if slot != ServiceSlot::Lifecycle {
            bind_service(&handles, service).unwrap();
        }
    }
    graph_fixtures::open_service_graph(&mut graph, &graph_fixtures::deadline()).unwrap();
    let forwarded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        proxy.acquire_claim(&graph_fixtures::acquire())
    }));
    assert!(
        forwarded.is_err(),
        "original recorder must receive the call"
    );
    assert_eq!(original.0.load(Ordering::SeqCst), 1);
    assert_eq!(siblings.0.load(Ordering::SeqCst), 0);
}
#[test]
fn og_foreground_surfaces_typecheck_without_execution() {
    use wefton_contracts::{
        platform_policy_records as policy, platform_recovery_records as recovery,
    };
    use wefton_feature_ports::{
        lifecycle::{LifecycleClaimAcquireRequest, LifecycleClaimReleaseRequest, LifecycleService},
        lifecycle_events::LifecycleClocks,
    };
    use wefton_lifecycle::relaunch_ledger::{self as ledger, RelaunchLedger, RelaunchPolicy};
    use wefton_lifecycle::supervisor::Supervisor;
    let _: fn(&RelaunchLedger, &records::PlatformScope) -> R<Vec<recovery::RelaunchAttemptRecord>> =
        ledger::attempts;
    let _: fn(
        &RelaunchPolicy,
        &[recovery::RelaunchAttemptRecord],
        &recovery::RelaunchAttemptRecord,
        &policy::ClockReconcileResult,
    ) -> recovery::RelaunchAdmissionStatus = ledger::evaluate_admission;
    let _: fn(
        &RelaunchLedger,
        &recovery::RelaunchAttemptRecord,
        &tree::LifecycleClaim,
    ) -> R<recovery::RelaunchAdmissionResult> = ledger::admit;
    let _: fn(&Supervisor, &tree::ProcessTreeIdentity) -> R<tree::TreeRegistrationResult> =
        <Supervisor as LifecycleService>::register_tree;
    let _: fn(&Supervisor, &LifecycleClaimAcquireRequest) -> R<tree::LifecycleClaimResult> =
        <Supervisor as LifecycleService>::acquire_claim;
    let _: fn(&Supervisor, &LifecycleClaimReleaseRequest) -> R<tree::LifecycleClaimResult> =
        <Supervisor as LifecycleService>::release_claim;
    let _: fn(&Supervisor, &tree::TreeLivenessRequest) -> R<tree::TreeLivenessResult> =
        <Supervisor as LifecycleService>::liveness;
    let _: fn(&Supervisor, &tree::TreeCloseRequest) -> R<tree::TreeCloseResult> =
        <Supervisor as LifecycleService>::close;
    let _: fn(&Supervisor, &str) -> R<policy::OperationClock> =
        <Supervisor as LifecycleClocks>::clock;
    let _: fn(&Supervisor, &policy::OperationClock) -> R<policy::ClockReconcileResult> =
        <Supervisor as LifecycleClocks>::reconcile_clock;
    let state = Arc::new(RecordingState::default());
    let clock = Arc::new(RecordingClock::default());
    let exec = Arc::new(RecordingExecution::default());
    let (s, e) = inputs(&state, &clock, &exec);
    let graph = wefton_feature_ports::compose::service_graph(64).unwrap();
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    assert_eq!(
        wefton_lifecycle::supervisor::construct(&s, &e, &handles),
        Ok(())
    );
    assert!(matches!(
        wefton_feature_ports::compose::bound_service(
            &handles,
            wefton_feature_ports::compose::ServiceSlot::Lifecycle
        ),
        Ok(wefton_feature_ports::compose::BoundService::Lifecycle(_))
    ));
    assert_eq!(
        (
            state.0.load(Ordering::SeqCst),
            clock.0.load(Ordering::SeqCst),
            exec.0.load(Ordering::SeqCst)
        ),
        (0, 0, 0)
    );
}

#[test]
fn og_construct_order_independent_support() {
    use wefton_feature_ports::compose::{
        BoundService, ServiceSlot, bind_service, bound_service, service_graph, service_handles,
    };
    for first in [true, false] {
        let state = Arc::new(RecordingState::default());
        let clock = Arc::new(RecordingClock::default());
        let exec = Arc::new(RecordingExecution::default());
        let sibling = Arc::new(RecordingExecution::default());
        let (s, e) = inputs(&state, &clock, &exec);
        let graph = service_graph(64).unwrap();
        let handles = Arc::new(service_handles(&graph));
        if first {
            assert_eq!(
                wefton_lifecycle::supervisor::construct(&s, &e, &handles),
                Ok(())
            );
        }
        assert_eq!(
            bind_service(&handles, BoundService::Sessions(sibling.clone())),
            Ok(())
        );
        assert_eq!(
            bind_service(&handles, BoundService::Recovery(sibling.clone())),
            Ok(())
        );
        assert_eq!(
            bind_service(&handles, BoundService::Authorization(sibling.clone())),
            Ok(())
        );
        assert_eq!(
            bind_service(&handles, BoundService::MessageRecovery(sibling.clone())),
            Ok(())
        );
        if !first {
            assert_eq!(
                wefton_lifecycle::supervisor::construct(&s, &e, &handles),
                Ok(())
            );
        }
        assert!(matches!(
            bound_service(&handles, ServiceSlot::Lifecycle),
            Ok(BoundService::Lifecycle(_))
        ));
        assert_eq!(
            (
                state.0.load(Ordering::SeqCst),
                clock.0.load(Ordering::SeqCst),
                exec.0.load(Ordering::SeqCst),
                sibling.0.load(Ordering::SeqCst)
            ),
            (0, 0, 0, 0)
        );
    }
}

#[derive(Default)]
struct ClaimState {
    row: std::sync::Mutex<Option<wefton_state_ports::store::StoredRecord>>,
    locked: Arc<std::sync::atomic::AtomicBool>,
}
struct ClaimLock(Arc<std::sync::atomic::AtomicBool>);
impl Drop for ClaimLock {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}
impl wefton_state_ports::store::AdvisoryLock for ClaimLock {
    fn into_claim(
        self: Box<Self>,
    ) -> Result<
        Box<dyn wefton_state_ports::store::AdvisoryLock + Send>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(self)
    }
    fn touch(&self) -> R<()> {
        Ok(())
    }
    fn release(self: Box<Self>) -> R<()> {
        Ok(())
    }
}
#[rustfmt::skip]
impl wefton_state_ports::store::StorePort for ClaimState {
    fn get(&self, _: &str, _: &str) -> R<Option<wefton_state_ports::store::StoredRecord>> { Ok(self.row.lock().unwrap().clone()) }
    fn insert(&self, _: &str, record: &wefton_state_ports::store::InsertRecord) -> R<wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>> {
        let value = wefton_state_ports::store::StoredRecord { id: record.id.clone(), version: 1, fields: record.fields.clone() };
        *self.row.lock().unwrap() = Some(value.clone()); Ok(wefton_state_ports::store::DurableCommit { value })
    }
    fn update(&self, _: &str, _: &str, expected: Option<u64>, mutator: &mut dyn FnMut(&mut wefton_state_ports::store::StoredRecord) -> R<Option<wefton_state_ports::store::StoredRecord>>) -> R<wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>> {
        let mut row = self.row.lock().unwrap(); let value = row.as_mut().unwrap(); assert_eq!(Some(value.version), expected);
        let _ = mutator(value)?; value.version += 1; Ok(wefton_state_ports::store::DurableCommit { value: value.clone() })
    }
    fn list(&self, col: &str, _: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool) -> R<Vec<wefton_state_ports::store::StoredRecord>> { if col == "lifecycle-trees" { Ok(vec![]) } else { panic!("unused") } }
    fn update_many(&self, _: &str, _: &[wefton_state_ports::store::VersionedPatch]) -> R<wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>> { panic!("unused") }
    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> R<wefton_state_ports::store::DurableCommit<bool>> { panic!("unused") }
    fn prune(&self, _: &str, _: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool, _: bool) -> R<Vec<String>> { panic!("unused") }
    fn archive_and_prune(&self, _: &str, _: &str, _: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool, _: &mut dyn FnMut(&wefton_state_ports::store::StoredRecord) -> R<wefton_state_ports::store::InsertRecord>) -> R<wefton_state_ports::store::DurableCommit<Vec<String>>> { panic!("unused") }
    fn commit_audited(&self, _: &[wefton_state_ports::store::AuditedChange], _: &[wefton_state_ports::store::AuditObligation]) -> R<wefton_state_ports::store::DurableCommit<()>> { panic!("unused") }
    fn acquire_file_lock(&self, _: &std::path::Path, _: &wefton_state_ports::store::LockOptions) -> R<Box<dyn wefton_state_ports::store::AdvisoryLock>> {
        if self.locked.swap(true, Ordering::SeqCst) { return Err(unsupported("busy", "lock_timeout")); }
        Ok(Box::new(ClaimLock(self.locked.clone())))
    }
}
#[rustfmt::skip]
impl StatePorts for ClaimState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort { self }
    fn project_store(&self, _: &str) -> R<&dyn wefton_state_ports::store::StorePort> { Ok(self) }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort { panic!("unused") }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort { panic!("unused") }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort { panic!("unused") }
}
#[test]
fn i04_session_lock_and_fence_across_restarts() {
    use wefton_feature_ports::lifecycle::{LifecycleClaimReleaseRequest, LifecycleService};
    let state = Arc::new(ClaimState::default());
    let clock = Arc::new(RecordingClock::default());
    let exec = Arc::new(RecordingExecution::default());
    let graph = wefton_feature_ports::compose::service_graph(64).unwrap();
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let owner = || {
        let ledger = Arc::new(wefton_lifecycle::relaunch_ledger::relaunch_ledger(
            state.clone(),
            clock.clone(),
        ));
        wefton_lifecycle::supervisor::supervisor(
            state.clone(),
            exec.clone(),
            exec.clone(),
            handles.clone(),
            handles.clone(),
            handles.clone(),
            ledger,
        )
    };
    let mut request = graph_fixtures::acquire();
    request.interface_revision = "S15-IF-2".into();
    request.requester_identity = request.owner_identity.clone();
    request.data_dir_identity = request.scope.data_dir_identity.clone();
    request.deadline.operation_id = request.operation_id.clone();
    request.deadline.remaining_ms = 20;
    let first_owner = owner();
    let first = first_owner.acquire_claim(&request).unwrap();
    assert_eq!(first.status, tree::LifecycleClaimStatus::Acquired);
    let first = first.claim.unwrap();
    assert_eq!(first.fencing_revision, 1);
    let second_owner = owner();
    assert_eq!(
        second_owner.acquire_claim(&request).unwrap().status,
        tree::LifecycleClaimStatus::Busy
    );
    let mut release = LifecycleClaimReleaseRequest {
        interface_revision: request.interface_revision.clone(),
        schema_version: request.schema_version,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        reason_code: request.reason_code.clone(),
        operation_id: request.operation_id.clone(),
        requester_identity: request.requester_identity.clone(),
        deadline: request.deadline.clone(),
        data_dir_identity: request.data_dir_identity.clone(),
        owner_identity: request.owner_identity.clone(),
        owner_epoch: request.owner_epoch,
        fencing_revision: first.fencing_revision,
        resource_identity: request.resource_identity.clone(),
        claim_ref: first.claim_ref.clone(),
    };
    release.owner_epoch += 1;
    assert_eq!(
        first_owner.release_claim(&release).unwrap().status,
        tree::LifecycleClaimStatus::Stale
    );
    release.owner_epoch -= 1;
    release.fencing_revision += 1;
    assert_eq!(
        first_owner.release_claim(&release).unwrap().status,
        tree::LifecycleClaimStatus::Stale
    );
    release.fencing_revision -= 1;
    assert_eq!(
        first_owner.release_claim(&release).unwrap().status,
        tree::LifecycleClaimStatus::Released
    );
    drop(first_owner);
    request.expected_fencing_revision = 1;
    let reacquired = second_owner.acquire_claim(&request).unwrap().claim.unwrap();
    assert_eq!(reacquired.fencing_revision, 2);
    assert_eq!(
        second_owner.release_claim(&release).unwrap().status,
        tree::LifecycleClaimStatus::Stale
    );
    release.fencing_revision = reacquired.fencing_revision;
    release.claim_ref = reacquired.claim_ref;
    assert_eq!(
        second_owner.release_claim(&release).unwrap().status,
        tree::LifecycleClaimStatus::Released
    );
    request.deadline.remaining_ms = 0;
    assert!(second_owner.acquire_claim(&request).is_err());
}

#[test]
fn l90_clock_lifecycle_with_fake_paired_samples() {
    use std::sync::Mutex;
    use std::time::{Duration, SystemTime};
    use wefton_contracts::platform_policy_records::{
        ClockReconcileResult, ClockReconcileStatus, OperationClock,
    };
    use wefton_contracts::platform_records::ClockEvidence;
    use wefton_execution_ports::clock::{ClockPort, PairedSample};
    use wefton_feature_ports::lifecycle_events::LifecycleClocks;
    use wefton_foundation::core_error::ErrorCode;

    struct Fake(Mutex<(String, PairedSample)>);
    impl ClockPort for Fake {
        fn boot_identity(&self) -> R<String> {
            Ok(self.0.lock().unwrap().0.clone())
        }
        fn paired_sample(&self) -> R<PairedSample> {
            Ok(self.0.lock().unwrap().1.clone())
        }
        fn now(&self) -> SystemTime {
            self.0.lock().unwrap().1.wall_utc
        }
        fn sleep(&self, _: u64) {
            panic!("unexpected sleep")
        }
        fn reconcile_clock(&self, _: &OperationClock) -> R<ClockReconcileResult> {
            panic!("unexpected reconcile")
        }
    }
    let fake = Arc::new(Fake(Mutex::new((
        "boot".into(),
        PairedSample {
            source: "LinuxBoottimeMonotonic".into(),
            boot_identity: "boot".into(),
            awake_ms: 100,
            total_ms_incl_suspend: 200,
            wall_utc: SystemTime::UNIX_EPOCH + Duration::from_secs(100),
            evidence: ClockEvidence::Verified,
        },
    ))));
    let state = Arc::new(RecordingState::default());
    let process = Arc::new(RecordingExecution::default());
    let graph = wefton_feature_ports::compose::service_graph(64).unwrap();
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let ledger = Arc::new(wefton_lifecycle::relaunch_ledger::relaunch_ledger(
        state.clone(),
        fake.clone(),
    ));
    let supervisor = wefton_lifecycle::supervisor::supervisor(
        state,
        process.clone(),
        process,
        handles.clone(),
        handles.clone(),
        handles,
        ledger,
    );
    let scope = records::PlatformScope {
        os: "linux".into(),
        user_identity: "user".into(),
        data_dir_identity: "root".into(),
        project_id: None,
    };
    assert_eq!(
        supervisor.clock("missing").unwrap_err().code,
        ErrorCode::NotFound
    );
    assert_eq!(
        supervisor
            .start_clock("", &scope, 1, "run", 100)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        supervisor
            .start_clock("zero", &scope, 1, "run", 0)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    {
        let mut data = fake.0.lock().unwrap();
        data.1.source.clear();
    }
    assert_eq!(
        supervisor
            .start_clock("missing-baseline", &scope, 1, "run", 100)
            .unwrap_err()
            .code,
        ErrorCode::Unsupported
    );
    fake.0.lock().unwrap().1.source = "LinuxBoottimeMonotonic".into();
    fake.0.lock().unwrap().1.boot_identity = "other".into();
    assert_eq!(
        supervisor
            .start_clock("missing-baseline", &scope, 1, "run", 100)
            .unwrap_err()
            .code,
        ErrorCode::Unsupported
    );
    fake.0.lock().unwrap().1.boot_identity = "boot".into();
    let clock = supervisor.start_clock("op", &scope, 1, "run", 100).unwrap();
    assert_eq!(clock.remaining_ms, 100);
    assert_eq!(
        clock.clock_evidence,
        ClockEvidence::VerifiedWithBaseline {
            boot_identity: "boot".into(),
            source: "LinuxBoottimeMonotonic".into(),
            sampled_utc: clock.started_utc,
            awake_ms: 100,
            suspend_inclusive_ms: 200,
        }
    );
    let mut no_baseline = clock.clone();
    no_baseline.clock_evidence = ClockEvidence::Verified;
    assert_eq!(
        supervisor.reconcile_clock(&no_baseline).unwrap_err().code,
        ErrorCode::Unsupported
    );
    assert_eq!(
        supervisor
            .start_clock("op", &scope, 1, "run", 100)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    {
        let mut f = fake.0.lock().unwrap();
        f.1.awake_ms += 20;
        f.1.total_ms_incl_suspend += 50;
        f.1.wall_utc -= Duration::from_secs(90);
    }
    let elapsed = supervisor.clock("op").unwrap();
    assert_eq!(
        (
            elapsed.remaining_ms,
            elapsed.elapsed_awake_ms,
            elapsed.elapsed_suspend_ms
        ),
        (50, 20, 30)
    );
    let result = supervisor.reconcile_clock(&clock).unwrap();
    assert_eq!(result.remaining_ms, 50);
    {
        let mut f = fake.0.lock().unwrap();
        f.1.awake_ms += 50;
        f.1.total_ms_incl_suspend += 50;
    }
    let result = supervisor.reconcile_clock(&clock).unwrap();
    assert_eq!(result.status, ClockReconcileStatus::Expired);
    assert_eq!(result.remaining_ms, 0);
    let mut absolute = supervisor
        .start_clock("absolute", &scope, 1, "run", 100)
        .unwrap();
    absolute.absolute_not_after_utc = Some(fake.0.lock().unwrap().1.wall_utc);
    assert_eq!(
        supervisor.reconcile_clock(&absolute).unwrap().status,
        ClockReconcileStatus::Expired
    );
    let uncertain = supervisor
        .start_clock("uncertain", &scope, 1, "run", 100)
        .unwrap();
    {
        let mut f = fake.0.lock().unwrap();
        f.1.wall_utc += Duration::from_secs(10_000);
        f.1.total_ms_incl_suspend += 500;
        f.1.evidence = ClockEvidence::Unconfirmed;
    }
    let result = supervisor.reconcile_clock(&uncertain).unwrap();
    assert_eq!(result.status, ClockReconcileStatus::ClockUnconfirmed);
    assert_eq!(result.remaining_ms, 100);
    fake.0.lock().unwrap().1.evidence = ClockEvidence::Verified;
    let rollback = supervisor
        .start_clock("rollback", &scope, 1, "run", 100)
        .unwrap();
    fake.0.lock().unwrap().1.awake_ms -= 1;
    assert_eq!(
        supervisor.reconcile_clock(&rollback).unwrap().status,
        ClockReconcileStatus::ClockUnconfirmed
    );
    let other = supervisor
        .start_clock("other", &scope, 1, "run", 100)
        .unwrap();
    fake.0.lock().unwrap().0 = "other boot".into();
    let result = supervisor.reconcile_clock(&other).unwrap();
    assert_eq!(result.status, ClockReconcileStatus::ClockUnconfirmed);
    assert_eq!(result.remaining_ms, 100);
}

pub fn lifecycle_clock_bridge_fixture() -> (
    wefton_contracts::platform_policy_records::OperationClock,
    wefton_contracts::platform_policy_records::OperationClock,
) {
    use std::sync::Mutex;
    use std::time::{Duration, SystemTime};
    use wefton_contracts::platform_records::ClockEvidence;
    use wefton_execution_ports::clock::{ClockPort, PairedSample};
    use wefton_feature_ports::lifecycle_events::LifecycleClocks;
    struct Fake(Mutex<PairedSample>);
    impl ClockPort for Fake {
        fn boot_identity(&self) -> R<String> {
            Ok(self.0.lock().unwrap().boot_identity.clone())
        }
        fn paired_sample(&self) -> R<PairedSample> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn now(&self) -> SystemTime {
            self.0.lock().unwrap().wall_utc
        }
        fn sleep(&self, _: u64) {
            panic!("unexpected sleep")
        }
        fn reconcile_clock(
            &self,
            _: &wefton_contracts::platform_policy_records::OperationClock,
        ) -> R<wefton_contracts::platform_policy_records::ClockReconcileResult> {
            panic!("unexpected reconciliation")
        }
    }
    let fake = Arc::new(Fake(Mutex::new(PairedSample {
        source: "LinuxBoottimeMonotonic".into(),
        boot_identity: "boot".into(),
        awake_ms: 100,
        total_ms_incl_suspend: 200,
        wall_utc: SystemTime::UNIX_EPOCH + Duration::from_secs(100),
        evidence: ClockEvidence::Verified,
    })));
    let state = Arc::new(RecordingState::default());
    let process = Arc::new(RecordingExecution::default());
    let graph = wefton_feature_ports::compose::service_graph(64).unwrap();
    let handles = Arc::new(wefton_feature_ports::compose::service_handles(&graph));
    let ledger = Arc::new(wefton_lifecycle::relaunch_ledger::relaunch_ledger(
        state.clone(),
        fake.clone(),
    ));
    let supervisor = wefton_lifecycle::supervisor::supervisor(
        state,
        process.clone(),
        process,
        handles.clone(),
        handles.clone(),
        handles,
        ledger,
    );
    let scope = records::PlatformScope {
        os: "linux".into(),
        user_identity: "user".into(),
        data_dir_identity: "root".into(),
        project_id: Some("p1".into()),
    };
    let first = supervisor
        .start_clock("bridge", &scope, 1, "turn", 100)
        .unwrap();
    {
        let mut sample = fake.0.lock().unwrap();
        sample.awake_ms += 20;
        sample.total_ms_incl_suspend += 50;
    }
    let next = supervisor.clock("bridge").unwrap();
    (first, next)
}

#[test]
fn lifecycle_clock_fixture_has_real_owner_evidence() {
    let (first, next) = lifecycle_clock_bridge_fixture();
    assert!(matches!(
        first.clock_evidence,
        records::ClockEvidence::VerifiedWithBaseline { .. }
    ));
    assert_eq!(next.remaining_ms, 50);
}
