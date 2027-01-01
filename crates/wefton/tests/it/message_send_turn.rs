//! The whole way: a person runs `wefton message send` while the product's own host runs the
//! agent's turn on a scripted runtime, and the running turn receives the sentence.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wefton_contracts::steer::{SteerOutcome, SteerRequest, SteerStatus};
use wefton_contracts::turn_contract as tc;
use wefton_execution_ports::transport::{RuntimeOpenRequest, TransportPort};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

use crate::harness::Prod;
use crate::harness::sessions::host_request;
use wefton_feature_ports::messages::MessageService;
#[cfg(feature = "test-runtime")]
use wefton_feature_ports::sessions::SessionService;
#[cfg(feature = "test-runtime")]
use wefton_state_ports::store::Bounded;
use wefton_state_ports::store::InsertRecord;

#[derive(Default, Clone, Copy, PartialEq)]
enum Mode {
    #[default]
    Takes,
    /// The turn is stopping: the runtime takes nothing more.
    Stopping,
    /// The runtime does not answer in time.
    Silent,
    /// The runtime holds the offer open past the sender's wait, answering
    /// only after the sender's deadline has passed.
    SilentTimeout,
    /// The turn takes sentences but then fails.
    FailTurn,
}

#[derive(Default)]
struct Script {
    mode: Mode,
    /// The turn ends once this many sentences were offered.
    ends_after: usize,
    /// When nonzero, the turn stays up until this many sender commands returned.
    wait_senders: usize,
    /// How many sender commands have returned for the current turn.
    senders_done: usize,
    /// Only the late-answer case arms this before the turn.
    sender_returned: Option<std::sync::mpsc::Receiver<()>>,
    /// What the turn answers; empty: "done".
    answer: String,
    early_failure: Option<tc::FailureClass>,
    running: bool,
    offered: Vec<String>,
    prompts: Vec<String>,
    /// Every message id handed to the vendor, in order.
    sent_to: Vec<String>,
}

/// Marks one sender command finished even if the thread unwinds.
struct SenderDone(Shared);

impl Drop for SenderDone {
    fn drop(&mut self) {
        self.0.lock().unwrap().senders_done += 1;
    }
}

fn wait_running(script: &Shared) {
    let started = Instant::now();
    loop {
        let (running, prompts) = {
            let state = script.lock().unwrap();
            (state.running, state.prompts.len())
        };
        if running {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "waited 60s for the scripted turn to start running; saw running=false prompts={prompts}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn reset_turn_waits(script: &mut Script) {
    script.ends_after = 0;
    script.wait_senders = 0;
    script.senders_done = 0;
}

type Shared = Arc<Mutex<Script>>;

fn scripts() -> &'static Mutex<HashMap<PathBuf, Shared>> {
    static SCRIPTS: std::sync::OnceLock<Mutex<HashMap<PathBuf, Shared>>> =
        std::sync::OnceLock::new();
    SCRIPTS.get_or_init(Default::default)
}

struct Runtime(PathBuf);

impl Runtime {
    fn script(&self) -> Shared {
        scripts()
            .lock()
            .unwrap()
            .entry(self.0.clone())
            .or_default()
            .clone()
    }
}

fn gone() -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: "no answer".into(),
        details: Default::default(),
    }
}

