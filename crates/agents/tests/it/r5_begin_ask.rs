#![allow(unused_imports, dead_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_agents::agent_dispatch::{
    AgentDispatch, AskRequest, RequestSend, RequestSender, RequestTask, agent_dispatch, begin_ask,
};
use wefton_agents::agent_registry::{
    AgentRecord, AgentStatus, CurrentTurn, ModelSelection, ModelSelectionSource,
};
use wefton_contracts::proto_envelope::{Envelope, EnvelopeInput};
use wefton_contracts::proto_vocab::{DeliveryState, MessagePriority, MessageType};
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::compose::{
    BoundService, ServiceGraph, bind_service, service_graph, service_handles,
};
use wefton_feature_ports::messages::{
    MessageService, SayRequest, SettlementResult, TaskSummary, WaitRequest,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_policy_rules::rbac::AgentRole;
use wefton_state_ports::store::{StatePorts, StorePort, StoredRecord};

use crate::dispatch_rig::*;

#[test]
fn r5_begin_ask_persists_intent_before_effect() {
    let rig = rig();
    let mut request = ask(WORKER, "write the report", "req-r5-a");
    request.task_assign = true;
    let start = begin_ask(&rig.dispatch, &request).expect("begin ask");

    assert_eq!(
        rig.sender.tasks_created(),
        vec![TaskCall {
            project_id: PROJECT.to_string(),
            actor: "human:tester".to_string(),
            description: "write the report".to_string(),
            assignee: Some(WORKER.to_string()),
        }]
    );

    let sent = rig.sender.stored();
    assert_eq!(sent.len(), 1, "one request message");
    assert_eq!(sent[0].to, WORKER);
    assert_eq!(sent[0].from, LEAD);
    assert_eq!(sent[0].project_id, PROJECT);
    assert!(sent[0].task_assign);
    assert_eq!(sent[0].idempotency_key, key_of("req-r5-a"));
    assert_eq!(sent[0].task_id.as_deref(), Some("task-1"));
    assert_eq!(sent[0].actor, "human:tester");
    assert_eq!(start.agent_id, WORKER);
    assert_eq!(start.project_id, PROJECT);
    assert_eq!(start.task_id.as_deref(), Some("task-1"));
    assert_eq!(start.request_id, "req-r5-a");
    assert!(!start.request_message_id.is_empty());
    assert_eq!(start.request_message_id, sent[0].message_id);

    let runs = rows(&rig, "runs");
    assert_eq!(runs.len(), 1, "one run record");
    assert_eq!(
        runs[0].id,
        format!("ask-{}-{PROJECT}-req-r5-a", PROJECT.len())
    );
    assert_eq!(
        text(&runs[0], "runId").as_deref(),
        Some(start.run_id.as_str())
    );
    assert_eq!(text(&runs[0], "agentId").as_deref(), Some(WORKER));
    assert_eq!(text(&runs[0], "projectId").as_deref(), Some(PROJECT));
    assert_eq!(
        text(&runs[0], "requestMessageId").as_deref(),
        Some(start.request_message_id.as_str())
    );
    assert_eq!(text(&runs[0], "requestId").as_deref(), Some("req-r5-a"));
    assert_eq!(text(&runs[0], "actor").as_deref(), Some("human:tester"));
    assert_eq!(text(&runs[0], "status").as_deref(), Some("queued"));
    assert_eq!(text(&runs[0], "step").as_deref(), Some("queued"));
    assert_eq!(text(&runs[0], "taskId").as_deref(), Some("task-1"));

    assert!(rows(&rig, "sessions").is_empty(), "no session record");
    assert!(rows(&rig, "turns").is_empty(), "no turn record");
}

#[test]
fn r5_actor_passed_through_never_fabricated() {
    let rig = rig();
    let mut request = ask(WORKER, "do it", "req-actor");
    request.actor = "human:alice".to_string();
    begin_ask(&rig.dispatch, &request).expect("begin ask");
    let sent = rig.sender.stored();
    assert_eq!(sent.len(), 1);

    assert_eq!(sent[0].actor, "human:alice");
    assert_ne!(sent[0].actor, format!("agent:{LEAD}"));
    assert_ne!(sent[0].actor, LEAD);
    assert_eq!(sent[0].from, LEAD);
    let runs = rows(&rig, "runs");
    assert_eq!(text(&runs[0], "actor").as_deref(), Some("human:alice"));
}

#[test]
fn r5_unwired_sender_refused_nothing_written() {
    let rig = rig_with(false);
    let error = begin_ask(&rig.dispatch, &ask(WORKER, "do it", "req-unwired"))
        .expect_err("no sender, no ask");
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_untouched(&rig);
}

#[test]
fn r5_task_failure_reports_the_reserved_request() {
    let rig = rig();
    let mut request = ask(WORKER, "write the report", "req-task-failure");
    request.task_assign = true;
    *rig.sender.fail_task.lock().expect("task failure lock") = true;
    for _ in 0..2 {
        let error = begin_ask(&rig.dispatch, &request).expect_err("task rejected");
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(error.message.contains("request remains reserved"));
        assert!(error.message.contains("task rejected"));
        assert_eq!(
            error.details.get("requestId"),
            Some(&JsonValue::String("req-task-failure".into()))
        );
        let runs = rows(&rig, "runs");
        assert_eq!(runs.len(), 1);
        assert_eq!(text(&runs[0], "status").as_deref(), Some("reserved"));
        assert_eq!(rig.sender.attempts(), 0);
    }
}

#[test]
fn r5_reservation_before_task_and_message() {
    let rig = rig();
    let mut request = ask(WORKER, "write the report", "req-resv-task");
    request.task_assign = true;
    *rig.sender.fail_task.lock().expect("task failure lock") = true;
    let error = begin_ask(&rig.dispatch, &request).expect_err("create_task fails");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    let runs = rows(&rig, "runs");
    assert_eq!(runs.len(), 1, "the reservation was written before the task");
    assert_eq!(text(&runs[0], "status").as_deref(), Some("reserved"));
    assert_eq!(text(&runs[0], "step").as_deref(), Some("reserved"));
    assert_eq!(text(&runs[0], "taskId"), None, "no task recorded");
    assert_eq!(
        text(&runs[0], "requestMessageId"),
        None,
        "no message planned"
    );
    assert!(rig.sender.tasks_created().is_empty(), "no task created");
    assert!(rig.sender.stored().is_empty(), "no message stored");
    assert_eq!(rig.sender.attempts(), 0, "no send attempt");
    *rig.sender.fail_task.lock().expect("task failure lock") = false;
    let start = begin_ask(&rig.dispatch, &request).expect("the retry completes");
    assert_eq!(rig.sender.tasks_created().len(), 1, "the task once");
    assert_eq!(rig.sender.stored().len(), 1, "the message once");
    let runs = rows(&rig, "runs");
    assert_eq!(runs.len(), 1, "still one run row");
    assert_eq!(text(&runs[0], "status").as_deref(), Some("queued"));
    assert_eq!(text(&runs[0], "taskId").as_deref(), Some("task-1"));
    assert_eq!(
        Some(start.request_message_id),
        text(&runs[0], "requestMessageId")
    );
    let again = begin_ask(&rig.dispatch, &request).expect("a further retry");
    assert_eq!(Some(again.run_id), text(&runs[0], "runId"));
    assert_eq!(rig.sender.tasks_created().len(), 1, "no second task");
    assert_eq!(rig.sender.stored().len(), 1, "no second message");
}

#[test]
fn r5_reservation_before_message() {
    let rig = rig();
    let mut request = ask(WORKER, "write the report", "req-resv");
    request.task_assign = true;
    rig.sender.fail_next(1);
    let seen = Arc::new(Mutex::new(Vec::<(String, String, String)>::new()));
    {
        let ports = rig.ports.clone();
        let seen = seen.clone();
        *rig.sender.before_send.lock().expect("hook lock") = Some(Box::new(move || {
            let row = ports
                .store
                .list("runs", &|_| true)
                .expect("list runs")
                .remove(0);
            seen.lock().expect("seen lock").push((
                text(&row, "status").unwrap_or_default(),
                text(&row, "step").unwrap_or_default(),
                text(&row, "requestMessageId").unwrap_or_default(),
            ));
        }));
    }
    let error = begin_ask(&rig.dispatch, &request).expect_err("send fails");
    assert_eq!(error.code, ErrorCode::IoError);

    let seen = seen.lock().expect("seen lock").clone();
    assert_eq!(seen.len(), 1, "one send attempt");
    assert_eq!(seen[0].0, "reserved");
    assert_eq!(seen[0].1, "message_planned");
    assert!(
        !seen[0].2.is_empty(),
        "the planned id was already in the row"
    );

    assert_eq!(
        rig.ports
            .store
            .obligations
            .lock()
            .expect("audit lock")
            .len(),
        3,
        "reserve, task and plan writes were audited"
    );
    assert_eq!(rows(&rig, "runs")[0].version, 3, "three committed writes");

    let runs = rows(&rig, "runs");
    assert_eq!(runs.len(), 1, "the reservation survives the failed send");
    assert_eq!(text(&runs[0], "status").as_deref(), Some("reserved"));
    assert_eq!(text(&runs[0], "step").as_deref(), Some("message_planned"));
    assert_eq!(text(&runs[0], "taskId").as_deref(), Some("task-1"));
    assert!(text(&runs[0], "requestMessageId").is_some(), "planned id");
    assert!(rig.sender.stored().is_empty(), "no message stored");
    assert_eq!(rig.sender.tasks_created().len(), 1);
}

#[test]
fn r5_retry_after_failed_send_resumes_once() {
    let rig = rig();
    let mut request = ask(WORKER, "write the report", "req-resume");
    request.task_assign = true;
    rig.sender.fail_next(1);
    begin_ask(&rig.dispatch, &request).expect_err("first attempt fails");
    let reserved = rows(&rig, "runs");
    let run_id = text(&reserved[0], "runId").expect("reserved run id");
    let planned = text(&reserved[0], "requestMessageId").expect("planned message id");
    let start = begin_ask(&rig.dispatch, &request).expect("retry resumes");
    assert_eq!(start.run_id, run_id, "the reserved run is the one resumed");
    assert_eq!(start.request_message_id, planned, "the planned id is sent");
    assert_eq!(rig.sender.stored()[0].message_id, planned);
    let runs = rows(&rig, "runs");
    assert_eq!(runs.len(), 1, "no second run row");
    assert_eq!(text(&runs[0], "status").as_deref(), Some("queued"));
    assert_eq!(rig.sender.stored().len(), 1, "one request message");
    assert_eq!(
        rig.sender.tasks_created().len(),
        1,
        "the task made before the failure is reused"
    );
}

#[test]
fn r5_crash_after_reservation_resumes_on_retry() {
    let rig = rig();
    let mut fields = BTreeMap::new();
    for (key, value) in [
        ("runId", "run-seeded"),
        ("agentId", WORKER),
        ("projectId", PROJECT),
        ("requestId", "req-crash"),
        ("actor", "human:tester"),
        ("from", LEAD),
        ("status", "reserved"),
    ] {
        fields.insert(key.to_string(), JsonValue::String(value.to_string()));
    }
    fields.insert("write".to_string(), JsonValue::Bool(false));
    fields.insert("taskAssign".to_string(), JsonValue::Bool(true));
    rig.ports.store.seed(
        "runs",
        StoredRecord {
            id: format!("ask-{}-{PROJECT}-req-crash", PROJECT.len()),
            version: 1,
            fields,
        },
    );
    let mut request = ask(WORKER, "write the report", "req-crash");
    request.task_assign = true;
    let start = begin_ask(&rig.dispatch, &request).expect("retry resumes");
    assert_eq!(start.run_id, "run-seeded");
    assert_eq!(rows(&rig, "runs").len(), 1, "still one run row");
    assert_eq!(rig.sender.tasks_created().len(), 1);
    assert_eq!(rig.sender.stored().len(), 1);
    assert_eq!(
        text(&rows(&rig, "runs")[0], "status").as_deref(),
        Some("queued")
    );
}

#[test]
fn r5_retry_queued_writes_nothing() {
    let rig = rig();
    let mut request = ask(WORKER, "write the report", "req-r5-b");
    request.task_assign = true;
    let first = begin_ask(&rig.dispatch, &request).expect("first");
    let before = rows(&rig, "runs");
    let attempts = rig.sender.attempts();
    let again = begin_ask(&rig.dispatch, &request).expect("replay");
    assert_eq!(first, again, "the same request id returns the same start");
    assert_eq!(rows(&rig, "runs"), before, "the row is untouched");
    assert_eq!(rig.sender.attempts(), attempts, "no second send");
    assert_eq!(rig.sender.tasks_created().len(), 1, "no second task");

    let mut other = ask(OTHER, "write the report", "req-r5-b");
    other.task_assign = true;
    let error = begin_ask(&rig.dispatch, &other).expect_err("other agent");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(rows(&rig, "runs"), before, "the row is untouched");
    assert_eq!(rig.sender.attempts(), attempts, "no second send");
}

#[test]
fn r5_same_request_other_actor_conflict() {
    let rig = rig();
    let mut alice = ask(WORKER, "write the report", "req-shared");
    alice.actor = "human:alice".to_string();
    let first = begin_ask(&rig.dispatch, &alice).expect("alice");
    let before = rows(&rig, "runs");
    let attempts = rig.sender.attempts();
    let mut bob = ask(WORKER, "write the report", "req-shared");
    bob.actor = "human:bob".to_string();
    let error = begin_ask(&rig.dispatch, &bob).expect_err("bob conflicts");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(rows(&rig, "runs"), before, "alice's row is untouched");
    assert_eq!(rig.sender.attempts(), attempts, "bob sent nothing");
    assert_eq!(rig.sender.tasks_created().len(), 0);
    assert_eq!(
        begin_ask(&rig.dispatch, &alice).expect("alice again"),
        first
    );
}

#[test]
fn r5_stale_request_id_creates_no_second_run() {
    let rig = rig();
    let request = ask(WORKER, "write the report", "req-stale");
    let first = begin_ask(&rig.dispatch, &request).expect("first");

    rig.sender.forget_keys();
    let attempts = rig.sender.attempts();
    let again = begin_ask(&rig.dispatch, &request).expect("retry after the window");
    assert_eq!(again, first);
    assert_eq!(rows(&rig, "runs").len(), 1, "no second run row");
    assert_eq!(rig.sender.attempts(), attempts, "no second message");
    assert_eq!(rig.sender.stored().len(), 1, "the message was not re-sent");
}

#[test]
fn r5_replay_refuses_changed_model() {
    assert_replay_refuses_changed_choice(|request| request.model = Some("other-model".into()));
}

#[test]
fn r5_replay_refuses_changed_effort() {
    assert_replay_refuses_changed_choice(|request| request.effort = Some("high".into()));
}

#[test]
fn r5_replay_refuses_changed_context() {
    assert_replay_refuses_changed_choice(|request| {
        request.context = Some(wefton_contracts::proto_vocab::ContextPolicy::Fresh);
    });
}

fn assert_replay_refuses_changed_choice(change: impl Fn(&mut AskRequest)) {
    for queued in [false, true] {
        let rig = rig();
        let request = ask(WORKER, "write the report", "req-choice");
        if !queued {
            rig.sender.fail_next(1);
        }
        let first = begin_ask(&rig.dispatch, &request);
        assert_eq!(first.is_ok(), queued, "{first:?}");
        let before = rows(&rig, "runs");
        let attempts = rig.sender.attempts();
        let mut changed = request.clone();
        change(&mut changed);

        let error = begin_ask(&rig.dispatch, &changed).expect_err("changed choice must conflict");
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(rows(&rig, "runs"), before);
        assert_eq!(rig.sender.attempts(), attempts);
        let replay = begin_ask(&rig.dispatch, &request).unwrap();
        if let Ok(first) = first {
            assert_eq!(replay, first);
        }
        assert_eq!(rig.sender.stored().len(), 1);
    }
}

#[test]
fn r5_begin_ask_keeps_sender_authority() {
    let rig = rig();
    let mut wrong = ask(WORKER, "do it", "req-r5-e");
    wrong.project_id = Some("proj_00000000000000000000000000000099".to_string());
    let error = begin_ask(&rig.dispatch, &wrong).expect_err("wrong project");
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_untouched(&rig);
}

#[test]
fn r5_orphan_task_found_again_not_created_twice() {
    let rig = rig();
    seed_reserved(&rig, "req-orphan", true, &[]);
    let orphan = rig
        .sender
        .ensure_task(&RequestTask {
            tier: None,
            dispatch_brief: false,
            project_id: PROJECT.to_string(),
            actor: "human:tester".to_string(),
            description: "write the report".to_string(),
            source_id: key_of("req-orphan"),
            assignee: WORKER.to_string(),
            files: Vec::new(),
        })
        .expect("the earlier attempt created its task");
    assert_eq!(rig.sender.tasks_created().len(), 1);
    let mut request = ask(WORKER, "write the report", "req-orphan");
    request.task_assign = true;
    let start = begin_ask(&rig.dispatch, &request).expect("retry resumes");
    assert_eq!(rig.sender.tasks_created().len(), 1, "no second task");
    assert_eq!(start.task_id.as_deref(), Some(orphan.as_str()));
    let runs = rows(&rig, "runs");
    assert_eq!(text(&runs[0], "taskId").as_deref(), Some(orphan.as_str()));
    assert_eq!(
        rig.sender.stored()[0].task_id.as_deref(),
        Some(orphan.as_str())
    );
    let mut next = ask(WORKER, "write the report", "req-orphan-next");
    next.task_assign = true;
    begin_ask(&rig.dispatch, &next).expect("a new request");
    assert_eq!(rig.sender.tasks_created().len(), 2, "one task per request");
}

#[test]
fn r5_planned_message_already_stored_is_not_sent_again() {
    let rig = rig();

    seed_reserved(
        &rig,
        "req-sent",
        false,
        &[
            ("requestMessageId", "msg-planned"),
            ("step", "message_planned"),
        ],
    );
    stored_request(&rig, "req-sent", "msg-planned", None);
    rig.sender.forget_keys();
    let attempts = rig.sender.attempts();
    let start = begin_ask(&rig.dispatch, &ask(WORKER, "write the report", "req-sent"))
        .expect("retry resumes");
    assert_eq!(rig.sender.attempts(), attempts, "no second send");
    assert_eq!(rig.sender.stored().len(), 1, "one request message");
    assert_eq!(start.request_message_id, "msg-planned");
    let runs = rows(&rig, "runs");
    assert_eq!(text(&runs[0], "status").as_deref(), Some("queued"));
    assert_eq!(
        text(&runs[0], "requestMessageId").as_deref(),
        Some("msg-planned")
    );
}

#[test]
fn r5_planned_message_never_stored_is_sent_once() {
    let rig = rig();
    seed_reserved(
        &rig,
        "req-unsent",
        false,
        &[
            ("requestMessageId", "msg-planned"),
            ("step", "message_planned"),
        ],
    );
    stored_request(&rig, "req-other", "msg-other", None);
    let start = begin_ask(
        &rig.dispatch,
        &ask(WORKER, "write the report", "req-unsent"),
    )
    .expect("retry resumes");
    let sent = rig.sender.stored();
    assert_eq!(sent.len(), 2, "this request's message was sent once");
    assert_eq!(sent[1].message_id, "msg-planned");
    assert_eq!(start.request_message_id, "msg-planned");
    assert_eq!(
        text(&rows(&rig, "runs")[0], "status").as_deref(),
        Some("queued")
    );
}

#[test]
fn r5_without_from_the_project_leader_is_the_sender() {
    let rig = rig();
    seed_leader(&rig, LEAD);
    let mut request = ask(WORKER, "write the report", "req-leader");
    request.from = None;
    let start = begin_ask(&rig.dispatch, &request).expect("leader is the sender");
    let sent = rig.sender.stored();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].from, LEAD, "the elected leader sends the request");
    assert_eq!(sent[0].actor, "human:tester", "the actor stays the human");
    assert_eq!(start.agent_id, WORKER);
    assert_eq!(text(&rows(&rig, "runs")[0], "from").as_deref(), Some(LEAD));
    let mut named = ask(WORKER, "write the report", "req-named");
    named.from = Some(OTHER.to_string());
    begin_ask(&rig.dispatch, &named).expect("named sender");
    assert_eq!(rig.sender.stored()[1].from, OTHER);
}

