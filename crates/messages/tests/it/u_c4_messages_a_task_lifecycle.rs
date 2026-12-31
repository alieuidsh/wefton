use std::collections::BTreeMap;
use wefton_contracts::proto_vocab::TaskState;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue};
use wefton_messages::task_lifecycle::DirectiveSource;
use wefton_messages::task_lifecycle::TaskMeta;
use wefton_messages::task_lifecycle::TaskRecord;
use wefton_messages::task_lifecycle::cancel_task;
use wefton_messages::task_lifecycle::close_task;
use wefton_messages::task_lifecycle::close_task_with_cleanup;
use wefton_messages::task_lifecycle::create_task;
use wefton_messages::task_lifecycle::create_task_for_directive;
use wefton_messages::task_lifecycle::delegate_task;
use wefton_messages::task_lifecycle::get_task;
use wefton_messages::task_lifecycle::report_task;
use wefton_messages::task_lifecycle::set_task_blocked;
use wefton_state_ports::store::StatePorts;

use crate::task_lifecycle_fakes;
pub use task_lifecycle_fakes::*;

#[test]
fn model_claim_reads_no_dispatch_feed() {
    use wefton_contracts::stall_zero::DispatchSelector;
    use wefton_feature_ports::stall_zero::DispatchEventsPort;
    let fixture = fx();
    let reader = wefton_messages::wait_events::dispatch_event_reader(
        fixture.state.as_ref(),
        fixture.clock.as_ref(),
    );
    let deadline = std::time::SystemTime::now();
    let human = reader.wait_dispatch(
        PROJECT,
        HUMAN,
        DispatchSelector::Dispatch("d1".to_string()),
        deadline,
    );
    let human_debug = format!("{human:?}");
    assert!(
        !human_debug.contains("dispatch_feed_forbidden"),
        "fixture sanity: {human_debug}"
    );
    let model = reader.wait_dispatch(
        PROJECT,
        "model:atlas",
        DispatchSelector::Dispatch("d1".to_string()),
        deadline,
    );
    assert!(
        format!("{model:?}").contains("dispatch_feed_forbidden"),
        "a bare model claim reads no dispatch feed: {model:?}"
    );
}

#[test]
fn dependson_done_without_promotion_waits_for_a_decision() {
    let fixture = fx();
    let mut upstream_req = req(LEAD);
    upstream_req.assignee_agent_id = Some(WORKER_ID.to_string());
    let upstream = must_create(&fixture, &upstream_req);
    let mut dep_req = req(LEAD);
    dep_req.dependencies = vec![upstream.id.clone()];
    let dependent = must_create(&fixture, &dep_req);
    assert!(matches!(dependent.state, TaskState::Pending));
    let reported = report_task(&fixture.tasks, &upstream.id, &report_req(WORKER, "done")).unwrap();
    assert!(matches!(reported.state, TaskState::Reported));
    must_pass(&fixture, &upstream.id);
    let done = close_task(&fixture.tasks, &upstream.id, HUMAN, None, false).unwrap();
    assert!(matches!(done.state, TaskState::Done));
    let current = get_task(&fixture.tasks, &dependent.id).unwrap();
    assert_eq!(current.state, TaskState::Pending);
    assert_closed_dependency(&fixture, &dependent.id, &upstream.id);
}

#[test]
fn model_claim_creates_closes_and_waives_no_task() {
    let fixture = fx();
    let mut request = req("model:atlas");
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let error = create_task(&fixture.tasks, &request).unwrap_err();
    assert!(matches!(error.code, ErrorCode::Forbidden));
    let mut human = req(HUMAN);
    human.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &human);
    report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    must_pass(&fixture, &task.id);
    assert!(close_task(&fixture.tasks, &task.id, "model:atlas", None, false).is_err());
    let mut second = req(HUMAN);
    second.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &second);
    report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    assert!(waive_close(&fixture, &task.id, "model:atlas", Some("ship it")).is_err());
}

