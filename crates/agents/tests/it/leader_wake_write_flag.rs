use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use wefton_agents::runner_svc::{RunnerRequest, run_runner_once, runner_service};
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{StorePort, StoredRecord};

#[allow(dead_code)]
#[path = "common/runner_svc_fakes.rs"]
mod runner_svc_fakes;
use runner_svc_fakes::{MemState, MemStore, NoBackend, NoSessions, TestClock, TestHost};

fn fixture_error(message: &str) -> WeftonError {
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::IoError,
        message: message.into(),
        details: BTreeMap::new(),
    }
}

struct RecordingProcess {
    spawns: std::sync::Mutex<Vec<(String, Vec<String>)>>,
}

impl RecordingProcess {
    fn new() -> Self {
        Self {
            spawns: std::sync::Mutex::new(Vec::new()),
        }
    }
}

fn child_tree() -> wefton_contracts::platform_tree_records::ProcessTreeIdentity {
    use wefton_contracts::platform_tree_records::{
        AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism,
    };
    ProcessTreeIdentity {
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
    }
}

impl wefton_execution_ports::process::ProcessPort for RecordingProcess {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        Ok(Some(wefton_execution_ports::process::ChildExit {
            exit_code: Some(0),
            signal: None,
        }))
    }

    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        Err(fixture_error("spawn_detached unavailable"))
    }

    fn spawn(
        &self,
        request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        let agent = request
            .argv
            .windows(2)
            .find(|pair| pair[0] == "--agent")
            .map(|pair| pair[1].clone())
            .unwrap_or_default();
        self.spawns
            .lock()
            .unwrap()
            .push((agent, request.argv.clone()));
        Ok(wefton_execution_ports::process::ChildHandle {
            tree: child_tree(),
            stdin: Box::new(Vec::<u8>::new()),
            stdout: Box::new(std::io::Cursor::new(Vec::<u8>::new())),
            stderr: Box::new(std::io::Cursor::new(Vec::<u8>::new())),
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

struct DeadProbe;

impl wefton_execution_ports::process::LocalProbePort for DeadProbe {
    fn probe_local_executable(
        &self,
        _request: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<wefton_execution_ports::process::LocalProbeResult, WeftonError> {
        Err(fixture_error("probe_local_executable unavailable"))
    }

    fn is_pid_alive(&self, _pid: u32) -> Result<bool, WeftonError> {
        Ok(false)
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

fn seed_agent(store: &MemStore, id: &str, role: &str, worktree: JsonValue, kind: &str) {
    seed(
        store,
        "agents",
        id,
        fields(&[
            ("projectId", JsonValue::String("p".into())),
            ("runtimePluginId", JsonValue::String("runtime_a".into())),
            ("role", JsonValue::String(role.into())),
            ("status", JsonValue::String("IDLE".into())),
            ("worktree", worktree),
        ]),
    );
    let mut body = BTreeMap::new();
    body.insert("text".into(), JsonValue::String("do the thing".into()));
    body.insert("kind".into(), JsonValue::String(kind.into()));
    seed(
        store,
        "messages",
        &format!("msg_{id}"),
        fields(&[
            ("project_id", JsonValue::String("p".into())),
            ("message_id", JsonValue::String(format!("msg_{id}"))),
            ("delivery_state", JsonValue::String("QUEUED".into())),
            ("from", JsonValue::String("human:test".into())),
            ("to", JsonValue::String(id.into())),
            ("type", JsonValue::String("TASK_ASSIGN".into())),
            ("body", JsonValue::Object(body)),
            ("seq", JsonValue::Number(JsonNumber::Unsigned(1))),
        ]),
    );
}

#[test]
fn only_writer_roles_wake_with_write() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_agent(
        &state.store,
        "worker_a",
        "worker",
        JsonValue::String("/worktrees/p/worker_a".into()),
        "task",
    );
    // A reviewer seat wakes only on a bound review request or a verdict
    // correction (a bare review_request has no outbox launch authority),
    // so the reviewer wakes on a correction here. The flag assertions
    // below are unchanged.
    for (id, role, kind) in [
        ("leader_a", "leader", "task"),
        ("reviewer_a", "reviewer", "verdict_correction"),
        ("researcher_a", "researcher", "task"),
        ("dispatcher_a", "dispatcher", "task"),
    ] {
        seed_agent(&state.store, id, role, JsonValue::Null, kind);
    }
    // An older runner recorded a wake failure for the leader's message; the
    // upgraded round must drop that stale record instead of showing it.
    seed(
        &state.store,
        "runner-wake-failures",
        "msg_leader_a",
        fields(&[("count", JsonValue::Number(JsonNumber::Unsigned(1)))]),
    );
    let clock = Arc::new(TestClock {
        state: state.clone(),
        sleeps: std::sync::Mutex::new(Vec::new()),
    });
    let process = Arc::new(RecordingProcess::new());
    let service = runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        clock,
        Arc::new(DeadProbe),
        Arc::new(TestHost { available: true }),
        process.clone(),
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
    run_runner_once(
        &service,
        &RunnerRequest {
            project_id: "p".into(),
            actor: "human:test".into(),
            once: true,
            interval: Some(Duration::from_millis(10)),
            grace: None,
            paused: false,
            restart: None,
        },
    )
    .expect("round runs");
    let spawns = process.spawns.lock().unwrap();
    assert_eq!(
        spawns.len(),
        4,
        "every runnable role with mail wakes: {spawns:?}"
    );
    assert!(
        spawns.iter().all(|(agent, _)| agent != "leader_a"),
        "the leader is never a wake candidate: {spawns:?}"
    );
    for (agent, argv) in spawns.iter() {
        let head = &argv[..argv.iter().position(|arg| arg == "--run-id").unwrap()];
        if agent == "worker_a" {
            assert!(
                head.contains(&"--write".to_string()),
                "worker wakes with --write: {argv:?}"
            );
        } else {
            assert!(
                !argv.contains(&"--write".to_string()),
                "{agent} wakes without --write: {argv:?}"
            );
            assert_eq!(
                head,
                [
                    "session",
                    "run",
                    "--agent",
                    agent,
                    "--project",
                    "p",
                    "--actor",
                    "human:test",
                    "--data-dir",
                    "/work",
                    "--once",
                ],
                "{agent} argv keeps the no-write order"
            );
        }
    }
    drop(spawns);
    // The skipped leader leaves no launch attempt and no failure behind.
    assert!(
        state
            .store
            .coll("runs")
            .values()
            .all(|row| row.fields.get("agentId") != Some(&JsonValue::String("leader_a".into()))),
        "no launch attempt for the leader"
    );
    assert!(
        state
            .store
            .get_rec("runner-wake-failures", "msg_leader_a")
            .is_none(),
        "the stale wake failure is cleared on upgrade"
    );
    let message = state
        .store
        .get_rec("messages", "msg_leader_a")
        .expect("leader message survives the round");
    assert_eq!(
        message.fields.get("delivery_state"),
        Some(&JsonValue::String("QUEUED".into())),
        "leader mail stays queued"
    );
    // Leader mail is not waiting work and gets no placeholder: it
    // stays QUEUED for `wait` and `inbox` to show from the message itself.
    assert!(
        state
            .store
            .get_rec("runner-waiting", "p:leader_a")
            .is_none(),
        "no waiting row for leader mail"
    );
    assert!(
        state.store.coll("leader-inbox").is_empty(),
        "no placeholder notice for leader mail"
    );
    run_runner_once(
        &service,
        &RunnerRequest {
            project_id: "p".into(),
            actor: "human:test".into(),
            once: true,
            interval: Some(Duration::from_millis(10)),
            grace: None,
            paused: false,
            restart: None,
        },
    )
    .expect("second round runs");
    assert!(
        state.store.coll("leader-inbox").is_empty(),
        "still no placeholder after another round"
    );
}

fn pending_inbox_notices(store: &MemStore) -> Vec<(String, String, String)> {
    let inbox = store
        .get_rec("leader-inbox", "p")
        .expect("leader inbox row exists");
    let Some(JsonValue::String(payload)) = inbox.fields.get("payload") else {
        panic!("inbox row carries a payload: {:?}", inbox.fields);
    };
    let payload: serde_json::Value = serde_json::from_str(payload).expect("inbox payload parses");
    let Some(pending) = payload
        .get("pending")
        .and_then(|pending| pending.as_array())
    else {
        panic!("inbox has a pending list: {payload}");
    };
    pending
        .iter()
        .map(|notice| {
            let text = |key: &str| {
                notice
                    .get(key)
                    .and_then(|value| value.as_str())
                    .unwrap_or_else(|| panic!("notice {key} is text: {notice}"))
                    .to_owned()
            };
            (text("id"), text("kind"), text("text"))
        })
        .collect()
}

fn seed_queued_text(store: &MemStore, agent: &str, message: &str, seq: u64, queued_at: &str) {
    let mut body = BTreeMap::new();
    body.insert("kind".into(), JsonValue::String(String::new()));
    body.insert("text".into(), JsonValue::String("do the thing".into()));
    seed(
        store,
        "messages",
        message,
        fields(&[
            ("project_id", JsonValue::String("p".into())),
            ("message_id", JsonValue::String(message.into())),
            ("delivery_state", JsonValue::String("QUEUED".into())),
            ("from", JsonValue::String("human:test".into())),
            ("to", JsonValue::String(agent.into())),
            ("type", JsonValue::String("TASK_ASSIGN".into())),
            ("body", JsonValue::Object(body)),
            ("seq", JsonValue::Number(JsonNumber::Unsigned(seq))),
            ("queued_at", JsonValue::String(queued_at.into())),
        ]),
    );
}

fn seed_bare_agent(store: &MemStore, id: &str, role: &str) {
    seed(
        store,
        "agents",
        id,
        fields(&[
            ("projectId", JsonValue::String("p".into())),
            ("runtimePluginId", JsonValue::String("runtime_a".into())),
            ("role", JsonValue::String(role.into())),
            ("status", JsonValue::String("IDLE".into())),
            ("worktree", JsonValue::Null),
        ]),
    );
}

fn seed_message(
    store: &MemStore,
    agent: &str,
    message: &str,
    seq: u64,
    kind: &str,
    delivery: &str,
    extra: &[(&str, JsonValue)],
) {
    let mut body = BTreeMap::new();
    body.insert("kind".into(), JsonValue::String(kind.into()));
    body.insert("text".into(), JsonValue::String("do the thing".into()));
    let mut pairs = vec![
        ("project_id", JsonValue::String("p".into())),
        ("message_id", JsonValue::String(message.into())),
        ("delivery_state", JsonValue::String(delivery.into())),
        ("from", JsonValue::String("human:test".into())),
        ("to", JsonValue::String(agent.into())),
        ("type", JsonValue::String("TASK_ASSIGN".into())),
        ("body", JsonValue::Object(body)),
        ("seq", JsonValue::Number(JsonNumber::Unsigned(seq))),
    ];
    for (key, value) in extra {
        pairs.push((key, value.clone()));
    }
    seed(store, "messages", message, fields(&pairs));
}

fn run_round(state: &Arc<MemState>, timers: bool) -> Arc<RecordingProcess> {
    let (result, process) = run_round_inner(state, timers);
    result.expect("round runs");
    process
}

fn run_round_inner(
    state: &Arc<MemState>,
    timers: bool,
) -> (Result<(), WeftonError>, Arc<RecordingProcess>) {
    use wefton_agents::runner_svc::timers::{TimersConfig, VerdictRetry};
    let clock = Arc::new(TestClock {
        state: state.clone(),
        sleeps: std::sync::Mutex::new(Vec::new()),
    });
    let process = Arc::new(RecordingProcess::new());
    let service = runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        clock,
        Arc::new(DeadProbe),
        Arc::new(TestHost { available: true }),
        process.clone(),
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
    let service = if timers {
        service.with_timers(TimersConfig {
            first_minutes: 1,
            repeat_cap_minutes: 1,
            send: Arc::new(|_| Ok("timer-message".into())),
            retry: Arc::new(|_, _, _| VerdictRetry::NoVerdict),
            loop_sweep: None,
        })
    } else {
        service
    };
    let result = run_runner_once(
        &service,
        &RunnerRequest {
            project_id: "p".into(),
            actor: "human:test".into(),
            once: true,
            interval: Some(Duration::from_millis(10)),
            grace: None,
            paused: false,
            restart: None,
        },
    );
    (result, process)
}

#[test]
fn leader_later_queued_message_is_announced_while_oldest_waits() {
    let token = wefton_isolation_rules::iso_policy::IDENTITY_ONLY_REASON;
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_bare_agent(&state.store, "leader_c", "leader");
    seed_message(
        &state.store,
        "leader_c",
        "msg_first",
        1,
        "task",
        "QUEUED",
        &[],
    );
    seed_message(
        &state.store,
        "leader_c",
        "msg_second",
        2,
        "task",
        "QUEUED",
        &[],
    );
    let process = run_round(&state, false);
    assert!(
        process.spawns.lock().unwrap().is_empty(),
        "no launch attempt for the leader"
    );
    let _ = token;
    assert!(
        state.store.coll("leader-inbox").is_empty(),
        "no placeholder notices for leader mail"
    );
    assert!(
        state
            .store
            .get_rec("runner-waiting", "p:leader_c")
            .is_none(),
        "leader mail is not waiting work"
    );
    for id in ["msg_first", "msg_second"] {
        assert_eq!(
            message_row(&state.store, id).fields.get("delivery_state"),
            Some(&JsonValue::String("QUEUED".into())),
            "{id} stays queued for the leader to read"
        );
    }
    run_round(&state, false);
    assert!(
        state.store.coll("leader-inbox").is_empty(),
        "still no placeholder after another round"
    );
}

#[test]
fn leader_typed_mail_is_not_a_stall_warning() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_bare_agent(&state.store, "worker_d", "worker");
    seed_bare_agent(&state.store, "leader_d", "leader");
    // The fixture clock sits at epoch + 200s, so epoch-midnight mail is 3
    // minutes old: due under a 1-minute first step. The worker's typed mail
    // must warn; the leader's identical mail must not.
    let old = [(
        "queued_at",
        JsonValue::String("1970-01-01T00:00:00.000Z".into()),
    )];
    for (agent, prefix) in [("worker_d", "msg_worker"), ("leader_d", "msg_leader")] {
        seed_message(
            &state.store,
            agent,
            &format!("{prefix}_review"),
            1,
            "review_request",
            "QUEUED",
            &old,
        );
        seed_message(
            &state.store,
            agent,
            &format!("{prefix}_rework"),
            2,
            "rework_request",
            "QUEUED",
            &old,
        );
    }
    run_round(&state, true);
    let alerts = state.store.coll("runner-alerts");
    assert_eq!(
        alerts.len(),
        2,
        "only the worker's typed mail warns: {alerts:?}"
    );
    let mut items: Vec<String> = alerts
        .values()
        .map(|alert| match alert.fields.get("item") {
            Some(JsonValue::String(item)) => item.clone(),
            other => panic!("alert names its item: {other:?}"),
        })
        .collect();
    items.sort();
    assert_eq!(items, ["msg_worker_review", "msg_worker_rework"]);
    let mut kinds: Vec<String> = alerts
        .values()
        .map(|alert| match alert.fields.get("kind") {
            Some(JsonValue::String(kind)) => kind.clone(),
            other => panic!("alert names its kind: {other:?}"),
        })
        .collect();
    kinds.sort();
    assert_eq!(kinds, ["review_request", "rework_request"]);
    assert!(
        state
            .store
            .get_rec("runner-waiting", "p:leader_d")
            .is_none(),
        "the leader's typed mail is not waiting work"
    );
    assert_eq!(
        message_row(&state.store, "msg_leader_review")
            .fields
            .get("delivery_state"),
        Some(&JsonValue::String("QUEUED".into())),
        "leader mail stays queued for the leader to read"
    );
}

fn message_row(store: &MemStore, id: &str) -> StoredRecord {
    store
        .get_rec("messages", id)
        .unwrap_or_else(|| panic!("{id} survives the round"))
}

fn assert_failed_with(store: &MemStore, id: &str, outcome: &JsonValue) {
    let row = message_row(store, id);
    assert_eq!(
        row.fields.get("delivery_state"),
        Some(&JsonValue::String("FAILED".into())),
        "{id} stays failed"
    );
    assert_eq!(
        row.fields.get("outcome"),
        Some(outcome),
        "{id} keeps its outcome"
    );
}

fn inbox_notices_or_empty(store: &MemStore) -> Vec<(String, String, String)> {
    if store.get_rec("leader-inbox", "p").is_none() {
        return Vec::new();
    }
    pending_inbox_notices(store)
}

#[test]
fn leader_human_marked_failure_is_final_across_rounds() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_bare_agent(&state.store, "leader_f1", "leader");
    // A person marked these messages FAILED; FAILED is final for every
    // reason, including the refusal token itself.
    let token = wefton_isolation_rules::iso_policy::IDENTITY_ONLY_REASON;
    seed_message(
        &state.store,
        "leader_f1",
        "msg_human_failed",
        1,
        "task",
        "FAILED",
        &[("outcome", JsonValue::String("owner_rejected".into()))],
    );
    seed_message(
        &state.store,
        "leader_f1",
        "msg_human_token",
        2,
        "task",
        "FAILED",
        &[("outcome", JsonValue::String(token.into()))],
    );
    // The same failure in the archive collection stays as it is too.
    seed_message(
        &state.store,
        "leader_f1",
        "msg_human_archived",
        3,
        "task",
        "FAILED",
        &[("outcome", JsonValue::String(token.into()))],
    );
    let archived = message_row(&state.store, "msg_human_archived");
    state
        .store
        .delete("messages", "msg_human_archived", None)
        .expect("the archived row leaves the live collection");
    state.store.put("messages-archive", archived);
    for round in 1..=3 {
        let process = run_round(&state, false);
        assert!(
            process.spawns.lock().unwrap().is_empty(),
            "round {round}: no launch attempt for the leader"
        );
        assert_failed_with(
            &state.store,
            "msg_human_failed",
            &JsonValue::String("owner_rejected".into()),
        );
        assert_failed_with(
            &state.store,
            "msg_human_token",
            &JsonValue::String(token.into()),
        );
        let archived = state
            .store
            .get_rec("messages-archive", "msg_human_archived")
            .unwrap_or_else(|| panic!("round {round}: the archived failure stays archived"));
        assert_eq!(
            archived.fields.get("delivery_state"),
            Some(&JsonValue::String("FAILED".into())),
            "round {round}: the archived failure stays failed"
        );
        assert_eq!(
            archived.fields.get("outcome"),
            Some(&JsonValue::String(token.into())),
            "round {round}: the archived failure keeps its outcome"
        );
    }
    assert!(
        state
            .store
            .get_rec("messages", "msg_human_archived")
            .is_none(),
        "the archived failure is never moved back to live storage"
    );
    assert!(
        state
            .store
            .get_rec("runner-waiting", "p:leader_f1")
            .is_none(),
        "failed mail is shown as failed, never as waiting"
    );
    assert!(
        inbox_notices_or_empty(&state.store).is_empty(),
        "failed mail is not announced"
    );
}

#[test]
fn leader_watchdog_failures_are_final_across_rounds() {
    let token = wefton_isolation_rules::iso_policy::IDENTITY_ONLY_REASON;
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_bare_agent(&state.store, "leader_f2", "leader");
    for (seq, id, outcome) in [
        (1, "msg_timeout", "timeout_stall"),
        (2, "msg_lost", "runner_lost"),
        (3, "msg_admission", "admission_deadline"),
    ] {
        seed_message(
            &state.store,
            "leader_f2",
            id,
            seq,
            "task",
            "FAILED",
            &[("outcome", JsonValue::String(outcome.into()))],
        );
    }
    // Missing, null, or mixed reasons stay failed too.
    seed_message(
        &state.store,
        "leader_f2",
        "msg_no_outcome",
        4,
        "task",
        "FAILED",
        &[],
    );
    seed_message(
        &state.store,
        "leader_f2",
        "msg_null_outcome",
        5,
        "task",
        "FAILED",
        &[("outcome", JsonValue::Null)],
    );
    seed_message(
        &state.store,
        "leader_f2",
        "msg_mixed_outcome",
        6,
        "task",
        "FAILED",
        &[
            ("outcome", JsonValue::String(token.into())),
            ("reason", JsonValue::String("timeout_stall".into())),
        ],
    );
    for round in 1..=3 {
        run_round(&state, false);
        for (id, outcome) in [
            ("msg_timeout", "timeout_stall"),
            ("msg_lost", "runner_lost"),
            ("msg_admission", "admission_deadline"),
        ] {
            assert_failed_with(&state.store, id, &JsonValue::String(outcome.into()));
        }
        for id in ["msg_no_outcome", "msg_null_outcome"] {
            let row = message_row(&state.store, id);
            assert_eq!(
                row.fields.get("delivery_state"),
                Some(&JsonValue::String("FAILED".into())),
                "round {round}: {id} stays failed"
            );
            assert!(
                matches!(row.fields.get("outcome"), None | Some(JsonValue::Null)),
                "round {round}: {id} keeps its missing outcome"
            );
        }
        let mixed = message_row(&state.store, "msg_mixed_outcome");
        assert_eq!(
            mixed.fields.get("delivery_state"),
            Some(&JsonValue::String("FAILED".into())),
            "round {round}: mixed records stay failed"
        );
        assert_eq!(
            mixed.fields.get("outcome"),
            Some(&JsonValue::String(token.into()))
        );
        assert_eq!(
            mixed.fields.get("reason"),
            Some(&JsonValue::String("timeout_stall".into()))
        );
    }
    assert!(
        state
            .store
            .get_rec("runner-waiting", "p:leader_f2")
            .is_none(),
        "failed mail is shown as failed, never as waiting"
    );
    assert!(
        inbox_notices_or_empty(&state.store).is_empty(),
        "failed mail is not announced"
    );
}

#[test]
fn identity_only_waiting_lists_only_the_shared_token() {
    use wefton_agents::runner_svc::wake::identity_only_waiting;
    let token = wefton_isolation_rules::iso_policy::IDENTITY_ONLY_REASON;
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    for (id, project, agent, seq, reason) in [
        ("p:leader_x", "p", "leader_x", 4, token),
        ("p:worker_x", "p", "worker_x", 9, "next_round"),
        ("a:leader_y", "a", "leader_y", 1, token),
    ] {
        seed(
            &state.store,
            "runner-waiting",
            id,
            fields(&[
                ("project_id", JsonValue::String(project.into())),
                ("agent_id", JsonValue::String(agent.into())),
                ("oldest_seq", JsonValue::Number(JsonNumber::Unsigned(seq))),
                ("reason", JsonValue::String(reason.into())),
                ("error", JsonValue::String("wait detail".into())),
            ]),
        );
    }
    let waits = identity_only_waiting(&state.store);
    assert_eq!(
        waits
            .iter()
            .map(|wait| (wait.project_id.as_str(), wait.agent_id.as_str()))
            .collect::<Vec<_>>(),
        [("a", "leader_y"), ("p", "leader_x")],
        "only the token rows, sorted by project, then agent"
    );
    assert_eq!(waits[0].oldest_seq, 1);
    assert_eq!(waits[1].oldest_seq, 4);
    assert_eq!(waits[0].error.as_deref(), Some("wait detail"));
}

#[test]
fn leader_mail_is_not_a_stall_warning() {
    use wefton_agents::runner_svc::timers::{TimersConfig, VerdictRetry};
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    for (id, role) in [("worker_b", "worker"), ("leader_b", "leader")] {
        seed(
            &state.store,
            "agents",
            id,
            fields(&[
                ("projectId", JsonValue::String("p".into())),
                ("runtimePluginId", JsonValue::String("runtime_a".into())),
                ("role", JsonValue::String(role.into())),
                ("status", JsonValue::String("IDLE".into())),
                ("worktree", JsonValue::Null),
            ]),
        );
    }
    // The fixture clock sits at epoch + 200s, so epoch-midnight mail is 3
    // minutes old: due under a 1-minute first step. Only the worker's may
    // warn. The leader's is seeded first so the skip cannot hide behind order.
    seed_queued_text(
        &state.store,
        "leader_b",
        "msg_leader_b",
        1,
        "1970-01-01T00:00:00.000Z",
    );
    seed_queued_text(
        &state.store,
        "worker_b",
        "msg_worker_b",
        2,
        "1970-01-01T00:00:00.000Z",
    );
    let clock = Arc::new(TestClock {
        state: state.clone(),
        sleeps: std::sync::Mutex::new(Vec::new()),
    });
    let process = Arc::new(RecordingProcess::new());
    let service = runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        clock,
        Arc::new(DeadProbe),
        Arc::new(TestHost { available: true }),
        process.clone(),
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
    })
    .with_timers(TimersConfig {
        first_minutes: 1,
        repeat_cap_minutes: 1,
        send: Arc::new(|_| Ok("timer-message".into())),
        retry: Arc::new(|_, _, _| VerdictRetry::NoVerdict),
        loop_sweep: None,
    });
    run_runner_once(
        &service,
        &RunnerRequest {
            project_id: "p".into(),
            actor: "human:test".into(),
            once: true,
            interval: Some(Duration::from_millis(10)),
            grace: None,
            paused: false,
            restart: None,
        },
    )
    .expect("round runs");
    let alerts = state.store.coll("runner-alerts");
    assert_eq!(alerts.len(), 1, "only the worker message warns: {alerts:?}");
    let alert = alerts.values().next().unwrap();
    assert_eq!(
        alert.fields.get("item"),
        Some(&JsonValue::String("msg_worker_b".into()))
    );
    let notices = pending_inbox_notices(&state.store);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(
        notices.iter().any(|(_, kind, text)| kind == "timer_alert"
            && text.contains("msg_worker_b")
            && !text.contains("msg_leader_b")),
        "the stall warning names only the worker message: {notices:?}"
    );
    assert!(
        !notices
            .iter()
            .any(|(_, kind, _)| kind == wefton_isolation_rules::iso_policy::IDENTITY_ONLY_REASON),
        "no placeholder is written for leader mail: {notices:?}"
    );
}

/// A clock at the real now: endless waits repeat after 30 minutes, which
/// the rig's fixed 200 s clock can never reach.
struct RealNowClock;

impl wefton_execution_ports::clock::ClockPort for RealNowClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::SystemTime::now()
    }

    fn sleep(&self, _ms: u64) {}

    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(fixture_error("clock reconcile is unavailable"))
    }
}

