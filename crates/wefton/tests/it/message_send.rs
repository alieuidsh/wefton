//! `wefton message send` through the installed program, with the running turn's side played
//! by the product's own delivery code and a transport that accepts or refuses sentences.
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use wefton_contracts::proto_envelope::EnvelopeInput;
use wefton_contracts::steer::{SteerOutcome, SteerRequest, SteerStatus};
use wefton_contracts::turn_contract as tc;
use wefton_execution_ports::transport::{RuntimeOpenRequest, TransportPort};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_sessions::session_command::steer::TurnSteering;

use crate::harness::Prod;

const P: &str = "project_1123456789abcdef0123456789abcdef";
const L: &str = "agent_2123456789abcdef0123456789abcdef";
const W: &str = "agent_3123456789abcdef0123456789abcdef";

struct Tool {
    takes: bool,
    heard: Mutex<Vec<String>>,
}

impl TransportPort for Tool {
    fn open_runtime(&self, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        unreachable!("the test drives no turn")
    }
    fn send_turn(
        &self,
        _: &tc::TurnRequest,
        _: &mut dyn FnMut(tc::TurnEvent),
    ) -> Result<tc::TurnResult, WeftonError> {
        unreachable!("the test drives no turn")
    }
    fn steer(&self, request: &SteerRequest) -> Result<SteerOutcome, WeftonError> {
        self.heard.lock().unwrap().push(request.text.clone());
        if !self.takes {
            return Err(WeftonError {
                code: ErrorCode::Unsupported,
                message: "steering is not supported".into(),
                details: Default::default(),
            });
        }
        Ok(SteerOutcome {
            status: SteerStatus::Accepted,
            turn_id: request.expected_turn_id.clone(),
        })
    }
    fn interrupt(&self, _: &tc::CancellationRequest) -> Result<tc::TurnResult, WeftonError> {
        unreachable!("the test drives no turn")
    }
    fn resume_runtime(&self, _: &str, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        unreachable!("the test drives no turn")
    }
    fn drain(&self, _: &tc::CloseRequest) -> tc::CloseResult {
        unreachable!("the test drives no turn")
    }
}

fn set_turn(rig: &Prod, turn: Option<&str>) {
    let store = rig.state_inputs().state.project_store(P).unwrap();
    store
        .update("agents", W, None, &mut |row| {
            match turn {
                Some(id) => row
                    .fields
                    .insert("runningTurn".into(), JsonValue::String(id.into())),
                None => row.fields.remove("runningTurn"),
            };
            Ok(Some(row.clone()))
        })
        .unwrap();
}

fn turn_request() -> tc::TurnRequest {
    tc::TurnRequest {
        project_id: P.into(),
        agent_id: W.into(),
        message_id: "first".into(),
        turn_id: "t1".into(),
        runtime_session_id: "s1".into(),
        context_policy: wefton_contracts::proto_vocab::ContextPolicy::Continue,
        effort: None,
        text: "work".into(),
        prompt_member_ids: Vec::new(),
        timeouts: tc::TurnTimeouts {
            idle_ms: 1000,
            tool_ms: 1000,
            total_ms: 60_000,
            first_event_ms: 1000,
        },
        deadline: tc::TurnDeadline {
            expires_at: std::time::Instant::now() + Duration::from_secs(60),
            cleanup_budget: Duration::from_secs(1),
        },
        cancellation_ref: "c".into(),
    }
}