#[test]
fn t09_failed_upstream() {
    let fixture = fx();
    let mut upstream_req = req(LEAD);
    upstream_req.assignee_agent_id = Some(WORKER_ID.to_string());
    let upstream = must_create(&fixture, &upstream_req);
    let mut dep_req = req(LEAD);
    dep_req.dependencies = vec![upstream.id.clone()];
    let dependent = must_create(&fixture, &dep_req);
    assert!(matches!(dependent.state, TaskState::Pending));
    set_state(&fixture, &upstream.id, "FAILED");
    let current = get_task(&fixture.tasks, &dependent.id).unwrap();
    assert!(matches!(current.state, TaskState::Pending));
    assert_closed_dependency(&fixture, &dependent.id, &upstream.id);
}

#[test]
fn t09_cancelled_upstream() {
    let fixture = fx();
    let mut upstream_req = req(LEAD);
    upstream_req.assignee_agent_id = Some(WORKER_ID.to_string());
    let upstream = must_create(&fixture, &upstream_req);
    let mut dep_req = req(LEAD);
    dep_req.dependencies = vec![upstream.id.clone()];
    let dependent = must_create(&fixture, &dep_req);
    assert!(matches!(dependent.state, TaskState::Pending));
    set_state(&fixture, &upstream.id, "CANCELLED");
    let current = get_task(&fixture.tasks, &dependent.id).unwrap();
    assert!(matches!(current.state, TaskState::Pending));
    assert_closed_dependency(&fixture, &dependent.id, &upstream.id);
}

fn assert_closed_dependency(fixture: &Fx, dependent: &str, upstream: &str) {
    let choices =
        wefton_messages::task_lifecycle::dependency_choices(fixture.state.as_ref(), PROJECT)
            .unwrap();
    assert!(
        choices
            .iter()
            .any(|choice| choice.id == format!("upstream-closed:{dependent}:{upstream}"))
    );
}

#[test]
fn t06_human_report_forbidden() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    let err = report_task(&fixture.tasks, &task.id, &report_req(HUMAN, "done")).unwrap_err();
    assert!(matches!(err.code, ErrorCode::Forbidden));
}

#[test]
fn t06_assignee_report() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    let reported = report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    assert!(matches!(reported.state, TaskState::Reported));
    assert_eq!(reported.summary, Some("done".to_string()));
}

#[test]
fn t08_agent_close_forbidden() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    let err = close_task(
        &fixture.tasks,
        &task.id,
        WORKER,
        Some("no longer needed"),
        false,
    )
    .unwrap_err();
    assert!(matches!(err.code, ErrorCode::Forbidden));
    assert!(
        err.message.contains("human or authorized leader"),
        "{}",
        err.message
    );
}

#[test]
fn dependson_human_close_does_not_start_assigned_dependent() {
    let fixture = fx();
    let mut upstream_req = req(LEAD);
    upstream_req.assignee_agent_id = Some(WORKER_ID.to_string());
    let upstream = must_create(&fixture, &upstream_req);
    let mut dep_req = req(LEAD);
    dep_req.assignee_agent_id = Some(WORKER2_ID.to_string());
    dep_req.dependencies = vec![upstream.id.clone()];
    let dependent = must_create(&fixture, &dep_req);
    assert!(matches!(dependent.state, TaskState::Pending));
    report_task(&fixture.tasks, &upstream.id, &report_req(WORKER, "done")).unwrap();
    must_pass(&fixture, &upstream.id);
    let done = close_task(&fixture.tasks, &upstream.id, HUMAN, None, false).unwrap();
    assert!(matches!(done.state, TaskState::Done));
    let current = get_task(&fixture.tasks, &dependent.id).unwrap();
    assert_eq!(current.state, TaskState::Pending);
    assert_closed_dependency(&fixture, &dependent.id, &upstream.id);
}

#[test]
fn t07_cancel_upstream() {
    let fixture = fx();
    let mut upstream_req = req(LEAD);
    upstream_req.assignee_agent_id = Some(WORKER_ID.to_string());
    let upstream = must_create(&fixture, &upstream_req);
    let mut dep_req = req(LEAD);
    dep_req.dependencies = vec![upstream.id.clone()];
    let dependent = must_create(&fixture, &dep_req);
    assert!(matches!(dependent.state, TaskState::Pending));
    let cancelled = cancel_task(&fixture.tasks, &upstream.id, LEAD).unwrap();
    assert!(matches!(cancelled.state, TaskState::Cancelled));
    let current = get_task(&fixture.tasks, &dependent.id).unwrap();
    assert!(matches!(current.state, TaskState::Pending));
}

