//! No gap between start and drop. Both sides write
//! first, then look: the start writes its row before the child exists
//! and reads the task once more after the running row; the drop commits
//! first, then reads both rows. One of the two always sees the other.
//!
//! The drop at every step of a start (stop points), twenty starts, plus
//! the runner killed in the gap. The production entries under test are
//! `test_spawn_child` (the start) and `test_reap_children` (recovery);
//! the drop's own scan is covered at the CLI.
//!
//! A force-waive close that commits in the pause
//! between a review's claim and its starting row. The start proceeds
//! past its recheck (it only ends itself for a dropped task); the
//! child it spawns is `session run`, which re-reads the task and
//! refuses the review — the copy is detached — before the vendor could
//! start in the removed folder.
#![cfg(all(target_os = "linux", feature = "test-runtime"))]

use std::collections::{BTreeMap, HashMap};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

use wefton_agents::runner_svc::{
    RunnerService, runner_service,
    wake::{
        WakeConfig, test_reap_children, test_reconcile_orphan, test_reconcile_uncertain,
        test_spawn_child,
    },
};
use wefton_contracts::platform_tree_records::{ProcessTreeIdentity, TreeCloseStatus};
use wefton_execution_ports::process::{
    ChildExit, ChildHandle, ProcessSpawnRequest, Reconciled, SpawnOutcome, SpawnReconcileToken,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{StatePorts, StorePort as _, StoredRecord};

#[allow(dead_code)]
#[path = "common/runner_svc_fakes.rs"]
mod runner_svc_fakes;
use runner_svc_fakes::{MemState, MemStore, NoBackend, NoSessions, TestClock, TestHost, TestProbe};

const PROJECT: &str = "gap";
const STARTING: &str = "runner-starting";
const RUNNING: &str = "runner-running";
const TIP: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const STOPS: [&str; 6] = [
    "claimed",
    "starting-written",
    "spawned",
    "identity-recorded",
    "running-written",
    "task-rechecked",
];

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn field(row: &StoredRecord, key: &str) -> Option<String> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    }
}

fn field_u64(row: &StoredRecord, key: &str) -> Option<u64> {
    match row.fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
        _ => None,
    }
}

fn put(store: &MemStore, collection: &str, id: &str, pairs: &[(&str, JsonValue)]) {
    store.put(
        collection,
        StoredRecord {
            id: id.into(),
            version: 1,
            fields: pairs
                .iter()
                .map(|(key, value)| ((*key).to_string(), value.clone()))
                .collect(),
        },
    );
}

fn unsupported(what: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("{what} unavailable"),
        details: BTreeMap::new(),
    }
}

/// A process port whose children are real `sleep` processes, so a killed
/// child is really dead. It only ever touches processes it started
/// itself, and refuses pid 0, 1, and anything outside its own table.
struct SleepProcess {
    next_tree: AtomicU64,
    children: Mutex<HashMap<u32, std::process::Child>>,
    spawned: Mutex<Vec<u32>>,
}

impl SleepProcess {
    fn new() -> Self {
        Self {
            next_tree: AtomicU64::new(1),
            children: Mutex::new(HashMap::new()),
            spawned: Mutex::new(Vec::new()),
        }
    }

    fn identity(&self, pid: u32) -> ProcessTreeIdentity {
        use wefton_contracts::platform_tree_records::{AssignmentStatus, SupervisionMechanism};
        let tree = self.next_tree.fetch_add(1, Ordering::SeqCst);
        ProcessTreeIdentity {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: format!("gap-{tree}"),
            scope: wefton_contracts::platform_records::PlatformScope {
                os: "test".into(),
                user_identity: "test".into(),
                data_dir_identity: "test".into(),
                project_id: Some(PROJECT.into()),
            },
            reason_code: "test".into(),
            tree_id: format!("gap-tree-{tree}"),
            work_identity_ref: "work".into(),
            owner_epoch: 1,
            boot_identity: "boot".into(),
            root_pid: pid,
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
        }
    }

    fn spawned(&self) -> Vec<u32> {
        self.spawned.lock().expect("spawned").clone()
    }