fn run_round_at_now(state: &Arc<MemState>) {
    use wefton_agents::runner_svc::timers::{TimersConfig, VerdictRetry};
    let service = runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        Arc::new(RealNowClock),
        Arc::new(DeadProbe),
        Arc::new(TestHost { available: true }),
        Arc::new(RecordingProcess::new()),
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
    })
    .with_timers(TimersConfig {
        first_minutes: 1,
        repeat_cap_minutes: 1,
        send: Arc::new(|_| Ok("timer-message".into())),
        retry: Arc::new(|_, _, _| VerdictRetry::NoVerdict),
        loop_sweep: None,
    });
    run_runner_once(
        &service,
        &RunnerRequest {
            project_id: "p".into(),
            actor: "human:test".into(),
            once: true,
            interval: Some(Duration::from_millis(10)),
            grace: None,
            paused: false,
            restart: None,
        },
    )
    .expect("round runs");
}

#[test]
fn leaselife_endless_waits_repeat_after_thirty_minutes() {
    use wefton_agents::lease_store::lease_time_text;
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_bare_agent(&state.store, "worker_w", "worker");
    let now = std::time::SystemTime::now();
    let ms = |ago_min: u64| {
        u64::try_from(
            (now - Duration::from_secs(ago_min * 60))
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap()
    };
    let iso = |ago_min: u64| lease_time_text(now - Duration::from_secs(ago_min * 60));
    let wish = |ago_min: u64| {
        JsonValue::Object(
            [
                (
                    "reason".to_string(),
                    JsonValue::String("no seat of another vendor".into()),
                ),
                (
                    "since".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(ms(ago_min))),
                ),
                (
                    "revision".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(1)),
                ),
                ("actor".to_string(), JsonValue::String("human:test".into())),
            ]
            .into(),
        )
    };
    // At 269 minutes only the 30-minute repeat is due; one of 5 minutes stays quiet.
    for (id, ago) in [("task_seat_old", 269), ("task_seat_young", 5)] {
        seed(
            &state.store,
            "tasks",
            id,
            fields(&[
                ("projectId", JsonValue::String("p".into())),
                ("state", JsonValue::String("REPORTED".into())),
                ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
                ("assignee", JsonValue::String("worker_w".into())),
                ("reviewSeatWait", wish(ago)),
            ]),
        );
    }
    // At 270 minutes the next reminder for an unpromoted PASS is due.
    let pass = |extra: Vec<(&str, JsonValue)>| {
        let mut entry: Vec<(&str, JsonValue)> = vec![
            ("reviewerAgentId", JsonValue::String("reviewer_r".into())),
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
            ("verdict", JsonValue::String("PASS".into())),
            ("at", JsonValue::String(iso(270))),
        ];
        entry.extend(extra);
        JsonValue::Array(vec![JsonValue::Object(
            entry
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect(),
        )])
    };
    seed(
        &state.store,
        "tasks",
        "task_pass_old",
        fields(&[
            ("projectId", JsonValue::String("p".into())),
            ("state", JsonValue::String("REPORTED".into())),
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
            ("assignee", JsonValue::String("worker_w".into())),
            ("updatedAt", JsonValue::String(iso(270))),
            ("reviews", pass(vec![])),
        ]),
    );
    // No reminder: an advisory PASS is not the verdict promote asks for.
    seed(
        &state.store,
        "tasks",
        "task_pass_advisory",
        fields(&[
            ("projectId", JsonValue::String("p".into())),
            ("state", JsonValue::String("REPORTED".into())),
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
            ("assignee", JsonValue::String("worker_w".into())),
            ("updatedAt", JsonValue::String(iso(270))),
            ("reviews", pass(vec![("advisory", JsonValue::Bool(true))])),
        ]),
    );
    // No reminder: promoted already, even though still REPORTED.
    seed(
        &state.store,
        "tasks",
        "task_pass_promoted",
        fields(&[
            ("projectId", JsonValue::String("p".into())),
            ("state", JsonValue::String("REPORTED".into())),
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
            ("assignee", JsonValue::String("worker_w".into())),
            ("updatedAt", JsonValue::String(iso(270))),
            ("integratedBatch", JsonValue::String("batch_done".into())),
            ("reviews", pass(vec![])),
        ]),
    );
    // No reminder: an answer closes instead of promoting.
    seed(
        &state.store,
        "tasks",
        "task_pass_answer",
        fields(&[
            ("projectId", JsonValue::String("p".into())),
            ("state", JsonValue::String("REPORTED".into())),
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
            ("assignee", JsonValue::String("worker_w".into())),
            ("updatedAt", JsonValue::String(iso(270))),
            ("answerNoChange", JsonValue::Bool(true)),
            ("reviews", pass(vec![])),
        ]),
    );
    // No seat reminder: the stored reason is a failed start, not a wait
    // for a seat of another vendor.
    seed(
        &state.store,
        "tasks",
        "task_seat_failedstart",
        fields(&[
            ("projectId", JsonValue::String("p".into())),
            ("state", JsonValue::String("REPORTED".into())),
            ("reportRevision", JsonValue::Number(JsonNumber::Unsigned(1))),
            ("assignee", JsonValue::String("worker_w".into())),
            (
                "reviewSeatWait",
                JsonValue::Object(
                    [
                        (
                            "reason".to_string(),
                            JsonValue::String("the seat's worker is gone".into()),
                        ),
                        ("failed".to_string(), JsonValue::Bool(true)),
                        (
                            "since".to_string(),
                            JsonValue::Number(JsonNumber::Unsigned(ms(269))),
                        ),
                        (
                            "revision".to_string(),
                            JsonValue::Number(JsonNumber::Unsigned(1)),
                        ),
                        ("actor".to_string(), JsonValue::String("human:test".into())),
                    ]
                    .into(),
                ),
            ),
        ]),
    );
    run_round_at_now(&state);
    run_round_at_now(&state);
    let alerts = state.store.coll("runner-alerts");
    let mut kinds: Vec<String> = alerts
        .values()
        .map(|alert| match alert.fields.get("kind") {
            Some(JsonValue::String(kind)) => kind.clone(),
            other => panic!("alert names its kind: {other:?}"),
        })
        .collect();
    kinds.sort();
    assert_eq!(kinds, ["seat_wait", "unpromoted_pass"]);
    assert!(
        alerts.contains_key("seat_wait:task_seat_old:1:30")
            && alerts.contains_key("unpromoted_pass:task_pass_old:1:270"),
        "first repeat at 30 minutes, next at 270: {:?}",
        alerts.keys().collect::<Vec<_>>()
    );
    let notices = pending_inbox_notices(&state.store);
    assert_eq!(notices.len(), 2, "both waits reach the inbox: {notices:?}");
    assert!(
        notices
            .iter()
            .any(|(_, _, text)| text.contains("task_seat_old") && text.contains("another vendor")),
        "the seat wait is repeated: {notices:?}"
    );
    assert!(
        notices
            .iter()
            .any(|(_, _, text)| text.contains("task_pass_old") && text.contains("Promote it")),
        "the unpromoted PASS is repeated: {notices:?}"
    );
    assert!(
        notices
            .iter()
            .any(|(_, _, text)| text.contains("task_pass_old") && text.contains("wefton status")),
        "the repeat names project status for the exact promote command: {notices:?}"
    );
    assert!(
        notices
            .iter()
            .all(|(_, _, text)| !text.contains("expect-main")),
        "no placeholder main oid is printed: {notices:?}"
    );
    for quiet in [
        "task_pass_advisory",
        "task_pass_promoted",
        "task_pass_answer",
        "task_seat_failedstart",
    ] {
        assert!(
            !alerts.keys().any(|key| key.contains(quiet)),
            "no reminder for {quiet}: {:?}",
            alerts.keys().collect::<Vec<_>>()
        );
        assert!(
            notices.iter().all(|(_, _, text)| !text.contains(quiet)),
            "no notice for {quiet}: {notices:?}"
        );
    }
}

