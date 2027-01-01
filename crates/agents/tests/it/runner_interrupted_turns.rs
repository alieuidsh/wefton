//! A turn whose process ended without settling it never strands its work:
//! the message returns to QUEUED (or settles as its recorded reply), and
//! the agent is released. A wake refused before any turn
//! was sent never counts toward FAILED; a turn that took the message and
//! failed counts, and only a message still QUEUED is marked FAILED.
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use wefton_agents::runner_svc::{RunnerRequest, run_runner_once, runner_service};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism,
};
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessSpawnRequest};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{StorePort as _, StoredRecord};

#[allow(dead_code)]
#[path = "common/runner_svc_fakes.rs"]
mod runner_svc_fakes;
use runner_svc_fakes::{MemState, MemStore, NoBackend, NoSessions, TestClock, TestHost};

const MESSAGE: &str = "msg_a";
const AGENT: &str = "agent_a";
const DEAD_PID: u32 = 7001;
const CHILD_PID: u32 = 4242;

fn unavailable(what: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("{what} unavailable"),
        details: BTreeMap::new(),
    }
}

/// What the turn child does: route the message first (the turn took it),
/// then exit with `exit_code`.
#[derive(Clone, Copy)]
struct Child {
    routes: bool,
    exit_code: i32,
}

struct HeldPipe(std::sync::mpsc::Receiver<()>);
impl std::io::Read for HeldPipe {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        let _ = self.0.recv_timeout(Duration::from_secs(120));
        Ok(0)
    }
}
struct ScriptedProcess {
    succeed_on: Arc<AtomicUsize>,
    pipe: Mutex<Option<HeldPipe>>,
    exited: Option<std::sync::mpsc::Sender<()>>,
    state: Arc<MemState>,
    child: Child,
    stderr: &'static [u8],
    spawns: Arc<AtomicUsize>,
    argv: Arc<Mutex<Vec<Vec<String>>>>,
}

