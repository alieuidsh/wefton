use std::collections::BTreeMap;
use wefton_contracts::proto_vocab::TaskState;
use wefton_feature_ports::agents::AgentService;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_messages::task_lifecycle::DirectiveSource;
use wefton_messages::task_lifecycle::TaskMeta;
use wefton_messages::task_lifecycle::TaskReportRequest;
use wefton_messages::task_lifecycle::cancel_task;
use wefton_messages::task_lifecycle::close_task;
use wefton_messages::task_lifecycle::create_task;
use wefton_messages::task_lifecycle::create_task_for_directive;
use wefton_messages::task_lifecycle::delegate_task;
use wefton_messages::task_lifecycle::get_task;
use wefton_messages::task_lifecycle::handover_task;
use wefton_messages::task_lifecycle::list_tasks;
use wefton_messages::task_lifecycle::report_task;
use wefton_messages::task_lifecycle::set_task_blocked;
use wefton_messages::task_lifecycle::waive_dependency;
use wefton_state_ports::store::{InsertRecord, StatePorts};

use crate::task_lifecycle_fakes;
pub use task_lifecycle_fakes::*;

#[test]
fn x_ctor_ok() {
    let fixture = fx();
    let leader = fixture.agents.current_leader(PROJECT).unwrap();
    assert_eq!(leader, Some(LEAD_ID.to_string()));
    let task = must_create(&fixture, &req(LEAD));
    assert!(matches!(task.state, TaskState::Ready));
    assert_eq!(task.meta, None);
    let current = get_task(&fixture.tasks, &task.id).unwrap();
    assert_eq!(current.id, task.id);
    assert_eq!(current.project_id, PROJECT.to_string());
    raw_task(&fixture, "meta-plain", "READY", None, &[]);
    let mut meta = BTreeMap::new();
    meta.insert(
        "checks".to_string(),
        JsonValue::Array(vec![JsonValue::String("unit".to_string())]),
    );
    raw_set(&fixture, "meta-plain", "meta", JsonValue::Object(meta));
    let stored = get_task(&fixture.tasks, "meta-plain").unwrap();
    assert_eq!(
        stored.meta,
        Some(TaskMeta {
            checks: vec!["unit".to_string()],
            task_class: None,
        })
    );
}

#[test]
fn x_get_bad_id() {
    let fixture = fx();
    for bad in [
        "",
        "   ",
        "task_0123456789abcdef0123456789abcdef",
        "task_任務不存在",
    ] {
        let missing = get_task(&fixture.tasks, bad).unwrap_err();
        assert!(matches!(missing.code, ErrorCode::NotFound));
        assert_eq!(missing.message, "task not found");
    }
    must_create(&fixture, &req(LEAD));
    let unknown = get_task(&fixture.tasks, "task_0123456789abcdef0123456789abcdef").unwrap_err();
    assert!(matches!(unknown.code, ErrorCode::NotFound));
    assert_eq!(unknown.message, "task not found");
}

#[test]
fn x_list_cases() {
    let fixture = fx();
    let first = must_create(&fixture, &req(LEAD));
    advance_clock(&fixture, 1);
    let second = must_create(&fixture, &req(LEAD));
    let tasks = list_tasks(&fixture.tasks, PROJECT).unwrap();
    assert_eq!(tasks.len(), 2);
    assert!(tasks[0].created_at <= tasks[1].created_at);
    assert_eq!(tasks[0].id, first.id);
    assert_eq!(tasks[1].id, second.id);
    for proj in ["proj-absent", "", "   ", "專案-不存在"] {
        assert!(list_tasks(&fixture.tasks, proj).unwrap().is_empty());
    }
}

#[test]
fn x_blocked_edge() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    let blocked = set_task_blocked(&fixture.tasks, &task.id, WORKER, true).unwrap();
    assert!(blocked.blocked);
    let cleared = set_task_blocked(&fixture.tasks, &task.id, WORKER, false).unwrap();
    assert!(!cleared.blocked);
    for bad in [
        "task_0123456789abcdef0123456789abcdef",
        "",
        "   ",
        "task_任務不存在",
    ] {
        let missing = set_task_blocked(&fixture.tasks, bad, WORKER, true).unwrap_err();
        assert!(matches!(missing.code, ErrorCode::NotFound));
        assert_eq!(missing.message, "task not found");
    }
    must_create(&fixture, &req(LEAD));
    let unknown = set_task_blocked(
        &fixture.tasks,
        "task_0123456789abcdef0123456789abcdef",
        WORKER,
        true,
    )
    .unwrap_err();
    assert!(matches!(unknown.code, ErrorCode::NotFound));
    for bad in ["", "   "] {
        let invalid = set_task_blocked(&fixture.tasks, &task.id, bad, true).unwrap_err();
        assert!(matches!(invalid.code, ErrorCode::InvalidInput));
        assert_eq!(invalid.message, "actor must be a non-empty string");
    }
    for bad in [OTHER, "agent:工人"] {
        let denied = set_task_blocked(&fixture.tasks, &task.id, bad, true).unwrap_err();
        assert!(matches!(denied.code, ErrorCode::Forbidden));
        assert_eq!(
            denied.message,
            "only the assignee, the creator or a human may flag a task as blocked"
        );
    }
}

#[test]
fn x_directive_missing_source() {
    let fixture = fx();
    let err = create_task_for_directive(&fixture.tasks, &req(LEAD)).unwrap_err();
    assert!(matches!(err.code, ErrorCode::InvalidInput));
    assert_eq!(err.message, "directiveSource needs sourceId and index");
}

#[test]
fn x_create_empty_description() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.description = String::new();
    let err = create_task(&fixture.tasks, &request).unwrap_err();
    assert!(matches!(err.code, ErrorCode::InvalidInput));
    assert_eq!(err.message, "description must be a non-empty string");
    let mut blank = req(LEAD);
    blank.description = "   ".to_string();
    let blank_err = create_task(&fixture.tasks, &blank).unwrap_err();
    assert!(matches!(blank_err.code, ErrorCode::InvalidInput));
    assert_eq!(blank_err.message, "description must be a non-empty string");
}

#[test]
fn x_create_empty_criteria() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.acceptance_criteria = Vec::new();
    let err = create_task(&fixture.tasks, &request).unwrap_err();
    assert!(matches!(err.code, ErrorCode::InvalidInput));
    assert_eq!(
        err.message,
        "acceptanceCriteria must be 1 to 50 non-empty strings of at most 2000 characters"
    );
}