    /// Ends every child this port still holds (test cleanup only).
    fn kill_all(&self) {
        let mut children = self.children.lock().expect("children");
        for (_, mut child) in children.drain() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl wefton_execution_ports::process::ProcessPort for SleepProcess {
    fn wait_exit(
        &self,
        tree: &ProcessTreeIdentity,
        deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        let budget = std::time::Duration::from_millis(deadline.remaining_ms.min(5_000));
        let start = std::time::Instant::now();
        loop {
            let mut children = self.children.lock().expect("children");
            let Some(child) = children.get_mut(&tree.root_pid) else {
                // Reaped elsewhere: report it gone so no watcher spins.
                return Ok(Some(ChildExit {
                    exit_code: None,
                    signal: Some("gone".to_string()),
                }));
            };
            if let Some(status) = child.try_wait().expect("try_wait") {
                children.remove(&tree.root_pid);
                return Ok(Some(ChildExit {
                    exit_code: status.code(),
                    signal: None,
                }));
            }
            drop(children);
            if start.elapsed() >= budget {
                return Ok(None);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(unsupported("spawn_detached"))
    }

    fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        let child = std::process::Command::new("sleep")
            .arg("300")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("sleep spawns");
        // The child runs before its row exists, like any spawn.
        let pid = child.id();
        assert!(pid > 1, "a real child pid");
        self.children.lock().expect("children").insert(pid, child);
        self.spawned.lock().expect("spawned").push(pid);
        Ok(ChildHandle {
            tree: self.identity(pid),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(std::io::empty()),
            stderr: Box::new(std::io::empty()),
        })
    }

    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        Err(unsupported("check_fresh_identity"))
    }

    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(unsupported("sample_activity"))
    }

    fn close_tree(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        use wefton_contracts::platform_tree_records::TreeCloseResult;
        let pid = request.tree.root_pid;
        let status = if pid <= 1 {
            TreeCloseStatus::Refused
        } else if let Some(mut child) = self.children.lock().expect("children").remove(&pid) {
            let _ = child.kill();
            let _ = child.wait();
            TreeCloseStatus::VerifiedDead
        } else if std::path::Path::new(&format!("/proc/{pid}")).exists() {
            // Not ours: never touch it, only report what the kernel says.
            TreeCloseStatus::CleanupUnconfirmed
        } else {
            TreeCloseStatus::AlreadyGone
        };
        Ok(TreeCloseResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status,
            tree_id: request.tree.tree_id.clone(),
            verified_scopes: Vec::new(),
            unconfirmed_scopes: Vec::new(),
            exit_code: None,
            signal: None,
            pending_operation_id: None,
        })
    }
}

fn alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
}

struct Rig {
    state: Arc<MemState>,
    process: Arc<SleepProcess>,
}

impl Rig {
    fn new() -> Self {
        Self {
            state: Arc::new(MemState {
                store: MemStore::default(),
            }),
            process: Arc::new(SleepProcess::new()),
        }
    }

    fn seed(&self, agent: &str, message: &str, task: &str) {
        put(
            &self.state.store,
            "agents",
            agent,
            &[("projectId", text(PROJECT)), ("role", text("worker"))],
        );
        let body = JsonValue::Object(BTreeMap::from([("text".to_string(), text("work"))]));
        put(
            &self.state.store,
            "messages",
            message,
            &[
                ("project_id", text(PROJECT)),
                ("message_id", text(message)),
                ("delivery_state", text("QUEUED")),
                ("from", text("human:test")),
                ("to", text(agent)),
                ("type", text("TASK_ASSIGN")),
                ("task_id", text(task)),
                ("body", body),
                ("seq", JsonValue::Number(JsonNumber::Unsigned(1))),
            ],
        );
        put(
            &self.state.store,
            "tasks",
            task,
            &[
                ("projectId", text(PROJECT)),
                ("state", text("ASSIGNED")),
                ("assignee", text(agent)),
            ],
        );
    }

    /// A review start's rows, bound the way the wake binds them: the
    /// review request, its outbox row (ready, this revision), the queued
    /// run, and the REPORTED task with the review copy attached.
    fn seed_review(&self, agent: &str, message: &str, task: &str, run: &str) {
        put(
            &self.state.store,
            "agents",
            agent,
            &[("projectId", text(PROJECT)), ("role", text("reviewer"))],
        );
        let body = JsonValue::Object(BTreeMap::from([
            ("kind".to_string(), text("review_request")),
            ("taskId".to_string(), text(task)),
            (
                "reportRevision".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            ),
        ]));
        put(
            &self.state.store,
            "messages",
            message,
            &[
                ("project_id", text(PROJECT)),
                ("message_id", text(message)),
                ("delivery_state", text("QUEUED")),
                ("from", text("human:test")),
                ("to", text(agent)),
                ("type", text("REVIEW_REQUEST")),
                ("task_id", text(task)),
                ("body", body),
                ("seq", JsonValue::Number(JsonNumber::Unsigned(1))),
            ],
        );
        put(
            &self.state.store,
            "review-outbox",
            message,
            &[
                ("projectId", text(PROJECT)),
                ("task", text(task)),
                ("state", text("ready")),
                ("part", text("_single")),
                ("revision", JsonValue::Number(JsonNumber::Unsigned(1))),
                ("oid", text(TIP)),
                ("reviewer", text(agent)),
                ("request", text(message)),
                ("runId", text(run)),
            ],
        );
        put(
            &self.state.store,
            "runs",
            run,
            &[
                ("runId", text(run)),
                ("projectId", text(PROJECT)),
                ("agentId", text(agent)),
                ("taskId", text(task)),
                ("status", text("queued")),
                ("requestMessageId", text(message)),
            ],
        );
        let copy = JsonValue::Object(BTreeMap::from([
            ("dir".to_string(), text("/tmp/gap-copy/files")),
            ("reviewerAgentId".to_string(), text(agent)),
            (
                "reportRevision".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            ),
        ]));
        put(
            &self.state.store,
            "tasks",
            task,
            &[
                ("projectId", text(PROJECT)),
                ("state", text("REPORTED")),
                ("assignee", text("worker")),
                ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
                ("tip", text(TIP)),
                ("reviewRequestMessageId", text(message)),
                ("reviewerAgentId", text(agent)),
                ("reviewCopy", copy),
            ],
        );
    }

