use process::ProcessPort;
use runner_host::RunnerLaunchSnapshot;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn refusal() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "fixture operation unavailable".into(),
        details: BTreeMap::new(),
    }
}

struct Process(AtomicUsize);

impl ProcessPort for Process {
    fn wait_exit(
        &self,
        _tree: &tree::ProcessTreeIdentity,
        _deadline: &pr::PlatformDeadline,
    ) -> Result<Option<process::ChildExit>, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn spawn_detached(
        &self,
        _request: &process::ProcessSpawnRequest,
    ) -> Result<tree::ProcessTreeIdentity, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn spawn(
        &self,
        _request: &process::ProcessSpawnRequest,
    ) -> Result<process::ChildHandle, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn check_fresh_identity(
        &self,
        _request: &tree::TreeLivenessRequest,
    ) -> Result<tree::TreeLivenessResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn sample_activity(
        &self,
        _tree: &tree::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn close_tree(
        &self,
        _request: &tree::TreeCloseRequest,
    ) -> Result<tree::TreeCloseResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
}

#[test]
fn snapshot_keeps_explicit_values_and_redacts_debug() {
    let mut environment = BTreeMap::from([(
        "FIXTURE_TOKEN".to_string(),
        "synthetic-secret-001".to_string(),
    )]);
    let snapshot = RunnerLaunchSnapshot {
        executable: "/fixture/bin/runtime".into(),
        cwd: "/fixture/work".into(),
        environment: environment.clone(),
        data_root: "/fixture/data".into(),
        project_id: "p1".into(),
        actor: "human:test".into(),
        interval: Duration::from_millis(1250),
        paused: true,
    };
    assert!(
        snapshot.executable == std::path::Path::new("/fixture/bin/runtime"),
        "executable"
    );
    assert!(snapshot.cwd == std::path::Path::new("/fixture/work"), "cwd");
    assert!(snapshot.environment == environment, "environment");
    assert!(
        snapshot.data_root == std::path::Path::new("/fixture/data"),
        "data root"
    );
    assert!(snapshot.project_id == "p1", "project");
    assert!(snapshot.actor == "human:test", "actor");
    assert!(snapshot.interval == Duration::from_millis(1250), "interval");
    assert!(snapshot.paused, "paused");
    let cloned = snapshot.clone();
    assert!(cloned == snapshot, "clone retains snapshot values");
    assert!(
        !format!("{snapshot:?}").contains("synthetic-secret-001"),
        "debug redacts secret"
    );
    environment.insert("FIXTURE_TOKEN".into(), "changed".into());
    assert!(
        snapshot
            .environment
            .get("FIXTURE_TOKEN")
            .map(String::as_str)
            == Some("synthetic-secret-001"),
        "snapshot owns original environment"
    );
    assert!(
        !format!("{snapshot:?}").contains("synthetic-secret-001"),
        "debug remains redacted"
    );
}

#[test]
fn default_cancellation_refuses_without_effects() {
    let process = Process(AtomicUsize::new(0));
    assert!(
        process.0.load(Ordering::SeqCst) == 0,
        "no effects before observation"
    );
    let got = process.cancellation_requested("cancel-fixture-a");
    let want = WeftonError {
        code: ErrorCode::Unsupported,
        message: "cancellation observation unavailable".into(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("cancellation_observation_unavailable".into()),
        )]),
    };
    assert!(
        matches!(got, Err(error) if error == want),
        "exact default refusal"
    );
    assert!(process.0.load(Ordering::SeqCst) == 0, "no process effects");
}

struct Fake(std::sync::Arc<AtomicUsize>);

fn scope() -> pr::PlatformScope {
    pr::PlatformScope {
        os: "fixture-os".into(),
        user_identity: "fixture-user".into(),
        data_dir_identity: "fixture-data".into(),
        project_id: Some("p1".into()),
    }
}

fn platform_error() -> pr::PlatformError {
    use pr::{PlatformError, PlatformErrorClass};
    PlatformError {
        interface_revision: "v1".into(),
        schema_version: 1,
        request_id: "fixture".into(),
        scope: scope(),
        class: PlatformErrorClass::Unsupported,
        reason_code: "fixture".into(),
        retryable: false,
        phase: "fixture".into(),
        deadline_exceeded: false,
        owned_identity: None,
        message_key: "fixture".into(),
        message_args: BTreeMap::new(),
        remedy_key: "fixture".into(),
    }
}

