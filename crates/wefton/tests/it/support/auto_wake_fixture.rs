use crate::app_entry;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::platform_records::*;
use wefton_contracts::platform_tree_records::*;
use wefton_contracts::turn_contract as tc;
use wefton_execution_ports::isolation_backend::{
    BoundedExecResult, IsolationBackend, NetworkApplyResult, RetainedBackend,
    RetainedBackendFactory,
};
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_execution_ports::transport::{
    RetainedRuntimeBinding, RuntimeOpenRequest, TransportPort,
};
use wefton_feature_ports::compose::ServiceHandles;
use wefton_feature_ports::isolation::RetainedLaunchOwner;
use wefton_feature_ports::sessions::{SessionHostRequest, SessionService};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::compose::StateInputs;
use wefton_state_ports::store::{InsertRecord, StorePort};

pub const PROJECT: &str = "project_11111111111111111111111111111111";
pub const RUNTIME: &str = "openai.codex";

type Map = BTreeMap<String, JsonValue>;

fn text(v: &str) -> JsonValue {
    JsonValue::String(v.into())
}
fn num(v: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(v))
}
fn refused(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "fixture".into(),
        details: [("reason".to_string(), text(reason))].into_iter().collect(),
    }
}

static SERIAL: Mutex<()> = Mutex::new(());
static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();

#[derive(Default)]
pub struct Shared {
    pub opens: AtomicUsize,
    pub sends: AtomicUsize,
    pub sent_agents: Mutex<Vec<String>>,
    pub sent_messages: Mutex<Vec<String>>,
    pub events: Mutex<Vec<String>>,
    pub clock_sleeps: Mutex<Vec<u64>>,
}
pub fn shared() -> Arc<Shared> {
    SHARED.get_or_init(Default::default).clone()
}
impl Shared {
    fn event(&self, name: &str) {
        self.events.lock().unwrap().push(name.into());
    }
    fn reset(&self) {
        self.opens.store(0, Ordering::SeqCst);
        self.sends.store(0, Ordering::SeqCst);
        self.sent_agents.lock().unwrap().clear();
        self.sent_messages.lock().unwrap().clear();
        self.events.lock().unwrap().clear();
        self.clock_sleeps.lock().unwrap().clear();
    }
}

struct RecordingClock {
    shared: Arc<Shared>,
    elapsed_ms: Arc<AtomicU64>,
    base: SystemTime,
    native: wefton_process::clock::NativeClock,
}

impl wefton_execution_ports::clock::ClockPort for RecordingClock {
    fn now(&self) -> SystemTime {
        self.base + Duration::from_millis(self.elapsed_ms.load(Ordering::SeqCst))
    }
    fn sleep(&self, ms: u64) {
        self.shared.clock_sleeps.lock().unwrap().push(ms);
        self.elapsed_ms.fetch_add(ms, Ordering::SeqCst);
    }
    fn elapsed_origin(&self) -> Box<dyn Fn() -> Duration + Send + Sync> {
        // Same injected clock as now()/sleep(): real time passing (or a
        // busy host) must not move the idle deadline; only recorded
        // sleeps advance it. The trait default would use a real Instant.
        let counter = self.elapsed_ms.clone();
        let start = counter.load(Ordering::SeqCst);
        Box::new(move || {
            Duration::from_millis(counter.load(Ordering::SeqCst).saturating_sub(start))
        })
    }
    fn reconcile_clock(
        &self,
        clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        wefton_execution_ports::clock::ClockPort::reconcile_clock(&self.native, clock)
    }
    fn boot_identity(&self) -> Result<String, WeftonError> {
        wefton_execution_ports::clock::ClockPort::boot_identity(&self.native)
    }
    fn paired_sample(&self) -> Result<wefton_execution_ports::clock::PairedSample, WeftonError> {
        wefton_execution_ports::clock::ClockPort::paired_sample(&self.native)
    }
    fn deadline_after(&self, remaining: Duration) -> Option<std::time::Instant> {
        wefton_execution_ports::clock::ClockPort::deadline_after(&self.native, remaining)
    }
    fn boot_clock_evidence(
        &self,
        operation_id: &str,
    ) -> Result<
        (
            String,
            SystemTime,
            u64,
            u64,
            wefton_contracts::platform_records::ClockEvidence,
        ),
        WeftonError,
    > {
        wefton_execution_ports::clock::ClockPort::boot_clock_evidence(&self.native, operation_id)
    }
}

#[test]
fn recording_clock_elapsed_origin_tracks_fake_sleep() {
    use wefton_execution_ports::clock::ClockPort as _;
    let clock = RecordingClock {
        shared: Arc::new(Shared::default()),
        elapsed_ms: Arc::new(AtomicU64::new(0)),
        base: SystemTime::UNIX_EPOCH,
        native: wefton_process::clock::NativeClock,
    };
    let elapsed = clock.elapsed_origin();
    clock.sleep(1500);
    assert_eq!(
        elapsed(),
        Duration::from_millis(1500),
        "elapsed_origin must advance with fake sleep, not real time"
    );
    assert_eq!(
        clock.now(),
        SystemTime::UNIX_EPOCH + Duration::from_millis(1500)
    );
}

