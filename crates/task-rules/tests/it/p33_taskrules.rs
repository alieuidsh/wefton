#![allow(missing_docs)]
use wefton_contracts::proto_vocab::DeliveryState as S;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_task_rules::{msg_state, task_authority};

#[test]
fn delivery_authority_and_states() {
    for state in [S::Queued, S::Routed] {
        assert_eq!(
            msg_state::withdraw_delivery(state, "agent:a", "a"),
            Ok(S::Withdrawn)
        );
    }
    for state in [
        S::Injected,
        S::Acknowledged,
        S::Failed,
        S::Expired,
        S::Withdrawn,
    ] {
        let e = msg_state::withdraw_delivery(state, "human:a", "a").unwrap_err();
        assert_eq!(
            e.details.get("reason"),
            Some(&JsonValue::String("not_withdrawable".into()))
        );
    }
    assert_eq!(
        msg_state::retry_delivery(S::Failed, "agent:a", "a"),
        Ok(S::Queued)
    );
    let e = msg_state::retry_delivery(S::Queued, "human:a", "a").unwrap_err();
    assert_eq!(
        e.details.get("reason"),
        Some(&JsonValue::String("not_retryable".into()))
    );
    assert_eq!(
        msg_state::retry_delivery(S::Failed, "agent:b", "a")
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        msg_state::withdraw_delivery(S::Queued, " ", "a")
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn task_authority_and_reassignment() {
    assert!(
        task_authority::validate_blocked_authority("agent:creator", None, Some("agent:creator"))
            .is_ok()
    );
    assert_eq!(
        task_authority::validate_blocked_authority("agent:other", Some("worker"), None)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    assert_eq!(
        task_authority::delegate_resets_rework(Some("a"), "a"),
        Ok(false)
    );
    assert_eq!(
        task_authority::delegate_resets_rework(Some("a"), "b"),
        Ok(true)
    );
    assert_eq!(
        task_authority::delegate_resets_rework(None, " ")
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
}