impl process::LocalProbePort for Fake {
    fn probe_local_executable(
        &self,
        _request: &process::LocalProbeRequest,
    ) -> Result<process::LocalProbeResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn is_pid_alive(&self, _pid: u32) -> Result<bool, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
}

impl ib::IsolationBackend for Fake {
    fn engine_command_tail(
        &self,
        _argv: &[String],
        _timeout: Duration,
        _max_bytes: usize,
    ) -> Result<(i32, Vec<u8>, bool), WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn run_check(
        &self,
        _request: &ib::CheckExecutionRequest,
        _clock: &dyn wefton_execution_ports::clock::ClockPort,
        _cancel: &dyn Fn() -> Result<bool, WeftonError>,
        _on_output: &mut ib::CheckOutputCallback<'_>,
    ) -> Result<ib::CheckExecutionResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }

    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: std::time::Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn probe(
        &self,
        _request: &pr::BackendProbeRequest,
    ) -> Result<pr::BackendProbeResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn spawn(&self, _request: &pr::BackendSpawnRequest) -> pr::BackendLaunchResult {
        self.0.fetch_add(1, Ordering::SeqCst);
        pr::BackendLaunchResult::Refused(Box::new(platform_error()))
    }
    fn network_apply(
        &self,
        _request: &pr::NetworkApplyRequest,
    ) -> Result<ib::NetworkApplyResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn exec_bounded(
        &self,
        _request: &pr::BoundedExecRequest,
    ) -> Result<ib::BoundedExecResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
}

impl platform::RegistrationPort for Fake {
    fn plan(
        &self,
        _request: &platform::RegistrationPlanRequest,
    ) -> Result<recovery::RegistrationResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn apply(
        &self,
        _request: &platform::RegistrationApplyRequest,
        _claim: &tree::LifecycleClaim,
    ) -> Result<recovery::RegistrationResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn disable(
        &self,
        _request: &platform::RegistrationDisableRequest,
        _claim: &tree::LifecycleClaim,
    ) -> Result<recovery::RegistrationResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn remove(
        &self,
        _request: &platform::RegistrationRemoveRequest,
        _claim: &tree::LifecycleClaim,
    ) -> Result<recovery::RegistrationResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
}

impl http::HttpPort for Fake {
    fn transfer_from_hosts(
        &self,
        _request: &http::HttpTransferRequest,
        _hosts: &[String],
        _cancellation: Option<&dyn turn::CancellationState>,
    ) -> Result<http::HttpTransferResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn transfer(
        &self,
        _request: &http::HttpTransferRequest,
    ) -> Result<http::HttpTransferResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
}

impl wefton_execution_ports::clock::ClockPort for Fake {
    fn elapsed_origin(&self) -> Box<dyn Fn() -> Duration + Send + Sync> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::new(|| Duration::ZERO)
    }

    fn now(&self) -> std::time::SystemTime {
        self.0.fetch_add(1, Ordering::SeqCst);
        std::time::SystemTime::UNIX_EPOCH
    }
    fn sleep(&self, _ms: u64) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
    fn reconcile_clock(
        &self,
        _clock: &policy::OperationClock,
    ) -> Result<policy::ClockReconcileResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
}