impl TransportPort for Runtime {
    fn runtime_id(&self) -> Option<&str> {
        Some(wefton_transports::session_rpc::reviewed_codex_identity().runtime_id)
    }
    fn open_runtime(&self, request: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        if std::env::var_os("WEFTON_TEST_ROUTE_OPEN").is_some() {
            let marker = self.0.join("route-recovery-point");
            std::fs::write(&marker, b"opening").unwrap();
            let started = Instant::now();
            while marker.exists() && started.elapsed() < Duration::from_secs(60) {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        Ok(format!("scripted-{}", request.scope.session_id))
    }
    fn send_turn(
        &self,
        request: &tc::TurnRequest,
        on_event: &mut dyn FnMut(tc::TurnEvent),
    ) -> Result<tc::TurnResult, WeftonError> {
        let shared = self.script();
        {
            let mut script = shared.lock().unwrap();
            script.prompts.push(request.text.clone());
            script.sent_to.push(request.message_id.clone());
            script.running = true;
        }
        // The crash tests kill the child mid-turn: its in-memory script
        // dies with it, so vendor calls are also appended to one file
        // both processes share.
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.0.join("route-vendor-calls"))
        {
            use std::io::Write;
            let _ = writeln!(file, "{}", request.message_id);
        }
        // Crash-test pause: the vendor confirmed the prompt and the
        // first output was observed, but no reply is stored yet.
        if std::env::var_os("WEFTON_TEST_ROUTE_OUTPUT").is_some() {
            on_event(tc::TurnEvent {
                turn_id: request.turn_id.clone(),
                runtime_session_id: request.runtime_session_id.clone(),
                request_message_ids: vec![request.message_id.clone()],
                observed_at: std::time::UNIX_EPOCH,
                event: tc::TurnEventKind::Text {
                    text: "first words".into(),
                },
            });
            let marker = self.0.join("route-recovery-point");
            std::fs::write(&marker, b"output").unwrap();
            let started = Instant::now();
            while marker.exists() && started.elapsed() < Duration::from_secs(60) {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        if std::env::var_os("WEFTON_TEST_ROUTE_TURN").is_some() {
            std::fs::write(self.0.join("route-recovery-point"), b"turn").unwrap();
        }
        let started = Instant::now();
        let wait_ok = loop {
            let (offered, ends_after, senders_done, wait_senders, mode) = {
                let script = shared.lock().unwrap();
                (
                    script.offered.len(),
                    script.ends_after,
                    script.senders_done,
                    script.wait_senders,
                    script.mode,
                )
            };
            if offered >= ends_after && (wait_senders == 0 || senders_done >= wait_senders) {
                break Ok(());
            }
            if started.elapsed() >= Duration::from_secs(60) {
                break Err(format!(
                    "waited 60s for offered>={ends_after} and senders_done>={wait_senders}; saw offered={offered} senders_done={senders_done} mode={}",
                    match mode {
                        Mode::Takes => "Takes",
                        Mode::Stopping => "Stopping",
                        Mode::Silent => "Silent",
                        Mode::SilentTimeout => "SilentTimeout",
                        Mode::FailTurn => "FailTurn",
                    }
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut script = shared.lock().unwrap();
        let fail = script.mode == Mode::FailTurn;
        let early = script.early_failure.take();
        let answer = script.answer.clone();
        script.running = false;
        drop(script);
        if let Err(message) = wait_ok {
            panic!("{message}");
        }
        if fail || early.is_some() {
            return Ok(tc::TurnResult {
                failure_class: early,
                failure_detail: None,
                failure_retry_after_ms: None,
                quota_windows: Vec::new(),
                refusals: Vec::new(),
                ok: false,
                status: tc::TurnStatus::Failed,
                reply: early.map(|_| answer.clone()),
                reason: Some("scripted failure".into()),
                turn_id: request.turn_id.clone(),
                runtime_session_id: request.runtime_session_id.clone(),
                request_message_ids: vec![request.message_id.clone()],
                addressed_message_ids: vec![request.message_id.clone()],
                duration_ms: 0,
                exit_code: Some(1),
                os_error_code: None,
                cleanup: tc::CleanupStatus::VerifiedStopped,
                usage: None,
            });
        }
        let answer = if answer.is_empty() {
            "done".to_string()
        } else {
            answer
        };
        on_event(tc::TurnEvent {
            turn_id: request.turn_id.clone(),
            runtime_session_id: request.runtime_session_id.clone(),
            request_message_ids: vec![request.message_id.clone()],
            observed_at: std::time::UNIX_EPOCH,
            event: tc::TurnEventKind::Completed {
                reply: answer.clone(),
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
            reply: Some(answer),
            reason: None,
            turn_id: request.turn_id.clone(),
            runtime_session_id: request.runtime_session_id.clone(),
            request_message_ids: vec![request.message_id.clone()],
            addressed_message_ids: vec![request.message_id.clone()],
            duration_ms: 0,
            exit_code: Some(0),
            os_error_code: None,
            cleanup: tc::CleanupStatus::VerifiedStopped,
            usage: None,
        })
    }
    fn send_turn_with_acceptance(
        &self,
        request: &tc::TurnRequest,
        on_accept: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
        on_event: &mut dyn FnMut(tc::TurnEvent),
    ) -> Result<tc::TurnResult, WeftonError> {
        // Crash-test pause: the journal reached "sending" (production
        // called the guard before this transport) and the vendor has
        // not been given anything yet.
        if std::env::var_os("WEFTON_TEST_ROUTE_SENDING").is_some() {
            let marker = self.0.join("route-recovery-point");
            std::fs::write(&marker, b"sending").unwrap();
            let started = Instant::now();
            while marker.exists() && started.elapsed() < Duration::from_secs(60) {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        on_accept(&request.turn_id)?;
        self.send_turn(request, on_event)
    }
    fn steer(&self, request: &SteerRequest) -> Result<SteerOutcome, WeftonError> {
        let shared = self.script();
        // Record the offer, then answer without holding the lock: the
        // timeout mode waits for the actual sender to return.
        let mode = {
            let mut script = shared.lock().unwrap();
            script.offered.push(request.text.clone());
            script.mode
        };
        let status = match mode {
            Mode::Takes | Mode::FailTurn => SteerStatus::Accepted,
            Mode::Stopping => SteerStatus::NotActive,
            Mode::Silent => return Err(gone()),
            Mode::SilentTimeout => {
                let returned = shared.lock().unwrap().sender_returned.take().unwrap();
                returned
                    .recv_timeout(Duration::from_secs(30))
                    .expect("sender did not time out");
                SteerStatus::NotActive
            }
        };
        Ok(SteerOutcome {
            status,
            turn_id: request.expected_turn_id.clone(),
        })
    }
    fn interrupt(&self, _: &tc::CancellationRequest) -> Result<tc::TurnResult, WeftonError> {
        Err(gone())
    }
    fn resume_runtime(
        &self,
        runtime_session_id: &str,
        _: &RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        Ok(runtime_session_id.into())
    }
    fn drain(&self, request: &tc::CloseRequest) -> tc::CloseResult {
        tc::CloseResult {
            runtime_session_id: request.runtime_session_id.clone(),
            cleanup: tc::CleanupStatus::VerifiedStopped,
            reason: None,
        }
    }
}

const P: &str = "project_1123456789abcdef0123456789abcdef";
const L: &str = "agent_2123456789abcdef0123456789abcdef";
const W: &str = "agent_3123456789abcdef0123456789abcdef";
const TASK: &str = "task_steer";
const ME: &str = "human:me";

fn transports(
    context: &wefton_feature_ports::commands::GlobalContext,
) -> Vec<Arc<dyn TransportPort>> {
    vec![Arc::new(Runtime(context.data_dir.clone()))]
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

fn seed_agent(rig: &Prod, agent: &str, role: &str) {
    let worktree = rig.data_dir().join("work");
    let fields = [
        ("projectId".into(), text(P)),
        ("role".into(), text(role)),
        ("name".into(), text(role)),
        ("status".into(), text("IDLE")),
        ("runtimePluginId".into(), text("openai.codex")),
        ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
        (
            "modelSelection".into(),
            JsonValue::Object(
                [
                    ("model".into(), text("explicit")),
                    ("effort".into(), text("explicit")),
                ]
                .into(),
            ),
        ),
        ("worktree".into(), text(worktree.to_str().unwrap())),
    ]
    .into_iter()
    .collect();
    rig.state_inputs()
        .state
        .project_store(P)
        .unwrap()
        .insert(
            "agents",
            &InsertRecord {
                id: agent.into(),
                fields,
            },
        )
        .unwrap();
}

/// A project with a leader and a worker, and the worker's script.
fn rig() -> (Prod, Shared) {
    let rig = Prod::build(Some(transports));
    rig.seed_project(P);
    let state = rig.state_inputs().state.clone();
    state
        .store()
        .update("projects", P, None, &mut |row| {
            row.fields.insert("openedBy".into(), text(ME));
            Ok(Some(row.clone()))
        })
        .unwrap();
    std::fs::create_dir_all(rig.data_dir().join("work/.git")).unwrap();
    state
        .project_store(P)
        .unwrap()
        .insert(
            "tasks",
            &InsertRecord {
                id: TASK.into(),
                fields: [
                    ("projectId".into(), text(P)),
                    ("state".into(), text("READY")),
                    ("assignee".into(), text(L)),
                ]
                .into_iter()
                .collect(),
            },
        )
        .unwrap();
    rig.seed_runtime("openai.codex");
    state
        .store()
        .insert(
            "model-policy",
            &InsertRecord {
                id: "policy".into(),
                fields: [(
                    "catalog".into(),
                    JsonValue::Array(vec![JsonValue::Object(
                        [
                            ("model".into(), text("gpt-5.6-terra")),
                            ("cli".into(), text("openai.codex")),
                            ("cliId".into(), text("gpt-5.6-terra")),
                            (
                                "efforts".into(),
                                JsonValue::Array(vec![text("low"), text("high")]),
                            ),
                        ]
                        .into(),
                    )]),
                )]
                .into(),
            },
        )
        .unwrap();
    seed_agent(&rig, L, "leader");
    seed_agent(&rig, W, "worker");
    // Acquire through the installed handler in this process. Only setup
    // is shared with the parent. The interrupted host and the runner
    // probes below must have their own processes and locks.
    let args = [
        "leader",
        "acquire",
        "--project",
        P,
        "--agent",
        L,
        "--actor",
        ME,
        "--data-dir",
        rig.data_dir().to_str().unwrap(),
    ]
    .map(str::to_owned);
    let context = wefton::context_command::resolve_installed_context(&args).unwrap();
    let (_, acquire) = wefton::n01_commands::handlers()
        .into_iter()
        .find(|(group, _)| *group == "leader")
        .unwrap();
    let exit = acquire(&args, &context, &mut Vec::new()).unwrap();
    assert_eq!(exit, wefton_cli::cli_output::ExitCode::Success);
    let script = Runtime(rig.data_dir().to_path_buf()).script();
    (rig, script)
}

fn task_message(rig: &Prod) {
    rig.send(&wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: P.into(),
        from: L.into(),
        to: W.into(),
        message_type: wefton_contracts::proto_vocab::MessageType::Info,
        body: [("text".into(), text("build the parser"))].into(),
        idempotency_key: "first".into(),
        task_id: Some(TASK.into()),
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    })
    .unwrap();
}

fn send_with_wait(dir: &std::path::Path, words: &str, wait_secs: &str) -> serde_json::Value {
    let out = crate::harness::ext::run_wefton(
        dir,
        &[
            "message",
            "send",
            W,
            words,
            "--project",
            P,
            "--actor",
            ME,
            "--wait",
            wait_secs,
            "--json",
        ],
    );
    assert!(out.status.success(), "{}", out.stderr_str());
    serde_json::from_str(out.stdout_str().trim()).unwrap()
}

fn send(dir: &std::path::Path, words: &str) -> serde_json::Value {
    send_with_wait(dir, words, "6")
}

/// Runs the worker's turn and, while it runs, the senders.
fn during_turn(rig: &Prod, script: &Shared, words: &[&str]) -> Vec<serde_json::Value> {
    {
        let mut state = script.lock().unwrap();
        state.wait_senders = words.len();
        state.senders_done = 0;
    }
    let dir = rig.data_dir().to_path_buf();
    std::thread::scope(|scope| {
        let senders: Vec<_> = words
            .iter()
            .map(|words| {
                let dir = &dir;
                let script = script.clone();
                scope.spawn(move || {
                    wait_running(&script);
                    let _done = SenderDone(script);
                    send_with_wait(dir, words, "60")
                })
            })
            .collect();
        rig.run_host(&host_request(W, P, ME)).unwrap();
        senders.into_iter().map(|s| s.join().unwrap()).collect()
    })
}

fn state(rig: &Prod, id: &str) -> String {
    let store = rig.state_inputs().state.project_store(P).unwrap();
    match store
        .get("messages", id)
        .unwrap()
        .unwrap()
        .fields
        .get("delivery_state")
    {
        Some(JsonValue::String(state)) => state.clone(),
        other => panic!("{other:?}"),
    }
}

fn id(answer: &serde_json::Value) -> &str {
    answer["messageId"].as_str().unwrap()
}

fn set_steering(rig: &Prod, enabled: &str) {
    let out = rig.run_cli(&[
        "settings",
        "set",
        "steer.enabled",
        enabled,
        "--project",
        P,
        "--actor",
        ME,
    ]);
    assert!(out.status.success(), "{}", out.stderr_str());
}

#[test]
fn setlive_steering_off_defers_a_persons_send_and_existing_queue_until_next_turn() {
    let (rig, script) = rig();
    let store = rig.state_inputs().state.project_store(P).unwrap();
    store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("assignee".into(), text(W));
            Ok(None)
        })
        .unwrap();
    send(rig.data_dir(), "start the first turn");
    let send_for_task = |words| {
        let out = rig.run_cli(&[
            "message",
            "send",
            W,
            words,
            "--project",
            P,
            "--actor",
            ME,
            "--task",
            TASK,
            "--json",
        ]);
        assert!(out.status.success(), "{}", out.stderr_str());
        serde_json::from_str::<serde_json::Value>(out.stdout_str().trim()).unwrap()
    };
    let earlier = send_for_task("queued before steering was disabled");
    set_steering(&rig, "false");
    script.lock().unwrap().wait_senders = 1;
    let answer = std::thread::scope(|scope| {
        let sender = scope.spawn(|| {
            wait_running(&script);
            let _done = SenderDone(script.clone());
            let answer = send_for_task("queued by a person during the turn");
            // Keep the scripted transport running across multiple steering polls.
            std::thread::sleep(Duration::from_millis(750));
            answer
        });
        rig.run_host(&host_request(W, P, ME)).unwrap();
        sender.join().unwrap()
    });
    assert_eq!(answer["outcome"], "queued", "{answer}");
    assert_eq!(
        answer["text"],
        "Queued to be read at the next turn. The task will not be merged before it is read."
    );
    assert_eq!(state(&rig, id(&earlier)), "QUEUED");
    assert_eq!(state(&rig, id(&answer)), "QUEUED");
    assert!(script.lock().unwrap().offered.is_empty());
    reset_turn_waits(&mut script.lock().unwrap());
    rig.run_host(&host_request(W, P, ME)).unwrap();
    for (message, words) in [
        (&earlier, "queued before steering was disabled"),
        (&answer, "queued by a person during the turn"),
    ] {
        assert_eq!(state(&rig, id(message)), "ACKNOWLEDGED");
        assert!(script.lock().unwrap().prompts[1].contains(words));
    }
}

#[test]
fn two_people_send_at_once_and_the_running_turn_receives_both_once() {
    let (rig, script) = rig();
    set_steering(&rig, "true");
    task_message(&rig);
    script.lock().unwrap().ends_after = 2;
    let answers = during_turn(&rig, &script, &["use the other parser", "add a test"]);
    for answer in &answers {
        assert_eq!(answer["outcome"], "steered", "{answer}");
        assert_eq!(answer["text"], "Delivered into the running turn.");
        assert_eq!(answer["textZhTw"], "已送進進行中的回合。");
        assert_eq!(state(&rig, id(answer)), "ACKNOWLEDGED");
    }
    let mut heard = script.lock().unwrap().offered.clone();
    heard.sort();
    assert_eq!(heard, ["add a test", "use the other parser"]);
}

#[test]
fn a_sentence_sent_while_the_turn_stops_waits_and_the_next_turn_reads_it() {
    let (rig, script) = rig();
    task_message(&rig);
    {
        let mut script = script.lock().unwrap();
        script.mode = Mode::Stopping;
        script.ends_after = 1;
    }
    let answers = during_turn(&rig, &script, &["one more thing"]);
    assert_eq!(answers[0]["outcome"], "queued", "{}", answers[0]);
    assert_eq!(answers[0]["text"], "Will be delivered when this turn ends.");
    assert_eq!(state(&rig, id(&answers[0])), "QUEUED");
    reset_turn_waits(&mut script.lock().unwrap());
    rig.run_host(&host_request(W, P, ME)).unwrap();
    assert_eq!(state(&rig, id(&answers[0])), "ACKNOWLEDGED");
    let prompts = script.lock().unwrap().prompts.clone();
    assert!(prompts[1].contains("one more thing"), "{}", prompts[1]);
}

#[test]
fn an_unanswered_offer_is_reported_as_queued_never_as_delivered() {
    let (rig, script) = rig();
    task_message(&rig);
    {
        let mut script = script.lock().unwrap();
        script.mode = Mode::Silent;
        script.ends_after = 1;
    }
    let answers = during_turn(&rig, &script, &["are you there"]);
    assert_eq!(answers[0]["outcome"], "queued", "{}", answers[0]);
    assert_eq!(state(&rig, id(&answers[0])), "QUEUED");
}

fn body_text(rig: &Prod, id: &str) -> String {
    let store = rig.state_inputs().state.project_store(P).unwrap();
    let row = store.get("messages", id).unwrap().unwrap();
    match row.fields.get("body") {
        Some(JsonValue::Object(body)) => match body.get("text") {
            Some(JsonValue::String(text)) => text.clone(),
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_turn_that_fails_after_taking_the_sentence_returns_it_marked_for_the_next_turn() {
    let (rig, script) = rig();
    task_message(&rig);
    {
        let mut script = script.lock().unwrap();
        script.mode = Mode::FailTurn;
        script.ends_after = 1;
        script.wait_senders = 1;
        script.senders_done = 0;
    }
    let dir = rig.data_dir().to_path_buf();
    let answer = std::thread::scope(|scope| {
        let sender = scope.spawn(|| {
            wait_running(&script);
            let _done = SenderDone(script.clone());
            send_with_wait(&dir, "do not skip tests", "60")
        });
        let outcome = rig.run_host(&host_request(W, P, ME));
        assert!(outcome.is_err(), "a failed turn reports an error");
        sender.join().unwrap()
    });
    // The sender saw the live injection before the turn failed.
    assert_eq!(answer["outcome"], "steered", "{answer}");
    let id = id(&answer).to_owned();
    assert_eq!(state(&rig, &id), "QUEUED");
    let body = body_text(&rig, &id);
    assert!(
        body.starts_with(wefton_sessions::session_command::steer::RESENT_AFTER_FAILURE),
        "{body}"
    );
    assert!(body.contains("do not skip tests"), "{body}");
    assert_eq!(script.lock().unwrap().offered, ["do not skip tests"]);
    // The next turn reads it once, marked, then it is acknowledged.
    {
        let mut script = script.lock().unwrap();
        script.mode = Mode::Takes;
        reset_turn_waits(&mut script);
    }
    rig.run_host(&host_request(W, P, ME)).unwrap();
    assert_eq!(state(&rig, &id), "ACKNOWLEDGED");
    let script = script.lock().unwrap();
    assert_eq!(script.prompts.len(), 2);
    assert_eq!(
        script.prompts[1].matches("do not skip tests").count(),
        1,
        "{}",
        script.prompts[1]
    );
    assert!(
        script.prompts[1].contains("already sent into a turn that failed"),
        "{}",
        script.prompts[1]
    );
}

#[test]
fn a_sentence_left_injected_by_a_dead_host_comes_back_marked_and_arrives_once() {
    let (rig, script) = rig();
    let answer = send(rig.data_dir(), "keep the new name");
    assert_eq!(answer["outcome"], "queued", "{answer}");
    // What a host leaves behind when it dies after the tool took the sentence.
    for to in [
        wefton_contracts::proto_vocab::DeliveryState::Routed,
        wefton_contracts::proto_vocab::DeliveryState::Injected,
    ] {
        rig.handles()
            .advance_delivery(id(&answer), &format!("agent:{W}"), to, None)
            .unwrap();
    }
    // Any other INJECTED message is out of scope and stays where it is.
    let decoy = rig
        .send(&wefton_contracts::proto_envelope::EnvelopeInput {
            project_id: P.into(),
            from: L.into(),
            to: W.into(),
            message_type: wefton_contracts::proto_vocab::MessageType::Info,
            body: [("text".into(), text("leave me alone"))].into(),
            idempotency_key: "decoy".into(),
            task_id: None,
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: None,
            message_id: None,
            context_policy: None,
        })
        .unwrap();
    for to in [
        wefton_contracts::proto_vocab::DeliveryState::Routed,
        wefton_contracts::proto_vocab::DeliveryState::Injected,
    ] {
        rig.handles()
            .advance_delivery(&decoy.message_id, &format!("agent:{W}"), to, None)
            .unwrap();
    }
    rig.run_host(&host_request(W, P, ME)).unwrap();
    assert_eq!(state(&rig, id(&answer)), "ACKNOWLEDGED");
    let body = body_text(&rig, id(&answer));
    assert!(body.contains("keep the new name"), "{body}");
    assert!(
        body.contains("already sent into a turn that failed"),
        "{body}"
    );
    assert_eq!(state(&rig, &decoy.message_id), "INJECTED");
    let script = script.lock().unwrap();
    assert_eq!(script.prompts.len(), 1);
    assert!(
        script.prompts[0].contains("keep the new name"),
        "{}",
        script.prompts[0]
    );
    assert!(script.offered.is_empty());
}

#[test]
fn an_unanswered_offer_stays_queued_and_the_next_turn_reads_it() {
    let (rig, script) = rig();
    task_message(&rig);
    let (sent, returned) = std::sync::mpsc::channel();
    {
        let mut script = script.lock().unwrap();
        script.sender_returned = Some(returned);
        script.mode = Mode::SilentTimeout;
        script.ends_after = 1;
        script.wait_senders = 1;
        script.senders_done = 0;
    }
    // The tool holds the offer open past the sender's `--wait 6` deadline,
    // so the sender reaches its timeout instead of seeing a fast rejection.
    let dir = rig.data_dir().to_path_buf();
    let (answer, sender_waited) = std::thread::scope(|scope| {
        let sender = scope.spawn(|| {
            wait_running(&script);
            let _done = SenderDone(script.clone());
            let sent_at = Instant::now();
            let answer = send(&dir, "are you there");
            let elapsed = sent_at.elapsed();
            sent.send(()).unwrap();
            (answer, elapsed)
        });
        rig.run_host(&host_request(W, P, ME)).unwrap();
        sender.join().unwrap()
    });
    assert!(
        sender_waited >= Duration::from_secs(6),
        "the sender waits out its deadline, saw {sender_waited:?}: {answer}"
    );
    assert_eq!(answer["outcome"], "queued", "{answer}");
    let id = id(&answer).to_owned();
    assert_eq!(state(&rig, &id), "QUEUED");
    // Never taken, so never marked as sent into a failed turn.
    assert!(
        !body_text(&rig, &id).contains("already sent into a turn that failed"),
        "{}",
        body_text(&rig, &id)
    );
    {
        let mut script = script.lock().unwrap();
        script.mode = Mode::Takes;
        reset_turn_waits(&mut script);
    }
    rig.run_host(&host_request(W, P, ME)).unwrap();
    assert_eq!(state(&rig, &id), "ACKNOWLEDGED");
    let script = script.lock().unwrap();
    assert_eq!(script.prompts.len(), 2);
    assert!(
        script.prompts[1].contains("are you there"),
        "{}",
        script.prompts[1]
    );
}

#[test]
fn a_claim_left_by_a_dead_host_comes_back_by_itself_and_arrives_once() {
    let (rig, script) = rig();
    let answer = send(rig.data_dir(), "keep the old name");
    assert_eq!(answer["outcome"], "queued", "{answer}");
    // What a host leaves behind when it dies between claiming and hearing from the tool.
    rig.handles()
        .advance_delivery(
            id(&answer),
            &format!("agent:{W}"),
            wefton_contracts::proto_vocab::DeliveryState::Routed,
            None,
        )
        .unwrap();
    rig.run_host(&host_request(W, P, ME)).unwrap();
    assert_eq!(state(&rig, id(&answer)), "ACKNOWLEDGED");
    let script = script.lock().unwrap();
    assert_eq!(script.prompts.len(), 1);
    assert!(
        script.prompts[0].contains("keep the old name"),
        "{}",
        script.prompts[0]
    );
    assert!(script.offered.is_empty());
}

/// The leader gives the writer a second task while its turn runs and says so
/// with a sentence the turn receives: the answer reports it.
#[test]
fn a_task_given_by_a_steered_turn_is_reported_by_its_answer() {
    let (rig, script) = rig();
    task_message(&rig);
    {
        let mut script = script.lock().unwrap();
        script.ends_after = 1;
        script.wait_senders = 1;
        script.senders_done = 0;
        script.answer = "TASK_REPORT task_second: PARTIAL half of it is in".into();
    }
    let dir = rig.data_dir().to_path_buf();
    let store = rig.state_inputs().state.project_store(P).unwrap();
    std::thread::scope(|scope| {
        let sender = scope.spawn(|| {
            wait_running(&script);
            let _done = SenderDone(script.clone());
            store
                .insert(
                    "tasks",
                    &InsertRecord {
                        id: "task_second".into(),
                        fields: [
                            ("projectId".into(), text(P)),
                            ("state".into(), text("ASSIGNED")),
                            ("assignee".into(), text(W)),
                            ("creator".into(), text(L)),
                        ]
                        .into(),
                    },
                )
                .unwrap();
            send_with_wait(&dir, "also do task_second", "60")
        });
        rig.run_host(&host_request(W, P, ME)).unwrap();
        sender.join().unwrap();
    });
    let task = store.get("tasks", "task_second").unwrap().unwrap();
    assert!(
        task.fields
            .get("partialReport")
            .is_some_and(|report| *report != JsonValue::Null),
        "{:?}",
        task.fields
    );
}

/// The writer's second task and the sentence sent while the turn runs, after
/// `meanwhile`; the answer reports that task.
fn a_second_task_turn(
    before: &dyn Fn(&Prod),
    meanwhile: &(dyn Fn(&dyn wefton_state_ports::store::StorePort) + Sync),
    sentence: Option<&str>,
) -> std::collections::BTreeMap<String, JsonValue> {
    let (rig, script) = rig();
    let store = rig.state_inputs().state.project_store(P).unwrap();
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: "task_second".into(),
                fields: [
                    ("projectId".into(), text(P)),
                    ("state".into(), text("ASSIGNED")),
                    ("assignee".into(), text(W)),
                    ("creator".into(), text(L)),
                ]
                .into(),
            },
        )
        .unwrap();
    before(&rig);
    task_message(&rig);
    {
        let mut script = script.lock().unwrap();
        let count = usize::from(sentence.is_some());
        script.ends_after = count;
        script.wait_senders = count;
        script.senders_done = 0;
        script.answer = "TASK_REPORT task_second: PARTIAL half of it is in".into();
    }
    let dir = rig.data_dir().to_path_buf();
    std::thread::scope(|scope| {
        let sender = sentence.map(|sentence| {
            let (script, dir) = (&script, &dir);
            scope.spawn(move || {
                wait_running(script);
                let _done = SenderDone(script.clone());
                meanwhile(store);
                send_with_wait(dir, sentence, "60")
            })
        });
        rig.run_host(&host_request(W, P, ME)).unwrap();
        if let Some(sender) = sender {
            sender.join().unwrap();
        }
    });
    store.get("tasks", "task_second").unwrap().unwrap().fields
}

fn generation(store: &dyn wefton_state_ports::store::StorePort, value: u64) {
    store
        .update("tasks", "task_second", None, &mut |row| {
            row.fields.insert(
                "ownerEpoch".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(value)),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
}

fn reported(task: &std::collections::BTreeMap<String, JsonValue>) -> bool {
    task.get("partialReport")
        .is_some_and(|report| *report != JsonValue::Null)
}

/// A task the writer holds goes away and comes back while the turn runs, and a
/// sentence about something else reaches the turn: the old answer is not for
/// the new assignment.
#[test]
fn an_unrelated_sentence_does_not_give_the_turn_a_new_assignment() {
    let task = a_second_task_turn(
        &|rig| generation(rig.state_inputs().state.project_store(P).unwrap(), 1),
        &|store| generation(store, 3),
        Some("keep the tests"),
    );
    assert!(!reported(&task), "{task:?}");
}

/// A request queued at generation 0 keeps that generation: the task has been
/// away and back since, so its answer's report is refused.
#[test]
fn a_request_made_at_generation_zero_is_not_read_as_stating_none() {
    let task = a_second_task_turn(
        &|rig| {
            let asked = rig
                .send(&wefton_contracts::proto_envelope::EnvelopeInput {
                    project_id: P.into(),
                    from: L.into(),
                    to: W.into(),
                    message_type: wefton_contracts::proto_vocab::MessageType::Info,
                    body: [("text".into(), text("look at the second one"))].into(),
                    idempotency_key: "zero".into(),
                    task_id: Some("task_second".into()),
                    thread_id: None,
                    correlation_id: None,
                    priority: None,
                    response_required: None,
                    message_id: None,
                    context_policy: None,
                })
                .unwrap()
                .message_id;
            let store = rig.state_inputs().state.project_store(P).unwrap();
            store
                .update("messages", &asked, None, &mut |row| {
                    row.fields.insert(
                        "ownerEpoch".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(0)),
                    );
                    Ok(Some(row.clone()))
                })
                .unwrap();
            generation(store, 2);
        },
        &|_| {},
        None,
    );
    assert!(!reported(&task), "{task:?}");
}

/// The same when the writer's one blocked task is the one that went away and
/// back: a plain sentence is bound to it as the answer to its question, which
/// is not the sender naming it.
#[test]
fn a_sentence_bound_to_the_one_blocked_task_does_not_name_it() {
    let task = a_second_task_turn(
        &|rig| {
            let store = rig.state_inputs().state.project_store(P).unwrap();
            generation(store, 1);
            store
                .update("tasks", "task_second", None, &mut |row| {
                    row.fields.insert("blocked".into(), JsonValue::Bool(true));
                    Ok(Some(row.clone()))
                })
                .unwrap();
        },
        &|store| generation(store, 3),
        Some("keep the tests"),
    );
    assert!(!reported(&task), "{task:?}");
}

#[test]
fn failed_turn_returns_guidance_carried_in_the_prompt_once() {
    use wefton_sessions::session_command::steer::RESENT_AFTER_FAILURE;

    let (rig, script) = rig();
    set_steering(&rig, "false");
    let store = rig.state_inputs().state.project_store(P).unwrap();
    store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("assignee".into(), text(W));
            Ok(Some(row.clone()))
        })
        .unwrap();
    task_message(&rig);
    let words = "test the new parser";
    let out = rig.run_cli(&[
        "message",
        "send",
        W,
        words,
        "--task",
        TASK,
        "--project",
        P,
        "--actor",
        ME,
        "--json",
    ]);
    assert!(out.status.success(), "{}", out.stderr_str());
    let answer: serde_json::Value = serde_json::from_str(out.stdout_str().trim()).unwrap();
    assert_eq!(answer["outcome"], "queued");
    script.lock().unwrap().mode = Mode::FailTurn;
    assert!(rig.run_host(&host_request(W, P, ME)).is_err());
    assert_eq!(state(&rig, id(&answer)), "QUEUED");
    assert!(body_text(&rig, id(&answer)).starts_with(RESENT_AFTER_FAILURE));
    script.lock().unwrap().mode = Mode::Takes;
    rig.run_host(&host_request(W, P, ME)).unwrap();
    assert_eq!(state(&rig, id(&answer)), "ACKNOWLEDGED");
    let script = script.lock().unwrap();
    assert!(script.offered.is_empty());
    assert_eq!(script.prompts.len(), 2);
    assert!(script.prompts[0].contains(words));
    assert!(!script.prompts[0].contains(RESENT_AFTER_FAILURE));
    assert_eq!(script.prompts[1].matches(RESENT_AFTER_FAILURE).count(), 1);
    assert_eq!(script.prompts[1].matches(words).count(), 1);
}

/// Guidance given while the task's turn still waits is read by that turn: a
/// tool that can not be steered must not start on the old direction.
#[test]
fn guidance_for_a_waiting_task_is_part_of_the_turn_that_starts_it() {
    let (rig, script) = rig();
    set_steering(&rig, "false");
    let store = rig.state_inputs().state.project_store(P).unwrap();
    store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("assignee".into(), text(W));
            Ok(Some(row.clone()))
        })
        .unwrap();
    task_message(&rig);
    let out = crate::harness::ext::run_wefton(
        rig.data_dir(),
        &[
            "message",
            "send",
            W,
            "use the other parser",
            "--task",
            TASK,
            "--project",
            P,
            "--actor",
            &format!("agent:{L}"),
            "--json",
        ],
    );
    assert!(out.status.success(), "{}", out.stderr_str());
    let answer: serde_json::Value = serde_json::from_str(out.stdout_str().trim()).unwrap();
    assert_eq!(answer["outcome"], "queued", "{answer}");
    assert_eq!(
        answer["text"],
        "Queued to be read at the next turn. The task will not be merged before it is read."
    );
    let second = crate::harness::ext::run_wefton(
        rig.data_dir(),
        &[
            "message",
            "send",
            W,
            "then add a regression test",
            "--task",
            TASK,
            "--project",
            P,
            "--actor",
            &format!("agent:{L}"),
            "--json",
        ],
    );
    assert!(second.status.success(), "{}", second.stderr_str());
    let second: serde_json::Value = serde_json::from_str(second.stdout_str().trim()).unwrap();
    assert_eq!(second["outcome"], "queued", "{second}");
    rig.run_host(&host_request(W, P, ME)).unwrap();
    let script = script.lock().unwrap();
    assert_eq!(script.prompts.len(), 1);
    let prompt = &script.prompts[0];
    assert!(prompt.contains("build the parser"), "{prompt}");
    assert!(prompt.contains("use the other parser"), "{prompt}");
    assert!(prompt.contains("then add a regression test"), "{prompt}");
    assert!(
        prompt.find("use the other parser") < prompt.find("then add a regression test"),
        "{prompt}"
    );
    assert!(
        prompt.find("use the other parser") < prompt.find("build the parser"),
        "{prompt}"
    );
    assert!(script.offered.is_empty(), "{:?}", script.offered);
    assert_eq!(state(&rig, id(&answer)), "ACKNOWLEDGED");
    assert_eq!(state(&rig, id(&second)), "ACKNOWLEDGED");
}

#[test]
fn carried_guidance_returns_marked_after_an_unsteerable_turn_fails() {
    use wefton_sessions::session_command::steer::RESENT_AFTER_FAILURE;
    let (rig, script) = rig();
    set_steering(&rig, "false");
    let store = rig.state_inputs().state.project_store(P).unwrap();
    store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("assignee".into(), text(W));
            Ok(Some(row.clone()))
        })
        .unwrap();
    task_message(&rig);
    let sentence = "keep the offline parser";
    let out = crate::harness::ext::run_wefton(
        rig.data_dir(),
        &[
            "message",
            "send",
            W,
            sentence,
            "--task",
            TASK,
            "--project",
            P,
            "--actor",
            &format!("agent:{L}"),
            "--json",
        ],
    );
    assert!(out.status.success(), "{}", out.stderr_str());
    let answer: serde_json::Value = serde_json::from_str(out.stdout_str().trim()).unwrap();
    assert_eq!(answer["outcome"], "queued", "{answer}");
    let id = id(&answer);
    script.lock().unwrap().mode = Mode::FailTurn;
    assert!(rig.run_host(&host_request(W, P, ME)).is_err());
    assert_eq!(state(&rig, id), "QUEUED");
    assert!(body_text(&rig, id).starts_with(RESENT_AFTER_FAILURE));
    script.lock().unwrap().mode = Mode::Takes;
    rig.run_host(&host_request(W, P, ME)).unwrap();
    let script = script.lock().unwrap();
    assert!(script.offered.is_empty());
    assert_eq!(script.prompts.len(), 2);
    assert!(script.prompts[0].contains(sentence));
    assert!(!script.prompts[0].contains(RESENT_AFTER_FAILURE));
    assert!(
        script.prompts[1].contains(RESENT_AFTER_FAILURE),
        "{:?}",
        script.prompts
    );
    assert_eq!(script.prompts[1].matches(sentence).count(), 1);
    assert_eq!(state(&rig, id), "ACKNOWLEDGED");
}

#[test]
fn livesmall_message_send_waits_through_a_turn_of_another_task() {
    let (rig, script) = rig();
    let store = rig.state_inputs().state.project_store(P).unwrap();
    store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("assignee".into(), text(W));
            Ok(Some(row.clone()))
        })
        .unwrap();
    // Queue the unrelated turn first. The task-scoped sentence then waits
    // through that turn, even though its transport accepts live steering.
    rig.send(&wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: P.into(),
        from: L.into(),
        to: W.into(),
        message_type: wefton_contracts::proto_vocab::MessageType::Info,
        body: [("text".into(), text("unrelated work"))].into(),
        idempotency_key: "unrelated".into(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    })
    .unwrap();
    task_message(&rig);
    let output = rig.run_cli(&[
        "message",
        "send",
        W,
        "only for the parser",
        "--task",
        TASK,
        "--project",
        P,
        "--actor",
        ME,
        "--json",
    ]);
    assert!(output.status.success(), "{}", output.stderr_str());
    let answer: serde_json::Value = serde_json::from_str(output.stdout_str().trim()).unwrap();
    rig.run_host(&host_request(W, P, ME)).unwrap();
    assert!(script.lock().unwrap().offered.is_empty());
    assert_eq!(state(&rig, id(&answer)), "QUEUED");

    rig.run_host(&host_request(W, P, ME)).unwrap();
    let script = script.lock().unwrap();
    assert!(script.prompts[1].contains("build the parser"));
    assert_eq!(script.prompts[1].matches("only for the parser").count(), 1);
    assert!(script.offered.is_empty());
    assert_eq!(state(&rig, id(&answer)), "ACKNOWLEDGED");
}

/// The worker answers COMPLETE with the commit the review just failed: the
/// host's own path asks it again with that one reason, and files no report.
#[test]
fn a_reply_that_names_the_failed_commit_goes_back_to_the_worker() {
    let (rig, script) = rig();
    let work = rig.data_dir().join("work");
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&work)
            .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    std::fs::remove_dir_all(work.join(".git")).unwrap();
    git(&[
        "init",
        "-q",
        "-b",
        &crate::harness::git_repo::worker_branch(P, "worker"),
    ]);
    git(&["commit", "-q", "--allow-empty", "-m", "refused work"]);
    let head = git(&["rev-parse", "HEAD"]);
    let store = rig.state_inputs().state.project_store(P).unwrap();
    store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("assignee".into(), text(W));
            row.fields.insert("creator".into(), text(L));
            row.fields.insert("state".into(), text("IN_PROGRESS"));
            row.fields.insert(
                "reviews".into(),
                JsonValue::Array(vec![JsonValue::Object(
                    [
                        ("verdict".into(), text("FAIL")),
                        ("reviewedOid".into(), text(&head)),
                    ]
                    .into(),
                )]),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    rig.state_inputs()
        .state
        .store()
        .update("projects", P, None, &mut |row| {
            row.fields
                .insert("repo".into(), text(work.to_str().unwrap()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    task_message(&rig);
    script.lock().unwrap().answer = format!("TASK_REPORT {TASK}: COMPLETE tip={head} fixed");
    rig.run_host(&host_request(W, P, ME)).unwrap();
    rig.run_host(&host_request(W, P, ME)).unwrap();
    let prompts = script.lock().unwrap().prompts.clone();
    assert!(
        prompts.len() > 1 && prompts[1].contains("the commit the review just failed"),
        "{prompts:?}"
    );
    let task = store.get("tasks", TASK).unwrap().unwrap();
    assert!(!task.fields.contains_key("reportRevision"), "{task:?}");
}

#[cfg(feature = "test-runtime")]
const RECOVERED_RUN: &str = "run_0a23456789abcdef0123456789abcdef";

#[cfg(feature = "test-runtime")]
#[test]
fn nopin_route_recovery_host_child() {
    let Some(root) = std::env::var_os("WEFTON_TEST_ROUTE_DATA") else {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    let root = PathBuf::from(root);
    let context = wefton_feature_ports::commands::GlobalContext {
        data_dir: root.clone(),
        data_source: "harness".into(),
        actor: None,
        project: None,
        json_output: false,
        platform: "linux".into(),
    };
    let factories = wefton::n01_service_factories_with_harness_transports(transports);
    let set = wefton_cli::compose::compose(&factories, &context, None)
        .unwrap_or_else(|e| panic!("{}", e.cause.message));
    if std::env::var_os("WEFTON_TEST_ROUTE_TURN").is_some() {
        Runtime(root).script().lock().unwrap().ends_after = 1000;
    }
    let mut request = host_request(W, P, ME);
    request.run_id = std::env::var("WEFTON_TEST_ROUTE_TURN").ok();
    let result = set.handles().run_host(&request);
    panic!("host reached the end before the test killed it: {result:?}");
}

#[cfg(feature = "test-runtime")]
struct RouteChild(std::process::Child);

#[cfg(feature = "test-runtime")]
impl Drop for RouteChild {
    fn drop(&mut self) {
        if self.0.id() > 1 && self.0.try_wait().is_ok_and(|status| status.is_none()) {
            let _ = self.kill_and_reap();
        }
    }
}

#[cfg(feature = "test-runtime")]
impl RouteChild {
    fn kill_and_reap(&mut self) -> std::io::Result<()> {
        assert!(self.0.id() > 1);
        self.0.kill()?;
        let start = Instant::now();
        while self.0.try_wait()?.is_none() {
            if start.elapsed() >= Duration::from_secs(5) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "test host was not reaped",
                ));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }
}

#[cfg(feature = "test-runtime")]
fn kill_route_host(
    rig: &Prod,
    point: &str,
    stale_wake: bool,
) -> wefton_state_ports::store::StoredRecord {
    crash_route_host(rig, point, stale_wake).0
}

#[cfg(feature = "test-runtime")]
fn crash_route_host(
    rig: &Prod,
    point: &str,
    stale_wake: bool,
) -> (wefton_state_ports::store::StoredRecord, RouteChild) {
    let (row, mut child) = start_paused_route_host(rig, point, stale_wake);
    kill_paused_route_host(rig, &mut child);
    (row, child)
}

/// A host paused mid-take at `point`, still alive: the caller kills it with
/// [`kill_paused_route_host`] when the test's moment has come (a runner
/// restart while the turn is genuinely in flight, or at once).
#[cfg(feature = "test-runtime")]
fn start_paused_route_host(
    rig: &Prod,
    point: &str,
    stale_wake: bool,
) -> (wefton_state_ports::store::StoredRecord, RouteChild) {
    // The intent and reply pauses live in production code, which cannot
    // read the environment, so they are armed by scratch files like the
    // routed pause; the rest are fixture pauses armed by variables.
    let pause = match point {
        "routed" => {
            let scratch = rig.data_dir().join("scratch");
            std::fs::create_dir_all(&scratch).unwrap();
            std::fs::write(scratch.join("route-recovery-pause"), b"").unwrap();
            None
        }
        "intent" => {
            let scratch = rig.data_dir().join("scratch");
            std::fs::create_dir_all(&scratch).unwrap();
            std::fs::write(scratch.join("route-recovery-intent"), b"").unwrap();
            None
        }
        "reply" => {
            let scratch = rig.data_dir().join("scratch");
            std::fs::create_dir_all(&scratch).unwrap();
            std::fs::write(scratch.join("route-recovery-staged"), b"").unwrap();
            None
        }
        "opening" => Some("WEFTON_TEST_ROUTE_OPEN"),
        "sending" => Some("WEFTON_TEST_ROUTE_SENDING"),
        "turn" => Some("WEFTON_TEST_ROUTE_TURN"),
        "output" => Some("WEFTON_TEST_ROUTE_OUTPUT"),
        _ => unreachable!(),
    };
    // Points past opening run under the recovered run, like "turn"; the
    // "turn" marker itself never fires because the kill comes first.
    let hold = matches!(point, "turn" | "intent" | "sending" | "output");
    let run_id = if hold {
        let store = rig.state_inputs().state.project_store(P).unwrap();
        let Bounded::Complete(messages) = store
            .list_bounded(
                "messages",
                &|row| row.fields.get("to") == Some(&text(W)),
                1,
                1_000,
            )
            .unwrap()
        else {
            panic!("message lookup exceeded the fixture limit");
        };
        let [message] = messages.as_slice() else {
            panic!("no message for the paused host");
        };
        let Bounded::Complete(runs) = store
            .list_bounded(
                "runs",
                &|row| row.fields.get("requestMessageId") == Some(&text(&message.id)),
                1,
                1_000,
            )
            .unwrap()
        else {
            panic!("run lookup exceeded the fixture limit");
        };
        if let Some(run) = runs.first() {
            let JsonValue::String(run_id) = &run.fields["runId"] else {
                panic!("missing logical run id: {run:?}");
            };
            Some(run_id.clone())
        } else {
            store
                .insert(
                    "runs",
                    &InsertRecord {
                        id: RECOVERED_RUN.into(),
                        fields: [
                            ("runId".into(), text(RECOVERED_RUN)),
                            ("projectId".into(), text(P)),
                            ("agentId".into(), text(W)),
                            ("status".into(), text("queued")),
                            ("requestMessageId".into(), text(&message.id)),
                        ]
                        .into(),
                    },
                )
                .unwrap();
            Some(RECOVERED_RUN.into())
        }
    } else {
        None
    };
    let mut command = wefton_testkit::wefton_command_from(std::env::current_exe().unwrap());
    command
        .args([
            "--exact",
            "message_send_turn::nopin_route_recovery_host_child",
            "--nocapture",
        ])
        .env("WEFTON_TEST_ROUTE_DATA", rig.data_dir());
    if let Some(pause) = pause {
        command.env(pause, "1");
    }
    if let Some(run_id) = run_id {
        command.env("WEFTON_TEST_ROUTE_TURN", run_id);
    }
    // Arm before spawn so even an immediate pause wakes the parent. The
    // marker contents still decide which point has actually been reached.
    use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
    let watch = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)
        .ok()
        .filter(|fd| {
            inotify::add_watch(
                fd,
                rig.data_dir(),
                WatchFlags::CLOSE_WRITE | WatchFlags::MOVED_TO,
            )
            .is_ok()
        });
    let mut child = RouteChild(command.spawn().unwrap());
    let started = Instant::now();
    let marker = rig.data_dir().join("route-recovery-point");
    let at_pause = || {
        use std::io::Read;
        let mut text = String::new();
        std::fs::File::open(&marker)
            .and_then(|file| file.take(32).read_to_string(&mut text))
            .is_ok()
            && text == point
    };
    while !at_pause() {
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "{point}: host exited"
        );
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "host did not reach {point}"
        );
        if let Some(fd) = &watch {
            let mut events = [rustix::event::PollFd::new(fd, rustix::event::PollFlags::IN)];
            let limit = Duration::from_millis(100).try_into().unwrap();
            if rustix::event::poll(&mut events, Some(&limit)).is_ok_and(|n| n > 0) {
                let _ = rustix::io::read(fd, &mut [0u8; 4096]);
            }
        } else {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let store = rig.state_inputs().state.project_store(P).unwrap();
    let Bounded::Complete(mut rows) = store
        .list_bounded(
            "messages",
            &|row| {
                row.fields.get("to") == Some(&text(W))
                    && row.fields.get("delivery_state") == Some(&text("ROUTED"))
            },
            1,
            1_000,
        )
        .unwrap()
    else {
        panic!("routed message lookup exceeded the fixture limit");
    };
    let row = rows.pop().expect("no routed message for the paused host");
    assert!(row.fields.contains_key("route_run_id"));
    let pid = child.0.id();
    if stale_wake {
        store
            .insert(
                "runner-running",
                &InsertRecord {
                    id: format!("{P}:{W}"),
                    fields: [
                        ("project_id".into(), text(P)),
                        ("agent_id".into(), text(W)),
                        ("message_id".into(), text(&row.id)),
                        ("run_id".into(), text("stale-wake")),
                        (
                            "pid".into(),
                            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                                pid.into(),
                            )),
                        ),
                        (
                            "started_ms".into(),
                            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                                1,
                            )),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    route_runner_command(rig, &["runner", "run", "--once", "--paused"]);
    assert_eq!(
        store.get("messages", &row.id).unwrap().unwrap().version,
        row.version
    );
    (row, child)
}

/// Kill a host started by [`start_paused_route_host`], leaving it exited
/// but unreaped (the caller drops it when its moment has come), and disarm
/// the pause so later rounds take the next message.
#[cfg(feature = "test-runtime")]
fn kill_paused_route_host(rig: &Prod, child: &mut RouteChild) {
    use rustix::process::{Pid, WaitId, WaitIdOptions, waitid};
    let pid = child.0.id();
    assert!(pid > 1);
    let pid = Pid::from_raw(i32::try_from(pid).unwrap()).unwrap();
    let exited = wefton_process::proc_ref::open_poll_pidfd(pid);
    child.0.kill().unwrap();
    let started = Instant::now();
    // Readability reports exit without reaping the dead owner. Keep the
    // waitid assertion and its fallback for hosts without pidfds.
    if let Some(fd) = exited {
        let mut events = [rustix::event::PollFd::new(
            &fd,
            rustix::event::PollFlags::IN,
        )];
        let limit = Duration::from_secs(5).try_into().unwrap();
        let _ = rustix::event::poll(&mut events, Some(&limit));
    }
    let opts = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT | WaitIdOptions::NOHANG;
    while waitid(WaitId::Pid(pid), opts).unwrap().is_none() {
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "test host did not exit"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    // The pause served its purpose: later rounds take the next message
    // and must not see it.
    let _ = std::fs::remove_file(rig.data_dir().join("route-recovery-point"));
    for name in [
        "route-recovery-pause",
        "route-recovery-intent",
        "route-recovery-staged",
    ] {
        let _ = std::fs::remove_file(rig.data_dir().join("scratch").join(name));
    }
}

#[cfg(feature = "test-runtime")]
fn route_runner_command(rig: &Prod, args: &[&str]) {
    let mut args = args.to_vec();
    args.extend(["--project", P, "--actor", ME]);
    let out = crate::harness::ext::run_wefton(rig.data_dir(), &args);
    assert!(
        out.status.success(),
        "{args:?}: {} {}",
        out.stdout_str(),
        out.stderr_str()
    );
}

#[cfg(feature = "test-runtime")]
#[test]
fn nopin_route_recovery_runner_rounds_count_only_started_attempts() {
    // Kills before the vendor's acceptance requeue (this test); a kill at
    // every step of a send runs anew (the nopin_takeover_* tests), and a
    // message whose host keeps dying stops after four retries (the
    // nopin_take_limit_* test).
    for (point, wake, expected) in [
        ("routed", false, None),
        ("routed", true, None),
        ("opening", false, Some("not_sent")),
        ("opening", true, Some("not_sent")),
    ] {
        let (rig, _) = rig();
        rig.ensure_effect_authorization();
        let policy = wefton_storage::st_state_files::parse_json_text(
            r#"{"limits":{"budget":{"default":{"max_turns":10}}}}"#,
        )
        .unwrap();
        rig.state_inputs()
            .state
            .store()
            .update("projects", P, None, &mut |row| {
                row.fields.insert("policy".into(), policy.clone());
                Ok(None)
            })
            .unwrap();
        task_message(&rig);
        let (row, child) = crash_route_host(&rig, point, wake);
        // Cover recovery both before the host has been reaped and afterward.
        let exited_host = if wake {
            drop(child);
            None
        } else {
            Some(child)
        };
        route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
        let store = rig.state_inputs().state.project_store(P).unwrap();
        let queued = store.get("messages", &row.id).unwrap().unwrap();
        assert_eq!(
            queued.fields.get("delivery_state"),
            Some(&text("QUEUED")),
            "{point} wake={wake}"
        );
        assert_eq!(queued.version, row.version + 1);
        route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
        assert_eq!(
            store.get("messages", &row.id).unwrap().unwrap().version,
            queued.version
        );
        drop(exited_host);

        let attempts = store
            .list("budget-attempt-map", &|attempt| {
                attempt.fields.get("message") == Some(&text(&row.id))
            })
            .unwrap();
        if let Some(state) = expected {
            assert_eq!(attempts.len(), 1, "{point} wake={wake}");
            assert_eq!(attempts[0].fields.get("state"), Some(&text(state)));
            assert_eq!(
                attempts[0].fields.get("reconciled"),
                Some(&JsonValue::Bool(true))
            );
        } else {
            assert!(attempts.is_empty());
        }
        let budget = store
            .list("budget_reservations", &|entry| {
                entry.fields.get("messageId") == Some(&text(&row.id))
            })
            .unwrap();
        assert_eq!(
            budget
                .iter()
                .filter(|entry| entry.fields.get("kind") == Some(&text("reservation")))
                .count(),
            usize::from(expected.is_some()),
            "{point} wake={wake}"
        );
        assert_eq!(
            budget
                .iter()
                .filter(|entry| entry.fields.get("kind") == Some(&text("refund")))
                .count(),
            usize::from(point == "opening"),
            "{point} wake={wake}"
        );
    }
}

#[cfg(feature = "test-runtime")]
#[test]
fn nopin_route_recovery_session_recover_and_next_session() {
    for command in [true, false] {
        let (rig, _) = rig();
        rig.ensure_effect_authorization();
        task_message(&rig);
        let row = kill_route_host(&rig, "opening", false);
        let store = rig.state_inputs().state.project_store(P).unwrap();
        if command {
            let out = crate::harness::ext::run_wefton(
                rig.data_dir(),
                &["session", "recover", "--project", P],
            );
            assert!(
                out.status.success(),
                "{} {}",
                out.stdout_str(),
                out.stderr_str()
            );
            assert_eq!(
                store
                    .get("messages", &row.id)
                    .unwrap()
                    .unwrap()
                    .fields
                    .get("delivery_state"),
                Some(&text("QUEUED"))
            );
        } else {
            rig.run_host(&host_request(W, P, ME)).unwrap();
            assert_eq!(
                store
                    .get("messages", &row.id)
                    .unwrap()
                    .unwrap()
                    .fields
                    .get("delivery_state"),
                Some(&text("ACKNOWLEDGED"))
            );
        }
    }
}

#[cfg(feature = "test-runtime")]
#[test]
fn nopin_route_recovery_runner_start() {
    let (rig, _) = rig();
    rig.ensure_effect_authorization();
    task_message(&rig);
    let row = kill_route_host(&rig, "routed", false);
    let state = rig.state_inputs().state.as_ref();
    let store = state.project_store(P).unwrap();
    route_runner_command(&rig, &["runner", "start", "--paused", "--interval", "1"]);
    let start = Instant::now();
    let mut recovered = false;
    while start.elapsed() < Duration::from_secs(20) {
        if store
            .get("messages", &row.id)
            .unwrap()
            .unwrap()
            .fields
            .get("delivery_state")
            == Some(&text("QUEUED"))
        {
            recovered = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // The fixture is private to this test and only the start above can give
    // this project a daemon. Verify the PID before asking that runner to stop.
    let control = store.get("runner-control", P).unwrap().unwrap();
    assert!(
        matches!(control.fields.get("holder_pid"), Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(pid))) if *pid > 1)
    );
    route_runner_command(&rig, &["runner", "stop"]);
    assert!(
        recovered,
        "the first daemon rounds left the dead host’s message routed"
    );
}

#[cfg(feature = "test-runtime")]
#[test]
fn nopin_route_recovery_old_row_without_run_id() {
    for point in ["routed", "turn"] {
        let (rig, _) = rig();
        rig.ensure_effect_authorization();
        task_message(&rig);
        let row = kill_route_host(&rig, point, false);
        let store = rig.state_inputs().state.project_store(P).unwrap();
        store
            .update("messages", &row.id, Some(row.version), &mut |row| {
                row.fields.remove("route_run_id");
                row.fields.remove("route_turn_id");
                Ok(None)
            })
            .unwrap();
        route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
        if point == "turn" {
            retry_when_due(&rig, &row.id);
        }
        let message = store.get("messages", &row.id).unwrap().unwrap();
        // Old rows take the same road. Only the route that started a
        // send costs a take.
        assert_eq!(
            message.fields.get("delivery_state"),
            Some(&text("QUEUED")),
            "{point}"
        );
        assert_eq!(
            retry_count(&rig, &message),
            u64::from(point == "turn"),
            "{point}"
        );
        let attempts = store
            .list("budget-attempt-map", &|attempt| {
                attempt.fields.get("message") == Some(&text(&row.id))
            })
            .unwrap();
        if point == "turn" {
            assert_eq!(attempts.len(), 1);
            assert_eq!(attempts[0].fields.get("state"), Some(&text("settled")));
        } else {
            assert!(attempts.is_empty());
        }
    }
}

#[cfg(feature = "test-runtime")]
fn route_reply(
    row: &wefton_state_ports::store::StoredRecord,
) -> wefton_feature_ports::messages::ReplySettlement {
    use wefton_feature_ports::messages::{ReplySettlement, reply_settlement_audit};
    let JsonValue::String(turn) = row.fields.get("route_turn_id").unwrap() else {
        panic!("missing old turn")
    };
    let addressed = vec![row.id.clone()];
    ReplySettlement {
        project_id: P.into(),
        agent_id: W.into(),
        message_id: row.id.clone(),
        turn_id: turn.clone(),
        runtime_session_id: "old-session".into(),
        reply: "reply from the interrupted host".into(),
        early: false,
        audit: reply_settlement_audit(P, W, &row.id, "old-session", turn, &addressed).unwrap(),
        addressed_message_ids: addressed,
    }
}

#[cfg(feature = "test-runtime")]
#[test]
fn nopin_recorded_reply_releases_the_seat_on_recovery() {
    use wefton_feature_ports::messages::MessageRecovery;
    let (rig, _) = rig();
    rig.ensure_effect_authorization();
    task_message(&rig);
    let row = kill_route_host(&rig, "turn", false);
    rig.handles().stage_reply(&route_reply(&row)).unwrap();
    let store = rig.state_inputs().state.project_store(P).unwrap();
    store
        .update("agents", W, None, &mut |agent| {
            agent.fields.insert("status".into(), text("BUSY"));
            agent.fields.insert(
                "currentTurn".into(),
                JsonValue::Object([("messageId".into(), text(&row.id))].into()),
            );
            Ok(Some(agent.clone()))
        })
        .unwrap();
    // Abort the seat write inside settlement: the message and reply must
    // remain unsettled until the next runner can commit the whole batch.
    let db = rusqlite::Connection::open(rig.data_dir().join("projects").join(P).join("wefton.db"))
        .unwrap();
    db.execute_batch("CREATE TRIGGER stop_seat BEFORE UPDATE ON records WHEN NEW.collection='agents' BEGIN SELECT RAISE(ABORT,'seat write interrupted'); END;").unwrap();
    let _ = crate::harness::ext::run_wefton(
        rig.data_dir(),
        &[
            "runner",
            "run",
            "--once",
            "--paused",
            "--project",
            P,
            "--actor",
            ME,
        ],
    );
    db.execute_batch("DROP TRIGGER stop_seat;").unwrap();
    assert_eq!(
        message_row(&rig, &row.id).fields.get("delivery_state"),
        Some(&text("ROUTED"))
    );
    assert!(
        store
            .list("settled-replies", &|r| r.fields.get("message_id")
                == Some(&text(&row.id)))
            .unwrap()
            .is_empty()
    );
    for _ in 0..2 {
        route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
        let agent = store.get("agents", W).unwrap().unwrap();
        assert_eq!(agent.fields.get("status"), Some(&text("IDLE")));
        assert!(!agent.fields.contains_key("currentTurn"));
        assert_eq!(
            message_row(&rig, &row.id).fields.get("delivery_state"),
            Some(&text("ACKNOWLEDGED"))
        );
        assert_eq!(
            store
                .list("settled-replies", &|r| r.fields.get("message_id")
                    == Some(&text(&row.id)))
                .unwrap()
                .len(),
            1
        );
    }
}

#[cfg(feature = "test-runtime")]
#[test]
fn nopin_route_recovery_settles_a_recorded_reply_once() {
    use wefton_feature_ports::messages::MessageRecovery;
    let (rig, _) = rig();
    rig.ensure_effect_authorization();
    task_message(&rig);
    let row = kill_route_host(&rig, "turn", false);
    let reply = route_reply(&row);
    rig.handles().stage_reply(&reply).unwrap();
    let store = rig.state_inputs().state.project_store(P).unwrap();
    for _ in 0..2 {
        route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
        let message = store.get("messages", &row.id).unwrap().unwrap();
        assert_eq!(message.version, row.version + 1);
        assert_eq!(
            message.fields.get("delivery_state"),
            Some(&text("ACKNOWLEDGED"))
        );
        let receipts = store
            .list("settled-replies", &|r| {
                r.fields.get("message_id") == Some(&text(&row.id))
            })
            .unwrap();
        assert_eq!(receipts.len(), 1);
        assert_eq!(
            receipts[0].fields.get("turn_id"),
            Some(&text(&reply.turn_id))
        );
        let attempts = store
            .list("budget-attempt-map", &|r| {
                r.fields.get("message") == Some(&text(&row.id))
            })
            .unwrap();
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].fields.get("state"), Some(&text("settled")));
    }
}

#[cfg(feature = "test-runtime")]
fn route_policy(rig: &Prod) {
    let policy = wefton_storage::st_state_files::parse_json_text(
        r#"{"limits":{"budget":{"default":{"max_turns":10}}}}"#,
    )
    .unwrap();
    rig.state_inputs()
        .state
        .store()
        .update("projects", P, None, &mut |row| {
            row.fields.insert("policy".into(), policy.clone());
            Ok(None)
        })
        .unwrap();
}

#[cfg(feature = "test-runtime")]
fn second_message(rig: &Prod) -> String {
    rig.send(&wefton_contracts::proto_envelope::EnvelopeInput {
        project_id: P.into(),
        from: L.into(),
        to: W.into(),
        message_type: wefton_contracts::proto_vocab::MessageType::Info,
        body: [("text".into(), text("another job"))].into(),
        idempotency_key: "second".into(),
        task_id: None,
        thread_id: None,
        correlation_id: None,
        priority: None,
        response_required: None,
        message_id: None,
        context_policy: None,
    })
    .unwrap()
    .message_id
}

/// How many times the vendor was handed this message, across the killed
/// child and this process.
#[cfg(feature = "test-runtime")]
fn vendor_calls(rig: &Prod, message: &str) -> usize {
    std::fs::read_to_string(rig.data_dir().join("route-vendor-calls"))
        .map(|calls| calls.lines().filter(|line| line.trim() == message).count())
        .unwrap_or(0)
}

#[cfg(feature = "test-runtime")]
fn stop_notices(rig: &Prod) -> Vec<wefton_state_ports::leader_inbox::Notice> {
    let store = rig.state_inputs().state.project_store(P).unwrap();
    wefton_state_ports::leader_inbox::peek(store, P)
        .0
        .into_iter()
        .filter(|notice| matches!(notice.kind.as_str(), "uncertain_send" | "request_stopped"))
        .collect()
}

#[cfg(feature = "test-runtime")]
fn message_row(rig: &Prod, id: &str) -> wefton_state_ports::store::StoredRecord {
    rig.state_inputs()
        .state
        .project_store(P)
        .unwrap()
        .get("messages", id)
        .unwrap()
        .unwrap()
}

#[cfg(feature = "test-runtime")]
fn request_row(rig: &Prod, id: &str) -> wefton_contracts::request::Row {
    wefton_feature_ports::request::load(rig.state_inputs().state.project_store(P).unwrap(), id)
        .unwrap()
        .unwrap()
}

#[cfg(feature = "test-runtime")]
fn retry_count(rig: &Prod, row: &wefton_state_ports::store::StoredRecord) -> u64 {
    u64::from(request_row(rig, &row.id).tries)
}

/// These tests drive a paused runner. Advance just the request clock
/// through the same locked tick as a live round, never rewrite its budget.
#[cfg(feature = "test-runtime")]
fn retry_when_due(rig: &Prod, id: &str) {
    use wefton_contracts::request::{Event, State};
    let store = rig.state_inputs().state.project_store(P).unwrap();
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(store, P).unwrap();
    let waiting = request_row(rig, id);
    assert_eq!(waiting.state, State::Waits, "{waiting:?}");
    let due = waiting.next_ms.unwrap();
    let message = message_row(rig, id);
    assert_eq!(message.fields["delivery_state"], text("FAILED"));
    let mut changes = Vec::new();
    let early = wefton_messages::request::commit_request(
        store,
        &lock,
        &message,
        Event::Tick,
        due - 1,
        &mut changes,
    )
    .unwrap();
    assert_eq!(early.state, State::Waits);
    assert!(changes.is_empty());
    let ready = wefton_messages::request::commit_request(
        store,
        &lock,
        &message,
        Event::Tick,
        due,
        &mut changes,
    )
    .unwrap();
    assert_eq!(ready.state, State::Queued);
    store.commit_batch(&changes).unwrap();
    lock.release().unwrap();
}

/// A host killed during a send leaves its message to run anew. The next
/// turn hears that an earlier try may have reached the agent.
#[cfg(feature = "test-runtime")]
#[test]
fn nopin_takeover_review_case() {
    for (wake, recover) in [(false, false), (false, true), (true, false), (true, true)] {
        let (rig, _) = rig();
        rig.ensure_effect_authorization();
        route_policy(&rig);
        task_message(&rig);
        let (row, child) = crash_route_host(&rig, "sending", wake);
        // Cover recovery both before the host has been reaped and afterward.
        let exited_host = if wake {
            drop(child);
            None
        } else {
            Some(child)
        };
        route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
        retry_when_due(&rig, &row.id);
        let first = message_row(&rig, &row.id);
        assert_eq!(
            first.fields.get("delivery_state"),
            Some(&text("QUEUED")),
            "wake={wake} recover={recover}"
        );
        assert_eq!(
            first.fields.get("outcome"),
            Some(&text("retried")),
            "wake={wake} recover={recover}"
        );
        assert_eq!(
            retry_count(&rig, &first),
            1,
            "wake={wake} recover={recover}"
        );
        // The death while sending marks the next turn with the dead
        // attempt's id; nothing is left behind a hold or an owner.
        let mark = match first.fields.get("route_may_have_sent") {
            Some(JsonValue::String(mark)) if !mark.is_empty() => mark.clone(),
            other => panic!("missing may-have-sent mark: {other:?}"),
        };
        assert!(
            !first.fields.contains_key("route_pending_attempt_id"),
            "wake={wake} recover={recover}"
        );
        assert!(
            !first.fields.contains_key("route_run_id"),
            "wake={wake} recover={recover}"
        );
        // The seat is free at once: the claim is retired, the run row is
        // gone, the journal keeps its evidence but is settled.
        let store = rig.state_inputs().state.project_store(P).unwrap();
        let scope = store
            .get("recovery_work_scope", &format!("{P}/{W}/{RECOVERED_RUN}"))
            .unwrap()
            .unwrap();
        assert_eq!(
            scope.fields.get("activeAttemptId"),
            Some(&JsonValue::Null),
            "wake={wake} recover={recover}"
        );
        let claim = store
            .get("recovery_dispatch_claims", &mark)
            .unwrap()
            .unwrap();
        assert_eq!(
            claim.fields.get("status"),
            Some(&text("retired")),
            "wake={wake} recover={recover}"
        );
        let journal = store
            .get("tasks_messages_recovery", &format!("dispatch:{mark}"))
            .unwrap()
            .unwrap();
        assert_eq!(
            journal.fields.get("send_state"),
            Some(&text("sending")),
            "wake={wake} recover={recover}"
        );
        assert_eq!(
            journal.fields.get("settled"),
            Some(&JsonValue::Bool(true)),
            "wake={wake} recover={recover}"
        );
        let turn = match first.fields.get("route_turn_id") {
            Some(JsonValue::String(turn)) => turn.clone(),
            other => panic!("missing route turn fence: {other:?}"),
        };
        assert!(
            store.get("message-route-runs", &turn).unwrap().is_none(),
            "wake={wake} recover={recover}"
        );
        let run = store.get("runs", RECOVERED_RUN).unwrap().unwrap();
        assert_eq!(
            run.fields.get("status"),
            Some(&text("queued")),
            "wake={wake} recover={recover}"
        );
        drop(exited_host);
        // A second round changes nothing: the message waits for its next
        // try, and the leader hears nothing (no take limit reached).
        route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
        assert_eq!(
            message_row(&rig, &row.id).version,
            first.version,
            "wake={wake} recover={recover}"
        );
        assert!(
            stop_notices(&rig).is_empty(),
            "wake={wake} recover={recover}"
        );
        // The next message is not blocked while this one waits; with and
        // without `session recover` the requeued first message, being
        // older, runs anew first and answers.
        let second = second_message(&rig);
        if recover {
            let out = crate::harness::ext::run_wefton(
                rig.data_dir(),
                &["session", "recover", "--project", P],
            );
            assert!(
                out.status.success(),
                "{} {}",
                out.stdout_str(),
                out.stderr_str()
            );
        }
        rig.handles().run_host(&host_request(W, P, ME)).unwrap();
        assert_eq!(
            message_row(&rig, &row.id).fields.get("delivery_state"),
            Some(&text("ACKNOWLEDGED")),
            "wake={wake} recover={recover}"
        );
        // The new turn's text said an earlier try may have reached the
        // agent; the next message's turn hears nothing of it.
        let prompts = Runtime(rig.data_dir().to_path_buf())
            .script()
            .lock()
            .unwrap()
            .prompts
            .clone();
        assert_eq!(
            prompts
                .iter()
                .filter(|prompt| prompt.contains("may have reached the agent"))
                .count(),
            1,
            "wake={wake} recover={recover}: {prompts:?}"
        );
        rig.handles().run_host(&host_request(W, P, ME)).unwrap();
        assert_eq!(
            message_row(&rig, &second).fields.get("delivery_state"),
            Some(&text("ACKNOWLEDGED")),
            "wake={wake} recover={recover}"
        );
        // The killed try never reached the vendor; the new turn went once,
        // and so did the next message.
        assert_eq!(vendor_calls(&rig, &row.id), 1);
        assert_eq!(vendor_calls(&rig, &second), 1);
        assert!(
            stop_notices(&rig).is_empty(),
            "wake={wake} recover={recover}"
        );
    }
}

/// A kill at each step of a send: before the attempt is written
/// (`routed`), after it (`intent`), while it is unknown whether the vendor
/// got it (`sending`), after the vendor got it (`turn`), after the first
/// output (`output`), and after the reply is stored (`reply`). Every killed
/// message runs anew once and answers (proof settles the last one); how
/// often the vendor was handed the killed message, and whether the next
/// turn is marked that an earlier try may have reached the agent.
#[cfg(feature = "test-runtime")]
const SEND_POINTS: [(&str, usize, bool); 6] = [
    ("routed", 1, false),
    ("intent", 1, false),
    ("sending", 1, true),
    ("turn", 2, true),
    ("output", 2, true),
    ("reply", 1, false),
];

#[cfg(feature = "test-runtime")]
fn assert_retry_warning(script: &Shared, id: &str, marked: bool, point: &str) {
    let script = script.lock().unwrap();
    let warnings: Vec<_> = script
        .sent_to
        .iter()
        .zip(&script.prompts)
        .filter(|(message, _)| message.as_str() == id)
        .map(|(_, prompt)| prompt.matches("may have reached the agent").count())
        .collect();
    assert_eq!(
        warnings,
        if point == "reply" {
            vec![]
        } else {
            vec![usize::from(marked)]
        },
        "{point}: wrong warning in retry prompt for {id}"
    );
}

#[cfg(feature = "test-runtime")]
fn assert_limit_shape(rig: &Prod, id: &str, point: &str) {
    let first = message_row(rig, id);
    assert_eq!(first.fields["delivery_state"], text("FAILED"), "{point}");
    let row = request_row(rig, id);
    assert_eq!(
        row.stop,
        Some(wefton_contracts::request::Stop::NoProgress),
        "{point}"
    );
    assert_eq!(row.tries, 4);
    assert_eq!(row.starts.len(), 5);
    assert_eq!(first.fields["outcome"], text(&row.cause));
    assert_eq!(
        first.fields.contains_key("route_may_have_sent"),
        point != "intent"
    );
    assert!(!first.fields.contains_key("route_pending_attempt_id"));
}

/// The initial death and all four retries retain possible-send evidence.
/// There is one notice, and the next message is free to run.
#[cfg(feature = "test-runtime")]
#[test]
fn nopin_take_limit_four_retries_stop_once() {
    for (point, vendor_answered, _) in SEND_POINTS {
        if matches!(point, "routed" | "reply") {
            continue;
        }
        let (rig, script) = rig();
        rig.ensure_effect_authorization();
        route_policy(&rig);
        task_message(&rig);
        let mut id = String::new();
        for take in 1..=5u64 {
            let (row, child) = crash_route_host(&rig, point, false);
            id = row.id.clone();
            drop(child);
            route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
            if take < 5 {
                retry_when_due(&rig, &id);
            }
            let message = message_row(&rig, &id);
            let end = if take < 5 { "QUEUED" } else { "FAILED" };
            assert_eq!(
                message.fields.get("delivery_state"),
                Some(&text(end)),
                "{point} take {take}"
            );
            assert_eq!(
                retry_count(&rig, &message),
                take.min(4),
                "{point} take {take}"
            );
            assert_eq!(
                stop_notices(&rig).len(),
                usize::from(take == 5),
                "{point} take {take}"
            );
        }
        assert_limit_shape(&rig, &id, point);
        let notices = stop_notices(&rig);
        assert_eq!(notices.len(), 1, "{point}");
        let retry = format!("wefton message retry {id}");
        for fragment in [
            id.as_str(),
            retry.as_str(),
            "4 tries",
            request_row(&rig, &id).cause.as_str(),
        ] {
            assert!(
                notices[0].text.contains(fragment),
                "{point}: missing {fragment} in {}",
                notices[0].text
            );
        }
        // Each take died the same way: the answered try in the matrix
        // above calls the vendor once, so every dead take here called it
        // that often minus the answer.
        assert_eq!(
            vendor_calls(&rig, &id),
            (vendor_answered - 1) * 5,
            "{point}"
        );
        // The next message runs while this one has ended.
        let second = second_message(&rig);
        for _ in 0..2 {
            if message_row(&rig, &second).fields.get("delivery_state")
                == Some(&text("ACKNOWLEDGED"))
            {
                break;
            }
            rig.handles().run_host(&host_request(W, P, ME)).unwrap();
        }
        assert_eq!(
            message_row(&rig, &second).fields.get("delivery_state"),
            Some(&text("ACKNOWLEDGED")),
            "{point}"
        );
        assert_eq!(
            message_row(&rig, &id).fields.get("delivery_state"),
            Some(&text("FAILED")),
            "{point}"
        );
        assert_eq!(vendor_calls(&rig, &second), 1, "{point}");
        assert_eq!(stop_notices(&rig).len(), 1, "{point}");
        // The two commands from the notice both work. Settle drops the
        // message; retry sends it again, still exactly once more.
        if point == "sending" || point == "output" {
            let out = crate::harness::ext::run_wefton(
                rig.data_dir(),
                &[
                    "message",
                    "settle",
                    &id,
                    "--outcome",
                    "dropped",
                    "--actor",
                    ME,
                ],
            );
            assert!(
                out.status.success(),
                "{point}: {} {}",
                out.stdout_str(),
                out.stderr_str()
            );
            assert_eq!(
                message_row(&rig, &id).fields.get("delivery_state"),
                Some(&text("WITHDRAWN")),
                "{point}"
            );
        } else {
            let before = vendor_calls(&rig, &id);
            let out = crate::harness::ext::run_wefton(
                rig.data_dir(),
                &["message", "retry", &id, "--actor", ME],
            );
            assert!(
                out.status.success(),
                "{point}: {} {}",
                out.stdout_str(),
                out.stderr_str()
            );
            rig.handles().run_host(&host_request(W, P, ME)).unwrap();
            assert_eq!(
                message_row(&rig, &id).fields.get("delivery_state"),
                Some(&text("ACKNOWLEDGED")),
                "{point}"
            );
            assert_eq!(vendor_calls(&rig, &id), before + 1, "{point}");
            assert_retry_warning(&script, &id, point != "intent", point);
        }
    }
}

/// The runner's round requeues the dead take; the message runs anew once
/// and answers, and the next message is taken after.
#[cfg(feature = "test-runtime")]
#[test]
fn nopin_takeover_runner_round() {
    for (point, vendor_first, marked) in SEND_POINTS {
        let (rig, script) = rig();
        rig.ensure_effect_authorization();
        route_policy(&rig);
        task_message(&rig);
        let (row, child) = crash_route_host(&rig, point, false);
        drop(child);
        route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
        if !matches!(point, "reply" | "routed") {
            retry_when_due(&rig, &row.id);
        }
        // Proof settles the reply point as done; every other point waits
        // queued for its next try, marked after a death during or after
        // sending, and the leader hears nothing.
        let recovered = if point == "reply" {
            "ACKNOWLEDGED"
        } else {
            "QUEUED"
        };
        assert_eq!(
            message_row(&rig, &row.id).fields.get("delivery_state"),
            Some(&text(recovered)),
            "{point}"
        );
        let first = message_row(&rig, &row.id);
        assert_eq!(
            matches!(first.fields.get("route_may_have_sent"), Some(JsonValue::String(mark)) if !mark.is_empty()),
            marked,
            "{point}"
        );
        assert_eq!(
            retry_count(&rig, &first),
            u64::from(!matches!(point, "routed" | "reply")),
            "{point}"
        );
        assert!(stop_notices(&rig).is_empty(), "{point}");
        let second = second_message(&rig);
        for _ in 0..2 {
            let first_done = message_row(&rig, &row.id).fields.get("delivery_state")
                == Some(&text("ACKNOWLEDGED"));
            let second_done = message_row(&rig, &second).fields.get("delivery_state")
                == Some(&text("ACKNOWLEDGED"));
            if first_done && second_done {
                break;
            }
            rig.handles().run_host(&host_request(W, P, ME)).unwrap();
        }
        assert_eq!(
            message_row(&rig, &second).fields.get("delivery_state"),
            Some(&text("ACKNOWLEDGED")),
            "{point}"
        );
        assert_eq!(
            message_row(&rig, &row.id).fields.get("delivery_state"),
            Some(&text("ACKNOWLEDGED")),
            "{point}"
        );
        assert_eq!(vendor_calls(&rig, &row.id), vendor_first, "{point}");
        assert_retry_warning(&script, &row.id, marked, point);
        assert_eq!(vendor_calls(&rig, &second), 1, "{point}");
        assert!(stop_notices(&rig).is_empty(), "{point}");
    }
}

/// A `session run` recovers the dead take and runs the message anew.
#[cfg(feature = "test-runtime")]
#[test]
fn nopin_takeover_session_run() {
    for (point, vendor_first, marked) in SEND_POINTS {
        let (rig, script) = rig();
        rig.ensure_effect_authorization();
        route_policy(&rig);
        task_message(&rig);
        let (row, child) = crash_route_host(&rig, point, false);
        drop(child);
        let second = second_message(&rig);
        rig.handles().run_host(&host_request(W, P, ME)).unwrap();
        // A dead send waits for its own due time. An unrelated message
        // may run while it waits, and the proof point never runs again.
        if !matches!(point, "routed" | "reply") {
            retry_when_due(&rig, &row.id);
            rig.handles().run_host(&host_request(W, P, ME)).unwrap();
        }
        assert_eq!(
            message_row(&rig, &row.id).fields.get("delivery_state"),
            Some(&text("ACKNOWLEDGED")),
            "{point}"
        );
        if message_row(&rig, &second).fields.get("delivery_state") != Some(&text("ACKNOWLEDGED")) {
            rig.handles().run_host(&host_request(W, P, ME)).unwrap();
        }
        assert_eq!(
            message_row(&rig, &second).fields.get("delivery_state"),
            Some(&text("ACKNOWLEDGED")),
            "{point}"
        );
        let first = message_row(&rig, &row.id);
        assert!(!first.fields.contains_key("route_may_have_sent"), "{point}");
        assert_eq!(
            retry_count(&rig, &first),
            u64::from(!matches!(point, "routed" | "reply")),
            "{point}"
        );
        assert_retry_warning(&script, &row.id, marked, point);
        assert_eq!(vendor_calls(&rig, &row.id), vendor_first, "{point}");
        assert_eq!(vendor_calls(&rig, &second), 1, "{point}");
        assert!(stop_notices(&rig).is_empty(), "{point}");
        // The runner agrees with the session: nothing is left to recover.
        let version = message_row(&rig, &row.id).version;
        route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
        assert_eq!(message_row(&rig, &row.id).version, version, "{point}");
    }
}

/// An `agent ask` binds and runs while the dead take runs anew beside it.
#[cfg(feature = "test-runtime")]
#[test]
fn nopin_takeover_agent_ask() {
    for (point, vendor_first, marked) in SEND_POINTS {
        let (rig, script) = rig();
        rig.ensure_effect_authorization();
        route_policy(&rig);
        task_message(&rig);
        let (row, child) = crash_route_host(&rig, point, false);
        drop(child);
        // The named ask can open a model-bound conversation of its own.
        // Retried messages still resume their original runtime ID.
        let out = crate::harness::ext::run_wefton(
            rig.data_dir(),
            &[
                "agent",
                "ask",
                "--project",
                P,
                "--actor",
                ME,
                "--agent",
                W,
                "--from",
                L,
                "--task",
                TASK,
                "--task-text",
                "Check the task",
                "--request-id",
                &format!("ask-{point}"),
                "--model",
                "gpt-5.6-terra",
            ],
        );
        assert!(
            out.status.success(),
            "{point}: {} {}",
            out.stdout_str(),
            out.stderr_str()
        );
        let store = rig.state_inputs().state.project_store(P).unwrap();
        // An ask may only enqueue. The first host in that case also
        // recovers the dead owner, before the retry clock can advance.
        for _ in 0..3 {
            if request_row(&rig, &row.id).state == wefton_contracts::request::State::Waits {
                retry_when_due(&rig, &row.id);
            }
            let first_done = message_row(&rig, &row.id).fields.get("delivery_state")
                == Some(&text("ACKNOWLEDGED"));
            let asked_done = store
                .list("messages", &|candidate| {
                    candidate.fields.get("to") == Some(&text(W)) && candidate.id != row.id
                })
                .unwrap()
                .iter()
                .all(|candidate| {
                    candidate.fields.get("delivery_state") == Some(&text("ACKNOWLEDGED"))
                });
            if first_done && asked_done {
                break;
            }
            rig.handles().run_host(&host_request(W, P, ME)).unwrap();
        }
        assert_eq!(
            message_row(&rig, &row.id).fields.get("delivery_state"),
            Some(&text("ACKNOWLEDGED")),
            "{point}"
        );
        let first = message_row(&rig, &row.id);
        assert!(!first.fields.contains_key("route_may_have_sent"), "{point}");
        assert_eq!(
            retry_count(&rig, &first),
            u64::from(!matches!(point, "routed" | "reply")),
            "{point}"
        );
        assert_retry_warning(&script, &row.id, marked, point);
        assert_eq!(vendor_calls(&rig, &row.id), vendor_first, "{point}");
        assert!(stop_notices(&rig).is_empty(), "{point}");
        // The ask's own message ran.
        let asked_messages = store
            .list("messages", &|candidate| {
                candidate.fields.get("to") == Some(&text(W)) && candidate.id != row.id
            })
            .unwrap();
        assert_eq!(asked_messages.len(), 1, "{point}");
        assert_eq!(
            asked_messages[0].fields.get("delivery_state"),
            Some(&text("ACKNOWLEDGED")),
            "{point}"
        );
        assert_eq!(vendor_calls(&rig, &asked_messages[0].id), 1, "{point}");
    }
}

/// Two recoveries at once never start two turns for one message: one
/// requeues the dead take, the other finds nothing left to do.
#[cfg(feature = "test-runtime")]
#[test]
fn nopin_concurrent_recoveries_start_one_turn() {
    let (rig, _) = rig();
    rig.ensure_effect_authorization();
    route_policy(&rig);
    task_message(&rig);
    let (row, child) = crash_route_host(&rig, "routed", false);
    drop(child);
    // Runner registration admits one round. Session recover also
    // competes directly for the same route through the project lock.
    let spawn = |args: &[&str]| {
        let mut command = crate::harness::ext::wefton_command();
        command
            .args(args)
            .args(["--project", P, "--data-dir"])
            .arg(rig.data_dir())
            .stderr(std::process::Stdio::piped());
        RouteChild(command.spawn().unwrap())
    };
    let commands: [&[&str]; 3] = [
        &["runner", "run", "--once", "--paused", "--actor", ME],
        &["runner", "run", "--once", "--paused", "--actor", ME],
        &["session", "recover"],
    ];
    let children = commands.map(spawn);
    for (args, mut child) in commands.into_iter().zip(children) {
        use std::io::Read as _;
        let until = Instant::now() + Duration::from_secs(30);
        let status = loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < until, "{args:?} did not exit");
            std::thread::sleep(Duration::from_millis(20));
        };
        let mut stderr = String::new();
        child
            .0
            .stderr
            .take()
            .unwrap()
            .take(8192)
            .read_to_string(&mut stderr)
            .unwrap();
        assert!(
            status.success() || (args[0] == "runner" && stderr.contains("runner_already_running")),
            "{args:?}: {stderr}",
        );
    }
    let store = rig.state_inputs().state.project_store(P).unwrap();
    let first = message_row(&rig, &row.id);
    assert_eq!(first.fields.get("delivery_state"), Some(&text("QUEUED")));
    assert_eq!(first.version, row.version + 1);
    assert_eq!(retry_count(&rig, &first), 0);
    assert_eq!(wake_failure_count(store, &row.id), Some(1));
    assert!(stop_notices(&rig).is_empty());
    // One take answers, and the vendor hears the message exactly once:
    // no second turn started for it.
    rig.run_host(&host_request(W, P, ME)).unwrap();
    assert_eq!(
        message_row(&rig, &row.id).fields.get("delivery_state"),
        Some(&text("ACKNOWLEDGED"))
    );
    assert_eq!(vendor_calls(&rig, &row.id), 1);
    assert_eq!(wake_failure_count(store, &row.id), None);
    let receipts = store
        .list("settled-replies", &|r| {
            r.fields.get("message_id") == Some(&text(&row.id))
        })
        .unwrap();
    assert_eq!(receipts.len(), 1);
}

/// A restart of the whole runner in the middle of a turn: the runner is
/// stopped and started again while the turn is in flight, and afterwards
/// the work goes on without anybody — no recover, retry or settle.
#[cfg(feature = "test-runtime")]
#[test]
fn nopin_runner_restart_mid_turn_goes_on() {
    let (rig, _) = rig();
    rig.ensure_effect_authorization();
    route_policy(&rig);
    task_message(&rig);
    let (row, mut child) = start_paused_route_host(&rig, "sending", false);
    // The turn is genuinely in flight: start the runner and restart it
    // around the turn, then let the turn die.
    route_runner_command(&rig, &["runner", "start", "--paused", "--interval", "1"]);
    route_runner_command(&rig, &["runner", "stop"]);
    route_runner_command(&rig, &["runner", "start", "--paused", "--interval", "1"]);
    kill_paused_route_host(&rig, &mut child);
    // Nobody drives recovery: the restarted runner's own rounds requeue
    // the dead take, marked for its next turn.
    let store = rig.state_inputs().state.project_store(P).unwrap();
    let started = Instant::now();
    loop {
        let state = message_row(&rig, &row.id);
        if state.fields.get("delivery_state") == Some(&text("FAILED")) {
            assert_eq!(retry_count(&rig, &state), 1);
            assert!(
                matches!(state.fields.get("route_may_have_sent"), Some(JsonValue::String(mark)) if !mark.is_empty())
            );
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the restarted runner left the dead take routed: {:?} (version {})",
            state.fields.get("delivery_state"),
            state.version
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    // The fixture is private to this test and only the start above can give
    // this project a daemon. Verify the PID before asking that runner to stop.
    let control = store.get("runner-control", P).unwrap().unwrap();
    assert!(
        matches!(control.fields.get("holder_pid"), Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(pid))) if *pid > 1)
    );
    route_runner_command(&rig, &["runner", "stop"]);
    drop(child);
    retry_when_due(&rig, &row.id);
    // The agent's ordinary next session — not a repair step — runs the
    // message anew: told about the earlier try, it answers.
    rig.handles().run_host(&host_request(W, P, ME)).unwrap();
    assert_eq!(
        message_row(&rig, &row.id).fields.get("delivery_state"),
        Some(&text("ACKNOWLEDGED"))
    );
    let prompts = Runtime(rig.data_dir().to_path_buf())
        .script()
        .lock()
        .unwrap()
        .prompts
        .clone();
    assert_eq!(
        prompts
            .iter()
            .filter(|prompt| prompt.contains("may have reached the agent"))
            .count(),
        1,
        "{prompts:?}"
    );
    assert_eq!(vendor_calls(&rig, &row.id), 1);
    assert!(stop_notices(&rig).is_empty());
}

#[cfg(feature = "test-runtime")]
#[test]
fn nopin_review_accepted_warning() {
    let (rig, script) = rig();
    rig.ensure_effect_authorization();
    route_policy(&rig);
    task_message(&rig);
    let (row, child) = crash_route_host(&rig, "turn", false);
    drop(child);
    let out =
        crate::harness::ext::run_wefton(rig.data_dir(), &["session", "recover", "--project", P]);
    assert!(out.status.success(), "{}", out.stderr_str());
    retry_when_due(&rig, &row.id);
    assert_eq!(
        message_row(&rig, &row.id).fields.get("delivery_state"),
        Some(&text("QUEUED"))
    );
    rig.run_host(&host_request(W, P, ME)).unwrap();
    assert_retry_warning(&script, &row.id, true, "turn");
}

#[cfg(feature = "test-runtime")]
#[test]
fn nopin_review_seat_atomicity() {
    for has_current_turn in [true, false] {
        assert_seat_released_with_route(has_current_turn);
    }
}

#[cfg(feature = "test-runtime")]
fn assert_seat_released_with_route(has_current_turn: bool) {
    let (rig, _) = rig();
    rig.ensure_effect_authorization();
    route_policy(&rig);
    task_message(&rig);
    let (row, child) = crash_route_host(&rig, "sending", false);
    let pid = child.0.id();
    drop(child);
    let state = rig.state_inputs().state.clone();
    let store = state.project_store(P).unwrap();
    store
        .update("agents", W, None, &mut |agent| {
            agent.fields.insert("status".into(), text("BUSY"));
            if has_current_turn {
                agent.fields.insert(
                    "currentTurn".into(),
                    JsonValue::Object([("messageId".into(), text(&row.id))].into()),
                );
            } else {
                agent.fields.remove("currentTurn");
            }
            Ok(Some(agent.clone()))
        })
        .unwrap();
    seed_dead_wake(store, &row, pid);
    let out =
        crate::harness::ext::run_wefton(rig.data_dir(), &["session", "recover", "--project", P]);
    assert!(out.status.success(), "{}", out.stderr_str());
    assert_eq!(
        message_row(&rig, &row.id).fields.get("delivery_state"),
        Some(&text("FAILED"))
    );
    let agent = store.get("agents", W).unwrap().unwrap();
    assert_eq!(
        agent.fields.get("status"),
        Some(&text("IDLE")),
        "seat was not released with requeue (currentTurn={has_current_turn})"
    );
    assert!(!agent.fields.contains_key("currentTurn"));
    assert!(
        store
            .get("runner-running", &format!("{P}:{W}"))
            .unwrap()
            .is_none()
    );
}

#[cfg(feature = "test-runtime")]
fn seed_dead_wake(
    store: &dyn wefton_state_ports::store::StorePort,
    row: &wefton_state_ports::store::StoredRecord,
    pid: u32,
) {
    use wefton_foundation::core_error::JsonNumber;
    assert!(pid > 1);
    store
        .insert(
            "runner-running",
            &InsertRecord {
                id: format!("{P}:{W}"),
                fields: [
                    ("project_id".into(), text(P)),
                    ("agent_id".into(), text(W)),
                    ("message_id".into(), text(&row.id)),
                    ("run_id".into(), row.fields["route_run_id"].clone()),
                    (
                        "pid".into(),
                        JsonValue::Number(JsonNumber::Unsigned(pid.into())),
                    ),
                    (
                        "process_started_at".into(),
                        JsonValue::Number(JsonNumber::Unsigned(1)),
                    ),
                ]
                .into(),
            },
        )
        .unwrap();
}

#[cfg(feature = "test-runtime")]
#[test]
fn nopin_takeover_ask_run_is_reused_after_wake_cleanup() {
    let (rig, script) = rig();
    rig.ensure_effect_authorization();
    route_policy(&rig);
    route_runner_command(
        &rig,
        &[
            "agent",
            "ask",
            "--agent",
            W,
            "--from",
            L,
            "--task",
            TASK,
            "--task-text",
            "Check the task",
            "--request-id",
            "recovered-ask",
            "--model",
            "gpt-5.6-terra",
        ],
    );
    let (row, child) = crash_route_host(&rig, "sending", false);
    let pid = child.0.id();
    drop(child);
    let store = rig.state_inputs().state.project_store(P).unwrap();
    let Bounded::Complete(runs) = store
        .list_bounded(
            "runs",
            &|run| run.fields.get("requestMessageId") == Some(&text(&row.id)),
            1,
            1_000,
        )
        .unwrap()
    else {
        panic!("ask run lookup exceeded the fixture limit");
    };
    let [original] = runs.as_slice() else {
        panic!("expected a single ask run: {runs:?}");
    };
    assert_ne!(
        original.id, RECOVERED_RUN,
        "the fixture created its own run"
    );
    let out =
        crate::harness::ext::run_wefton(rig.data_dir(), &["session", "recover", "--project", P]);
    assert!(out.status.success(), "{}", out.stderr_str());
    let run = || store.get("runs", &original.id).unwrap().unwrap();
    assert_eq!(run().fields.get("status"), Some(&text("interrupted")));
    retry_when_due(&rig, &row.id);
    assert_eq!(run().fields.get("status"), Some(&text("queued")));

    // Reproduce cleanup seeing a dead wake after the route already returned
    // its run. This step must leave the ask eligible for another session.
    seed_dead_wake(store, &row, pid);
    route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
    assert_eq!(run().fields.get("status"), Some(&text("queued")));

    let JsonValue::String(run_id) = &original.fields["runId"] else {
        panic!("ask run has no logical id: {original:?}");
    };
    let mut request = host_request(W, P, ME);
    request.run_id = Some(run_id.clone());
    rig.run_host(&request).unwrap();
    let message_ids = JsonValue::Array(vec![text(&row.id)]);
    let completed = store
        .list_bounded(
            wefton_feature_ports::launch_judge::RUN_RECORDS,
            &|record| {
                record.fields.get("runId") == Some(&text(run_id))
                    && record.fields.get("requestMessageIds") == Some(&message_ids)
                    && record.fields.get("result") == Some(&text("completed"))
            },
            1,
            100_000,
        )
        .unwrap();
    assert!(matches!(completed, Bounded::Complete(rows) if rows.len() == 1));
    assert_eq!(
        message_row(&rig, &row.id).fields.get("delivery_state"),
        Some(&text("ACKNOWLEDGED"))
    );
    assert_retry_warning(&script, &row.id, true, "sending");
}

#[cfg(feature = "test-runtime")]
#[test]
fn nopin_takeover_warning_survives_a_later_routed_death() {
    let (rig, script) = rig();
    rig.ensure_effect_authorization();
    route_policy(&rig);
    task_message(&rig);
    let first = kill_route_host(&rig, "sending", false);
    route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
    retry_when_due(&rig, &first.id);
    let marked = message_row(&rig, &first.id);
    assert!(marked.fields.contains_key("route_may_have_sent"));

    let second = kill_route_host(&rig, "routed", false);
    assert_eq!(first.id, second.id);
    route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
    let queued = message_row(&rig, &first.id);
    assert_eq!(
        queued.fields.get("route_may_have_sent"),
        marked.fields.get("route_may_have_sent")
    );
    assert_eq!(retry_count(&rig, &queued), 1);

    // Admission can give the route back without starting another send.
    // This replaces its outcome while the old send still owns a budget slot.
    let actor = format!("agent:{W}");
    rig.handles()
        .advance_delivery(
            &first.id,
            &actor,
            wefton_contracts::proto_vocab::DeliveryState::Routed,
            None,
        )
        .unwrap();
    rig.handles().release_route(&first.id, &actor).unwrap();
    assert_eq!(
        message_row(&rig, &first.id).fields.get("outcome"),
        Some(&text("route_released"))
    );

    rig.run_host(&host_request(W, P, ME)).unwrap();
    assert_retry_warning(&script, &first.id, true, "routed");
    let ended = message_row(&rig, &first.id);
    assert_eq!(
        ended.fields.get("delivery_state"),
        Some(&text("ACKNOWLEDGED"))
    );
    assert!(!ended.fields.contains_key("route_may_have_sent"));
}

#[cfg(feature = "test-runtime")]
#[test]
fn nopin_review_quota_hold_costs_no_take() {
    use wefton_usage::runtime_holds::{HoldKey, HoldKind, RuntimeHold};
    let (rig, _) = rig();
    rig.ensure_effect_authorization();
    route_policy(&rig);
    task_message(&rig);
    let (row, child) = crash_route_host(&rig, "routed", false);
    drop(child);
    let state = rig.state_inputs().state.clone();
    let store = state.store();
    let key = HoldKey::new("openai.codex", "default").unwrap();
    let hold = RuntimeHold {
        key,
        set_at: 0,
        reason: "quota".into(),
        kind: HoldKind::Quota { reset_at: None },
        notice_sent: false,
    };
    wefton_usage::runtime_holds::set(store, hold, "system", &mut || Ok(())).unwrap();
    let pool = wefton_contracts::model_ids::SeatPool::from_hold_pool("openai.codex", "default");
    let error =
        wefton_sessions::runtime_pool_holds::admit(store, &pool, 1, &mut || Ok(())).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&text("runtime_quota_held"))
    );
    let out =
        crate::harness::ext::run_wefton(rig.data_dir(), &["session", "recover", "--project", P]);
    assert!(out.status.success(), "{}", out.stderr_str());
    assert_eq!(
        retry_count(&rig, &message_row(&rig, &row.id)),
        0,
        "quota-held route consumed a take"
    );
}

#[cfg(feature = "test-runtime")]
#[test]
fn nopin_message_failure_ends_repeated_admission_deaths() {
    let (rig, _) = rig();
    rig.ensure_effect_authorization();
    route_policy(&rig);
    task_message(&rig);
    let store = rig.state_inputs().state.project_store(P).unwrap();

    let first = kill_route_host(&rig, "routed", false);
    route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
    // A fresh process sees the committed requeue before any new start.
    let requeued = message_row(&rig, &first.id);
    route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
    assert_eq!(message_row(&rig, &first.id).version, requeued.version);
    assert_eq!(wake_failure_count(store, &first.id), Some(1));
    assert_eq!(retry_count(&rig, &message_row(&rig, &first.id)), 0);

    let (second, mut child) = start_paused_route_host(&rig, "routed", false);
    assert_eq!(second.id, first.id);
    let JsonValue::String(run_id) = &second.fields["route_run_id"] else {
        panic!("missing logical run");
    };
    store
        .insert(
            "runs",
            &InsertRecord {
                id: run_id.clone(),
                fields: [
                    ("runId".into(), text(run_id)),
                    ("projectId".into(), text(P)),
                    ("agentId".into(), text(W)),
                    ("status".into(), text("queued")),
                    ("requestMessageId".into(), text(&second.id)),
                ]
                .into(),
            },
        )
        .unwrap();
    kill_paused_route_host(&rig, &mut child);
    drop(child);
    route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
    route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);

