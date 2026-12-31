#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RetryDecision {
    Retry,
    DoNotRetry,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryInput {
    pub classification: Option<crate::runtime_failure::FailureClassification>,
    pub attempt: u64,
    pub max_attempts: u64,
    pub backoff: crate::runtime_failure::BackoffSettings,
    pub retry_after_ms: Option<u64>,
    pub os_error_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetrySchedule {
    pub decision: RetryDecision,
    pub delay_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateRetry {
    pub retry: bool,
    pub delay_ms: u64,
}

pub fn schedule_rate_retry(
    attempt: u64,
    max_attempts: u64,
    base_ms: u64,
    cap_ms: u64,
    retry_after_ms: Option<u64>,
    random: f64,
) -> RateRetry {
    let after = retry_after_ms.unwrap_or(0);
    if after > cap_ms {
        return RateRetry {
            retry: false,
            delay_ms: after,
        };
    }
    if attempt >= max_attempts {
        return RateRetry {
            retry: false,
            delay_ms: after,
        };
    }
    let shift = u32::try_from(attempt.saturating_sub(1)).unwrap_or(u32::MAX);
    let factor = 1_u64.checked_shl(shift).unwrap_or(u64::MAX);
    let ceiling = base_ms.saturating_mul(factor).min(cap_ms);
    let sample = if random.is_finite() {
        random.clamp(0.0, 1.0)
    } else {
        0.0
    };
    RateRetry {
        retry: true,
        delay_ms: ((ceiling as f64 * sample) as u64).max(after),
    }
}

pub fn is_deterministic_launch_error(os_error_code: &str) -> bool {
    matches!(os_error_code, "ENOENT" | "ENAMETOOLONG")
}

pub fn schedule_retry(
    input: &crate::turn_retry::RetryInput,
    random: f64,
) -> crate::turn_retry::RetrySchedule {
    let deterministic = input
        .os_error_code
        .as_deref()
        .is_some_and(is_deterministic_launch_error);
    if !deterministic
        && input.classification.as_ref().is_some_and(|classified| {
            classified.retryable
                && classified.category == crate::runtime_failure::FailureClass::RateLimited
        })
    {
        let rate = schedule_rate_retry(
            input.attempt,
            input.max_attempts,
            input.backoff.base_ms,
            input.backoff.max_ms,
            input.retry_after_ms,
            random,
        );
        return RetrySchedule {
            decision: if rate.retry {
                RetryDecision::Retry
            } else {
                RetryDecision::DoNotRetry
            },
            delay_ms: rate.delay_ms,
        };
    }
    let (decision, delay_ms) = decide_retry(input, random);
    RetrySchedule { decision, delay_ms }
}

fn decide_retry(input: &RetryInput, random: f64) -> (RetryDecision, u64) {
    if input
        .os_error_code
        .as_deref()
        .is_some_and(is_deterministic_launch_error)
        || input.attempt >= input.max_attempts
    {
        return (RetryDecision::DoNotRetry, 0);
    }
    match &input.classification {
        None => (RetryDecision::Retry, 0),
        Some(classified) if !classified.retryable => (RetryDecision::DoNotRetry, 0),
        Some(_) => (
            RetryDecision::Retry,
            crate::runtime_failure::backoff_delay_ms(
                input.attempt,
                &input.backoff,
                input.retry_after_ms,
                random,
            ),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{RetryDecision, RetryInput, decide_retry};
    use crate::runtime_failure::{BackoffSettings, FailureClass, FailureClassification};

    fn input(category: Option<FailureClass>, retryable: bool, attempt: u64) -> RetryInput {
        RetryInput {
            classification: category.map(|c| FailureClassification {
                category: c,
                retryable,
            }),
            attempt,
            max_attempts: 3,
            backoff: BackoffSettings {
                base_ms: 1000,
                max_ms: 60000,
                max_attempts: 3,
            },
            retry_after_ms: None,
            os_error_code: None,
        }
    }

    #[test]
    fn unit_deterministic_launch_error_is_not_retried() {
        let mut i = input(Some(FailureClass::RateLimited), true, 1);
        i.os_error_code = Some("ENOENT".to_string());
        assert!(matches!(
            decide_retry(&i, 0.0),
            (RetryDecision::DoNotRetry, 0)
        ));
    }

    #[test]
    fn unit_attempt_at_limit_is_not_retried() {
        let i = input(Some(FailureClass::RateLimited), true, 3);
        assert!(matches!(
            decide_retry(&i, 0.0),
            (RetryDecision::DoNotRetry, 0)
        ));
    }

    #[test]
    fn unit_unclassified_failure_retries_without_wait() {
        let i = input(None, false, 2);
        assert!(matches!(decide_retry(&i, 0.0), (RetryDecision::Retry, 0)));
    }

    #[test]
    fn unit_non_retryable_class_is_not_retried() {
        let i = input(Some(FailureClass::AuthFailed), false, 1);
        assert!(matches!(
            decide_retry(&i, 0.0),
            (RetryDecision::DoNotRetry, 0)
        ));
    }

    #[test]
    fn unit_retryable_class_waits_by_backoff() {
        let i = input(Some(FailureClass::Overloaded), true, 2);
        assert!(matches!(
            decide_retry(&i, 1.0),
            (RetryDecision::Retry, 2000)
        ));
    }

    #[test]
    fn unit_attempt_above_limit_is_not_retried() {
        let i = input(Some(FailureClass::RateLimited), true, 4);
        assert!(matches!(
            decide_retry(&i, 0.0),
            (RetryDecision::DoNotRetry, 0)
        ));
    }

    #[test]
    fn unit_zero_attempt_retries_with_half_step() {
        let i = input(Some(FailureClass::RateLimited), true, 0);
        assert!(matches!(decide_retry(&i, 0.0), (RetryDecision::Retry, 250)));
    }

    #[test]
    fn unit_empty_error_code_is_not_deterministic() {
        let mut empty = input(None, false, 1);
        empty.os_error_code = Some(String::new());
        let mut blank = input(None, false, 1);
        blank.os_error_code = Some(" ".to_string());
        assert!(matches!(
            decide_retry(&empty, 0.0),
            (RetryDecision::Retry, 0)
        ));
        assert!(matches!(
            decide_retry(&blank, 0.0),
            (RetryDecision::Retry, 0)
        ));
    }

    #[test]
    fn unit_transient_code_is_retried() {
        let mut i = input(None, false, 1);
        i.os_error_code = Some("ETIMEDOUT".to_string());
        assert!(matches!(decide_retry(&i, 0.0), (RetryDecision::Retry, 0)));
    }

    #[test]
    fn unit_non_ascii_code_is_not_deterministic() {
        let mut i = input(None, false, 1);
        i.os_error_code = Some("\u{ff25}\u{ff2e}\u{ff2f}\u{ff25}\u{ff2e}\u{ff34}".to_string());
        assert!(matches!(decide_retry(&i, 0.0), (RetryDecision::Retry, 0)));
    }

    #[test]
    fn unit_repeated_code_is_not_deterministic() {
        let mut i = input(None, false, 1);
        i.os_error_code = Some("ENOENTENOENT".to_string());
        assert!(matches!(decide_retry(&i, 0.0), (RetryDecision::Retry, 0)));
    }

    #[test]
    fn unit_random_zero_is_half_step() {
        let i = input(Some(FailureClass::RateLimited), true, 1);
        assert!(matches!(decide_retry(&i, 0.0), (RetryDecision::Retry, 500)));
    }

    #[test]
    fn unit_random_one_is_full_step() {
        let i = input(Some(FailureClass::RateLimited), true, 1);
        assert!(matches!(
            decide_retry(&i, 1.0),
            (RetryDecision::Retry, 1000)
        ));
    }

    #[test]
    fn unit_random_negative_gives_zero() {
        let i = input(Some(FailureClass::RateLimited), true, 1);
        assert!(matches!(decide_retry(&i, -1.0), (RetryDecision::Retry, 0)));
    }
}