#[test]
fn x_create_unknown_dep() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.dependencies = vec!["task_0123456789abcdef0123456789abcdef".to_string()];
    let err = create_task(&fixture.tasks, &request).unwrap_err();
    assert!(matches!(err.code, ErrorCode::NotFound));
    assert_eq!(err.message, "dependency task not found in project");
}

#[test]
fn x_directive_index_zero() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.directive_source = Some(DirectiveSource {
        source_id: "msg-zero".to_string(),
        index: 0,
    });
    let result = create_task_for_directive(&fixture.tasks, &request).unwrap();
    assert!(result.created);
    assert_eq!(result.task.directive_source, request.directive_source);
    let plain = must_create(&fixture, &req(LEAD));
    assert!(matches!(plain.state, TaskState::Ready));
}

#[test]
fn x_desc_bound() {
    let fixture = fx();
    let mut below = req(LEAD);
    below.description = "d".repeat(9999);
    assert!(matches!(
        must_create(&fixture, &below).state,
        TaskState::Ready
    ));
    let mut at = req(LEAD);
    at.description = "d".repeat(10000);
    assert!(matches!(must_create(&fixture, &at).state, TaskState::Ready));
    let mut over = req(LEAD);
    over.description = "d".repeat(10001);
    let err = create_task(&fixture.tasks, &over).unwrap_err();
    assert!(matches!(err.code, ErrorCode::InvalidInput));
    assert_eq!(err.message, "description must be at most 10000 characters");
    let mut wide_at = req(LEAD);
    wide_at.description = "實".repeat(10000);
    assert!(matches!(
        must_create(&fixture, &wide_at).state,
        TaskState::Ready
    ));
    let mut wide_over = req(LEAD);
    wide_over.description = "實".repeat(10001);
    let err = create_task(&fixture.tasks, &wide_over).unwrap_err();
    assert!(matches!(err.code, ErrorCode::InvalidInput));
    assert_eq!(err.message, "description must be at most 10000 characters");
    let mut criterion_at = req(LEAD);
    criterion_at.acceptance_criteria = vec!["實".repeat(2000)];
    assert!(matches!(
        must_create(&fixture, &criterion_at).state,
        TaskState::Ready
    ));
    let mut criterion_over = req(LEAD);
    criterion_over.acceptance_criteria = vec!["實".repeat(2001)];
    let err = create_task(&fixture.tasks, &criterion_over).unwrap_err();
    assert!(matches!(err.code, ErrorCode::InvalidInput));
    assert_eq!(
        err.message,
        "acceptanceCriteria must be 1 to 50 non-empty strings of at most 2000 characters"
    );
    let mut wide = req(LEAD);
    wide.description = "實作所要求的變更".to_string();
    let accepted = must_create(&fixture, &wide);
    assert!(matches!(accepted.state, TaskState::Ready));
    assert_eq!(accepted.description, "實作所要求的變更".to_string());
    let mut zero = req(LEAD);
    zero.directive_source = Some(DirectiveSource {
        source_id: "m-zero".to_string(),
        index: 0,
    });
    let stored = must_create(&fixture, &zero);
    assert!(matches!(stored.state, TaskState::Ready));
    assert_eq!(stored.directive_source, zero.directive_source);
}

#[test]
fn x_report_reported_refused() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    let err = report_task(&fixture.tasks, &task.id, &report_req(WORKER, "again")).unwrap_err();
    assert!(matches!(err.code, ErrorCode::InvalidTransition));
    assert!(
        err.details.get("reason")
            == Some(&JsonValue::String("task_report_task_closed".to_string())),
        "error reason"
    );
}

#[test]
fn dependson_only_leader_or_human_can_waive_a_closed_predecessor() {
    let fixture = fx();
    let upstream = must_create(&fixture, &req(LEAD));
    let mut request = req(LEAD);
    request.dependencies = vec![upstream.id.clone()];
    let dependent = must_create(&fixture, &request);
    assert!(waive_dependency(&fixture.tasks, &dependent.id, &upstream.id, LEAD).is_err());
    set_state(&fixture, &upstream.id, "CANCELLED");
    assert_eq!(
        waive_dependency(&fixture.tasks, &dependent.id, &upstream.id, WORKER)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden,
    );
    waive_dependency(&fixture.tasks, &dependent.id, &upstream.id, LEAD).unwrap();
    waive_dependency(&fixture.tasks, &dependent.id, &upstream.id, LEAD).unwrap();
    assert!(
        get_task(&fixture.tasks, &dependent.id)
            .unwrap()
            .dependencies
            .is_empty()
    );
}

#[test]
fn dependson_open_predecessor_waiver_explains_next_step() {
    let fixture = fx();
    let upstream = must_create(&fixture, &req(LEAD));
    let mut request = req(LEAD);
    request.dependencies = vec![upstream.id.clone()];
    let dependent = must_create(&fixture, &request);
    let error = waive_dependency(&fixture.tasks, &dependent.id, &upstream.id, LEAD)
        .expect_err("an open predecessor cannot be waived");
    assert!(error.message.contains("wait"), "{}", error.message);
    assert!(error.message.contains("retry"), "{}", error.message);
    assert!(error.message.contains("等待"), "{}", error.message);
    assert!(error.message.contains("重試"), "{}", error.message);
    assert_eq!(
        get_task(&fixture.tasks, &dependent.id)
            .unwrap()
            .dependencies,
        vec![upstream.id]
    );
}

#[test]
fn x_delegate_ok() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    let delegated = delegate_task(&fixture.tasks, &task.id, LEAD, WORKER2_ID, None).unwrap();
    assert!(matches!(delegated.state, TaskState::Assigned));
    assert_eq!(delegated.assignee, Some(WORKER2_ID.to_string()));
}

fn seed_fix_loop(fixture: &Fx, task_id: &str) {
    let mut fields = BTreeMap::new();
    fields.insert(
        "task_id".to_string(),
        JsonValue::String(task_id.to_string()),
    );
    fields.insert(
        "limit".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(2)),
    );
    fields.insert(
        "charged".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(2)),
    );
    fields.insert(
        "base_round".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(2)),
    );
    fields.insert("status".to_string(), JsonValue::String("open".to_string()));
    fields.insert(
        "next_round".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(3)),
    );
    fields.insert("owner_notice_emitted".to_string(), JsonValue::Bool(false));
    fields.insert("diverged".to_string(), JsonValue::Bool(false));
    fields.insert("stronger_pair_sent".to_string(), JsonValue::Bool(false));
    fields.insert(
        "dispatches".to_string(),
        JsonValue::Object(BTreeMap::from([("3".to_string(), JsonValue::Bool(true))])),
    );
    fields.insert(
        "verdicts".to_string(),
        JsonValue::Object(BTreeMap::from([(
            "2".to_string(),
            JsonValue::Object(BTreeMap::from([(
                "review_id".to_string(),
                JsonValue::String("review-old".to_string()),
            )])),
        )])),
    );
    fields.insert(
        "check_failures".to_string(),
        JsonValue::Object(BTreeMap::new()),
    );
    fields.insert(
        "takeover".to_string(),
        JsonValue::Object(BTreeMap::from([
            (
                "worker".to_string(),
                JsonValue::String("worker-x".to_string()),
            ),
            (
                "reviewer".to_string(),
                JsonValue::String("reviewer-x".to_string()),
            ),
        ])),
    );
    fields.insert(
        "repair_due_ms".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(9_999_999)),
    );
    fields.insert(
        "repair_round".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(3)),
    );
    fixture
        .state
        .store()
        .insert(
            "review_fix_loops",
            &InsertRecord {
                id: task_id.to_string(),
                fields,
            },
        )
        .unwrap();
}