#[test]
fn r5_without_from_and_without_leader_refused_nothing_written() {
    let rig = rig();
    let mut request = ask(WORKER, "write the report", "req-no-leader");
    request.from = None;
    let error = begin_ask(&rig.dispatch, &request).expect_err("no sender");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_untouched(&rig);
}

#[test]
fn r5_queued_retry_reads_reservation_before_anything_else() {
    let rig = rig();
    let first =
        begin_ask(&rig.dispatch, &ask(WORKER, "write the report", "req-q")).expect("first ask");
    let before = rows(&rig, "runs");
    let attempts = rig.sender.attempts();
    let mut retired = base_agent(WORKER, PROJECT, 20);
    retired.status = AgentStatus::Retired;
    put_agent(&rig.ports, &retired);
    let again = begin_ask(&rig.dispatch, &ask(WORKER, "write the report", "req-q"))
        .expect("a queued retry is a no-op even for a retired agent");
    assert_eq!(again, first);
    let mut no_from = ask(WORKER, "write the report", "req-q");
    no_from.from = None;
    assert_eq!(
        begin_ask(&rig.dispatch, &no_from).expect("no leader needed"),
        first
    );
    assert_eq!(rows(&rig, "runs"), before, "the row is untouched");
    assert_eq!(rig.sender.attempts(), attempts, "no second send");
    let error = begin_ask(&rig.dispatch, &ask(WORKER, "write the report", "req-new"))
        .expect_err("retired agent");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(rows(&rig, "runs"), before);
}