    /// The force-waive close's commit, as the start sees it: the task
    /// DONE or still REPORTED with a waiver for its report, the review copy
    /// detached, its message withdrawn. (The audited commit itself is
    /// the close's own tested business.)
    fn commit_waive_close(&self, message: &str, task: &str, state: &str) {
        let waiver = JsonValue::Object(BTreeMap::from([
            ("reason".to_string(), text("ship it")),
            ("by".to_string(), text("human:test")),
            ("at".to_string(), text("2026-12-28T00:00:00Z")),
            (
                "reportRevision".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(1)),
            ),
            ("tip".to_string(), text(TIP)),
        ]));
        let version = self
            .state
            .store
            .get_rec("tasks", task)
            .expect("the task stands")
            .version;
        self.state
            .store
            .update("tasks", task, Some(version), &mut |row| {
                row.fields.insert("state".into(), text(state));
                row.fields.insert("reviewWaiver".into(), waiver.clone());
                row.fields.insert("reviewCopy".into(), JsonValue::Null);
                Ok(Some(row.clone()))
            })
            .unwrap();
        let version = self
            .state
            .store
            .get_rec("messages", message)
            .expect("the message stands")
            .version;
        self.state
            .store
            .update("messages", message, Some(version), &mut |row| {
                row.fields
                    .insert("delivery_state".into(), text("WITHDRAWN"));
                Ok(Some(row.clone()))
            })
            .unwrap();
    }

    /// The drop's commit, as the start sees it: the task CANCELLED by a
    /// drop, its message withdrawn. (The audited commit itself is the
    /// drop's own tested business.)
    fn commit_drop(&self, message: &str, task: &str) {
        let version = self
            .state
            .store
            .get_rec("tasks", task)
            .expect("the task stands")
            .version;
        self.state
            .store
            .update("tasks", task, Some(version), &mut |row| {
                row.fields.insert("state".into(), text("CANCELLED"));
                row.fields
                    .insert("droppedAt".into(), text("2026-12-28T00:00:00Z"));
                row.fields.insert("dropReason".into(), text("gap test"));
                Ok(Some(row.clone()))
            })
            .unwrap();
        let version = self
            .state
            .store
            .get_rec("messages", message)
            .expect("the message stands")
            .version;
        self.state
            .store
            .update("messages", message, Some(version), &mut |row| {
                row.fields
                    .insert("delivery_state".into(), text("WITHDRAWN"));
                Ok(Some(row.clone()))
            })
            .unwrap();
    }

    fn service(
        &self,
        stops: std::sync::mpsc::Sender<String>,
        release: Arc<Mutex<std::sync::mpsc::Receiver<()>>>,
    ) -> RunnerService {
        runner_service(
            self.state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            Arc::new(TestClock {
                state: self.state.clone(),
                sleeps: Mutex::new(Vec::new()),
            }),
            Arc::new(TestProbe {
                state: self.state.clone(),
                always_dead: false,
            }),
            Arc::new(TestHost { available: true }),
            self.process.clone(),
        )
        .with_test_spawn_stops(move |step| {
            stops.send(step.to_string()).expect("step out");
            release.lock().expect("release").recv().expect("release");
        })
    }

    fn wake() -> WakeConfig {
        WakeConfig {
            exe: std::path::PathBuf::from("sleep"),
            cwd: std::path::PathBuf::from("/tmp"),
            data_dir: std::path::PathBuf::from("/tmp"),
            environment: BTreeMap::new(),
            actor: "human:test".to_string(),
            max_concurrent: 4,
            per_runtime: BTreeMap::new(),
            memory_floor_mb: Some(0),
            max_starts_per_round: 4,
            turn_timeout_ms: 30_000,
        }
    }
}

