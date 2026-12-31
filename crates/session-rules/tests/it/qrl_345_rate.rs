use wefton_session_rules::turn_retry::schedule_rate_retry;

#[test]
fn rate_retry_obeys_jitter_cap_guidance_and_attempt_limit() {
    let schedule =
        |attempt, after, random| schedule_rate_retry(attempt, 3, 2_000, 5_000, after, random);
    assert_eq!(schedule(1, None, 0.0).delay_ms, 0);
    assert_eq!(schedule(2, None, 1.0).delay_ms, 4_000);
    assert_eq!(schedule(2, Some(4_500), 0.5).delay_ms, 4_500);
    assert_eq!(schedule(2, Some(6_000), 0.0).delay_ms, 6_000);
    assert!(!schedule(2, Some(6_000), 0.0).retry);
    assert!(!schedule(3, None, 1.0).retry);
    assert_eq!(
        schedule_rate_retry(65, 66, 1, u64::MAX, None, 1.0).delay_ms,
        u64::MAX
    );
    assert_eq!(
        schedule_rate_retry(20, 21, 2_000, 5_000, None, 1.0).delay_ms,
        5_000
    );
}

#[test]
fn public_schedule_preserves_rate_hold_when_retry_after_exceeds_cap() {
    use wefton_session_rules::runtime_failure::{
        BackoffSettings, FailureClass, FailureClassification,
    };
    use wefton_session_rules::turn_retry::{RetryDecision, RetryInput, schedule_retry};
    let input = RetryInput {
        classification: Some(FailureClassification {
            category: FailureClass::RateLimited,
            retryable: true,
        }),
        attempt: 1,
        max_attempts: 3,
        backoff: BackoffSettings {
            base_ms: 2_000,
            max_ms: 5_000,
            max_attempts: 3,
        },
        retry_after_ms: Some(6_000),
        os_error_code: None,
    };
    let schedule = schedule_retry(&input, 0.0);
    assert_eq!(schedule.decision, RetryDecision::DoNotRetry);
    assert_eq!(schedule.delay_ms, 6_000);
}