#[test]
fn r5_every_row_write_is_audited_and_versioned() {
    let rig = rig();
    let mut request = ask(WORKER, "write the report", "req-audit");
    request.task_assign = true;
    begin_ask(&rig.dispatch, &request).expect("ask");
    assert_eq!(rows(&rig, "runs")[0].version, 4);
    let obligations = rig.ports.store.obligations.lock().expect("audit lock");
    assert_eq!(obligations.len(), 4);
    let keys: std::collections::BTreeSet<_> = obligations.iter().map(|o| o.key.clone()).collect();
    assert_eq!(keys.len(), 4, "one distinct key per write");
    assert!(keys.iter().all(|key| key.starts_with("audit.obligation/")));
}

#[test]
fn r5_plan_written_against_a_stale_row_does_not_send_twice() {
    let rig = rig();
    let mut request = ask(WORKER, "write the report", "req-race");
    request.task_assign = true;

    {
        let ports = rig.ports.clone();
        *rig.sender.before_task.lock().expect("hook lock") = Some(Box::new(move || {
            bump_row(
                &ports,
                "req-race",
                &[
                    ("taskId", "task-1"),
                    ("requestMessageId", "msg-winner"),
                    ("step", "message_planned"),
                ],
            );
        }));
    }
    let start = begin_ask(&rig.dispatch, &request).expect("ask goes on from the winner's row");
    assert_eq!(start.request_message_id, "msg-winner", "the winner's id");
    let sent = rig.sender.stored();
    assert_eq!(sent.len(), 1, "one message");
    assert_eq!(sent[0].message_id, "msg-winner");
    let runs = rows(&rig, "runs");
    assert_eq!(runs.len(), 1);
    assert_eq!(text(&runs[0], "status").as_deref(), Some("queued"));
    assert_eq!(
        text(&runs[0], "requestMessageId").as_deref(),
        Some("msg-winner")
    );
}