/// One start with the drop committed exactly at `at`: before the
/// recheck the start ends its own child and settles both rows; after it
/// the start wins and the drop's own scan applies instead.
fn one_start_drop(iter: usize, at: &str) {
    let rig = Rig::new();
    let agent = format!("seat-{iter}");
    let message = format!("msg-{iter}");
    let task = format!("task-{iter}");
    rig.seed(&agent, &message, &task);
    let (stops_tx, stops_rx) = std::sync::mpsc::channel::<String>();
    let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
    let go_rx = Arc::new(Mutex::new(go_rx));
    let service = rig.service(stops_tx, go_rx);
    let wake = Rig::wake();
    let agent_name = agent.clone();
    let message_name = message.clone();
    let spawn = std::thread::spawn(move || {
        test_spawn_child(&service, &wake, PROJECT, &agent_name, &message_name)
    });
    // Every stop is acknowledged; the drop commits exactly at `at`.
    for _ in 0..STOPS.len() {
        let step = stops_rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the start reaches its stops");
        if step == at {
            rig.commit_drop(&message, &task);
        }
        go_tx.send(()).expect("release");
    }
    let (started, done) = spawn.join().expect("the start ends").expect("no error");
    let store = rig.state.store();
    let starting = store.get(STARTING, &format!("{PROJECT}:{agent}")).unwrap();
    let running = store.get(RUNNING, &format!("{PROJECT}:{agent}")).unwrap();
    if at == "task-rechecked" {
        // The drop landed after the read: the start wins, and the drop
        // ends the running turn through its own scan instead.
        assert!(started, "iter {iter}: the start wins past its recheck");
        assert!(starting.is_none(), "iter {iter}: no starting row left");
        let row = running.expect("iter {iter}: the running row stands");
        let pid = field_u64(&row, "pid").expect("the row names its child");
        let pid = u32::try_from(pid).expect("a real pid");
        assert!(alive(pid), "iter {iter}: the child runs");
        assert_eq!(
            store
                .get("messages", &message)
                .unwrap()
                .and_then(|row| field(&row, "delivery_state")),
            Some("WITHDRAWN".to_string()),
            "iter {iter}: the drop still withdrew the message"
        );
        // Cleanup is the drop's ordinary end, minus the signal: the child
        // dies, the watcher settles the row.
        rig.process.kill_all();
        let done = done.expect("a watcher");
        done.recv_timeout(std::time::Duration::from_secs(15))
            .expect("the watcher settles");
        assert!(
            store
                .get(RUNNING, &format!("{PROJECT}:{agent}"))
                .unwrap()
                .is_none(),
            "iter {iter}: the running row settles"
        );
    } else {
        // The drop committed before the recheck: the start ends its own
        // child at once and settles both rows.
        assert!(!started, "iter {iter}: the start withdraws at {at}");
        assert!(starting.is_none(), "iter {iter}: no starting row left");
        assert!(running.is_none(), "iter {iter}: no running row left");
        assert!(
            done.is_none(),
            "iter {iter}: no watcher for a withdrawn start"
        );
        for pid in rig.process.spawned() {
            assert!(!alive(pid), "iter {iter}: the own child is dead");
        }
        assert_eq!(
            store
                .get("messages", &message)
                .unwrap()
                .and_then(|row| field(&row, "delivery_state")),
            Some("WITHDRAWN".to_string()),
            "iter {iter}: the message stays withdrawn"
        );
    }
}

/// The drop at every step of a start, twenty starts: before the recheck
/// the start always ends its own child and settles both rows. Past the
/// recheck the start wins and the drop's scan ends the running turn
/// instead (covered at the CLI).
#[test]
fn drop_at_every_step_of_a_start_never_loses_the_turn() {
    for round in 0..4 {
        for (stop, at) in STOPS.iter().enumerate() {
            one_start_drop(round * STOPS.len() + stop, at);
        }
    }
}

/// A review claimed before a waiver must stop even if it missed the stop scan.
fn one_start_waive_close(iter: usize, state: &str) {
    let rig = Rig::new();
    let agent = format!("reviewer-{iter}");
    let message = format!("review-msg-{iter}");
    let task = format!("review-task-{iter}");
    let run = format!("review-run-{iter}");
    rig.seed_review(&agent, &message, &task, &run);
    let (stops_tx, stops_rx) = std::sync::mpsc::channel::<String>();
    let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
    let go_rx = Arc::new(Mutex::new(go_rx));
    let service = rig.service(stops_tx, go_rx);
    let wake = Rig::wake();
    let agent_name = agent.clone();
    let message_name = message.clone();
    let spawn = std::thread::spawn(move || {
        test_spawn_child(&service, &wake, PROJECT, &agent_name, &message_name)
    });
    // Every stop is acknowledged; the waive close commits at `claimed`.
    for _ in 0..STOPS.len() {
        let step = stops_rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the start reaches its stops");
        if step == "claimed" {
            rig.commit_waive_close(&message, &task, state);
        }
        go_tx.send(()).expect("release");
    }
    let (started, done) = spawn.join().expect("the start ends").expect("no error");
    let store = rig.state.store();
    assert!(!started && done.is_none(), "iter {iter}: no active review");
    for collection in [STARTING, RUNNING] {
        assert!(
            store
                .get(collection, &format!("{PROJECT}:{agent}"))
                .unwrap()
                .is_none(),
            "iter {iter}: {collection}"
        );
    }
    let children = rig.process.spawned();
    assert_eq!(children.len(), 1);
    for pid in children {
        assert!(pid > 1 && !alive(pid), "iter {iter}: the child is gone");
    }
    assert_eq!(
        store
            .get("messages", &message)
            .unwrap()
            .and_then(|row| field(&row, "delivery_state")),
        Some("WITHDRAWN".to_string()),
        "iter {iter}: the close still withdrew the message"
    );
}

#[test]
fn force_waive_close_between_claim_and_starting_row_stops_review() {
    for iter in 0..4 {
        one_start_waive_close(iter, if iter % 2 == 0 { "REPORTED" } else { "DONE" });
    }
}

