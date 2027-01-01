#![cfg(target_os = "linux")]

//! An ask moves assigned work only to the seat that holds it;
//! work with no assignee yet it gives to a worker seat when a person or the
//! live leader asks, or the host carries out a DISPATCH line. Through the
//! real entries: `agent ask` / `task hand-over` / `task show` /
//! `runner status` / `inbox` through the installed CLI, turns through the
//! product's own session host on a scripted runtime.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use wefton_contracts::turn_contract as tc;
use wefton_execution_ports::transport::{RuntimeOpenRequest, TransportPort};
use wefton_feature_ports::messages::MessageService;
use wefton_foundation::core_error::{ErrorCode, JsonValue as V, WeftonError};

use crate::harness::{
    Prod,
    ext::{CliOutput, run_wefton},
    review_loop::{AUTHOR, FRESH, LEADER, PROJECT, REVIEWER, number, text},
    sessions::host_request,
};
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord};

#[derive(Default)]
struct Script {
    answer: String,
    prompts: Vec<String>,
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

impl TransportPort for Runtime {
    fn runtime_id(&self) -> Option<&str> {
        Some(wefton_transports::session_rpc::reviewed_codex_identity().runtime_id)
    }
    fn open_runtime(&self, request: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        // One session per seat: two seats answering in one case must not
        // share a runtime session id.
        Ok(format!("scripted-session-{}", request.scope.agent_id))
    }
    fn send_turn(
        &self,
        request: &tc::TurnRequest,
        on_event: &mut dyn FnMut(tc::TurnEvent),
    ) -> Result<tc::TurnResult, WeftonError> {
        let script = self.script();
        let mut script = script.lock().unwrap();
        script.prompts.push(request.text.clone());
        let answer = script.answer.clone();
        drop(script);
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
        on_accept(&request.turn_id)?;
        self.send_turn(request, on_event)
    }
    fn steer(
        &self,
        request: &wefton_contracts::steer::SteerRequest,
    ) -> Result<wefton_contracts::steer::SteerOutcome, WeftonError> {
        Ok(wefton_contracts::steer::SteerOutcome {
            status: wefton_contracts::steer::SteerStatus::Accepted,
            turn_id: request.expected_turn_id.clone(),
        })
    }
    fn interrupt(&self, _: &tc::CancellationRequest) -> Result<tc::TurnResult, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Conflict,
            message: "no answer".into(),
            details: Default::default(),
        })
    }
    fn resume_runtime(&self, id: &str, _: &RuntimeOpenRequest) -> Result<String, WeftonError> {
        Ok(id.to_string())
    }
    fn drain(&self, request: &tc::CloseRequest) -> tc::CloseResult {
        tc::CloseResult {
            runtime_session_id: request.runtime_session_id.clone(),
            cleanup: tc::CleanupStatus::VerifiedStopped,
            reason: None,
        }
    }
}

fn transports(
    context: &wefton_feature_ports::commands::GlobalContext,
) -> Vec<Arc<dyn TransportPort>> {
    vec![Arc::new(Runtime(context.data_dir.clone()))]
}

const ME: &str = "human:alice";
const DISP: &str = "agent_0000000000000000000000000000aa09";

struct Case {
    h: Prod,
    task: String,
}