#[test]
fn t23_directive_idempotent() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    request.directive_source = Some(DirectiveSource {
        source_id: "msg-1".to_string(),
        index: 0,
    });
    let first = create_task_for_directive(&fixture.tasks, &request).unwrap();
    assert!(first.created);
    let second = create_task_for_directive(&fixture.tasks, &request).unwrap();
    assert!(!second.created);
    assert_eq!(first.task.id, second.task.id);
}

#[test]
fn t01_meta_checks_valid() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.meta = Some(TaskMeta {
        checks: vec!["unit".to_string()],
        task_class: None,
    });
    let task = must_create(&fixture, &request);
    assert_eq!(
        task.meta,
        Some(TaskMeta {
            checks: vec!["unit".to_string()],
            task_class: None,
        })
    );
}

#[test]
fn t01_meta_unknown_field() {
    let fixture = fx();
    raw_task(&fixture, "meta-unknown", "READY", None, &[]);
    let mut meta = BTreeMap::new();
    meta.insert(
        "checks".to_string(),
        JsonValue::Array(vec![JsonValue::String("unit".to_string())]),
    );
    meta.insert("unknown".to_string(), JsonValue::Bool(true));
    raw_set(&fixture, "meta-unknown", "meta", JsonValue::Object(meta));
    let err = get_task(&fixture.tasks, "meta-unknown").unwrap_err();
    assert!(matches!(err.code, ErrorCode::InvalidInput));
    assert_eq!(err.message, "task meta must contain only checks");
}

#[test]
fn t01_meta_duplicate_check() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.meta = Some(TaskMeta {
        checks: vec!["unit".to_string(), "unit".to_string()],
        task_class: None,
    });
    let err = create_task(&fixture.tasks, &request).unwrap_err();
    assert!(matches!(err.code, ErrorCode::InvalidInput));
    assert_eq!(err.message, "task checks must be distinct check names");
}

#[test]
fn t02_create_ready() {
    let fixture = fx();
    let task = must_create(&fixture, &req(LEAD));
    assert!(matches!(task.state, TaskState::Ready));
    assert_eq!(task.assignee, None);
}

#[test]
fn t02_create_assigned() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    assert!(matches!(task.state, TaskState::Assigned));
    assert_eq!(task.assignee, Some(WORKER_ID.to_string()));
}

#[test]
fn t02_create_pending() {
    let fixture = fx();
    let mut upstream_req = req(LEAD);
    upstream_req.assignee_agent_id = Some(WORKER_ID.to_string());
    let upstream = must_create(&fixture, &upstream_req);
    let mut request = req(LEAD);
    request.dependencies = vec![upstream.id.clone()];
    let task = must_create(&fixture, &request);
    assert!(matches!(task.state, TaskState::Pending));
}

#[test]
fn dependson_create_after_predecessor_failed() {
    let fixture = fx();
    let mut upstream_req = req(LEAD);
    upstream_req.assignee_agent_id = Some(WORKER_ID.to_string());
    let upstream = must_create(&fixture, &upstream_req);
    set_state(&fixture, &upstream.id, "FAILED");
    let mut request = req(LEAD);
    request.dependencies = vec![upstream.id.clone()];
    let task = must_create(&fixture, &request);
    assert_eq!(task.state, TaskState::Pending);
    assert_closed_dependency(&fixture, &task.id, &upstream.id);
}

#[test]
fn dependson_create_after_predecessor_cancelled() {
    let fixture = fx();
    let mut upstream_req = req(LEAD);
    upstream_req.assignee_agent_id = Some(WORKER_ID.to_string());
    let upstream = must_create(&fixture, &upstream_req);
    set_state(&fixture, &upstream.id, "CANCELLED");
    let mut request = req(LEAD);
    request.dependencies = vec![upstream.id.clone()];
    let task = must_create(&fixture, &request);
    assert_eq!(task.state, TaskState::Pending);
    assert_closed_dependency(&fixture, &task.id, &upstream.id);
}