#[derive(Default)]
pub struct LiveSet {
    next_pid: AtomicU64,
    live: Mutex<BTreeMap<u32, LiveInfo>>,
    spawns: Mutex<Vec<SpawnedCall>>,
    fail_agents: Mutex<BTreeSet<String>>,
    fail_text: Mutex<BTreeMap<String, String>>,
    taking: Mutex<Option<Arc<dyn wefton_state_ports::store::StatePorts>>>,
    pub uncertain_mode: AtomicUsize,
    pub uncertain_attempts: AtomicUsize,
    uncertain_handle: Mutex<Option<ChildHandle>>,
}
pub struct LiveInfo {
    pub agent: String,
    pub exit_code: i32,
    pub started_at: std::time::SystemTime,
}
#[derive(Clone, Debug)]
pub struct SpawnedCall {
    pub agent: String,
    pub run_id: String,
    pub project: String,
    pub write: bool,
}
static LIVE: OnceLock<Arc<LiveSet>> = OnceLock::new();
pub fn live() -> Arc<LiveSet> {
    LIVE.get_or_init(Default::default).clone()
}
impl LiveSet {
    fn reset(&self) {
        self.next_pid.store(10000, Ordering::SeqCst);
        self.live.lock().unwrap().clear();
        self.spawns.lock().unwrap().clear();
        self.fail_agents.lock().unwrap().clear();
        self.fail_text.lock().unwrap().clear();
        *self.taking.lock().unwrap() = None;
        self.uncertain_mode.store(0, Ordering::SeqCst);
        self.uncertain_attempts.store(0, Ordering::SeqCst);
        *self.uncertain_handle.lock().unwrap() = None;
    }
    /// A failing child first takes its queued messages (QUEUED -> ROUTED),
    /// the way a real turn does before its process fails.
    pub fn take_before_failing(&self, state: Arc<dyn wefton_state_ports::store::StatePorts>) {
        *self.taking.lock().unwrap() = Some(state);
    }
    fn take_messages(&self, agent: &str) {
        let Some(state) = self.taking.lock().unwrap().clone() else {
            return;
        };
        let store = state.project_store(PROJECT).unwrap();
        let queued = store
            .list("messages", &|row| {
                row.fields.get("to") == Some(&text(agent))
                    && row.fields.get("delivery_state") == Some(&text("QUEUED"))
            })
            .unwrap();
        for row in queued {
            store
                .update("messages", &row.id, Some(row.version), &mut |current| {
                    current
                        .fields
                        .insert("delivery_state".into(), text("ROUTED"));
                    Ok(Some(current.clone()))
                })
                .unwrap();
        }
    }
    pub fn fail_agent(&self, agent: &str) {
        self.fail_agents.lock().unwrap().insert(agent.into());
    }
    pub fn recover_agent(&self, agent: &str) {
        self.fail_agents.lock().unwrap().remove(agent);
    }
    pub fn fail_agent_with(&self, agent: &str, stderr: String) {
        self.fail_agents.lock().unwrap().insert(agent.into());
        self.fail_text.lock().unwrap().insert(agent.into(), stderr);
    }
    fn fail_stderr(&self, agent: &str) -> String {
        self.fail_text
            .lock()
            .unwrap()
            .get(agent)
            .cloned()
            .unwrap_or_else(|| "error: forced wake failure / 強制喚醒失敗\n".to_string())
    }
    pub fn spawn_calls(&self) -> Vec<SpawnedCall> {
        self.spawns.lock().unwrap().clone()
    }
    fn alloc(&self, agent: String, exit_code: i32) -> (u32, std::time::SystemTime) {
        let pid = self.next_pid.fetch_add(1, Ordering::SeqCst) as u32;
        let started_at = std::time::SystemTime::now();
        self.live.lock().unwrap().insert(
            pid,
            LiveInfo {
                agent,
                exit_code,
                started_at,
            },
        );
        (pid, started_at)
    }
    fn exit_code(&self, pid: u32) -> Option<i32> {
        self.live
            .lock()
            .unwrap()
            .remove(&pid)
            .map(|info| info.exit_code)
    }
    pub fn is_live(&self, pid: u32) -> bool {
        self.live.lock().unwrap().contains_key(&pid)
    }
    pub fn live_pids(&self) -> Vec<u32> {
        self.live.lock().unwrap().keys().cloned().collect()
    }
    fn started_at(&self, pid: u32) -> Option<std::time::SystemTime> {
        self.live
            .lock()
            .unwrap()
            .get(&pid)
            .map(|info| info.started_at)
    }
}