#[test]
fn r5_queue_mark_against_a_stale_row_returns_the_queued_row() {
    let rig = rig();
    let request = ask(WORKER, "write the report", "req-race-2");
    {
        let ports = rig.ports.clone();
        *rig.sender.before_send.lock().expect("hook lock") = Some(Box::new(move || {
            let id = format!("ask-{}-{PROJECT}-req-race-2", PROJECT.len());
            let row = ports.store.get("runs", &id).unwrap().unwrap();
            let planned = text(&row, "requestMessageId").unwrap();
            bump_row(
                &ports,
                "req-race-2",
                &[
                    ("requestMessageId", planned.as_str()),
                    ("step", "queued"),
                    ("status", "queued"),
                ],
            );
        }));
    }
    let start = begin_ask(&rig.dispatch, &request).expect("ask returns the queued row");
    let runs = rows(&rig, "runs");
    assert_eq!(runs.len(), 1);
    assert_eq!(text(&runs[0], "status").as_deref(), Some("queued"));
    assert_eq!(
        runs[0].version, 3,
        "reserve, plan and the racing queue write"
    );
    assert_eq!(
        Some(start.request_message_id),
        text(&runs[0], "requestMessageId")
    );
    assert_eq!(rig.sender.stored().len(), 1, "one message");
}