#[test]
fn t05_delegate_nonleader() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    let err = delegate_task(&fixture.tasks, &task.id, OTHER, WORKER2_ID, None).unwrap_err();
    assert!(matches!(err.code, ErrorCode::Forbidden));
    assert_eq!(err.details["leaderId"], JsonValue::String(LEAD_ID.into()));
    assert!(err.message.contains("wefton message send lead-1"));
    assert!(!err.message.contains("wefton leader acquire"));

    let bare = fx_custom(None, &[WORKER_ID, WORKER2_ID, "other-1"]);
    let task = must_create(&bare, &req(HUMAN));
    let err = delegate_task(&bare.tasks, &task.id, OTHER, WORKER2_ID, None).unwrap_err();
    assert!(matches!(err.code, ErrorCode::Forbidden));
    assert!(
        err.message.contains(
            "wefton leader acquire --agent other-1 --project proj-demo --actor agent:other-1"
        ),
        "{}",
        err.message
    );
}

#[test]
fn t06_report_clears_blocked() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    let blocked = set_task_blocked(&fixture.tasks, &task.id, WORKER, true).unwrap();
    assert!(blocked.blocked);
    let reported = report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    assert!(matches!(reported.state, TaskState::Reported));
    assert!(!reported.blocked);
    assert_eq!(reported.report_revision, 1);
}

#[test]
fn t08_force_assigned() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    let closed = close_task(
        &fixture.tasks,
        &task.id,
        HUMAN,
        Some("stale direction"),
        true,
    )
    .unwrap();
    assert!(matches!(closed.state, TaskState::Cancelled));
    assert_eq!(
        closed.close_note,
        Some("closed by human:op (forced)".to_string())
    );
}

#[test]
fn t08_force_in_progress() {
    let fixture = fx();
    raw_task(
        &fixture,
        "in-progress-1",
        "IN_PROGRESS",
        Some(WORKER_ID),
        &[],
    );
    let closed = close_task(
        &fixture.tasks,
        "in-progress-1",
        HUMAN,
        Some("stale direction"),
        true,
    )
    .unwrap();
    assert!(matches!(closed.state, TaskState::Cancelled));
    assert_eq!(
        closed.close_note,
        Some("closed by human:op (forced)".to_string())
    );
}

#[test]
fn t05_new_assignee_resets_rework() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    raw_set(
        &fixture,
        &task.id,
        "reworkRound",
        JsonValue::Number(JsonNumber::Unsigned(5)),
    );
    raw_set(
        &fixture,
        &task.id,
        "reworkLimitReached",
        JsonValue::Bool(true),
    );
    let delegated = delegate_task(&fixture.tasks, &task.id, LEAD, WORKER2_ID, None).unwrap();
    assert!(matches!(delegated.state, TaskState::Assigned));
    assert_eq!(delegated.assignee, Some(WORKER2_ID.to_string()));
    assert!(
        stored_field(&fixture, &task.id, "reworkRound")
            == JsonValue::Number(JsonNumber::Unsigned(0)),
        "rework round reset"
    );
    assert!(
        stored_field(&fixture, &task.id, "reworkLimitReached") == JsonValue::Bool(false),
        "rework limit reset"
    );
}

#[test]
fn t06_report_clears_reviews() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    raw_set(
        &fixture,
        &task.id,
        "reviews",
        JsonValue::Array(vec![JsonValue::String("review".to_string())]),
    );
    let reported = report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    assert!(matches!(reported.state, TaskState::Reported));
    assert!(
        stored_field(&fixture, &task.id, "reviews") == JsonValue::Array(Vec::new()),
        "reviews cleared"
    );
}