pub struct FakeProbe;
impl wefton_execution_ports::process::LocalProbePort for FakeProbe {
    fn probe_local_executable(
        &self,
        _: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<wefton_execution_ports::process::LocalProbeResult, WeftonError> {
        Ok(wefton_execution_ports::process::LocalProbeResult {
            name: "openai.codex".into(),
            found: true,
            path: None,
            version: Some("codex-cli 0.180.0".into()),
            help_flags_observed: Vec::new(),
            status: wefton_execution_ports::process::LocalProbeStatus::PresentUnverified,
            note: String::new(),
            reason: None,
        })
    }
    fn is_pid_alive(&self, pid: u32) -> Result<bool, WeftonError> {
        Ok(live().is_live(pid))
    }
}

struct StubTransport {
    shared: Arc<Shared>,
    binding: Mutex<Option<RetainedRuntimeBinding>>,
    release: Arc<wefton_artifacts::native_version::RunUseLeaseRelease>,
}
impl TransportPort for StubTransport {
    fn runtime_id(&self) -> Option<&str> {
        Some(RUNTIME)
    }
    fn open_runtime(&self, request: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        *self.binding.lock().unwrap() = request.retained_backend.clone();
        let count = self.shared.opens.fetch_add(1, Ordering::SeqCst);
        self.shared.event("open");
        Ok(if count == 0 {
            "fixture-runtime-session".into()
        } else {
            format!("fixture-runtime-session-{count}")
        })
    }
    fn resume_runtime(
        &self,
        id: &str,
        request: &RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        *self.binding.lock().unwrap() = request.retained_backend.clone();
        Ok(id.into())
    }
    fn send_turn(
        &self,
        _: &tc::TurnRequest,
        _: &mut dyn FnMut(tc::TurnEvent),
    ) -> Result<tc::TurnResult, WeftonError> {
        Err(refused("unguarded_send_is_unused"))
    }
    fn send_turn_with_acceptance(
        &self,
        request: &tc::TurnRequest,
        on_accept: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
        on_event: &mut dyn FnMut(tc::TurnEvent),
    ) -> Result<tc::TurnResult, WeftonError> {
        self.shared.sends.fetch_add(1, Ordering::SeqCst);
        self.shared.event("send");
        self.shared
            .sent_agents
            .lock()
            .unwrap()
            .push(request.agent_id.clone());
        self.shared
            .sent_messages
            .lock()
            .unwrap()
            .push(request.message_id.clone());
        on_accept("runtime-turn")?;
        on_event(tc::TurnEvent {
            turn_id: request.turn_id.clone(),
            runtime_session_id: request.runtime_session_id.clone(),
            request_message_ids: vec![request.message_id.clone()],
            observed_at: UNIX_EPOCH,
            event: tc::TurnEventKind::Completed {
                reply: "fixture reply".into(),
            },
        });
        Ok(tc::TurnResult {
            failure_class: None,
            failure_detail: None,
            failure_retry_after_ms: None,
            quota_windows: Vec::new(),
            refusals: Vec::new(),
            ok: true,
            status: tc::TurnStatus::Completed,
            reply: Some("fixture reply".into()),
            reason: None,
            turn_id: request.turn_id.clone(),
            runtime_session_id: request.runtime_session_id.clone(),
            request_message_ids: vec![request.message_id.clone()],
            addressed_message_ids: vec![request.message_id.clone()],
            duration_ms: 1,
            exit_code: Some(0),
            os_error_code: None,
            cleanup: tc::CleanupStatus::VerifiedStopped,
            usage: None,
        })
    }
    fn steer(
        &self,
        _: &wefton_contracts::steer::SteerRequest,
    ) -> Result<wefton_contracts::steer::SteerOutcome, WeftonError> {
        Err(refused("steer_is_unused"))
    }
    fn interrupt(&self, _: &tc::CancellationRequest) -> Result<tc::TurnResult, WeftonError> {
        Err(refused("interrupt_is_unused"))
    }
    fn drain(&self, request: &tc::CloseRequest) -> tc::CloseResult {
        use wefton_contracts::platform_tree_records::TreeCloseResult;
        self.shared.event("drain");
        if let Some(bound) = self.binding.lock().unwrap().take() {
            let tree = &bound.started().tree;
            let proof = TreeCloseResult {
                interface_revision: tree.interface_revision.clone(),
                schema_version: tree.schema_version,
                request_id: tree.request_id.clone(),
                scope: tree.scope.clone(),
                reason_code: "fixture_close".into(),
                status: wefton_contracts::platform_tree_records::TreeCloseStatus::VerifiedDead,
                tree_id: tree.tree_id.clone(),
                verified_scopes: vec![tree.supervision_ref.clone()],
                unconfirmed_scopes: vec![],
                exit_code: None,
                signal: None,
                pending_operation_id: None,
            };
            assert!((self.release)(&bound.request().lease, tree, &proof).unwrap());
        }
        tc::CloseResult {
            runtime_session_id: request.runtime_session_id.clone(),
            cleanup: tc::CleanupStatus::VerifiedStopped,
            reason: None,
        }
    }
}

fn tree_for(
    request_id: &str,
    scope: &PlatformScope,
    pid: u32,
    owner_epoch: u64,
    launch_version_ref: &str,
) -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: request_id.into(),
        scope: scope.clone(),
        reason_code: "wake-fixture".into(),
        tree_id: format!("tree-{pid}"),
        work_identity_ref: "w".into(),
        owner_epoch,
        boot_identity: "boot".into(),
        root_pid: pid,
        root_start_identity: "start".into(),
        supervision_ref: "scope".into(),
        supervision_mechanism: SupervisionMechanism::ProcessGroup,
        assignment_status: AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: "proof".into(),
        lifecycle_claim_ref: "claim".into(),
        backend_invocation_id: "invocation".into(),
        launch_version_ref: launch_version_ref.into(),
        created_at: UNIX_EPOCH,
        last_verified_at: UNIX_EPOCH,
    }
}

fn argv_value(argv: &[String], flag: &str) -> Option<String> {
    argv.windows(2)
        .find(|pair| pair[0] == flag)
        .map(|pair| pair[1].clone())
}