#[test]
fn r5_retry_cannot_change_sender_or_task_assign_of_a_reserved_row() {
    let rig = rig();
    seed_reserved(&rig, "req-pin", true, &[]);
    let before = rows(&rig, "runs");
    let error = begin_ask(&rig.dispatch, &ask(WORKER, "write the report", "req-pin"))
        .expect_err("task-assign flipped");
    assert_eq!(error.code, ErrorCode::Conflict);
    let mut other_from = ask(WORKER, "write the report", "req-pin");
    other_from.task_assign = true;
    other_from.from = Some(OTHER.to_string());
    let error = begin_ask(&rig.dispatch, &other_from).expect_err("sender changed");
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(rows(&rig, "runs"), before, "the row is untouched");
    assert!(rig.sender.tasks_created().is_empty(), "no task");
    assert_eq!(rig.sender.attempts(), 0, "no send attempt");
    let mut same = ask(WORKER, "write the report", "req-pin");
    same.task_assign = true;
    same.from = None;
    begin_ask(&rig.dispatch, &same).expect("resumes");
    assert_eq!(rig.sender.stored()[0].from, LEAD, "the row's sender");
    assert!(rig.sender.stored()[0].task_assign);
}

#[test]
fn r5_sender_store_lookup_failure_propagates_never_global() {
    let rig = rig();
    let graph = service_graph(1).expect("service graph");
    let handles = Arc::new(service_handles(&graph));
    let state: Arc<dyn StatePorts> = Arc::new(FlakyPorts {
        inner: rig.ports.clone(),
        calls: std::sync::atomic::AtomicUsize::new(0),
        good_calls: 1,
    });
    let agents: Arc<dyn AgentService> = Arc::new(registry_of(rig.ports.clone()));
    let sender = wefton_agents::agent_dispatch::message_request_sender(
        state,
        agents,
        handles,
        Arc::new(agent_registry_fakes::FakeClock::new(0)),
    );
    let error = sender
        .message_exists(PROJECT, "msg-1")
        .expect_err("the failed lookup surfaces");
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(error.message, "project store lookup failed");
    for project in ["", " \t", "nested/project", "nested\\project"] {
        let error = sender.message_exists(project, "msg-1").unwrap_err();
        assert_eq!(error.code, ErrorCode::IoError, "{project:?}");
        assert_eq!(error.message, "project store lookup failed");
    }
}