#[test]
fn x_delegate_handover_moves_round_and_base_in_one_command() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    seed_fix_loop(&fixture, &task.id);
    // First hand-over to a fresh seat: starts a new cycle in one command.
    let before = store_operations(&fixture).len();
    let delegated = delegate_task(&fixture.tasks, &task.id, LEAD, WORKER2_ID, None).unwrap();
    assert_eq!(delegated.assignee, Some(WORKER2_ID.to_string()));
    let events = &store_operations(&fixture)[before..];
    assert_eq!(
        events
            .iter()
            .filter(|(operation, _)| operation == "commit_batch:2")
            .count(),
        1,
        "round and base move together in one store command: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|(operation, _)| operation.starts_with("update:")),
        "no split write may move one value without the other: {events:?}"
    );
    let stored = fixture
        .state
        .store()
        .get("tasks", &task.id)
        .unwrap()
        .expect("task row");
    assert_eq!(
        stored.fields.get("reworkRound"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(0)))
    );
    assert_eq!(
        stored.fields.get("reworkLimitReached"),
        Some(&JsonValue::Bool(false))
    );
    let cycle = fixture
        .state
        .store()
        .get("review_fix_loops", &task.id)
        .unwrap()
        .expect("loop row");
    assert_eq!(
        cycle.fields.get("base_round"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(0)))
    );
    assert_eq!(
        cycle.fields.get("charged"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(0)))
    );
    assert_eq!(
        cycle.fields.get("status"),
        Some(&JsonValue::String("open".to_string()))
    );
    for key in ["verdicts", "dispatches", "check_failures"] {
        assert_eq!(
            cycle.fields.get(key),
            Some(&JsonValue::Object(BTreeMap::new())),
            "{key} belongs to the old cycle"
        );
    }
    assert!(
        !cycle.fields.contains_key("takeover"),
        "takeover belongs to the old cycle"
    );
    assert!(
        !cycle.fields.contains_key("repair_due_ms"),
        "deadlines belong to the old cycle"
    );
    // Handing back to a seat that already held the task does not start a new cycle.
    fixture
        .state
        .store()
        .update("tasks", &task.id, None, &mut |row| {
            row.fields.insert(
                "reworkRound".into(),
                JsonValue::Number(JsonNumber::Unsigned(2)),
            );
            Ok(Some(row.clone()))
        })
        .unwrap();
    fixture
        .state
        .store()
        .update("review_fix_loops", &task.id, None, &mut |row| {
            row.fields
                .insert("charged".into(), JsonValue::Number(JsonNumber::Unsigned(2)));
            row.fields
                .insert("status".into(), JsonValue::String("needs_owner".into()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let before = store_operations(&fixture).len();
    let back = delegate_task(&fixture.tasks, &task.id, LEAD, WORKER_ID, None).unwrap();
    assert_eq!(back.assignee, Some(WORKER_ID.to_string()));
    let events = &store_operations(&fixture)[before..];
    assert_eq!(
        events
            .iter()
            .filter(|(operation, _)| operation == "commit_batch:1")
            .count(),
        1,
        "returning to a former holder only updates the task: {events:?}"
    );
    let stored = fixture
        .state
        .store()
        .get("tasks", &task.id)
        .unwrap()
        .expect("task row");
    assert_eq!(
        stored.fields.get("reworkRound"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(2)))
    );
    let cycle = fixture
        .state
        .store()
        .get("review_fix_loops", &task.id)
        .unwrap()
        .expect("loop row");
    assert_eq!(
        cycle.fields.get("charged"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(2)))
    );
    assert_eq!(
        cycle.fields.get("status"),
        Some(&JsonValue::String("needs_owner".to_string()))
    );
}

/// The move returns the record it wrote, with no read after the
/// commit: a fresh read decodes to the same record, so every caller
/// sees what it saw before.
#[test]
fn x_move_returns_the_record_it_wrote() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    let moved = delegate_task(&fixture.tasks, &task.id, LEAD, WORKER2_ID, None).unwrap();
    let read_back = get_task(&fixture.tasks, &task.id).unwrap();
    assert_eq!(moved, read_back);
    let moved = handover_task(&fixture.tasks, &task.id, LEAD, WORKER_ID, None).unwrap();
    let read_back = get_task(&fixture.tasks, &task.id).unwrap();
    assert_eq!(moved, read_back);
}

#[test]
fn x_delegate_edge() {
    let fixture = fx();
    for bad in [
        "task_0123456789abcdef0123456789abcdef",
        "",
        "   ",
        "task_任務不存在",
    ] {
        let missing = delegate_task(&fixture.tasks, bad, LEAD, WORKER_ID, None).unwrap_err();
        assert!(matches!(missing.code, ErrorCode::NotFound));
        assert_eq!(missing.message, "task not found");
    }
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    let unknown = delegate_task(
        &fixture.tasks,
        "task_0123456789abcdef0123456789abcdef",
        LEAD,
        WORKER_ID,
        None,
    )
    .unwrap_err();
    assert!(matches!(unknown.code, ErrorCode::NotFound));
    for bad in ["", "   "] {
        let invalid = delegate_task(&fixture.tasks, &task.id, bad, WORKER2_ID, None).unwrap_err();
        assert!(matches!(invalid.code, ErrorCode::InvalidInput));
        assert_eq!(invalid.message, "actor must be a non-empty string");
    }
    for bad in ["agent:nobody-9", "agent:工人"] {
        let denied = delegate_task(&fixture.tasks, &task.id, bad, WORKER2_ID, None).unwrap_err();
        assert!(matches!(denied.code, ErrorCode::Forbidden));
    }
    let bare = fx_custom(None, &[WORKER_ID]);
    let bare_task = must_create(&bare, &req(HUMAN));
    let leaderless =
        delegate_task(&bare.tasks, &bare_task.id, WORKER, WORKER_ID, None).unwrap_err();
    assert!(matches!(leaderless.code, ErrorCode::Forbidden));
    for bad in ["", "   "] {
        let invalid = delegate_task(&fixture.tasks, &task.id, LEAD, bad, None).unwrap_err();
        assert!(matches!(invalid.code, ErrorCode::InvalidInput));
        assert_eq!(invalid.message, "agentId must be a non-empty string");
    }
    for bad in ["ghost-9", "ghost-工人"] {
        let absent = delegate_task(&fixture.tasks, &task.id, LEAD, bad, None).unwrap_err();
        assert!(matches!(absent.code, ErrorCode::NotFound));
        assert_eq!(absent.message, "agent not found in project");
    }
    let thin = fx_custom(Some(LEAD_ID), &[]);
    let thin_task = must_create(&thin, &req(HUMAN));
    let noroster = delegate_task(&thin.tasks, &thin_task.id, LEAD, "ghost-9", None).unwrap_err();
    assert!(matches!(noroster.code, ErrorCode::NotFound));
    assert_eq!(noroster.message, "agent not found in project");
}

