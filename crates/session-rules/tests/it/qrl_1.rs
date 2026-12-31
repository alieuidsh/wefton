use wefton_contracts::vendor_fault::{VendorFault, VendorWords};
use wefton_session_rules::runtime_failure::{
    FailureClass, QUOTA_HOLD_END_CAP_MS, classify_fault, turn_failure,
};

fn fault(class: Option<FailureClass>, words: &str) -> VendorFault {
    VendorFault {
        class,
        words: VendorWords::from_vendor_channel(words, &[]),
    }
}

#[test]
fn quota_precedes_rate_and_word_retry_after_sets_nothing() {
    let quota = classify_fault(&fault(None, "usage_limit_reached\nHTTP 429"));
    assert_eq!(quota.class, FailureClass::Unknown);
    assert!(!quota.inferred);
    let rate = turn_failure(
        &fault(None, "HTTP 429 Retry-After: 30"),
        &[],
        None,
        None,
        std::time::UNIX_EPOCH,
    );
    assert_eq!(rate.class, FailureClass::Unknown);
    assert!(!rate.inferred);
    // Words never set a Retry-After: only a typed field or header does.
    assert_eq!(rate.retry_after_ms, None);
    assert_eq!(rate.reset_after_ms, None);
}

#[test]
fn typed_retry_after_rides_through() {
    let rate = turn_failure(
        &fault(Some(FailureClass::RateLimited), "slow down"),
        &[],
        None,
        Some(30_000),
        std::time::UNIX_EPOCH,
    );
    assert_eq!(rate.class, FailureClass::RateLimited);
    assert!(!rate.inferred);
    assert_eq!(rate.retry_after_ms, Some(30_000));
}

#[test]
fn prose_is_unknown_and_large_text_is_bounded() {
    assert_eq!(
        classify_fault(&fault(None, "quota is discussed")).class,
        FailureClass::Unknown
    );
    let input = format!("{}usage limit reached", "x".repeat(10 * 1024 * 1024));
    assert_eq!(
        classify_fault(&fault(None, &input)).class,
        FailureClass::Unknown
    );
    let beyond = format!("{}usage limit reached", "x".repeat(65_536));
    assert_eq!(
        classify_fault(&fault(None, &beyond)).class,
        FailureClass::Unknown
    );
    let within = format!("{}usage limit reached", "x".repeat(65_536 - 19));
    assert_eq!(
        classify_fault(&fault(None, &within)).class,
        FailureClass::Unknown
    );
}

#[test]
fn typed_quota_without_reset_holds_with_the_ordinary_cap() {
    let failure = turn_failure(
        &fault(
            Some(FailureClass::QuotaExhausted),
            "quota reached. Resets in 1h19m",
        ),
        &[],
        None,
        None,
        std::time::UNIX_EPOCH,
    );
    assert_eq!(failure.class, FailureClass::QuotaExhausted);
    assert!(!failure.inferred);
    assert_eq!(failure.reset_after_ms, Some(QUOTA_HOLD_END_CAP_MS));
}

#[test]
fn typed_class_wins_over_vendor_words() {
    // The transport knew: words shouting otherwise change nothing.
    let failure = turn_failure(
        &fault(
            Some(FailureClass::AuthFailed),
            "usage limit reached. Resets in 2h",
        ),
        &[],
        None,
        None,
        std::time::UNIX_EPOCH,
    );
    assert_eq!(failure.class, FailureClass::AuthFailed);
    assert!(!failure.inferred);
    assert_eq!(failure.reset_after_ms, None);
    // Without a transport verdict the cause is unknown.
    let fallback = turn_failure(
        &fault(None, "usage limit reached"),
        &[],
        None,
        None,
        std::time::UNIX_EPOCH,
    );
    assert_eq!(fallback.class, FailureClass::Unknown);
    assert!(!fallback.inferred);
    assert_eq!(fallback.reset_after_ms, None);
}

#[test]
fn stored_unknown_is_no_typed_value() {
    let failure = classify_fault(&fault(Some(FailureClass::Unknown), "usage limit reached"));
    assert_eq!(failure.class, FailureClass::Unknown);
    assert!(!failure.inferred);
    let empty = classify_fault(&fault(Some(FailureClass::Unknown), ""));
    assert_eq!(empty.class, FailureClass::Unknown);
    assert!(!empty.inferred);
}

use wefton_contracts::vendor_fault::QuotaWindowSample;
use wefton_session_rules::runtime_failure::quota_hold_end;

fn sample(
    limit_id: &str,
    window: &str,
    model_scope: Option<&str>,
    used_percent: f64,
    resets_at: Option<std::time::SystemTime>,
    observed_at: std::time::SystemTime,
) -> QuotaWindowSample {
    QuotaWindowSample {
        limit_id: limit_id.into(),
        window: window.into(),
        model_scope: model_scope.map(str::to_owned),
        used_percent: Some(used_percent),
        resets_at,
        observed_at,
    }
}

#[test]
fn quota_hold_end_latest_future_reset_of_binding_windows() {
    use std::time::Duration;
    let now = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000);
    let hour = now + Duration::from_secs(3_600);
    let two_hours = now + Duration::from_secs(7_200);
    // Superseded by the newer update of the same window.
    let stale = sample(
        "codex",
        "primary",
        None,
        100.0,
        Some(two_hours),
        now - Duration::from_secs(9),
    );
    let fresh = sample("codex", "primary", None, 100.0, Some(hour), now);
    // Not used up: never binds the end.
    let idle = sample("codex", "secondary", None, 10.0, Some(two_hours), now);
    // Used up but past: no future reset.
    let past = sample(
        "other",
        "primary",
        Some("gpt-5"),
        100.0,
        Some(now - Duration::from_secs(1)),
        now,
    );
    assert_eq!(
        quota_hold_end(&[stale, fresh, idle, past], Some("gpt-5"), now),
        Some(hour)
    );
}

#[test]
fn quota_hold_end_model_scope_binds_only_its_model() {
    use std::time::Duration;
    let now = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000);
    let reset = now + Duration::from_secs(60);
    let side = sample("m", "primary", Some("gpt-5"), 100.0, Some(reset), now);
    assert_eq!(
        quota_hold_end(std::slice::from_ref(&side), Some("gpt-5"), now),
        Some(reset)
    );
    assert_eq!(
        quota_hold_end(std::slice::from_ref(&side), Some("other"), now),
        None
    );
    assert_eq!(quota_hold_end(std::slice::from_ref(&side), None, now), None);
    // An empty scope is display-only and binds nothing.
    let display = sample("m", "primary", Some(""), 100.0, Some(reset), now);
    assert_eq!(
        quota_hold_end(std::slice::from_ref(&display), Some("gpt-5"), now),
        None
    );
    // The account slot binds every model, including none.
    let account = sample("codex", "primary", None, 100.0, Some(reset), now);
    assert_eq!(
        quota_hold_end(std::slice::from_ref(&account), Some("other"), now),
        Some(reset)
    );
    assert_eq!(
        quota_hold_end(std::slice::from_ref(&account), None, now),
        Some(reset)
    );
}

#[test]
fn quota_hold_end_none_when_no_end_is_known() {
    use std::time::Duration;
    let now = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000);
    assert_eq!(quota_hold_end(&[], Some("gpt-5"), now), None);
    let unparsed = sample("codex", "primary", None, 100.0, None, now);
    assert_eq!(
        quota_hold_end(std::slice::from_ref(&unparsed), Some("gpt-5"), now),
        None
    );
}
