//! A disk that fills mid-turn pauses the turn instead of
//! failing it. The work stays (the message stays QUEUED, no failure is
//! counted), the waiting row carries one sentence with how much is missing
//! and where, and the turn goes on by itself once there is room.
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::time::Duration;

use wefton_agents::runner_svc::{RunnerRequest, run_runner_once, runner_service};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism,
};
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessSpawnRequest};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{StatePorts, StorePort as _, StoredRecord};

#[allow(dead_code)]
#[path = "common/runner_svc_fakes.rs"]
mod runner_svc_fakes;
use runner_svc_fakes::{MemState, MemStore, NoBackend, NoSessions, TestHost};

const MESSAGE: &str = "msg_a";
const AGENT: &str = "agent_a";
const CHILD_PID: u32 = 4242;
const TOTAL_BYTES: u64 = 100 * 1024 * 1024 * 1024;
const FREE_BYTES: u64 = 50 * 1024 * 1024 * 1024;

fn unavailable(what: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("{what} unavailable"),
        details: BTreeMap::new(),
    }
}

/// A filesystem whose disk fills on command: roomy until `full` flips.
struct DiskFs {
    full: Arc<AtomicBool>,
}

impl wefton_state_ports::filesystem::FilesystemPort for DiskFs {
    fn disk_space(&self, _path: &std::path::Path) -> Result<(u64, u64), WeftonError> {
        if self.full.load(Ordering::SeqCst) {
            Ok((TOTAL_BYTES, 0))
        } else {
            Ok((TOTAL_BYTES, FREE_BYTES))
        }
    }
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
        Err(unavailable("allocate_disposable_copy"))
    }
    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        Err(unavailable("entry_stat"))
    }
    fn real_path(&self, _path: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
        Err(unavailable("real_path"))
    }
    fn readable_dir(&self, _path: &std::path::Path) -> Result<bool, WeftonError> {
        Err(unavailable("readable_dir"))
    }
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        Err(unavailable("checked_path"))
    }
    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
        Err(unavailable("acquire"))
    }
}

struct DiskState {
    inner: MemState,
    fs: DiskFs,
}

impl StatePorts for DiskState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        &self.inner.store
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        Ok(&self.inner.store)
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        &self.inner.store
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        &self.fs
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.inner.credentials()
    }
}

struct FixedClock;
impl wefton_execution_ports::clock::ClockPort for FixedClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + Duration::from_millis(200_000)
    }
    fn sleep(&self, _ms: u64) {}
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(unavailable("reconcile_clock"))
    }
}

struct AliveProbe;
impl wefton_execution_ports::process::LocalProbePort for AliveProbe {
    fn probe_local_executable(
        &self,
        _request: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<wefton_execution_ports::process::LocalProbeResult, WeftonError> {
        Err(unavailable("probe_local_executable"))
    }
    fn is_pid_alive(&self, _pid: u32) -> Result<bool, WeftonError> {
        Ok(true)
    }
}

/// The turn child: it takes the message, fills the disk while it runs, then
/// exits with the current scripted code.
struct ScriptedProcess {
    state: Arc<DiskState>,
    exit_code: Arc<AtomicI32>,
    fill: Arc<AtomicBool>,
    route_message: Arc<AtomicBool>,
    start_request: Arc<AtomicBool>,
    spawns: Arc<AtomicUsize>,
}

impl wefton_execution_ports::process::ProcessPort for ScriptedProcess {
    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        Ok(Some(ChildExit {
            exit_code: Some(self.exit_code.load(Ordering::SeqCst)),
            signal: None,
        }))
    }
    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(unavailable("spawn_detached"))
    }
    fn process_zombie(&self, _pid: u32) -> Result<bool, WeftonError> {
        Ok(false)
    }
    fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        let turn = self.spawns.fetch_add(1, Ordering::SeqCst) + 1;
        if self.start_request.load(Ordering::SeqCst) {
            let store = &self.state.inner.store;
            let lock =
                wefton_state_ports::store::project_lock::ProjectLock::acquire(store, "p").unwrap();
            let message = store.get_rec("messages", MESSAGE).unwrap();
            let mut writes = Vec::new();
            wefton_messages::request::commit_request(
                store,
                &lock,
                &message,
                wefton_contracts::request::Event::Started(format!("turn-{turn}")),
                200_000 + turn as u64,
                &mut writes,
            )
            .unwrap();
            store.commit_batch(&writes).unwrap();
            lock.release().unwrap();
        }
        if self.route_message.load(Ordering::SeqCst) {
            set_state(&self.state.inner.store, "ROUTED");
        }
        self.fill.store(true, Ordering::SeqCst);
        Ok(ChildHandle {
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
                root_pid: CHILD_PID,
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
            stderr: Box::new(b"" as &[u8]),
        })
    }
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        Err(unavailable("check_fresh_identity"))
    }
    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(unavailable("sample_activity"))
    }
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        Err(unavailable("close_tree"))
    }
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn seed(store: &MemStore, collection: &str, id: &str, pairs: Vec<(&str, JsonValue)>) {
    store.put(
        collection,
        StoredRecord {
            id: id.to_string(),
            version: 1,
            fields: pairs
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect(),
        },
    );
}