impl transport::TransportPort for Fake {
    fn open_runtime(
        &self,
        _request: &transport::RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn send_turn(
        &self,
        _request: &turn::TurnRequest,
        _on_event: &mut dyn FnMut(turn::TurnEvent),
    ) -> Result<turn::TurnResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn steer(
        &self,
        _request: &wefton_contracts::steer::SteerRequest,
    ) -> Result<wefton_contracts::steer::SteerOutcome, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn interrupt(
        &self,
        _request: &turn::CancellationRequest,
    ) -> Result<turn::TurnResult, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn resume_runtime(
        &self,
        _runtime_session_id: &str,
        _request: &transport::RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn drain(&self, _request: &turn::CloseRequest) -> turn::CloseResult {
        self.0.fetch_add(1, Ordering::SeqCst);
        turn::CloseResult {
            runtime_session_id: String::new(),
            cleanup: turn::CleanupStatus::CleanupUnconfirmed,
            reason: None,
        }
    }
}

impl transport::RuntimeProbeInputPort for Fake {
    fn context(
        &self,
        _runtime_id: &str,
    ) -> Result<wefton_contracts::usage_records::RuntimeProbeContextInput, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
}

impl wefton_execution_ports::os_events::OsEventSource for Fake {
    fn observe_clock(
        &self,
        _clock: &policy::OperationClock,
    ) -> Result<policy::OperationClock, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn run(
        &self,
        _scope: &pr::PlatformScope,
        _deadline: &pr::PlatformDeadline,
        _on_event: &mut dyn FnMut(recovery::LifecycleEvent),
    ) -> Result<(), WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
}

struct Host(std::sync::Arc<AtomicUsize>);

impl runner_host::RunnerHostPort for Host {
    fn daemon_spawn_request(
        &self,
        _project_id: &str,
    ) -> Result<process::ProcessSpawnRequest, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn self_pid(&self) -> Result<u32, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(4242)
    }
    fn process_start_identity(
        &self,
        _pid: u32,
        _timeout: Duration,
    ) -> Result<Option<std::time::SystemTime>, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
    fn terminate_tree(
        &self,
        _pid: u32,
        _expected_start: Option<std::time::SystemTime>,
        _policy: runner_host::RunnerTerminationPolicy,
        _timeout: Duration,
    ) -> Result<runner_host::RunnerTerminationOutcome, WeftonError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Err(refusal())
    }
}

struct NoGitRun;
impl process::GitRunPort for NoGitRun {
    fn run_git(
        &self,
        _cwd: &std::path::Path,
        _args: &[String],
        _env: &wefton_contracts::child_env::ChildEnvironment,
        _input: Option<&[u8]>,
        _repo: &wefton_foundation::git_repo::GitRepo,
    ) -> Result<process::GitRunOutput, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "unused Git runner".to_owned(),
            details: Default::default(),
        })
    }
}

struct Exclusion {
    count: std::sync::Arc<AtomicUsize>,
    seen: std::sync::Mutex<Option<(std::path::PathBuf, String)>>,
}

impl process::StatusExclusionPort for Exclusion {
    fn exclude_from_status(
        &self,
        repo: &std::path::Path,
        entry: &str,
        _git: &wefton_foundation::git_repo::GitRepo,
    ) -> process::StatusExcludeOutcome {
        self.count.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut seen) = self.seen.lock() {
            *seen = Some((repo.to_path_buf(), entry.to_string()));
        }
        process::StatusExcludeOutcome::Skipped {
            reason: process::StatusExcludeSkipReason::PathIdentityUnconfirmed,
        }
    }
}

struct Fixture {
    inputs: wefton_execution_ports::compose::ExecutionInputs,
    other: std::sync::Arc<AtomicUsize>,
    process: std::sync::Arc<Process>,
    host: std::sync::Arc<AtomicUsize>,
    exclusion: std::sync::Arc<Exclusion>,
}

fn fixture() -> Fixture {
    use std::sync::Arc;
    use wefton_execution_ports::compose::ExecutionInputs;
    let other = Arc::new(AtomicUsize::new(0));
    let process = Arc::new(Process(AtomicUsize::new(0)));
    let host = Arc::new(AtomicUsize::new(0));
    let exclusion = Arc::new(Exclusion {
        count: Arc::new(AtomicUsize::new(0)),
        seen: std::sync::Mutex::new(None),
    });
    let inputs = ExecutionInputs {
        process: process.clone(),
        probe: Arc::new(Fake(other.clone())),
        backend: Arc::new(Fake(other.clone())),
        verification_probe: None,
        retained_backend: None,
        registration: Arc::new(Fake(other.clone())),
        http: Arc::new(Fake(other.clone())),
        clock: Arc::new(Fake(other.clone())),
        platform_scope: scope(),
        transports: vec![Arc::new(Fake(other.clone()))],
        status_exclusion: exclusion.clone(),
        child_environment: Default::default(),
        git_run: Arc::new(NoGitRun),
        runner_host: Arc::new(Host(host.clone())),
        os_events: Arc::new(Fake(other.clone())),
        runtime_probe_inputs: Arc::new(Fake(other.clone())),
    };
    Fixture {
        inputs,
        other,
        process,
        host,
        exclusion,
    }
}