impl Case {
    fn new() -> Self {
        let h = Prod::build(Some(transports));
        h.seed_project(PROJECT);
        std::fs::create_dir_all(h.data_dir().join("work/.git")).unwrap();
        let catalog = V::Array(vec![V::Object(
            [
                ("model".into(), text("gpt-5.6-sol")),
                ("cli".into(), text("openai.codex")),
                ("cliId".into(), text("openai.codex")),
                ("efforts".into(), V::Array(vec![text("low")])),
            ]
            .into(),
        )]);
        h.state_inputs()
            .state
            .store()
            .insert(
                "model-policy",
                &InsertRecord {
                    id: "policy".into(),
                    fields: [("catalog".into(), catalog)].into(),
                },
            )
            .unwrap();
        h.seed_message_agents(PROJECT, LEADER, AUTHOR);
        h.seed_message_agents(PROJECT, REVIEWER, FRESH);
        let work = h.data_dir().join("work");
        let work = work.to_str().unwrap().to_string();
        for (agent, role) in [(LEADER, "leader"), (REVIEWER, "reviewer")] {
            h.state_inputs()
                .state
                .project_store(PROJECT)
                .unwrap()
                .update("agents", agent, None, &mut |row| {
                    row.fields.insert("role".into(), text(role));
                    row.fields.insert("worktree".into(), text(&work));
                    Ok(Some(row.clone()))
                })
                .unwrap();
        }
        // The worker seats get a worktree too, for turns that run.
        for agent in [AUTHOR, FRESH] {
            h.state_inputs()
                .state
                .project_store(PROJECT)
                .unwrap()
                .update("agents", agent, None, &mut |row| {
                    row.fields.insert("worktree".into(), text(&work));
                    Ok(Some(row.clone()))
                })
                .unwrap();
        }
        h.seed_runtime("openai.codex");
        let out = h.run_cli(&[
            "leader",
            "acquire",
            "--project",
            PROJECT,
            "--agent",
            LEADER,
            "--actor",
            ME,
        ]);
        assert!(out.status.success(), "{}", out.stderr_str());
        let V::Object(task) = h
            .handles()
            .create_task(
                PROJECT,
                ME,
                "Check the task",
                &["Return findings".into()],
                &[],
                Some(AUTHOR),
            )
            .unwrap()
        else {
            panic!()
        };
        let V::String(id) = &task["id"] else { panic!() };
        let case = Self {
            h,
            task: id.clone(),
        };
        case.store()
            .update("tasks", &case.task, None, &mut |row| {
                row.fields.insert("ownerEpoch".into(), number(3));
                Ok(Some(row.clone()))
            })
            .unwrap();
        case
    }
    fn store(&self) -> &dyn StorePort {
        self.h.state_inputs().state.project_store(PROJECT).unwrap()
    }
    fn rows(&self, c: &str) -> Vec<StoredRecord> {
        self.store().list(c, &|_| true).unwrap()
    }
    fn task(&self) -> StoredRecord {
        self.store().get("tasks", &self.task).unwrap().unwrap()
    }
    fn run_cli(&self, args: &[&str]) -> CliOutput {
        run_wefton(self.h.data_dir(), args)
    }
    fn ask(&self, to: &str, id: &str) -> CliOutput {
        self.run_cli(&[
            "agent",
            "ask",
            "--project",
            PROJECT,
            "--actor",
            ME,
            "--agent",
            to,
            "--from",
            LEADER,
            "--task",
            &self.task,
            "--task-text",
            "Check the task",
            "--request-id",
            id,
            "--model",
            "gpt-5.6-sol",
        ])
    }
    fn ok(&self, to: &str, id: &str) -> serde_json::Value {
        let result = self.ask(to, id);
        assert!(
            result.status.success(),
            "{} {}",
            result.stderr_str(),
            result.stdout_str()
        );
        serde_json::from_slice(&result.stdout).unwrap()
    }
    /// The task row is untouched: not assignee, state, owner epoch,
    /// report revision, review request, rework round, limits, worktree, or
    /// history. A question to another seat writes nothing at all.
    fn assert_untouched(&self, before: &StoredRecord) {
        assert_eq!(self.task().fields, before.fields);
    }
    /// Runs the seat's turn on the ask's run with a scripted reply.
    fn answer(&self, seat: &str, run_id: &str, reply: &str) {
        Runtime(self.h.data_dir().to_path_buf())
            .script()
            .lock()
            .unwrap()
            .answer = reply.to_string();
        let mut request = host_request(seat, PROJECT, ME);
        request.run_id = Some(run_id.to_string());
        self.h.run_host(&request).unwrap();
    }
    /// The ask left a plain question and said which command moves the task.
    fn assert_question_with_hint(&self, to: &str, id: &str) {
        let asked = self.ok(to, id);
        assert_eq!(asked["taskChanged"], serde_json::Value::Bool(false));
        assert_eq!(asked["assignee"], serde_json::Value::String(AUTHOR.into()));
        let messages = self.rows("messages");
        let question = messages
            .iter()
            .find(|row| row.fields.get("to") == Some(&text(to)))
            .unwrap();
        assert_eq!(question.fields["type"], text("QUESTION"));
        assert_eq!(question.fields["task_id"], text(&self.task));
    }
    fn set_task(&self, patch: Vec<(&str, V)>) {
        self.store()
            .update("tasks", &self.task, None, &mut |row| {
                for (key, value) in patch.clone() {
                    row.fields.insert(key.into(), value);
                }
                Ok(Some(row.clone()))
            })
            .unwrap();
    }
    fn report_patch(&self) -> Vec<(&str, V)> {
        vec![
            ("state", text("REPORTED")),
            ("reportRevision", number(1)),
            ("reportedBy", text(AUTHOR)),
            (
                "summary",
                text(&format!("TASK_REPORT {} : DONE all good", self.task)),
            ),
        ]
    }
    /// A faithful open review binding for the reviewer seat.
    fn bind_review(&self, request: &str) {
        self.set_task(vec![
            ("reviewerAgentId", text(REVIEWER)),
            ("reviewRequestMessageId", text(request)),
            (
                "reviewCopy",
                V::Object(
                    [
                        ("reviewerAgentId".into(), text(REVIEWER)),
                        ("reportRevision".into(), number(1)),
                    ]
                    .into(),
                ),
            ),
        ]);
        self.store()
            .insert(
                "messages",
                &InsertRecord {
                    id: request.into(),
                    fields: [
                        ("project_id".into(), text(PROJECT)),
                        ("message_id".into(), text(request)),
                        ("task_id".into(), text(&self.task)),
                        ("to".into(), text(REVIEWER)),
                        ("from".into(), text(LEADER)),
                        ("type".into(), text("REVIEW_REQUEST")),
                        (
                            "body".into(),
                            V::Object(
                                [
                                    ("kind".into(), text("review_request")),
                                    ("taskId".into(), text(&self.task)),
                                    ("reportRevision".into(), number(1)),
                                ]
                                .into(),
                            ),
                        ),
                        ("delivery_state".into(), text("QUEUED")),
                        ("queued_at".into(), text("2026-01-01T00:00:00.000Z")),
                        ("seq".into(), number(1)),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    /// A task with no assignee yet, as `task create` leaves it (READY).
    fn unassigned_task(&self) -> String {
        let V::Object(task) = self
            .h
            .handles()
            .create_task(
                PROJECT,
                ME,
                "Check the task",
                &["Return findings".into()],
                &[],
                None,
            )
            .unwrap()
        else {
            panic!()
        };
        let V::String(id) = &task["id"] else { panic!() };
        id.clone()
    }
    fn task_by(&self, id: &str) -> StoredRecord {
        self.store().get("tasks", id).unwrap().unwrap()
    }
    /// An ask from any sender about any task, through the installed CLI.
    fn ask_as(&self, to: &str, from: &str, task: &str, id: &str) -> CliOutput {
        self.run_cli(&[
            "agent",
            "ask",
            "--project",
            PROJECT,
            "--actor",
            ME,
            "--agent",
            to,
            "--from",
            from,
            "--task",
            task,
            "--task-text",
            "Check the task",
            "--request-id",
            id,
            "--model",
            "gpt-5.6-sol",
        ])
    }
    fn ok_as(&self, to: &str, from: &str, task: &str, id: &str) -> serde_json::Value {
        let result = self.ask_as(to, from, task, id);
        assert!(
            result.status.success(),
            "{} {}",
            result.stderr_str(),
            result.stdout_str()
        );
        serde_json::from_slice(&result.stdout).unwrap()
    }
    /// A seat with the given role, for senders the fixture does not seed.
    fn seed_seat(&self, id: &str, role: &str) {
        let work = self.h.data_dir().join("work");
        self.store()
            .insert(
                "agents",
                &InsertRecord {
                    id: id.into(),
                    fields: [
                        ("projectId".into(), text(PROJECT)),
                        ("role".into(), text(role)),
                        ("name".into(), text(role)),
                        ("status".into(), text("IDLE")),
                        ("runtimePluginId".into(), text("openai.codex")),
                        ("createdAt".into(), text("2025-01-01T00:00:00.000Z")),
                        ("worktree".into(), text(work.to_str().unwrap())),
                        (
                            "modelSelection".into(),
                            V::Object(
                                [
                                    ("model".into(), text("explicit")),
                                    ("effort".into(), text("explicit")),
                                ]
                                .into(),
                            ),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
}

fn ask_reviewer_leaves_everything(c: &Case, id: &str) {
    let before = c.task();
    let asked = c.ok(REVIEWER, id);
    assert_eq!(asked["taskChanged"], serde_json::Value::Bool(false));
    assert_eq!(asked["assignee"], serde_json::Value::String(AUTHOR.into()));
    c.assert_untouched(&before);
    let messages = c.rows("messages");
    let question = messages
        .iter()
        .find(|row| {
            row.fields.get("to") == Some(&text(REVIEWER))
                && row.fields.get("type") == Some(&text("QUESTION"))
        })
        .unwrap();
    assert_eq!(question.fields["task_id"], text(&c.task));
    let hinted = c.ask(FRESH, &format!("{id}-hint"));
    assert!(hinted.status.success(), "{}", hinted.stderr_str());
    assert!(
        hinted.stderr_str().contains("task hand-over") && hinted.stderr_str().contains(&c.task),
        "the answer names the move: {}",
        hinted.stderr_str()
    );
}

#[test]
fn asksteals_ask_reviewer_while_assigned() {
    let c = Case::new();
    ask_reviewer_leaves_everything(&c, "assigned");
}

#[test]
fn asksteals_ask_reviewer_while_in_progress() {
    let c = Case::new();
    c.set_task(vec![("state", text("IN_PROGRESS"))]);
    ask_reviewer_leaves_everything(&c, "progress");
}

#[test]
fn asksteals_ask_reviewer_while_reported() {
    let c = Case::new();
    let patch = c.report_patch();
    c.set_task(patch);
    ask_reviewer_leaves_everything(&c, "reported");
}

#[test]
fn asksteals_ask_reviewer_under_review() {
    let c = Case::new();
    let patch = c.report_patch();
    c.set_task(patch);
    c.bind_review("review-request-1");
    ask_reviewer_leaves_everything(&c, "review");
}

#[test]
fn asksteals_ask_reviewer_after_fail() {
    let c = Case::new();
    c.set_task(vec![
        ("state", text("IN_PROGRESS")),
        ("reworkRound", number(1)),
        ("reportRevision", number(1)),
        ("reportedBy", text(AUTHOR)),
    ]);
    ask_reviewer_leaves_everything(&c, "fail");
}

#[test]
fn asksteals_ask_reviewer_after_pass() {
    let c = Case::new();
    c.set_task(vec![
        ("state", text("VERIFIED")),
        ("reportRevision", number(1)),
        ("reportedBy", text(AUTHOR)),
    ]);
    ask_reviewer_leaves_everything(&c, "pass");
}

#[test]
fn asksteals_ask_other_worker() {
    let c = Case::new();
    let before = c.task();
    c.assert_question_with_hint(FRESH, "worker");
    c.assert_untouched(&before);
}

#[test]
fn asksteals_ask_assignee_works_as_today() {
    let c = Case::new();
    let before = c.task();
    let asked = c.ok(AUTHOR, "own");
    assert_eq!(asked["taskChanged"], serde_json::Value::Bool(true));
    assert_eq!(asked["assignee"], serde_json::Value::String(AUTHOR.into()));
    // The assignee's ask works as today: the assignment stands, and the
    // leader's plan stamp lands as it always has.
    let task = c.task();
    assert_eq!(task.fields["assignee"], text(AUTHOR));
    assert_eq!(task.fields["state"], text("ASSIGNED"));
    assert_eq!(task.fields["ownerEpoch"], before.fields["ownerEpoch"]);
    assert!(!task.fields.contains_key("handovers"));
    let messages = c.rows("messages");
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].fields["type"], text("TASK_ASSIGN"));
    assert_eq!(messages[0].fields["to"], text(AUTHOR));
    let fresh = c.ask(AUTHOR, "own-again");
    assert!(fresh.status.success(), "{}", fresh.stderr_str());
    assert!(
        !fresh.stderr_str().contains("hand-over"),
        "no move is suggested to the assignee: {}",
        fresh.stderr_str()
    );
}

#[test]
fn asksteals_wrong_seat_report_refused() {
    let c = Case::new();
    let before = c.task();
    let asked = c.ok(FRESH, "question");
    let run_id = asked["runId"].as_str().unwrap().to_string();
    c.answer(
        FRESH,
        &run_id,
        &format!("TASK_REPORT {} : DONE all good", c.task),
    );
    // Nothing of the task changed: no report, no move, no revision.
    c.assert_untouched(&before);
    // The refusal names the assignee, to the writer and to the leader.
    let refused: Vec<_> = c
        .rows("messages")
        .into_iter()
        .filter(|row| {
            matches!(row.fields.get("body"), Some(V::Object(body))
                if body.get("kind") == Some(&text("report_not_registered")))
        })
        .collect();
    assert_eq!(refused.len(), 2, "writer and leader are told");
    for row in &refused {
        let V::Object(body) = &row.fields["body"] else {
            panic!()
        };
        let V::String(sentence) = &body["text"] else {
            panic!()
        };
        assert!(
            sentence.contains(&c.task) && sentence.contains(AUTHOR),
            "the sentence names the task and its assignee: {sentence}"
        );
    }
}

#[test]
fn asksteals_reviewer_verdict_in_answer_recorded() {
    let c = Case::new();
    let patch = c.report_patch();
    c.set_task(patch);
    c.bind_review("review-request-1");
    let asked = c.ok(REVIEWER, "question");
    let run_id = asked["runId"].as_str().unwrap().to_string();
    c.answer(
        REVIEWER,
        &run_id,
        "Checked the missing piece.\nVERDICT FAIL: needs rework",
    );
    // The verdict settled the open review: the task went back for rework
    // and still belongs to its worker.
    let task = c.task();
    assert_eq!(task.fields["state"], text("IN_PROGRESS"));
    assert_eq!(task.fields["assignee"], text(AUTHOR));
    let reviews = c.rows("review-records");
    assert_eq!(reviews.len(), 1, "one verdict recorded");
}

#[test]
fn asksteals_verdict_binding_store_error_keeps_the_intent() {
    let c = Case::new();
    let patch = c.report_patch();
    c.set_task(patch);
    c.bind_review("review-request-1");
    let asked = c.ok(REVIEWER, "question");
    let run_id = asked["runId"].as_str().unwrap().to_string();
    // The review binding's read fails: the request row survives only as
    // an unreadable archive copy, which direct reads meet but listings
    // never decode. The verdict never vanishes as words: the turn
    // succeeds with its intent kept for the runner, and no verdict is
    // recorded without its binding.
    let db = rusqlite::Connection::open(
        c.h.data_dir()
            .join("projects")
            .join(PROJECT)
            .join("wefton.db"),
    )
    .unwrap();
    db.execute(
        "DELETE FROM records WHERE collection='messages' AND id='review-request-1'",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO records(collection,id,version,body,protected_pending) VALUES('messages-archive','review-request-1',1,'not-json',0)",
        [],
    )
    .unwrap();
    drop(db);
    Runtime(c.h.data_dir().to_path_buf())
        .script()
        .lock()
        .unwrap()
        .answer = "Checked the missing piece.\nVERDICT FAIL: needs rework".to_string();
    let mut request = host_request(REVIEWER, PROJECT, ME);
    request.run_id = Some(run_id);
    let outcome = c.h.run_host(&request);
    assert!(
        outcome.is_ok(),
        "a store failure is kept for the runner, got {outcome:?}"
    );
    assert!(
        c.rows("review-records").is_empty(),
        "no verdict recorded without its binding"
    );
    assert_eq!(
        c.rows("turn-intents").len(),
        1,
        "the intent stays until the binding reads"
    );
}

#[test]
fn asksteals_verdict_from_other_seat_is_words() {
    let c = Case::new();
    let patch = c.report_patch();
    c.set_task(patch);
    c.bind_review("review-request-1");
    let before = c.task();
    let asked = c.ok(FRESH, "question");
    let run_id = asked["runId"].as_str().unwrap().to_string();
    c.answer(FRESH, &run_id, "My take.\nVERDICT PASS: looks fine");
    c.assert_untouched(&before);
    assert!(c.rows("review-records").is_empty());
}

#[test]
fn asksteals_stopped_seat_resumes_and_answers() {
    let c = Case::new();
    c.store()
        .update("agents", FRESH, None, &mut |row| {
            row.fields.insert("paused".into(), V::Bool(true));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let before = c.task();
    // The question queues while the seat is stopped.
    let queued = c.ok(FRESH, "while-stopped");
    let queued_run = queued["runId"].as_str().unwrap().to_string();
    let question = c
        .rows("messages")
        .into_iter()
        .find(|row| row.fields["type"] == text("QUESTION"))
        .unwrap();
    assert_eq!(
        question.fields["delivery_state"],
        text("QUEUED"),
        "the ask waits while the seat is stopped"
    );
    let question = question.id.clone();
    c.assert_untouched(&before);
    // The seat resumes and answers the queued ask itself; the task stands.
    let resumed = c.run_cli(&[
        "agent",
        "resume",
        "--agent",
        FRESH,
        "--project",
        PROJECT,
        "--actor",
        ME,
    ]);
    assert!(resumed.status.success(), "{}", resumed.stderr_str());
    c.answer(FRESH, &queued_run, "Here is what I found.");
    let question = c.store().get("messages", &question).unwrap().unwrap();
    assert_ne!(
        question.fields["delivery_state"],
        text("QUEUED"),
        "the queued ask was delivered"
    );
    c.assert_untouched(&before);
}

#[test]
fn asksteals_late_delivery_after_move() {
    let c = Case::new();
    let asked = c.ok(FRESH, "early");
    let run_id = asked["runId"].as_str().unwrap().to_string();
    // The task moves on before the question is answered.
    let moved = c.run_cli(&[
        "task",
        "hand-over",
        &c.task,
        "--agent",
        REVIEWER,
        "--project",
        PROJECT,
        "--actor",
        ME,
    ]);
    assert!(moved.status.success(), "{}", moved.stderr_str());
    let after_move = c.task();
    assert_eq!(after_move.fields["assignee"], text(REVIEWER));
    // The late answer still refuses the report, naming the new seat.
    c.answer(
        FRESH,
        &run_id,
        &format!("TASK_REPORT {} : DONE all good", c.task),
    );
    c.assert_untouched(&after_move);
    let refused: Vec<_> = c
        .rows("messages")
        .into_iter()
        .filter(|row| {
            matches!(row.fields.get("body"), Some(V::Object(body))
                if body.get("kind") == Some(&text("report_not_registered")))
        })
        .collect();
    assert!(!refused.is_empty());
    for row in &refused {
        let V::Object(body) = &row.fields["body"] else {
            panic!()
        };
        let V::String(sentence) = &body["text"] else {
            panic!()
        };
        assert!(
            sentence.contains(REVIEWER),
            "the sentence names the present assignee: {sentence}"
        );
    }
}

#[test]
fn asksteals_show_and_status_name_moved_task() {
    let c = Case::new();
    // The old program's shape: moved after the report, assignee never filed.
    c.set_task(vec![
        ("assignee", text(REVIEWER)),
        ("state", text("ASSIGNED")),
        ("reportRevision", number(1)),
        ("reportedBy", text(AUTHOR)),
        (
            "handovers",
            V::Array(vec![V::Object(
                [
                    ("requestId".into(), text("req-old-theft")),
                    ("actor".into(), text("human:alice")),
                    ("fromSeat".into(), text(AUTHOR)),
                    ("toSeat".into(), text(REVIEWER)),
                    ("epochFrom".into(), number(3)),
                    ("epochTo".into(), number(4)),
                ]
                .into(),
            )]),
        ),
        ("ownerEpoch", number(4)),
    ]);
    let shown = c.run_cli(&[
        "task",
        "show",
        &c.task,
        "--project",
        PROJECT,
        "--actor",
        ME,
        "--json",
    ]);
    assert!(shown.status.success(), "{}", shown.stderr_str());
    let row: serde_json::Value = serde_json::from_slice(&shown.stdout).unwrap();
    assert!(
        row["warning_en"]
            .as_str()
            .is_some_and(|warning| warning.contains(REVIEWER) && warning.contains(AUTHOR)),
        "task show names the move: {row}"
    );
    let human = c.run_cli(&["task", "show", &c.task, "--project", PROJECT, "--actor", ME]);
    assert!(human.status.success(), "{}", human.stderr_str());
    assert!(
        human.stdout_str().contains("task hand-over")
            && human.stdout_str().contains(&c.task)
            && human.stdout_str().contains(AUTHOR),
        "task show gives it back: {}",
        human.stdout_str()
    );
    let status = c.run_cli(&["runner", "status", "--project", PROJECT, "--actor", ME]);
    assert!(status.status.success(), "{}", status.stderr_str());
    assert!(
        status.stdout_str().contains(&c.task)
            && status.stdout_str().contains("hand-over")
            && status.stdout_str().contains(AUTHOR)
            && status.stdout_str().contains("未曾回報"),
        "runner status names the move with the way back: {}",
        status.stdout_str()
    );
    // The way back works and clears the name.
    let back = c.run_cli(&[
        "task",
        "hand-over",
        &c.task,
        "--agent",
        AUTHOR,
        "--project",
        PROJECT,
        "--actor",
        ME,
    ]);
    assert!(back.status.success(), "{}", back.stderr_str());
    let shown = c.run_cli(&[
        "task",
        "show",
        &c.task,
        "--project",
        PROJECT,
        "--actor",
        ME,
        "--json",
    ]);
    let row: serde_json::Value = serde_json::from_slice(&shown.stdout).unwrap();
    assert!(
        row.get("warning_en").is_none(),
        "given back, no longer named: {row}"
    );
}

#[test]
fn asksteals_show_and_status_name_old_moved_task() {
    let c = Case::new();
    // The old program's shape before the reporter was recorded: no
    // `reportedBy`, only the move history. It names the same move.
    c.set_task(vec![
        ("assignee", text(REVIEWER)),
        ("state", text("ASSIGNED")),
        ("reportRevision", number(1)),
        (
            "handovers",
            V::Array(vec![V::Object(
                [
                    ("requestId".into(), text("req-old-theft")),
                    ("actor".into(), text("human:alice")),
                    ("fromSeat".into(), text(AUTHOR)),
                    ("toSeat".into(), text(REVIEWER)),
                    ("epochFrom".into(), number(3)),
                    ("epochTo".into(), number(4)),
                ]
                .into(),
            )]),
        ),
        ("ownerEpoch", number(4)),
    ]);
    assert!(
        !c.task().fields.contains_key("reportedBy"),
        "the old row carries no reporter"
    );
    let shown = c.run_cli(&[
        "task",
        "show",
        &c.task,
        "--project",
        PROJECT,
        "--actor",
        ME,
        "--json",
    ]);
    assert!(shown.status.success(), "{}", shown.stderr_str());
    let row: serde_json::Value = serde_json::from_slice(&shown.stdout).unwrap();
    assert!(
        row["warning_en"]
            .as_str()
            .is_some_and(|warning| warning.contains(REVIEWER) && warning.contains(AUTHOR)),
        "task show names the old move: {row}"
    );
    let status = c.run_cli(&["runner", "status", "--project", PROJECT, "--actor", ME]);
    assert!(status.status.success(), "{}", status.stderr_str());
    assert!(
        status.stdout_str().contains(&c.task)
            && status.stdout_str().contains("hand-over")
            && status.stdout_str().contains(AUTHOR),
        "runner status names the old move with the way back: {}",
        status.stdout_str()
    );
    // The way back works and clears the name.
    let back = c.run_cli(&[
        "task",
        "hand-over",
        &c.task,
        "--agent",
        AUTHOR,
        "--project",
        PROJECT,
        "--actor",
        ME,
    ]);
    assert!(back.status.success(), "{}", back.stderr_str());
}

#[test]
fn asksteals_handover_moves_and_reopens() {
    let c = Case::new();
    // Assigned work moves with its epoch.
    let moved = c.run_cli(&[
        "task",
        "hand-over",
        &c.task,
        "--agent",
        FRESH,
        "--project",
        PROJECT,
        "--actor",
        ME,
    ]);
    assert!(moved.status.success(), "{}", moved.stderr_str());
    let task = c.task();
    assert_eq!(task.fields["assignee"], text(FRESH));
    assert_eq!(task.fields["ownerEpoch"], number(4));
    // A reported task reopens to its seat; the report stands.
    let patch = c.report_patch();
    c.set_task(patch);
    c.set_task(vec![("assignee", text(FRESH))]);
    let reopened = c.run_cli(&[
        "task",
        "hand-over",
        &c.task,
        "--agent",
        FRESH,
        "--project",
        PROJECT,
        "--actor",
        ME,
    ]);
    assert!(reopened.status.success(), "{}", reopened.stderr_str());
    let task = c.task();
    assert_eq!(task.fields["state"], text("ASSIGNED"));
    assert_eq!(task.fields["assignee"], text(FRESH));
    assert_eq!(task.fields["reportedBy"], text(AUTHOR));
    assert_eq!(task.fields["reportRevision"], number(1));
    // A retired seat takes no task.
    let retired = c.run_cli(&[
        "agent",
        "retire",
        "--agent",
        REVIEWER,
        "--project",
        PROJECT,
        "--actor",
        ME,
    ]);
    assert!(retired.status.success(), "{}", retired.stderr_str());
    let refused = c.run_cli(&[
        "task",
        "hand-over",
        &c.task,
        "--agent",
        REVIEWER,
        "--project",
        PROJECT,
        "--actor",
        ME,
    ]);
    assert!(!refused.status.success());
    assert!(
        refused.stderr_str().contains("agent_retired") && refused.stderr_str().contains("已退役"),
        "{}",
        refused.stderr_str()
    );
}

#[test]
fn asksteals_inbox_requires_live_lease() {
    let c = Case::new();
    // LEADER holds the lease from the fixture; FRESH is a leader by role
    // alone after promotion, with no lease.
    c.store()
        .update("agents", FRESH, None, &mut |row| {
            row.fields.insert("role".into(), text("leader"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let holder = c.run_cli(&[
        "inbox",
        "--project",
        PROJECT,
        "--actor",
        &format!("agent:{LEADER}"),
    ]);
    assert!(holder.status.success(), "{}", holder.stderr_str());
    let stale = c.run_cli(&[
        "inbox",
        "--project",
        PROJECT,
        "--actor",
        &format!("agent:{FRESH}"),
    ]);
    assert!(!stale.status.success());
    assert!(
        stale.stderr_str().contains("forbidden") || stale.stderr_str().contains("Forbidden"),
        "{}",
        stale.stderr_str()
    );
}

/// The whole rule for work with no assignee yet, through `agent ask`:
/// the leader or the dispatcher gives it to a worker seat; to a reviewer
/// or a seat that does not take work it is words only; from any other
/// seat it is words only to anybody.
#[test]
fn asksteals_unassigned_giveout_matrix() {
    let c = Case::new();
    c.seed_seat(DISP, "dispatcher");
    let assigned_to = |c: &Case, task: &str| {
        let row = c.task_by(task);
        assert_eq!(row.fields["state"], text("ASSIGNED"));
        row.fields["assignee"].clone()
    };
    let questioned = |c: &Case, task: &str, to: &str| {
        let row = c.task_by(task);
        assert_eq!(row.fields["state"], text("READY"));
        assert!(
            !matches!(row.fields.get("assignee"), Some(V::String(seat)) if !seat.is_empty()),
            "still no assignee: {:?}",
            row.fields.get("assignee")
        );
        let question = c
            .rows("messages")
            .into_iter()
            .find(|row| {
                row.fields.get("task_id") == Some(&text(task))
                    && row.fields.get("to") == Some(&text(to))
            })
            .unwrap();
        assert_eq!(question.fields["type"], text("QUESTION"));
    };
    // Leader to worker: the task is given, as on main, with the leader's plan.
    let give = c.unassigned_task();
    let asked = c.ok_as(AUTHOR, LEADER, &give, "give");
    assert_eq!(asked["taskChanged"], serde_json::Value::Bool(true));
    assert_eq!(asked["assignee"], AUTHOR);
    assert_eq!(assigned_to(&c, &give), text(AUTHOR));
    let row = c.task_by(&give);
    assert_eq!(row.fields["dispatchedBy"], text(LEADER));
    let give_msg = c
        .rows("messages")
        .into_iter()
        .find(|row| row.fields.get("task_id") == Some(&text(&give)))
        .unwrap();
    assert_eq!(give_msg.fields["type"], text("TASK_ASSIGN"));
    assert_eq!(give_msg.fields["to"], text(AUTHOR));
    // Dispatcher to worker: the same command gives it too.
    let disp_give = c.unassigned_task();
    let asked = c.ok_as(FRESH, DISP, &disp_give, "disp-give");
    assert_eq!(asked["taskChanged"], serde_json::Value::Bool(true));
    assert_eq!(assigned_to(&c, &disp_give), text(FRESH));
    // Leader to reviewer: words only.
    let rev = c.unassigned_task();
    let asked = c.ok_as(REVIEWER, LEADER, &rev, "rev");
    assert_eq!(asked["taskChanged"], serde_json::Value::Bool(false));
    assert!(asked["assignee"].is_null());
    questioned(&c, &rev, REVIEWER);
    // Leader to leader: the leader takes no work, words only.
    let lead = c.unassigned_task();
    let asked = c.ok_as(LEADER, LEADER, &lead, "lead");
    assert_eq!(asked["taskChanged"], serde_json::Value::Bool(false));
    questioned(&c, &lead, LEADER);
    // Worker to worker: from any other seat, words only to anybody.
    let worker = c.unassigned_task();
    let asked = c.ok_as(FRESH, AUTHOR, &worker, "worker");
    assert_eq!(asked["taskChanged"], serde_json::Value::Bool(false));
    questioned(&c, &worker, FRESH);
}

/// Closed work is words only, even with no assignee and even to the seat
/// that holds it.
#[test]
fn asksteals_closed_tasks_are_words() {
    let c = Case::new();
    let dropped = c.unassigned_task();
    c.store()
        .update("tasks", &dropped, None, &mut |row| {
            row.fields.insert("state".into(), text("CANCELLED"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let asked = c.ok_as(AUTHOR, LEADER, &dropped, "dropped");
    assert_eq!(asked["taskChanged"], serde_json::Value::Bool(false));
    let row = c.task_by(&dropped);
    assert_eq!(row.fields["state"], text("CANCELLED"));
    let done = c.task.clone();
    c.set_task(vec![("state", text("DONE"))]);
    let asked = c.ok(AUTHOR, "done-own");
    assert_eq!(asked["taskChanged"], serde_json::Value::Bool(false));
    assert_eq!(asked["assignee"], serde_json::Value::String(AUTHOR.into()));
    let row = c.task_by(&done);
    assert_eq!(row.fields["state"], text("DONE"));
    assert_eq!(row.fields["assignee"], text(AUTHOR));
    for (task, to) in [(&dropped, AUTHOR), (&done, AUTHOR)] {
        let question = c
            .rows("messages")
            .into_iter()
            .find(|row| {
                row.fields.get("task_id") == Some(&text(task))
                    && row.fields.get("to") == Some(&text(to))
            })
            .unwrap();
        assert_eq!(question.fields["type"], text("QUESTION"));
    }
}

#[test]
fn runner_status_names_messages_to_missing_agents_and_a_way_out() {
    let c = Case::new();
    let missing = "agent_0000000000000000000000000000ee01";
    let ask_message = |id| {
        let ask = c.ok(AUTHOR, id);
        let run_id = ask["runId"].as_str().unwrap();
        let run = c
            .rows("runs")
            .into_iter()
            .find(|row| row.fields.get("runId") == Some(&text(run_id)))
            .unwrap();
        match &run.fields["requestMessageId"] {
            V::String(id) => id.clone(),
            other => panic!("message id: {other:?}"),
        }
    };
    let first = ask_message("ghost-1");
    let second = ask_message("ghost-2");
    for id in [&first, &second] {
        c.store()
            .update("messages", id, None, &mut |row| {
                row.fields.insert("to".into(), text(missing));
                Ok(None)
            })
            .unwrap();
    }
    let invalid = "x".repeat(129);
    for (id, to, seq) in [
        (invalid.as_str(), missing, 5),
        ("msg_0000000000000000000000000000ee03", AUTHOR, 3),
        ("msg_0000000000000000000000000000ee04", "human:alice", 4),
    ] {
        c.store()
            .insert(
                "messages",
                &InsertRecord {
                    id: id.into(),
                    fields: [
                        ("project_id".into(), text(PROJECT)),
                        ("from".into(), text(LEADER)),
                        ("to".into(), text(to)),
                        ("delivery_state".into(), text("QUEUED")),
                        ("type".into(), text("TASK_ASSIGN")),
                        ("seq".into(), number(seq)),
                        (
                            "body".into(),
                            V::Object([("text".into(), text("do the work"))].into()),
                        ),
                    ]
                    .into(),
                },
            )
            .unwrap();
    }
    let show = || c.run_cli(&["runner", "status", "--project", PROJECT, "--actor", ME]);
    let status = show();
    assert!(status.status.success(), "{}", status.stderr_str());
    let out = status.stdout_str();
    assert!(
        out.contains("invalid identifier") && !out.contains(&invalid),
        "{out}"
    );
    assert!(
        out.contains(missing) && out.contains(&first) && out.contains(&second),
        "{out}"
    );
    assert!(
        out.contains("message withdraw") && out.contains("找不到"),
        "{out}"
    );
    assert!(
        !out.contains("msg_0000000000000000000000000000ee04"),
        "{out}"
    );
    let withdrawn = c.run_cli(&["message", "withdraw", &first, "--actor", ME]);
    assert!(withdrawn.status.success(), "{}", withdrawn.stderr_str());
    let out = show().stdout_str();
    assert!(!out.contains(&first) && out.contains(&second), "{out}");
}

#[test]
fn runner_status_answers_with_a_long_queue_of_messages_to_a_person() {
    let c = Case::new();
    // Status needs all 2,001 committed messages, but observes no intermediate state.
    let store = c.store();
    for start in (0..2001u64).step_by(64) {
        let changes = (start..(start + 64).min(2001))
            .map(|i| wefton_state_ports::store::AuditedChange::Insert {
                collection: "messages".into(),
                record: InsertRecord {
                    id: format!("msg_{i:032x}"),
                    fields: [
                        ("project_id".into(), text(PROJECT)),
                        ("from".into(), text(LEADER)),
                        ("to".into(), text("human:alice")),
                        ("delivery_state".into(), text("QUEUED")),
                        ("type".into(), text("NOTICE")),
                        ("seq".into(), number(i + 10)),
                        (
                            "body".into(),
                            V::Object([("text".into(), text("note"))].into()),
                        ),
                    ]
                    .into(),
                },
            })
            .collect::<Vec<_>>();
        store.commit_batch(&changes).unwrap();
    }
    let status = c.run_cli(&["runner", "status", "--project", PROJECT, "--actor", ME]);
    assert!(
        status.status.success(),
        "STDERR: {} STDOUT: {}",
        status.stderr_str(),
        status.stdout_str()
    );
}

/// The same give-out twice is one assignment: the second ask replays the
/// first run and writes nothing more.
#[test]
fn asksteals_unassigned_same_ask_twice() {
    let c = Case::new();
    let task = c.unassigned_task();
    let first = c.ok_as(AUTHOR, LEADER, &task, "twice");
    let row = c.task_by(&task);
    let messages = c.rows("messages");
    let runs = c.rows("runs");
    let second = c.ok_as(AUTHOR, LEADER, &task, "twice");
    assert_eq!(second["runId"], first["runId"]);
    assert_eq!(first["assignee"], AUTHOR);
    assert_eq!(second["assignee"], AUTHOR);
    // One assignment: the same run, the same message, the same holder. (The
    // leader's plan stamp re-lands its own values, so only its clock field
    // may move the row version.)
    let again = c.task_by(&task);
    for key in ["assignee", "state", "ownerEpoch", "tier", "dispatchedBy"] {
        assert_eq!(again.fields.get(key), row.fields.get(key), "{key}");
    }
    assert_eq!(c.rows("messages"), messages);
    assert_eq!(c.rows("runs"), runs);
    assert_eq!(row.fields["assignee"], text(AUTHOR));
}

/// A give-out delivered late, after the task moved on, is fenced and
/// read-only: the old seat's assignment never lands.
#[test]
fn asksteals_unassigned_late_delivery_fenced() {
    let c = Case::new();
    let task = c.unassigned_task();
    c.ok_as(AUTHOR, LEADER, &task, "late");
    let queued = c
        .rows("messages")
        .into_iter()
        .find(|row| row.fields.get("task_id") == Some(&text(&task)))
        .unwrap();
    assert_eq!(queued.fields["type"], text("TASK_ASSIGN"));
    let gave = c.run_cli(&[
        "task",
        "hand-over",
        &task,
        "--agent",
        FRESH,
        "--project",
        PROJECT,
        "--actor",
        ME,
    ]);
    assert!(gave.status.success(), "{}", gave.stderr_str());
    let moved = c.task_by(&task);
    assert_eq!(moved.fields["assignee"], text(FRESH));
    let messages = c.h.handles();
    let delivery = messages
        .advance_delivery(
            &queued.id,
            &format!("agent:{AUTHOR}"),
            wefton_contracts::proto_vocab::DeliveryState::Routed,
            None,
        )
        .unwrap_err();
    assert_eq!(delivery.details["reason"], text("task_owner_fenced"));
    assert_eq!(c.task_by(&task), moved);
    assert_eq!(
        c.rows("messages")
            .into_iter()
            .find(|row| row.id == queued.id)
            .unwrap()
            .fields["delivery_state"],
        text("QUEUED")
    );
}

/// The dispatcher's row, the real way: a dispatcher seat of the scripted
/// runtime writes DISPATCH for a task with no assignee, the host gives it
/// out to the named seat, and the worker's report lands.
#[test]
fn asksteals_dispatcher_dispatch_line_gives_unassigned() {
    let c = Case::new();
    c.seed_seat(DISP, "dispatcher");
    let task = c.unassigned_task();
    // A worker's question to the dispatcher is words only: the task waits.
    let asked = c.ok_as(DISP, AUTHOR, &task, "to-disp");
    assert_eq!(asked["taskChanged"], serde_json::Value::Bool(false));
    let row = c.task_by(&task);
    assert_eq!(row.fields["state"], text("READY"));
    assert!(
        !matches!(row.fields.get("assignee"), Some(V::String(seat)) if !seat.is_empty()),
        "still no assignee"
    );
    // The dispatcher's turn answers with a DISPATCH line; the host applies
    // it and the task is given out, as on main.
    let run_id = asked["runId"].as_str().unwrap().to_string();
    c.answer(
        DISP,
        &run_id,
        &format!("DISPATCH {task}: seat {AUTHOR}; tier T1; review sampled; reviewer any"),
    );
    let row = c.task_by(&task);
    assert_eq!(row.fields["assignee"], text(AUTHOR));
    assert_eq!(row.fields["state"], text("ASSIGNED"));
    assert_eq!(row.fields["dispatchedBy"], text(DISP));
    let assigned = c
        .rows("messages")
        .into_iter()
        .find(|row| {
            row.fields.get("task_id") == Some(&text(&task))
                && row.fields.get("to") == Some(&text(AUTHOR))
        })
        .unwrap();
    assert_eq!(assigned.fields["type"], text("TASK_ASSIGN"));
    assert_eq!(
        assigned.fields["delivery_state"],
        text("QUEUED"),
        "the worker's turn has not run yet"
    );
    // The worker's report on the given-out task lands.
    let worker_run = c
        .rows("runs")
        .into_iter()
        .find(|row| {
            row.fields.get("agentId") == Some(&text(AUTHOR))
                && row.fields.get("taskId") == Some(&text(&task))
        })
        .unwrap();
    let V::String(worker_run_id) = &worker_run.fields["runId"] else {
        panic!()
    };
    c.answer(
        AUTHOR,
        worker_run_id,
        &format!("TASK_REPORT {task}: PARTIAL half of it is in"),
    );
    // A partial report files without closing: the worker holds the given-out
    // task (a non-holder's report would be fenced), and the task stays open.
    let row = c.task_by(&task);
    assert_eq!(row.fields["state"], text("ASSIGNED"));
    assert_eq!(row.fields["reportedBy"], text(AUTHOR));
    let V::Object(partial) = &row.fields["partialReport"] else {
        panic!("no partial report: {:?}", row.fields.get("partialReport"));
    };
    assert_eq!(partial["status"], text("PARTIAL"));
}

/// A dispatcher seat typing `agent ask` itself gives out nothing: the ask is
/// words only, and the answer says in one line that a DISPATCH line does it.
#[test]
fn asksteals_dispatcher_typed_ask_is_words() {
    check_dispatcher_hint(None, "T2", "full");
    check_dispatcher_hint(Some("T1"), "T1", "sampled");
}

fn check_dispatcher_hint(stored: Option<&str>, tier: &str, review: &str) {
    let c = Case::new();
    c.seed_seat(DISP, "dispatcher");
    let task = c.unassigned_task();
    if let Some(value) = stored {
        c.store()
            .update("tasks", &task, None, &mut |row| {
                row.fields.insert("tier".into(), text(value));
                Ok(Some(row.clone()))
            })
            .unwrap();
    }
    assert_eq!(c.task_by(&task).fields["tier"], text(tier));
    let actor = format!("agent:{DISP}");
    let out = c.run_cli(&[
        "agent",
        "ask",
        "--project",
        PROJECT,
        "--actor",
        &actor,
        "--agent",
        AUTHOR,
        "--from",
        DISP,
        "--task",
        &task,
        "--task-text",
        "Check the task",
        "--request-id",
        "disp-typed",
        "--model",
        "gpt-5.6-sol",
    ]);
    assert!(
        out.status.success(),
        "{} {}",
        out.stderr_str(),
        out.stdout_str()
    );
    let asked: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(asked["taskChanged"], serde_json::Value::Bool(false));
    assert!(asked["assignee"].is_null());
    let row = c.task_by(&task);
    assert_eq!(row.fields["state"], text("READY"));
    assert_eq!(row.fields["tier"], text(tier));
    assert!(
        !matches!(row.fields.get("assignee"), Some(V::String(seat)) if !seat.is_empty()),
        "still no assignee"
    );
    let question = c
        .rows("messages")
        .into_iter()
        .find(|row| {
            row.fields.get("task_id") == Some(&text(&task))
                && row.fields.get("to") == Some(&text(AUTHOR))
        })
        .unwrap();
    assert_eq!(question.fields["type"], text("QUESTION"));
    let stderr = out.stderr_str();
    let hinted: Vec<_> = stderr
        .lines()
        .filter(|line| line.contains("DISPATCH"))
        .collect();
    assert_eq!(hinted.len(), 1, "one line names the DISPATCH line");
    assert!(
        hinted[0].contains(&format!(
            "DISPATCH {task}: seat {AUTHOR}; tier {tier}; review {review}; reviewer any"
        )),
        "the line carries this task's values: {}",
        hinted[0]
    );
}

/// A reviewer's TASK_REPORT is refused with the sentence naming the
/// assignee, to the writer and to the leader; the task is untouched.
#[test]
fn asksteals_reviewer_report_refused() {
    let c = Case::new();
    let before = c.task();
    let asked = c.ok(REVIEWER, "question");
    let run_id = asked["runId"].as_str().unwrap().to_string();
    c.answer(
        REVIEWER,
        &run_id,
        &format!("TASK_REPORT {} : DONE all good", c.task),
    );
    c.assert_untouched(&before);
    let refused: Vec<_> = c
        .rows("messages")
        .into_iter()
        .filter(|row| {
            matches!(row.fields.get("body"), Some(V::Object(body))
                if body.get("kind") == Some(&text("report_not_registered")))
        })
        .collect();
    assert_eq!(refused.len(), 2, "writer and leader are told");
    for row in &refused {
        let V::Object(body) = &row.fields["body"] else {
            panic!()
        };
        let V::String(sentence) = &body["text"] else {
            panic!()
        };
        assert!(
            sentence.contains(&c.task) && sentence.contains(AUTHOR),
            "the sentence names the task and its assignee: {sentence}"
        );
    }
}

#[test]
fn promises_accepted_handover_turn_retires_the_reminder() {
    let case = Case::new();
    let moved = case.run_cli(&[
        "task",
        "hand-over",
        &case.task,
        "--agent",
        FRESH,
        "--project",
        PROJECT,
        "--actor",
        ME,
    ]);
    assert!(moved.status.success(), "{}", moved.stderr_str());
    let pending = wefton_state_ports::reminders::HANDOVER_PENDING;
    assert_eq!(case.task().fields.get(pending), Some(&V::Bool(true)));
    let ask = case.ok(FRESH, "start-new-seat");
    let run = ask["runId"].as_str().unwrap();
    case.answer(FRESH, run, "Acknowledged. Work is underway.");
    assert_eq!(
        case.task().fields.get(pending),
        None,
        "the accepted turn answered for this assignment"
    );
}

#[test]
fn session_skills_worker_and_reviewer_choose_separately_on_real_turns() {
    let c = Case::new();
    // An approved skill has to live outside the protected data directory.
    let skills = tempfile::tempdir().unwrap();
    let store = c.store();
    let approvals =
        [("worker-check", "worker"), ("reviewer-check", "reviewer")].map(|(name, role)| {
            let folder = skills.path().join(name);
            std::fs::create_dir_all(&folder).unwrap();
            let body =
                format!("---\nname: {name}\ndescription: Check the task\n---\nInstructions.\n");
            std::fs::write(folder.join("SKILL.md"), &body).unwrap();
            let hash = wefton_skill_rules::format::version_hash(body.as_bytes(), &[]).unwrap();
            wefton_state_ports::store::AuditedChange::Insert {
                collection: "skills".into(),
                record: InsertRecord {
                    id: name.into(),
                    fields: [
                        ("description".into(), text("Check the task")),
                        ("folder".into(), text(folder.to_str().unwrap())),
                        ("hash".into(), text(&hash)),
                        ("role".into(), text(role)),
                        ("approvedBy".into(), text(ME)),
                    ]
                    .into(),
                },
            }
        });
    store.commit_batch(&approvals).unwrap();
    let worker = c.ok(AUTHOR, "skill-worker");
    c.answer(AUTHOR, worker["runId"].as_str().unwrap(), "done");
    let reviewer = c.ok(REVIEWER, "skill-reviewer");
    c.answer(REVIEWER, reviewer["runId"].as_str().unwrap(), "done");
    let choices = store.get("task-skill-choices", &c.task).unwrap().unwrap();
    assert_eq!(
        choices.fields.get("worker"),
        Some(&V::Array(vec![text("worker-check")]))
    );
    assert_eq!(
        choices.fields.get("reviewer"),
        Some(&V::Array(vec![text("reviewer-check")]))
    );
    let first_prompt = Runtime(c.h.data_dir().to_path_buf())
        .script()
        .lock()
        .unwrap()
        .prompts[0]
        .clone();
    let folder = skills.path().join("new-check");
    std::fs::create_dir_all(&folder).unwrap();
    let body = "---\nname: new-check\ndescription: Check the task\n---\nInstructions.\n";
    std::fs::write(folder.join("SKILL.md"), body).unwrap();
    let hash = wefton_skill_rules::format::version_hash(body.as_bytes(), &[]).unwrap();
    store
        .insert(
            "skills",
            &InsertRecord {
                id: "new-check".into(),
                fields: [
                    ("description".into(), text("Check the task")),
                    ("folder".into(), text(folder.to_str().unwrap())),
                    ("hash".into(), text(&hash)),
                    ("role".into(), text("worker")),
                    ("approvedBy".into(), text(ME)),
                ]
                .into(),
            },
        )
        .unwrap();
    c.seed_seat(DISP, "dispatcher");
    c.set_task(vec![("assignee", text(DISP)), ("state", text("ASSIGNED"))]);
    let dispatch = c.ok_as(DISP, AUTHOR, &c.task, "skill-dispatch");
    c.answer(
        DISP,
        dispatch["runId"].as_str().unwrap(),
        &format!(
            "DISPATCH {}: seat {AUTHOR}; tier T1; review sampled; reviewer any; skills new-check",
            c.task
        ),
    );
    assert!(store.get("task-skill-choices", &c.task).unwrap().is_none());
    let again = c.ok(AUTHOR, "skill-worker-again");
    c.answer(AUTHOR, again["runId"].as_str().unwrap(), "done");
    let continued_prompt = Runtime(c.h.data_dir().to_path_buf())
        .script()
        .lock()
        .unwrap()
        .prompts
        .last()
        .unwrap()
        .clone();
    // A new approval is readable on demand without replacing the pick
    // already saved for this conversation.
    assert!(continued_prompt.contains("/opt/wefton/skills/worker-check/SKILL.md"));
    assert!(continued_prompt.contains("/opt/wefton/other-skills/new-check/SKILL.md"));
    assert!(!continued_prompt.contains("/opt/wefton/skills/new-check/SKILL.md"));
    assert!(!continued_prompt.contains("reviewer-check"));
    assert!(store.get("task-skill-choices", &c.task).unwrap().is_none());
    let moved = c.run_cli(&[
        "task",
        "hand-over",
        &c.task,
        "--agent",
        FRESH,
        "--project",
        PROJECT,
        "--actor",
        ME,
    ]);
    assert!(moved.status.success(), "{}", moved.stderr_str());
    let fresh = c.ok(FRESH, "skill-worker-fresh");
    c.answer(FRESH, fresh["runId"].as_str().unwrap(), "done");
    let choices = store.get("task-skill-choices", &c.task).unwrap().unwrap();
    assert_eq!(
        choices.fields.get("worker"),
        Some(&V::Array(vec![text("new-check")]))
    );
    let prompt = Runtime(c.h.data_dir().to_path_buf())
        .script()
        .lock()
        .unwrap()
        .prompts
        .last()
        .unwrap()
        .clone();
    let prefix = |s: &str| {
        s.find("sources: ")
            .and_then(|start| s[start..].find('\n').map(|end| start + end))
            .unwrap()
    };
    assert_eq!(
        &first_prompt[..prefix(&first_prompt)],
        &continued_prompt[..prefix(&continued_prompt)]
    );
    assert!(first_prompt.contains("/opt/wefton/skills/worker-check/SKILL.md"));
    assert!(!first_prompt.contains("new-check"));
    assert!(prompt.contains("/opt/wefton/skills/new-check/SKILL.md"));
    assert!(prompt.contains("/opt/wefton/other-skills/worker-check/SKILL.md"));
}
