use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_isolation_backends::win_measure;

fn assert_deferred(error: WeftonError) {
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "windows_resource_observation_not_in_first_release".into()
        ))
    );
}

#[test]
fn budget_proposals_refuses() {
    assert_deferred(win_measure::budget_proposals().unwrap_err());
}
#[test]
fn sample_period_refuses() {
    assert_deferred(win_measure::sample_period_ms().unwrap_err());
}
#[test]
fn steady_state_window_refuses() {
    assert_deferred(win_measure::steady_state_window_ms().unwrap_err());
}
#[test]
fn control_response_refuses() {
    assert_deferred(win_measure::control_response_ms().unwrap_err());
}