#[test]
fn begin_ask_dispatcher_exception_is_narrow() {
    let rig = rig();
    let mut dispatcher = base_agent("dispatcher-1", PROJECT, 10);
    dispatcher.role = AgentRole::Dispatcher;
    put_agent(&rig.ports, &dispatcher);
    let mut request = ask(WORKER, "do the task", "dispatch-ask");
    request.actor = "agent:dispatcher-1".into();
    request.task = Some("task-1".into());
    request.task_assign = true;
    request.from = Some("dispatcher-1".into());
    let seed = |by: &str, assignee: &str, state: &str, project: &str| {
        rig.ports.store.seed(
            "tasks",
            StoredRecord {
                id: "task-1".into(),
                version: 1,
                fields: BTreeMap::from([
                    ("projectId".into(), JsonValue::String(project.into())),
                    ("state".into(), JsonValue::String(state.into())),
                    ("dispatchedBy".into(), JsonValue::String(by.into())),
                    ("assignee".into(), JsonValue::String(assignee.into())),
                ]),
            },
        );
    };
    seed(OTHER, WORKER, "ASSIGNED", PROJECT);
    assert_eq!(
        begin_ask(&rig.dispatch, &request).unwrap_err().code,
        ErrorCode::Forbidden
    );
    seed("dispatcher-1", OTHER, "ASSIGNED", PROJECT);
    assert_eq!(
        begin_ask(&rig.dispatch, &request).unwrap_err().code,
        ErrorCode::Forbidden
    );
    seed("dispatcher-1", WORKER, "ASSIGNED", PROJECT);
    request.task_assign = false;
    assert_eq!(
        begin_ask(&rig.dispatch, &request).unwrap_err().code,
        ErrorCode::Forbidden
    );
    request.task_assign = true;
    request.task = None;
    assert_eq!(
        begin_ask(&rig.dispatch, &request).unwrap_err().code,
        ErrorCode::Forbidden
    );
    request.task = Some("task-1".into());
    request.from = Some(OTHER.into());
    assert!(begin_ask(&rig.dispatch, &request).is_err());
    request.from = Some("dispatcher-1".into());
    seed("dispatcher-1", WORKER, "REPORTED", PROJECT);
    assert_eq!(
        begin_ask(&rig.dispatch, &request).unwrap_err().code,
        ErrorCode::Forbidden
    );
    seed("dispatcher-1", WORKER, "ASSIGNED", OTHER);
    assert_eq!(
        begin_ask(&rig.dispatch, &request).unwrap_err().code,
        ErrorCode::Forbidden
    );
    seed("dispatcher-1", WORKER, "ASSIGNED", PROJECT);
    begin_ask(&rig.dispatch, &request).expect("dispatched task may be queued");
    assert_eq!(rig.sender.stored().len(), 1);
}

#[test]
#[cfg(feature = "stall-zero-a")]
fn r5_after_settlement_without_project_names_the_missing_flag() {
    let rig = rig();
    rig.sender.with_clock();
    let mut request = ask(WORKER, "do it", "req-nosite");
    request.kind = Some("after_settlement".to_string());
    request.project_id = None;
    let error = begin_ask(&rig.dispatch, &request).expect_err("project is required");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        text_of(&error, "reason").as_deref(),
        Some("ask_project_missing")
    );
    assert!(
        error.message.contains("--project <id>"),
        "hint names the flag: {}",
        error.message
    );
    assert_untouched(&rig);
}

#[test]
#[cfg(feature = "stall-zero-a")]
fn r5_after_settlement_by_non_dispatcher_names_the_role() {
    let rig = rig();
    rig.sender.with_clock();
    let mut request = ask(WORKER, "do it", "req-nodisp");
    request.kind = Some("after_settlement".to_string());
    // A human principal is not the project's dispatcher either.
    let error = begin_ask(&rig.dispatch, &request).expect_err("dispatcher is required");
    assert_eq!(error.code, ErrorCode::Forbidden);
    assert_eq!(
        text_of(&error, "reason").as_deref(),
        Some("ask_dispatcher_only")
    );
    assert!(
        error.message.contains("dispatcher"),
        "hint names the role: {}",
        error.message
    );
    assert_untouched(&rig);
}

#[cfg(feature = "stall-zero-a")]
fn text_of(error: &WeftonError, key: &str) -> Option<String> {
    match error.details.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    }
}

fn seed_named_task(rig: &crate::dispatch_rig::Rig, assignee: &str, state: &str) {
    rig.ports.store.seed(
        "tasks",
        StoredRecord {
            id: "task-1".into(),
            version: 1,
            fields: BTreeMap::from([
                ("projectId".into(), JsonValue::String(PROJECT.into())),
                ("state".into(), JsonValue::String(state.into())),
                ("assignee".into(), JsonValue::String(assignee.into())),
            ]),
        },
    );
}

#[test]
fn bundled_ask_rechecks_a_concurrent_reservation_before_reporting_reuse() {
    let rig = rig();
    seed_named_task(&rig, WORKER, "ASSIGNED");
    let mut request = ask(WORKER, "check this", "req-bundled");
    request.task = Some("task-1".into());
    request.task_assign = true;
    request.task_tier = Some("T2".into());
    let winner = begin_ask(&rig.dispatch, &request).unwrap();
    let runs = rows(&rig, "runs");
    let tasks = rows(&rig, "tasks");
    // The initial lookup misses the winner, but its insert wins before ours.
    let race = || {
        *rig.ports.store.miss_once.lock().unwrap() = Some(("runs".into(), runs[0].id.clone()));
    };
    race();
    assert_eq!(begin_ask(&rig.dispatch, &request).unwrap(), winner);
    race();
    request.text.push_str(" instead");
    let error = begin_ask(&rig.dispatch, &request).unwrap_err();
    assert_eq!(
        error.details["reason"],
        JsonValue::String("request_id_reused".into())
    );
    assert_eq!(rows(&rig, "runs"), runs);
    assert_eq!(rows(&rig, "tasks"), tasks);
    assert_eq!(rig.sender.attempts(), 1);
}

#[test]
fn ask_to_non_assignee_is_a_plain_question() {
    for state in ["ASSIGNED", "IN_PROGRESS", "REPORTED"] {
        let rig = rig();
        seed_named_task(&rig, WORKER, state);
        let mut request = ask(OTHER, "question about the task", "req-nosteal");
        request.task = Some("task-1".into());
        request.task_assign = true;
        let start = begin_ask(&rig.dispatch, &request).expect("question is queued");
        assert!(!start.task_changed, "state {state}: ask changes nothing");
        assert_eq!(start.assignee.as_deref(), Some(WORKER));
        let sent = rig.sender.stored();
        assert_eq!(sent.len(), 1, "state {state}: one question");
        assert!(!sent[0].task_assign, "state {state}: no assignment");
        assert_eq!(sent[0].task_id.as_deref(), Some("task-1"));
        let tasks = rows(&rig, "tasks");
        assert_eq!(tasks.len(), 1);
        assert_eq!(text(&tasks[0], "assignee").as_deref(), Some(WORKER));
        assert_eq!(text(&tasks[0], "state").as_deref(), Some(state));
        assert!(!tasks[0].fields.contains_key("handovers"));
    }
}

