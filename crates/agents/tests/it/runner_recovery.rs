//! A runner round must never lose a message, hold an agent for ever or end the
//! daemon over one passing problem. Everything here goes through
//! `run_runner_once` or `run_daemon`.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_agents::runner_svc::wake::WakeConfig;
use wefton_agents::runner_svc::{
    RunnerRequest, RunnerService, run_daemon, run_runner_once, runner_service,
};
use wefton_contracts::platform_tree_records as tree;
use wefton_execution_ports::process as proc;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch,
};

#[allow(dead_code)]
#[path = "common/runner_svc_fakes.rs"]
mod runner_svc_fakes;
use runner_svc_fakes::{MemState, MemStore, NoBackend, NoSessions};

fn failure(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.into(),
        details: BTreeMap::new(),
    }
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

/// The store as one runner process sees it: after `writes` writes the process
/// is dead and nothing it does reaches the data. `broken` fails one list call.
struct Faulty {
    data: Arc<MemState>,
    writes: AtomicI64,
    broken: Mutex<Option<(String, u32)>>,
    /// The sender withdraws `msg_a` as the failure batch arrives.
    withdraw: bool,
    conflict_runs: AtomicBool,
    conflicts_seen: AtomicU64,
    catalog_reads: AtomicU64,
    message_scans: AtomicU64,
}

impl Faulty {
    fn write(&self) -> Result<(), WeftonError> {
        if self.writes.fetch_sub(1, Ordering::SeqCst) <= 0 {
            return Err(failure(ErrorCode::IoError, "the runner process died"));
        }
        Ok(())
    }

    fn alive(&self) -> Result<(), WeftonError> {
        if self.writes.load(Ordering::SeqCst) < 0 {
            return Err(failure(ErrorCode::IoError, "the runner process died"));
        }
        Ok(())
    }
}

impl StorePort for Faulty {
    fn commit_audited(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
        obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.data.store.commit_audited(changes, obligations)
    }
    fn commit_batch(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.write()?;
        if self.withdraw && changes.iter().any(|change| matches!(change,
            wefton_state_ports::store::AuditedChange::Replace { collection, record }
            if collection == "messages" && record.id == "msg_a" && record.fields.get("delivery_state") == Some(&text("FAILED"))))
        {
            let mut row = self.data.store.get_rec("messages", "msg_a").expect("message");
            row.fields.insert("delivery_state".into(), text("WITHDRAWN"));
            row.version += 1;
            self.data.store.put("messages", row);
            return Err(failure(ErrorCode::Conflict, "withdrawn before commit"));
        }
        self.data.store.commit_batch(changes)
    }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.alive()?;
        if let Some((name, left)) = self.broken.lock().unwrap().as_mut()
            && name == collection
            && *left > 0
            && self.data.store.get_rec(collection, id).is_some()
        {
            *left -= 1;
            return Err(failure(ErrorCode::IoError, "the store cannot be read"));
        }
        if collection == "model-policy" && id == "policy" {
            self.catalog_reads.fetch_add(1, Ordering::Relaxed);
        }
        self.data.store.get(collection, id)
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.alive()?;
        let mut broken = self.broken.lock().unwrap();
        if let Some((name, left)) = broken.as_mut()
            && name == collection
            && *left > 0
        {
            *left -= 1;
            return Err(failure(ErrorCode::IoError, "one passing read error"));
        }
        if collection == "messages" {
            self.message_scans.fetch_add(1, Ordering::Relaxed);
        }
        self.data.store.list(collection, predicate)
    }
    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.write()?;
        self.data.store.insert(collection, record)
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if collection == "runs" && self.conflict_runs.load(Ordering::SeqCst) {
            self.conflicts_seen.fetch_add(1, Ordering::SeqCst);
            return Err(failure(ErrorCode::Conflict, "injected run conflict"));
        }
        self.write()?;
        self.data.store.update(collection, id, expected, mutator)
    }
    fn update_with_snapshot(
        &self,
        collection: &str,
        id: &str,
        version: u64,
        mutator: &mut wefton_state_ports::store::SnapshotMutator<'_>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.write()?;
        self.data
            .store
            .update_with_snapshot(collection, id, version, &mut |row, _| {
                mutator(row, wefton_state_ports::store::RecordReader::Store(self))
            })
    }
    fn update_many(
        &self,
        collection: &str,
        patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        self.data.store.update_many(collection, patches)
    }
    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.write()?;
        self.data.store.delete(collection, id, expected)
    }
    fn prune(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.data.store.prune(collection, predicate, dry_run)
    }
    fn archive_and_prune(
        &self,
        collection: &str,
        archive: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        self.data
            .store
            .archive_and_prune(collection, archive, predicate, summarize)
    }
    fn acquire_file_lock(
        &self,
        path: &std::path::Path,
        options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        self.alive()?;
        self.data.store.acquire_file_lock(path, options)
    }
}

