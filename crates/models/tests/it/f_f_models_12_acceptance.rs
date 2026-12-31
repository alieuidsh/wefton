//! ACCEPTANCE:

use wefton_foundation::core_error::{ErrorCode, JsonValue};

fn assert_gateway_refusal(err: &wefton_foundation::core_error::WeftonError) {
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(err.message, "not supported in this release");
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String(
            "gateway_not_in_first_release".to_string()
        ))
    );
}

#[test]
fn gateway_attempt_deadline_not_in_first_release() {
    let err = wefton_models::gateway::gateway_attempt_deadline()
        .expect_err("gateway_attempt_deadline refuses");
    assert_gateway_refusal(&err);
}

#[test]
fn gateway_request_deadline_not_in_first_release() {
    let err = wefton_models::gateway::gateway_request_deadline()
        .expect_err("gateway_request_deadline refuses");
    assert_gateway_refusal(&err);
}