fn probe_result() -> pr::BackendProbeResult {
    use pr::{BackendProbeResult, BackendProbeStatus, InteractiveSessionStatus};
    BackendProbeResult {
        interface_revision: "v1".into(),
        schema_version: 1,
        request_id: "probe-p1".into(),
        scope: scope(),
        reason_code: "fixture".into(),
        status: BackendProbeStatus::Supported,
        backend_id: "backend-b1".into(),
        observed_integration: None,
        os_version: None,
        interactive_session: InteractiveSessionStatus::Present,
        capabilities: Vec::new(),
        observed_at: std::time::SystemTime::UNIX_EPOCH,
        fix_keys: vec!["fixture-fix".into()],
    }
}

#[test]
fn input_clone_preserves_all_bindings_without_calls() {
    use std::sync::Arc;
    let fixture = fixture();
    assert!(
        fixture.other.load(Ordering::SeqCst) == 0,
        "construction has no calls"
    );
    let original = fixture.inputs;
    let cloned = original.clone();
    assert!(
        Arc::ptr_eq(&original.process, &cloned.process),
        "process identity"
    );
    assert!(
        Arc::ptr_eq(&original.probe, &cloned.probe),
        "probe identity"
    );
    assert!(
        Arc::ptr_eq(&original.backend, &cloned.backend),
        "backend identity"
    );
    assert!(
        original.verification_probe.is_none(),
        "original proof absent"
    );
    assert!(cloned.verification_probe.is_none(), "cloned proof absent");
    assert!(
        Arc::ptr_eq(&original.registration, &cloned.registration),
        "registration identity"
    );
    assert!(Arc::ptr_eq(&original.http, &cloned.http), "http identity");
    assert!(
        Arc::ptr_eq(&original.clock, &cloned.clock),
        "clock identity"
    );
    assert!(cloned.platform_scope == scope(), "scope values");
    assert!(
        matches!(
            (original.transports.as_slice(), cloned.transports.as_slice()),
            ([original], [cloned]) if Arc::ptr_eq(original, cloned)
        ),
        "one identical dispatcher in each input"
    );
    assert!(
        Arc::ptr_eq(&original.transports[0], &cloned.transports[0]),
        "dispatcher identity"
    );
    assert!(
        Arc::ptr_eq(&original.status_exclusion, &cloned.status_exclusion),
        "exclusion identity"
    );
    assert!(
        Arc::ptr_eq(&original.runner_host, &cloned.runner_host),
        "runner identity"
    );
    assert!(
        Arc::ptr_eq(&original.os_events, &cloned.os_events),
        "events identity"
    );
    assert!(
        Arc::ptr_eq(&original.runtime_probe_inputs, &cloned.runtime_probe_inputs),
        "context identity"
    );
    drop(original);
    let process: Arc<dyn wefton_execution_ports::process::ProcessPort> = fixture.process.clone();
    assert!(
        Arc::ptr_eq(&cloned.process, &process),
        "process survives drop"
    );
    assert!(
        fixture.other.load(Ordering::SeqCst) == 0,
        "other calls remain zero"
    );
    assert!(
        fixture.process.0.load(Ordering::SeqCst) == 0,
        "process calls remain zero"
    );
    assert!(
        fixture.host.load(Ordering::SeqCst) == 0,
        "host calls remain zero"
    );
    assert!(
        fixture.exclusion.count.load(Ordering::SeqCst) == 0,
        "exclusion calls remain zero"
    );
}