impl StatePorts for Faulty {
    fn store(&self) -> &dyn StorePort {
        self
    }
    fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(self)
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.data.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.data.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.data.credentials()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Child {
    /// Does the work and acknowledges the message.
    Works,
    WorksWithRunningRecord,
    Exits(i32, &'static str),
    Uncertain,
    Refused,
    /// Runs until the test ends.
    Stays,
}

/// The world outside the runner: child processes, the clock and process ids.
struct World {
    data: Arc<MemState>,
    now_ms: AtomicU64,
    script: Mutex<Child>,
    spawned: AtomicU64,
    worked: AtomicU64,
    closed: Mutex<Vec<String>>,
    refuse_close: Mutex<BTreeSet<String>>,
    released: AtomicBool,
    dead: Mutex<BTreeSet<u32>>,
    /// Processes that exist, and those among them that nothing can end.
    alive: Mutex<BTreeSet<u32>>,
    stubborn: Mutex<BTreeSet<u32>>,
    /// Ended processes the kernel reports late: pid to clock sleeps left.
    lag: Mutex<BTreeMap<u32, u64>>,
    ended: Mutex<BTreeSet<String>>,
    own_pid: AtomicU64,
    sleeps: AtomicU64,
    stop_after_sleeps: AtomicU64,
}

impl World {
    fn new() -> Arc<Self> {
        let data = Arc::new(MemState {
            store: MemStore::default(),
        });
        Arc::new(Self {
            data,
            now_ms: AtomicU64::new(1_000_000),
            script: Mutex::new(Child::Works),
            spawned: AtomicU64::new(0),
            worked: AtomicU64::new(0),
            closed: Mutex::default(),
            refuse_close: Mutex::default(),
            released: AtomicBool::new(false),
            dead: Mutex::default(),
            alive: Mutex::default(),
            stubborn: Mutex::default(),
            lag: Mutex::default(),
            ended: Mutex::default(),
            own_pid: AtomicU64::new(1000),
            sleeps: AtomicU64::new(0),
            stop_after_sleeps: AtomicU64::new(u64::MAX),
        })
    }

    fn set(&self, child: Child) {
        *self.script.lock().unwrap() = child;
    }

    fn pass(&self, ms: u64) {
        self.now_ms.fetch_add(ms, Ordering::SeqCst);
    }

    fn put(&self, collection: &str, id: &str, fields: &[(&str, JsonValue)]) {
        self.data.store.put(
            collection,
            StoredRecord {
                id: id.into(),
                version: 1,
                fields: fields
                    .iter()
                    .map(|(key, value)| ((*key).to_string(), value.clone()))
                    .collect(),
            },
        );
    }

    fn agent_with_message(&self, agent: &str, seq: u64) {
        self.put(
            "agents",
            agent,
            &[
                ("projectId", text("p")),
                ("runtimePluginId", text("runtime_a")),
                ("role", text("worker")),
                ("status", text("IDLE")),
            ],
        );
        let id = format!("msg_{agent}");
        self.put(
            "messages",
            &id,
            &[
                ("project_id", text("p")),
                ("message_id", text(&id)),
                ("delivery_state", text("QUEUED")),
                ("from", text("agent:boss")),
                ("to", text(agent)),
                ("type", text("TASK_ASSIGN")),
                (
                    "body",
                    JsonValue::Object(BTreeMap::from([("text".into(), text("do it"))])),
                ),
                ("seq", number(seq)),
            ],
        );
    }

    fn rows(&self, collection: &str) -> Vec<StoredRecord> {
        self.data.store.coll(collection).into_values().collect()
    }

    fn state_of(&self, message: &str) -> String {
        match self
            .data
            .store
            .get_rec("messages", message)
            .and_then(|row| row.fields.get("delivery_state").cloned())
        {
            Some(JsonValue::String(state)) => state,
            _ => String::new(),
        }
    }

    fn blockers(&self) -> Vec<StoredRecord> {
        self.rows("messages")
            .into_iter()
            .filter(|row| row.fields.get("type") == Some(&text("BLOCKER")))
            .collect()
    }

    fn runner_on(self: &Arc<Self>, state: Arc<dyn StatePorts>, limit: u64) -> RunnerService {
        self.runner_limited(state, limit, Default::default())
    }

    fn runner_limited(
        self: &Arc<Self>,
        state: Arc<dyn StatePorts>,
        limit: u64,
        per_runtime: BTreeMap<String, wefton_agents::runner_svc::wake::RuntimeLimit>,
    ) -> RunnerService {
        runner_service(
            state,
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            Arc::new(Clock(self.clone())),
            Arc::new(Probe(self.clone())),
            Arc::new(Host(self.clone())),
            Arc::new(Processes(self.clone())),
        )
        .with_maintenance(Arc::new(|_| Ok(())))
        .with_wake(WakeConfig {
            exe: "wefton-fixture-exe".into(),
            cwd: "/work".into(),
            data_dir: "/work".into(),
            environment: BTreeMap::new(),
            actor: "human:test".into(),
            max_concurrent: limit,
            per_runtime,
            max_starts_per_round: 20,
            turn_timeout_ms: 60_000,
            memory_floor_mb: None,
        })
    }

    fn runner(self: &Arc<Self>) -> RunnerService {
        self.runner_on(self.data.clone(), 8)
    }

    fn faulty(self: &Arc<Self>, writes: i64, broken: Option<(&str, u32)>) -> Arc<Faulty> {
        Arc::new(Faulty {
            data: self.data.clone(),
            writes: AtomicI64::new(writes),
            broken: Mutex::new(broken.map(|(name, times)| (name.to_string(), times))),
            withdraw: false,
            conflict_runs: AtomicBool::new(false),
            conflicts_seen: AtomicU64::new(0),
            catalog_reads: AtomicU64::new(0),
            message_scans: AtomicU64::new(0),
        })
    }
}

fn once() -> RunnerRequest {
    RunnerRequest {
        project_id: "p".into(),
        actor: "human:test".into(),
        once: true,
        interval: Some(Duration::from_millis(10)),
        grace: Some(Duration::from_secs(10)),
        paused: false,
        restart: None,
    }
}

fn daemon() -> RunnerRequest {
    RunnerRequest {
        once: false,
        ..once()
    }
}

fn round(runner: &RunnerService) {
    run_runner_once(runner, &once()).expect("round");
}

struct Clock(Arc<World>);
impl wefton_execution_ports::clock::ClockPort for Clock {
    fn now(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_millis(self.0.now_ms.load(Ordering::SeqCst))
    }
    fn sleep(&self, ms: u64) {
        self.0.pass(ms);
        let mut lag = self.0.lag.lock().unwrap();
        let mut alive = self.0.alive.lock().unwrap();
        lag.retain(|pid, left| {
            *left = left.saturating_sub(1);
            if *left == 0 {
                alive.remove(pid);
            }
            *left > 0
        });
        if self.0.sleeps.fetch_add(1, Ordering::SeqCst) + 1
            == self.0.stop_after_sleeps.load(Ordering::SeqCst)
        {
            self.0
                .data
                .store
                .update("runner-control", "p", None, &mut |row| {
                    row.fields.insert("wanted".into(), text("stopped"));
                    row.fields.insert("epoch".into(), number(10));
                    Ok(None)
                })
                .unwrap();
        }
    }
    fn reconcile_clock(
        &self,
        _: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "clock"))
    }
}

struct Probe(Arc<World>);
impl proc::LocalProbePort for Probe {
    fn probe_local_executable(
        &self,
        _: &proc::LocalProbeRequest,
    ) -> Result<proc::LocalProbeResult, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "probe"))
    }
    fn is_pid_alive(&self, pid: u32) -> Result<bool, WeftonError> {
        Ok(self.0.alive.lock().unwrap().contains(&pid))
    }
}

struct Host(Arc<World>);
impl wefton_execution_ports::runner_host::RunnerHostPort for Host {
    fn daemon_spawn_request(&self, _: &str) -> Result<proc::ProcessSpawnRequest, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "no daemon here"))
    }
    fn self_pid(&self) -> Result<u32, WeftonError> {
        Ok(self.0.own_pid.load(Ordering::SeqCst) as u32)
    }
    fn process_start_identity(
        &self,
        pid: u32,
        _: Duration,
    ) -> Result<Option<SystemTime>, WeftonError> {
        Ok((!self.0.dead.lock().unwrap().contains(&pid))
            .then(|| UNIX_EPOCH + Duration::from_millis(10_000)))
    }
    fn terminate_tree(
        &self,
        pid: u32,
        _: Option<SystemTime>,
        _: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _: Duration,
    ) -> Result<wefton_execution_ports::runner_host::RunnerTerminationOutcome, WeftonError> {
        if self.0.stubborn.lock().unwrap().contains(&pid) {
            return Err(failure(ErrorCode::IoError, "terminate"));
        }
        if !self.0.lag.lock().unwrap().contains_key(&pid) {
            self.0.alive.lock().unwrap().remove(&pid);
        }
        Ok(wefton_execution_ports::runner_host::RunnerTerminationOutcome::Terminated)
    }
}

struct Processes(Arc<World>);

fn child(number: u64) -> tree::ProcessTreeIdentity {
    tree::ProcessTreeIdentity {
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
        tree_id: format!("tree-{number}"),
        work_identity_ref: "work".into(),
        owner_epoch: 1,
        boot_identity: "boot".into(),
        root_pid: 5000 + number as u32,
        root_start_identity: "start".into(),
        supervision_ref: "supervision".into(),
        supervision_mechanism: tree::SupervisionMechanism::Job,
        assignment_status: tree::AssignmentStatus::Verified,
        mechanism_evidence_ref: "evidence".into(),
        lifecycle_claim_ref: "claim".into(),
        backend_invocation_id: "backend".into(),
        launch_version_ref: "launch".into(),
        created_at: UNIX_EPOCH,
        last_verified_at: UNIX_EPOCH,
    }
}

