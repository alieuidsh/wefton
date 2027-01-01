use super::*;

#[test]
fn test_decision_table_status_and_text() {
    use crate::provider_error::{ErrorEnd, ProviderFault};
    use crate::router::Outcome;
    use crate::routes::{decide, Decision};
    let decide_of = |status: u16, body: &str| {
        let fault = ProviderFault::of(status, body, "m", ErrorEnd::Whole, None);
        decide(status, &fault)
    };
    // Rate limits wait and go on, never a fault.
    assert_eq!(decide_of(429, ""), Decision::Failover(Outcome::RateLimited));
    assert_eq!(
        decide_of(429, r#"{"error":{"message":"slow down"}}"#),
        Decision::Failover(Outcome::RateLimited)
    );
    // A spent account ends the entry: 402 always, 429 that says so.
    assert_eq!(decide_of(402, ""), Decision::Failover(Outcome::Spent));
    assert_eq!(
        decide_of(402, r#"{"error":{"message":"slow down"}}"#),
        Decision::Failover(Outcome::Spent)
    );
    assert_eq!(
        decide_of(
            429,
            r#"{"error":{"message":"slow","code":"insufficient_quota"}}"#
        ),
        Decision::Failover(Outcome::Spent)
    );
    assert_eq!(
        decide_of(
            429,
            r#"{"error":{"message":"You exceeded your current quota, check billing"}}"#
        ),
        Decision::Failover(Outcome::RateLimited)
    );
    for status in [408, 500, 502, 529] {
        assert!(
            matches!(decide_of(status, ""), Decision::Failover(_)),
            "{status}"
        );
    }
    // A form error every provider would give passes back as-is.
    assert_eq!(
        decide_of(400, "Unknown name \"store\": cannot bind"),
        Decision::Passthrough
    );
    assert_eq!(
        decide_of(400, "something else entirely"),
        Decision::Passthrough
    );
    assert_eq!(decide_of(413, ""), Decision::Passthrough);
    assert_eq!(decide_of(422, ""), Decision::Passthrough);
    // An unknown model fails over, entry-scoped.
    assert_eq!(
        decide_of(404, "model not found"),
        Decision::Failover(Outcome::ModelError)
    );
    assert_eq!(
        decide_of(400, "model_not_found"),
        Decision::Failover(Outcome::ModelError)
    );
    assert_eq!(
        decide_of(
            400,
            r#"{"error":{"message":"no","code":"model_not_found"}}"#
        ),
        Decision::Failover(Outcome::ModelError)
    );
    // Words like "not allowed" alone are not a form error.
    assert_eq!(
        decide_of(400, "this model is not allowed on your plan"),
        Decision::Passthrough
    );
    // Every class of status is named, with no wildcard arm: 3xx is
    // never followed and never passed on, and neither is anything
    // outside 2xx/4xx-passthrough.
    for status in [300, 301, 302, 303, 307, 308, 399] {
        assert_eq!(
            decide_of(status, ""),
            Decision::Failover(Outcome::ModelError),
            "{status}"
        );
    }
    for status in [100, 101, 199] {
        assert!(
            matches!(decide_of(status, ""), Decision::Failover(_)),
            "{status}"
        );
    }
    for status in [200, 201, 299] {
        assert_eq!(decide_of(status, ""), Decision::Passthrough, "{status}");
    }
    for status in [0, 99, 600, 999] {
        assert!(
            matches!(decide_of(status, ""), Decision::Failover(_)),
            "{status}"
        );
    }
    for status in [400, 405, 406, 407, 409, 413, 422, 499] {
        assert_eq!(decide_of(status, ""), Decision::Passthrough, "{status}");
    }
    for status in [401, 403, 404] {
        assert_eq!(
            decide_of(status, ""),
            Decision::Failover(Outcome::ModelError),
            "{status}"
        );
    }
}

/// With several busy entries the shortest wait counts, and the unnamed
/// pause doubles only when it was used: saturating, capped at the whole
/// in-turn budget, so no wait arithmetic can panic.
#[test]
fn test_busy_wait_takes_the_shortest_and_doubles_only_what_was_used() {
    use crate::budget::RouteBusy;
    use crate::routes::{busy_wait, next_unnamed};
    use std::time::Duration;
    let busy = |named: Option<u64>, unnamed: bool| RouteBusy {
        named,
        unnamed,
        others: String::new(),
        others_zh: String::new(),
    };
    let secs = |wait: Duration| wait.as_secs();
    // Named alone: the provider's time, at least a second.
    assert_eq!(
        busy_wait(&busy(Some(1), false), Duration::from_secs(10)),
        Some((Duration::from_secs(1), false))
    );
    assert_eq!(
        busy_wait(&busy(Some(0), false), Duration::from_secs(10)),
        Some((Duration::from_secs(1), false))
    );
    // Unnamed alone: the doubling pause, used.
    assert_eq!(
        busy_wait(&busy(None, true), Duration::from_secs(40)),
        Some((Duration::from_secs(40), true))
    );
    // Both: the shortest counts, and only the used one doubles next.
    assert_eq!(
        busy_wait(&busy(Some(300), true), Duration::from_secs(10)),
        Some((Duration::from_secs(10), true))
    );
    assert_eq!(
        busy_wait(&busy(Some(1), true), Duration::from_secs(10)),
        Some((Duration::from_secs(1), false))
    );
    assert_eq!(
        busy_wait(&busy(Some(30), true), Duration::from_secs(30)),
        Some((Duration::from_secs(30), true))
    );
    // Nothing waits at all: no wait.
    assert_eq!(busy_wait(&busy(None, false), Duration::from_secs(10)), None);
    // The doubling saturates at the whole budget, however long it runs.
    assert_eq!(secs(next_unnamed(Duration::from_secs(10))), 20);
    assert_eq!(secs(next_unnamed(Duration::from_secs(200))), 300);
    assert_eq!(secs(next_unnamed(Duration::from_secs(300))), 300);
    let mut unnamed = Duration::from_secs(10);
    for _ in 0..1_000 {
        unnamed = next_unnamed(unnamed);
    }
    assert_eq!(unnamed, Duration::from_secs(300), "capped, never panics");
}

#[test]
fn test_served_summary_names_upstream_without_key_material() {
    let direct = served_summary("groq", "openai/gpt-oss-20b", None, 0);
    assert_eq!(direct, "provider 'groq' model 'openai/gpt-oss-20b' direct");
    let translated = served_summary(
        "claude-stub",
        "claude-haiku-5-5",
        Some((ApiFormat::Anthropic, ApiFormat::Openai)),
        3,
    );
    assert_eq!(
        translated,
        "provider 'claude-stub' model 'claude-haiku-5-5' translated anthropic->openai dropped_fields 3"
    );
    // The summary takes no key input, so none of these shapes can leak
    // one; the assertion pins the exact vocabulary instead.
    for summary in [&direct, &translated] {
        assert!(!summary.contains("Bearer"));
        assert!(!summary.contains("api_key"));
        assert!(!summary.contains("sk-"));
    }
}

#[test]
fn test_remaining_timeout_shares_one_deadline() {
    let future = Instant::now() + Duration::from_secs(60);
    let capped = remaining_timeout(future, Some(5), 60).unwrap();
    assert_eq!(capped, Duration::from_secs(5));
    let uncapped = remaining_timeout(future, None, 60).unwrap();
    assert!(uncapped <= Duration::from_secs(60));
    assert!(uncapped > Duration::from_secs(59));

    let past = Instant::now() - Duration::from_secs(1);
    assert_eq!(remaining_timeout(past, None, 60), None);
    assert_eq!(remaining_timeout(past, Some(5), 60), None);

    let provider = order_test_provider("a");
    let candidate = RouteCandidate {
        provider: &provider,
        model: "m".to_string(),
        priority: None,
        weight: None,
    };
    assert_eq!(attempt_budget_secs(&[candidate], 7), 7);
    assert_eq!(attempt_budget_secs(&[], 7), 7);
}