fn rig() -> Prod {
    let rig = Prod::new();
    rig.seed_project(P);
    rig.seed_message_agents(P, L, W);
    rig.state_inputs()
        .state
        .project_store(P)
        .unwrap()
        .update("agents", L, None, &mut |row| {
            row.fields
                .insert("role".into(), JsonValue::String("leader".into()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let out = rig.run_cli(&[
        "leader",
        "acquire",
        "--project",
        P,
        "--agent",
        L,
        "--actor",
        "human:me",
    ]);
    assert!(out.status.success(), "{}", out.stderr_str());
    rig
}

fn send<'a>(rig: &Prod, to: &'a str, actor: &'a str, text: &'a str) -> (bool, String, String) {
    send_for_task(rig, to, actor, text, None)
}

fn send_for_task(
    rig: &Prod,
    to: &str,
    actor: &str,
    text: &str,
    task: Option<&str>,
) -> (bool, String, String) {
    let mut args = vec![
        "message",
        "send",
        to,
        text,
        "--project",
        P,
        "--actor",
        actor,
        "--wait",
        "3",
        "--json",
    ];
    if let Some(task) = task {
        args.extend(["--task", task]);
    }
    let out = rig.run_cli(&args);
    (
        out.status.success(),
        out.stdout_str().to_string(),
        out.stderr_str().to_string(),
    )
}

fn answer(stdout: &str) -> serde_json::Value {
    serde_json::from_str(stdout.trim()).unwrap_or_else(|_| panic!("not JSON: {stdout}"))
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

/// Plays the running turn's side until `done`.
fn during_a_turn(rig: &Prod, tool: &Tool, done: &AtomicBool, at_least: usize) {
    let turn = turn_request();
    play_turn(rig, tool, done, at_least, &turn);
}

fn play_turn(rig: &Prod, tool: &Tool, done: &AtomicBool, at_least: usize, turn: &tc::TurnRequest) {
    let handles = rig.handles();
    let mut steering = TurnSteering::new(
        rig.state_inputs().state.project_store(P).unwrap(),
        handles.as_ref(),
        tool,
        turn,
        rig.execution_inputs().clock.as_ref(),
    );
    let mut looks = 0;
    let deadline = std::time::Instant::now() + Duration::from_secs(120);
    while looks < at_least
        || (at_least == 0 && !done.load(Ordering::Acquire) && std::time::Instant::now() < deadline)
    {
        looks += 1;
        steering.look();
        std::thread::sleep(Duration::from_millis(20));
    }
    steering.finish(true);
}

#[test]
fn livesmall_message_send_to_running_reviewer_of_reported_task() {
    let rig = rig();
    const TASK: &str = "task_reviewed";
    const REVIEW: &str = "msg_review_request";
    let state = rig.state_inputs().state.clone();
    let store = state.project_store(P).unwrap();
    let text = |value: &str| JsonValue::String(value.into());
    let revision = JsonValue::Number(JsonNumber::Unsigned(1));
    let insert = |collection, id: &str, fields: Vec<(&str, JsonValue)>| {
        store
            .insert(
                collection,
                &wefton_state_ports::store::InsertRecord {
                    id: id.into(),
                    fields: fields
                        .into_iter()
                        .map(|(key, value)| (key.into(), value))
                        .collect(),
                },
            )
            .unwrap();
    };
    insert(
        "tasks",
        TASK,
        vec![
            ("projectId", text(P)),
            ("state", text("REPORTED")),
            ("assignee", text(W)),
            ("reportRevision", revision.clone()),
        ],
    );
    // A holder word for a REPORTED task reopens it (late words hold
    // the merge); back to REPORTED afterwards for the reviewer flow.
    let (ok, out, err) = send_for_task(&rig, W, "human:me", "worker message", Some(TASK));
    let first = answer(&out);
    assert!(
        ok && first["reopened"] == true,
        "a holder word reopens its REPORTED task: {out}{err}"
    );
    store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.insert("state".into(), text("REPORTED"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    // The reopening word is spent: withdraw it so the review turn below
    // hears only its own sentence.
    let first_id = first["messageId"].as_str().expect("first message id");
    store
        .update("messages", first_id, None, &mut |row| {
            row.fields
                .insert("delivery_state".into(), text("WITHDRAWN"));
            Ok(Some(row.clone()))
        })
        .unwrap();

    // Use the same seat for the next command, now as the assigned reviewer of
    // another worker's report.
    store
        .update("agents", W, None, &mut |row| {
            row.fields.insert("role".into(), text("reviewer"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    store
        .update("tasks", TASK, None, &mut |row| {
            row.fields.extend([
                ("assignee".into(), text("agent_reporter")),
                ("reviewerAgentId".into(), text(W)),
                ("reviewRequestMessageId".into(), text(REVIEW)),
            ]);
            Ok(Some(row.clone()))
        })
        .unwrap();
    insert(
        "messages",
        REVIEW,
        vec![
            ("project_id", text(P)),
            ("task_id", text(TASK)),
            ("to", text(W)),
            ("message_id", text(REVIEW)),
            ("delivery_state", text("ROUTED")),
            (
                "body",
                JsonValue::Object(
                    [
                        ("kind".into(), text("review_request")),
                        ("taskId".into(), text(TASK)),
                        ("reportRevision".into(), revision),
                    ]
                    .into(),
                ),
            ),
        ],
    );
    let (ok, out, err) = send_for_task(&rig, W, "human:me", "idle review", Some(TASK));
    assert!(
        !ok && format!("{out}{err}").contains("already REPORTED"),
        "{out}{err}"
    );
    let mut turn = turn_request();
    turn.message_id = REVIEW.into();
    let tool = Tool {
        takes: true,
        heard: Mutex::new(Vec::new()),
    };
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| play_turn(&rig, &tool, &done, 0, &turn));
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while !store
            .get("agents", W)
            .unwrap()
            .unwrap()
            .fields
            .contains_key("runningTurn")
        {
            assert!(
                std::time::Instant::now() < deadline,
                "review turn did not start"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let (ok, out, err) = send_for_task(&rig, W, "human:me", "check the parser", Some(TASK));
        done.store(true, Ordering::Release);
        assert!(ok, "{out}{err}");
        let answer = answer(&out);
        assert_eq!(answer["outcome"], "steered", "{answer}");
    });
    assert_eq!(*tool.heard.lock().unwrap(), ["check the parser"]);
    let task = store.get("tasks", TASK).unwrap().unwrap();
    assert_eq!(task.fields["state"], text("REPORTED"));
}

#[test]
fn without_a_running_turn_the_sentence_is_queued_and_bad_senders_are_refused() {
    let rig = rig();
    let worker = format!("agent:{W}");
    let (ok, out, err) = send(&rig, W, "human:me", "add a test too");
    assert!(ok, "{err}");
    let value = answer(&out);
    assert_eq!(value["outcome"], "queued", "{value}");
    let id = value["messageId"].as_str().unwrap().to_owned();
    assert_eq!(state(&rig, &id), "QUEUED");

    // Whatever runs the next turn, after any restart, reads it from the store, once.
    let tool = Tool {
        takes: true,
        heard: Mutex::new(Vec::new()),
    };
    for _ in 0..2 {
        during_a_turn(&rig, &tool, &AtomicBool::new(false), 1);
    }
    assert_eq!(*tool.heard.lock().unwrap(), ["add a test too"]);
    assert_eq!(state(&rig, &id), "ACKNOWLEDGED");

    for (to, actor, reason) in [
        ("nobody", "human:me", "agent_not_found"),
        (W, worker.as_str(), "refused"),
        (L, "human:me", "refused"),
    ] {
        let (ok, out, err) = send(&rig, to, actor, "x");
        assert!(!ok, "{to} {actor}: {out}");
        assert!(
            format!("{out}{err}").contains(reason),
            "{to} {actor}: {out}{err}"
        );
    }
}

#[test]
fn a_tool_that_takes_sentences_gets_it_once_and_the_answer_says_steered() {
    let rig = rig();
    set_turn(&rig, Some("t1"));
    let tool = Tool {
        takes: true,
        heard: Mutex::new(Vec::new()),
    };
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| during_a_turn(&rig, &tool, &done, 0));
        let (ok, out, err) = send(&rig, W, "human:me", "use the other parser");
        done.store(true, Ordering::Release);
        assert!(ok, "{err}");
        let value = answer(&out);
        assert_eq!(value["outcome"], "steered", "{value}");
    });
    assert_eq!(*tool.heard.lock().unwrap(), ["use the other parser"]);
    let store = rig.state_inputs().state.project_store(P).unwrap();
    let rows = store.list("messages", &|_| true).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(state(&rig, &rows[0].id), "ACKNOWLEDGED");
}

#[test]
fn a_tool_that_refuses_leaves_it_queued_and_is_asked_once() {
    let rig = rig();
    set_turn(&rig, Some("t1"));
    let tool = Tool {
        takes: false,
        heard: Mutex::new(Vec::new()),
    };
    let done = AtomicBool::new(false);
    let mut id = String::new();
    std::thread::scope(|scope| {
        scope.spawn(|| during_a_turn(&rig, &tool, &done, 0));
        let (ok, out, err) = send(&rig, W, "human:me", "stop using globals");
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        while tool.heard.lock().unwrap().is_empty() {
            if std::time::Instant::now() >= deadline {
                done.store(true, Ordering::Release);
                panic!("the running turn never saw the message");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        // Keep observing briefly to catch duplicate delivery.
        std::thread::sleep(Duration::from_millis(600));
        done.store(true, Ordering::Release);
        assert!(ok, "{err}");
        let value = answer(&out);
        assert_eq!(value["outcome"], "queued", "{value}");
        id = value["messageId"].as_str().unwrap().to_owned();
    });
    assert_eq!(tool.heard.lock().unwrap().len(), 1);
    assert_eq!(state(&rig, &id), "QUEUED");
}

#[test]
fn a_turn_that_ends_before_looking_is_reported_and_the_sentence_waits() {
    let rig = rig();
    set_turn(&rig, Some("t1"));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(900));
            set_turn(&rig, None);
        });
        let (ok, out, err) = send(&rig, W, "human:me", "one more thing");
        assert!(ok, "{err}");
        let value = answer(&out);
        assert_eq!(value["outcome"], "turn_ended", "{value}");
        assert!(
            value["text"]
                .as_str()
                .unwrap()
                .contains("may already have read it"),
            "{value}"
        );
        assert_eq!(state(&rig, value["messageId"].as_str().unwrap()), "QUEUED");
    });
}

fn send_sentence(rig: &Prod, steer: bool, text: &str, key: &str) -> String {
    let mut body =
        std::collections::BTreeMap::from([("text".into(), JsonValue::String(text.into()))]);
    if steer {
        body.insert("kind".into(), JsonValue::String("steer".into()));
    }
    rig.send(&EnvelopeInput {
        project_id: P.into(),
        from: L.into(),
        to: W.into(),
        message_type: wefton_contracts::proto_vocab::MessageType::Info,
        body,
        idempotency_key: key.into(),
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

fn sequence_of(rig: &Prod, id: &str) -> u64 {
    let row = rig
        .state_inputs()
        .state
        .project_store(P)
        .unwrap()
        .get("messages", id)
        .unwrap()
        .unwrap();
    match row.fields.get("seq") {
        Some(JsonValue::Number(JsonNumber::Unsigned(seq))) => *seq,
        other => panic!("{other:?}"),
    }
}

#[test]
fn two_sentences_keep_their_order_when_the_sequence_grows_a_digit() {
    let rig = rig();
    send_sentence(&rig, false, "warm", "warm");
    rig.state_inputs()
        .state
        .project_store(P)
        .unwrap()
        .update("message-sequences", P, None, &mut |row| {
            row.fields
                .insert("seq".into(), JsonValue::Number(JsonNumber::Unsigned(98)));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let first = send_sentence(&rig, true, "first-nine", "k1");
    let second = send_sentence(&rig, true, "second-ten", "k2");
    assert_eq!(
        (sequence_of(&rig, &first), sequence_of(&rig, &second)),
        (99, 100)
    );
    let tool = Tool {
        takes: true,
        heard: Mutex::new(Vec::new()),
    };
    during_a_turn(&rig, &tool, &AtomicBool::new(false), 1);
    assert_eq!(
        *tool.heard.lock().unwrap(),
        ["first-nine", "second-ten"],
        "sentences must reach the tool oldest-first"
    );
}