impl proc::ProcessPort for Processes {
    fn wait_exit(
        &self,
        identity: &tree::ProcessTreeIdentity,
        _: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<proc::ChildExit>, WeftonError> {
        if identity.reason_code != "exit" {
            if self.0.ended.lock().unwrap().contains(&identity.tree_id) {
                return Ok(Some(proc::ChildExit {
                    exit_code: Some(137),
                    signal: None,
                }));
            }
            if !self.0.released.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
                return Ok(None);
            }
            return Ok(Some(proc::ChildExit {
                exit_code: Some(0),
                signal: None,
            }));
        }
        let code = identity.work_identity_ref.parse().expect("exit code");
        Ok(Some(proc::ChildExit {
            exit_code: Some(code),
            signal: None,
        }))
    }
    fn spawn_detached(
        &self,
        _: &proc::ProcessSpawnRequest,
    ) -> Result<tree::ProcessTreeIdentity, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "detached"))
    }
    fn spawn(&self, _: &proc::ProcessSpawnRequest) -> Result<proc::ChildHandle, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "use spawn_owned"))
    }
    fn spawn_owned(&self, request: &proc::ProcessSpawnRequest) -> proc::SpawnOutcome {
        let script = *self.0.script.lock().unwrap();
        if script == Child::Refused {
            return proc::SpawnOutcome::Refused(failure(ErrorCode::IoError, "no executable"));
        }
        let serial = self.0.spawned.fetch_add(1, Ordering::SeqCst) + 1;
        if script == Child::Uncertain {
            return proc::SpawnOutcome::Uncertain {
                token: proc::SpawnReconcileToken(format!("token-{serial}")),
                root_pid: None,
            };
        }
        let mut identity = child(serial);
        let mut stderr = String::new();
        match script {
            Child::Works | Child::WorksWithRunningRecord => {
                if script == Child::WorksWithRunningRecord {
                    let run_id = request
                        .argv
                        .windows(2)
                        .find(|pair| pair[0] == "--run-id")
                        .map(|pair| pair[1].clone())
                        .expect("the wake names its run");
                    let mut run = self
                        .0
                        .data
                        .store
                        .get_rec("runs", &run_id)
                        .expect("the run is reserved");
                    run.fields.insert("status".into(), text("running"));
                    self.0.data.store.put("runs", run);
                }
                let agent = request
                    .argv
                    .windows(2)
                    .find(|pair| pair[0] == "--agent")
                    .map(|pair| pair[1].clone())
                    .unwrap_or_default();
                // The session claims a queued message once; a second run for
                // it finds nothing to send.
                let id = format!("msg_{agent}");
                if self.0.state_of(&id) == "QUEUED" {
                    let mut row = self.0.data.store.get_rec("messages", &id).expect("message");
                    row.fields
                        .insert("delivery_state".into(), text("ACKNOWLEDGED"));
                    self.0.data.store.put("messages", row);
                    self.0.worked.fetch_add(1, Ordering::SeqCst);
                }
                identity.reason_code = "exit".into();
                identity.work_identity_ref = "0".into();
            }
            Child::Exits(code, line) => {
                identity.reason_code = "exit".into();
                identity.work_identity_ref = code.to_string();
                stderr = format!("error: {line}\n");
            }
            _ => {}
        }
        proc::SpawnOutcome::Started(proc::ChildHandle {
            tree: identity,
            stdin: Box::new(Vec::<u8>::new()),
            stdout: Box::new(std::io::Cursor::new(Vec::<u8>::new())),
            stderr: Box::new(std::io::Cursor::new(stderr.into_bytes())),
        })
    }
    fn reconcile_uncertain(
        &self,
        _: &proc::SpawnReconcileToken,
    ) -> Result<proc::Reconciled, WeftonError> {
        Ok(proc::Reconciled::StillPending)
    }
    fn check_fresh_identity(
        &self,
        _: &tree::TreeLivenessRequest,
    ) -> Result<tree::TreeLivenessResult, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "liveness"))
    }
    fn sample_activity(
        &self,
        _: &tree::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(failure(ErrorCode::Unsupported, "sample"))
    }
    fn close_tree(
        &self,
        request: &tree::TreeCloseRequest,
    ) -> Result<tree::TreeCloseResult, WeftonError> {
        let id = request.tree.tree_id.clone();
        self.0.closed.lock().unwrap().push(id.clone());
        if self.0.refuse_close.lock().unwrap().contains(&id) {
            return Err(failure(ErrorCode::IoError, "close refused"));
        }
        self.0.ended.lock().unwrap().insert(id.clone());
        Ok(tree::TreeCloseResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            status: tree::TreeCloseStatus::VerifiedDead,
            reason_code: "closed".into(),
            tree_id: id,
            verified_scopes: Vec::new(),
            unconfirmed_scopes: Vec::new(),
            exit_code: None,
            signal: None,
            pending_operation_id: None,
        })
    }
}

#[test]
fn a_refusal_before_any_send_never_fails_the_message() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.set(Child::Exits(75, "agent is busy (reason=agent_busy)"));
    let runner = world.runner();
    for _ in 0..5 {
        round(&runner);
        world.pass(400_000);
    }
    assert_eq!(world.spawned.load(Ordering::SeqCst), 5);
    assert_eq!(world.state_of("msg_a"), "QUEUED");
    assert!(world.blockers().is_empty());
    let notices = world
        .rows("runner-escalation")
        .into_iter()
        .filter(|row| row.id.contains("turn-not-started:a:"))
        .count();
    assert_eq!(notices, 1, "one notice for one cause");

    world.set(Child::Works);
    round(&runner);
    assert_eq!(world.state_of("msg_a"), "ACKNOWLEDGED");
}

#[test]
fn a_refused_agent_is_left_alone_for_a_growing_time() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.set(Child::Exits(75, "the agent is busy (reason=agent_busy)"));
    let runner = world.runner();
    round(&runner);
    for (i, delay) in (0_u64..).zip([10_000, 30_000, 60_000, 120_000, 300_000, 300_000]) {
        world.pass(delay - 1);
        round(&runner);
        assert_eq!(world.spawned.load(Ordering::SeqCst), i + 1, "early retry");
        world.pass(1);
        round(&runner);
        assert_eq!(world.spawned.load(Ordering::SeqCst), i + 2, "missed retry");
    }
}

#[test]
fn a_clock_rollback_cannot_extend_a_refused_wake_past_its_backoff() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.set(Child::Exits(75, "the agent is busy (reason=agent_busy)"));
    let hour = 3_600_000;
    world.pass(hour);
    round(&world.runner());
    world.now_ms.fetch_sub(hour, Ordering::SeqCst);
    world.set(Child::Works);

    // A fresh runner cannot rely on having observed the clock step.
    round(&world.runner());
    let pause = &world.rows("runner-wake-pauses")[0];
    assert_eq!(pause.fields["retry_after_ms"], number(1_010_000));
    assert_eq!(pause.fields["tries"], number(1));
    world.pass(9_999);
    round(&world.runner());
    assert_eq!(world.spawned.load(Ordering::SeqCst), 1);
    world.pass(1);
    round(&world.runner());
    assert_eq!(world.state_of("msg_a"), "ACKNOWLEDGED");
    assert_eq!(world.worked.load(Ordering::SeqCst), 1);
}