/// The runner dies in the gap (starting row, live child, no running
/// row): recovery settles the row like a lost turn of a dropped task
/// and starts nothing again. The orphaned child is the test's own to
/// reap.
#[test]
fn recovery_settles_a_start_abandoned_in_the_gap() {
    for dropped in [false, true] {
        let rig = Rig::new();
        let agent = format!("seat-abandoned-{dropped}");
        let message = format!("msg-abandoned-{dropped}");
        let task = format!("task-abandoned-{dropped}");
        rig.seed(&agent, &message, &task);
        if dropped {
            rig.commit_drop(&message, &task);
        }
        // The gap: the starting row is down, the child runs, no running
        // row exists. Then the runner dies: nothing more runs here.
        let mut orphan = std::process::Command::new("sleep")
            .arg("300")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("the orphan runs");
        let orphan_pid = orphan.id();
        put(
            &rig.state.store,
            STARTING,
            &format!("{PROJECT}:{agent}"),
            &[
                ("project_id", text(PROJECT)),
                ("agent_id", text(&agent)),
                ("message_id", text(&message)),
                ("run_id", text("run-gap")),
                (
                    "started_ms",
                    JsonValue::Number(JsonNumber::Unsigned(1_700_000_000_000)),
                ),
                (
                    "pid",
                    JsonValue::Number(JsonNumber::Unsigned(u64::from(orphan_pid))),
                ),
            ],
        );

        // A new runner boots and reaps: the row settles, nothing starts
        // again, with the orphan still alive throughout.
        assert!(alive(orphan_pid));
        let service = runner_service(
            rig.state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            Arc::new(TestClock {
                state: rig.state.clone(),
                sleeps: Mutex::new(Vec::new()),
            }),
            Arc::new(TestProbe {
                state: rig.state.clone(),
                always_dead: false,
            }),
            Arc::new(TestHost { available: true }),
            rig.process.clone(),
        );
        test_reap_children(&service, PROJECT).expect("recovery runs");
        let store = rig.state.store();
        assert!(
            store
                .get(STARTING, &format!("{PROJECT}:{agent}"))
                .unwrap()
                .is_none(),
            "dropped={dropped}: the starting row settles"
        );
        assert!(
            store
                .get(RUNNING, &format!("{PROJECT}:{agent}"))
                .unwrap()
                .is_none(),
            "dropped={dropped}: no running row appears"
        );
        assert!(
            rig.process.spawned().is_empty(),
            "dropped={dropped}: recovery starts nothing"
        );
        let state = store
            .get("messages", &message)
            .unwrap()
            .and_then(|row| field(&row, "delivery_state"));
        if dropped {
            assert_eq!(state, Some("WITHDRAWN".to_string()));
        } else {
            // Still queued: the next ordinary wake starts it fresh.
            assert_eq!(state, Some("QUEUED".to_string()));
        }
        orphan.kill().expect("the test reaps its own");
        orphan.wait().expect("reaped");
        assert!(!alive(orphan_pid));
    }
}

/// A process port whose spawn leaves ownership uncertain: a real `sleep`
/// child runs underneath, adopted when the token reconciles. It only
/// ever touches processes it started itself.
struct UncertainOnce {
    next_tree: AtomicU64,
    children: Mutex<HashMap<u32, std::process::Child>>,
    spawned: Mutex<Vec<u32>>,
    pending: Mutex<Option<u32>>,
}

impl UncertainOnce {
    fn new() -> Self {
        Self {
            next_tree: AtomicU64::new(1),
            children: Mutex::new(HashMap::new()),
            spawned: Mutex::new(Vec::new()),
            pending: Mutex::new(None),
        }
    }

    fn identity(&self, pid: u32) -> ProcessTreeIdentity {
        use wefton_contracts::platform_tree_records::{AssignmentStatus, SupervisionMechanism};
        let tree = self.next_tree.fetch_add(1, Ordering::SeqCst);
        ProcessTreeIdentity {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: format!("gap-uncertain-{tree}"),
            scope: wefton_contracts::platform_records::PlatformScope {
                os: "test".into(),
                user_identity: "test".into(),
                data_dir_identity: "test".into(),
                project_id: Some(PROJECT.into()),
            },
            reason_code: "test".into(),
            tree_id: format!("gap-uncertain-tree-{tree}"),
            work_identity_ref: "work".into(),
            owner_epoch: 1,
            boot_identity: "boot".into(),
            root_pid: pid,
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
        }
    }

    fn spawn_sleep(&self) -> u32 {
        let child = std::process::Command::new("sleep")
            .arg("300")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("sleep spawns");
        let pid = child.id();
        assert!(pid > 1, "a real child pid");
        self.children.lock().expect("children").insert(pid, child);
        self.spawned.lock().expect("spawned").push(pid);
        pid
    }

    fn handle(&self, pid: u32) -> ChildHandle {
        ChildHandle {
            tree: self.identity(pid),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(std::io::empty()),
            stderr: Box::new(std::io::empty()),
        }
    }

    fn spawned(&self) -> Vec<u32> {
        self.spawned.lock().expect("spawned").clone()
    }
}

