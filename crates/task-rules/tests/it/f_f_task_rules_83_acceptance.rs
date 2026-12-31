//! ACCEPTANCE:
use wefton_contracts::proto_vocab::{DeliveryState, TaskState};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_task_rules::msg_state::{is_withdrawable, retry_delivery, withdraw_delivery};
use wefton_task_rules::task_authority::{
    TaskAction, TaskCreateInput, delegate_resets_rework, is_human_actor, validate_close_authority,
    validate_report_authority, validate_task_action_authority, validate_task_assignee,
    validate_task_create_input,
};

fn input(description: &str, criteria: &[&str], assignee: Option<&str>) -> TaskCreateInput {
    TaskCreateInput {
        description: description.into(),
        acceptance_criteria: criteria.iter().map(|c| (*c).into()).collect(),
        assignee: assignee.map(str::to_string),
    }
}

fn reason(error: &wefton_foundation::core_error::WeftonError) -> Option<&str> {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => Some(reason.as_str()),
        _ => None,
    }
}

#[test]
fn f83_is_human_actor() {
    assert!(is_human_actor("human:alice"));
    assert!(!is_human_actor("agent:alice"));
    assert!(!is_human_actor(""));
    assert!(!is_human_actor("human:   "));
    assert!(!is_human_actor("human:"));
}

#[test]
fn f83_validate_task_create_input() {
    assert!(validate_task_create_input(&input("do it", &["done"], Some("worker"))).is_ok());
    assert!(validate_task_create_input(&input("do it", &["done"], None)).is_ok());
    let blank_description = validate_task_create_input(&input("   ", &["done"], None));
    assert!(matches!(
        blank_description,
        Err(ref error) if error.code == ErrorCode::InvalidInput
    ));
    let empty_criteria = validate_task_create_input(&input("do it", &[], None));
    assert!(matches!(
        empty_criteria,
        Err(ref error) if error.code == ErrorCode::InvalidInput
    ));
    let blank_assignee = validate_task_create_input(&input("do it", &["done"], Some("  ")));
    assert!(matches!(
        blank_assignee,
        Err(ref error) if error.code == ErrorCode::InvalidInput
    ));
}

#[test]
fn f83_validate_task_assignee() {
    assert!(validate_task_assignee(None).is_ok());
    assert!(validate_task_assignee(Some("worker")).is_ok());
    assert!(matches!(
        validate_task_assignee(Some("")),
        Err(ref error) if error.code == ErrorCode::InvalidInput
    ));
    assert!(matches!(
        validate_task_assignee(Some("   ")),
        Err(ref error) if error.code == ErrorCode::InvalidInput
    ));
}

#[test]
fn f83_validate_task_action_authority() {
    assert!(matches!(
        validate_task_action_authority(TaskAction::Create, "", false),
        Err(ref error) if error.code == ErrorCode::InvalidInput
    ));
    assert!(validate_task_action_authority(TaskAction::Create, "human:boss", false).is_ok());
    assert!(validate_task_action_authority(TaskAction::Create, "model:atlas", false).is_err());
    assert!(validate_task_action_authority(TaskAction::Delegate, "agent:leader", true).is_ok());
    assert!(validate_task_action_authority(TaskAction::Cancel, "human:boss", false).is_ok());
    let forbidden = validate_task_action_authority(TaskAction::Create, "agent:worker", false)
        .expect_err("agent without leadership is forbidden");
    assert!(forbidden.code == ErrorCode::Forbidden);
    assert_eq!(
        forbidden.details.get("action"),
        Some(&JsonValue::String("task.create".into()))
    );
    let forbidden_delegate =
        validate_task_action_authority(TaskAction::Delegate, "agent:worker", false)
            .expect_err("agent without leadership is forbidden");
    assert!(forbidden_delegate.code == ErrorCode::Forbidden);
    assert_eq!(
        forbidden_delegate.details.get("action"),
        Some(&JsonValue::String("task.delegate".into()))
    );
    let forbidden_cancel =
        validate_task_action_authority(TaskAction::Cancel, "agent:worker", false)
            .expect_err("agent without leadership is forbidden");
    assert!(forbidden_cancel.code == ErrorCode::Forbidden);
    assert_eq!(
        forbidden_cancel.details.get("action"),
        Some(&JsonValue::String("task.cancel".into()))
    );
    for action in [
        TaskAction::Report,
        TaskAction::Close,
        TaskAction::SetBlocked,
    ] {
        let refused = validate_task_action_authority(action, "human:boss", true)
            .expect_err("Report/Close/SetBlocked need their specialized validators");
        assert!(refused.code == ErrorCode::Unsupported);
        assert_eq!(
            reason(&refused),
            Some("task_action_requires_specific_authority")
        );
    }
}