#[test]
fn wake_settlement_exhaustion_is_reported() {
    const CHILD: &str = "WEFTON_TEST_WAKE_SETTLEMENT_CONFLICT";
    if std::env::var_os(CHILD).is_some() {
        let world = World::new();
        world.agent_with_message("a", 1);
        world.set(Child::WorksWithRunningRecord);
        let state = world.faulty(i64::MAX, None);
        state.conflict_runs.store(true, Ordering::SeqCst);
        round(&world.runner_on(state.clone(), 8));
        let seen = state.conflicts_seen.load(Ordering::SeqCst);
        assert!(
            seen >= 8,
            "the watcher saw only {seen} run conflicts; spawned={}, state={}, runs={:?}, running={:?}",
            world.spawned.load(Ordering::SeqCst),
            world.state_of("msg_a"),
            world.rows("runs"),
            world.rows("runner-running")
        );
        return;
    }
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "runner_recovery::wake_settlement_exhaustion_is_reported",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    assert!(child.id() > 1);
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    loop {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if std::time::Instant::now() >= deadline {
            child.kill().unwrap();
            let _ = child.wait();
            panic!("the test child did not finish");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("wake settlement conflicts exhausted"),
        "{stderr}"
    );
    assert!(stderr.contains("喚醒結算衝突"), "{stderr}");
}

#[test]
fn a_failure_after_the_send_waits_without_duplicate_blockers() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.agent_with_message("b", 2);
    world.set(Child::Exits(1, "the turn failed"));
    let runner = world.runner();
    round(&runner);
    round(&runner);
    assert_eq!(world.state_of("msg_a"), "FAILED");
    assert_eq!(world.state_of("msg_b"), "FAILED");
    let mut numbers: Vec<_> = world
        .rows("messages")
        .into_iter()
        .filter_map(|row| row.fields.get("seq").cloned())
        .map(|seq| format!("{seq:?}"))
        .collect();
    assert_eq!(world.rows("turn-retries").len(), 2);
    assert!(world.blockers().is_empty());
    assert_eq!(numbers.len(), 2);
    numbers.sort();
    numbers.dedup();
    assert_eq!(numbers.len(), 2, "no sequence number is used twice");
}

#[test]
fn one_passing_error_does_not_end_the_daemon() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.stop_after_sleeps.store(12, Ordering::SeqCst);
    let state = world.faulty(i64::MAX, Some(("agents", 1)));
    run_daemon(&world.runner_on(state, 8), &daemon()).expect("the daemon runs until stopped");
    assert_eq!(world.state_of("msg_a"), "ACKNOWLEDGED");
    assert!(
        world
            .rows("runner-escalation")
            .iter()
            .any(|row| row.id.contains("runner-round-failed:")),
        "the leader is told"
    );
}

#[test]
fn a_withdrawn_message_is_not_marked_failed() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.set(Child::Exits(1, "the turn failed"));
    let mut state = world.faulty(i64::MAX, None);
    Arc::get_mut(&mut state).expect("not shared yet").withdraw = true;
    let runner = world.runner_on(state, 8);
    round(&runner);
    round(&runner);
    assert_eq!(world.state_of("msg_a"), "WITHDRAWN");
    assert!(world.blockers().is_empty());
}

#[test]
fn a_daemon_that_cannot_read_its_store_ends_and_says_why() {
    let world = World::new();
    world.stop_after_sleeps.store(10_000, Ordering::SeqCst);
    let state = world.faulty(i64::MAX, Some(("runner-control", u32::MAX)));
    let error = run_daemon(&world.runner_on(state, 8), &daemon()).expect_err("broken store");
    assert!(
        error.message.contains("cannot be read"),
        "{}",
        error.message
    );
}

#[test]
fn a_reservation_left_by_a_dead_runner_is_taken_over() {
    for owner in [Some(999_u64), None] {
        let world = World::new();
        world.agent_with_message("a", 1);
        world.dead.lock().unwrap().insert(999);
        let mut fields = vec![
            ("project_id", text("p")),
            ("agent_id", text("a")),
            ("message_id", text("msg_a")),
            ("sender", text("agent:boss")),
            ("run_id", text("run-old")),
            ("started_ms", number(1)),
            ("seq", number(1)),
        ];
        if let Some(pid) = owner {
            fields.push(("owner_pid", number(pid)));
        }
        world.put("runner-wake-uncertain", "p:a", &fields);
        round(&world.runner());
        assert_eq!(world.state_of("msg_a"), "ACKNOWLEDGED", "owner {owner:?}");
        assert!(world.rows("runner-wake-uncertain").is_empty());
    }
}

#[test]
fn a_paused_runner_launches_nothing() {
    let world = World::new();
    world.agent_with_message("a", 1);
    let mut request = once();
    request.paused = true;
    run_runner_once(&world.runner(), &request).expect("paused round");
    assert_eq!(world.spawned.load(Ordering::SeqCst), 0);
    assert_eq!(world.state_of("msg_a"), "QUEUED");
}

#[test]
fn stopping_tries_every_child() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.agent_with_message("b", 2);
    world.set(Child::Stays);
    world.stop_after_sleeps.store(2, Ordering::SeqCst);
    world.refuse_close.lock().unwrap().insert("tree-1".into());
    let error = run_daemon(&world.runner(), &daemon()).expect_err("one child is left");
    world.released.store(true, Ordering::SeqCst);
    assert!(error.message.contains("5001"), "{}", error.message);
    assert!(world.closed.lock().unwrap().contains(&"tree-2".to_string()));
}

#[test]
fn an_uncertain_launch_counts_against_the_limit() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.agent_with_message("b", 2);
    world.set(Child::Uncertain);
    round(&world.runner_on(world.data.clone(), 1));
    assert_eq!(world.spawned.load(Ordering::SeqCst), 1);
}

#[test]
fn a_large_backlog_does_not_stop_the_project_round() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.agent_with_message("b", 2);
    // The earliest request sorts last by id. Avoid taking a newer page
    // just because it happens to be read first.
    let first = world.data.store.get_rec("messages", "msg_a").unwrap();
    for seq in 3..=2_002 {
        let mut queued = first.clone();
        queued.id = format!("msg_{seq}");
        queued.fields.insert("message_id".into(), text(&queued.id));
        queued.fields.insert("seq".into(), number(seq));
        world.data.store.put("messages", queued);
    }
    round(&world.runner());
    assert!(
        world
            .rows("runs")
            .iter()
            .any(|row| row.fields.get("requestMessageId") == Some(&text("msg_a")))
    );
    assert_eq!(world.state_of("msg_a"), "ACKNOWLEDGED");
    assert_eq!(world.state_of("msg_b"), "ACKNOWLEDGED");
    assert_eq!(world.worked.load(Ordering::SeqCst), 2);
    assert_eq!(world.state_of("msg_3"), "QUEUED");
}

#[test]
fn an_uncertain_launch_holds_just_one_place_on_the_next_round() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.set(Child::Uncertain);
    let runner = world.runner_on(world.data.clone(), 2);
    round(&runner);
    world.agent_with_message("b", 2);
    world.agent_with_message("c", 3);
    world.set(Child::Works);
    round(&runner);
    assert_eq!(world.state_of("msg_b"), "ACKNOWLEDGED");
    assert_eq!(world.state_of("msg_c"), "QUEUED");
    assert_eq!(world.state_of("msg_a"), "QUEUED");
    assert_eq!(world.spawned.load(Ordering::SeqCst), 2);
    round(&runner);
    assert_eq!(world.state_of("msg_c"), "ACKNOWLEDGED");
    assert_eq!(world.spawned.load(Ordering::SeqCst), 3);
}