impl wefton_execution_ports::process::ProcessPort for UncertainOnce {
    fn spawn_owned(&self, _request: &ProcessSpawnRequest) -> SpawnOutcome {
        let pid = self.spawn_sleep();
        *self.pending.lock().expect("pending") = Some(pid);
        SpawnOutcome::Uncertain {
            token: SpawnReconcileToken("gap-token-1".to_string()),
            root_pid: Some(pid),
        }
    }

    fn reconcile_uncertain(&self, token: &SpawnReconcileToken) -> Result<Reconciled, WeftonError> {
        let pending = self.pending.lock().expect("pending").take();
        match pending {
            Some(pid) if token.0 == "gap-token-1" => Ok(Reconciled::Adopted(self.handle(pid))),
            _ => Ok(Reconciled::StillPending),
        }
    }

    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        Err(unsupported("wait_exit"))
    }

    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(unsupported("spawn_detached"))
    }

    fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        let pid = self.spawn_sleep();
        Ok(self.handle(pid))
    }

    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        Err(unsupported("check_fresh_identity"))
    }

    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(unsupported("sample_activity"))
    }

    fn close_tree(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        use wefton_contracts::platform_tree_records::TreeCloseResult;
        let pid = request.tree.root_pid;
        let status = if pid <= 1 {
            TreeCloseStatus::Refused
        } else if let Some(mut child) = self.children.lock().expect("children").remove(&pid) {
            let _ = child.kill();
            let _ = child.wait();
            TreeCloseStatus::VerifiedDead
        } else if std::path::Path::new(&format!("/proc/{pid}")).exists() {
            // Not ours: never touch it, only report what the kernel says.
            TreeCloseStatus::CleanupUnconfirmed
        } else {
            TreeCloseStatus::AlreadyGone
        };
        Ok(TreeCloseResult {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            status,
            tree_id: request.tree.tree_id.clone(),
            verified_scopes: Vec::new(),
            unconfirmed_scopes: Vec::new(),
            exit_code: None,
            signal: None,
            pending_operation_id: None,
        })
    }
}

/// A start whose outcome is uncertain keeps its row
/// (state `uncertain`, with the token) until the runner's reconciliation.
/// When the task was dropped meanwhile, reconciliation ends the adopted
/// child and settles both rows; no turn runs.
#[test]
fn uncertain_start_of_a_dropped_task_ends_on_reconcile() {
    let rig = Rig::new();
    let agent = "seat-uncertain";
    let message = "msg-uncertain";
    let task = "task-uncertain";
    rig.seed(agent, message, task);
    let process = Arc::new(UncertainOnce::new());
    let service = runner_service(
        rig.state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        Arc::new(TestClock {
            state: rig.state.clone(),
            sleeps: Mutex::new(Vec::new()),
        }),
        Arc::new(TestProbe {
            state: rig.state.clone(),
            always_dead: false,
        }),
        Arc::new(TestHost { available: true }),
        process.clone(),
    );
    let wake = Rig::wake();
    let (started, done) =
        test_spawn_child(&service, &wake, PROJECT, agent, message).expect("no error");
    assert!(started, "an uncertain start counts against the limits");
    assert!(done.is_none(), "no watcher before reconciliation");
    let store = rig.state.store();
    let row = store
        .get(STARTING, &format!("{PROJECT}:{agent}"))
        .unwrap()
        .expect("the starting row is kept");
    assert_eq!(field(&row, "state").as_deref(), Some("uncertain"));
    assert_eq!(field(&row, "token").as_deref(), Some("gap-token-1"));
    let reservation = store
        .get("runner-wake-uncertain", &format!("{PROJECT}:{agent}"))
        .unwrap()
        .expect("the reservation stands");
    assert_eq!(field(&reservation, "token").as_deref(), Some("gap-token-1"));
    // The drop commits while ownership is still uncertain.
    rig.commit_drop(message, task);
    let running =
        test_reconcile_uncertain(&service, &wake, PROJECT, agent).expect("reconcile runs");
    assert!(!running, "no turn runs for a dropped task");
    for pid in process.spawned() {
        assert!(!alive(pid), "the adopted child is dead");
    }
    assert!(
        store
            .get(STARTING, &format!("{PROJECT}:{agent}"))
            .unwrap()
            .is_none(),
        "the starting row settles"
    );
    assert!(
        store
            .get("runner-wake-uncertain", &format!("{PROJECT}:{agent}"))
            .unwrap()
            .is_none(),
        "the reservation settles"
    );
    assert!(
        store
            .get(RUNNING, &format!("{PROJECT}:{agent}"))
            .unwrap()
            .is_none(),
        "no running row appears"
    );
}

/// A process port whose reconcile proves the uncertain child absent:
/// the launch never produced one. Nothing else is ever called.
struct AbsentOnce;

impl wefton_execution_ports::process::ProcessPort for AbsentOnce {
    fn spawn_owned(&self, _request: &ProcessSpawnRequest) -> SpawnOutcome {
        SpawnOutcome::Refused(unsupported("spawn_owned"))
    }