#[test]
fn t07_cancelled_dependency_reason() {
    let fixture = fx();
    let mut upstream_req = req(LEAD);
    upstream_req.assignee_agent_id = Some(WORKER_ID.to_string());
    let upstream = must_create(&fixture, &upstream_req);
    let mut dep_req = req(LEAD);
    dep_req.dependencies = vec![upstream.id.clone()];
    let dependent = must_create(&fixture, &dep_req);
    cancel_task(&fixture.tasks, &upstream.id, LEAD).unwrap();
    let current = get_task(&fixture.tasks, &dependent.id).unwrap();
    assert!(matches!(current.state, TaskState::Pending));
    assert_closed_dependency(&fixture, &dependent.id, &upstream.id);
}

#[test]
fn t08_reported_close_requires_review() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    let err = close_task(&fixture.tasks, &task.id, HUMAN, Some("verified"), false).unwrap_err();
    assert!(matches!(err.code, ErrorCode::Conflict));
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("task_close_review_required".into())),
        "stable refusal reason"
    );
    assert!(
        err.message.contains(&task.id)
            && err.message.contains("review state: none")
            && err.message.contains("review assign")
            && err.message.contains("review verify")
            && err.message.contains("審查狀態"),
        "refusal names the task, the review state and the next command in both languages: {}",
        err.message
    );
    assert_eq!(
        stored_field(&fixture, &task.id, "state"),
        JsonValue::String("REPORTED".into()),
        "refused close leaves the task state unchanged"
    );
    let events = audit_events(&fixture);
    assert!(
        !events.iter().any(|event| matches!(event, JsonValue::Object(fields) if fields.get("action") == Some(&JsonValue::String("task.close".into())))),
        "no task.close event on refusal"
    );
    let refused: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            JsonValue::Object(fields)
                if fields.get("action")
                    == Some(&JsonValue::String("task.close.refused".into())) =>
            {
                Some(fields.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(refused.len(), 1, "exactly one refusal audit line");
    let Some(JsonValue::Object(data)) = refused[0].get("data") else {
        panic!("missing refusal audit data");
    };
    assert_eq!(
        data.get("taskId"),
        Some(&JsonValue::String(task.id.clone())),
        "refusal audit names the task"
    );
    assert_eq!(
        data.get("reason"),
        Some(&JsonValue::String("task_close_review_required".into())),
        "refusal audit reason"
    );
}

#[test]
fn t08_reported_close_note_with_pass() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    must_pass(&fixture, &task.id);
    let done = close_task(&fixture.tasks, &task.id, HUMAN, Some("verified"), false).unwrap();
    assert!(matches!(done.state, TaskState::Done));
    assert_eq!(
        done.close_note,
        Some("closed by human:op after review review-1 passed".to_string())
    );
    let events = audit_events(&fixture);
    let Some(JsonValue::Object(event)) = events.last() else {
        panic!("missing close audit event");
    };
    assert!(
        event.get("action") == Some(&JsonValue::String("task.close".to_string())),
        "audit action"
    );
    let Some(JsonValue::Object(data)) = event.get("data") else {
        panic!("missing close audit data");
    };
    assert!(
        data.get("reason") == Some(&JsonValue::String("verified".to_string())),
        "close audit reason"
    );
    assert_eq!(
        data.get("reviewId"),
        Some(&JsonValue::String("review-1".to_string())),
        "close audit review"
    );
    let task2 = must_create(&fixture, &request);
    report_task(&fixture.tasks, &task2.id, &report_req(WORKER, "done")).unwrap();
    must_pass(&fixture, &task2.id);
    close_task(&fixture.tasks, &task2.id, HUMAN, None, false).unwrap();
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
fn t23_existing_open_assignee() {
    let fixture = fx();
    let mut open_req = req(LEAD);
    open_req.assignee_agent_id = Some(WORKER_ID.to_string());
    let open = must_create(&fixture, &open_req);
    assert!(matches!(open.state, TaskState::Assigned));
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    request.directive_source = Some(DirectiveSource {
        source_id: "msg-9".to_string(),
        index: 3,
    });
    let result = create_task_for_directive(&fixture.tasks, &request).unwrap();
    assert!(!result.created);
    assert_eq!(result.task.id, open.id);
}

fn stored_version(fixture: &Fx, id: &str) -> u64 {
    fixture
        .state
        .store()
        .get("tasks", id)
        .unwrap()
        .unwrap()
        .version
}

#[test]
fn report_revision_overflow_refused() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    raw_set(
        &fixture,
        &task.id,
        "reportRevision",
        JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
    );
    let before_state = stored_field(&fixture, &task.id, "state");
    let before_revision = stored_field(&fixture, &task.id, "reportRevision");
    let before_version = stored_version(&fixture, &task.id);
    let err = report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap_err();
    assert!(matches!(err.code, ErrorCode::InvalidInput));
    assert_eq!(err.message, "report revision is out of range");
    let after_state = stored_field(&fixture, &task.id, "state");
    let after_revision = stored_field(&fixture, &task.id, "reportRevision");
    let after_version = stored_version(&fixture, &task.id);
    assert!(before_state == after_state, "state unchanged");
    assert!(
        before_revision == after_revision,
        "reportRevision unchanged"
    );
    assert!(before_version == after_version, "version unchanged");
    assert!(
        after_revision == JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
        "reportRevision stays MAX"
    );
}