#[test]
fn a_foreground_turn_counts_toward_the_project_limit_until_it_finishes() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.put(
        "agents",
        "by-hand",
        &[
            ("projectId", text("p")),
            ("runtimePluginId", text("runtime_b")),
            ("role", text("worker")),
            ("status", text("BUSY")),
        ],
    );
    let manual = |status| {
        world.put(
            "runs",
            "manual-run",
            &[
                ("projectId", text("p")),
                ("agentId", text("by-hand")),
                ("status", text(status)),
            ],
        );
    };
    let runner = world.runner_on(world.data.clone(), 1);
    for status in ["running", "starting"] {
        manual(status);
        round(&runner);
        assert_eq!(world.spawned.load(Ordering::SeqCst), 0);
        assert_eq!(world.state_of("msg_a"), "QUEUED");
        assert_eq!(
            world.rows("runner-waiting")[0].fields["reason"],
            text("limit_global")
        );
    }
    manual("completed");
    round(&runner);
    assert_eq!(world.state_of("msg_a"), "ACKNOWLEDGED");
    assert_eq!(world.worked.load(Ordering::SeqCst), 1);
}

#[test]
fn one_foreground_route_and_its_run_hold_only_one_place() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.agent_with_message("b", 2);
    world.agent_with_message("c", 3);
    world.put(
        "messages",
        "msg_a",
        &[
            ("project_id", text("p")),
            ("to", text("a")),
            ("delivery_state", text("INJECTED")),
            ("route_turn_id", text("turn-a")),
            ("route_run_id", text("run-a")),
        ],
    );
    world.put(
        "message-route-runs",
        "turn-a",
        &[
            ("message_id", text("msg_a")),
            ("run_id", text("run-a")),
            ("status", text("running")),
            ("pid", number(999)),
            ("start_secs", number(10)),
            ("start_nanos", number(0)),
        ],
    );
    world.put(
        "runs",
        "run-a",
        &[
            ("projectId", text("p")),
            ("agentId", text("a")),
            ("requestMessageId", text("msg_a")),
            ("status", text("running")),
        ],
    );
    round(&world.runner_on(world.data.clone(), 2));
    assert_eq!(world.state_of("msg_a"), "INJECTED");
    assert_eq!(world.state_of("msg_b"), "ACKNOWLEDGED");
    assert_eq!(world.state_of("msg_c"), "QUEUED");
    assert_eq!(world.worked.load(Ordering::SeqCst), 1);
}

#[test]
fn a_runtime_at_its_limit_holds_the_next_turn_and_loses_nothing() {
    let one = || {
        BTreeMap::from([(
            "runtime_a".to_string(),
            wefton_agents::runner_svc::wake::RuntimeLimit { turns: 1 },
        )])
    };
    let world = World::new();
    world.agent_with_message("a", 1);
    world.agent_with_message("b", 2);
    let runner = world.runner_limited(world.data.clone(), 8, one());
    round(&runner);
    assert_eq!(world.spawned.load(Ordering::SeqCst), 1);
    assert_eq!(world.state_of("msg_b"), "QUEUED");
    let waiting = format!("{:?}", world.rows("runner-waiting"));
    assert!(waiting.contains("limit_runtime"), "{waiting}");
    assert!(
        waiting.contains("at its limit of 1") && waiting.contains("runner.perRuntime"),
        "{waiting}"
    );
    round(&runner);
    assert_eq!(world.spawned.load(Ordering::SeqCst), 2);
    assert_eq!(world.state_of("msg_b"), "ACKNOWLEDGED");

    // A run started by hand also holds a place at the runtime limit.
    let world = World::new();
    world.agent_with_message("a", 1);
    world.put(
        "agents",
        "by-hand",
        &[
            ("projectId", text("p")),
            ("runtimePluginId", text("runtime_a")),
            ("role", text("worker")),
            ("status", text("IDLE")),
        ],
    );
    world.put(
        "runs",
        "manual-run",
        &[
            ("projectId", text("p")),
            ("agentId", text("by-hand")),
            ("status", text("running")),
        ],
    );
    let runner = world.runner_limited(world.data.clone(), 8, one());
    round(&runner);
    round(&runner);
    assert_eq!(world.spawned.load(Ordering::SeqCst), 0);
    assert_eq!(world.state_of("msg_a"), "QUEUED");
}

#[test]
fn a_finished_child_is_closed_and_forgotten() {
    let world = World::new();
    world.agent_with_message("a", 1);
    let runner = world.runner();
    round(&runner);
    // The watcher closes the child after it has seen the exit.
    assert_eq!(*world.closed.lock().unwrap(), ["tree-1"]);
}

#[test]
fn a_refused_launch_leaves_no_run_behind() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.set(Child::Refused);
    let runner = world.runner();
    for _ in 0..3 {
        round(&runner);
    }
    assert!(
        world.rows("runs").is_empty(),
        "{:?}",
        world.rows("runs").len()
    );
    assert!(world.rows("runner-wake-uncertain").is_empty());
}

#[test]
fn a_refused_launch_keeps_the_run_the_ask_reserved() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.put(
        "runs",
        "run-asked",
        &[
            ("runId", text("run-asked")),
            ("projectId", text("p")),
            ("agentId", text("a")),
            ("requestMessageId", text("msg_a")),
            ("status", text("queued")),
        ],
    );
    world.set(Child::Refused);
    let runner = world.runner();
    for _ in 0..3 {
        round(&runner);
    }
    assert!(
        world.rows("runs").iter().any(|row| row.id == "run-asked"),
        "a refused asked launch deleted the ask's run record"
    );
    assert!(world.rows("runner-wake-uncertain").is_empty());
}

/// End the runner after each of its writes in turn and start a new one: the
/// message is worked exactly once, or is shown as failed with one notice, and
/// no agent stays held.
fn crash_at_every_step(script: Child) {
    let mut writes = 0_i64;
    loop {
        let world = World::new();
        world.agent_with_message("a", 1);
        world.set(script);
        let state = world.faulty(writes, None);
        let _ = run_runner_once(&world.runner_on(state.clone(), 8), &once());
        let survived = state.writes.load(Ordering::SeqCst) > 0;
        // The old process is gone; a new one has another pid.
        world.dead.lock().unwrap().insert(1000);
        world.own_pid.store(1001, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(5));
        for _ in 0..4 {
            world.pass(400_000);
            round(&world.runner());
        }
        let state = world.state_of("msg_a");
        match script {
            Child::Works => {
                assert_eq!(state, "ACKNOWLEDGED", "crash after {writes} writes");
                assert_eq!(world.worked.load(Ordering::SeqCst), 1);
                assert!(world.blockers().is_empty());
            }
            _ => {
                assert_eq!(state, "FAILED", "crash after {writes} writes");
                assert!(world.blockers().is_empty(), "no per-failure spam");
                let request = wefton_feature_ports::request::load(&world.data.store, "msg_a")
                    .unwrap()
                    .unwrap();
                assert!(matches!(
                    request.state,
                    wefton_contracts::request::State::Waits
                        | wefton_contracts::request::State::Stopped
                ));
                assert_eq!(
                    request.told.is_some(),
                    request.state == wefton_contracts::request::State::Stopped
                );
            }
        }
        assert!(
            world.rows("runner-wake-uncertain").is_empty(),
            "crash after {writes} writes holds the agent"
        );
        assert!(world.rows("runner-running").is_empty());
        if survived {
            break;
        }
        writes += 1;
        assert!(writes < 200, "the round must end");
    }
    assert!(writes > 3, "every step of a round was tried");
}