fn run_round_with_holds(
    state: &Arc<MemState>,
    holds: Option<Arc<wefton_agents::runner_svc::RunnerHolds>>,
) {
    use wefton_agents::runner_svc::timers::{TimersConfig, VerdictRetry};
    let service = runner_service(
        state.clone(),
        Arc::new(NoBackend),
        Arc::new(NoSessions),
        Arc::new(RealNowClock),
        Arc::new(DeadProbe),
        Arc::new(TestHost { available: true }),
        Arc::new(RecordingProcess::new()),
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
    })
    .with_timers(TimersConfig {
        first_minutes: 15,
        repeat_cap_minutes: 120,
        send: Arc::new(|_| Ok("timer-message".into())),
        retry: Arc::new(|_, _, _| VerdictRetry::NoVerdict),
        loop_sweep: None,
    });
    let service = match holds {
        Some(holds) => service.with_holds(holds),
        None => service,
    };
    run_runner_once(
        &service,
        &RunnerRequest {
            project_id: "p".into(),
            actor: "human:test".into(),
            once: true,
            interval: Some(Duration::from_millis(10)),
            grace: None,
            paused: false,
            restart: None,
        },
    )
    .expect("round runs");
}

fn quota_hold() -> Arc<wefton_agents::runner_svc::RunnerHolds> {
    use wefton_agents::runner_svc::RunnerHold;
    Arc::new(|_| {
        Ok(vec![RunnerHold {
            pool: "codex".into(),
            quota_group: "default".into(),
            class: "quota".into(),
            next_eligible: None,
            agent: None,
            note: None,
        }])
    })
}

