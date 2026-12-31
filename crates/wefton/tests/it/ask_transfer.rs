#![cfg(target_os = "linux")]

//! An ask is a question or an order about a task: assigned work it changes
//! only for the seat that holds it; work with no assignee yet it gives to
//! a worker seat when a person or the live leader asks, or the host carries
//! out a DISPATCH line. To anybody else it is a plain question. Giving
//! assigned work to another seat is done by `task hand-over` (and the
//! dispatch flow, `agent spawn` with new work).
//!
//! These tests walk the real entries: `agent ask` and `task hand-over`
//! through the installed CLI, epochs and fences through the services.

use crate::harness::{
    Prod,
    ext::{CliOutput, run_wefton},
    review_loop::{AUTHOR, FRESH, LEADER, PROJECT, REVIEWER, number, text},
};
use wefton_feature_ports::messages::{
    MessageRecovery, MessageService, ReplySettlement, reply_settlement_audit,
};
use wefton_foundation::core_error::JsonValue as V;
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord};

struct Case {
    h: Prod,
    task: String,
}

fn ask(root: &std::path::Path, task: &str, to: &str, id: &str) -> CliOutput {
    ask_as(root, task, to, LEADER, id)
}

fn ask_as(root: &std::path::Path, task: &str, to: &str, from: &str, id: &str) -> CliOutput {
    run_wefton(
        root,
        &[
            "agent",
            "ask",
            "--project",
            PROJECT,
            "--actor",
            "human:alice",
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
        ],
    )
}

fn handover(root: &std::path::Path, task: &str, to: &str) -> CliOutput {
    run_wefton(
        root,
        &[
            "task",
            "hand-over",
            task,
            "--agent",
            to,
            "--project",
            PROJECT,
            "--actor",
            "human:alice",
        ],
    )
}