#[test]
fn report_revision_increment_control() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    raw_set(
        &fixture,
        &task.id,
        "reportRevision",
        JsonValue::Number(JsonNumber::Unsigned(0)),
    );
    let before_version = stored_version(&fixture, &task.id);
    let reported = report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    assert!(matches!(reported.state, TaskState::Reported));
    assert!(
        reported.report_revision == 1,
        "reportRevision increments to 1"
    );
    assert!(
        stored_field(&fixture, &task.id, "reportRevision")
            == JsonValue::Number(JsonNumber::Unsigned(1)),
        "stored reportRevision is 1"
    );
    assert!(
        stored_field(&fixture, &task.id, "state") == JsonValue::String("REPORTED".to_string()),
        "stored state is REPORTED"
    );
    assert!(
        stored_version(&fixture, &task.id) == before_version + 1,
        "stored version increments"
    );
}

#[test]
fn a1_delegate_writes_assigned_at() {
    let fixture = fx();
    let task = must_create(&fixture, &req(LEAD));
    advance_clock(&fixture, 5_000);
    let assigned = delegate_task(&fixture.tasks, &task.id, LEAD, WORKER_ID, None).unwrap();
    assert!(matches!(assigned.state, TaskState::Assigned));
    let at = stored_field(&fixture, &task.id, "assignedAt");
    let updated = stored_field(&fixture, &task.id, "updatedAt");
    assert!(at == updated, "assignment and update times match");
    assert!(
        at == JsonValue::String("2025-10-09T08:53:25.000Z".into()),
        "assignment time"
    );
    assert!(
        stored_field(&fixture, &task.id, "createdAt")
            == JsonValue::String("2025-10-09T08:53:20.000Z".into()),
        "creation time unchanged"
    );
}

#[test]
fn dependson_close_leaves_first_turn_timestamp_absent() {
    let fixture = fx();
    let mut upstream_req = req(LEAD);
    upstream_req.assignee_agent_id = Some(WORKER_ID.to_string());
    let upstream = must_create(&fixture, &upstream_req);
    let mut dep_req = req(LEAD);
    dep_req.assignee_agent_id = Some(WORKER2_ID.to_string());
    dep_req.dependencies = vec![upstream.id.clone()];
    let dependent = must_create(&fixture, &dep_req);
    assert!(matches!(dependent.state, TaskState::Pending));
    report_task(&fixture.tasks, &upstream.id, &report_req(WORKER, "done")).unwrap();
    must_pass(&fixture, &upstream.id);
    close_task(&fixture.tasks, &upstream.id, HUMAN, None, false).unwrap();
    let result = get_task(&fixture.tasks, &dependent.id).unwrap();
    assert_eq!(result.state, TaskState::Pending);
    assert!(!stored_has_field(&fixture, &dependent.id, "assignedAt"));
}