#[test]
fn f83_validate_report_authority() {
    assert!(validate_report_authority("agent:worker", Some("worker"), TaskState::Assigned).is_ok());
    assert!(
        validate_report_authority("agent:worker", Some("worker"), TaskState::InProgress).is_ok()
    );
    let stranger = validate_report_authority("agent:other", Some("worker"), TaskState::Assigned);
    assert!(matches!(
        stranger,
        Err(ref error) if error.code == ErrorCode::Forbidden
    ));
    let no_assignee = validate_report_authority("agent:worker", None, TaskState::Assigned);
    assert!(matches!(
        no_assignee,
        Err(ref error) if error.code == ErrorCode::Forbidden
    ));
    let closed = validate_report_authority("agent:worker", Some("worker"), TaskState::Reported);
    match closed {
        Err(error) => {
            assert!(error.code == ErrorCode::InvalidTransition);
            assert_eq!(reason(&error), Some("task_report_task_closed"));
        }
        Ok(()) => panic!("reported task must refuse a report"),
    }
    assert!(matches!(
        validate_report_authority("", Some("worker"), TaskState::Assigned),
        Err(ref error) if error.code == ErrorCode::InvalidInput
    ));
}

#[test]
fn f83_validate_close_authority() {
    assert!(validate_close_authority("human:boss", TaskState::Reported, false).is_ok());
    assert!(validate_close_authority("model:atlas", TaskState::Reported, false).is_err());
    assert!(validate_close_authority("human:boss", TaskState::Assigned, true).is_ok());
    assert!(validate_close_authority("human:boss", TaskState::InProgress, true).is_ok());
    let agent = validate_close_authority("agent:worker", TaskState::Reported, false);
    assert!(matches!(
        agent,
        Err(ref error) if error.code == ErrorCode::Forbidden
    ));
    let unforced = validate_close_authority("human:boss", TaskState::Assigned, false);
    assert!(matches!(
        unforced,
        Err(ref error) if error.code == ErrorCode::Conflict
    ));
    let done = validate_close_authority("human:boss", TaskState::Done, true);
    assert!(matches!(
        done,
        Err(ref error) if error.code == ErrorCode::Conflict
    ));
    assert!(matches!(
        validate_close_authority("", TaskState::Reported, false),
        Err(ref error) if error.code == ErrorCode::InvalidInput
    ));
}

#[test]
fn f83_delegate_resets_rework_deferred() {
    for (previous, new, expected) in [
        (None, "worker", true),
        (Some("worker"), "worker", false),
        (Some("old"), "new", true),
    ] {
        assert_eq!(delegate_resets_rework(previous, new), Ok(expected));
    }
}
#[test]
fn f83_is_withdrawable_deferred() {
    for (state, expected) in [
        (DeliveryState::Queued, true),
        (DeliveryState::Injected, false),
    ] {
        assert_eq!(is_withdrawable(state), Ok(expected));
    }
}
#[test]
fn f83_withdraw_delivery_deferred() {
    for state in [DeliveryState::Queued, DeliveryState::Routed] {
        assert_eq!(
            withdraw_delivery(state, "agent:sender", "sender"),
            Ok(DeliveryState::Withdrawn)
        );
    }
}
#[test]
fn f83_retry_delivery_deferred() {
    assert_eq!(
        retry_delivery(DeliveryState::Failed, "agent:sender", "sender"),
        Ok(DeliveryState::Queued)
    );
}

#[test]
fn f83_report_rejects_empty_assignee() {
    for (actor, assignee) in [
        ("agent:", Some("")),
        ("agent:x", Some("")),
        ("agent: ", Some(" ")),
        ("agent:", None),
    ] {
        let refused = validate_report_authority(actor, assignee, TaskState::Assigned);
        assert!(
            matches!(
                refused,
                Err(ref error) if error.code == ErrorCode::Forbidden
            ),
            "empty assignee must not satisfy the gate"
        );
    }
}

#[test]
fn f83_advance_rejects_blank_recipient() {
    for (actor, recipient) in [("agent:", ""), ("agent:x", ""), ("human:boss", "   ")] {
        let refused = wefton_task_rules::msg_state::advance_delivery(
            DeliveryState::Routed,
            DeliveryState::Injected,
            actor,
            recipient,
            None,
        );
        assert!(
            matches!(
                refused,
                Err(ref error) if error.code == ErrorCode::InvalidInput
            ),
            "blank recipient must not satisfy the gate"
        );
    }
}