impl Case {
    fn new() -> Self {
        let h = Prod::new();
        h.seed_project(PROJECT);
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
        let V::Object(task) = h
            .handles()
            .create_task(
                PROJECT,
                "human:alice",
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
    fn worker(&self, agent: &str, words: &[&str]) -> (bool, Vec<u8>) {
        let scope = wefton::worker_serve::WorkerScope {
            root: self.h.data_dir().to_str().unwrap().to_owned(),
            project: PROJECT.to_owned(),
            agent: agent.to_owned(),
            role: "worker".to_owned(),
            task: String::new(),
            turn: String::new(),
        };
        let args: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
        wefton::worker_serve::serve_admitted_request(&scope, &args)
    }
    fn ask(&self, to: &str, id: &str) -> CliOutput {
        ask(self.h.data_dir(), &self.task, to, id)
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
    fn give(&self, to: &str) -> CliOutput {
        let result = handover(self.h.data_dir(), &self.task, to);
        assert!(
            result.status.success(),
            "{} {}",
            result.stderr_str(),
            result.stdout_str()
        );
        result
    }
    /// The task stands as the fixture left it: assignee, epoch, no moves.
    fn unchanged(&self) {
        let task = self.task();
        assert_eq!(task.fields["assignee"], text(AUTHOR));
        assert_eq!(task.fields["state"], text("ASSIGNED"));
        assert_eq!(task.fields["ownerEpoch"], number(3));
        assert!(
            !task.fields.contains_key("handovers"),
            "no move was recorded: {:?}",
            task.fields.get("handovers")
        );
    }
    /// Exactly one plain question waits for the seat.
    fn question_to(&self, to: &str) {
        let messages = self.rows("messages");
        let queued: Vec<_> = messages
            .iter()
            .filter(|row| {
                row.fields["delivery_state"] == text("QUEUED") && row.fields["to"] == text(to)
            })
            .collect();
        assert_eq!(queued.len(), 1, "one question: {messages:?}");
        assert_eq!(queued[0].fields["type"], text("QUESTION"));
        assert_eq!(queued[0].fields["task_id"], text(&self.task));
    }
    /// The hand-over moved the seat: assignee, epoch, one history entry.
    fn moved(&self, to: &str) {
        let task = self.task();
        assert_eq!(task.fields["assignee"], text(to));
        assert_eq!(task.fields["state"], text("ASSIGNED"));
        assert_eq!(task.fields["ownerEpoch"], number(4));
        let V::Array(history) = &task.fields["handovers"] else {
            panic!()
        };
        assert_eq!(history.len(), 1);
        let V::Object(entry) = &history[0] else {
            panic!()
        };
        assert_eq!(entry["fromSeat"], text(AUTHOR));
        assert_eq!(entry["toSeat"], text(to));
        assert_eq!(entry["epochFrom"], number(3));
        assert_eq!(entry["epochTo"], number(4));
    }
    fn fault(&self, condition: &str) {
        let db = rusqlite::Connection::open(
            self.h
                .data_dir()
                .join("projects")
                .join(PROJECT)
                .join("wefton.db"),
        )
        .unwrap();
        db.execute_batch("DROP TRIGGER IF EXISTS interrupt_ask")
            .unwrap();
        if !condition.is_empty() {
            db.execute_batch(&format!(
                "CREATE TRIGGER interrupt_ask BEFORE UPDATE OF body ON records
                 WHEN NEW.collection='runs' AND json_extract(NEW.body,'$.step')='{condition}'
                 BEGIN SELECT RAISE(ABORT,'interrupted'); END;"
            ))
            .unwrap();
        }
    }
    /// The fixture seeds every seat as a worker; give-out needs a leader.
    fn make_leader(&self) {
        self.store()
            .update("agents", LEADER, None, &mut |row| {
                row.fields.insert("role".into(), text("leader"));
                Ok(Some(row.clone()))
            })
            .unwrap();
    }
    /// A task with no assignee yet, as `task create` leaves it (READY).
    fn unassigned_task(&self) -> String {
        let V::Object(task) = self
            .h
            .handles()
            .create_task(
                PROJECT,
                "human:alice",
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
    fn ok_as(&self, task: &str, to: &str, from: &str, id: &str) -> serde_json::Value {
        let result = ask_as(self.h.data_dir(), task, to, from, id);
        assert!(
            result.status.success(),
            "{} {}",
            result.stderr_str(),
            result.stdout_str()
        );
        serde_json::from_slice(&result.stdout).unwrap()
    }
    /// The give-out stands: assignee, ASSIGNED, one assignment message.
    fn given(&self, task: &str, to: &str) {
        let row = self.task_by(task);
        assert_eq!(row.fields["assignee"], text(to));
        assert_eq!(row.fields["state"], text("ASSIGNED"));
        let messages: Vec<_> = self
            .rows("messages")
            .into_iter()
            .filter(|row| row.fields.get("task_id") == Some(&text(task)))
            .collect();
        assert_eq!(messages.len(), 1, "one assignment: {messages:?}");
        assert_eq!(messages[0].fields["type"], text("TASK_ASSIGN"));
        assert_eq!(messages[0].fields["to"], text(to));
    }
}

#[test]
fn tierflag_ask_uses_the_stored_brief() {
    let case = Case::new();
    let run = |extra: &[&str]| {
        let mut args = vec![
            "agent",
            "ask",
            "--project",
            PROJECT,
            "--actor",
            "human:alice",
            "--agent",
            AUTHOR,
            "--from",
            LEADER,
            "--task",
            &case.task,
        ];
        args.extend_from_slice(extra);
        run_wefton(case.h.data_dir(), &args)
    };
    let asked = run(&["--tier", "T3", "--request-id", "brief-only"]);
    assert!(asked.status.success(), "{}", asked.stderr_str());
    let messages = case.rows("messages");
    let assigned = messages
        .iter()
        .find(|row| row.fields["type"] == text("TASK_ASSIGN"))
        .unwrap();
    let V::Object(body) = &assigned.fields["body"] else {
        panic!()
    };
    assert_eq!(body["useStoredTaskBrief"], V::Bool(true));
    assert_eq!(body["text"], text("Read the stored task brief."));
    assert_eq!(case.task().fields["tier"], text("T3"));
    case.store()
        .update("tasks", &case.task, None, &mut |row| {
            row.fields.insert("dispatchedBy".into(), text("dispatcher"));
            row.fields.insert(
                "reviewPlan".into(),
                V::Object(
                    [
                        ("review".into(), text("full")),
                        ("reviewer".into(), text("any")),
                    ]
                    .into(),
                ),
            );
            Ok(None)
        })
        .unwrap();
    let refused_tier = run(&["--tier", "T1"]);
    assert!(
        refused_tier.stderr_str().contains("existing review plan"),
        "{}",
        refused_tier.stderr_str()
    );
    assert_eq!(case.task().fields["tier"], text("T3"));
    assert_eq!(case.rows("messages"), messages);

    let refused = run(&["--task-text", "A different brief"]);
    assert!(!refused.status.success());
    for value in ["task_brief_conflict", "Check the task", "A different brief"] {
        assert!(
            refused.stderr_str().contains(value),
            "{}",
            refused.stderr_str()
        );
    }
    assert_eq!(case.rows("messages"), messages);

    // A supplied brief fills a blank task once. Disk failure later in the
    // ask can replay the same task and enqueue the same request.
    case.store()
        .update("tasks", &case.task, None, &mut |row| {
            row.fields.remove("description");
            row.fields.remove("briefSha256");
            Ok(None)
        })
        .unwrap();
    let refused = run(&[]);
    assert!(refused.stderr_str().contains("task_brief_missing"));
    let args = ["--task-text", "First brief", "--request-id", "fill-brief"];
    case.fault("message_planned");
    assert!(!run(&args).status.success());
    assert_eq!(case.task().fields["description"], text("First brief"));
    assert_eq!(case.rows("messages"), messages);
    case.fault("");
    assert!(run(&args).status.success());
    assert!(run(&args).status.success());
    assert_eq!(case.task().fields["description"], text("First brief"));
    assert_eq!(case.rows("messages").len(), messages.len() + 1);
}

#[test]
fn ask_leaves_task_handover_moves_it() {
    let c = Case::new();
    let asked = c.ok(REVIEWER, "ask");
    assert_eq!(asked["taskChanged"], serde_json::Value::Bool(false));
    assert_eq!(asked["assignee"], serde_json::Value::String(AUTHOR.into()));
    c.unchanged();
    c.question_to(REVIEWER);
    let again = c.ask(FRESH, "ask-fresh");
    assert!(again.status.success(), "{}", again.stderr_str());
    assert!(
        again.stderr_str().contains("task hand-over")
            && again.stderr_str().contains(&c.task)
            && again.stderr_str().contains(FRESH),
        "the answer names the move with this task's values: {}",
        again.stderr_str()
    );
    c.give(REVIEWER);
    c.moved(REVIEWER);
    let history = (0..64)
        .map(|n| V::Object([("requestId".into(), text(&format!("prior-{n}")))].into()))
        .collect::<Vec<_>>();
    c.store()
        .update("tasks", &c.task, None, &mut |row| {
            row.fields
                .insert("handovers".into(), V::Array(history.clone()));
            row.fields.insert("handoversDropped".into(), number(2));
            Ok(Some(row.clone()))
        })
        .unwrap();
    c.give(AUTHOR);
    let task = c.task();
    assert_eq!(task.fields["handoversDropped"], number(3));
    let V::Array(entries) = &task.fields["handovers"] else {
        panic!()
    };
    assert_eq!(entries.len(), 64);
    assert_eq!(entries[..63], history[1..]);
}

#[test]
fn same_request_id_one_question() {
    let c = Case::new();
    let first = c.ok(REVIEWER, "same");
    let task = c.task();
    let messages = c.rows("messages");
    assert_eq!(c.ok(REVIEWER, "same")["runId"], first["runId"]);
    assert_eq!(c.task(), task);
    assert_eq!(c.rows("messages"), messages);
    c.unchanged();
    c.question_to(REVIEWER);
}

#[test]
fn handover_refused_while_owner_live() {
    let c = Case::new();
    c.ok(AUTHOR, "initial");
    let id = c.rows("messages")[0].id.clone();
    c.store()
        .insert(
            "runner-running",
            &InsertRecord {
                id: format!("{PROJECT}:{AUTHOR}"),
                fields: [("message_id".into(), text(&id))].into(),
            },
        )
        .unwrap();
    // A question needs no idle seat.
    c.ok(REVIEWER, "question-while-live");
    c.unchanged();
    // A move waits for the running turn.
    let before = [c.rows("tasks"), c.rows("messages")];
    let refusal = handover(c.h.data_dir(), &c.task, REVIEWER);
    assert!(!refusal.status.success());
    assert!(
        refusal.stderr_str().contains("handover_owner_busy"),
        "{}",
        refusal.stderr_str()
    );
    assert!(refusal.stderr_str().contains("回合"));
    assert_eq!(before, [c.rows("tasks"), c.rows("messages")]);
    c.store()
        .delete("runner-running", &format!("{PROJECT}:{AUTHOR}"), None)
        .unwrap();
    c.give(REVIEWER);
    c.moved(REVIEWER);
}

#[test]
fn handover_fences_old_owner() {
    let c = Case::new();
    c.ok(AUTHOR, "initial");
    let id = c.rows("messages")[0].id.clone();
    let addressed = vec![id.clone()];
    let staged = ReplySettlement {
        project_id: PROJECT.into(),
        agent_id: AUTHOR.into(),
        turn_id: "turn-a".into(),
        runtime_session_id: "session-a".into(),
        reply: "stale reply".into(),
        audit: reply_settlement_audit(PROJECT, AUTHOR, &id, "session-a", "turn-a", &addressed)
            .unwrap(),
        message_id: id.clone(),
        early: false,
        addressed_message_ids: addressed,
    };
    let settlement = c.h.production_settlement();
    settlement.stage_reply(&staged).unwrap();
    c.give(REVIEWER);
    // The hand-over sends no notice: the old seat's queued work is fenced
    // by the new epoch when it is delivered, reported, or settled.
    let old = c.store().get("messages", &id).unwrap().unwrap();
    assert_eq!(old.fields["delivery_state"], text("QUEUED"));
    c.moved(REVIEWER);
    let actor = format!("agent:{AUTHOR}");
    let messages = c.h.handles();
    let report = messages
        .report_task_at_epoch(&c.task, &actor, &[], &[], Some("PARTIAL"), 3)
        .unwrap_err();
    assert_eq!(report.details["reason"], text("task_owner_fenced"));
    let delivery = messages
        .advance_delivery(
            &id,
            &actor,
            wefton_contracts::proto_vocab::DeliveryState::Routed,
            None,
        )
        .unwrap_err();
    assert_eq!(delivery.details["reason"], text("task_owner_fenced"));
    let stale = settlement.settle_reply(&staged).unwrap_err();
    assert_eq!(stale.details["reason"], text("task_owner_fenced"));
    assert!(c.rows("settled-replies").is_empty());
    messages
        .report_task_at_epoch(
            &c.task,
            &format!("agent:{REVIEWER}"),
            &[],
            &[],
            Some("PARTIAL"),
            4,
        )
        .unwrap();
}

#[test]
fn aba_stale_epoch_refused() {
    let c = Case::new();
    c.give(REVIEWER);
    // The way back needs its own hand-over; asking never moves.
    c.give(AUTHOR);
    let before = c.task();
    assert_eq!(before.fields["ownerEpoch"], number(5));
    let actor = format!("agent:{AUTHOR}");
    let messages = c.h.handles();
    let stale = messages
        .report_task_at_epoch(&c.task, &actor, &[], &[], Some("PARTIAL"), 3)
        .unwrap_err();
    assert_eq!(stale.details["reason"], text("task_owner_fenced"));
    assert_eq!(c.task(), before);
    messages
        .report_task_at_epoch(&c.task, &actor, &[], &[], Some("PARTIAL"), 5)
        .unwrap();
}

#[test]
fn crash_between_reserve_and_send() {
    let c = Case::new();
    let before = c.task();
    c.fault("message_planned");
    let failure = c.ask(REVIEWER, "interrupt");
    assert!(!failure.status.success());
    assert_eq!(c.task(), before);
    assert!(c.rows("messages").is_empty());
    assert_eq!(c.rows("runs")[0].fields["step"], text("task"));
    c.fault("");
    c.ok(REVIEWER, "interrupt");
    c.unchanged();
    c.question_to(REVIEWER);
}

#[test]
fn duplicate_ask_after_restart_one_question() {
    let c = Case::new();
    c.fault("message_planned");
    assert!(!c.ask(REVIEWER, "again").status.success());
    c.unchanged();
    assert_eq!(c.rows("runs")[0].fields["step"], text("task"));
    c.fault("");
    let first = c.ok(REVIEWER, "again");
    assert_eq!(c.ok(REVIEWER, "again")["runId"], first["runId"]);
    c.unchanged();
    c.question_to(REVIEWER);
}

#[test]
fn two_seats_asked_task_unchanged() {
    let c = Case::new();
    c.ok(REVIEWER, "to-reviewer");
    c.ok(FRESH, "to-fresh");
    c.unchanged();
    let messages = c.rows("messages");
    assert_eq!(messages.len(), 2);
    assert!(
        messages
            .iter()
            .all(|row| row.fields["type"] == text("QUESTION"))
    );
}

/// A crash between the transfer's writes moves nothing: the retry with the
/// same request id completes the one give-out.
#[test]
fn crash_between_transfer_writes_giveout() {
    let c = Case::new();
    c.make_leader();
    let task = c.unassigned_task();
    let before = c.task_by(&task);
    c.fault("transferred");
    let failure = ask_as(c.h.data_dir(), &task, AUTHOR, LEADER, "interrupt");
    assert!(!failure.status.success());
    assert_eq!(c.task_by(&task), before);
    assert!(c.rows("messages").is_empty());
    assert_eq!(c.rows("runs")[0].fields["step"], text("task"));
    c.fault("");
    c.ok_as(&task, AUTHOR, LEADER, "interrupt");
    c.given(&task, AUTHOR);
}

/// A crash after the transfer but before the send still assigns once: the
/// retry sends the one assignment and writes nothing more.
#[test]
fn duplicate_ask_after_restart_one_giveout() {
    let c = Case::new();
    c.make_leader();
    let task = c.unassigned_task();
    c.fault("message_planned");
    assert!(
        !ask_as(c.h.data_dir(), &task, AUTHOR, LEADER, "again")
            .status
            .success()
    );
    assert_eq!(c.task_by(&task).fields["assignee"], text(AUTHOR));
    assert_eq!(c.rows("runs")[0].fields["step"], text("transferred"));
    assert!(c.rows("messages").is_empty());
    c.fault("");
    let first = c.ok_as(&task, AUTHOR, LEADER, "again");
    assert_eq!(
        c.ok_as(&task, AUTHOR, LEADER, "again")["runId"],
        first["runId"]
    );
    c.given(&task, AUTHOR);
}

/// Two seats asked at once for work with no assignee: exactly one gets it,
/// and the late one is refused and told who has it. Both gate reads land
/// before either write: the project lock is held while both asks start, so
/// both read the unassigned task and wait, then one wins the lock and the
/// other finds the task already given out.
#[test]
fn concurrent_giveouts_one_winner_names_holder() {
    let c = Case::new();
    c.make_leader();
    let task = c.unassigned_task();
    let lock =
        wefton_state_ports::store::project_lock::ProjectLock::acquire(c.store(), PROJECT).unwrap();
    let root = c.h.data_dir();
    let task_id = task.as_str();
    let results = std::thread::scope(|scope| {
        let first = scope.spawn(move || ask_as(root, task_id, AUTHOR, LEADER, "to-author"));
        let second = scope.spawn(move || ask_as(root, task_id, FRESH, LEADER, "to-fresh"));
        // Both asks are past their gate reads and wait for the lock: seven
        // seconds against a one-second start, inside the ten-second wait.
        std::thread::sleep(std::time::Duration::from_secs(7));
        drop(lock);
        [first.join().unwrap(), second.join().unwrap()]
    });
    let win = results.iter().position(|r| r.status.success()).unwrap();
    let winner = [AUTHOR, FRESH][win];
    let lost = &results[1 - win];
    assert!(!lost.status.success());
    assert!(
        lost.stderr_str().contains("task_owner_changed"),
        "{}",
        lost.stderr_str()
    );
    assert!(
        lost.stderr_str().contains(winner),
        "the loser is told who has it: {}",
        lost.stderr_str()
    );
    c.given(&task, winner);
    assert_eq!(c.rows("runs").len(), 1, "the loser queued nothing");
}

#[test]
fn handover_with_unreadable_history_moves_nothing() {
    let c = Case::new();
    c.store()
        .update("tasks", &c.task, None, &mut |row| {
            row.fields.insert("handovers".into(), text("damaged"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let before = c.task();
    let result = handover(c.h.data_dir(), &c.task, REVIEWER);
    assert!(!result.status.success());
    assert!(
        result.stderr_str().contains("transfer_data_invalid"),
        "{}",
        result.stderr_str()
    );
    assert_eq!(c.task(), before);
    assert!(c.rows("messages").is_empty());
}

#[test]
fn ask_with_unreadable_history_still_asks() {
    let c = Case::new();
    c.store()
        .update("tasks", &c.task, None, &mut |row| {
            row.fields.insert("handovers".into(), text("damaged"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    // A question reads no history.
    c.ok(REVIEWER, "ask");
    assert_eq!(c.task().fields["assignee"], text(AUTHOR));
    assert_eq!(c.task().fields["ownerEpoch"], number(3));
    c.question_to(REVIEWER);
}

#[test]
fn manual_report_carries_assignment_epoch() {
    let c = Case::new();
    c.give(REVIEWER);
    let actor = format!("agent:{REVIEWER}");
    let report = |epoch: &str| {
        c.h.run_cli(&[
            "task",
            "report",
            &c.task,
            "--actor",
            &actor,
            "--summary",
            "PARTIAL",
            "--owner-epoch",
            epoch,
        ])
    };
    let omitted = c.h.run_cli(&[
        "task",
        "report",
        &c.task,
        "--actor",
        &actor,
        "--summary",
        "PARTIAL",
    ]);
    assert!(!omitted.status.success());
    let message = omitted.stderr_str();
    assert!(message.contains("task_owner_fenced"), "{message}");
    assert!(
        message.contains("--owner-epoch") && message.contains("指派"),
        "{message}"
    );
    let stale = report("3");
    assert!(!stale.status.success());
    assert!(
        stale.stderr_str().contains("task_owner_fenced"),
        "{}",
        stale.stderr_str()
    );
    let current = report("4");
    assert!(current.status.success(), "{}", current.stderr_str());
}

#[test]
fn handover_fences_journal_replay() {
    use wefton_contracts::{
        proto_envelope::Envelope,
        proto_vocab::{MessagePriority, MessageType},
    };
    use wefton_messages::tasks_messages::{
        recovery_journal::{StagedReply, recovery_journal, stage_reply, staged_for_work},
        recovery_ops::commit_staged_reply,
    };

    let c = Case::new();
    c.ok(AUTHOR, "initial");
    let id = c.rows("messages")[0].id.clone();
    let journal = recovery_journal(c.h.state_inputs().state.clone())
        .scoped(PROJECT)
        .unwrap();
    stage_reply(
        &journal,
        &StagedReply {
            request_id: "turn-a".into(),
            run_id: "run-a".into(),
            owner_epoch: 1,
            finalized: false,
            reply: Envelope {
                schema_version: "1".into(),
                message_id: id.clone(),
                project_id: PROJECT.into(),
                from: format!("agent:{AUTHOR}"),
                to: LEADER.into(),
                message_type: MessageType::Answer,
                body: [("reply".into(), text("stale reply"))].into(),
                idempotency_key: "answer-a".into(),
                task_id: Some(c.task.clone()),
                thread_id: None,
                correlation_id: None,
                priority: MessagePriority::Normal,
                response_required: false,
                context_policy: None,
            },
        },
    )
    .unwrap();
    c.give(REVIEWER);
    let staged = staged_for_work(&journal, &id).unwrap().pop().unwrap();
    let before = c.rows("tasks_messages_recovery");
    assert!(c.rows("reply-settlements").is_empty());
    let error = commit_staged_reply(&c.h.production_settlement(), &staged).unwrap_err();
    assert_eq!(error.details["reason"], text("task_owner_fenced"));
    assert_eq!(c.rows("tasks_messages_recovery"), before);
    assert!(c.rows("reply-settlements").is_empty());
    assert!(c.rows("settled-replies").is_empty());
}

fn assignment(
    c: &Case,
) -> (
    wefton_messages::msg_send::MessageSender,
    wefton_messages::msg_send::SendRequest,
) {
    use wefton_messages::{
        msg_send::{SendRequest, message_sender},
        project_scope::scope_via_project_store,
        task_lifecycle::task_lifecycle,
    };
    let state = scope_via_project_store(&c.h.state_inputs().state, PROJECT).unwrap();
    let clock = c.h.execution_inputs().clock.clone();
    let tasks = task_lifecycle(state.clone(), c.h.handles(), c.h.handles(), clock.clone());
    let sender = message_sender(state, c.h.handles(), tasks, clock);
    let request = SendRequest {
        project_id: PROJECT.into(),
        from: LEADER.into(),
        to: AUTHOR.into(),
        message_type: wefton_contracts::proto_vocab::MessageType::TaskAssign,
        body: [("text".into(), text("Check the task"))].into(),
        task_id: Some(c.task.clone()),
        response_required: true,
        idempotency_key: "assignment".into(),
        priority: None,
        context_policy: None,
        actor: "human:alice".into(),
    };
    (sender, request)
}

#[test]
fn queued_assignment_replay_after_handover_is_fenced_and_read_only() {
    use wefton_messages::msg_send::send_message;
    if std::env::var_os("WEFTON_TEST_FENCED_REPLAY").is_none() {
        let output = wefton_testkit::command_from(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "ask_transfer::queued_assignment_replay_after_handover_is_fenced_and_read_only",
                "--nocapture",
            ])
            .env("WEFTON_TEST_FENCED_REPLAY", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let c = Case::new();
    let (sender, request) = assignment(&c);
    let sender = sender.with_ask_epoch(3);
    let id = send_message(&sender, &request).unwrap().record.id;
    c.give(REVIEWER);
    c.store()
        .update("tasks", &c.task, None, &mut |row| {
            row.fields.insert("state".into(), text("REPORTED"));
            row.fields.insert("blocked".into(), V::Bool(true));
            Ok(Some(row.clone()))
        })
        .unwrap();
    c.store()
        .update("messages", &id, None, &mut |row| {
            row.fields.insert("delivery_state".into(), text("QUEUED"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let snapshot = || {
        let rows = [
            c.rows("tasks"),
            c.rows("messages"),
            c.rows("message-sequences"),
            c.rows("audit-obligations"),
            c.rows(wefton_state_ports::stall_zero::DISPATCHES),
            c.rows(wefton_state_ports::stall_zero::REQUESTS),
            c.rows(wefton_state_ports::stall_zero::WAKE_OBLIGATIONS),
        ];
        let audit =
            c.h.state_inputs()
                .state
                .audit()
                .read_since(0, &mut |_| {})
                .unwrap();
        (rows, audit)
    };
    let before = snapshot();
    let error = send_message(&sender, &request).unwrap_err();
    assert_eq!(error.details["reason"], text("task_owner_fenced"));
    assert_eq!(snapshot(), before);
    // The replay fence also covers states that never reopen: an ASSIGNED task
    // skips the reopen branch, so only the replay fence can refuse this replay.
    c.store()
        .update("tasks", &c.task, None, &mut |row| {
            row.fields.insert("state".into(), text("ASSIGNED"));
            row.fields.insert("blocked".into(), V::Bool(false));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let before = snapshot();
    let error = send_message(&sender, &request).unwrap_err();
    assert_eq!(error.details["reason"], text("task_owner_fenced"));
    assert_eq!(snapshot(), before);
}

#[test]
fn assignment_replay_after_handover_is_read_only() {
    use wefton_messages::msg_send::{send_message, send_message_with_id};
    let c = Case::new();
    let (sender, mut request) = assignment(&c);
    let sender = sender.with_ask_epoch(3);
    let id = send_message(&sender, &request).unwrap().record.id;
    c.give(REVIEWER);
    let snapshot = || {
        [
            c.rows("tasks"),
            c.rows("messages"),
            c.rows("message-sequences"),
        ]
    };
    let before = snapshot();
    // The hand-over withdraws nothing: the replay is the original send,
    // still queued for the old seat, so the new epoch fences it. Either
    // way the replay writes nothing.
    let error = send_message(&sender, &request).unwrap_err();
    assert_eq!(error.details["reason"], text("task_owner_fenced"));
    assert_eq!(snapshot(), before);

    // Outside the key window the stale send is fenced, read-only: the
    // hand-over withdrew nothing, so the original send is still queued for
    // the old seat under the old epoch.
    c.store()
        .update("messages", &id, None, &mut |row| {
            row.fields
                .insert("queued_at".into(), text("2000-01-01T00:00:00.000Z"));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let before = snapshot();
    let error = send_message_with_id(&sender, &request, &id).unwrap_err();
    assert_eq!(error.details["reason"], text("task_owner_fenced"));
    assert_eq!(snapshot(), before);
    request.idempotency_key = "fresh".into();
    let error = send_message(&sender, &request).unwrap_err();
    assert_eq!(error.details["reason"], text("task_owner_fenced"));
    assert_eq!(snapshot(), before);
}

#[test]
fn explicit_zero_epoch_refuses_wrong_recipient_before_writes() {
    let c = Case::new();
    c.store()
        .update("tasks", &c.task, None, &mut |row| {
            row.fields.insert("ownerEpoch".into(), number(0));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let (sender, mut request) = assignment(&c);
    request.to = REVIEWER.into();
    let before = c.task();
    let error = wefton_messages::msg_send::send_message(&sender, &request).unwrap_err();
    assert_eq!(error.details["reason"], text("task_owner_fenced"));
    assert!(c.rows("messages").is_empty());
    assert!(c.rows("message-sequences").is_empty());
    assert_eq!(c.task(), before);
}

#[test]
fn assigned_worker_can_show_epoch_and_report() {
    let c = Case::new();
    c.give(REVIEWER);
    let worker = |agent: &str, args: &[&str]| {
        let scope = wefton::worker_serve::WorkerScope {
            root: c.h.data_dir().to_str().unwrap().to_owned(),
            project: PROJECT.to_owned(),
            agent: agent.to_owned(),
            role: "worker".to_owned(),
            task: String::new(),
            turn: String::new(),
        };
        let args: Vec<String> = args.iter().map(|word| (*word).to_owned()).collect();
        wefton::worker_serve::serve_admitted_request(&scope, &args)
    };
    let show = ["task", "show", &c.task, "--json"];
    assert!(!worker(AUTHOR, &show).0);
    let (ran, current) = worker(REVIEWER, &show);
    assert!(ran, "{}", String::from_utf8_lossy(&current));
    let task: serde_json::Value = serde_json::from_slice(&current).unwrap();
    let epoch = task["ownerEpoch"].as_u64().unwrap();
    assert_eq!(epoch, 4);
    // The command files nothing, with or without the epoch;
    // it answers the ready line and the task row never moves. Only the
    // turn's settle files the TASK_REPORT line.
    let before = c.task();
    for words in [
        [
            "task",
            "report",
            &c.task,
            "--summary",
            "PARTIAL",
            "--project",
            PROJECT,
        ]
        .as_slice(),
        [
            "task",
            "report",
            &c.task,
            "--summary",
            "PARTIAL",
            "--owner-epoch",
            &epoch.to_string(),
        ]
        .as_slice(),
    ] {
        let (ran, result) = worker(REVIEWER, words);
        assert!(ran, "{words:?}: {}", String::from_utf8_lossy(&result));
        let out = String::from_utf8(result).unwrap();
        assert!(out.contains("Not filed yet"), "{out}");
        assert!(
            out.contains(&format!("TASK_REPORT {}: PARTIAL", c.task)),
            "{out}"
        );
        assert_eq!(c.task(), before);
    }
}

#[test]
fn worker_task_show_json_returns_only_the_assigned_task() {
    let c = Case::new();
    let words = ["task", "show", &c.task, "--json"];
    let (ran, bytes) = c.worker(AUTHOR, &words);
    assert!(ran, "{}", String::from_utf8_lossy(&bytes));
    let task: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(task["ownerEpoch"], 3);
    assert_eq!(task["assignee"], AUTHOR);

    let (ran, bytes) = c.worker(REVIEWER, &words);
    assert!(!ran);
    let refusal = String::from_utf8(bytes).unwrap();
    assert!(refusal.contains("task show"), "{refusal}");
    assert!(!refusal.contains("ownerEpoch"), "{refusal}");
}

#[test]
fn worker_task_report_json_answers_the_final_line_without_filing() {
    let c = Case::new();
    let (ran, bytes) = c.worker(AUTHOR, &["task", "show", &c.task, "--json"]);
    assert!(ran, "{}", String::from_utf8_lossy(&bytes));
    let task: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let epoch = task["ownerEpoch"].as_u64().unwrap().to_string();
    let words = [
        "task",
        "report",
        &c.task,
        "--json",
        "--summary",
        "PARTIAL",
        "--owner-epoch",
        &epoch,
    ];
    let before = c.task();
    // A foreign seat's report stays refused, and writes nothing.
    let (ran, refusal) = c.worker(REVIEWER, &words);
    assert!(!ran);
    assert!(!refusal.is_empty());
    assert_eq!(c.task(), before);
    let (ran, refusal) = c.worker(
        AUTHOR,
        &[
            "task",
            "report",
            &c.task,
            "--json",
            "--actor",
            "agent:other",
            "--summary",
            "PARTIAL",
            "--owner-epoch",
            &epoch,
        ],
    );
    assert!(!ran);
    assert!(!refusal.is_empty());
    assert_eq!(c.task(), before);
    // The own seat's report answers the final line in JSON
    // and files nothing, however often it is retried.
    for _ in 0..2 {
        let (ran, bytes) = c.worker(AUTHOR, &words);
        assert!(ran, "{}", String::from_utf8_lossy(&bytes));
        let answer: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(answer["ok"], true, "{answer}");
        assert_eq!(
            answer["finalLine"],
            format!("TASK_REPORT {}: PARTIAL", c.task),
            "{answer}"
        );
        assert_eq!(c.task(), before);
    }
}

#[test]
fn worker_task_json_refuses_extra_flags_with_a_sentence() {
    let c = Case::new();
    let before = c.task();
    for command in ["show", "precheck", "report"] {
        for flag in ["--nope", "--data-dir", "--force", "--brief-raw"] {
            let (ran, bytes) = c.worker(AUTHOR, &["task", command, &c.task, "--json", flag]);
            assert!(!ran, "{command} {flag}");
            let refusal = String::from_utf8(bytes).unwrap();
            assert!(refusal.contains("worker_task_refused"), "{refusal}");
            assert!(refusal.contains(flag), "{refusal}");
            assert!(refusal.contains("The worker channel refused"), "{refusal}");
            assert_eq!(c.task(), before);
        }
    }
}

#[test]
fn ask_uses_message_sequence_fallback() {
    let c = Case::new();
    c.ok(AUTHOR, "first");
    let id = c.rows("messages")[0].id.clone();
    for (collection, id) in [("messages", id.as_str()), ("message-sequences", PROJECT)] {
        c.store()
            .update(collection, id, None, &mut |row| {
                row.fields.insert("seq".into(), text("invalid"));
                Ok(Some(row.clone()))
            })
            .unwrap();
    }
    c.ok(REVIEWER, "question");
    c.unchanged();
    c.question_to(REVIEWER);
    // One send went out, so the fallback counter restarts at one.
    assert_eq!(c.rows("message-sequences")[0].fields["seq"], number(1));
}

#[test]
fn sequence_bump_during_ask_is_harmless() {
    let c = Case::new();
    c.ok(AUTHOR, "first");
    let db = rusqlite::Connection::open(
        c.h.data_dir()
            .join("projects")
            .join(PROJECT)
            .join("wefton.db"),
    )
    .unwrap();
    // Simulate a version change after the run was reserved.
    db.execute_batch(
        "CREATE TRIGGER bump_sequence AFTER INSERT ON records WHEN NEW.collection='runs'
         BEGIN UPDATE records SET version=version+1 WHERE collection='message-sequences'; END;",
    )
    .unwrap();
    // A question plans no transfer, so the bump conflicts with nothing.
    c.ok(REVIEWER, "question");
    c.unchanged();
    c.question_to(REVIEWER);
    db.execute_batch("DROP TRIGGER bump_sequence").unwrap();
    c.ok(FRESH, "another");
    c.unchanged();
}

#[test]
fn r7_ask_transfer_tracks_held_by_and_prevents_ping_pong_reset() {
    use wefton_feature_ports::agents::AgentService;
    use wefton_feature_ports::sessions::AskRequest;
    let c = Case::new();
    c.h.state_inputs()
        .state
        .store()
        .update("projects", PROJECT, None, &mut |row| {
            row.fields.insert(
                "policy".into(),
                V::Object(
                    [(
                        "review".into(),
                        V::Object([("max_rework_rounds".into(), number(3))].into()),
                    )]
                    .into(),
                ),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    c.store()
        .update("tasks", &c.task, None, &mut |row| {
            row.fields.insert("reworkRound".into(), number(3));
            row.fields
                .insert("reworkLimitReached".into(), V::Bool(true));
            Ok(Some(row.clone()))
        })
        .unwrap();
    c.store()
        .insert(
            "review_fix_loops",
            &wefton_state_ports::store::InsertRecord {
                id: c.task.clone(),
                fields: [
                    ("task_id".into(), text(&c.task)),
                    ("status".into(), text("needs_owner")),
                    ("limit".into(), number(3)),
                    ("charged".into(), number(3)),
                    ("base_round".into(), number(0)),
                ]
                .into(),
            },
        )
        .unwrap();
    let ask_move = |to: &str, req_id: &str| {
        c.h.handles()
            .begin_ask(&AskRequest {
                task_tier: None,
                routing: None,
                agent: to.into(),
                text: "take it".into(),
                actor: "human:alice".into(),
                project_id: Some(PROJECT.into()),
                from: Some(LEADER.into()),
                request_id: Some(req_id.into()),
                task: Some(c.task.clone()),
                task_assign: true,
                write: false,
                model: None,
                effort: None,
                named_choice: Default::default(),
                timeout_min: None,
                context: None,
                ignore_quota: false,
                kind: Some("dispatch".into()),
                files: vec![],
            })
            .unwrap();
    };
    // Fresh seat FRESH: AUTHOR goes into heldBy and cycle resets to 0/3.
    ask_move(FRESH, "dispatch:r7:to-fresh");
    let after_fresh = c.task();
    let loop_fresh = c.store().get("review_fix_loops", &c.task).unwrap().unwrap();
    assert_eq!(after_fresh.fields["assignee"], text(FRESH));
    assert_eq!(after_fresh.fields["reworkRound"], number(0));
    assert_eq!(after_fresh.fields["reworkLimitReached"], V::Bool(false));
    assert_eq!(loop_fresh.fields["status"], text("open"));
    assert_eq!(loop_fresh.fields["charged"], number(0));
    assert_eq!(loop_fresh.fields["limit"], number(3));
    assert!(matches!(
        after_fresh.fields.get("heldBy"),
        Some(V::Array(items)) if items.contains(&text(AUTHOR))
    ));

    // Spend FRESH's cycle and transfer back to AUTHOR: counters stay spent.
    c.store()
        .update("tasks", &c.task, None, &mut |row| {
            row.fields.insert("reworkRound".into(), number(3));
            row.fields
                .insert("reworkLimitReached".into(), V::Bool(true));
            Ok(Some(row.clone()))
        })
        .unwrap();
    c.store()
        .update("review_fix_loops", &c.task, None, &mut |row| {
            row.fields.insert("status".into(), text("needs_owner"));
            row.fields.insert("charged".into(), number(3));
            Ok(Some(row.clone()))
        })
        .unwrap();
    ask_move(AUTHOR, "dispatch:r7:back-to-author");
    let after_back = c.task();
    let loop_back = c.store().get("review_fix_loops", &c.task).unwrap().unwrap();
    assert_eq!(after_back.fields["assignee"], text(AUTHOR));
    assert_eq!(after_back.fields["reworkRound"], number(3));
    assert_eq!(loop_back.fields["status"], text("needs_owner"));
    assert_eq!(loop_back.fields["charged"], number(3));
    assert!(matches!(
        after_back.fields.get("heldBy"),
        Some(V::Array(items)) if !items.contains(&text(AUTHOR)) && items.contains(&text(FRESH))
    ));
}