#[test]
fn x_cancel_ok() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    assert!(matches!(
        cancel_task(&fixture.tasks, &task.id, LEAD).unwrap().state,
        TaskState::Cancelled
    ));
}

#[test]
fn x_cancel_edge() {
    let fixture = fx();
    for bad in [
        "task_0123456789abcdef0123456789abcdef",
        "",
        "   ",
        "task_任務不存在",
    ] {
        let missing = cancel_task(&fixture.tasks, bad, LEAD).unwrap_err();
        assert!(matches!(missing.code, ErrorCode::NotFound));
        assert_eq!(missing.message, "task not found");
    }
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    let unknown = cancel_task(
        &fixture.tasks,
        "task_0123456789abcdef0123456789abcdef",
        LEAD,
    )
    .unwrap_err();
    assert!(matches!(unknown.code, ErrorCode::NotFound));
    for bad in ["", "   "] {
        let invalid = cancel_task(&fixture.tasks, &task.id, bad).unwrap_err();
        assert!(matches!(invalid.code, ErrorCode::InvalidInput));
        assert_eq!(invalid.message, "actor must be a non-empty string");
    }
    for bad in ["agent:nobody-9", "agent:工人"] {
        let denied = cancel_task(&fixture.tasks, &task.id, bad).unwrap_err();
        assert!(matches!(denied.code, ErrorCode::Forbidden));
        assert_eq!(
            denied.details["leaderId"],
            JsonValue::String(LEAD_ID.into())
        );
        assert!(denied.message.contains("wefton message send lead-1"));
        assert!(!denied.message.contains("wefton leader acquire"));
        assert!(
            denied.details.get("action") == Some(&JsonValue::String("task.cancel".to_string())),
            "error action"
        );
    }
    let bare = fx_custom(None, &[WORKER_ID]);
    let bare_task = must_create(&bare, &req(HUMAN));
    let leaderless = cancel_task(&bare.tasks, &bare_task.id, WORKER).unwrap_err();
    assert!(matches!(leaderless.code, ErrorCode::Forbidden));
}

#[test]
fn x_close_edge() {
    let fixture = fx();
    for bad in [
        "task_0123456789abcdef0123456789abcdef",
        "",
        "   ",
        "task_任務不存在",
    ] {
        let missing = close_task(&fixture.tasks, bad, HUMAN, None, false).unwrap_err();
        assert!(matches!(missing.code, ErrorCode::NotFound));
        assert_eq!(missing.message, "task not found");
    }
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    must_create(&fixture, &request);
    let unknown = close_task(
        &fixture.tasks,
        "task_0123456789abcdef0123456789abcdef",
        HUMAN,
        None,
        false,
    )
    .unwrap_err();
    assert!(matches!(unknown.code, ErrorCode::NotFound));
    for bad in ["", "   ", "agent:nobody-9", "agent:工人"] {
        let denied = close_task(
            &fixture.tasks,
            "task_0123456789abcdef0123456789abcdef",
            bad,
            None,
            false,
        )
        .unwrap_err();
        assert!(matches!(denied.code, ErrorCode::Forbidden));
        assert!(
            denied.message.contains("human or authorized leader"),
            "{}",
            denied.message
        );
    }
}

#[test]
fn x_close_reason_ok() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    let reported = report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    assert_eq!(reported.reported_artifacts, Vec::new());
    assert_eq!(reported.reported_checks, Vec::new());
    must_pass(&fixture, &task.id);
    let done = close_task(&fixture.tasks, &task.id, HUMAN, None, false).unwrap();
    assert!(matches!(done.state, TaskState::Done));
    assert_eq!(
        done.close_note,
        Some("closed by human:op after review review-1 passed".to_string())
    );
    let task2 = must_create(&fixture, &request);
    report_task(&fixture.tasks, &task2.id, &report_req(WORKER, "done")).unwrap();
    must_pass(&fixture, &task2.id);
    let done2 = close_task(&fixture.tasks, &task2.id, HUMAN, Some(""), false).unwrap();
    assert!(matches!(done2.state, TaskState::Done));
    let task3 = must_create(&fixture, &request);
    report_task(&fixture.tasks, &task3.id, &report_req(WORKER, "done")).unwrap();
    must_pass(&fixture, &task3.id);
    let done3 = close_task(&fixture.tasks, &task3.id, HUMAN, Some("  "), false).unwrap();
    assert!(matches!(done3.state, TaskState::Done));
    let task4 = must_create(&fixture, &request);
    report_task(&fixture.tasks, &task4.id, &report_req(WORKER, "done")).unwrap();
    must_pass(&fixture, &task4.id);
    let done4 = close_task(&fixture.tasks, &task4.id, HUMAN, Some("原因說明"), false).unwrap();
    assert!(matches!(done4.state, TaskState::Done));
    assert_eq!(
        done4.close_note,
        Some("closed by human:op after review review-1 passed".to_string())
    );
}

