//! Suspension stops every way a turn starts on its own: a plain wake, an
//! automatic retry whose time has come, a hold that ends, the follow-up of
//! a failed turn, and the recovery of a turn a killed runner left behind.
//! Each way continues by itself after resume, exactly once.
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use wefton_agents::runner_svc::{RunnerRequest, run_runner_once, runner_service};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism,
};
use wefton_contracts::request::{Hold, Kind, Row, State};
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessSpawnRequest};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{StorePort as _, StoredRecord};

#[allow(dead_code)]
#[path = "common/runner_svc_fakes.rs"]
mod runner_svc_fakes;
use runner_svc_fakes::{MemState, MemStore, NoBackend, NoSessions, TestClock, TestHost};

const AGENT: &str = "w1";
const MESSAGE: &str = "m1";
const TASK: &str = "t1";
const DEAD_PID: u32 = 7001;
const CHILD_PID: u32 = 4242;

fn unavailable(what: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("{what} unavailable"),
        details: BTreeMap::new(),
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

/// A turn child that stays alive: the probe below never reports its pid
/// dead, so a second round must not start the same turn again.
struct CountingProcess {
    spawns: Arc<AtomicUsize>,
}

impl wefton_execution_ports::process::ProcessPort for CountingProcess {
    fn wait_exit(
        &self,
        tree: &ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        // Only the killed runner's turn has exited; a newly started child
        // is still running, so the next round must not start it again.
        if tree.root_pid == DEAD_PID {
            Ok(Some(ChildExit {
                exit_code: Some(0),
                signal: None,
            }))
        } else {
            std::thread::sleep(Duration::from_millis(5));
            Ok(None)
        }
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
        self.spawns.fetch_add(1, Ordering::SeqCst);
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
            stderr: Box::new(&b""[..]),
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

/// Only the killed runner's pid reads dead; a newly started child lives.
struct Probe;

impl wefton_execution_ports::process::LocalProbePort for Probe {
    fn probe_local_executable(
        &self,
        _request: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<wefton_execution_ports::process::LocalProbeResult, WeftonError> {
        Err(unavailable("probe_local_executable"))
    }

    fn is_pid_alive(&self, pid: u32) -> Result<bool, WeftonError> {
        Ok(pid != DEAD_PID)
    }
}

struct Rig {
    state: Arc<MemState>,
    spawns: Arc<AtomicUsize>,
    service: wefton_agents::runner_svc::RunnerService,
    request: RunnerRequest,
}

impl Rig {
    fn new() -> Self {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let spawns = Arc::new(AtomicUsize::new(0));
        let service = runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            Arc::new(TestClock {
                state: state.clone(),
                sleeps: Mutex::new(Vec::new()),
            }),
            Arc::new(Probe),
            Arc::new(TestHost { available: true }),
            Arc::new(CountingProcess {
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
            // Only the round-end wait for a still-running child; the child
            // itself is never ended here.
            turn_timeout_ms: 200,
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
            spawns,
            service,
            request,
        }
    }

    fn round(&self) {
        run_runner_once(&self.service, &self.request).expect("round runs");
    }

    fn seat(&self) {
        seed(
            &self.state.store,
            "agents",
            AGENT,
            vec![("projectId", text("p")), ("role", text("worker"))],
        );
    }

    fn task(&self) {
        seed(
            &self.state.store,
            "tasks",
            TASK,
            vec![
                ("projectId", text("p")),
                ("state", text("ASSIGNED")),
                ("assignee", text(AGENT)),
            ],
        );
    }

    fn message(&self, delivery_state: &str) {
        seed(
            &self.state.store,
            "messages",
            MESSAGE,
            vec![
                ("project_id", text("p")),
                ("message_id", text(MESSAGE)),
                ("idempotency_key", text(MESSAGE)),
                ("delivery_state", text(delivery_state)),
                ("from", text("human:test")),
                ("to", text(AGENT)),
                ("task_id", text(TASK)),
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
    }

    fn request_row(&self, state: State, hold: Option<Hold>, next_ms: Option<u64>) {
        let row = Row {
            id: MESSAGE.into(),
            project_id: "p".into(),
            agent_id: AGENT.into(),
            task_id: Some(TASK.into()),
            kind: Kind::Work,
            state,
            starts: vec![50],
            tries: 1,
            cause: "process_exited".into(),
            broken_ms: Some(100),
            next_ms,
            leader_seq: 1,
            hold,
            ..Row::default()
        };
        let record = wefton_feature_ports::request::encode(&row).unwrap();
        self.state.store.put(
            wefton_contracts::request::COLLECTION,
            StoredRecord {
                id: record.id,
                version: 1,
                fields: record.fields,
            },
        );
    }

    fn suspend(&self) {
        seed(
            &self.state.store,
            "effect-authorization",
            "current",
            vec![
                ("suspended", JsonValue::Bool(true)),
                ("suspendedAt", text("2026-12-29T00:00:00Z")),
                ("suspendedBy", text("human:test")),
            ],
        );
    }

    fn resume(&self) {
        let store = &self.state.store;
        let current = store.get_rec("effect-authorization", "current").unwrap();
        store
            .update(
                "effect-authorization",
                "current",
                Some(current.version),
                &mut |record| {
                    record
                        .fields
                        .insert("suspended".into(), JsonValue::Bool(false));
                    record.fields.insert(
                        "resumedAtMs".into(),
                        JsonValue::Number(JsonNumber::Unsigned(200_000)),
                    );
                    Ok(Some(record.clone()))
                },
            )
            .unwrap();
    }

    fn message_state(&self) -> Option<String> {
        self.state
            .store
            .get_rec("messages", MESSAGE)
            .and_then(|record| record.fields.get("delivery_state").cloned())
            .and_then(|value| match value {
                JsonValue::String(state) => Some(state),
                _ => None,
            })
    }

    fn spawned(&self) -> usize {
        self.spawns.load(Ordering::SeqCst)
    }

    fn runs_for_message(&self) -> usize {
        self.state
            .store
            .coll("runs")
            .values()
            .filter(|row| {
                row.fields.get("requestMessageId") == Some(&text(MESSAGE))
                    || row.fields.get("request_message_id") == Some(&text(MESSAGE))
            })
            .count()
    }
}

/// While suspended, two rounds start nothing and keep the work; after
/// resume one round starts it, and the next starts no second turn.
fn stops_while_suspended_and_resumes_once(rig: &Rig, queued_after_suspend: &str) {
    rig.round();
    rig.round();
    assert_eq!(rig.spawned(), 0, "a suspended project starts no turn");
    assert_eq!(rig.message_state().as_deref(), Some(queued_after_suspend));
    rig.resume();
    rig.round();
    assert_eq!(
        rig.spawned(),
        1,
        "resume must let the waiting way go on by itself"
    );
    rig.round();
    assert_eq!(rig.spawned(), 1, "the resumed turn must not start twice");
    assert_eq!(
        rig.runs_for_message(),
        1,
        "the resumed turn must leave exactly one run"
    );
}

#[test]
fn suspended_plain_wake_starts_no_turn_and_resumes_once() {
    let rig = Rig::new();
    rig.seat();
    rig.task();
    rig.message("QUEUED");
    rig.suspend();
    stops_while_suspended_and_resumes_once(&rig, "QUEUED");
}

#[test]
fn suspended_retry_redrive_starts_no_turn_and_resumes_once() {
    let rig = Rig::new();
    rig.seat();
    rig.task();
    rig.message("FAILED");
    // Broken off, waiting, and due long ago on the fixture clock (200 s).
    rig.request_row(State::Waits, None, Some(5_000));
    rig.suspend();
    // The retry becomes queued while suspended but never starts.
    stops_while_suspended_and_resumes_once(&rig, "QUEUED");
}

#[test]
fn suspended_hold_end_starts_no_turn_and_resumes_once() {
    let rig = Rig::new();
    rig.seat();
    rig.task();
    rig.message("QUEUED");
    // The hold ended (the runner reports none) while suspended.
    rig.request_row(
        State::Held,
        Some(Hold {
            cause: "quota (pool)".into(),
            until_ms: None,
        }),
        None,
    );
    rig.suspend();
    stops_while_suspended_and_resumes_once(&rig, "QUEUED");
}

#[test]
fn suspended_failed_turn_followup_starts_no_turn_and_resumes_once() {
    let rig = Rig::new();
    rig.seat();
    rig.task();
    rig.message("QUEUED");
    // A failed turn's follow-up: queued again, still carrying its break.
    rig.request_row(State::Queued, None, None);
    rig.suspend();
    stops_while_suspended_and_resumes_once(&rig, "QUEUED");
}

#[test]
fn suspended_restart_recovery_starts_no_turn_and_resumes_once() {
    let rig = Rig::new();
    rig.seat();
    rig.task();
    rig.message("ROUTED");
    // The row, run and busy agent a runner killed mid-turn leaves behind.
    let store = &rig.state.store;
    seed(
        store,
        "runner-running",
        "p:w1",
        vec![
            ("project_id", text("p")),
            ("agent_id", text(AGENT)),
            ("message_id", text(MESSAGE)),
            ("run_id", text("wake-run-killed")),
            (
                "pid",
                JsonValue::Number(JsonNumber::Unsigned(u64::from(DEAD_PID))),
            ),
            ("started_ms", JsonValue::Number(JsonNumber::Unsigned(1))),
        ],
    );
    seed(
        store,
        "runs",
        "wake-run-killed",
        vec![
            ("runId", text("wake-run-killed")),
            ("projectId", text("p")),
            ("agentId", text(AGENT)),
            ("requestMessageId", text(MESSAGE)),
            ("status", text("running")),
        ],
    );
    let agent = store.get_rec("agents", AGENT).unwrap();
    store
        .update("agents", AGENT, Some(agent.version), &mut |record| {
            record.fields.insert("status".into(), text("BUSY"));
            record.fields.insert(
                "currentTurn".into(),
                JsonValue::Object(BTreeMap::from([("messageId".into(), text(MESSAGE))])),
            );
            Ok(Some(record.clone()))
        })
        .unwrap();
    rig.suspend();
    rig.round();
    rig.round();
    assert_eq!(rig.spawned(), 0, "a suspended project starts no turn");
    assert_eq!(rig.message_state().as_deref(), Some("QUEUED"));
    let run = store.get_rec("runs", "wake-run-killed").unwrap();
    assert_eq!(
        run.fields.get("status"),
        Some(&text("queued")),
        "recovery must hand the killed turn back while suspended"
    );
    rig.resume();
    rig.round();
    assert_eq!(
        rig.spawned(),
        1,
        "resume must let the recovered turn go on by itself"
    );
    rig.round();
    assert_eq!(rig.spawned(), 1, "the recovered turn must not start twice");
}