fn waiting_reason(store: &MemStore, agent: &str) -> String {
    let rows = store.coll("runner-waiting");
    assert_eq!(rows.len(), 1, "one wait is recorded: {rows:?}");
    let row = rows.values().next().unwrap();
    assert_eq!(
        row.fields.get("agent_id"),
        Some(&JsonValue::String(agent.into()))
    );
    match row.fields.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        other => panic!("the wait names its reason: {other:?}"),
    }
}

fn set_paused(store: &MemStore, agent: &str, paused: bool) {
    let mut row = store.get_rec("agents", agent).expect("agent row");
    row.fields
        .insert("paused".to_string(), JsonValue::Bool(paused));
    store.put("agents", row);
}

/// While a quota hold stands over the recipient, the timer
/// alerts once per cause instead of every step, and never advises `runner
/// start` — the runner that writes it already runs. When the hold clears,
/// the step schedule resumes; when the hold returns, it alerts anew.
#[test]
fn leaselife_w63_held_message_alerts_once_per_cause() {
    use wefton_agents::lease_store::lease_time_text;
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed(
        &state.store,
        "agents",
        "worker_h",
        fields(&[
            ("projectId", JsonValue::String("p".into())),
            ("runtimePluginId", JsonValue::String("codex".into())),
            ("role", JsonValue::String("worker".into())),
            ("status", JsonValue::String("IDLE".into())),
            ("worktree", JsonValue::Null),
        ]),
    );
    let now = std::time::SystemTime::now();
    let iso = lease_time_text(now - Duration::from_secs(40 * 60));
    seed_queued_text(&state.store, "worker_h", "msg_held_1", 1, &iso);
    let hold_key = "message:msg_held_1:waiting:quota_exhausted";

    // While the hold stands, two rounds still fire exactly one alert.
    run_round_with_holds(&state, Some(quota_hold()));
    run_round_with_holds(&state, Some(quota_hold()));
    assert_eq!(waiting_reason(&state.store, "worker_h"), "quota_exhausted");
    let alerts = state.store.coll("runner-alerts");
    assert_eq!(alerts.len(), 1, "one alert while held: {alerts:?}");
    assert!(alerts.contains_key(hold_key), "one per cause: {alerts:?}");
    let notices = pending_inbox_notices(&state.store);
    assert_eq!(notices.len(), 1, "the hold reaches the inbox: {notices:?}");
    assert_eq!(notices[0].0, hold_key);
    assert!(
        notices[0].2.contains("quota_exhausted")
            && notices[0].2.contains("wefton status --project p"),
        "the alert names the wait: {}",
        notices[0].2
    );
    assert!(
        !notices[0].2.contains("runner start"),
        "never advises what already runs: {}",
        notices[0].2
    );

    // The hold clears (the seat is paused instead, so no turn starts): the
    // step schedule resumes and forgets the hold alert.
    set_paused(&state.store, "worker_h", true);
    run_round_with_holds(&state, None);
    assert_eq!(waiting_reason(&state.store, "worker_h"), "agent_paused");
    let alerts = state.store.coll("runner-alerts");
    assert!(
        alerts.contains_key("message:msg_held_1:30"),
        "the step schedule resumes: {alerts:?}"
    );
    assert!(
        !alerts.contains_key(hold_key),
        "the cleared hold is forgotten: {alerts:?}"
    );

    // The hold returns: it alerts anew.
    set_paused(&state.store, "worker_h", false);
    run_round_with_holds(&state, Some(quota_hold()));
    assert_eq!(waiting_reason(&state.store, "worker_h"), "quota_exhausted");
    let alerts = state.store.coll("runner-alerts");
    assert!(
        alerts.contains_key(hold_key),
        "the returned hold alerts anew: {alerts:?}"
    );
    let notices = pending_inbox_notices(&state.store);
    assert_eq!(
        notices.len(),
        3,
        "each cause reaches the inbox: {notices:?}"
    );
}

// The cure clears the escalation only when the disk is
// proven healthy. This rig's filesystem cannot answer `disk_space` at all,
// so the check fails: an unknown disk must keep the row, or the next good
// read re-tells a shortage that never went away ("once while it lasts").
#[test]
fn break_disk_check_failure_keeps_the_shortage_escalation() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
    });
    seed_bare_agent(&state.store, "worker_w", "worker");
    seed(
        &state.store,
        "runner-escalation",
        "p:disk-short:p",
        fields(&[
            ("project_id", JsonValue::String("p".into())),
            ("reason", JsonValue::String("low_disk".into())),
        ]),
    );
    run_round_at_now(&state);
    assert!(
        state
            .store
            .get("runner-escalation", "p:disk-short:p")
            .unwrap()
            .is_some(),
        "a disk check that fails must not clear the escalation as if cured"
    );
}