#[test]
fn dependson_close_leaves_unassigned_dependent_pending() {
    let fixture = fx();
    let mut upstream_req = req(LEAD);
    upstream_req.assignee_agent_id = Some(WORKER_ID.to_string());
    let upstream = must_create(&fixture, &upstream_req);
    let mut dep_req = req(LEAD);
    dep_req.dependencies = vec![upstream.id.clone()];
    let dependent = must_create(&fixture, &dep_req);
    assert!(matches!(dependent.state, TaskState::Pending));
    report_task(&fixture.tasks, &upstream.id, &report_req(WORKER, "done")).unwrap();
    must_pass(&fixture, &upstream.id);
    close_task(&fixture.tasks, &upstream.id, HUMAN, None, false).unwrap();
    let result = get_task(&fixture.tasks, &dependent.id).unwrap();
    assert!(matches!(result.state, TaskState::Pending));
    assert!(
        !stored_has_field(&fixture, &dependent.id, "assignedAt"),
        "pending task has no assignedAt key"
    );
}

#[test]
fn a1_create_has_no_assigned_at() {
    let fixture = fx();
    let unassigned = must_create(&fixture, &req(LEAD));
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let assigned = must_create(&fixture, &request);
    assert!(matches!(unassigned.state, TaskState::Ready));
    assert!(matches!(assigned.state, TaskState::Assigned));
    assert!(
        !stored_has_field(&fixture, &unassigned.id, "assignedAt"),
        "unassigned creation has no key"
    );
    assert!(
        !stored_has_field(&fixture, &assigned.id, "assignedAt"),
        "assigned creation has no key"
    );
}

#[test]
fn r11_close_commits_record_and_obligation_together() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.into());
    let task = must_create(&fixture, &request);
    report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    must_pass(&fixture, &task.id);
    close_task(&fixture.tasks, &task.id, HUMAN, None, false).unwrap();
    assert!(
        store_operations(&fixture)
            .iter()
            .any(|(op, locked)| op == "audited:1:1" && *locked)
    );
}

#[test]
fn r11_report_then_close_happy_path() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.into());
    let task = must_create(&fixture, &request);
    assert!(matches!(task.state, TaskState::Assigned));
    assert!(matches!(
        report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done"))
            .unwrap()
            .state,
        TaskState::Reported
    ));
    must_pass(&fixture, &task.id);
    assert!(matches!(
        close_task(&fixture.tasks, &task.id, HUMAN, None, false)
            .unwrap()
            .state,
        TaskState::Done
    ));
    let events = audit_events(&fixture);
    for action in ["task.report", "task.close"] {
        assert_eq!(events.iter().filter(|event| matches!(event, JsonValue::Object(fields) if fields.get("action") == Some(&JsonValue::String(action.into())))).count(), 1);
    }
}

fn waive_close(
    fixture: &Fx,
    id: &str,
    actor: &str,
    reason: Option<&str>,
) -> Result<TaskRecord, wefton_foundation::core_error::WeftonError> {
    close_task_with_cleanup(&fixture.tasks, id, actor, None, false, reason, |cleanup| {
        cleanup.run()
    })
}

fn set_review_mode(fixture: &Fx, mode: &str) {
    let mut review = BTreeMap::new();
    review.insert("mode".to_string(), JsonValue::String(mode.to_string()));
    let mut policy = BTreeMap::new();
    policy.insert("review".to_string(), JsonValue::Object(review));
    let mut fields = BTreeMap::new();
    fields.insert("policy".to_string(), JsonValue::Object(policy));
    fixture
        .state
        .store()
        .insert(
            "projects",
            &wefton_state_ports::store::InsertRecord {
                id: PROJECT.to_string(),
                fields,
            },
        )
        .unwrap();
}

