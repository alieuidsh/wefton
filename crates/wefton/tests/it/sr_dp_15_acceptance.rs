//! ACCEPTANCE:

#![cfg(any(target_os = "linux", all(windows, target_arch = "x86_64")))]

#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
use std::path::Path;
#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
use std::process::{Command, Output};
#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
use std::sync::Barrier;
use std::time::{Duration, SystemTime};
#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_contracts::proto_vocab::MessageType;
use wefton_contracts::stall_zero::{DispatchPhase, DispatchSelector};
use wefton_execution_ports::runner_host::RunnerHostPort;
use wefton_feature_ports::commands::GlobalContext;
#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
use wefton_feature_ports::messages::MessageService;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::stall_zero::{DISPATCHES, DispatchLedger};
use wefton_state_ports::store::{InsertRecord, StorePort};

const PROJECT: &str = "project_15000000000000000000000000000001";
const SENDER: &str = "agent_15000000000000000000000000000001";
const TARGET: &str = "agent_15000000000000000000000000000002";
const ACTOR: &str = "human:operator";

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn number(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

fn millis(time: SystemTime) -> u64 {
    time.duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        .try_into()
        .unwrap()
}

fn put(store: &dyn StorePort, table: &str, id: &str, fields: &[(&str, JsonValue)]) {
    store
        .insert(
            table,
            &InsertRecord {
                id: id.into(),
                fields: fields
                    .iter()
                    .map(|(key, value)| ((*key).into(), value.clone()))
                    .collect(),
            },
        )
        .unwrap();
}

#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
fn cli(data: &Path, args: &[&str]) -> Output {
    let mut command = crate::harness::ext::wefton_command();
    command
        .env_clear()
        .env(crate::harness::ext::RUNNER_AUTO_START_ENV, "0");
    #[cfg(windows)]
    if let Some(root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", root);
    }
    command
        .args(args)
        .args(["--project", PROJECT, "--actor", ACTOR, "--data-dir"])
        .arg(data);
    crate::harness::ext::run_command_timeout(&mut command, Duration::from_secs(40)).unwrap()
}

#[cfg(target_os = "linux")]
#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
fn runner(context: &GlobalContext) {
    let output = cli(&context.data_dir, &["runner", "run", "--once"]);
    assert!(output.status.success(), "{output:?}");
}

#[cfg(windows)]
#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
fn runner(context: &GlobalContext) {
    use std::sync::Arc;
    use wefton_agents::runner_svc::{
        RunnerRequest, run_runner_once, runner_service, wake::WakeConfig,
    };

    let services = compose(context);
    let state = services.state_inputs().unwrap().state.clone();
    let execution = services.execution_inputs().unwrap();
    let runner = runner_service(
        wefton::close_sequence::project_state(state, PROJECT.into()),
        execution.backend.clone(),
        services.handles(),
        execution.clock.clone(),
        execution.probe.clone(),
        execution.runner_host.clone(),
        execution.process.clone(),
    )
    .with_dispatch_liveness()
    .with_maintenance(Arc::new(|_| panic!("the maintenance timestamp is current")))
    .with_wake(WakeConfig {
        exe: env!("CARGO_BIN_EXE_wefton").into(),
        cwd: context.data_dir.clone(),
        data_dir: context.data_dir.clone(),
        environment: {
            let mut environment = execution.child_environment.clone();
            environment.insert(
                crate::harness::ext::RUNNER_AUTO_START_ENV.into(),
                "0".into(),
            );
            environment
        },
        actor: ACTOR.into(),
        max_concurrent: 1,
        per_runtime: Default::default(),
        max_starts_per_round: 20,
        memory_floor_mb: Some(0),
        turn_timeout_ms: 30_000,
    });
    run_runner_once(
        &runner,
        &RunnerRequest {
            project_id: PROJECT.into(),
            actor: ACTOR.into(),
            once: true,
            interval: None,
            grace: None,
            paused: false,
            restart: None,
        },
    )
    .unwrap();
}

fn compose(context: &GlobalContext) -> wefton_cli::compose::ServiceSet {
    wefton_cli::compose::compose(&wefton::n01_service_factories(), context, None)
        .unwrap_or_else(|failure| panic!("compose: {:?}", failure.cause))
}

#[test]
#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
fn sr_dp_15_concurrent_dispatch_claims_one_launch() {
    verify_queue(false);
}

#[test]
#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
fn sr_dp_15_restart_preserves_queued_dispatch_and_rejects_stale_claims() {
    verify_queue(true);
}

#[cfg(all(feature = "stall-zero-a", feature = "stall-zero-b"))]
fn verify_queue(restart: bool) {
    let (_dir, context, service) = fixture();
    let data = &context.data_dir;
    let state = &service.state_inputs().unwrap().state;
    let store = state.project_store(PROJECT).unwrap();
    let occupancy_id = format!("{PROJECT}:{SENDER}");
    let input = EnvelopeInput {
        project_id: PROJECT.into(),
        from: SENDER.into(),
        to: TARGET.into(),
        message_type: MessageType::Question,
        body: [
            ("kind".into(), text("review_request")),
            ("text".into(), text("Review the dispatch admission")),
        ]
        .into(),
        idempotency_key: "dp15-review".into(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: Some(true),
        message_id: None,
        context_policy: None,
    };
    let messages = service.handles();
    let sent = messages.send_review_assignment(&input, ACTOR).unwrap();
    assert_eq!(
        messages
            .send_review_assignment(&input, ACTOR)
            .unwrap()
            .message_id,
        sent.message_id
    );
    let ledger = DispatchLedger::new(store, PROJECT);
    let dispatch = ledger
        .lookup(
            ACTOR,
            &DispatchSelector::RequestId("message:dp15-review".into()),
        )
        .unwrap()
        .unwrap();
    let id = &dispatch.dispatch_id;
    let queued = store.get(DISPATCHES, id).unwrap().unwrap();
    assert_eq!(dispatch.phase, DispatchPhase::Queued);
    assert_eq!(
        store.list(DISPATCHES, &|_| true).unwrap(),
        std::slice::from_ref(&queued)
    );
    let db =
        rusqlite::Connection::open(data.join("projects").join(PROJECT).join("wefton.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE dp15_admission (version INTEGER, owned INTEGER);
         CREATE TABLE dp15_launch (body TEXT);
         CREATE TRIGGER dp15_capture_admission AFTER UPDATE ON records
           WHEN NEW.collection='stall-dispatches'
             AND json_extract(json_extract(OLD.body, '$.payload'), '$.dispatch.phase') !=
                 json_extract(json_extract(NEW.body, '$.payload'), '$.dispatch.phase')
             AND lower(json_extract(json_extract(NEW.body, '$.payload'), '$.dispatch.phase'))='claimed'
           BEGIN
             INSERT INTO dp15_admission VALUES(NEW.version,
               (SELECT count(*) FROM records WHERE collection='runner-wake-uncertain'));
           END;
         CREATE TRIGGER dp15_capture_launch AFTER INSERT ON records
           WHEN NEW.collection='runner-running'
           BEGIN INSERT INTO dp15_launch VALUES(NEW.body); END;"
    ).unwrap();
    runner(&context);
    assert_eq!(
        store.list(DISPATCHES, &|_| true).unwrap(),
        std::slice::from_ref(&queued)
    );
    assert!(
        store
            .list("runner-wake-uncertain", &|_| true)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM dp15_launch", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    let waiting = store
        .get("runner-waiting", &format!("{PROJECT}:{TARGET}"))
        .unwrap()
        .unwrap();
    assert_eq!(waiting.fields["reason"], text("limit_global"));
    drop(messages);
    let reopened;
    let store = if restart {
        drop(service);
        reopened = compose(&context);
        let state = &reopened.state_inputs().unwrap().state;
        state.project_store(PROJECT).unwrap()
    } else {
        store
    };
    let stale = cli(
        data,
        &[
            "session",
            "run",
            "--agent",
            TARGET,
            "--once",
            "--write",
            "--dispatch",
            id,
        ],
    );
    assert!(!stale.status.success(), "{stale:?}");
    assert_eq!(store.get(DISPATCHES, id).unwrap(), Some(queued.clone()));
    let occupied = store.get("runner-running", &occupancy_id).unwrap().unwrap();
    assert!(
        store
            .delete("runner-running", &occupancy_id, Some(occupied.version))
            .unwrap()
            .value
    );

    let start = Barrier::new(2);
    std::thread::scope(|scope| {
        let round = || {
            start.wait();
            runner(&context);
        };
        let first = scope.spawn(round);
        let second = scope.spawn(round);
        first.join().unwrap();
        second.join().unwrap();
    });
    let ledger = DispatchLedger::new(store, PROJECT);
    let terminal = ledger
        .end(id)
        .unwrap()
        .expect("launch must settle the dispatch");
    assert_eq!(terminal.dispatch_id, *id);
    assert!(
        !cli(
            data,
            &[
                "session",
                "run",
                "--agent",
                TARGET,
                "--once",
                "--write",
                "--dispatch",
                id
            ]
        )
        .status
        .success(),
        "an already consumed claim must be refused",
    );
    runner(&context);
    let launches: Vec<String> = db
        .prepare("SELECT body FROM dp15_launch")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        launches.len(),
        1,
        "the native runner must publish exactly one child"
    );
    let launch: serde_json::Value = serde_json::from_str(&launches[0]).unwrap();
    assert!(launch["pid"].as_u64().unwrap() > 0);
    assert_eq!(launch["run_id"].as_str(), dispatch.run_id.as_deref());
    let admissions: Vec<(i64, i64)> = db
        .prepare("SELECT version, owned FROM dp15_admission")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(
        admissions,
        [(i64::try_from(queued.version).unwrap() + 1, 1)],
        "admission must claim the queue row once and install ownership in the same write"
    );
    assert_eq!(ledger.end(id).unwrap(), Some(terminal));
    assert_eq!(store.list(DISPATCHES, &|_| true).unwrap().len(), 1);
}

fn fixture() -> (
    tempfile::TempDir,
    GlobalContext,
    wefton_cli::compose::ServiceSet,
) {
    let dir = tempfile::tempdir().unwrap();
    let context = GlobalContext {
        data_dir: dir.path().canonicalize().unwrap(),
        data_source: "test".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: std::env::consts::OS.into(),
    };
    #[cfg(windows)]
    let data = &context.data_dir;
    let service = compose(&context);
    #[cfg(target_os = "linux")]
    wefton::n01_commands::imp::ensure_bootstrap_directories(&service, None).unwrap();
    #[cfg(windows)]
    std::fs::create_dir_all(data.join("locks")).unwrap();
    let state = &service.state_inputs().unwrap().state;
    put(
        state.store(),
        "projects",
        PROJECT,
        &[
            ("name", text("Dispatch admission")),
            ("createdAt", text("2026-01-01T00:00:00.000Z")),
            ("openedBy", text(ACTOR)),
            (
                "policy",
                JsonValue::Object(
                    [(
                        "limits".into(),
                        JsonValue::Object(
                            [(
                                "runner".into(),
                                JsonValue::Object([("maxConcurrent".into(), number(1))].into()),
                            )]
                            .into(),
                        ),
                    )]
                    .into(),
                ),
            ),
        ],
    );
    let store = state.project_store(PROJECT).unwrap();
    for agent in [SENDER, TARGET] {
        put(
            store,
            "agents",
            agent,
            &[
                ("projectId", text(PROJECT)),
                ("name", text(agent)),
                ("role", text("worker")),
                ("status", text("IDLE")),
                ("runtimePluginId", text("openai.codex")),
                ("createdAt", text("2026-01-01T00:00:00.000Z")),
                (
                    "modelSelection",
                    JsonValue::Object(
                        [
                            ("model".into(), text("explicit")),
                            ("effort".into(), text("explicit")),
                        ]
                        .into(),
                    ),
                ),
            ],
        );
    }
    put(
        store,
        "runner-maintenance",
        PROJECT,
        &[("last_ok", number(millis(SystemTime::now())))],
    );
    let occupancy_id = format!("{PROJECT}:{SENDER}");
    let pid = std::process::id();
    let host = wefton_process::native_runner_host(None).unwrap();
    let started = host
        .process_start_identity(pid, Duration::from_secs(2))
        .unwrap()
        .unwrap();
    put(
        store,
        "runner-running",
        &occupancy_id,
        &[
            ("project_id", text(PROJECT)),
            ("agent_id", text(SENDER)),
            ("pid", number(pid.into())),
            ("process_started_at", number(millis(started))),
        ],
    );
    (dir, context, service)
}

#[test]
fn sr_dp_15_enqueue_replay_keeps_one_durable_row_without_a_process() {
    use wefton_contracts::stall_zero::{DispatchOrigin, DispatchV1};
    use wefton_messages::msg_send::{SendRequest, enqueue_dispatch, message_sender};

    let (_dir, context, service) = fixture();
    let state = service.state_inputs().unwrap().state.clone();
    let clock = service.execution_inputs().unwrap().clock.clone();
    let handles = service.handles();
    let sender = message_sender(
        state.clone(),
        handles.clone(),
        wefton_messages::task_lifecycle::task_lifecycle(
            state.clone(),
            handles.clone(),
            handles,
            clock.clone(),
        ),
        clock,
    );
    let request = SendRequest {
        project_id: PROJECT.into(),
        from: SENDER.into(),
        to: TARGET.into(),
        message_type: MessageType::Question,
        body: [
            ("kind".into(), text("rework_request")),
            ("text".into(), text("Apply the correction")),
        ]
        .into(),
        task_id: None,
        response_required: true,
        idempotency_key: "dp15-durable".into(),
        priority: None,
        context_policy: None,
        actor: format!("agent:{SENDER}"),
    };
    let now = millis(SystemTime::now());
    let dispatch = DispatchV1 {
        project: PROJECT.into(),
        dispatch_id: "dispatch_15000000000000000000000000000001".into(),
        request_id: "dp15-durable".into(),
        intent_digest: "dp15-durable".into(),
        requester: request.actor.clone(),
        target: TARGET.into(),
        task_id: None,
        message_id: None,
        run_id: Some("run_15000000000000000000000000000001".into()),
        model: None,
        effort: None,
        parent_id: None,
        origin: DispatchOrigin::Rework,
        grant_requirement: None,
        created_at: now,
        admit_by: now + wefton_contracts::stall_zero::ADMISSION_MAX_MS,
        generation: 1,
        phase: DispatchPhase::Queued,
    };
    let sent = enqueue_dispatch(&sender, &request, &dispatch).unwrap();
    assert_eq!(
        enqueue_dispatch(&sender, &request, &dispatch)
            .unwrap()
            .record
            .id,
        sent.record.id
    );
    drop(sender);
    drop(service);
    drop(state);
    let reopened = compose(&context);
    let store = reopened
        .state_inputs()
        .unwrap()
        .state
        .project_store(PROJECT)
        .unwrap();
    let row = DispatchLedger::new(store, PROJECT)
        .lookup(
            &request.actor,
            &DispatchSelector::RequestId(dispatch.request_id.clone()),
        )
        .unwrap()
        .unwrap();
    assert_eq!(row.phase, DispatchPhase::Queued);
    assert_eq!(store.list(DISPATCHES, &|_| true).unwrap().len(), 1);
    let message = store.get("messages", &sent.record.id).unwrap().unwrap();
    assert_eq!(
        message.fields.get("dispatch_id"),
        Some(&text(&dispatch.dispatch_id))
    );
    assert_eq!(row.message_id.as_deref(), Some(sent.record.id.as_str()));
    assert!(
        store
            .get("runner-running", &format!("{PROJECT}:{TARGET}"))
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .list("runner-wake-uncertain", &|_| true)
            .unwrap()
            .is_empty()
    );
}