    let ended = message_row(&rig, &first.id);
    assert_eq!(ended.fields["delivery_state"], text("FAILED"));
    assert_eq!(ended.fields["outcome"], text("start_failed_repeatedly"));
    assert_eq!(retry_count(&rig, &ended), 0);
    assert_eq!(vendor_calls(&rig, &first.id), 0);
    let run = store.get("runs", run_id).unwrap().unwrap();
    assert_eq!(run.fields["status"], text("interrupted"));
    assert_eq!(run.fields["endReason"], text("start_failed_repeatedly"));
    let status = crate::harness::ext::run_wefton(
        rig.data_dir(),
        &["runner", "status", "--project", P, "--actor", ME, "--json"],
    );
    assert!(status.status.success(), "{}", status.stderr_str());
    assert!(
        status.stdout_str().contains(&format!(
            "message {} (run {run_id}): failed repeatedly",
            first.id
        )),
        "{}",
        status.stdout_str()
    );
    let Bounded::Complete(notices) = store
        .list_bounded(
            "messages",
            &|row| {
                matches!(row.fields.get("body"), Some(JsonValue::Object(body))
                if body.get("kind") == Some(&text("wake_failed"))
                    && body.get("messageId") == Some(&text(&first.id)))
            },
            2,
            1_000,
        )
        .unwrap()
    else {
        panic!("wake-failure notice lookup exceeded its limit");
    };
    let [notice] = notices.as_slice() else {
        panic!("expected one notice for the sender who is also the leader: {notices:?}");
    };
    assert_eq!(notice.fields["to"], text(L));
    let JsonValue::Object(body) = &notice.fields["body"] else {
        unreachable!();
    };
    let JsonValue::String(words) = &body["text"] else {
        unreachable!();
    };
    assert!(words.contains("wefton runner status"));
    assert!(words.contains(&format!("wefton message retry {}", first.id)));
}