    fn reconcile_uncertain(&self, token: &SpawnReconcileToken) -> Result<Reconciled, WeftonError> {
        assert_eq!(token.0, "gap-token-1", "the token survives the kill");
        Ok(Reconciled::ClosedAbsent("gap-absent".to_string()))
    }

    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        Err(unsupported("wait_exit"))
    }

    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(unsupported("spawn_detached"))
    }

    fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        Err(unsupported("spawn"))
    }

    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        Err(unsupported("check_fresh_identity"))
    }

    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(unsupported("sample_activity"))
    }

    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        Err(unsupported("close_tree"))
    }
}

/// The maker is killed between writing the reconcile token and marking
/// its starting row: recovery treats the unmarked row as uncertain
/// (never abandoned), and the pair only goes when reconciliation proves
/// the child absent.
#[test]
fn recovery_keeps_a_start_killed_between_token_and_mark() {
    let rig = Rig::new();
    let agent = "seat-kill";
    let message = "msg-kill";
    let task = "task-kill";
    rig.seed(agent, message, task);
    // The kill between the two writes: the reservation carries the
    // token, the starting row has no mark yet. The maybe-child runs.
    let mut orphan = std::process::Command::new("sleep")
        .arg("300")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("the orphan runs");
    let orphan_pid = orphan.id();
    put(
        &rig.state.store,
        "runner-wake-uncertain",
        &format!("{PROJECT}:{agent}"),
        &[
            ("project_id", text(PROJECT)),
            ("agent_id", text(agent)),
            ("message_id", text(message)),
            ("run_id", text("run-kill")),
            (
                "started_ms",
                JsonValue::Number(JsonNumber::Unsigned(1_700_000_000_000)),
            ),
            ("token", text("gap-token-1")),
        ],
    );
    put(
        &rig.state.store,
        STARTING,
        &format!("{PROJECT}:{agent}"),
        &[
            ("project_id", text(PROJECT)),
            ("agent_id", text(agent)),
            ("message_id", text(message)),
            ("run_id", text("run-kill")),
            (
                "started_ms",
                JsonValue::Number(JsonNumber::Unsigned(1_700_000_000_000)),
            ),
        ],
    );
    let service = runner_service(
        rig.state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        Arc::new(TestClock {
            state: rig.state.clone(),
            sleeps: Mutex::new(Vec::new()),
        }),
        Arc::new(TestProbe {
            state: rig.state.clone(),
            always_dead: false,
        }),
        Arc::new(TestHost { available: true }),
        Arc::new(AbsentOnce),
    );
    let wake = Rig::wake();
    // Recovery leaves the pair alone: unmarked but tokened is uncertain.
    test_reap_children(&service, PROJECT).expect("recovery runs");
    let store = rig.state.store();
    assert!(
        store
            .get(STARTING, &format!("{PROJECT}:{agent}"))
            .unwrap()
            .is_some(),
        "the unmarked row is not abandoned"
    );
    assert!(
        store
            .get("runner-wake-uncertain", &format!("{PROJECT}:{agent}"))
            .unwrap()
            .is_some(),
        "the reservation stands"
    );
    assert!(alive(orphan_pid), "recovery kills nothing");
    // Proved absent, both go.
    assert!(
        !test_reconcile_uncertain(&service, &wake, PROJECT, agent).expect("reconcile runs"),
        "no turn runs for a proved-absent child"
    );
    assert!(
        store
            .get(STARTING, &format!("{PROJECT}:{agent}"))
            .unwrap()
            .is_none(),
        "the starting row goes once proved absent"
    );
    assert!(
        store
            .get("runner-wake-uncertain", &format!("{PROJECT}:{agent}"))
            .unwrap()
            .is_none(),
        "the reservation goes once proved absent"
    );
    orphan.kill().expect("the test reaps its own");
    orphan.wait().expect("reaped");
    assert!(!alive(orphan_pid));
}