#[test]
fn a_runner_that_dies_at_any_step_loses_and_repeats_nothing() {
    crash_at_every_step(Child::Works);
}

#[test]
fn a_failing_message_is_shown_failed_however_the_runner_dies() {
    crash_at_every_step(Child::Exits(1, "the turn failed"));
}

fn turn_row(world: &World, agent: &str, pid: u64) {
    turn_row_started(world, agent, pid, 10_000);
}

fn turn_row_started(world: &World, agent: &str, pid: u64, started: u64) {
    world.put(
        "runner-running",
        &format!("p:{agent}"),
        &[
            ("project_id", text("p")),
            ("agent_id", text(agent)),
            ("message_id", text(&format!("msg_{agent}"))),
            ("run_id", text(&format!("run_{agent}"))),
            ("pid", number(pid)),
            ("process_started_at", number(started)),
        ],
    );
    world.alive.lock().unwrap().insert(pid as u32);
}

#[test]
fn a_turn_whose_number_was_reused_is_settled_and_left_alive() {
    let world = World::new();
    world.agent_with_message("a", 1);
    // The fake always observes start 10_000; 20_000 is beyond tolerance.
    turn_row_started(&world, "a", 7001, 20_000);
    let receipt = stop(&world.runner());
    assert!(receipt.children_not_stopped.is_empty());
    assert!(world.rows("runner-running").is_empty());
    assert!(world.alive.lock().unwrap().contains(&7001));
}

#[test]
fn a_daemon_stop_refused_for_a_reused_number_still_ends_its_turns() {
    let world = World::new();
    world.agent_with_message("a", 1);
    turn_row(&world, "a", 7001);
    world.put(
        "runner-control",
        "p",
        &[
            ("wanted", text("run")),
            ("epoch", number(5)),
            ("holder_pid", number(900)),
            ("holder_started_ms", number(20_000)),
        ],
    );
    world.alive.lock().unwrap().insert(900);
    let error = wefton_agents::runner_svc::stop_runner(
        &world.runner(),
        "p",
        "human:test",
        Duration::from_millis(1),
    )
    .expect_err("a reused daemon number is refused");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("pid_identity_mismatch".into()))
    );
    assert!(world.rows("runner-running").is_empty());
    assert!(world.alive.lock().unwrap().contains(&900));
    assert!(
        !world.alive.lock().unwrap().contains(&7001),
        "the refused stop still ends the turn it swept"
    );
}

#[test]
fn a_daemon_stop_refused_for_a_reused_number_names_what_it_could_not_end() {
    let world = World::new();
    world.agent_with_message("a", 1);
    turn_row(&world, "a", 7001);
    world.put(
        "runner-control",
        "p",
        &[
            ("wanted", text("run")),
            ("epoch", number(5)),
            ("holder_pid", number(900)),
            ("holder_started_ms", number(20_000)),
        ],
    );
    world.alive.lock().unwrap().insert(900);
    world.stubborn.lock().unwrap().insert(7001);
    let error = wefton_agents::runner_svc::stop_runner(
        &world.runner(),
        "p",
        "human:test",
        Duration::from_millis(1),
    )
    .expect_err("a reused daemon number is refused");
    assert!(error.message.contains("7001"), "{}", error.message);
    assert_eq!(
        error.details.get("children_not_stopped"),
        Some(&JsonValue::String("7001".into()))
    );
}

fn stop(runner: &RunnerService) -> wefton_agents::runner_svc::DaemonStopReceipt {
    wefton_agents::runner_svc::stop_runner(runner, "p", "human:test", Duration::from_millis(1))
        .expect("stop")
}

#[test]
fn stopping_after_a_dead_runner_ends_its_turns_and_names_what_stays() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.agent_with_message("b", 2);
    turn_row(&world, "a", 7001);
    turn_row(&world, "b", 7002);
    world.stubborn.lock().unwrap().insert(7001);
    let runner = world.runner();
    // Twice: the second stop finds the same process and says so again.
    for _ in 0..2 {
        assert_eq!(stop(&runner).children_not_stopped, ["7001"]);
        assert!(!world.alive.lock().unwrap().contains(&7002));
    }
}

#[test]
fn a_forced_stop_ends_the_turns_of_the_runner_it_had_to_kill() {
    let world = World::new();
    world.agent_with_message("a", 1);
    turn_row(&world, "a", 7001);
    world.put(
        "runner-control",
        "p",
        &[
            ("wanted", text("run")),
            ("epoch", number(1)),
            ("holder_pid", number(900)),
            ("holder_started_ms", number(10_000)),
        ],
    );
    world.alive.lock().unwrap().insert(900);
    let receipt = stop(&world.runner());
    assert_eq!(receipt.method, "forced");
    assert!(receipt.stopped && receipt.children_not_stopped.is_empty());
    assert!(world.alive.lock().unwrap().is_empty());
}

#[test]
fn a_finished_child_that_cannot_be_closed_does_not_fail_the_stop() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.stop_after_sleeps.store(3, Ordering::SeqCst);
    world.refuse_close.lock().unwrap().insert("tree-1".into());
    let runner = world.runner();
    // The round returns once the watcher has seen the turn end.
    round(&runner);
    run_daemon(&runner, &daemon()).expect("the turn is over");
}

#[test]
fn a_turn_the_stop_ended_does_not_count_against_its_message() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.set(Child::Stays);
    world.stop_after_sleeps.store(2, Ordering::SeqCst);
    run_daemon(&world.runner(), &daemon()).expect("stop");
    std::thread::sleep(Duration::from_millis(200));
    assert!(world.rows("runner-wake-failures").is_empty());
}

#[test]
fn recovered_wake_failure_labels_the_reason_for_both_languages() {
    let mut found = None;
    for writes in 0..24 {
        let world = World::new();
        world.agent_with_message("a", 1);
        world.put(
            "runner-wake-failures",
            "msg_a",
            &[
                ("project_id", text("p")),
                ("count", number(2)),
                ("error", text("the runtime refused")),
            ],
        );
        let runner = world.runner_on(world.faulty(writes, None), 8);
        let _ = run_runner_once(&runner, &once());
        found = world
            .rows("runner-waiting")
            .iter()
            .find_map(|row| match row.fields.get("error") {
                Some(JsonValue::String(s)) if s.contains("the runtime refused") => Some(s.clone()),
                _ => None,
            });
        if found.is_some() {
            break;
        }
    }
    let error = found.expect("failure reason remains visible when the runner stops");
    assert!(
        error.contains("last error / 最後錯誤: the runtime refused"),
        "{error}"
    );
}

#[test]
fn failed_wake_closes_its_queued_run_after_each_interrupted_write() {
    for writes in 0..24 {
        let world = World::new();
        world.agent_with_message("a", 1);
        world.put(
            "runs",
            "run-a",
            &[
                ("runId", text("run-a")),
                ("projectId", text("p")),
                ("agentId", text("a")),
                ("requestMessageId", text("msg_a")),
                ("status", text("queued")),
            ],
        );
        world.put(
            "runs",
            "foreign",
            &[
                ("runId", text("foreign")),
                ("projectId", text("other")),
                ("agentId", text("a")),
                ("requestMessageId", text("msg_a")),
                ("status", text("queued")),
            ],
        );
        world.put(
            "runner-wake-failures",
            "msg_a",
            &[("project_id", text("p")), ("count", number(2))],
        );
        let _ = run_runner_once(&world.runner_on(world.faulty(writes, None), 8), &once());
        round(&world.runner());
        round(&world.runner());
        assert_eq!(world.state_of("msg_a"), "FAILED", "writes={writes}");
        let run = world.data.store.get_rec("runs", "run-a").unwrap();
        assert_eq!(
            run.fields.get("status"),
            Some(&text("interrupted")),
            "writes={writes}"
        );
        let foreign = world.data.store.get_rec("runs", "foreign").unwrap();
        assert_eq!(
            foreign.fields.get("status"),
            Some(&text("queued")),
            "writes={writes}"
        );
        assert_eq!(world.blockers().len(), 1, "writes={writes}");
    }
}

