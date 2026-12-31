use wefton_contracts::proto_vocab::TaskState;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_messages::task_lifecycle::{close_task, report_task};

use crate::task_lifecycle_fakes::*;

fn assert_hint(err: &wefton_foundation::core_error::WeftonError, id: &str, state: &str) {
    assert!(matches!(err.code, ErrorCode::Conflict));
    assert!(
        !err.message.contains("task cancel"),
        "must not name a missing verb: {}",
        err.message
    );
    assert!(
        err.message.contains(id),
        "must name the task id: {}",
        err.message
    );
    assert!(
        err.message.contains(state),
        "must name the state: {}",
        err.message
    );
    assert!(
        err.message.contains("--force"),
        "must name --force: {}",
        err.message
    );
    assert!(
        err.message.contains("task report"),
        "must name the report path: {}",
        err.message
    );
    let (en, zh) = err
        .message
        .split_once(" / ")
        .expect("message carries an EN + zh-TW twin");
    assert!(
        en.contains("close is only for REPORTED tasks"),
        "EN half keeps the gate: {en}"
    );
    assert!(
        zh.contains(id) && zh.contains(state),
        "zh-TW half repeats id and state: {zh}"
    );
    assert!(
        zh.contains("僅適用於 REPORTED"),
        "zh-TW half keeps the gate: {zh}"
    );
    assert!(
        zh.contains("--force") && zh.contains("task report"),
        "zh-TW half names the same real verbs: {zh}"
    );
    assert!(
        !zh.contains("task cancel"),
        "zh-TW half must not name a missing verb: {zh}"
    );
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("task_close_not_reported".to_string())),
        "stable reason code"
    );
    assert_eq!(
        err.details.get("taskId"),
        Some(&JsonValue::String(id.to_string())),
        "task id detail"
    );
    assert_eq!(
        err.details.get("state"),
        Some(&JsonValue::String(state.to_string())),
        "state detail"
    );
}

#[test]
fn p02_close_assigned_without_force_names_real_verbs_only() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    assert!(matches!(
        wefton_messages::task_lifecycle::get_task(&fixture.tasks, &task.id)
            .unwrap()
            .state,
        TaskState::Assigned
    ));
    let err = close_task(&fixture.tasks, &task.id, HUMAN, None, false).unwrap_err();
    assert_hint(&err, &task.id, "ASSIGNED");
}

#[test]
fn p02_close_in_progress_without_force_names_real_verbs_only() {
    let fixture = fx();
    raw_task(
        &fixture,
        "in-progress-p02",
        "IN_PROGRESS",
        Some(WORKER_ID),
        &[],
    );
    let err = close_task(&fixture.tasks, "in-progress-p02", HUMAN, None, false).unwrap_err();
    assert_hint(&err, "in-progress-p02", "IN_PROGRESS");
}

#[test]
fn p02_force_close_assigned_still_cancels() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    let closed = close_task(&fixture.tasks, &task.id, HUMAN, Some("stale"), true).unwrap();
    assert!(matches!(closed.state, TaskState::Cancelled));
}

#[test]
fn p02_close_reported_without_pass_is_refused() {
    let fixture = fx();
    let mut request = req(LEAD);
    request.assignee_agent_id = Some(WORKER_ID.to_string());
    let task = must_create(&fixture, &request);
    report_task(&fixture.tasks, &task.id, &report_req(WORKER, "done")).unwrap();
    // RU3-TASK-CLOSE-GUARD owns the close gate: a REPORTED task with no
    // fresh PASS review is refused even on the plain close path. Promotion
    // to DONE needs a fresh PASS, a suppressed review mode, or an explicit
    // leader waiver; the old unconditional promote is gone.
    let err = close_task(&fixture.tasks, &task.id, HUMAN, None, false).unwrap_err();
    assert!(matches!(err.code, ErrorCode::Conflict));
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("task_close_review_required".to_string())),
        "stable reason code"
    );
    assert_eq!(
        err.details.get("taskId"),
        Some(&JsonValue::String(task.id.clone())),
        "task id detail"
    );
    assert_eq!(
        err.details.get("state"),
        Some(&JsonValue::String("REPORTED".to_string())),
        "state detail"
    );
    let (en, zh) = err
        .message
        .split_once(" / ")
        .expect("message carries an EN + zh-TW twin");
    assert!(
        en.contains(&task.id) && en.contains("review assign") && en.contains("review verify"),
        "EN half names the task and the next commands: {en}"
    );
    assert!(
        zh.contains(&task.id) && zh.contains("review assign") && zh.contains("review verify"),
        "zh-TW half names the task and the next commands: {zh}"
    );
    assert!(
        matches!(
            wefton_messages::task_lifecycle::get_task(&fixture.tasks, &task.id)
                .unwrap()
                .state,
            TaskState::Reported
        ),
        "refused close leaves state REPORTED"
    );
}