impl wefton_execution_ports::process::ProcessPort for ScriptedProcess {
    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        if let Some(exited) = &self.exited {
            let _ = exited.send(());
        }
        Ok(Some(ChildExit {
            exit_code: Some(
                if self.spawns.load(Ordering::SeqCst) == self.succeed_on.load(Ordering::SeqCst) {
                    0
                } else {
                    self.child.exit_code
                },
            ),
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

    fn spawn(&self, request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        self.argv.lock().unwrap().push(request.argv.clone());
        let success = self.spawns.load(Ordering::SeqCst) == self.succeed_on.load(Ordering::SeqCst);
        if success {
            set_state(&self.state.store, "ACKNOWLEDGED");
        } else if self.child.routes {
            set_state(&self.state.store, "ROUTED");
        }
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
            stdout: match self.pipe.lock().unwrap().take() {
                Some(pipe) => Box::new(pipe),
                None => Box::new(std::io::empty()),
            },
            stderr: Box::new(if success { &[][..] } else { self.stderr }),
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

/// Only the seeded dead turn's pid reads dead; every other pid is alive.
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
    clock: Arc<runner_svc_fakes::WindowClock>,
    succeed_on: Arc<AtomicUsize>,
    state: Arc<MemState>,
    spawns: Arc<AtomicUsize>,
    argv: Arc<Mutex<Vec<Vec<String>>>>,
    service: wefton_agents::runner_svc::RunnerService,
    request: RunnerRequest,
}

impl Rig {
    fn new(delivery_state: &str, child: Child) -> Self {
        Self::with_output(delivery_state, child, None, None, b"")
    }
    fn with_output(
        delivery_state: &str,
        child: Child,
        pipe: Option<HeldPipe>,
        exited: Option<std::sync::mpsc::Sender<()>>,
        stderr: &'static [u8],
    ) -> Self {
        let state = Arc::new(MemState {
            store: MemStore::default(),
        });
        let store = &state.store;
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
                ("delivery_state", text(delivery_state)),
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
        let argv = Arc::new(Mutex::new(Vec::new()));
        let clock = Arc::new(runner_svc_fakes::WindowClock {
            state: Mutex::new((200_000, 0)),
            first_age_ms: 0,
        });
        let succeed_on = Arc::new(AtomicUsize::new(usize::MAX));
        let service = runner_service(
            state.clone(),
            Arc::new(NoBackend),
            Arc::new(NoSessions),
            clock.clone(),
            Arc::new(Probe),
            Arc::new(TestHost { available: true }),
            Arc::new(ScriptedProcess {
                succeed_on: succeed_on.clone(),
                pipe: Mutex::new(pipe),
                exited,
                state: state.clone(),
                child,
                stderr,
                spawns: spawns.clone(),
                argv: argv.clone(),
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
            clock,
            succeed_on,
            state,
            spawns,
            argv,
            service,
            request,
        }
    }

    /// The row, run and busy agent a runner killed mid-turn leaves behind.
    fn seed_interrupted_turn(&self) {
        let store = &self.state.store;
        seed(
            store,
            "runner-running",
            "p:agent_a",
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
    }

    fn round(&self) {
        run_runner_once(&self.service, &self.request).expect("round runs");
    }

    fn message_state(&self) -> Option<JsonValue> {
        field(&self.state.store, "messages", MESSAGE, "delivery_state")
    }
}

#[test]
fn a_killed_runners_turn_is_requeued_and_runs_again() {
    let rig = Rig::new(
        "ROUTED",
        Child {
            routes: false,
            exit_code: 0,
        },
    );
    rig.seed_interrupted_turn();
    rig.round();
    let store = &rig.state.store;
    assert!(
        store.get_rec("runner-running", "p:agent_a").is_none(),
        "the dead turn is still shown as running"
    );
    assert_eq!(
        field(store, "runs", "wake-run-killed", "status"),
        Some(text("queued")),
        "the dead turn's run was not given back"
    );
    assert_eq!(field(store, "agents", AGENT, "currentTurn"), None);
    assert_ne!(field(store, "agents", AGENT, "status"), Some(text("BUSY")));
    assert_eq!(
        rig.spawns.load(Ordering::SeqCst),
        1,
        "the accepted work was stranded: the round did not run it again"
    );
    assert_eq!(
        field(store, "messages", MESSAGE, "outcome"),
        Some(text("requeued"))
    );
}

#[test]
fn stopped_wake_does_not_requeue_a_foreground_route() {
    let rig = Rig::new(
        "ROUTED",
        Child {
            routes: false,
            exit_code: 0,
        },
    );
    rig.seed_interrupted_turn();
    let store = &rig.state.store;
    let message = store.get_rec("messages", MESSAGE).unwrap();
    store
        .update("messages", MESSAGE, Some(message.version), &mut |record| {
            record
                .fields
                .insert("route_run_id".into(), text("foreground-run"));
            Ok(Some(record.clone()))
        })
        .unwrap();
    let route = "turn_0123456789abcdef0123456789abcdef";
    store
        .update("messages", MESSAGE, None, &mut |record| {
            record.fields.insert("route_turn_id".into(), text(route));
            Ok(None)
        })
        .unwrap();
    seed(
        store,
        "message-route-runs",
        route,
        vec![
            ("run_id", text("foreground-run")),
            ("message_id", text(MESSAGE)),
            ("status", text("running")),
            (
                "pid",
                JsonValue::Number(JsonNumber::Unsigned(u64::from(CHILD_PID))),
            ),
            ("start_secs", JsonValue::Number(JsonNumber::Unsigned(10))),
            ("start_nanos", JsonValue::Number(JsonNumber::Unsigned(0))),
        ],
    );
    let current_turn = field(store, "agents", AGENT, "currentTurn");

    rig.round();

    assert_eq!(rig.message_state(), Some(text("ROUTED")));
    assert_eq!(field(store, "agents", AGENT, "currentTurn"), current_turn);
    assert_eq!(field(store, "agents", AGENT, "status"), Some(text("BUSY")));
    assert_eq!(rig.spawns.load(Ordering::SeqCst), 0);
    assert!(store.get_rec("runner-running", "p:agent_a").is_none());
    assert_eq!(
        field(store, "runs", "wake-run-killed", "status"),
        Some(text("interrupted"))
    );
}

#[test]
fn interrupted_route_keeps_the_wake_for_the_atomic_requeue() {
    use wefton_agents::runner_svc::settle_stopped_turn;
    use wefton_messages::tasks_messages::recovery_ops::InterruptedMessage;

    let rig = Rig::new(
        "ROUTED",
        Child {
            routes: false,
            exit_code: 0,
        },
    );
    rig.seed_interrupted_turn();
    let store = &rig.state.store;
    let wake = store.get_rec("runner-running", "p:agent_a").unwrap();
    store
        .update("messages", MESSAGE, None, &mut |message| {
            message
                .fields
                .insert("route_run_id".into(), text("wake-run-killed"));
            message.fields.insert(
                "route_turn_id".into(),
                text("turn_0123456789abcdef0123456789abcdef"),
            );
            Ok(None)
        })
        .unwrap();
    let clock = Arc::new(TestClock {
        state: rig.state.clone(),
        sleeps: Mutex::new(Vec::new()),
    });
    let watch = || settle_stopped_turn(rig.state.clone(), clock.clone(), "p", &wake).unwrap();
    assert_eq!(watch(), Some(InterruptedMessage::OtherOwner));
    assert_eq!(
        store.get_rec("runner-running", &wake.id),
        Some(wake.clone())
    );

    set_state(store, "QUEUED");
    store
        .delete("runner-running", &wake.id, Some(wake.version))
        .unwrap();
    assert_eq!(watch(), Some(InterruptedMessage::OtherOwner));
}

#[test]
fn a_killed_runners_turn_with_a_recorded_reply_settles_and_is_not_rerun() {
    let rig = Rig::new(
        "ROUTED",
        Child {
            routes: false,
            exit_code: 0,
        },
    );
    rig.seed_interrupted_turn();
    seed(
        &rig.state.store,
        "settled-replies",
        "reply_a",
        vec![("message_id", text(MESSAGE))],
    );
    rig.round();
    assert_eq!(
        rig.spawns.load(Ordering::SeqCst),
        0,
        "a finished turn ran twice"
    );
    rig.round();
    assert_eq!(rig.message_state(), Some(text("ACKNOWLEDGED")));
    assert_eq!(
        field(&rig.state.store, "runs", "wake-run-killed", "status"),
        Some(text("completed"))
    );
    assert_eq!(
        rig.state
            .store
            .list("settled-replies", &|_| true)
            .unwrap()
            .len(),
        1
    );
    assert!(
        rig.state
            .store
            .get_rec("runner-running", "p:agent_a")
            .is_none()
    );
}

#[test]
fn fourstart_bare_refusal_twice_then_runs_in_forty_seconds() {
    let rig = Rig::with_output(
        "QUEUED",
        Child {
            routes: false,
            exit_code: i32::from(wefton_feature_ports::turn_end::NOT_SENT_EXIT),
        },
        None,
        None,
        b"error: Turn context is unavailable (reason=retained_spawn_refused)\n",
    );
    rig.succeed_on.store(3, Ordering::SeqCst);
    for (elapsed, attempts) in [(0, 1), (9999, 1), (10000, 2), (39999, 2), (40000, 3)] {
        rig.clock.state.lock().unwrap().0 = 200_000 + elapsed;
        rig.round();
        assert_eq!(
            rig.spawns.load(Ordering::SeqCst),
            attempts,
            "after {elapsed}ms"
        );
    }
    assert_eq!(rig.message_state(), Some(text("ACKNOWLEDGED")));
}

#[test]
fn fourstart_third_failure_says_when_and_why() {
    let rig = Rig::with_output("QUEUED",Child {routes:false,exit_code:i32::from(wefton_feature_ports::turn_end::NOT_SENT_EXIT)},None,None,b"error: refused (reason=retained_spawn_refused machine_code=launch_deadline stage=attach)\n");
    for elapsed in [0, 10000, 40000, 41000] {
        rig.clock.state.lock().unwrap().0 = 200_000 + elapsed;
        rig.round();
    }
    let row = rig
        .state
        .store
        .get_rec("runner-waiting", "p:agent_a")
        .unwrap();
    let JsonValue::String(why) = &row.fields["error"] else {
        panic!("missing reason")
    };
    assert!(
        why.contains("automatic retry at 1970-01-01T00:05:00")
            && why.contains("machine_code=launch_deadline stage=attach"),
        "{why}"
    );
}

#[test]
fn wakes_refused_before_any_turn_never_fail_the_message() {
    let rig = Rig::with_output(
        "QUEUED",
        Child {
            routes: false,
            // What a session run answers when it sent nothing.
            exit_code: i32::from(wefton_feature_ports::turn_end::NOT_SENT_EXIT),
        },None,None,b"error: refused (reason=retained_spawn_refused machine_code=linux_launch_binding_changed)\n",
    );
    for _ in 0..5 {
        rig.round();
    }
    let pause = rig
        .state
        .store
        .get_rec("runner-wake-pauses", MESSAGE)
        .unwrap();
    assert_eq!(
        pause.fields["retry_after_ms"],
        JsonValue::Number(JsonNumber::Unsigned(3_800_000))
    );
    // A known binding refusal waits for a change after two attempts.
    assert_eq!(rig.spawns.load(Ordering::SeqCst), 2);
    seed(
        &rig.state.store,
        "pacing-lifts",
        "openai.codex",
        vec![("actor", text("human:test"))],
    );
    for _ in 0..3 {
        rig.round();
    }
    assert_eq!(
        rig.spawns.load(Ordering::SeqCst),
        3,
        "a change lets it try again"
    );
    assert_eq!(
        rig.message_state(),
        Some(text("QUEUED")),
        "refusals before any turn marked the message failed"
    );
    assert!(
        rig.state
            .store
            .get_rec("runner-wake-failures", MESSAGE)
            .is_none(),
        "a refusal before any turn was counted"
    );
    // The refusal stays visible: the agent's waiting row says why.
    let waiting = rig
        .state
        .store
        .list("runner-waiting", &|row| {
            row.fields.get("agent_id") == Some(&text(AGENT))
        })
        .unwrap();
    assert!(
        waiting
            .iter()
            .any(|row| row.fields.get("reason") == Some(&text("spawn_failed"))),
        "{waiting:?}"
    );
}

#[test]
fn wake_shows_the_holder_when_another_turn_uses_the_sign_in() {
    let rig = Rig::with_output(
        "QUEUED",
        Child {
            routes: false,
            exit_code: i32::from(wefton_feature_ports::turn_end::NOT_SENT_EXIT),
        },
        None,
        None,
        b"error: linux_login_lock_busy holder=agent_other since=1700000000\n",
    );
    rig.round();
    assert_eq!(rig.message_state(), Some(text("QUEUED")));
    let Some(JsonValue::String(error)) =
        field(&rig.state.store, "runner-waiting", "p:agent_a", "error")
    else {
        panic!("missing waiting reason")
    };
    assert!(
        error.contains("same sign-in") && error.contains("agent_other"),
        "{error}"
    );
    assert!(
        error.contains("同一個登入") && error.contains("2023-11-14"),
        "{error}"
    );
}

#[test]
fn wake_retries_its_missing_run_lease_within_seconds() {
    let rig = Rig::with_output(
        "QUEUED",
        Child {
            routes: false,
            exit_code: i32::from(wefton_feature_ports::turn_end::NOT_SENT_EXIT),
        },
        None,
        None,
        b"error: current run lease unavailable (reason=native_run_lease_missing)\n",
    );
    for elapsed in [0, 10_000, 40_000, 41_000] {
        rig.clock.state.lock().unwrap().0 = 200_000 + elapsed;
        rig.round();
        let waiting = rig
            .state
            .store
            .get_rec("runner-waiting", "p:agent_a")
            .unwrap();
        let pause = rig
            .state
            .store
            .get_rec("runner-wake-pauses", MESSAGE)
            .unwrap();
        assert_eq!(
            waiting.fields["oldest_seq"],
            JsonValue::Number(JsonNumber::Unsigned(1))
        );
        assert_eq!(waiting.fields["until_ms"], pause.fields["retry_after_ms"]);
    }
    let store = &rig.state.store;
    assert_eq!(rig.message_state(), Some(text("QUEUED")));
    assert!(store.get_rec("runner-wake-failures", MESSAGE).is_none());
    let pause = store.get_rec("runner-wake-pauses", MESSAGE).unwrap();
    assert_eq!(
        pause.fields["retry_after_ms"],
        JsonValue::Number(JsonNumber::Unsigned(300_000)),
        "a missing lease waited for a settings change: {pause:?}"
    );
    assert!(!pause.fields.contains_key("signature"));
    assert_eq!(rig.spawns.load(Ordering::SeqCst), 3);
}

#[test]
#[rustfmt::skip]
fn waiting_write_failure_keeps_the_previous_refusal_for_restart() {
    let rig = Rig::new("QUEUED", Child { routes: false, exit_code: 1 });
    let store = &rig.state.store;
    for agent in [AGENT, "agent_b"] {
        let mut row = store.get_rec("agents", AGENT).unwrap();
        row.id = agent.into();
        row.fields.insert("paused".into(), JsonValue::Bool(true));
        store.put("agents", row);
    }
    let mut message = store.get_rec("messages", MESSAGE).unwrap();
    message.id = "msg_b".into();
    message.fields.insert("message_id".into(), text("msg_b"));
    message.fields.insert("to".into(), text("agent_b"));
    store.put("messages", message);
    seed(store, "runner-waiting", "p:agent_b", vec![("project_id", text("p")),
        ("agent_id", text("agent_b")), ("reason", text("spawn_failed")),
        ("refused_ms", JsonValue::Number(JsonNumber::Unsigned(42))),
    ]);
    store.fail_list_for("insert:runner-waiting");
    assert!(run_runner_once(&rig.service, &rig.request).is_err());
    assert_eq!(field(store, "runner-waiting", "p:agent_b", "refused_ms"),
        Some(JsonValue::Number(JsonNumber::Unsigned(42))));
}

/// A message an ask queued with its own run is woken in exactly that run,
/// not in a new one.
#[test]
fn a_woken_ask_runs_in_the_run_the_ask_reserved() {
    let rig = Rig::new(
        "QUEUED",
        Child {
            routes: false,
            exit_code: 0,
        },
    );
    seed(
        &rig.state.store,
        "runs",
        "run-asked",
        vec![
            ("runId", text("run-asked")),
            ("agentId", text(AGENT)),
            ("projectId", text("p")),
            ("requestMessageId", text(MESSAGE)),
            ("status", text("queued")),
            ("model", text("model-asked")),
            ("effort", text("high")),
        ],
    );
    rig.round();
    let argv = rig.argv.lock().unwrap().clone();
    assert_eq!(argv.len(), 1, "{argv:?}");
    let value = |flag: &str| {
        argv[0]
            .windows(2)
            .find(|pair| pair[0] == flag)
            .map(|pair| pair[1].clone())
    };
    assert_eq!(value("--run-id").as_deref(), Some("run-asked"), "{argv:?}");
}

#[test]
fn a_broken_off_turn_fails_at_its_first_failure() {
    // One counter, one path. The first broken-off turn
    // counts in its episode and marks the message FAILED; the older
    // wake failure limit no longer starts it again by itself, and
    // the episode alone starts it again when its time comes.
    let rig = Rig::new(
        "QUEUED",
        Child {
            routes: true,
            exit_code: 1,
        },
    );
    rig.round();
    assert_eq!(rig.spawns.load(Ordering::SeqCst), 1);
    assert_eq!(rig.message_state(), Some(text("FAILED")));
    let store = &rig.state.store;
    let request = wefton_feature_ports::request::load(store, MESSAGE)
        .unwrap()
        .unwrap();
    assert_eq!(request.state, wefton_contracts::request::State::Waits);
    assert_eq!(request.tries, 1);
    assert_eq!(request.starts.len(), 1);
    assert!(request.told.is_none());
    rig.round();
    assert_eq!(
        rig.spawns.load(Ordering::SeqCst),
        1,
        "no second start before the episode's time"
    );
    assert_eq!(rig.message_state(), Some(text("FAILED")));
    let blockers = store
        .list("messages", &|row| {
            row.fields.get("type") == Some(&text("BLOCKER"))
                && row.fields.get("to") == Some(&text("human:test"))
        })
        .unwrap();
    assert!(blockers.is_empty(), "a retry must not spam the sender");
}

#[test]
fn interrupted_staged_blocker_acknowledges_once_and_blocks_task() {
    use wefton_feature_ports::messages::{
        MessageRecovery, ReplySettlement, reply_settlement_audit,
    };
    use wefton_messages::tasks_messages::recovery_journal::{
        StagedReply, recovery_journal, stage_reply,
    };
    use wefton_messages::tasks_messages::recovery_settlement::production_settlement;
    for journal in [true, false] {
        let rig = Rig::new(
            "INJECTED",
            Child {
                routes: false,
                exit_code: 0,
            },
        );
        rig.seed_interrupted_turn();
        let store = &rig.state.store;
        seed(
            store,
            "tasks",
            "task",
            vec![
                ("projectId", text("p")),
                ("assignee", text(AGENT)),
                ("state", text("IN_PROGRESS")),
            ],
        );
        let mut row = store.get_rec("messages", MESSAGE).unwrap();
        row.fields.insert("task_id".into(), text("task"));
        store.put("messages", row.clone());
        if journal {
            let mut reply = wefton_messages::msg_send::message_from_record(&row)
                .unwrap()
                .envelope;
            reply.from = format!("agent:{AGENT}");
            reply.body = BTreeMap::from([("text".into(), text("BLOCKER: waiting"))]);
            let journal = recovery_journal(rig.state.clone()).scoped("p").unwrap();
            stage_reply(
                &journal,
                &StagedReply {
                    reply,
                    request_id: "t".into(),
                    run_id: "s".into(),
                    owner_epoch: 1,
                    finalized: false,
                },
            )
            .unwrap();
        } else {
            let clock = Arc::new(TestClock {
                state: rig.state.clone(),
                sleeps: Mutex::new(Vec::new()),
            });
            let addressed = vec![MESSAGE.to_owned()];
            production_settlement(rig.state.clone(), clock)
                .stage_reply(&ReplySettlement {
                    project_id: "p".into(),
                    agent_id: AGENT.into(),
                    message_id: MESSAGE.into(),
                    turn_id: "t".into(),
                    runtime_session_id: "s".into(),
                    reply: "BLOCKER: waiting".into(),
                    audit: reply_settlement_audit("p", AGENT, MESSAGE, "s", "t", &addressed)
                        .unwrap(),
                    early: false,
                    addressed_message_ids: addressed,
                })
                .unwrap();
        }
        rig.round();
        rig.round();
        assert_eq!(rig.message_state(), Some(text("ACKNOWLEDGED")));
        assert_eq!(
            field(store, "tasks", "task", "blocked"),
            Some(JsonValue::Bool(true))
        );
        assert_eq!(store.list("settled-replies", &|_| true).unwrap().len(), 1);
        if journal {
            let rows = store.list("tasks_messages_recovery", &|_| true).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(
                rows[0].fields.get("staged_finalized"),
                Some(&JsonValue::Bool(true))
            );
        }
        assert_eq!(rig.spawns.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn failed_reply_lookup_keeps_the_whole_turn_for_retry() {
    let rig = Rig::new(
        "ROUTED",
        Child {
            routes: false,
            exit_code: 0,
        },
    );
    rig.seed_interrupted_turn();
    let store = &rig.state.store;
    store.fail_get_for("settled-requests");
    let reap = || wefton_agents::runner_svc::reap_orphan_turns(&rig.service, "p");
    assert!(reap().is_err());
    assert!(store.get_rec("runner-running", "p:agent_a").is_some());
    assert_eq!(field(store, "agents", AGENT, "status"), Some(text("BUSY")));
    assert_eq!(
        field(store, "runs", "wake-run-killed", "status"),
        Some(text("running"))
    );
    store.restore_get("settled-requests");
    assert_eq!(reap().unwrap(), 1);
    assert_eq!(rig.message_state(), Some(text("QUEUED")));
    assert_eq!(field(store, "agents", AGENT, "status"), Some(text("IDLE")));
}

#[test]
fn child_exit_with_inherited_pipe_keeps_recovery_until_settled() {
    let (release, pipe) = std::sync::mpsc::channel();
    let (exited, ready) = std::sync::mpsc::channel();
    let rig = Arc::new(Rig::with_output(
        "QUEUED",
        Child {
            routes: true,
            exit_code: 1,
        },
        Some(HeldPipe(pipe)),
        Some(exited),
        b"",
    ));
    let runner = rig.clone();
    let round = std::thread::spawn(move || runner.round());
    ready.recv_timeout(Duration::from_secs(60)).unwrap();
    let store = &rig.state.store;
    let until = std::time::Instant::now() + Duration::from_secs(60);
    while store.get_rec("runner-running", "p:agent_a").is_some() {
        assert!(std::time::Instant::now() < until);
        std::thread::yield_now();
    }
    // The request must be durable before the wake owner disappears,
    // even when a descendant is holding the output pipe open.
    assert_eq!(rig.message_state(), Some(text("FAILED")));
    assert!(!round.is_finished());
    release.send(()).unwrap();
    round.join().unwrap();
    // Settled at last: the broken-off turn counts in its episode and
    // the message is FAILED until the episode's time.
    assert_eq!(rig.message_state(), Some(text("FAILED")));
    assert!(store.get_rec("runner-running", "p:agent_a").is_none());
}

#[test]
fn failed_watcher_settlement_keeps_its_row() {
    let rig = Rig::new(
        "QUEUED",
        Child {
            routes: true,
            exit_code: 1,
        },
    );
    let store = &rig.state.store;
    store.fail_get_for("settled-requests");
    rig.round();
    store.restore_get("settled-requests");
    let mut row = store.get_rec("runner-running", "p:agent_a").unwrap();
    assert_eq!(rig.message_state(), Some(text("ROUTED")));
    row.fields.insert(
        "pid".into(),
        JsonValue::Number(JsonNumber::Unsigned(DEAD_PID.into())),
    );
    store.put("runner-running", row);
    assert_eq!(
        wefton_agents::runner_svc::reap_orphan_turns(&rig.service, "p").unwrap(),
        1
    );
    assert_eq!(rig.message_state(), Some(text("QUEUED")));
}

#[test]
fn fresh_successful_arrivals_cannot_starve_recovered_agent_across_restarts() {
    let mut state = None;
    let mut starts = Vec::new();
    for round in 0..5 {
        let mut rig = Rig::new(
            "QUEUED",
            Child {
                routes: false,
                exit_code: i32::from(round == 0),
            },
        );
        let store = &rig.state.store;
        if let Some(previous) = state.as_ref() {
            let previous: &Arc<MemState> = previous;
            for collection in ["runner-wake-order", "runner-waiting"] {
                for row in previous.store.list(collection, &|_| true).unwrap() {
                    store.put(collection, row);
                }
            }
        }
        if round != 0 {
            let mut b = store.get_rec("agents", AGENT).unwrap();
            b.id = "agent_b".into();
            store.put("agents", b);
            let mut fresh = store.get_rec("messages", MESSAGE).unwrap();
            fresh.id = format!("fresh_{round}");
            fresh.fields.insert("message_id".into(), text(&fresh.id));
            fresh.fields.insert("to".into(), text("agent_b"));
            fresh
                .fields
                .insert("queued_at".into(), text("1970-01-01T00:03:19.999Z"));
            fresh
                .fields
                .insert("seq".into(), JsonValue::Number(JsonNumber::Unsigned(0)));
            store.put("messages", fresh);
        }
        rig.service = rig
            .service
            .with_wake(wefton_agents::runner_svc::wake::WakeConfig {
                exe: "wefton-fixture-exe".into(),
                cwd: "/work".into(),
                data_dir: "/work".into(),
                environment: BTreeMap::new(),
                actor: "human:test".into(),
                max_concurrent: 1,
                per_runtime: Default::default(),
                max_starts_per_round: 1,
                memory_floor_mb: Some(0),
                turn_timeout_ms: 10000,
            });
        rig.round();
        starts.push(rig.argv.lock().unwrap()[0][3].clone());
        state = Some(rig.state);
    }
    assert_eq!(starts, [AGENT, "agent_b", AGENT, "agent_b", AGENT]);
}

#[test]
fn inline_reply_commits_delivery_before_the_watcher_finalizes_the_run() {
    use wefton_feature_ports::messages::{
        MessageRecovery, ReplySettlement, reply_settlement_audit,
    };
    for delivery in ["ROUTED", "INJECTED"] {
        let rig = Rig::new(
            delivery,
            Child {
                routes: false,
                exit_code: 0,
            },
        );
        rig.seed_interrupted_turn();
        let clock = Arc::new(TestClock {
            state: rig.state.clone(),
            sleeps: Mutex::new(Vec::new()),
        });
        let owner = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
            rig.state.clone(),
            clock,
        );
        let addressed = vec![MESSAGE.to_string()];
        let reply = ReplySettlement {
            project_id: "p".into(),
            agent_id: AGENT.into(),
            message_id: MESSAGE.into(),
            turn_id: "t".into(),
            runtime_session_id: "s".into(),
            reply: "COMPLETE".into(),
            audit: reply_settlement_audit("p", AGENT, MESSAGE, "s", "t", &addressed).unwrap(),
            early: false,
            addressed_message_ids: addressed,
        };
        owner.stage_reply(&reply).unwrap();
        owner.settle_reply(&reply).unwrap();
        assert_eq!(rig.message_state(), Some(text("ACKNOWLEDGED")));
        owner.settle_reply(&reply).unwrap();
        rig.round();
        assert_eq!(
            field(&rig.state.store, "runs", "wake-run-killed", "status"),
            Some(text("completed"))
        );
        assert_eq!(
            rig.state
                .store
                .list("settled-replies", &|_| true)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(rig.spawns.load(Ordering::SeqCst), 0);
    }
}

/// A review request keeps the run it was assigned under, as `review assign`
/// writes it.
fn seed_review(rig: &Rig, task_state: &str) {
    let store = &rig.state.store;
    let agent = store.get_rec("agents", AGENT).unwrap();
    store
        .update("agents", AGENT, Some(agent.version), &mut |record| {
            record.fields.insert("role".into(), text("reviewer"));
            Ok(Some(record.clone()))
        })
        .unwrap();
    let one = JsonValue::Number(JsonNumber::Unsigned(1));
    let message = store.get_rec("messages", MESSAGE).unwrap();
    store
        .update("messages", MESSAGE, Some(message.version), &mut |record| {
            record.fields.insert("task_id".into(), text("task_a"));
            record.fields.insert("type".into(), text("QUESTION"));
            record.fields.insert(
                "body".into(),
                JsonValue::Object(BTreeMap::from([
                    ("kind".into(), text("review_request")),
                    ("reportRevision".into(), one.clone()),
                ])),
            );
            Ok(Some(record.clone()))
        })
        .unwrap();
    seed(
        store,
        "tasks",
        "task_a",
        vec![
            ("projectId", text("p")),
            ("state", text(task_state)),
            ("reportRevision", one.clone()),
            ("reviewRequestMessageId", text(MESSAGE)),
            ("reviewerAgentId", text(AGENT)),
        ],
    );
    seed(
        store,
        "review-outbox",
        MESSAGE,
        vec![
            ("projectId", text("p")),
            ("task", text("task_a")),
            ("runId", text("wake-run-killed")),
            ("part", text("_single")),
            ("revision", one),
            ("state", text("ready")),
            ("reviewer", text(AGENT)),
            ("request", text(MESSAGE)),
        ],
    );
}

#[test]
fn a_stopped_review_starts_again_by_itself() {
    let rig = Rig::new(
        "ROUTED",
        Child {
            routes: false,
            exit_code: 0,
        },
    );
    seed_review(&rig, "REPORTED");
    rig.seed_interrupted_turn();
    let store = &rig.state.store;
    let run = store.get_rec("runs", "wake-run-killed").unwrap();
    store
        .update(
            "runs",
            "wake-run-killed",
            Some(run.version),
            &mut |record| {
                record.fields.insert("taskId".into(), text("task_a"));
                Ok(Some(record.clone()))
            },
        )
        .unwrap();
    // The dead turn's claim is bound to its host route.
    let turn = "turn_0123456789abcdef0123456789abcdef";
    store
        .update("messages", MESSAGE, None, &mut |row| {
            row.fields.insert("route_turn_id".into(), text(turn));
            row.fields
                .insert("route_run_id".into(), text("wake-run-killed"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    seed(
        store,
        "message-route-runs",
        turn,
        vec![
            ("run_id", text("wake-run-killed")),
            ("message_id", text(MESSAGE)),
            ("status", text("stopped")),
        ],
    );
    seed(
        store,
        "recovery_work_scope",
        "p/agent_a/wake-run-killed",
        vec![
            ("ownerEpoch", JsonValue::Number(JsonNumber::Unsigned(1))),
            ("activeAttemptId", text("attempt_dead")),
        ],
    );
    seed(
        store,
        "recovery_dispatch_claims",
        "attempt_dead",
        vec![
            ("projectId", text("p")),
            ("runId", text("wake-run-killed")),
            ("agentId", text(AGENT)),
            ("turnId", text(turn)),
            ("requestMessageIds", JsonValue::Array(vec![text(MESSAGE)])),
            ("status", text("claimed")),
        ],
    );
    rig.round();
    assert_eq!(
        rig.spawns.load(Ordering::SeqCst),
        1,
        "the stopped review was never started again"
    );
    assert_eq!(
        field(
            store,
            "recovery_work_scope",
            "p/agent_a/wake-run-killed",
            "activeAttemptId"
        ),
        Some(JsonValue::Null),
        "the dead attempt still owns the run"
    );
}

/// A review whose start is refused transiently (another turn holds the
/// sign-in) goes on by itself: the message stays queued, the binding
/// stays whole, and a later round launches it again with no hand resume.
#[test]
fn a_review_refused_at_start_goes_on_by_itself() {
    let rig = Rig::with_output(
        "QUEUED",
        Child {
            routes: false,
            exit_code: i32::from(wefton_feature_ports::turn_end::NOT_SENT_EXIT),
        },
        None,
        None,
        b"error: linux_login_lock_busy holder=agent_other since=1700000000\n",
    );
    seed_review(&rig, "REPORTED");
    seed(
        &rig.state.store,
        "runs",
        "wake-run-killed",
        vec![
            ("runId", text("wake-run-killed")),
            ("projectId", text("p")),
            ("agentId", text(AGENT)),
            ("requestMessageId", text(MESSAGE)),
            ("taskId", text("task_a")),
            ("status", text("queued")),
        ],
    );
    for elapsed in 0..6 {
        rig.clock.state.lock().unwrap().0 = 200_000 + elapsed * 2_000;
        rig.round();
    }
    assert!(
        rig.spawns.load(Ordering::SeqCst) >= 2,
        "the review relaunched by itself"
    );
    assert_eq!(rig.message_state(), Some(text("QUEUED")));
    assert_eq!(
        field(&rig.state.store, "runs", "wake-run-killed", "status"),
        Some(text("queued")),
        "the binding stays whole for the relaunch"
    );
    assert_eq!(
        field(&rig.state.store, "review-outbox", MESSAGE, "state"),
        Some(text("ready")),
        "the outbox row stays ready for the relaunch"
    );
}

#[test]
fn a_request_the_scan_passes_over_says_why() {
    let rig = Rig::new(
        "QUEUED",
        Child {
            routes: false,
            exit_code: 0,
        },
    );
    seed_review(&rig, "IN_PROGRESS");
    rig.round();
    assert_eq!(rig.spawns.load(Ordering::SeqCst), 0);
    let store = &rig.state.store;
    assert_eq!(
        field(store, "runner-waiting", "p:agent_a", "reason"),
        Some(text("held"))
    );
    assert!(matches!(
        field(store, "runner-waiting", "p:agent_a", "error"),
        Some(JsonValue::String(why)) if why.contains("wefton review assign")
    ));
}

/// A request made for an assignment the task has left is withdrawn, and the
/// assignment queued behind it starts in the same round.
#[test]
fn a_dead_request_does_not_hold_back_the_assignment_behind_it() {
    let rig = Rig::new(
        "QUEUED",
        Child {
            routes: false,
            exit_code: 0,
        },
    );
    let store = &rig.state.store;
    let number = |value: u64| JsonValue::Number(JsonNumber::Unsigned(value));
    seed(
        store,
        "tasks",
        "task_a",
        vec![
            ("projectId", text("p")),
            ("state", text("IN_PROGRESS")),
            ("assignee", text(AGENT)),
            ("ownerEpoch", number(2)),
        ],
    );
    let mut dead = store.get_rec("messages", MESSAGE).unwrap();
    dead.id = "msg_dead".into();
    for (key, value) in [
        ("message_id", text("msg_dead")),
        ("idempotency_key", text("msg_dead")),
        ("task_id", text("task_a")),
        ("type", text("QUESTION")),
        ("ownerEpoch", number(1)),
        ("seq", number(0)),
        (
            "body",
            JsonValue::Object(BTreeMap::from([
                ("kind".into(), text("worker_completion")),
                ("text".into(), text("report")),
            ])),
        ),
    ] {
        dead.fields.insert(key.into(), value);
    }
    store.put("messages", dead);
    rig.round();
    assert_eq!(
        field(store, "messages", "msg_dead", "delivery_state"),
        Some(text("WITHDRAWN"))
    );
    assert_eq!(
        field(store, "messages", "msg_dead", "withdrawnReason"),
        Some(text("task_reassigned"))
    );
    assert_eq!(rig.spawns.load(Ordering::SeqCst), 1);
}

/// Whatever single write the process dies after, the next round leaves the
/// review queued, its run waiting and the dead claim given back.
#[test]
fn a_stopped_review_recovers_after_a_death_at_every_write() {
    let mut deaths = 0;
    for writes in 0..40 {
        let rig = Rig::new(
            "ROUTED",
            Child {
                routes: false,
                exit_code: 0,
            },
        );
        seed_review(&rig, "REPORTED");
        rig.seed_interrupted_turn();
        let store = &rig.state.store;
        seed(
            store,
            "recovery-work-scope",
            "p/agent_a/wake-run-killed",
            vec![
                ("ownerEpoch", JsonValue::Number(JsonNumber::Unsigned(1))),
                ("activeAttemptId", text("attempt_dead")),
            ],
        );
        seed(
            store,
            "recovery-dispatch-claims",
            "attempt_dead",
            vec![
                ("projectId", text("p")),
                ("agentId", text(AGENT)),
                ("runId", text("wake-run-killed")),
                ("status", text("claimed")),
            ],
        );
        let settle = || {
            let row = store.get_rec("runner-running", "p:agent_a")?;
            Some(wefton_agents::runner_svc::settle_stopped_turn(
                rig.state.clone(),
                Arc::new(TestClock {
                    state: rig.state.clone(),
                    sleeps: Mutex::new(Vec::new()),
                }),
                "p",
                &row,
            ))
        };
        store.die_after(Some(writes));
        let first = settle().expect("the running row is seeded");
        store.die_after(None);
        if let Some(again) = settle() {
            again.expect("the next round finishes the recovery");
        }
        assert_eq!(rig.message_state(), Some(text("QUEUED")), "{writes}");
        assert_eq!(
            field(store, "runs", "wake-run-killed", "status"),
            Some(text("queued")),
            "{writes}"
        );
        assert_eq!(
            field(
                store,
                "recovery-work-scope",
                "p/agent_a/wake-run-killed",
                "activeAttemptId"
            ),
            Some(JsonValue::Null),
            "{writes}"
        );
        assert_eq!(
            field(
                store,
                "recovery-work-scope",
                "p/agent_a/wake-run-killed",
                "ownerEpoch"
            ),
            Some(JsonValue::Number(JsonNumber::Unsigned(2))),
            "{writes}: the claim is given back once"
        );
        assert_eq!(
            field(store, "recovery-dispatch-claims", "attempt_dead", "status"),
            Some(text("retired")),
            "{writes}"
        );
        assert!(
            store.get_rec("runner-running", "p:agent_a").is_none(),
            "{writes}"
        );
        if first.is_ok() {
            break;
        }
        deaths += 1;
    }
    assert!(deaths >= 4, "only {deaths} writes were interrupted");
}

/// A request the scan passes over is named although another one is started.
#[test]
fn a_passed_over_request_is_named_beside_a_started_one() {
    let rig = Rig::new(
        "QUEUED",
        Child {
            routes: false,
            exit_code: 0,
        },
    );
    seed_review(&rig, "IN_PROGRESS");
    let store = &rig.state.store;
    let mut other = store.get_rec("messages", MESSAGE).unwrap();
    other.id = "msg_later".into();
    for (key, value) in [
        ("message_id", text("msg_later")),
        ("idempotency_key", text("msg_later")),
        ("seq", JsonValue::Number(JsonNumber::Unsigned(2))),
        (
            "body",
            JsonValue::Object(BTreeMap::from([
                ("kind".into(), text("verdict_correction")),
                ("text".into(), text("your verdict line")),
            ])),
        ),
    ] {
        other.fields.insert(key.into(), value);
    }
    store.put("messages", other);
    rig.round();
    assert_eq!(rig.spawns.load(Ordering::SeqCst), 1);
    assert!(matches!(
        field(store, "runner-waiting", "p:agent_a", "error"),
        Some(JsonValue::String(why)) if why.contains(MESSAGE)
    ));
}

/// The task line of runner status counts the tasks there are.
#[test]
fn status_counts_the_unfinished_tasks() {
    let rig = Rig::new(
        "ROUTED",
        Child {
            routes: false,
            exit_code: 0,
        },
    );
    let store = &rig.state.store;
    let before = wefton_agents::runner_svc::runner_status(&rig.service, "p", "human:test")
        .unwrap()
        .tasks;
    for (id, state) in [("a", "REPORTED"), ("b", "IN_PROGRESS"), ("c", "DONE")] {
        seed(
            store,
            "tasks",
            id,
            vec![
                ("projectId", text("p")),
                ("state", text(state)),
                ("updatedAt", text("2026-01-01T00:00:00.000Z")),
            ],
        );
    }
    let tasks = wefton_agents::runner_svc::runner_status(&rig.service, "p", "human:test")
        .unwrap()
        .tasks;
    assert_eq!(tasks.open, before.open + 2);
    assert!(
        tasks
            .by_state
            .get("REPORTED")
            .is_some_and(|count| *count >= 1)
    );
    assert!(tasks.oldest_open_task_activity_at.is_some());
}

#[test]
fn competing_reply_does_not_leave_message_routed() {
    use wefton_feature_ports::messages::{
        MessageRecovery, ReplySettlement, reply_settlement_audit,
    };
    let rig = Rig::new(
        "ROUTED",
        Child {
            routes: false,
            exit_code: 0,
        },
    );
    rig.seed_interrupted_turn();
    let clock = Arc::new(TestClock {
        state: rig.state.clone(),
        sleeps: Mutex::new(Vec::new()),
    });
    let settlement = wefton_messages::tasks_messages::recovery_settlement::production_settlement(
        rig.state.clone(),
        clock,
    );
    let addressed = vec![MESSAGE.to_string()];
    let first = ReplySettlement {
        project_id: "p".into(),
        agent_id: AGENT.into(),
        message_id: MESSAGE.into(),
        turn_id: "first-turn".into(),
        runtime_session_id: "session".into(),
        reply: "first answer".into(),
        audit: reply_settlement_audit("p", AGENT, MESSAGE, "session", "first-turn", &addressed)
            .unwrap(),
        early: false,
        addressed_message_ids: addressed,
    };
    settlement.stage_reply(&first).unwrap();
    settlement.settle_reply(&first).unwrap();
    seed(
        &rig.state.store,
        "turn-intents",
        "first-turn",
        vec![
            ("projectId", text("p")),
            ("agentId", text(AGENT)),
            ("messageId", text(MESSAGE)),
            ("turnId", text("first-turn")),
            ("sessionId", text("session")),
            ("reply", text("first answer")),
            ("early", JsonValue::Bool(false)),
            ("role", text("worker")),
        ],
    );
    seed(
        &rig.state.store,
        "turn-intents",
        "second-turn",
        vec![
            ("projectId", text("p")),
            ("agentId", text(AGENT)),
            ("messageId", text(MESSAGE)),
            ("turnId", text("second-turn")),
            ("sessionId", text("session")),
            ("reply", text("different answer")),
            ("early", JsonValue::Bool(false)),
            ("role", text("worker")),
        ],
    );
    set_state(&rig.state.store, "ROUTED");
    for _ in 0..20 {
        let _ = run_runner_once(&rig.service, &rig.request);
    }
    assert_ne!(rig.message_state(), Some(text("ROUTED")));
}

#[test]
fn wake_explains_the_per_agent_queue_limit() {
    let rig = Rig::new(
        "QUEUED",
        Child {
            routes: false,
            exit_code: 1,
        },
    );
    for index in 0..2000 {
        seed(
            &rig.state.store,
            "messages",
            &format!("extra-{index}"),
            vec![
                ("project_id", text("p")),
                ("to", text(AGENT)),
                ("delivery_state", text("QUEUED")),
            ],
        );
    }
    // A seat can drain more than one page. Only the full scan limit
    // stops it, even if the last page might contain an earlier request.
    for index in 2000..100_000 {
        seed(
            &rig.state.store,
            "messages",
            &format!("extra-{index}"),
            vec![],
        );
    }
    let error = run_runner_once(&rig.service, &rig.request).unwrap_err();
    assert_eq!(error.code, ErrorCode::LimitExceeded);
    assert!(
        error.message.contains("100000") && error.message.contains("wefton maintenance"),
        "{error:?}"
    );
    assert_eq!(rig.spawns.load(Ordering::SeqCst), 0);
}

#[test]
fn refused_wake_shows_sequence_and_current_retry_before_next_round() {
    let rig = Rig::with_output(
        "QUEUED",
        Child {
            routes: false,
            exit_code: i32::from(wefton_feature_ports::turn_end::NOT_SENT_EXIT),
        },
        None,
        None,
        b"error: refused (reason=retained_spawn_refused)\n",
    );
    for (elapsed, deadline) in [(0, 210_000), (10_000, 240_000)] {
        rig.clock.state.lock().unwrap().0 = 200_000 + elapsed;
        rig.round();
        let store = &rig.state.store;
        let wait = store.get_rec("runner-waiting", "p:agent_a").unwrap();
        let pause = store.get_rec("runner-wake-pauses", MESSAGE).unwrap();
        assert_eq!(
            wait.fields["oldest_seq"],
            JsonValue::Number(JsonNumber::Unsigned(1))
        );
        assert_eq!(
            pause.fields["retry_after_ms"],
            JsonValue::Number(JsonNumber::Unsigned(deadline))
        );
        assert_eq!(wait.fields["until_ms"], pause.fields["retry_after_ms"]);
    }
}