#[cfg(feature = "test-runtime")]
#[test]
fn nopin_message_failure_clears_at_intent_after_two_admission_deaths() {
    let (rig, _) = rig();
    rig.ensure_effect_authorization();
    route_policy(&rig);
    route_runner_command(&rig, &["settings", "set", "runner.maxMessageFailures", "3"]);
    task_message(&rig);
    let store = rig.state_inputs().state.project_store(P).unwrap();
    let first = kill_route_host(&rig, "routed", false);
    route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
    let second = kill_route_host(&rig, "routed", false);
    assert_eq!(second.id, first.id);
    route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
    assert_eq!(wake_failure_count(store, &first.id), Some(2));
    assert_eq!(
        message_row(&rig, &first.id).fields["delivery_state"],
        text("QUEUED")
    );

    let (admitted, mut child) = start_paused_route_host(&rig, "intent", false);
    assert_eq!(admitted.id, first.id);
    assert_eq!(wake_failure_count(store, &first.id), None);
    kill_paused_route_host(&rig, &mut child);
    drop(child);
    route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
    retry_when_due(&rig, &first.id);
    rig.run_host(&host_request(W, P, ME)).unwrap();
    assert_eq!(
        message_row(&rig, &first.id).fields["delivery_state"],
        text("ACKNOWLEDGED")
    );
    assert_eq!(wake_failure_count(store, &first.id), None);
    assert_eq!(vendor_calls(&rig, &first.id), 1);
}