#[test]
fn x_deps_bound() {
    let fixture = fx();
    let mut upstreams = Vec::new();
    for _ in 0..51 {
        let mut upstream_req = req(LEAD);
        upstream_req.assignee_agent_id = Some(WORKER_ID.to_string());
        upstreams.push(must_create(&fixture, &upstream_req).id);
    }
    let ids: Vec<String> = upstreams.to_vec();
    let mut below = req(LEAD);
    below.dependencies = ids[..49].to_vec();
    let low = must_create(&fixture, &below);
    assert!(matches!(low.state, TaskState::Pending));
    assert_eq!(low.dependencies.len(), 49);
    let mut at = req(LEAD);
    at.dependencies = ids[..50].to_vec();
    let top = must_create(&fixture, &at);
    assert!(matches!(top.state, TaskState::Pending));
    assert_eq!(top.dependencies.len(), 50);
    let mut over = req(LEAD);
    over.dependencies = ids;
    let err = create_task(&fixture.tasks, &over).unwrap_err();
    assert!(matches!(err.code, ErrorCode::InvalidInput));
    assert_eq!(err.message, "dependencies must be at most 50 task ids");
}

#[test]
fn x_directive_validation() {
    let fixture = fx();
    let mut base = req(LEAD);
    base.assignee_agent_id = Some(WORKER_ID.to_string());
    base.directive_source = Some(DirectiveSource {
        source_id: "msg-v".to_string(),
        index: 7,
    });
    let mut empty = base.clone();
    empty.description = String::new();
    let err = create_task_for_directive(&fixture.tasks, &empty).unwrap_err();
    assert!(matches!(err.code, ErrorCode::InvalidInput));
    assert_eq!(err.message, "description must be a non-empty string");
    let mut blank = base.clone();
    blank.description = "   ".to_string();
    assert!(matches!(
        create_task_for_directive(&fixture.tasks, &blank)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    ));
    let mut nocrit = base.clone();
    nocrit.acceptance_criteria = Vec::new();
    let nocrit_err = create_task_for_directive(&fixture.tasks, &nocrit).unwrap_err();
    assert!(matches!(nocrit_err.code, ErrorCode::InvalidInput));
    assert_eq!(
        nocrit_err.message,
        "acceptanceCriteria must be 1 to 50 non-empty strings of at most 2000 characters"
    );
    let mut dup = base.clone();
    dup.meta = Some(TaskMeta {
        checks: vec!["unit".to_string(), "unit".to_string()],
        task_class: None,
    });
    let dup_err = create_task_for_directive(&fixture.tasks, &dup).unwrap_err();
    assert!(matches!(dup_err.code, ErrorCode::InvalidInput));
    assert_eq!(dup_err.message, "task checks must be distinct check names");
    let mut unknown = base.clone();
    unknown.dependencies = vec!["task_0123456789abcdef0123456789abcdef".to_string()];
    assert!(matches!(
        create_task_for_directive(&fixture.tasks, &unknown)
            .unwrap_err()
            .code,
        ErrorCode::NotFound
    ));
    let mut wide = base.clone();
    wide.description = "實作所要求的變更".to_string();
    let accepted = create_task_for_directive(&fixture.tasks, &wide).unwrap();
    assert!(accepted.created);
    assert!(matches!(accepted.task.state, TaskState::Assigned));
}

#[test]
fn x_directive_deps_over_fail() {
    let fixture = fx();
    let mut upstreams = Vec::new();
    for _ in 0..51 {
        let mut upstream_req = req(LEAD);
        upstream_req.assignee_agent_id = Some(WORKER_ID.to_string());
        upstreams.push(must_create(&fixture, &upstream_req).id);
    }
    let ids: Vec<String> = upstreams.to_vec();
    let mut base = req(LEAD);
    base.directive_source = Some(DirectiveSource {
        source_id: "msg-v49".to_string(),
        index: 1,
    });
    base.dependencies = ids[..49].to_vec();
    let low = create_task_for_directive(&fixture.tasks, &base).unwrap();
    assert!(low.created);
    assert!(matches!(low.task.state, TaskState::Pending));
    let mut at = req(LEAD);
    at.directive_source = Some(DirectiveSource {
        source_id: "msg-v50".to_string(),
        index: 1,
    });
    at.dependencies = ids[..50].to_vec();
    let top = create_task_for_directive(&fixture.tasks, &at).unwrap();
    assert!(top.created);
    assert!(matches!(top.task.state, TaskState::Pending));
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    request.directive_source = Some(DirectiveSource {
        source_id: "m-over".to_string(),
        index: 1,
    });
    request.dependencies = upstreams;
    let err = create_task_for_directive(&fixture.tasks, &request).unwrap_err();
    assert!(matches!(err.code, ErrorCode::InvalidInput));
    assert_eq!(err.message, "dependencies must be at most 50 task ids");
}

#[test]
fn x_report_edge() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    for bad in [
        "",
        "   ",
        "task_0123456789abcdef0123456789abcdef",
        "task_任務不存在",
    ] {
        let denied = report_task(&fixture.tasks, bad, &report_req(WORKER, "done")).unwrap_err();
        assert!(matches!(denied.code, ErrorCode::Forbidden));
        assert_eq!(
            denied.message,
            "task.report is not permitted for this principal"
        );
    }
    for bad in ["", "task_0123456789abcdef0123456789abcdef"] {
        let missing = report_task(&fixture.tasks, bad, &report_req(HUMAN, "done")).unwrap_err();
        assert!(matches!(missing.code, ErrorCode::NotFound));
        assert_eq!(missing.message, "task not found");
        let missing =
            report_task(&fixture.tasks, bad, &report_req("model:atlas", "done")).unwrap_err();
        assert!(matches!(missing.code, ErrorCode::Forbidden));
        assert_eq!(
            missing.message,
            "task.report is not permitted for this principal"
        );
    }
    for bad in ["", "   "] {
        let bad_req = TaskReportRequest {
            actor: bad.to_string(),
            artifacts: Vec::new(),
            checks: Vec::new(),
            summary: Some("done".to_string()),
            written_label: None,
        };
        assert!(matches!(
            report_task(&fixture.tasks, &task.id, &bad_req)
                .unwrap_err()
                .code,
            ErrorCode::Forbidden
        ));
    }
    let task2 = must_create(&fixture, &request);
    let plain = TaskReportRequest {
        actor: WORKER.to_string(),
        artifacts: Vec::new(),
        checks: Vec::new(),
        summary: None,
        written_label: None,
    };
    let reported = report_task(&fixture.tasks, &task2.id, &plain).unwrap();
    assert!(matches!(reported.state, TaskState::Reported));
    assert_eq!(reported.summary, None);
    let task3 = must_create(&fixture, &request);
    let wide = TaskReportRequest {
        actor: WORKER.to_string(),
        artifacts: Vec::new(),
        checks: Vec::new(),
        summary: Some("完成".to_string()),
        written_label: None,
    };
    let reported3 = report_task(&fixture.tasks, &task3.id, &wide).unwrap();
    assert!(matches!(reported3.state, TaskState::Reported));
    assert_eq!(reported3.summary, Some("完成".to_string()));
}