#[test]
fn input_clone_preserves_explicit_backend_proof() {
    use std::sync::Arc;
    let mut fixture = fixture();
    assert!(
        fixture.inputs.verification_probe.is_none(),
        "control has no proof"
    );
    let proof = probe_result();
    fixture.inputs.verification_probe = Some(proof.clone());
    let cloned = fixture.inputs.clone();
    assert!(
        cloned.verification_probe == Some(proof),
        "all proof fields retained"
    );
    assert!(
        Arc::ptr_eq(&fixture.inputs.backend, &cloned.backend),
        "selected backend retained"
    );
    assert!(
        fixture.other.load(Ordering::SeqCst) == 0,
        "no probe or allocation calls"
    );
    assert!(
        fixture.process.0.load(Ordering::SeqCst) == 0,
        "no process calls"
    );
    assert!(fixture.host.load(Ordering::SeqCst) == 0, "no host calls");
    assert!(
        fixture.exclusion.count.load(Ordering::SeqCst) == 0,
        "no exclusion calls"
    );
}

#[test]
fn cloned_runner_host_returns_supplied_pid() {
    let fixture = fixture();
    assert!(
        fixture.host.load(Ordering::SeqCst) == 0,
        "no construction calls"
    );
    let cloned = fixture.inputs.clone();
    let got = cloned.runner_host.self_pid();
    assert!(matches!(got, Ok(4242)), "supplied pid");
    assert!(fixture.host.load(Ordering::SeqCst) == 1, "one host call");
    assert!(fixture.other.load(Ordering::SeqCst) == 0, "no other calls");
    assert!(
        fixture.process.0.load(Ordering::SeqCst) == 0,
        "no process calls"
    );
    assert!(
        fixture.exclusion.count.load(Ordering::SeqCst) == 0,
        "no exclusion calls"
    );
}

#[test]
fn cloned_exclusion_forwards_exact_inputs_and_outcome() {
    use wefton_execution_ports::process::{StatusExcludeOutcome, StatusExcludeSkipReason};
    let fixture = fixture();
    assert!(
        fixture.exclusion.count.load(Ordering::SeqCst) == 0,
        "no construction calls"
    );
    let cloned = fixture.inputs.clone();
    let got = cloned.status_exclusion.exclude_from_status(
        std::path::Path::new("/fixture/repo"),
        ".fixture-data/",
        &wefton_foundation::git_repo::GitRepo::wefton_made(),
    );
    let want = StatusExcludeOutcome::Skipped {
        reason: StatusExcludeSkipReason::PathIdentityUnconfirmed,
    };
    assert!(got == want, "exact exclusion outcome");
    let seen = fixture
        .exclusion
        .seen
        .lock()
        .ok()
        .and_then(|value| value.clone());
    assert!(
        seen == Some(("/fixture/repo".into(), ".fixture-data/".into())),
        "exact exclusion inputs"
    );
    assert!(
        fixture.exclusion.count.load(Ordering::SeqCst) == 1,
        "one exclusion call"
    );
    assert!(fixture.other.load(Ordering::SeqCst) == 0, "no other calls");
    assert!(
        fixture.process.0.load(Ordering::SeqCst) == 0,
        "no process calls"
    );
    assert!(fixture.host.load(Ordering::SeqCst) == 0, "no host calls");
}

use wefton_contracts::platform_policy_records as policy;
use wefton_contracts::platform_records as pr;
use wefton_contracts::platform_recovery_records as recovery;
use wefton_contracts::platform_tree_records as tree;
use wefton_contracts::turn_contract as turn;
use wefton_execution_ports::clock::ClockPort;
use wefton_execution_ports::isolation_backend::{self as ib, IsolationBackend};
use wefton_execution_ports::process;
use wefton_execution_ports::{http, platform, runner_host, transport};

struct DefaultBackend(Fake);

impl IsolationBackend for DefaultBackend {
    fn engine_command(
        &self,
        argv: &[String],
        timeout: Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        self.0.engine_command(argv, timeout)
    }
    fn probe(
        &self,
        request: &pr::BackendProbeRequest,
    ) -> Result<pr::BackendProbeResult, WeftonError> {
        self.0.probe(request)
    }
    fn spawn(&self, request: &pr::BackendSpawnRequest) -> pr::BackendLaunchResult {
        self.0.spawn(request)
    }
    fn network_apply(
        &self,
        request: &pr::NetworkApplyRequest,
    ) -> Result<ib::NetworkApplyResult, WeftonError> {
        self.0.network_apply(request)
    }
    fn exec_bounded(
        &self,
        request: &pr::BoundedExecRequest,
    ) -> Result<ib::BoundedExecResult, WeftonError> {
        self.0.exec_bounded(request)
    }
}