/// The settlement deletes the starting row first,
/// then the reservation. Stopped in between, only the reservation is
/// left; the next round resolves it again, and the seat's next start
/// needs no wait.
#[test]
fn settle_stop_between_deletions_leaves_a_self_healing_reservation() {
    let rig = Rig::new();
    let agent = "seat-stop";
    let message = "msg-stop";
    let task = "task-stop";
    rig.seed(agent, message, task);
    put(
        &rig.state.store,
        "runner-wake-uncertain",
        &format!("{PROJECT}:{agent}"),
        &[
            ("project_id", text(PROJECT)),
            ("agent_id", text(agent)),
            ("message_id", text(message)),
            ("run_id", text("run-stop")),
            (
                "started_ms",
                JsonValue::Number(JsonNumber::Unsigned(1_700_000_000_000)),
            ),
            ("token", text("gap-token-1")),
        ],
    );
    put(
        &rig.state.store,
        STARTING,
        &format!("{PROJECT}:{agent}"),
        &[
            ("project_id", text(PROJECT)),
            ("agent_id", text(agent)),
            ("message_id", text(message)),
            ("run_id", text("run-stop")),
            (
                "started_ms",
                JsonValue::Number(JsonNumber::Unsigned(1_700_000_000_000)),
            ),
            ("state", text("uncertain")),
            ("token", text("gap-token-1")),
        ],
    );
    let fired = Arc::new(AtomicBool::new(false));
    let fired_hook = fired.clone();
    let service = runner_service(
        rig.state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        Arc::new(TestClock {
            state: rig.state.clone(),
            sleeps: Mutex::new(Vec::new()),
        }),
        Arc::new(TestProbe {
            state: rig.state.clone(),
            always_dead: false,
        }),
        Arc::new(TestHost { available: true }),
        Arc::new(AbsentOnce),
    )
    .with_test_settle_stops(move |step| {
        assert_eq!(step, "settle-starting-removed");
        if !fired_hook.swap(true, Ordering::SeqCst) {
            panic!("stop between the two deletions");
        }
    });
    let wake = Rig::wake();
    let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        test_reconcile_uncertain(&service, &wake, PROJECT, agent)
    }));
    assert!(stopped.is_err(), "the stop fires between the deletions");
    assert!(fired.load(Ordering::SeqCst));
    let store = rig.state.store();
    assert!(
        store
            .get(STARTING, &format!("{PROJECT}:{agent}"))
            .unwrap()
            .is_none(),
        "the starting row went first"
    );
    assert!(
        store
            .get("runner-wake-uncertain", &format!("{PROJECT}:{agent}"))
            .unwrap()
            .is_some(),
        "the reservation waits for the next round"
    );
    // The next round resolves the lone reservation again: it goes, and
    // the seat starts at once.
    assert!(
        !test_reconcile_uncertain(&service, &wake, PROJECT, agent).expect("reconcile runs"),
        "no turn runs for a proved-absent child"
    );
    assert!(
        store
            .get("runner-wake-uncertain", &format!("{PROJECT}:{agent}"))
            .unwrap()
            .is_none(),
        "the lone reservation goes on the next round"
    );
    let spawn_service = runner_service(
        rig.state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        Arc::new(TestClock {
            state: rig.state.clone(),
            sleeps: Mutex::new(Vec::new()),
        }),
        Arc::new(TestProbe {
            state: rig.state.clone(),
            always_dead: false,
        }),
        Arc::new(TestHost { available: true }),
        rig.process.clone(),
    );
    let (started, done) =
        test_spawn_child(&spawn_service, &wake, PROJECT, agent, message).expect("start runs");
    assert!(started, "the seat starts after the settle");
    rig.process.kill_all();
    if let Some(done) = done {
        done.recv_timeout(std::time::Duration::from_secs(15))
            .expect("the watcher settles");
    }
}

/// A marked starting row left without its
/// reservation (a crash between the old order's two deletions) is
/// cleaned by reconciliation once its child is proved absent — and only
/// then.
#[test]
fn reconciliation_cleans_a_marked_row_left_without_its_reservation() {
    let rig = Rig::new();
    let agent = "seat-orphan";
    let message = "msg-orphan";
    let task = "task-orphan";
    rig.seed(agent, message, task);
    // The old order's crash state: marked row, token, no reservation.
    put(
        &rig.state.store,
        STARTING,
        &format!("{PROJECT}:{agent}"),
        &[
            ("project_id", text(PROJECT)),
            ("agent_id", text(agent)),
            ("message_id", text(message)),
            ("run_id", text("run-orphan")),
            (
                "started_ms",
                JsonValue::Number(JsonNumber::Unsigned(1_700_000_000_000)),
            ),
            ("state", text("uncertain")),
            ("token", text("gap-token-1")),
        ],
    );
    let pending = runner_service(
        rig.state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        Arc::new(TestClock {
            state: rig.state.clone(),
            sleeps: Mutex::new(Vec::new()),
        }),
        Arc::new(TestProbe {
            state: rig.state.clone(),
            always_dead: false,
        }),
        Arc::new(TestHost { available: true }),
        rig.process.clone(),
    );
    // Recovery still leaves it alone: only reconciliation proves absence.
    test_reap_children(&pending, PROJECT).expect("recovery runs");
    let store = rig.state.store();
    assert!(
        store
            .get(STARTING, &format!("{PROJECT}:{agent}"))
            .unwrap()
            .is_some(),
        "recovery leaves the marked row alone"
    );
    // No proof either way: the seat stays held.
    assert!(
        !test_reconcile_orphan(&pending, PROJECT, agent).expect("reconcile runs"),
        "an unproved orphan holds the seat"
    );
    assert!(
        store
            .get(STARTING, &format!("{PROJECT}:{agent}"))
            .unwrap()
            .is_some(),
        "an unproved orphan stays"
    );
    // Proved absent, the row goes.
    let absent = runner_service(
        rig.state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        Arc::new(TestClock {
            state: rig.state.clone(),
            sleeps: Mutex::new(Vec::new()),
        }),
        Arc::new(TestProbe {
            state: rig.state.clone(),
            always_dead: false,
        }),
        Arc::new(TestHost { available: true }),
        Arc::new(AbsentOnce),
    );
    assert!(
        test_reconcile_orphan(&absent, PROJECT, agent).expect("reconcile runs"),
        "the orphan goes once proved absent"
    );
    assert!(
        store
            .get(STARTING, &format!("{PROJECT}:{agent}"))
            .unwrap()
            .is_none(),
        "the marked row is cleaned"
    );
}