fn set_state(store: &MemStore, state: &str) {
    let current = store.get_rec("messages", MESSAGE).unwrap();
    store
        .update("messages", MESSAGE, Some(current.version), &mut |record| {
            record.fields.insert("delivery_state".into(), text(state));
            Ok(Some(record.clone()))
        })
        .unwrap();
}

fn field(store: &MemStore, collection: &str, id: &str, key: &str) -> Option<JsonValue> {
    store
        .get_rec(collection, id)
        .and_then(|record| record.fields.get(key).cloned())
}

struct Rig {
    state: Arc<DiskState>,
    full: Arc<AtomicBool>,
    exit_code: Arc<AtomicI32>,
    route_message: Arc<AtomicBool>,
    start_request: Arc<AtomicBool>,
    spawns: Arc<AtomicUsize>,
    service: wefton_agents::runner_svc::RunnerService,
    request: RunnerRequest,
}

impl Rig {
    fn new() -> Self {
        let full = Arc::new(AtomicBool::new(false));
        let exit_code = Arc::new(AtomicI32::new(1));
        let route_message = Arc::new(AtomicBool::new(true));
        let start_request = Arc::new(AtomicBool::new(false));
        let state = Arc::new(DiskState {
            inner: MemState {
                store: MemStore::default(),
            },
            fs: DiskFs { full: full.clone() },
        });
        let store = &state.inner.store;
        seed(
            store,
            "agents",
            AGENT,
            vec![
                ("projectId", text("p")),
                ("runtimePluginId", text("runtime_a")),
            ],
        );
        seed(
            store,
            "messages",
            MESSAGE,
            vec![
                ("project_id", text("p")),
                ("message_id", text(MESSAGE)),
                ("idempotency_key", text(MESSAGE)),
                ("delivery_state", text("QUEUED")),
                ("from", text("human:test")),
                ("to", text(AGENT)),
                ("type", text("TASK_ASSIGN")),
                ("priority", text("normal")),
                ("schema_version", text("1")),
                ("queued_at", text("2026-01-01T00:00:00.000Z")),
                ("response_required", JsonValue::Bool(false)),
                ("correlation_id", JsonValue::Null),
                ("thread_id", JsonValue::Null),
                ("outcome", JsonValue::Null),
                (
                    "body",
                    JsonValue::Object(BTreeMap::from([("text".into(), text("do the thing"))])),
                ),
                ("seq", JsonValue::Number(JsonNumber::Unsigned(1))),
            ],
        );
        let spawns = Arc::new(AtomicUsize::new(0));
        let service = runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            Arc::new(FixedClock),
            Arc::new(AliveProbe),
            Arc::new(TestHost { available: true }),
            Arc::new(ScriptedProcess {
                state: state.clone(),
                exit_code: exit_code.clone(),
                fill: full.clone(),
                route_message: route_message.clone(),
                start_request: start_request.clone(),
                spawns: spawns.clone(),
            }),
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
            turn_timeout_ms: 60_000,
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
        Self {
            state,
            full,
            exit_code,
            route_message,
            start_request,
            spawns,
            service,
            request,
        }
    }

    fn round(&self) {
        run_runner_once(&self.service, &self.request).expect("round runs");
    }
}