#[test]
fn ask_to_assignee_still_assigns() {
    let rig = rig();
    seed_named_task(&rig, WORKER, "ASSIGNED");
    let mut request = ask(WORKER, "continue the task", "req-own");
    request.task = Some("task-1".into());
    request.task_assign = true;
    let start = begin_ask(&rig.dispatch, &request).expect("assignee ask works");
    assert!(start.task_changed);
    assert_eq!(start.assignee.as_deref(), Some(WORKER));
    let sent = rig.sender.stored();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].task_assign);
}

#[test]
fn replay_after_task_change_keeps_first_identity() {
    // The identical ask replays the same run even after the task changed
    // hands or states; the gate only decides for new asks.
    for (seat, before, after) in [(WORKER, WORKER, OTHER), (OTHER, WORKER, OTHER)] {
        let rig = rig();
        seed_named_task(&rig, before, "ASSIGNED");
        let mut request = ask(seat, "continue the task", "req-replay-move");
        request.task = Some("task-1".into());
        request.task_assign = true;
        let first = begin_ask(&rig.dispatch, &request).expect("first ask works");
        seed_named_task(&rig, after, "REPORTED");
        let mut replay = ask(seat, "continue the task", "req-replay-move");
        replay.task = Some("task-1".into());
        replay.task_assign = true;
        let second = begin_ask(&rig.dispatch, &replay).expect("the replay is the same ask");
        assert_eq!(second.run_id, first.run_id, "seat {seat}");
        assert_eq!(second.task_changed, first.task_changed, "seat {seat}");
        assert_eq!(rig.sender.stored().len(), 1, "seat {seat}: sent once");
    }
}

#[test]
fn named_ask_replay_refuses_changed_assignment_intent() {
    for seat in [WORKER, OTHER] {
        for first_assign in [false, true] {
            let rig = rig();
            seed_named_task(&rig, WORKER, "ASSIGNED");
            let mut request = ask(seat, "continue the task", "req-replay-flag");
            request.task = Some("task-1".into());
            request.task_assign = first_assign;
            let first = begin_ask(&rig.dispatch, &request).expect("first ask works");
            let before = rows(&rig, "tasks");
            request.task_assign = !first_assign;
            let error = begin_ask(&rig.dispatch, &request).expect_err("changed flag is refused");
            assert_eq!(error.code, ErrorCode::Conflict, "seat {seat}");
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("request_id_reused".into()))
            );
            assert_eq!(rows(&rig, "tasks"), before, "seat {seat}: no task changes");
            assert_eq!(rig.sender.stored().len(), 1, "seat {seat}: sent once");
            request.task_assign = first_assign;
            let replay = begin_ask(&rig.dispatch, &request).expect("original ask still replays");
            assert_eq!(replay.run_id, first.run_id);
        }
    }
}

#[test]
fn named_ask_failed_send_retries_only_original_assignment_intent() {
    let rig = rig();
    seed_named_task(&rig, WORKER, "ASSIGNED");
    let mut request = ask(OTHER, "question about task", "req-named-interrupted");
    request.task = Some("task-1".into());
    request.task_assign = true;
    rig.sender.fail_next(1);
    assert_eq!(
        begin_ask(&rig.dispatch, &request).unwrap_err().code,
        ErrorCode::IoError
    );
    let reserved = rows(&rig, "runs");
    assert_eq!(text(&reserved[0], "status").as_deref(), Some("reserved"));
    let task = rows(&rig, "tasks");
    request.task_assign = false;
    assert_eq!(
        begin_ask(&rig.dispatch, &request).unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(rows(&rig, "runs"), reserved);
    assert_eq!(rows(&rig, "tasks"), task);
    assert!(rig.sender.stored().is_empty());
    request.task_assign = true;
    let resumed = begin_ask(&rig.dispatch, &request).expect("original retry finishes");
    assert_eq!(Some(resumed.run_id), text(&reserved[0], "runId"));
    assert_eq!(rig.sender.stored().len(), 1);
    assert_eq!(rows(&rig, "tasks"), task);
}

#[test]
fn dispatch_origin_ask_passes_the_gate() {
    // Without a dispatch clock the rig cannot finish a transfer; reaching
    // the transfer (instead of queuing a question) proves the gate passed.
    let rig = rig();
    seed_named_task(&rig, WORKER, "ASSIGNED");
    let mut request = ask(OTHER, "start the stored task", "dispatch:plan:part");
    request.task = Some("task-1".into());
    request.task_assign = true;
    request.kind = Some("dispatch".into());
    let error = begin_ask(&rig.dispatch, &request).expect_err("transfer needs a clock");
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
}

#[test]
#[cfg(feature = "stall-zero-a")]
fn dispatch_origin_ask_still_moves() {
    let rig = rig();
    rig.sender.with_clock();
    seed_named_task(&rig, WORKER, "ASSIGNED");
    let mut request = ask(OTHER, "start the stored task", "dispatch:plan:part");
    request.task = Some("task-1".into());
    request.task_assign = true;
    request.kind = Some("dispatch".into());
    let start = begin_ask(&rig.dispatch, &request).expect("dispatch ask moves");
    assert!(start.task_changed);
    let sent = rig.sender.stored();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].task_assign);
    let tasks = rows(&rig, "tasks");
    assert_eq!(text(&tasks[0], "assignee").as_deref(), Some(OTHER));
    assert!(matches!(
        tasks[0].fields.get("handovers"),
        Some(JsonValue::Array(history)) if history.len() == 1
    ));
}

