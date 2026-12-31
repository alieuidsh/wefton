//! ACCEPTANCE:
use wefton_contracts::proto_vocab::{DeliveryState, TaskState};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_task_rules::{msg_state, task_authority};

#[test]
fn human_actor() {
    assert!(task_authority::is_human_actor("human:a"));
    assert!(!task_authority::is_human_actor("human:  "));
    assert!(!task_authority::is_human_actor("agent:a"));
}

#[test]
fn create_input_and_assignee() {
    let mut input = task_authority::TaskCreateInput {
        description: "x".into(),
        acceptance_criteria: vec!["x".into()],
        assignee: None,
    };
    assert!(task_authority::validate_task_create_input(&input).is_ok());
    input.description = " ".into();
    assert_eq!(
        task_authority::validate_task_create_input(&input)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    input.description = "x".into();
    input.acceptance_criteria = vec![" ".into()];
    assert_eq!(
        task_authority::validate_task_create_input(&input)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    input.acceptance_criteria.clear();
    assert_eq!(
        task_authority::validate_task_create_input(&input)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        task_authority::validate_task_assignee(Some(" "))
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert!(task_authority::validate_task_assignee(None).is_ok());
}

#[test]
fn action_authority() {
    use task_authority::TaskAction::*;
    for action in [Create, Delegate, Cancel] {
        assert!(
            task_authority::validate_task_action_authority(action.clone(), "human:a", false)
                .is_ok()
        );
        assert!(
            task_authority::validate_task_action_authority(action.clone(), "agent:a", true).is_ok()
        );
        assert_eq!(
            task_authority::validate_task_action_authority(action.clone(), "agent:a", false)
                .unwrap_err()
                .code,
            ErrorCode::Forbidden
        );
        assert_eq!(
            task_authority::validate_task_action_authority(action, " ", true)
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
    }
    for action in [Report, Close, SetBlocked] {
        let e =
            task_authority::validate_task_action_authority(action, "human:a", true).unwrap_err();
        assert_eq!(e.code, ErrorCode::Unsupported);
        assert_eq!(
            e.details.get("reason"),
            Some(&JsonValue::String(
                "task_action_requires_specific_authority".into()
            ))
        );
    }
}

#[test]
fn report_authority() {
    assert_eq!(
        task_authority::validate_report_authority("agent:", Some(""), TaskState::Assigned)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert!(
        task_authority::validate_report_authority("agent:a", Some("a"), TaskState::Assigned)
            .is_ok()
    );
    assert!(
        task_authority::validate_report_authority("agent:a", Some("a"), TaskState::InProgress)
            .is_ok()
    );
    assert_eq!(
        task_authority::validate_report_authority("agent:b", Some("a"), TaskState::Assigned)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        task_authority::validate_report_authority("agent:a", Some("a"), TaskState::Done)
            .unwrap_err()
            .code,
        ErrorCode::InvalidTransition
    );
}

#[test]
fn close_authority() {
    assert!(
        task_authority::validate_close_authority("human:a", TaskState::Reported, false).is_ok()
    );
    assert!(task_authority::validate_close_authority("human:a", TaskState::Assigned, true).is_ok());
    assert_eq!(
        task_authority::validate_close_authority("agent:a", TaskState::Reported, false)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        task_authority::validate_close_authority("human:a", TaskState::Assigned, false)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
}

#[test]
fn deferred_delegate_resets_rework() {
    assert_eq!(task_authority::delegate_resets_rework(None, "a"), Ok(true));
    assert_eq!(
        task_authority::delegate_resets_rework(Some("a"), "a"),
        Ok(false)
    );
}
#[test]
fn deferred_is_withdrawable() {
    assert_eq!(msg_state::is_withdrawable(DeliveryState::Queued), Ok(true));
}
#[test]
fn deferred_withdraw_delivery() {
    assert_eq!(
        msg_state::withdraw_delivery(DeliveryState::Queued, "human:a", "a"),
        Ok(DeliveryState::Withdrawn)
    );
}
#[test]
fn deferred_retry_delivery() {
    assert_eq!(
        msg_state::retry_delivery(DeliveryState::Failed, "human:a", "a"),
        Ok(DeliveryState::Queued)
    );
}