#[test]
fn t08_waive_by_human_closes_and_audits() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    let done = waive_close(&fixture, &task.id, HUMAN, Some("ship it")).unwrap();
    assert!(matches!(done.state, TaskState::Done));
    assert_eq!(
        done.close_note,
        Some("closed by human:op with review waiver: ship it".to_string())
    );
    let events = audit_events(&fixture);
    let waived: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            JsonValue::Object(fields)
                if fields.get("action") == Some(&JsonValue::String("task.close.waive".into())) =>
            {
                Some(fields.clone())
            }
            _ => None,
        })
        .collect();
    assert_eq!(waived.len(), 1, "one waiver audit record");
    let Some(JsonValue::Object(data)) = waived[0].get("data") else {
        panic!("missing waiver audit data");
    };
    assert_eq!(
        data.get("waiveReason"),
        Some(&JsonValue::String("ship it".to_string())),
        "waiver audit carries the reason"
    );
    assert!(
        events.iter().any(
            |event| matches!(event, JsonValue::Object(fields) if fields.get("action") == Some(&JsonValue::String("task.close".into())))
        ),
        "the waived close still audits task.close"
    );
}

#[test]
fn t08_waive_by_worker_refused() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    let err = waive_close(&fixture, &task.id, WORKER, Some("ship it")).unwrap_err();
    assert!(matches!(err.code, ErrorCode::Forbidden));
    assert_eq!(
        stored_field(&fixture, &task.id, "state"),
        JsonValue::String("REPORTED".into()),
        "worker waiver leaves the task state unchanged"
    );
}

#[test]
fn t08_legacy_review_mode_migrates_before_close() {
    let fixture = fx();
    let review = JsonValue::Object(BTreeMap::from([(
        "mode".into(),
        JsonValue::String("off".into()),
    )]));
    let limits = JsonValue::Object(BTreeMap::from([("review".into(), review)]));
    let policy = JsonValue::Object(BTreeMap::from([("limits".into(), limits)]));
    fixture
        .state
        .store()
        .insert(
            "projects",
            &wefton_state_ports::store::InsertRecord {
                id: PROJECT.into(),
                fields: BTreeMap::from([("policy".into(), policy)]),
            },
        )
        .unwrap();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    close_task(&fixture.tasks, &task.id, HUMAN, None, false).unwrap();
    let project = fixture
        .state
        .store()
        .get("projects", PROJECT)
        .unwrap()
        .unwrap();
    let JsonValue::Object(policy) = &project.fields["policy"] else {
        panic!("policy")
    };
    assert!(policy.contains_key("review"), "{policy:?}");
}

#[test]
fn t08_suppressed_mode_off_closes_without_pass() {
    let fixture = fx();
    set_review_mode(&fixture, "off");
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    let done = close_task(&fixture.tasks, &task.id, HUMAN, None, false).unwrap();
    assert!(matches!(done.state, TaskState::Done));
    assert_eq!(
        done.close_note,
        Some("closed by human:op; review not required (mode off)".to_string())
    );
}

#[test]
fn t08_suppressed_t3_only_skips_untiered_tasks() {
    let fixture = fx();
    set_review_mode(&fixture, "t3-only");
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    let done = close_task(&fixture.tasks, &task.id, HUMAN, None, false).unwrap();
    assert!(matches!(done.state, TaskState::Done));
    let tiered = must_create(&fixture, &request);
    report_task(&fixture.tasks, &tiered.id, &report_req(WORKER, "done")).unwrap();
    raw_set(
        &fixture,
        &tiered.id,
        "tier",
        JsonValue::String("T3".to_string()),
    );
    let err = close_task(&fixture.tasks, &tiered.id, HUMAN, None, false).unwrap_err();
    assert!(matches!(err.code, ErrorCode::Conflict));
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("task_close_review_required".into())),
        "T3 tasks still require a fresh PASS"
    );
}

#[test]
fn dependson_cycle_refused_at_creation() {
    let fixture = fx();
    let first = must_create(&fixture, &req(LEAD));
    let mut second_req = req(LEAD);
    second_req.dependencies = vec![first.id.clone()];
    let second = must_create(&fixture, &second_req);
    raw_set(
        &fixture,
        &first.id,
        "dependencies",
        JsonValue::Array(vec![JsonValue::String(second.id.clone())]),
    );
    let mut third = req(LEAD);
    third.dependencies = vec![first.id.clone()];
    let error = create_task(&fixture.tasks, &third).unwrap_err();
    assert!(matches!(error.code, ErrorCode::CycleDetected), "{error:?}");
}