#[cfg(feature = "test-runtime")]
#[test]
fn nopin_message_failure_uses_the_dead_routes_machine_end() {
    let (rig, _) = rig();
    rig.ensure_effect_authorization();
    route_policy(&rig);
    task_message(&rig);
    let store = rig.state_inputs().state.project_store(P).unwrap();
    let stopped = kill_route_host(&rig, "routed", false);
    let JsonValue::String(turn) = &stopped.fields["route_turn_id"] else {
        panic!("no dead route turn");
    };
    store
        .update("message-route-runs", turn, None, &mut |run| {
            run.fields.insert("endReason".into(), text("runner_stop"));
            Ok(None)
        })
        .unwrap();
    route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
    assert_eq!(wake_failure_count(store, &stopped.id), None);
    assert_eq!(retry_count(&rig, &message_row(&rig, &stopped.id)), 0);
    let failed = kill_route_host(&rig, "routed", false);
    assert_eq!(failed.id, stopped.id);
    route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
    assert_eq!(wake_failure_count(store, &stopped.id), Some(1));
}

#[cfg(feature = "test-runtime")]
#[test]
fn nopin_rootfail_typed_early_end_is_not_an_admission_death() {
    for class in [
        tc::FailureClass::QuotaExhausted,
        tc::FailureClass::AuthFailed,
        tc::FailureClass::ModelNotFound,
    ] {
        let (rig, script) = rig();
        rig.ensure_effect_authorization();
        route_policy(&rig);
        task_message(&rig);
        let store = rig.state_inputs().state.project_store(P).unwrap();
        store
            .insert(
                "retry-stop",
                &InsertRecord {
                    id: "after-keep".into(),
                    fields: [("armed".into(), JsonValue::Bool(true))].into(),
                },
            )
            .unwrap();
        {
            let mut script = script.lock().unwrap();
            script.early_failure = Some(class);
            script.answer = "kept early answer".into();
        }
        let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            rig.handles().run_host(&host_request(W, P, ME))
        }));
        assert!(
            stopped.is_err(),
            "{class:?}: host did not stop after checkpoint"
        );
        let checkpoints = store.list_page("turn-intents", "", 2).unwrap();
        let [checkpoint] = checkpoints.as_slice() else {
            panic!("{class:?}: expected one early checkpoint");
        };
        let JsonValue::String(message) = &checkpoint.fields["messageId"] else {
            panic!("checkpoint missing its request");
        };
        assert_eq!(checkpoint.fields["early"], JsonValue::Bool(true));
        assert_eq!(
            message_row(&rig, message).fields["delivery_state"],
            text("ROUTED")
        );
        for _ in 0..2 {
            route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
            let row = message_row(&rig, message);
            assert_eq!(wake_failure_count(store, message), None, "{class:?}");
            assert_eq!(retry_count(&rig, &row), 0, "{class:?}");
            assert_ne!(
                row.fields.get("outcome"),
                Some(&text("start_failed_repeatedly"))
            );
            assert_eq!(vendor_calls(&rig, message), 1, "{class:?}");
        }
    }
}

