use super::turn_input_contains;

// Only the recovery test uses this marker. A new transport is constructed
// for the next attempt, while the scripted vendor recovers between attempts.
pub(super) fn fail_turn(value: &serde_json::Value) -> bool {
    use std::sync::atomic::{AtomicBool, Ordering};
    static REFUSED_ONCE: AtomicBool = AtomicBool::new(false);
    turn_input_contains(value, "harness-fail:rate-limited")
        && (!turn_input_contains(value, "harness-fail:rate-limited:quota-once")
            || !REFUSED_ONCE.swap(true, Ordering::SeqCst))
}

pub(super) fn failure(value: &serde_json::Value) -> serde_json::Value {
    let (message, class) = if turn_input_contains(value, "harness-fail:rate-limited:reset") {
        (
            "rate limit exceeded; resets in 120 seconds",
            "rateLimitExceeded",
        )
    } else if turn_input_contains(value, "harness-fail:rate-limited:quota") {
        (
            "Quota reached for this model. Resets in 1h19m",
            "usageLimitExceeded",
        )
    } else {
        (
            "rate limit exceeded (harness scripted)",
            "rateLimitExceeded",
        )
    };
    serde_json::json!({"message": message, "codexErrorInfo": class})
}

pub(super) fn weekly_event() -> serde_json::Value {
    let reset = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 604_700;
    serde_json::json!({"method":"account/rateLimits/updated","params":{"rateLimits":{"limitId":"codex","primary":{"usedPercent":54,"windowDurationMins":10080,"resetsAt":reset},"secondary":null},"accountId":"unrelated-metadata"}})
}