#[test]
fn disk_recovery_rearms_cleaning_and_notice_in_the_same_runner() {
    let mut rig = Rig::new();
    let calls = Arc::new(AtomicUsize::new(0));
    let count = calls.clone();
    rig.service = rig.service.with_maintenance(Arc::new(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }));
    let store = &rig.state.inner.store;
    // Keep the periodic pass out of the count.
    seed(
        store,
        "runner-maintenance",
        "p",
        vec![("last_ok", JsonValue::Number(JsonNumber::Unsigned(200_000)))],
    );
    for episode in 1..=2 {
        rig.full.store(true, Ordering::SeqCst);
        rig.request.paused = false;
        rig.round();
        rig.round();
        assert_eq!(calls.load(Ordering::SeqCst), episode);
        assert_eq!(
            store
                .coll("runner-audit")
                .values()
                .filter(|row| row.fields.get("action") == Some(&text("runner.disk_short")))
                .count(),
            episode
        );
        rig.request.paused = true;
        rig.full.store(false, Ordering::SeqCst);
        rig.round();
        assert!(
            store
                .get_rec("runner-escalation", "p:disk-short:p")
                .is_none()
        );
    }
    assert_eq!(rig.spawns.load(Ordering::SeqCst), 0);
}

#[test]
fn unreadable_disk_policy_keeps_work_queued_until_the_next_round() {
    let rig = Rig::new();
    let store = &rig.state.inner.store;
    seed(
        store,
        "projects",
        "p",
        vec![(
            "policy",
            JsonValue::Object(BTreeMap::from([("limits".into(), text("unreadable"))])),
        )],
    );
    rig.round();
    assert_eq!(rig.spawns.load(Ordering::SeqCst), 0);
    assert_eq!(
        field(store, "messages", MESSAGE, "delivery_state"),
        Some(text("QUEUED"))
    );
    assert!(
        matches!(field(store, "runner-waiting", "p:agent_a", "error"),
        Some(JsonValue::String(reason)) if reason.contains("disk limits") && reason.contains("磁碟限制"))
    );
    seed(
        store,
        "projects",
        "p",
        vec![("policy", JsonValue::Object(BTreeMap::new()))],
    );
    rig.round();
    assert_eq!(rig.spawns.load(Ordering::SeqCst), 1);
}

#[test]
fn mid_turn_full_disk_pauses_then_resumes() {
    let rig = Rig::new();
    let store = &rig.state.inner.store;

    // The turn starts with room, the disk fills mid-turn, the
    // child fails. The turn pauses: one sentence, nothing counted.
    rig.round();
    assert_eq!(rig.spawns.load(Ordering::SeqCst), 1, "round 1 spawns once");
    assert_eq!(
        field(store, "runner-waiting", "p:agent_a", "reason"),
        Some(text("low_disk")),
        "the leader waits on disk"
    );
    let sentence = field(store, "runner-waiting", "p:agent_a", "error")
        .and_then(|v| match v {
            JsonValue::String(s) => Some(s),
            _ => None,
        })
        .unwrap_or_default();
    assert!(
        sentence.contains("0.0 GB") && sentence.contains("/work"),
        "the sentence says how much is missing and where: {sentence}"
    );
    assert!(
        sentence.contains("the turn goes on by itself"),
        "the sentence promises the resume: {sentence}"
    );
    assert!(
        store.get_rec("runner-wake-failures", MESSAGE).is_none(),
        "the pause counts no failure"
    );
    assert_eq!(
        field(store, "messages", MESSAGE, "delivery_state"),
        Some(text("QUEUED")),
        "the work stays queued"
    );

    // Still full, so the pre-turn gate starts nothing new; the
    // pause stands and still counts nothing.
    rig.round();
    assert_eq!(
        rig.spawns.load(Ordering::SeqCst),
        1,
        "round 2 starts no turn while full"
    );
    assert_eq!(
        field(store, "runner-waiting", "p:agent_a", "reason"),
        Some(text("low_disk")),
        "the pause stands"
    );
    assert!(
        store.get_rec("runner-wake-failures", MESSAGE).is_none(),
        "still no failure counted"
    );

    // Room again, the child succeeds. The same turn goes on by
    // itself and settles exactly like a turn that never saw a full disk.
    rig.full.store(false, Ordering::SeqCst);
    rig.exit_code.store(0, Ordering::SeqCst);
    rig.round();
    assert_eq!(
        rig.spawns.load(Ordering::SeqCst),
        2,
        "round 3 retries the turn"
    );
    // The control turn fills the disk too, but it exits 0, so it
    // settles before any disk check matters: the clean outcome.
    let control = Rig::new();
    control.exit_code.store(0, Ordering::SeqCst);
    control.round();
    assert_eq!(
        field(store, "messages", MESSAGE, "delivery_state"),
        field(
            &control.state.inner.store,
            "messages",
            MESSAGE,
            "delivery_state"
        ),
        "the resumed turn settles like a clean one"
    );
    assert!(
        store.get_rec("runner-wake-failures", MESSAGE).is_none(),
        "the pause never counted a failure"
    );
}