#[cfg(feature = "test-runtime")]
#[test]
fn nopin_rootfail_start_failure_notice_names_the_kept_answer_once() {
    let (rig, script) = rig();
    rig.ensure_effect_authorization();
    route_policy(&rig);
    task_message(&rig);
    {
        let mut script = script.lock().unwrap();
        script.early_failure = Some(tc::FailureClass::QuotaExhausted);
        script.answer = "draft from the earlier quota-held turn".into();
    }
    let error = rig.run_host(&host_request(W, P, ME)).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&text("runtime_quota_held"))
    );
    let state = &rig.state_inputs().state;
    let store = state.project_store(P).unwrap();
    let checkpoints = store.list_page("turn-intents", "", 2).unwrap();
    let [draft] = checkpoints.as_slice() else {
        panic!("expected one kept answer");
    };
    let JsonValue::String(message) = &draft.fields["messageId"] else {
        panic!("checkpoint missing its request");
    };
    let now = u64::try_from(std::time::UNIX_EPOCH.elapsed().unwrap().as_millis()).unwrap();
    let holds = wefton_usage::runtime_holds::peek_all(state.store(), now).unwrap();
    let [hold] = holds.as_slice() else {
        panic!("expected one quota hold: {holds:?}");
    };
    assert!(
        wefton_usage::runtime_holds::clear_after_reading(
            state.store(),
            &hold.key.seat_pool(),
            now + 1,
            &mut || Ok(())
        )
        .unwrap()
    );
    for _ in 0..2 {
        assert_eq!(kill_route_host(&rig, "routed", false).id, *message);
        route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
    }
    route_runner_command(&rig, &["runner", "run", "--once", "--paused"]);
    assert_eq!(
        message_row(&rig, message).fields["outcome"],
        text("start_failed_repeatedly")
    );
    let Bounded::Complete(notices) = store
        .list_bounded(
            "messages",
            &|row| {
                matches!(row.fields.get("body"), Some(JsonValue::Object(body))
            if body.get("kind") == Some(&text("wake_failed"))
                && body.get("messageId") == Some(&text(message)))
            },
            2,
            1_000,
        )
        .unwrap()
    else {
        panic!("wake failure notice lookup exceeded the fixture limit");
    };
    let [notice] = notices.as_slice() else {
        panic!("expected one wake failure notice: {notices:?}");
    };
    let JsonValue::Object(body) = &notice.fields["body"] else {
        panic!("expected notice body");
    };
    let JsonValue::String(words) = &body["text"] else {
        panic!("expected notice text");
    };
    assert_eq!(words.matches(&draft.id).count(), 1, "{words}");
    assert_eq!(vendor_calls(&rig, message), 1);
}

#[cfg(feature = "test-runtime")]
fn wake_failure_count(store: &dyn wefton_state_ports::store::StorePort, id: &str) -> Option<u64> {
    store
        .get("runner-wake-failures", id)
        .unwrap()
        .and_then(|row| match row.fields.get("count") {
            Some(JsonValue::Number(count)) => count.as_u64(),
            _ => None,
        })
}
