//! ACCEPTANCE:
use wefton_contracts::proto_vocab::DeliveryState;
use wefton_task_rules::msg_state::{is_withdrawable, retry_delivery, withdraw_delivery};

#[test]
fn withdrawn_check_is_deferred() {
    assert_eq!(is_withdrawable(DeliveryState::Queued), Ok(true));
    assert_eq!(is_withdrawable(DeliveryState::Injected), Ok(false));
}
#[test]
fn withdraw_is_deferred() {
    assert_eq!(
        withdraw_delivery(DeliveryState::Queued, "human:a", "a"),
        Ok(DeliveryState::Withdrawn)
    );
}
#[test]
fn retry_is_deferred() {
    assert_eq!(
        retry_delivery(DeliveryState::Failed, "human:a", "a"),
        Ok(DeliveryState::Queued)
    );
}