#[test]
fn x_report_items_bound() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let item = JsonValue::Object(BTreeMap::new());
    let task = must_create(&fixture, &request);
    let below: Vec<JsonValue> = (0..99).map(|_| item.clone()).collect();
    let low = TaskReportRequest {
        actor: WORKER.to_string(),
        artifacts: below.clone(),
        checks: below,
        summary: Some("done".to_string()),
        written_label: None,
    };
    let first = report_task(&fixture.tasks, &task.id, &low).unwrap();
    assert!(matches!(first.state, TaskState::Reported));
    assert_eq!(first.reported_artifacts.len(), 99);
    let task2 = must_create(&fixture, &request);
    let many: Vec<JsonValue> = (0..100).map(|_| item.clone()).collect();
    let full = TaskReportRequest {
        actor: WORKER.to_string(),
        artifacts: many.clone(),
        checks: many,
        summary: Some("done".to_string()),
        written_label: None,
    };
    let reported = report_task(&fixture.tasks, &task2.id, &full).unwrap();
    assert!(matches!(reported.state, TaskState::Reported));
    assert_eq!(reported.reported_artifacts.len(), 100);
    assert_eq!(reported.reported_checks.len(), 100);
    let task3 = must_create(&fixture, &request);
    let over: Vec<JsonValue> = (0..101).map(|_| item.clone()).collect();
    let too_many = TaskReportRequest {
        actor: WORKER.to_string(),
        artifacts: over,
        checks: Vec::new(),
        summary: Some("done".to_string()),
        written_label: None,
    };
    let err = report_task(&fixture.tasks, &task3.id, &too_many).unwrap_err();
    assert!(matches!(err.code, ErrorCode::InvalidInput));
    assert_eq!(
        err.message,
        "artifacts must be an array of at most 100 objects"
    );
}

#[test]
fn x_cancel_closed_includes_transition_target() {
    let fixture = fx();
    let task = must_create(&fixture, &req(LEAD));
    set_state(&fixture, &task.id, "DONE");
    let error = cancel_task(&fixture.tasks, &task.id, LEAD).unwrap_err();
    assert!(matches!(error.code, ErrorCode::InvalidTransition));
    assert_eq!(error.message, "illegal task transition DONE -> CANCELLED");
    assert!(
        error.details.get("to") == Some(&JsonValue::String("CANCELLED".to_string())),
        "transition target"
    );
}

#[test]
fn x_cancel_detaches_review_copy() {
    let fixture = fx();
    let task = must_create(&fixture, &req(LEAD));
    raw_set(
        &fixture,
        &task.id,
        "reviewCopy",
        JsonValue::Object(BTreeMap::new()),
    );
    let cancelled = cancel_task(&fixture.tasks, &task.id, LEAD).unwrap();
    assert!(matches!(cancelled.state, TaskState::Cancelled));
    assert!(
        stored_field(&fixture, &task.id, "reviewCopy") == JsonValue::Null,
        "review copy detached on cancel"
    );
}

#[test]
fn x_close_detaches_review_copy() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    must_pass(&fixture, &task.id);
    raw_set(
        &fixture,
        &task.id,
        "reviewCopy",
        JsonValue::Object(BTreeMap::new()),
    );
    let done = close_task(&fixture.tasks, &task.id, HUMAN, None, false).unwrap();
    assert!(matches!(done.state, TaskState::Done));
    assert!(
        stored_field(&fixture, &task.id, "reviewCopy") == JsonValue::Null,
        "review copy detached on close"
    );
}

#[test]
fn x_get_known_meta() {
    let fixture = fx();
    raw_task(&fixture, "meta-unknown", "READY", None, &[]);
    let mut meta = BTreeMap::new();
    meta.insert(
        "checks".to_string(),
        JsonValue::Array(vec![JsonValue::String("unit".to_string())]),
    );
    raw_set(&fixture, "meta-unknown", "meta", JsonValue::Object(meta));
    let task = get_task(&fixture.tasks, "meta-unknown").unwrap();
    assert_eq!(
        task.meta,
        Some(TaskMeta {
            checks: vec!["unit".to_string()],
            task_class: None,
        })
    );
}

#[test]
fn x_create_appends_audit_event() {
    let fixture = fx();
    let task = must_create(&fixture, &req(LEAD));
    let events = audit_events(&fixture);
    assert_eq!(events.len(), 1);
    let JsonValue::Object(event) = &events[0] else {
        panic!("audit event must be an object");
    };
    assert!(
        event.get("action") == Some(&JsonValue::String("task.create".to_string())),
        "audit action"
    );
    let Some(JsonValue::Object(scope)) = event.get("scope") else {
        panic!("audit scope must be an object");
    };
    assert!(
        scope.get("taskId") == Some(&JsonValue::String(task.id)),
        "audit scope taskId"
    );
}

#[test]
fn x_create_holds_lock_for_dependency_read_and_insert() {
    let fixture = fx();
    let upstream = must_create(&fixture, &req(LEAD));
    let mut request = req(LEAD);
    request.dependencies = vec![upstream.id.clone()];
    let task = must_create(&fixture, &request);
    let operations = store_operations(&fixture);
    assert!(
        operations
            .iter()
            .any(|(operation, locked)| { operation == &format!("get:{}", upstream.id) && *locked })
    );
    assert!(
        operations
            .iter()
            .any(|(operation, locked)| { operation == &format!("insert:{}", task.id) && *locked })
    );
}

#[test]
fn x_blocked_update_is_locked_and_reread() {
    let fixture = fx();
    let task = must_create(&fixture, &req(LEAD));
    let before = store_operations(&fixture).len();
    let updated = set_task_blocked(&fixture.tasks, &task.id, HUMAN, true).unwrap();
    assert!(updated.blocked);
    let operations = store_operations(&fixture);
    let events = &operations[before..];
    let get = format!("get:{}", task.id);
    let update = format!("update:{}", task.id);
    let lock_index = events
        .iter()
        .position(|(operation, _)| operation == "lock")
        .unwrap();
    let read_index = events
        .iter()
        .position(|(operation, locked)| operation == &get && *locked)
        .unwrap();
    let write_index = events
        .iter()
        .position(|(operation, locked)| operation == &update && *locked)
        .unwrap();
    assert!(lock_index < read_index && read_index < write_index);
}