struct FakeWakeProcess(Arc<ServiceHandles>);
impl ProcessPort for FakeWakeProcess {
    fn spawn_owned(
        &self,
        request: &ProcessSpawnRequest,
    ) -> wefton_execution_ports::process::SpawnOutcome {
        use wefton_execution_ports::process::{SpawnOutcome, SpawnReconcileToken};
        let live = live();
        if live.uncertain_mode.load(Ordering::SeqCst) == 0 {
            return match self.spawn(request) {
                Ok(handle) => SpawnOutcome::Started(handle),
                Err(error) => SpawnOutcome::Refused(error),
            };
        }
        live.uncertain_attempts.fetch_add(1, Ordering::SeqCst);
        let (pid, _) = live.alloc("uncertain".into(), 0);
        *live.uncertain_handle.lock().unwrap() = Some(ChildHandle {
            tree: tree_for(
                &request.deadline.operation_id,
                &request_scope(),
                pid,
                1,
                "uncertain",
            ),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(std::io::empty()),
            stderr: Box::new(std::io::empty()),
        });
        SpawnOutcome::Uncertain {
            token: SpawnReconcileToken("owner-token".into()),
            root_pid: Some(pid),
        }
    }
    fn reconcile_uncertain(
        &self,
        token: &wefton_execution_ports::process::SpawnReconcileToken,
    ) -> Result<wefton_execution_ports::process::Reconciled, WeftonError> {
        use wefton_execution_ports::process::Reconciled;
        assert_eq!(token.0, "owner-token");
        match live().uncertain_mode.load(Ordering::SeqCst) {
            2 => Ok(Reconciled::ClosedAbsent("closed".into())),
            3 => Ok(Reconciled::Adopted(
                live().uncertain_handle.lock().unwrap().take().unwrap(),
            )),
            _ => Ok(Reconciled::StillPending),
        }
    }
    fn wait_exit(
        &self,
        tree: &ProcessTreeIdentity,
        _: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        // A fake resident daemon exits only when the test's stop ends it.
        let daemon_alive = live()
            .live
            .lock()
            .unwrap()
            .get(&tree.root_pid)
            .is_some_and(|info| info.agent == "daemon");
        if daemon_alive {
            std::thread::sleep(Duration::from_millis(5));
            return Ok(None);
        }
        match live().exit_code(tree.root_pid) {
            Some(code) => {
                std::thread::sleep(Duration::from_millis(300));
                Ok(Some(ChildExit {
                    exit_code: Some(code),
                    signal: None,
                }))
            }
            None => Ok(Some(ChildExit {
                exit_code: Some(0),
                signal: None,
            })),
        }
    }
    fn spawn_detached(
        &self,
        request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        let (pid, _) = live().alloc("daemon".into(), 0);
        Ok(tree_for(
            &request.deadline.operation_id,
            &request_scope(),
            pid,
            1,
            "daemon",
        ))
    }
    fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        let agent = argv_value(&request.argv, "--agent").unwrap_or_default();
        let project = argv_value(&request.argv, "--project").unwrap_or_default();
        let actor = argv_value(&request.argv, "--actor").unwrap_or_default();
        let run_id = argv_value(&request.argv, "--run-id").unwrap_or_default();
        let dispatch_id = argv_value(&request.argv, "--dispatch");
        let write = request.argv.iter().any(|arg| arg == "--write");
        live().spawns.lock().unwrap().push(SpawnedCall {
            agent: agent.clone(),
            run_id: run_id.clone(),
            project: project.clone(),
            write,
        });
        let fail = live().fail_agents.lock().unwrap().contains(&agent);
        let (body, failure, code) = if fail {
            // A child that took its message sent a turn; one that did not was
            // refused before any send and says so with its exit code.
            let code = if live().taking.lock().unwrap().is_some() {
                1
            } else {
                i32::from(wefton_feature_ports::turn_end::NOT_SENT_EXIT)
            };
            live().take_messages(&agent);
            ("".to_string(), live().fail_stderr(&agent), code)
        } else {
            let request = SessionHostRequest {
                agent: agent.clone(),
                project: Some(project),
                write,
                actor: if actor.is_empty() { None } else { Some(actor) },
                model: None,
                effort: None,
                poll_ms: None,
                max_hops: None,
                idle_exit_ms: None,
                instructions: None,
                no_instructions: false,
                once: true,
                fresh: false,
                context: None,
                ignore_quota: false,
                operation_budget_ms: Some(60_000),
                run_id: if run_id.is_empty() {
                    None
                } else {
                    Some(run_id)
                },
                data_dir: None,
            };
            let outcome = match dispatch_id {
                Some(id) => self.0.run_host_dispatch(&request, &id),
                None => self.0.run_host(&request),
            };
            match outcome {
                Ok(_) => ("wake child turn settled\n".to_string(), String::new(), 0),
                Err(error) => {
                    eprintln!(
                        "WAKE-CHILD-ERROR agent={agent} code={:?} message={} details={:?}",
                        error.code, error.message, error.details
                    );
                    (
                        format!("wake child failed: {}\n", error.message),
                        format!("error: {}\n", error.message),
                        1,
                    )
                }
            }
        };
        let (pid, _) = live().alloc(agent, code);
        Ok(ChildHandle {
            tree: tree_for("wake-child", &request_scope(), pid, 1, "wake"),
            stdin: Box::new(Vec::<u8>::new()),
            stdout: Box::new(std::io::Cursor::new(body.into_bytes())),
            stderr: Box::new(std::io::Cursor::new(failure.into_bytes())),
        })
    }
    fn check_fresh_identity(
        &self,
        _: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        Err(refused("check_fresh_identity_unused"))
    }
    fn sample_activity(
        &self,
        _: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(refused("sample_activity_unused"))
    }
    fn close_tree(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        live().exit_code(request.tree.root_pid);
        Err(refused("close_tree_unused"))
    }
    fn cancellation_requested(&self, _: &str) -> Result<bool, WeftonError> {
        Ok(false)
    }
    fn with_launch_cancellation(
        &self,
        _: &str,
        _: Arc<std::sync::atomic::AtomicBool>,
    ) -> Option<Arc<dyn ProcessPort>> {
        Some(Arc::new(FakeWakeProcess(self.0.clone())))
    }
}

fn request_scope() -> PlatformScope {
    PlatformScope {
        os: "test".into(),
        user_identity: "user".into(),
        data_dir_identity: "/fixture".into(),
        project_id: Some(PROJECT.into()),
    }
}

struct Backend(Arc<Shared>);
impl IsolationBackend for Backend {
    fn engine_command(
        &self,
        _: &[String],
        _: Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        Err(refused("fixture"))
    }
    fn probe(&self, r: &BackendProbeRequest) -> Result<BackendProbeResult, WeftonError> {
        let mut capabilities = Vec::new();
        if r.required_capabilities
            .iter()
            .any(|name| name == "host.mountinfo")
        {
            let table = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
            if !table.trim().is_empty() {
                capabilities.push(
                    wefton_contracts::platform_records::EnforcementCapabilityEvidence {
                        name: "host.mountinfo".into(),
                        level:
                            wefton_contracts::platform_records::EnforcementCapabilityLevel::Native,
                        evidence_ref: table,
                        preserved_gpu_semantics: Vec::new(),
                    },
                );
            }
        }
        Ok(BackendProbeResult {
            interface_revision: r.interface_revision.clone(),
            schema_version: r.schema_version,
            request_id: r.request_id.clone(),
            scope: r.scope.clone(),
            reason_code: r.reason_code.clone(),
            status: BackendProbeStatus::Supported,
            backend_id: "bubblewrap".into(),
            observed_integration: None,
            os_version: None,
            interactive_session: InteractiveSessionStatus::Absent,
            capabilities,
            observed_at: UNIX_EPOCH,
            fix_keys: Vec::new(),
        })
    }
    fn spawn(&self, request: &BackendSpawnRequest) -> BackendLaunchResult {
        self.0.event("spawn");
        BackendLaunchResult::Started(Box::new(started_tree(request)))
    }
    fn network_apply(&self, _: &NetworkApplyRequest) -> Result<NetworkApplyResult, WeftonError> {
        Err(refused("fixture"))
    }
    fn exec_bounded(&self, _: &BoundedExecRequest) -> Result<BoundedExecResult, WeftonError> {
        Err(refused("fixture"))
    }
}
impl RetainedBackend for Backend {
    fn stop(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity) -> Result<(), WeftonError> {
        self.0.event("stop");
        Ok(())
    }
    fn take_stdio(
        &self,
        _: &BackendSpawnRequest,
        _: &ProcessTreeIdentity,
        _: &[String],
    ) -> Result<ChildHandle, WeftonError> {
        Err(refused("fixture"))
    }
    fn close(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity) -> Result<(), WeftonError> {
        self.0.event("close");
        Ok(())
    }
}
struct Factory(Arc<Shared>);
impl RetainedBackendFactory for Factory {
    fn bind(
        &self,
        _: &BackendSpawnRequest,
        _: Arc<dyn RetainedLaunchOwner>,
        _: Arc<dyn ProcessPort>,
    ) -> Result<Arc<dyn RetainedBackend>, WeftonError> {
        self.0.event("bind");
        Ok(Arc::new(Backend(self.0.clone())))
    }
}