struct DefaultClock(Fake);

impl ClockPort for DefaultClock {
    fn now(&self) -> std::time::SystemTime {
        self.0.now()
    }
    fn sleep(&self, ms: u64) {
        self.0.sleep(ms);
    }
    fn reconcile_clock(
        &self,
        clock: &policy::OperationClock,
    ) -> Result<policy::ClockReconcileResult, WeftonError> {
        self.0.reconcile_clock(clock)
    }
}

fn check_request() -> ib::CheckExecutionRequest {
    ib::CheckExecutionRequest {
        project_id: "project-fixture".into(),
        space_id: "space-fixture".into(),
        task_id: "task-fixture".into(),
        run_id: "run-fixture".into(),
        limits: None,
        check_limits: None,
        kind: ib::CheckSandboxKind::Native,
        sandbox: JsonValue::Null,
        copy_path: "/fixture/copy".into(),
        cwd: ".".into(),
        argv: vec!["fixture".into()],
        work_read_write: false,
        deadline: pr::PlatformDeadline {
            operation_id: "fixture".into(),
            phase: "check".into(),
            remaining_ms: 100,
            absolute_not_after_utc: None,
            clock_evidence: pr::ClockEvidence::Unconfirmed,
        },
        cancel_ref: None,
        output_cap_bytes: 64,
        cancel_slice_ms: 10,
        cleanup_timeout: Duration::from_millis(10),
    }
}

#[test]
fn overridden_backend_refusals_control() {
    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let backend = Fake(calls.clone());
    let clock = Fake(calls.clone());
    let cancel = || {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(false)
    };
    let mut output = |_: bool, _: &[u8]| {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    };
    assert!(
        matches!(
            backend.engine_command_tail(&["fixture".into()], Duration::ZERO, 64),
            Err(e) if e == refusal()
        ),
        "overridden tail refusal"
    );
    assert!(
        matches!(
            backend.run_check(&check_request(), &clock, &cancel, &mut output),
            Err(e) if e == refusal()
        ),
        "overridden check refusal"
    );
    assert!(
        calls.load(Ordering::SeqCst) == 2,
        "only overridden backend calls"
    );
}

#[test]
fn default_engine_command_tail_refuses_without_effects() {
    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let backend = DefaultBackend(Fake(calls.clone()));
    let want = WeftonError {
        code: ErrorCode::Unsupported,
        message: "engine command tail unavailable".into(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("engine_command_tail_unavailable".into()),
        )]),
    };
    assert!(
        matches!(
            backend.engine_command_tail(&["fixture".into()], Duration::ZERO, 64),
            Err(e) if e == want
        ),
        "exact tail refusal"
    );
    assert!(calls.load(Ordering::SeqCst) == 0, "no backend effects");
}

#[test]
fn default_run_check_refuses_without_effects() {
    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let backend = DefaultBackend(Fake(calls.clone()));
    let clock = Fake(calls.clone());
    let cancel = || {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(false)
    };
    let mut output = |_: bool, _: &[u8]| {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    };
    let want = WeftonError {
        code: ErrorCode::Unsupported,
        message: "sandboxed verification requires a disposable copy".into(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("sandbox_unavailable".into()),
        )]),
    };
    assert!(
        matches!(
            backend.run_check(&check_request(), &clock, &cancel, &mut output),
            Err(e) if e == want
        ),
        "exact check refusal"
    );
    assert!(
        calls.load(Ordering::SeqCst) == 0,
        "no backend, clock or callback effects"
    );
}

#[test]
fn default_elapsed_origin_is_monotonic() {
    let clock = DefaultClock(Fake(std::sync::Arc::new(AtomicUsize::new(0))));
    let elapsed = clock.elapsed_origin();
    let first = elapsed();
    let second = elapsed();
    assert!(second >= first, "elapsed readings do not decrease");
}