#[test]
fn x_task_timestamps_use_injected_clock() {
    let fixture = fx();
    let initial = std::time::SystemTime::UNIX_EPOCH
        .checked_add(std::time::Duration::from_millis(1_760_000_000_000))
        .unwrap();
    let task = must_create(&fixture, &req(LEAD));
    assert_eq!(task.created_at, initial);
    assert_eq!(task.updated_at, initial);
    advance_clock(&fixture, 5_000);
    let updated = set_task_blocked(&fixture.tasks, &task.id, HUMAN, true).unwrap();
    assert_eq!(updated.created_at, initial);
    assert_eq!(
        updated.updated_at,
        initial
            .checked_add(std::time::Duration::from_millis(5_000))
            .unwrap()
    );
}

#[test]
fn x_forced_close_audits_reason() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    let closed = close_task(&fixture.tasks, &task.id, HUMAN, Some("urgent"), true).unwrap();
    assert!(matches!(closed.state, TaskState::Cancelled));
    assert_eq!(
        closed.close_note,
        Some("closed by human:op (forced)".to_string())
    );
    let events = audit_events(&fixture);
    let Some(JsonValue::Object(event)) = events.last() else {
        panic!("missing close audit event");
    };
    let Some(JsonValue::Object(data)) = event.get("data") else {
        panic!("missing close audit data");
    };
    assert!(
        data.get("reason") == Some(&JsonValue::String("urgent".to_string())),
        "close audit reason"
    );
    let second = must_create(&fixture, &request);
    close_task(&fixture.tasks, &second.id, HUMAN, Some("  "), true).unwrap();
    let events = audit_events(&fixture);
    let Some(JsonValue::Object(event)) = events.last() else {
        panic!("missing close audit event");
    };
    let Some(JsonValue::Object(data)) = event.get("data") else {
        panic!("missing close audit data");
    };
    assert!(
        data.get("reason") == Some(&JsonValue::Null),
        "close audit reason null"
    );
}

#[test]
fn x_report_human_known_task_control() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    let denied = report_task(&fixture.tasks, &task.id, &report_req(HUMAN, "done")).unwrap_err();
    assert!(matches!(denied.code, ErrorCode::Forbidden));
    assert_eq!(denied.message, "only the assignee may report this task");
}

fn has_locked_sequence(operations: &[(String, bool)], read: &str, write: &str) -> bool {
    let Some(lock) = operations.iter().position(|(name, _)| name == "lock") else {
        return false;
    };
    let Some(read_offset) = operations[lock + 1..]
        .iter()
        .position(|(name, held)| name == read && *held)
    else {
        return false;
    };
    let read_index = lock + 1 + read_offset;
    operations[read_index + 1..]
        .iter()
        .any(|(name, held)| name == write && *held)
}

#[test]
fn x_directive_lock_sequence() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.directive_source = Some(DirectiveSource {
        source_id: "source".to_string(),
        index: 0,
    });
    let before = store_operations(&fixture).len();
    let result = create_task_for_directive(&fixture.tasks, &request).unwrap();
    let operations = store_operations(&fixture);
    assert!(has_locked_sequence(
        &operations[before..],
        "list:tasks",
        &format!("insert:{}", result.task.id)
    ));
}

#[test]
fn x_delegate_lock_sequence() {
    let fixture = fx();
    let task = must_create(&fixture, &req(LEAD));
    let before = store_operations(&fixture).len();
    delegate_task(&fixture.tasks, &task.id, LEAD, WORKER_ID, None).unwrap();
    let operations = store_operations(&fixture);
    assert!(has_locked_sequence(
        &operations[before..],
        &format!("get:{}", task.id),
        "commit_batch:1"
    ));
}

#[test]
fn x_report_lock_sequence() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    let before = store_operations(&fixture).len();
    report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    let operations = store_operations(&fixture);
    assert!(has_locked_sequence(
        &operations[before..],
        &format!("get:{}", task.id),
        &format!("update:{}", task.id)
    ));
}

#[test]
fn x_cancel_lock_sequence() {
    let fixture = fx();
    let task = must_create(&fixture, &req(LEAD));
    let before = store_operations(&fixture).len();
    cancel_task(&fixture.tasks, &task.id, LEAD).unwrap();
    let operations = store_operations(&fixture);
    assert!(has_locked_sequence(
        &operations[before..],
        &format!("get:{}", task.id),
        &format!("update:{}", task.id)
    ));
}

#[test]
fn x_close_lock_sequence() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    must_pass(&fixture, &task.id);
    let before = store_operations(&fixture).len();
    close_task(&fixture.tasks, &task.id, HUMAN, None, false).unwrap();
    let operations = store_operations(&fixture);
    assert!(has_locked_sequence(
        &operations[before..],
        &format!("get:{}", task.id),
        "audited:1:1"
    ));
}

#[test]
fn dependson_waive_lock_sequence() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let upstream = must_create(&fixture, &request);
    let mut downstream = req(LEAD);
    downstream.dependencies = vec![upstream.id.clone()];
    let dependent = must_create(&fixture, &downstream);
    report_task(&fixture.tasks, &upstream.id, &report_req(WORKER, "done")).unwrap();
    must_pass(&fixture, &upstream.id);
    set_state(&fixture, &upstream.id, "DONE");
    let before = store_operations(&fixture).len();
    waive_dependency(&fixture.tasks, &dependent.id, &upstream.id, LEAD).unwrap();
    let operations = store_operations(&fixture);
    assert!(has_locked_sequence(
        &operations[before..],
        &format!("get:{}", dependent.id),
        &format!("update:{}", dependent.id)
    ));
}

#[test]
fn e36_task_times_written_iso() {
    let fixture = fx();
    let task = must_create(&fixture, &req(LEAD));
    let created = stored_field(&fixture, &task.id, "createdAt");
    let updated = stored_field(&fixture, &task.id, "updatedAt");
    let expected = JsonValue::String("2025-10-09T08:53:20.000Z".into());
    assert!(created == expected, "createdAt exact ISO");
    assert!(updated == expected, "updatedAt exact ISO");
    for value in [&created, &updated] {
        let JsonValue::String(text) = value else {
            panic!("timestamp must be text")
        };
        let bytes = text.as_bytes();
        assert!(bytes.len() == 24, "ISO length");
        assert!(
            bytes.iter().enumerate().all(|(i, b)| match i {
                4 | 7 => *b == b'-',
                10 => *b == b'T',
                13 | 16 => *b == b':',
                19 => *b == b'.',
                23 => *b == b'Z',
                _ => b.is_ascii_digit(),
            }),
            "ISO timestamp shape"
        );
    }
    advance_clock(&fixture, 5_000);
    let result = set_task_blocked(&fixture.tasks, &task.id, HUMAN, true).unwrap();
    assert!(result.blocked, "state change applied");
    let after_created = stored_field(&fixture, &task.id, "createdAt");
    let after_updated = stored_field(&fixture, &task.id, "updatedAt");
    assert!(after_created == expected, "createdAt unchanged");
    assert!(
        after_updated == JsonValue::String("2025-10-09T08:53:25.000Z".into()),
        "updatedAt exact ISO"
    );
    for value in [&after_created, &after_updated] {
        let JsonValue::String(text) = value else {
            panic!("timestamp must be text")
        };
        let bytes = text.as_bytes();
        assert!(bytes.len() == 24, "ISO length");
        assert!(
            bytes.iter().enumerate().all(|(i, b)| match i {
                4 | 7 => *b == b'-',
                10 => *b == b'T',
                13 | 16 => *b == b':',
                19 => *b == b'.',
                23 => *b == b'Z',
                _ => b.is_ascii_digit(),
            }),
            "ISO timestamp shape"
        );
    }
}