fn started_tree(request: &BackendSpawnRequest) -> StartedTree {
    StartedTree {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        reason_code: "fixture".into(),
        work: request.work.clone(),
        tree: tree_for(
            &request.request_id,
            &request.scope,
            42,
            request.work.owner_epoch,
            &request.lease.version_identity_ref,
        ),
        selected_version: request.version.clone(),
        effective_policy_revision: request.policy.policy_revision,
        stdio_refs: vec!["a".into(), "b".into(), "c".into()],
        spawn_control_ref: None,
        spawn_control_availability: SpawnControlAvailability::Unavailable,
        started_at: UNIX_EPOCH,
    }
}

fn reviewed() -> wefton_transports::session_rpc::ReviewedCodexIdentity {
    wefton_transports::session_rpc::ReviewedCodexIdentity {
        binary_hash: "552032945db35e1178632b8b4f6152c3d9ae2a3eae5ed02b72874e3011daf183",
        linux_code_mode_host_hash: "552032945db35e1178632b8b4f6152c3d9ae2a3eae5ed02b72874e3011daf183",
        linux_bwrap_hash: "552032945db35e1178632b8b4f6152c3d9ae2a3eae5ed02b72874e3011daf183",
        linux_rg_hash: "552032945db35e1178632b8b4f6152c3d9ae2a3eae5ed02b72874e3011daf183",
        ..wefton_transports::session_rpc::reviewed_codex_identity()
    }
}

fn execution<const RECORD_CLOCK: bool>(
    services: &Arc<ServiceHandles>,
    context: &wefton_feature_ports::commands::GlobalContext,
    state: &StateInputs,
    runner: Option<&wefton_execution_ports::runner_host::RunnerLaunchSnapshot>,
) -> Result<wefton_cli::compose::ExecutionFactoryOutput, WeftonError> {
    let (mut inputs, receipts) =
        app_entry::execution_inputs::create(services, context, state, runner)?;
    let shared = shared();
    if RECORD_CLOCK {
        inputs.clock = Arc::new(RecordingClock {
            shared: shared.clone(),
            elapsed_ms: Arc::new(AtomicU64::new(0)),
            base: SystemTime::now(),
            native: wefton_process::clock::NativeClock,
        });
    }
    inputs.backend = Arc::new(Backend(shared.clone()));
    inputs.retained_backend = Some(Arc::new(Factory(shared.clone())));
    let release = wefton_artifacts::native_version::run_use_lease_release(
        state.state.clone(),
        services.clone(),
        Arc::new(wefton_artifacts::http_transfer::HttpAdapter),
        inputs.clock.clone(),
    );
    inputs.transports = vec![Arc::new(StubTransport {
        shared,
        binding: Mutex::new(None),
        release,
    })];
    inputs.process = Arc::new(FakeWakeProcess(services.clone()));
    inputs.runner_host = Arc::new(FakeRunnerHost);
    inputs.probe = Arc::new(FakeProbe);
    inputs.runtime_probe_inputs = Arc::new(app_entry::scoped_probe_inputs::ScopedReader::new(
        state.state.clone(),
        inputs.clock.clone(),
        vec![(&reviewed()).into()],
    ));
    Ok((inputs, receipts))
}

fn isolation(
    state: &StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &Arc<ServiceHandles>,
) -> Result<(), WeftonError> {
    use wefton_feature_ports::compose::{BoundService, bind_service};
    let host = wefton_host_state::platform_scope::platform_scope(&state.data_dir)?;
    let probes = Arc::new(app_entry::scoped_probe_inputs::ScopedReader::new(
        state.state.clone(),
        execution.clock.clone(),
        vec![(&reviewed()).into()],
    ));
    let issuer = Arc::new(
        app_entry::version_issuer::VersionIssuer::new(
            state.state.clone(),
            execution.clock.clone(),
            probes,
        )
        .with_test_reviewed(reviewed()),
    );
    let resolver = app_entry::current_policy::ScopedCurrentPolicy::new(state.state.clone(), host)
        .with_issuer(issuer);
    let coordinator = Arc::new(
        wefton_isolation::launch::isolation_coordinator(
            execution.backend.clone(),
            state.state.clone(),
            services.clone(),
            services.clone(),
            services.clone(),
            services.clone(),
            services.clone(),
        )
        .with_current_policy(Arc::new(resolver)),
    );
    bind_service(services, BoundService::Isolation(coordinator.clone()))?;
    bind_service(services, BoundService::Authorization(coordinator))
}