#[test]
fn a_failure_row_from_before_it_named_its_project_is_still_finished() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.put("runner-wake-failures", "msg_a", &[("count", number(2))]);
    round(&world.runner());
    assert_eq!(world.state_of("msg_a"), "FAILED");
    assert_eq!(world.blockers().len(), 1);
    assert_eq!(
        world.blockers()[0].fields.get("to"),
        Some(&text("agent:boss"))
    );
}

#[test]
fn stopping_waits_out_a_turn_that_is_reaped_late() {
    let world = World::new();
    world.agent_with_message("a", 1);
    turn_row(&world, "a", 7001);
    world.lag.lock().unwrap().insert(7001, 2);
    let receipt = stop(&world.runner());
    assert!(receipt.children_not_stopped.is_empty());
    assert!(world.rows("runner-running").is_empty());
}

#[test]
fn stopping_names_a_turn_that_never_goes_away_within_ten_sleeps() {
    let world = World::new();
    world.agent_with_message("a", 1);
    turn_row(&world, "a", 7001);
    world.lag.lock().unwrap().insert(7001, 100);
    let receipt = stop(&world.runner());
    assert_eq!(receipt.children_not_stopped, ["7001"]);
    assert_eq!(world.sleeps.load(Ordering::SeqCst), 10);
}

#[test]
fn a_forced_daemon_stop_waits_out_reaping_lag() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.put(
        "runner-control",
        "p",
        &[
            ("wanted", text("run")),
            ("epoch", number(1)),
            ("holder_pid", number(900)),
            ("holder_started_ms", number(10_000)),
        ],
    );
    world.alive.lock().unwrap().insert(900);
    world.lag.lock().unwrap().insert(900, 2);
    let receipt = stop(&world.runner());
    assert!(receipt.stopped);
    assert_eq!(receipt.method, "forced");
    assert!(receipt.children_not_stopped.is_empty());
}

fn waiting_notices(world: &World) -> usize {
    world
        .rows("runner-escalation")
        .into_iter()
        .filter(|row| row.id.contains("turn-not-started:a:"))
        .count()
}

#[test]
fn a_waiting_notice_goes_with_its_message_and_the_next_one_is_told_again() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.set(Child::Exits(75, "reason=held"));
    let runner = world.runner();
    let wait_for_notice = || {
        for delay in [0, 10_000, 30_000] {
            world.pass(delay);
            round(&runner);
        }
        // The next scan sees the third refusal and posts its notice.
        round(&runner);
    };
    wait_for_notice();
    assert_eq!(waiting_notices(&world), 1);
    let mut message = world.data.store.get_rec("messages", "msg_a").unwrap();
    message
        .fields
        .insert("delivery_state".into(), text("ACKNOWLEDGED"));
    world.data.store.put("messages", message.clone());
    round(&runner);
    assert_eq!(waiting_notices(&world), 0, "the row outlived its message");

    // A completed request cannot be reopened by a stale queue entry.
    // A new request waiting on the same seat still gets its own notice.
    world.pass(3_700_000);
    message.id = "msg_next".into();
    message.fields.insert("message_id".into(), text("msg_next"));
    message.fields.insert("seq".into(), number(2));
    message
        .fields
        .insert("delivery_state".into(), text("QUEUED"));
    world.data.store.put("messages", message);
    wait_for_notice();
    assert_eq!(waiting_notices(&world), 1);
}

#[test]
fn setlive_wake_settles_at_the_first_broken_off_turn() {
    // A first failure schedules the first retry. Only a stop notifies.
    let world = World::new();
    world.agent_with_message("a", 1);
    world.set(Child::Exits(1, "the turn failed"));
    let runner = world.runner().with_max_message_failures(3);
    round(&runner);
    assert_eq!(world.state_of("msg_a"), "FAILED");
    assert!(world.blockers().is_empty());
    let before = world.rows("turn-retries");
    assert_eq!(before.len(), 1);
    round(&runner);
    assert_eq!(world.rows("turn-retries"), before);
    assert!(world.blockers().is_empty());
}

#[test]
fn steer_failures_reach_configured_limit_and_notify_once() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.put(
        "runner-wake-failures",
        "msg_a",
        &[
            ("project_id", text("p")),
            ("count", number(3)),
            ("error", text("steering messages could not be read")),
        ],
    );
    let runner = world.runner().with_max_message_failures(3);
    round(&runner);
    assert_eq!(world.state_of("msg_a"), "FAILED");
    assert_eq!(world.blockers().len(), 1);
    round(&runner);
    assert_eq!(world.blockers().len(), 1);
}

