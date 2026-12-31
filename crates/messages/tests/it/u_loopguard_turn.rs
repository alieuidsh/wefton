//! Turn outcomes, progress fingerprints,
//! hop budgets and the partial-report contract breach, through the
//! production `report_task` entry point.

use crate::task_lifecycle_fakes::*;
use wefton_contracts::proto_vocab::TaskState;
use wefton_foundation::core_error::JsonValue;
use wefton_messages::task_lifecycle::loopguard::{
    self, NextAction, REASON_HOP_LIMIT, REASON_PARTIAL_BREACH,
};
use wefton_messages::task_lifecycle::{ReportScope, TaskReportRequest, delegate_task, report_task};

fn strict() -> ReportScope {
    ReportScope::strict()
}

fn actions_of(fx: &Fx) -> Vec<String> {
    audit_events(fx)
        .into_iter()
        .filter_map(|event| match event {
            JsonValue::Object(fields) => match fields.get("action") {
                Some(JsonValue::String(action)) => Some(action.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn breach_data(fx: &Fx) -> Vec<JsonValue> {
    audit_events(fx)
        .into_iter()
        .filter_map(|event| match event {
            JsonValue::Object(fields) => {
                if fields.get("action")
                    == Some(&JsonValue::String("task.report_partial_breach".into()))
                {
                    fields.get("data").cloned()
                } else {
                    None
                }
            }
            _ => None,
        })
        .collect()
}

fn open_task(fx: &Fx, hops_max: Option<u32>) -> wefton_messages::task_lifecycle::TaskRecord {
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.into());
    request.hops_max = hops_max;
    must_create(fx, &request)
}

#[test]
fn followup_keeps_long_multibyte_open_conditions_whole() {
    use wefton_state_ports::store::StatePorts;

    let f = fx();
    let task = open_task(&f, None);
    let store = f.state.store();
    let condition = format!("A {}", "測".repeat(600));
    let id = loopguard::insert_followup(
        store,
        &loopguard::Followup {
            project: PROJECT,
            task_id: &task.id,
            from: LEAD,
            to: WORKER_ID,
            revision: 1,
            open_conditions: &[condition],
            attempt: 1,
            queued_at: "1970-01-01T00:00:01.000Z",
        },
    )
    .unwrap()
    .expect("follow-up inserted");
    let message = store.get("messages", &id).unwrap().unwrap();
    let JsonValue::Object(body) = &message.fields["body"] else {
        panic!("follow-up body is missing");
    };
    let JsonValue::String(text) = &body["text"] else {
        panic!("follow-up text is missing");
    };
    // Nothing is cut: the worker gets every open condition.
    let shortened = format!("A {}", "測".repeat(600));
    assert!(text.contains(&format!("Still open: {shortened}. ")));
    assert!(text.contains(&format!("尚未完成：{shortened}。")));
}

fn partial_with_checks(summary: &str, checks: &[&str]) -> TaskReportRequest {
    let mut request = report_req(WORKER, summary);
    request.checks = checks
        .iter()
        .map(|check| {
            JsonValue::Object(
                [("value".into(), JsonValue::String((*check).into()))]
                    .into_iter()
                    .collect(),
            )
        })
        .collect();
    request
}

#[test]
fn three_progress_partials_then_done_continue() {
    let f = fx();
    let task = open_task(&f, None);
    assert_eq!(task.loopguard.hops_max, 8);
    assert_eq!(
        task.loopguard.open_conditions,
        vec!["Result verified".to_string()]
    );
    let mut revision = task.report_revision;
    for (index, summary) in [
        "PARTIAL: scaffolding up",
        "PARTIAL: half the cases pass",
        "PARTIAL: all but one pass",
    ]
    .into_iter()
    .enumerate()
    {
        let reported = report_task(
            &f.tasks,
            &task.id,
            &partial_with_checks(summary, &[&format!("check {index}")]),
        )
        .unwrap();
        assert!(matches!(reported.state, TaskState::Assigned));
        assert!(!reported.blocked, "progress partials stay open");
        assert_eq!(
            reported.loopguard.last_outcome,
            Some(loopguard::parse_outcome("partial").unwrap())
        );
        assert_eq!(reported.loopguard.hops_used, (index + 1) as u32);
        assert_eq!(reported.loopguard.no_progress_turns, 0);
        assert_eq!(
            loopguard::next_action(&reported.loopguard, false, reported.blocked),
            NextAction::Continue,
            "progress partial {index} continues"
        );
        revision = reported.report_revision;
    }
    if cfg!(target_os = "linux") {
        assert_eq!(revision, 3, "linux bumps the revision per partial");
    }
    let done = report_task(
        &f.tasks,
        &task.id,
        &report_req(WORKER, "COMPLETE: all green"),
    )
    .unwrap();
    assert!(matches!(done.state, TaskState::Reported));
    assert_eq!(
        done.loopguard.last_outcome,
        Some(loopguard::parse_outcome("done").unwrap())
    );
    assert!(done.loopguard.open_conditions.is_empty());
    assert_eq!(
        loopguard::next_action(&done.loopguard, true, done.blocked),
        NextAction::TaskDone
    );
    assert_eq!(
        stored_field(&f, &task.id, "lastTurnOutcome"),
        JsonValue::String("done".into())
    );
}

#[test]
fn followup_advances_durable_sequence_after_archive() {
    use wefton_messages::msg_send::message_sequence;
    use wefton_state_ports::store::{InsertRecord, StatePorts};

    let f = fx();
    let task = open_task(&f, None);
    let store = f.state.store();
    assert!(store.list("messages", &|_| true).unwrap().is_empty());
    store
        .insert(
            "message-sequences",
            &InsertRecord {
                id: PROJECT.into(),
                fields: [(
                    "seq".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(7)),
                )]
                .into(),
            },
        )
        .unwrap();
    let id = loopguard::insert_followup(
        store,
        &loopguard::Followup {
            project: PROJECT,
            task_id: &task.id,
            from: LEAD,
            to: WORKER_ID,
            revision: 1,
            open_conditions: &task.loopguard.open_conditions,
            attempt: 1,
            queued_at: "1970-01-01T00:00:01.000Z",
        },
    )
    .unwrap()
    .expect("follow-up inserted");
    let row = store.get("messages", &id).unwrap().unwrap();
    assert_eq!(message_sequence(&row), 8);
    let counter = store.get("message-sequences", PROJECT).unwrap().unwrap();
    assert_eq!(message_sequence(&counter), 8);
}

#[test]
fn two_quiet_partials_stall_without_blocking() {
    let f = fx();
    let task = open_task(&f, None);
    let task_id = task.id.clone();
    let mut last = task;
    for turn in 0..2 {
        let reported = report_task(
            &f.tasks,
            &task_id,
            &report_req(WORKER, "PARTIAL: still working"),
        )
        .unwrap();
        assert!(matches!(reported.state, TaskState::Assigned));
        assert!(
            !reported.blocked,
            "a bare partial names no blocker, so the task stays open"
        );
        assert_eq!(reported.loopguard.hops_used, (turn + 1) as u32);
        assert_eq!(reported.loopguard.no_progress_turns, (turn + 1) as u32);
        last = reported;
    }
    let JsonValue::Object(record) = stored_field(&f, &task_id, loopguard::FIELD) else {
        panic!("loopguard record missing");
    };
    assert_eq!(
        record.get("noProgressTurns"),
        Some(&JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(2)
        ))
    );
    assert_eq!(
        stored_field(&f, &task_id, "lastTurnOutcome"),
        JsonValue::String("partial".into())
    );
    assert_eq!(
        loopguard::next_action(&last.loopguard, false, false),
        NextAction::Stalled,
        "two turns without progress park the task"
    );
    let actions = actions_of(&f);
    assert_eq!(
        actions
            .iter()
            .filter(|action| action.as_str() == "task.report_partial_breach")
            .count(),
        2,
        "each bare partial is a contract breach"
    );
    for data in breach_data(&f) {
        let JsonValue::Object(data) = data else {
            panic!("breach data is an object");
        };
        assert_eq!(
            data.get("reason"),
            Some(&JsonValue::String(REASON_PARTIAL_BREACH.into()))
        );
        let Some(JsonValue::String(message)) = data.get("message") else {
            panic!("breach carries EN + zh-TW text");
        };
        assert!(message.contains("contract breach"), "{message}");
        assert!(message.contains("契約違反"), "{message}");
    }
}

#[test]
fn hop_budget_exhausts_and_worker_commands_keep_it() {
    let f = fx();
    let task = open_task(&f, Some(3));
    assert_eq!(task.loopguard.hops_max, 3);
    assert_eq!(task.loopguard.hops_used, 0);
    for (index, summary) in [
        "PARTIAL: one down",
        "PARTIAL: two down",
        "PARTIAL: three down",
    ]
    .into_iter()
    .enumerate()
    {
        let reported = report_task(
            &f.tasks,
            &task.id,
            &partial_with_checks(summary, &[&format!("evidence {index}")]),
        )
        .unwrap();
        let expected = if index < 2 {
            NextAction::Continue
        } else {
            NextAction::HopExhausted
        };
        assert_eq!(
            loopguard::next_action(&reported.loopguard, false, reported.blocked),
            expected,
            "turn {index}"
        );
    }
    // Worker commands never reset the counter: further reports only advance
    // it, and delegation keeps it.
    let reported = report_task(
        &f.tasks,
        &task.id,
        &partial_with_checks("PARTIAL: still going", &["evidence 3"]),
    )
    .unwrap();
    assert_eq!(reported.loopguard.hops_used, 4);
    assert_eq!(reported.loopguard.hops_max, 3);
    assert_eq!(
        loopguard::next_action(&reported.loopguard, false, reported.blocked),
        NextAction::HopExhausted
    );
    let actions = actions_of(&f);
    assert!(
        !actions.iter().any(|action| action == REASON_HOP_LIMIT),
        "report_task never sends the hop-limit notice; the runner sweep does"
    );
}

#[test]
fn worker_report_preserves_budget_across_delegate() {
    let f = fx();
    let task = open_task(&f, None);
    let reported =
        report_task(&f.tasks, &task.id, &report_req(WORKER, "PARTIAL: started")).unwrap();
    assert_eq!(reported.loopguard.hops_used, 1);
    assert!(delegate_task(&f.tasks, &task.id, WORKER, WORKER2_ID, None).is_err());
    let reread = report_task(&f.tasks, &task.id, &report_req(WORKER, "PARTIAL: more")).unwrap();
    assert_eq!(reread.loopguard.hops_used, 2);
    assert_eq!(reread.loopguard.hops_max, 8);
}

#[test]
fn classify_turn_outcome_names_done_blocked_and_partial() {
    use wefton_contracts::stall_zero::TurnOutcomeV1;
    let tip = "b".repeat(40);
    assert_eq!(
        loopguard::classify_turn_outcome(
            "worker",
            true,
            "TASK_REPORT t1: PARTIAL scaffolding up",
            "t1",
            None,
            strict(),
        ),
        Some(TurnOutcomeV1::Partial)
    );
    assert_eq!(
        loopguard::classify_turn_outcome(
            "engineer",
            true,
            "TASK_REPORT t1: PARTIAL BLOCKED waiting for the key",
            "t1",
            None,
            strict(),
        ),
        Some(TurnOutcomeV1::Blocked)
    );
    assert_eq!(
        loopguard::classify_turn_outcome(
            "worker",
            true,
            &format!("TASK_REPORT t1: COMPLETE tip={tip}"),
            "t1",
            None,
            strict(),
        ),
        Some(TurnOutcomeV1::Done)
    );
    // Plain checkpoints and unregistered replies are partial, never done.
    assert_eq!(
        loopguard::classify_turn_outcome(
            "worker",
            true,
            "still working on it",
            "t1",
            None,
            strict()
        ),
        Some(TurnOutcomeV1::Partial)
    );
    assert_eq!(
        loopguard::classify_turn_outcome(
            "worker",
            true,
            "BLOCKER: need a decision on scope",
            "t1",
            None,
            strict(),
        ),
        Some(TurnOutcomeV1::Blocked)
    );
    // Any other role or an unbound turn carries no task outcome.
    assert_eq!(
        loopguard::classify_turn_outcome(
            "dispatcher",
            true,
            "TASK_REPORT t1: PARTIAL scaffolding up",
            "t1",
            None,
            strict(),
        ),
        None
    );
    assert_eq!(
        loopguard::classify_turn_outcome(
            "worker",
            false,
            "TASK_REPORT t1: PARTIAL scaffolding up",
            "t1",
            None,
            strict(),
        ),
        None
    );
}

#[test]
fn blocked_partial_needs_no_breach_and_waits() {
    let f = fx();
    let task = open_task(&f, None);
    let reported = report_task(
        &f.tasks,
        &task.id,
        &report_req(WORKER, "PARTIAL BLOCKED waiting for the signing key"),
    )
    .unwrap();
    assert!(reported.blocked);
    assert_eq!(
        reported.loopguard.last_outcome,
        Some(loopguard::parse_outcome("blocked").unwrap())
    );
    assert_eq!(
        loopguard::next_action(&reported.loopguard, false, reported.blocked),
        NextAction::TaskBlocked,
        "a named blocker waits for the leader"
    );
    assert!(!actions_of(&f).contains(&"task.report_partial_breach".to_string()));
}

#[test]
fn a_follow_up_names_every_open_condition() {
    let open = (1..=40)
        .map(|n| format!("condition {n:02} {}", "要".repeat(60)))
        .collect::<Vec<_>>();
    let body = wefton_messages::task_lifecycle::loopguard::followup_body("t1", 1, &open, 1);
    let text = format!("{body:?}");
    assert!(text.contains("condition 40"), "{text}");
}

#[test]
fn splitfix_mod_report_replay_waits_once() {
    use wefton_state_ports::store::StatePorts;
    let f = fx();
    let task = open_task(&f, None);
    let request = report_req(
        WORKER,
        "PARTIAL\nSPLIT: size :: convert\nSPLIT: labels :: document",
    );
    for _ in 0..2 {
        let result = report_task(&f.tasks, &task.id, &request).unwrap();
        assert!(result.blocked);
        assert_eq!(result.loopguard.hops_used, 1);
        assert_eq!(result.assignee, task.assignee);
    }
    let row = f.state.store().get("tasks", &task.id).unwrap().unwrap();
    let question = wefton_feature_ports::task_wait::stored_blocker_text(&row).unwrap();
    assert!(
        question.contains("convert") && question.contains("document"),
        "{question}"
    );
    assert!(!question.contains("SPLIT:"));
    assert!(
        f.state
            .store()
            .get("leader-inbox", PROJECT)
            .unwrap()
            .is_none()
    );
}

#[test]
fn splitfix_old_worker_respects_quotes_and_task_identity() {
    use wefton_messages::task_lifecycle::{WorkerReply, classify_worker_reply};
    let classify = |text| classify_worker_reply(text, "bound", None, strict());
    assert!(matches!(
        classify("> SPLIT: quote\n\n```\nSPLIT: code\n```"),
        WorkerReply::NotReport
    ));
    assert!(matches!(
        classify("SPLIT: one :: check\nTASK_REPORT other: PARTIAL"),
        WorkerReply::Refused(_)
    ));
    assert!(matches!(
        classify("SPLIT: one :: check"),
        WorkerReply::Partial {
            status: "PARTIAL BLOCKED",
            ..
        }
    ));
}