#[test]
fn mid_turn_full_disk_releases_running_request_without_spending_a_try() {
    use wefton_contracts::request::{COLLECTION, Kind, Row, State};
    for (exit_code, route_message) in [(1, true), (75, false)] {
        let rig = Rig::new();
        rig.exit_code.store(exit_code, Ordering::SeqCst);
        rig.route_message.store(route_message, Ordering::SeqCst);
        rig.start_request.store(true, Ordering::SeqCst);
        let store = &rig.state.inner.store;
        let row = Row {
            id: MESSAGE.into(),
            project_id: "p".into(),
            agent_id: AGENT.into(),
            kind: Kind::Work,
            leader_seq: 1,
            state: State::Queued,
            ..Row::default()
        };
        let encoded = wefton_feature_ports::request::encode(&row).unwrap();
        store.put(
            COLLECTION,
            StoredRecord {
                id: MESSAGE.into(),
                version: 1,
                fields: encoded.fields,
            },
        );

        // Starts the pending request (Runs), disk hits floor mid-turn,
        // child exits. Must pause with low_disk, release Runs -> Queued, and
        // spend zero tries.
        rig.round();
        assert_eq!(rig.spawns.load(Ordering::SeqCst), 1, "case {exit_code}");
        assert_eq!(
            field(store, "runner-waiting", "p:agent_a", "reason"),
            Some(text("low_disk")),
            "case {exit_code}: waiting reason is low_disk"
        );
        assert_eq!(
            field(store, "messages", MESSAGE, "delivery_state"),
            Some(text("QUEUED")),
            "case {exit_code}: message stays queued"
        );
        let after = wefton_feature_ports::request::load(store, MESSAGE)
            .unwrap()
            .expect("request row stays present");
        assert_eq!(
            after.state,
            State::Queued,
            "case {exit_code}: running request must be released to Queued, got {after:?}"
        );
        assert_eq!(
            after.tries, 0,
            "case {exit_code}: mid-turn low disk must not spend a try"
        );
        assert_eq!(
            after.broken_ms, None,
            "case {exit_code}: mid-turn low disk must not mark broken"
        );

        // Disk still full, nothing spawns.
        rig.round();
        assert_eq!(rig.spawns.load(Ordering::SeqCst), 1, "case {exit_code}");

        // Room again; the released request is eligible and runs again.
        rig.full.store(false, Ordering::SeqCst);
        rig.exit_code.store(0, Ordering::SeqCst);
        rig.round();
        assert_eq!(
            rig.spawns.load(Ordering::SeqCst),
            2,
            "case {exit_code}: resumed turn must spawn once disk has room"
        );
    }
}

#[test]
fn disk_cleanup_rearms_after_recovery_in_the_same_runner() {
    let mut rig = Rig::new();
    let store = &rig.state.inner.store;
    // Keep scheduled maintenance out of this fixed-clock test.
    seed(
        store,
        "runner-maintenance",
        "p",
        vec![("last_ok", JsonValue::Number(JsonNumber::Unsigned(200_000)))],
    );
    let passes = Arc::new(AtomicUsize::new(0));
    let count = passes.clone();
    rig.service = rig.service.with_maintenance(Arc::new(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }));
    for episode in 1..=2 {
        rig.full.store(true, Ordering::SeqCst);
        set_state(store, "QUEUED");
        rig.round();
        rig.round();
        assert!(
            store
                .get_rec("runner-escalation", "p:disk-short:p")
                .is_some()
        );
        assert_eq!(passes.load(Ordering::SeqCst), episode);
        assert_eq!(rig.spawns.load(Ordering::SeqCst), 0);
        set_state(store, "WITHDRAWN");
        rig.full.store(false, Ordering::SeqCst);
        rig.round();
        assert!(
            store
                .get_rec("runner-escalation", "p:disk-short:p")
                .is_none()
        );
    }
}
