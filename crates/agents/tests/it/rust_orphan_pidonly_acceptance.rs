use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use wefton_agents::runner_svc::{RunnerRequest, run_runner_once, runner_service};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::StoredRecord;

#[allow(dead_code)]
#[path = "common/runner_svc_fakes.rs"]
mod runner_svc_fakes;
use runner_svc_fakes::{MemState, MemStore, NoBackend, NoSessions, TestClock, TestHost};

fn fixture_error(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: message.into(),
        details: BTreeMap::new(),
    }
}

struct WaitExitErrorProcess {
    spawns: Arc<std::sync::atomic::AtomicUsize>,
    zombie: bool,
}

impl WaitExitErrorProcess {
    fn new(zombie: bool) -> (Self, Arc<std::sync::atomic::AtomicUsize>) {
        let spawns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        (
            Self {
                spawns: spawns.clone(),
                zombie,
            },
            spawns,
        )
    }
}

impl wefton_execution_ports::process::ProcessPort for WaitExitErrorProcess {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        Err(fixture_error("wait_exit observation failed"))
    }

    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        Err(fixture_error("spawn_detached unavailable"))
    }

    fn process_zombie(&self, _pid: u32) -> Result<bool, WeftonError> {
        Ok(self.zombie)
    }

    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        self.spawns
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        use wefton_contracts::platform_tree_records::{
            AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism,
        };
        Ok(wefton_execution_ports::process::ChildHandle {
            tree: ProcessTreeIdentity {
                interface_revision: "1".into(),
                schema_version: 1,
                request_id: "request".into(),
                scope: wefton_contracts::platform_records::PlatformScope {
                    os: "test".into(),
                    user_identity: "test".into(),
                    data_dir_identity: "test".into(),
                    project_id: Some("p".into()),
                },
                reason_code: "test".into(),
                tree_id: "tree".into(),
                work_identity_ref: "work".into(),
                owner_epoch: 1,
                boot_identity: "boot".into(),
                root_pid: 4242,
                root_start_identity: "start".into(),
                supervision_ref: "supervision".into(),
                supervision_mechanism: SupervisionMechanism::Job,
                assignment_status: AssignmentStatus::Verified,
                mechanism_evidence_ref: "evidence".into(),
                lifecycle_claim_ref: "claim".into(),
                backend_invocation_id: "backend".into(),
                launch_version_ref: "launch".into(),
                created_at: std::time::UNIX_EPOCH,
                last_verified_at: std::time::UNIX_EPOCH,
            },
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(std::io::empty()),
            stderr: Box::new(std::io::empty()),
        })
    }

    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        Err(fixture_error("check_fresh_identity unavailable"))
    }

    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(fixture_error("sample_activity unavailable"))
    }

    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        Err(fixture_error("close_tree unavailable"))
    }
}

struct AliveProbe;

impl wefton_execution_ports::process::LocalProbePort for AliveProbe {
    fn probe_local_executable(
        &self,
        _request: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<wefton_execution_ports::process::LocalProbeResult, WeftonError> {
        Err(fixture_error("probe_local_executable unavailable"))
    }

    fn is_pid_alive(&self, _pid: u32) -> Result<bool, WeftonError> {
        Ok(true)
    }
}

fn seed(store: &MemStore, collection: &str, id: &str, fields: BTreeMap<String, JsonValue>) {
    store.put(
        collection,
        StoredRecord {
            id: id.to_string(),
            version: 1,
            fields,
        },
    );
}

fn fields(pairs: &[(&str, JsonValue)]) -> BTreeMap<String, JsonValue> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), value.clone()))
        .collect()
}

fn fixture(
    zombie: bool,
) -> (
    wefton_agents::runner_svc::RunnerService,
    Arc<MemState>,
    Arc<std::sync::atomic::AtomicUsize>,
    RunnerRequest,
) {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed(
        &state.store,
        "agents",
        "agent_a",
        fields(&[
            ("projectId", JsonValue::String("p".into())),
            ("runtimePluginId", JsonValue::String("runtime_a".into())),
        ]),
    );
    let mut body = BTreeMap::new();
    body.insert("text".into(), JsonValue::String("do the thing".into()));
    seed(
        &state.store,
        "messages",
        "msg_a",
        fields(&[
            ("project_id", JsonValue::String("p".into())),
            ("message_id", JsonValue::String("msg_a".into())),
            ("delivery_state", JsonValue::String("QUEUED".into())),
            ("from", JsonValue::String("human:test".into())),
            ("to", JsonValue::String("agent_a".into())),
            ("type", JsonValue::String("TASK_ASSIGN".into())),
            ("body", JsonValue::Object(body)),
            ("seq", JsonValue::Number(JsonNumber::Unsigned(1))),
        ]),
    );
    let clock = Arc::new(TestClock {
        state: state.clone(),
        sleeps: std::sync::Mutex::new(Vec::new()),
    });
    let (process, spawns) = WaitExitErrorProcess::new(zombie);
    let service = runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        clock,
        Arc::new(AliveProbe),
        Arc::new(TestHost { available: true }),
        Arc::new(process),
    )
    .with_maintenance(Arc::new(|_| Ok(())))
    .with_wake(wefton_agents::runner_svc::wake::WakeConfig {
        exe: std::path::PathBuf::from("wefton-fixture-exe"),
        cwd: std::path::PathBuf::from("/work"),
        data_dir: std::path::PathBuf::from("/work"),
        environment: BTreeMap::new(),
        actor: "human:test".into(),
        max_concurrent: 8,
        per_runtime: Default::default(),
        max_starts_per_round: 20,
        memory_floor_mb: Some(0),
        turn_timeout_ms: 5_000,
    });
    let request = RunnerRequest {
        project_id: "p".into(),
        actor: "human:test".into(),
        once: true,
        interval: Some(Duration::from_millis(10)),
        grace: None,
        paused: false,
        restart: None,
    };
    (service, state, spawns, request)
}

#[test]
fn review_watcher_must_keep_ownership_on_wait_exit_error() {
    let (service, state, _spawns, request) = fixture(false);
    run_runner_once(&service, &request).expect("round runs");
    assert!(
        state.store.get_rec("runner-running", "p:agent_a").is_some(),
        "wait_exit error must keep the running row fenced, not delete it as a fictitious exit"
    );
    assert_eq!(
        state
            .store
            .get_rec("messages", "msg_a")
            .and_then(|record| record.fields.get("delivery_state").cloned()),
        Some(JsonValue::String("QUEUED".into())),
        "wait_exit error must not settle the queued message"
    );
    assert!(
        state
            .store
            .get_rec("runner-wake-failures", "msg_a")
            .is_none(),
        "wait_exit error must not count as a child failure"
    );
}

#[test]
fn fenced_row_with_zombie_child_is_reaped_and_rewoken_on_next_round() {
    let (service, state, spawns, request) = fixture(true);
    run_runner_once(&service, &request).expect("first round runs");
    assert_eq!(
        spawns.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "first round starts one child"
    );
    run_runner_once(&service, &request).expect("second round runs");
    assert_eq!(
        spawns.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "zombie child row must be reaped so the queued message can start again"
    );
    assert!(
        state.store.get_rec("runner-running", "p:agent_a").is_some(),
        "re-woken child is fenced by its new running row"
    );
}
