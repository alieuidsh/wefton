//! ACCEPTANCE:

#![cfg(target_os = "linux")]

use wefton_foundation::core_error::{ErrorCode, JsonValue};

fn assert_refusal(error: &wefton_foundation::core_error::WeftonError, reason: &str, test: &str) {
    assert_eq!(
        error.code,
        ErrorCode::Unsupported,
        "F30 {test}: expected Unsupported"
    );
    assert_eq!(
        error.message, "not supported in this release",
        "F30 {test}: message mismatch"
    );
    let reason_matches =
        matches!(error.details.get("reason"), Some(JsonValue::String(value)) if value == reason);
    assert!(reason_matches, "F30 {test}: reason mismatch");
}

#[test]
fn maintenance_live_exit_refuses() {
    let smoke: Vec<wefton_maintenance::ops_smoke::SmokeResult> = Vec::new();
    let result = wefton_maintenance::ops_doctor::live_exit_code(0, &smoke);
    let error = result.expect_err("F30 maintenance_live_exit_refuses: expected refusal");
    assert_refusal(
        &error,
        "doctor_live_exit_not_in_first_release",
        "maintenance_live_exit_refuses",
    );
}

#[test]
fn maintenance_claim_skew_returns_tolerance() {
    let skew = wefton_maintenance::ops_schedule::claim_clock_skew_ms()
        .expect("F30 maintenance_claim_skew_returns_tolerance: skew returns");
    assert_eq!(
        skew,
        wefton_maintenance::ops_schedule::HOST_RETENTION_CLAIM_SKEW_MS,
        "F30 maintenance_claim_skew_returns_tolerance: documented tolerance"
    );
    for reason in [
        "host_retention_started",
        "host_retention_already_running",
        "host_retention_initialized",
        "host_retention_not_due",
    ] {
        let (en, zh) = wefton_maintenance::ops_schedule::host_retention_reason_text(reason)
            .unwrap_or_else(|| panic!("F30: no text for {reason}"));
        assert!(
            !en.is_empty() && en.chars().all(|c| (c as u32) < 0x80),
            "F30 maintenance_claim_skew_returns_tolerance: en line for {reason}"
        );
        assert!(
            zh.chars().any(|c| (c as u32) > 0x7F),
            "F30 maintenance_claim_skew_returns_tolerance: zh-TW line for {reason}"
        );
    }
}