#[test]
fn steer_failure_count_is_removed_after_successful_delivery() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.put(
        "runner-wake-failures",
        "msg_a",
        &[("project_id", text("p")), ("count", number(1))],
    );
    world
        .data
        .store
        .update("messages", "msg_a", None, &mut |row| {
            row.fields
                .insert("delivery_state".into(), text("ACKNOWLEDGED"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    round(&world.runner().with_max_message_failures(3));
    assert!(world.rows("runner-wake-failures").is_empty());
    assert!(world.blockers().is_empty());
}

#[test]
fn steer_failure_count_is_removed_after_another_failure() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.put(
        "runner-wake-failures",
        "msg_a",
        &[("project_id", text("p")), ("count", number(1))],
    );
    world
        .data
        .store
        .update("messages", "msg_a", None, &mut |row| {
            row.fields.insert("delivery_state".into(), text("FAILED"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    round(&world.runner().with_max_message_failures(3));
    assert!(world.rows("runner-wake-failures").is_empty());
    assert!(world.blockers().is_empty());

    let missing = World::new();
    missing.put(
        "runner-wake-failures",
        "gone",
        &[("project_id", text("p")), ("count", number(1))],
    );
    round(&missing.runner().with_max_message_failures(3));
    assert!(missing.rows("runner-wake-failures").is_empty());
}

#[test]
fn route_message_failure_uses_the_limit_from_its_recovery_batch() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.set(Child::Exits(75, "reason=held"));
    world.put(
        "runner-wake-failures",
        "msg_a",
        &[
            ("project_id", text("p")),
            ("count", number(2)),
            ("route_attempt", text("turn_a")),
        ],
    );
    round(&world.runner().with_max_message_failures(2));
    assert_eq!(world.state_of("msg_a"), "QUEUED");
    assert!(world.blockers().is_empty());
    assert_eq!(world.rows("runner-wake-failures").len(), 1);
}

#[test]
fn setlive_wake_finishes_a_marked_failure_after_its_limit_changes() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.put(
        "runner-wake-failures",
        "msg_a",
        &[("project_id", text("p")), ("count", number(1))],
    );
    world
        .data
        .store
        .update("messages", "msg_a", None, &mut |row| {
            row.fields.insert("delivery_state".into(), text("FAILED"));
            row.fields
                .insert("wake_failed".into(), JsonValue::Bool(true));
            Ok(None)
        })
        .unwrap();
    let runner = world.runner().with_max_message_failures(3);
    round(&runner);
    round(&runner);
    assert_eq!(world.blockers().len(), 1);
    assert!(world.rows("runner-wake-failures").is_empty());
}

#[test]
fn setlive_wake_final_refusal_bypasses_the_limit_and_notifies_both_readers_once() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.put(
        wefton_state_ports::leader_inbox::LEADER_RECORD,
        "p",
        &[("leaderId", text("project-leader"))],
    );
    world.set(Child::Exits(
        75,
        "unsafe link (machine_code=project_autorun_link)",
    ));
    let runner = world.runner().with_max_message_failures(3);

    round(&runner);
    assert_eq!(world.state_of("msg_a"), "FAILED");
    round(&runner);
    assert_eq!(world.spawned.load(Ordering::SeqCst), 1);
    let blockers = world.blockers();
    assert_eq!(blockers.len(), 2);
    for reader in ["agent:boss", "project-leader"] {
        assert!(
            blockers
                .iter()
                .any(|row| row.fields.get("to") == Some(&text(reader)))
        );
    }
}

fn deliver_notices(
    store: &dyn wefton_state_ports::store::StorePort,
) -> Vec<wefton_state_ports::leader_inbox::Notice> {
    let (notices, overflow) = wefton_state_ports::leader_inbox::peek_result(store, "p").unwrap();
    let mut writes = Vec::new();
    wefton_state_ports::leader_inbox::plan_seen(
        store,
        "p",
        &notices.iter().collect::<Vec<_>>(),
        overflow,
        &[],
        &mut writes,
    )
    .unwrap();
    if !writes.is_empty() {
        store.commit_batch(&writes).unwrap();
    }
    notices
}

#[test]
fn leader_inbox_reports_dropped_reminders_and_preserves_malformed() {
    use wefton_state_ports::leader_inbox::{Notice, enqueue, peek};
    let world = World::new();
    let store = world.data.as_ref().store();
    world.put("tasks", "finished", &[("state", text("DONE"))]);
    for (id, kind) in [
        ("ordinary", "info"),
        ("due:tasks:finished:1:warned", "deadline_soon"),
        ("due:tasks", "deadline_soon"),
    ] {
        let change = enqueue(
            store,
            "p",
            Notice {
                id: id.into(),
                kind: kind.into(),
                agent: "worker".into(),
                text: "details".into(),
                at_ms: 1,
            },
        )
        .unwrap();
        store.commit_batch(&[change]).unwrap();
    }
    let notices = deliver_notices(store);
    assert!(notices.iter().any(|n| n.id == "ordinary"));
    assert_eq!(notices.len(), 2);
    assert!(
        notices
            .iter()
            .any(|n| n.id == "due:tasks" && n.text.contains("Malformed"))
    );
    let (remaining, _) = peek(store, "p");
    assert!(remaining.is_empty());
    assert!(deliver_notices(store).is_empty());
    let kept = store.list("leader-inbox-bad", &|_| true).unwrap();
    assert_eq!(kept.len(), 1);
}

#[test]
fn leader_inbox_unreadable_reminder_does_not_block_good_notice() {
    use wefton_state_ports::leader_inbox::{Notice, enqueue};
    let world = World::new();
    let store = world.data.as_ref().store();
    world.put("tasks", "unreadable", &[("state", text("READY"))]);
    for id in ["due:tasks:unreadable:1:warned", "ordinary"] {
        let change = enqueue(
            store,
            "p",
            Notice {
                id: id.into(),
                kind: if id.starts_with("due:") {
                    "deadline_soon"
                } else {
                    "info"
                }
                .into(),
                agent: "worker".into(),
                text: "details".into(),
                at_ms: 1,
            },
        )
        .unwrap();
        store.commit_batch(&[change]).unwrap();
    }
    let faulty = world.faulty(100, Some(("tasks", 100)));
    let notices = deliver_notices(faulty.as_ref());
    assert!(notices.iter().any(|n| n.id == "ordinary"));
    assert!(
        notices
            .iter()
            .any(|n| n.id.contains("unreadable") && n.text.contains("details"))
    );
    assert!(deliver_notices(faulty.as_ref()).is_empty());
    assert_eq!(store.list("leader-inbox-bad", &|_| true).unwrap().len(), 1);
}

#[test]
fn promises_runner_clock_jump_observes_each_deadline_stage_once() {
    let world = World::new();
    let runner = world.runner();
    world.put(
        "tasks",
        "task_due",
        &[
            ("projectId", text("p")),
            ("state", text("READY")),
            ("dueSince", number(1_000_000)),
            ("dueAt", number(1_100_000)),
        ],
    );

    let take = || {
        deliver_notices(world.data.as_ref().store())
            .into_iter()
            .map(|notice| notice.kind)
            .collect::<Vec<_>>()
    };
    round(&runner);
    world.now_ms.store(1_089_999, Ordering::SeqCst);
    round(&runner);
    assert!(take().is_empty());
    world.now_ms.store(1_090_000, Ordering::SeqCst);
    round(&runner);
    let (pending, _) = wefton_state_ports::leader_inbox::peek(world.data.as_ref().store(), "p");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].kind, "deadline_soon");

    world.pass(7_200_000);
    round(&runner);
    assert_eq!(take(), ["deadline_overdue"]);
    world.now_ms.store(1_095_000, Ordering::SeqCst);
    round(&runner);
    world.pass(600_000);
    round(&runner);
    assert!(take().is_empty());
}

#[test]
fn idle_daemon_scans_message_history_independently_of_seat_count() {
    let scans = |seats| {
        let world = World::new();
        for i in 0..seats {
            world.put(
                "agents",
                &format!("worker-{i}"),
                &[
                    ("projectId", text("p")),
                    ("role", text("worker")),
                    ("status", text("IDLE")),
                ],
            );
        }
        world.put(
            "messages",
            "old",
            &[
                ("to", text("worker-0")),
                ("delivery_state", text("ACKNOWLEDGED")),
            ],
        );
        world.stop_after_sleeps.store(1, Ordering::SeqCst);
        let state = world.faulty(i64::MAX, None);
        run_daemon(&world.runner_on(state.clone(), 8), &daemon()).unwrap();
        assert_eq!(world.spawned.load(Ordering::SeqCst), 0);
        state.message_scans.load(Ordering::Relaxed)
    };
    let one = scans(1);
    assert!(one > 0);
    assert_eq!(scans(30), one);
}

#[test]
fn quota_scan_reads_one_catalog_per_round_across_waiting_seats() {
    let world = World::new();
    world.agent_with_message("a", 1);
    world.agent_with_message("b", 2);
    let state = world.faulty(i64::MAX, None);
    let runner = world.runner_on(state.clone(), 8).with_holds(Arc::new(|_| {
        Ok(vec![wefton_agents::runner_svc::RunnerHold {
            pool: "runtime_a".into(),
            quota_group: "default".into(),
            class: "quota".into(),
            next_eligible: None,
            agent: None,
            note: None,
        }])
    }));
    for expected in 1..=2 {
        round(&runner);
        assert_eq!(world.rows("runner-waiting").len(), 2);
        assert_eq!(state.catalog_reads.load(Ordering::Relaxed), expected);
    }
}