fn seed_unassigned_task(rig: &crate::dispatch_rig::Rig, state: &str) {
    rig.ports.store.seed(
        "tasks",
        StoredRecord {
            id: "task-1".into(),
            version: 1,
            fields: BTreeMap::from([
                ("projectId".into(), JsonValue::String(PROJECT.into())),
                ("state".into(), JsonValue::String(state.into())),
            ]),
        },
    );
}

#[test]
fn gate_tasks_read_error_fails_the_ask() {
    // An injected read error at the gate is an error of the ask, never a
    // silent "no": nothing is queued and nothing is written.
    let rig = rig();
    seed_named_task(&rig, WORKER, "ASSIGNED");
    rig.ports.store.fail_get_for("tasks");
    let mut request = ask(OTHER, "question about the task", "req-gate-error");
    request.task = Some("task-1".into());
    request.task_assign = true;
    let error = begin_ask(&rig.dispatch, &request).expect_err("gate read error fails the ask");
    assert_eq!(error.code, ErrorCode::IoError);
    assert_untouched(&rig);
}

#[test]
fn dispatcher_actor_giveout_shape_is_words_only() {
    // A dispatcher seat typing `agent ask` itself gives out nothing: the ask
    // goes through as words (the CLI names the DISPATCH line), and the task
    // is untouched. The transfer agrees because it asks the same question.
    let rig = rig();
    let mut dispatcher = base_agent("dispatcher-1", PROJECT, 10);
    dispatcher.role = AgentRole::Dispatcher;
    put_agent(&rig.ports, &dispatcher);
    seed_unassigned_task(&rig, "READY");
    let mut request = ask(WORKER, "do the task", "dispatch-words");
    request.actor = "agent:dispatcher-1".into();
    request.task = Some("task-1".into());
    request.task_assign = true;
    request.from = Some("dispatcher-1".into());
    let start = begin_ask(&rig.dispatch, &request).expect("dispatcher ask is words");
    assert!(!start.task_changed);
    assert_eq!(start.assignee, None);
    let sent = rig.sender.stored();
    assert_eq!(sent.len(), 1, "one question");
    assert!(!sent[0].task_assign, "no assignment");
    assert_eq!(sent[0].task_id.as_deref(), Some("task-1"));
    let tasks = rows(&rig, "tasks");
    assert_eq!(tasks.len(), 1);
    assert!(text(&tasks[0], "assignee").is_none(), "still no assignee");
    assert_eq!(text(&tasks[0], "state").as_deref(), Some("READY"));
}

#[test]
fn live_leader_sending_as_another_seat_is_words_only() {
    // The sender binding is part of the one question: the live leader asking
    // as another seat is words only at the gate, not a refused transfer.
    let rig = rig();
    let mut lead = base_agent(LEAD, PROJECT, 10);
    lead.role = AgentRole::Leader;
    put_agent(&rig.ports, &lead);
    let mut other_lead = base_agent(OTHER, PROJECT, 30);
    other_lead.role = AgentRole::Leader;
    put_agent(&rig.ports, &other_lead);
    seed_leader(&rig, LEAD);
    seed_unassigned_task(&rig, "READY");
    let mut request = ask(WORKER, "do the task", "leader-as-other");
    request.actor = format!("agent:{LEAD}");
    request.task = Some("task-1".into());
    request.task_assign = true;
    request.from = Some(OTHER.to_string());
    let start = begin_ask(&rig.dispatch, &request).expect("bound ask is words");
    assert!(!start.task_changed);
    let sent = rig.sender.stored();
    assert_eq!(sent.len(), 1, "one question");
    assert!(!sent[0].task_assign, "no assignment");
    let tasks = rows(&rig, "tasks");
    assert!(text(&tasks[0], "assignee").is_none(), "still no assignee");
}

#[test]
fn live_leader_actor_passes_gate_and_transfer() {
    // The live leader typing `agent ask` itself may give out unassigned open
    // work: without a dispatch clock the rig cannot finish a transfer, but
    // reaching the clock (instead of queuing a question, or refusing with
    // `leader_required`) proves the gate promised and the transfer agreed.
    let rig = rig();
    let mut lead = base_agent(LEAD, PROJECT, 10);
    lead.role = AgentRole::Leader;
    put_agent(&rig.ports, &lead);
    seed_leader(&rig, LEAD);
    seed_unassigned_task(&rig, "READY");
    let mut request = ask(WORKER, "do the task", "leader-giveout");
    request.actor = format!("agent:{LEAD}");
    request.task = Some("task-1".into());
    request.task_assign = true;
    request.from = Some(LEAD.to_string());
    let error = begin_ask(&rig.dispatch, &request).expect_err("transfer needs a clock");
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
}

#[test]
#[cfg(feature = "stall-zero-a")]
fn live_leader_actor_gives_out_unassigned() {
    // The live leader typing `agent ask` itself gives out unassigned open
    // work end to end, through the same transfer the gate promised.
    let rig = rig();
    rig.sender.with_clock();
    let mut lead = base_agent(LEAD, PROJECT, 10);
    lead.role = AgentRole::Leader;
    put_agent(&rig.ports, &lead);
    seed_leader(&rig, LEAD);
    seed_unassigned_task(&rig, "READY");
    let mut request = ask(WORKER, "do the task", "leader-giveout-full");
    request.actor = format!("agent:{LEAD}");
    request.task = Some("task-1".into());
    request.task_assign = true;
    request.from = Some(LEAD.to_string());
    let start = begin_ask(&rig.dispatch, &request).expect("live leader gives out");
    assert!(start.task_changed);
    assert_eq!(
        start.assignee, None,
        "nobody held the task at the gate read"
    );
    let sent = rig.sender.stored();
    assert_eq!(sent.len(), 1);
    assert!(sent[0].task_assign);
    let tasks = rows(&rig, "tasks");
    assert_eq!(text(&tasks[0], "assignee").as_deref(), Some(WORKER));
    assert_eq!(text(&tasks[0], "state").as_deref(), Some("ASSIGNED"));
}