#[test]
fn e36_task_times_read_js_iso() {
    let fixture = fx();
    insert_task_fields(&fixture, "t1", golden_js_task());
    for key in ["createdAt", "updatedAt"] {
        let value = stored_field(&fixture, "t1", key);
        let JsonValue::String(text) = value else {
            panic!("timestamp must be text")
        };
        let bytes = text.as_bytes();
        assert!(bytes.len() == 24, "golden ISO length");
        assert!(
            bytes.iter().enumerate().all(|(i, b)| match i {
                4 | 7 => *b == b'-',
                10 => *b == b'T',
                13 | 16 => *b == b':',
                19 => *b == b'.',
                23 => *b == b'Z',
                _ => b.is_ascii_digit(),
            }),
            "golden ISO shape"
        );
    }
    let at = std::time::UNIX_EPOCH
        .checked_add(std::time::Duration::from_secs(1_794_542_400))
        .unwrap();
    let one = get_task(&fixture.tasks, "t1").unwrap();
    assert_eq!(one.id, "t1");
    assert_eq!(one.created_at, at);
    assert_eq!(one.updated_at, at);
    let rows = list_tasks(&fixture.tasks, "p1").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, "t1");
    assert_eq!(rows[0].created_at, at);
    assert_eq!(rows[0].updated_at, at);
    raw_set(
        &fixture,
        "t1",
        "createdAt",
        JsonValue::String("yesterday".into()),
    );
    let bad = get_task(&fixture.tasks, "t1").unwrap();
    assert_eq!(bad.created_at, std::time::UNIX_EPOCH);
    assert_eq!(bad.updated_at, at);
}

fn golden_js_task() -> BTreeMap<String, JsonValue> {
    use wefton_foundation::core_error::JsonNumber;
    BTreeMap::from([
        ("projectId".into(), JsonValue::String("p1".into())),
        ("creator".into(), JsonValue::String("human:x".into())),
        ("assignee".into(), JsonValue::Null),
        ("role".into(), JsonValue::Null),
        ("description".into(), JsonValue::String("work".into())),
        ("acceptanceCriteria".into(), JsonValue::Array(vec![])),
        ("dependencies".into(), JsonValue::Array(vec![])),
        ("state".into(), JsonValue::String("READY".into())),
        ("cancelReason".into(), JsonValue::Null),
        ("attempt".into(), JsonValue::Number(JsonNumber::Unsigned(0))),
        (
            "maxAttempt".into(),
            JsonValue::Number(JsonNumber::Unsigned(3)),
        ),
        ("reportedArtifacts".into(), JsonValue::Array(vec![])),
        ("reportedChecks".into(), JsonValue::Array(vec![])),
        ("checks".into(), JsonValue::Array(vec![])),
        ("runnerEvidence".into(), JsonValue::Null),
        ("summary".into(), JsonValue::Null),
        (
            "createdAt".into(),
            JsonValue::String("2026-11-13T04:00:00.000Z".into()),
        ),
        (
            "updatedAt".into(),
            JsonValue::String("2026-11-13T04:00:00.000Z".into()),
        ),
    ])
}

#[test]
fn e36_bad_created_at_control() {
    let fixture = fx();
    insert_task_fields(&fixture, "t1", golden_js_task());
    raw_set(
        &fixture,
        "t1",
        "createdAt",
        JsonValue::String("yesterday".into()),
    );
    let task = get_task(&fixture.tasks, "t1").unwrap();
    assert_eq!(task.created_at, std::time::UNIX_EPOCH);
    assert_eq!(
        task.updated_at,
        std::time::UNIX_EPOCH
            .checked_add(std::time::Duration::from_secs(1_794_542_400))
            .unwrap()
    );
}

#[test]
fn e36_clock_valid_control() {
    let fixture = fx();
    let task = must_create(&fixture, &req(LEAD));
    assert!(
        stored_field(&fixture, &task.id, "createdAt")
            == JsonValue::String("2025-10-09T08:53:20.000Z".into()),
        "clock control timestamp"
    );
}

#[test]
fn e36_clock_out_of_range() {
    let fixture = fx();
    advance_clock(&fixture, 253_402_300_800_000 - 1_760_000_000_000);
    let error = create_task(&fixture.tasks, &req(LEAD)).err().unwrap();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message == "clock time is out of range",
        "clock error message"
    );
    assert!(error.details.is_empty(), "clock error details");
    assert!(
        store_operations(&fixture)
            .iter()
            .all(|(operation, _)| !operation.starts_with("insert:")),
        "no store insert"
    );

    let existing = fx();
    let task = must_create(&existing, &req(LEAD));
    let before = stored_field(&existing, &task.id, "updatedAt");
    advance_clock(&existing, 253_402_300_800_000 - 1_760_000_000_000);
    let refusal = set_task_blocked(&existing.tasks, &task.id, HUMAN, true)
        .err()
        .unwrap();
    assert_eq!(refusal.code, ErrorCode::InvalidInput);
    assert!(
        refusal.message == "clock time is out of range",
        "update clock error"
    );
    assert!(
        stored_field(&existing, &task.id, "updatedAt") == before,
        "timestamp unchanged"
    );
    assert!(
        store_operations(&existing)
            .iter()
            .all(|(operation, _)| !operation.starts_with("update:")),
        "no store update"
    );
    let overflow = fx();
    advance_clock(&overflow, u64::MAX);
    let error = create_task(&overflow.tasks, &req(LEAD)).err().unwrap();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert!(
        error.message == "clock time is out of range",
        "overflow clock error"
    );
    assert!(
        store_operations(&overflow)
            .iter()
            .all(|(operation, _)| !operation.starts_with("insert:")),
        "overflow does not write"
    );
}