fn remove_tree(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut stack = vec![path.to_path_buf()];
        while let Some(cur) = stack.pop() {
            let Ok(meta) = std::fs::symlink_metadata(&cur) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                let _ = std::fs::set_permissions(&cur, std::fs::Permissions::from_mode(0o755));
                if let Ok(rd) = std::fs::read_dir(&cur) {
                    for e in rd.flatten() {
                        stack.push(e.path());
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(path);
}

pub struct Install {
    pub root: PathBuf,
    pub repo: PathBuf,
    pub set: wefton_cli::compose::ServiceSet,
    pub _temp: tempfile::TempDir,
    _reviewed: crate::app_entry_tests::ReviewedOverride,
    pub binary: PathBuf,
    pub _serial: std::sync::MutexGuard<'static, ()>,
}
impl Drop for Install {
    fn drop(&mut self) {
        remove_tree(&self.root);
        let _ = std::fs::remove_dir_all(self._temp.path());
    }
}

pub fn install() -> Install {
    install_inner(execution::<false>)
}

pub fn install_recording_clock() -> Install {
    install_inner(execution::<true>)
}

fn install_inner(execution: app_entry::n01_compose::ExecutionFactory) -> Install {
    let serial = SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    shared().reset();
    live().reset();

    let temp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(temp.path())
        .unwrap()
        .join("wake dir 空");
    std::fs::create_dir_all(&root).unwrap();
    // Both clock variants launch the same synthetic signed-in Codex.
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let dir =
            wefton_isolation_backends::login_holder::ensure_private_dir(&root, RUNTIME).unwrap();
        std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(dir.join("auth.json"))
            .unwrap()
            .write_all(b"{}")
            .unwrap();
    }
    let reviewed_override = crate::app_entry_tests::ReviewedOverride::bind(&root, reviewed());
    eprintln!("AUTO-WAKE-DATA-DIR={}", root.display());
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    super::git_repo::init_git_repo_with_commit(&repo);
    std::fs::create_dir(root.join("locks")).unwrap();
    std::fs::write(root.join("sandbox.json"), r#"{"kind":"container","runtime":"bubblewrap","backend":"bubblewrap","executable":"/usr/bin/bwrap","image":"name:tag","network":"none"}"#).unwrap();
    let engine = root.join("bwrap");
    std::fs::write(&engine, b"").unwrap();
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: root.clone(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let factories = app_entry::n01_compose::factories_with(execution, isolation);
    let set = match wefton_cli::compose::compose(&factories, &context, None) {
        Ok(set) => set,
        Err(error) => panic!("compose: {:?}", error.cause),
    };
    let (state, _) = {
        let inputs = set.state_inputs().unwrap();
        (inputs.state.clone(), ())
    };
    let sandbox: Map = [
        ("runtime".into(), text("bubblewrap")),
        ("executable".into(), text(engine.to_str().unwrap())),
        ("image".into(), text("name:tag")),
        ("network".into(), text("none")),
    ]
    .into_iter()
    .collect();
    let disk_limits = JsonValue::Object(
        [
            (
                "disk_floor_gb".into(),
                JsonValue::Number(JsonNumber::Float(1e-9)),
            ),
            (
                "disk_warn_gb".into(),
                JsonValue::Number(JsonNumber::Float(2e-9)),
            ),
            (
                "disk_floor_percent".into(),
                JsonValue::Number(JsonNumber::Float(1e-12)),
            ),
            (
                "disk_warn_percent".into(),
                JsonValue::Number(JsonNumber::Float(2e-12)),
            ),
        ]
        .into_iter()
        .collect(),
    );
    let limits = JsonValue::Object([("retention".into(), disk_limits)].into_iter().collect());
    state
        .store()
        .insert(
            "projects",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [
                    ("name".into(), text("project")),
                    ("openedBy".into(), text("human:test")),
                    ("repo".into(), text(repo.to_str().unwrap())),
                    (
                        "policy".into(),
                        JsonValue::Object(
                            [
                                ("sandbox".into(), JsonValue::Object(sandbox)),
                                ("limits".into(), limits),
                            ]
                            .into_iter()
                            .collect(),
                        ),
                    ),
                    ("policyRevision".into(), num(1)),
                    ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    state
        .store()
        .insert(
            "effect-authorization",
            &InsertRecord {
                id: "current".into(),
                fields: [
                    ("authorizationRevision".into(), num(1)),
                    ("roleGrants".into(), JsonValue::Object(Default::default())),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    let binary = root.join("fake-codex");
    wefton_testkit::exec_fixture::write_executable(&binary, b"#!/bin/sh\necho 0.180.0\n", 0o700)
        .unwrap();
    std::fs::write(
        root.join("codex-code-mode-host"),
        b"#!/bin/sh\necho 0.180.0\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("codex-resources")).unwrap();
    std::fs::write(
        root.join("codex-resources/bwrap"),
        b"#!/bin/sh\necho 0.180.0\n",
    )
    .unwrap();
    std::fs::create_dir_all(root.join("codex-path")).unwrap();
    std::fs::write(root.join("codex-path/rg"), b"#!/bin/sh\necho 0.180.0\n").unwrap();
    let clock = wefton_process::clock::NativeClock;
    let setup_ports = app_entry::host_probe::HostProbePorts {
        probe: Arc::new(FakeProbe),
        isolated: Arc::new(app_entry::runtime_test_support::ViaProbe(Arc::new(
            FakeProbe,
        ))),
        list: app_entry::runtime_test_support::list_inputs(
            app_entry::runtime_test_support::floor_for(&[reviewed()]),
            &app_entry::runtime_test_support::TestKeys::new(),
            Arc::new(app_entry::runtime_test_support::FakeFetch::default()),
        ),
        data_dir_identity: root.to_string_lossy().into_owned(),
        registry: vec![(&reviewed()).into()],
        timeout: Duration::from_secs(10),
    };
    let argv = vec![
        "--runtime-binary".to_string(),
        binary.to_str().unwrap().to_string(),
    ];
    let (report, _) = app_entry::host_probe::run_host_probe(
        &argv,
        Some(&setup_ports),
        state.as_ref(),
        &clock,
        Some("human:test"),
        None,
    )
    .unwrap();
    assert!(
        report.results.iter().all(|result| result.probed),
        "setup probe: {report:?}"
    );
    Install {
        root,
        repo,
        set,
        _temp: temp,
        _reviewed: reviewed_override,
        binary,
        _serial: serial,
    }
}

impl Install {
    pub fn project_store(&self) -> &dyn StorePort {
        self.set
            .state_inputs()
            .unwrap()
            .state
            .project_store(PROJECT)
            .unwrap()
    }
}

#[derive(Clone)]
pub struct ScopedState {
    base: Arc<dyn wefton_state_ports::store::StatePorts>,
    project: String,
}

impl wefton_state_ports::store::StatePorts for ScopedState {
    fn store(&self) -> &dyn StorePort {
        self.base
            .project_store(&self.project)
            .expect("project store validated")
    }
    fn root_store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self.base.root_store()
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.base.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.base.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.base.credentials()
    }
    fn project_store(&self, id: &str) -> Result<&dyn StorePort, WeftonError> {
        self.base.project_store(id)
    }
}

pub fn runner_service(
    install: &Install,
    wake: wefton_agents::runner_svc::wake::WakeConfig,
    holds: Option<Arc<wefton_agents::runner_svc::RunnerHolds>>,
) -> wefton_agents::runner_svc::RunnerService {
    let state_inputs = install.set.state_inputs().unwrap();
    let execution = install.set.execution_inputs().unwrap();
    let scoped = Arc::new(ScopedState {
        base: state_inputs.state.clone(),
        project: PROJECT.into(),
    });
    let sessions: Arc<dyn SessionService> = install.set.handles();
    let mut service = wefton_agents::runner_svc::runner_service(
        scoped,
        execution.backend.clone(),
        sessions,
        execution.clock.clone(),
        execution.probe.clone(),
        execution.runner_host.clone(),
        execution.process.clone(),
    )
    .with_maintenance(Arc::new(|_| Ok(())))
    .with_dispatch_liveness()
    .with_wake(wake);
    if let Some(holds) = holds {
        service = service.with_holds(holds);
    }
    service
}

pub fn wake_config(
    install: &Install,
    max_concurrent: u64,
    max_starts: u64,
) -> wefton_agents::runner_svc::wake::WakeConfig {
    wefton_agents::runner_svc::wake::WakeConfig {
        exe: PathBuf::from("wefton-fixture-exe"),
        cwd: install.root.clone(),
        data_dir: install.root.clone(),
        environment: BTreeMap::new(),
        actor: "human:test".into(),
        max_concurrent,
        per_runtime: Default::default(),
        max_starts_per_round: max_starts,
        memory_floor_mb: Some(0),
        turn_timeout_ms: 30_000,
    }
}

pub fn runner_request() -> wefton_agents::runner_svc::RunnerRequest {
    wefton_agents::runner_svc::RunnerRequest {
        project_id: PROJECT.into(),
        actor: "human:test".into(),
        once: true,
        interval: Some(Duration::from_secs(10)),
        grace: None,
        paused: false,
        restart: None,
    }
}

pub fn stage_review_copy(
    install: &Install,
    reviewer: &str,
    task: &str,
    revision: u64,
) -> JsonValue {
    use wefton_review::review_copy::CreateCopyRequest;
    use wefton_review::review_copy::archive_copy::review_copies_with_git;
    use wefton_review::review_copy::create_review_copy;
    let inputs = install.set.state_inputs().unwrap();
    let execution = install.set.execution_inputs().unwrap();
    std::fs::write(install.repo.join("report.txt"), "worker report").unwrap();
    super::git_repo::init_git_repo_with_commit(&install.repo);
    let owner = review_copies_with_git(
        inputs.state.clone(),
        PROJECT.into(),
        execution.clock.clone(),
        execution.git_run.clone(),
    );
    let copy = create_review_copy(
        &owner,
        &CreateCopyRequest {
            data_dir: install.root.clone(),
            worktree: install.repo.clone(),
            task_id: task.into(),
            reviewer_agent_id: reviewer.into(),
            report_revision: revision,
            max_bytes: 1024 * 1024,
        },
    )
    .expect("review copy stages");
    let source = &copy.isolation.source_identity;
    JsonValue::Object(
        [
            ("reviewerAgentId".into(), text(reviewer)),
            (
                "reportRevision".into(),
                JsonValue::Number(JsonNumber::Unsigned(revision)),
            ),
            ("dir".into(), text(copy.dir.to_str().unwrap())),
            ("rootDir".into(), text(copy.root_dir.to_str().unwrap())),
            ("tmpDir".into(), text(copy.tmp_dir.to_str().unwrap())),
            (
                "isolation".into(),
                JsonValue::Object(
                    [
                        (
                            "source".into(),
                            text(copy.isolation.source.to_str().unwrap()),
                        ),
                        (
                            "sourceIdentity".into(),
                            text(&format!("{}:{}", source.device, source.inode)),
                        ),
                    ]
                    .into(),
                ),
            ),
        ]
        .into(),
    )
}

pub fn insert_agent(
    store: &dyn StorePort,
    repo: &std::path::Path,
    id: &str,
    role: &str,
    extra: &[(&str, JsonValue)],
) {
    let mut fields: Map = [
        ("projectId".into(), text(PROJECT)),
        ("name".into(), text(id)),
        ("runtimePluginId".into(), text(RUNTIME)),
        ("role".into(), text(role)),
        ("status".into(), text("IDLE")),
        ("worktree".into(), text(repo.to_str().unwrap())),
        ("modelId".into(), text("model")),
        ("effort".into(), text("high")),
        // The roster decodes agents strictly: without a model selection
        // and creation time the agent is invisible to sends.
        (
            "modelSelection".into(),
            JsonValue::Object(
                [
                    ("model".into(), text("explicit")),
                    ("effort".into(), text("explicit")),
                ]
                .into_iter()
                .collect(),
            ),
        ),
        ("createdAt".into(), text("2026-01-01T00:00:00.000Z")),
    ]
    .into_iter()
    .collect();
    for (key, value) in extra {
        fields.insert((*key).to_string(), value.clone());
    }
    store
        .insert(
            "agents",
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .unwrap();
}

#[allow(clippy::too_many_arguments)]
pub fn insert_message(
    store: &dyn StorePort,
    id: &str,
    from: &str,
    to: &str,
    kind: &str,
    body: Map,
    seq: u64,
    task_id: Option<&str>,
) {
    let fields: Map = [
        ("schema_version".into(), text("1")),
        ("message_id".into(), text(id)),
        ("project_id".into(), text(PROJECT)),
        ("from".into(), text(from)),
        ("to".into(), text(to)),
        ("type".into(), text(kind)),
        ("body".into(), JsonValue::Object(body)),
        ("idempotency_key".into(), text(&format!("key-{id}"))),
        ("thread_id".into(), JsonValue::Null),
        ("correlation_id".into(), text("corr")),
        ("priority".into(), text("normal")),
        ("response_required".into(), JsonValue::Bool(false)),
        ("contextPolicy".into(), JsonValue::Null),
        ("seq".into(), num(seq)),
        (
            "task_id".into(),
            task_id.map(text).unwrap_or(JsonValue::Null),
        ),
        ("delivery_state".into(), text("QUEUED")),
        ("queued_at".into(), text("2026-01-01T00:00:00.000Z")),
        ("outcome".into(), JsonValue::Null),
    ]
    .into_iter()
    .collect();
    store
        .insert(
            "messages",
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .unwrap();
}

pub fn message_delivery(store: &dyn StorePort, id: &str) -> String {
    store
        .get("messages", id)
        .unwrap()
        .and_then(|row| match row.fields.get("delivery_state") {
            Some(JsonValue::String(state)) => Some(state.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

pub fn run_once(service: &wefton_agents::runner_svc::RunnerService) -> Result<(), WeftonError> {
    wefton_agents::runner_svc::run_runner_once(service, &runner_request())
}

/// Run each automatic retry through the real runner. A round with no
/// start slots exposes the queued state at each deadline.
pub fn exhaust_retries(
    install: &Install,
    service: &wefton_agents::runner_svc::RunnerService,
    agent: &str,
) {
    use wefton_contracts::request::{State, Stop};
    use wefton_feature_ports::request::{load, open};

    let clock = install.set.execution_inputs().unwrap().clock.clone();
    let store = install.project_store();
    let id = open(store, PROJECT, None)
        .unwrap()
        .into_iter()
        .find(|row| row.agent_id == agent)
        .expect("broken turn")
        .id;
    let queue_only = runner_service(install, wake_config(install, 8, 0), None);
    for (i, delay) in [10_000, 60_000, 300_000, 900_000].into_iter().enumerate() {
        let row = load(store, &id).unwrap().unwrap();
        assert_eq!(row.state, State::Waits);
        assert_eq!(row.starts.len(), i + 1);
        assert_eq!(usize::from(row.tries), i + 1);
        assert_eq!(row.next_ms.unwrap() - row.broken_ms.unwrap(), delay);
        assert_eq!(message_delivery(store, &id), "FAILED");
        assert!(row.told.is_none());
        assert!(
            store
                .list("messages", &|m| m.fields.get("type")
                    == Some(&text("BLOCKER")))
                .unwrap()
                .is_empty()
        );
        clock.sleep(delay - 1);
        run_once(&queue_only).expect("tick before deadline");
        assert_eq!(message_delivery(store, &id), "FAILED");
        clock.sleep(1);
        run_once(&queue_only).expect("tick at deadline");
        assert_eq!(
            message_delivery(store, &id),
            "QUEUED",
            "due retry returns to queue"
        );
        run_once(service).expect("retry runs");
    }
    let row = load(store, &id).unwrap().unwrap();
    assert_eq!(row.state, State::Stopped);
    assert_eq!(row.stop, Some(Stop::NoProgress));
    assert_eq!(row.starts.len(), 5);
    let told = row.told.unwrap();
    let notices = wefton_state_ports::leader_inbox::peek(store, PROJECT).0;
    assert_eq!(notices.iter().filter(|n| n.id == told).count(), 1);
    assert_eq!(
        live()
            .spawn_calls()
            .iter()
            .filter(|call| call.agent == agent)
            .count(),
        5
    );
}

pub fn running_row_seen(
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
    timeout: Duration,
) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < timeout {
        if let Ok(store) = state.project_store(PROJECT)
            && let Ok(rows) = store.list("runner-running", &|_| true)
            && !rows.is_empty()
        {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

pub fn settled_reply(store: &dyn StorePort, message_id: &str) -> bool {
    let Ok(rows) = store.list("settled-replies", &|_| true) else {
        return false;
    };
    rows.iter()
        .any(|row| match row.fields.get("addressed_message_ids") {
            Some(JsonValue::Array(ids)) => ids.iter().any(|id| id == &text(message_id)),
            _ => false,
        })
}

pub fn waiting_reason(store: &dyn StorePort, agent: &str) -> Option<(String, Option<String>)> {
    store
        .list("runner-waiting", &|row| {
            row.fields.get("agent_id") == Some(&text(agent))
        })
        .ok()?
        .into_iter()
        .next()
        .and_then(|row| match row.fields.get("reason") {
            Some(JsonValue::String(reason)) => Some((
                reason.clone(),
                match row.fields.get("error") {
                    Some(JsonValue::String(error)) => Some(error.clone()),
                    _ => None,
                },
            )),
            _ => None,
        })
}

struct FakeRunnerHost;
impl wefton_execution_ports::runner_host::RunnerHostPort for FakeRunnerHost {
    fn daemon_spawn_request(&self, project_id: &str) -> Result<ProcessSpawnRequest, WeftonError> {
        Ok(ProcessSpawnRequest {
            command: "test-daemon".into(),
            argv: vec!["daemon".into(), "--project".into(), project_id.into()],
            cwd: std::path::PathBuf::from("/tmp"),
            environment: BTreeMap::new(),
            controls: wefton_execution_ports::process::SpawnControls::none(),
            deadline: PlatformDeadline {
                operation_id: "test-daemon".into(),
                phase: "daemon".into(),
                remaining_ms: 30_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        })
    }
    fn self_pid(&self) -> Result<u32, WeftonError> {
        Ok(std::process::id())
    }
    fn process_start_identity(
        &self,
        pid: u32,
        _: Duration,
    ) -> Result<Option<std::time::SystemTime>, WeftonError> {
        Ok(live().started_at(pid))
    }
    fn terminate_tree(
        &self,
        pid: u32,
        _: Option<std::time::SystemTime>,
        _: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _: Duration,
    ) -> Result<wefton_execution_ports::runner_host::RunnerTerminationOutcome, WeftonError> {
        live().exit_code(pid);
        Ok(wefton_execution_ports::runner_host::RunnerTerminationOutcome::Terminated)
    }
}
