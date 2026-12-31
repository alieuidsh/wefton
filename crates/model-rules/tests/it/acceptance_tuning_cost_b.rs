use std::time::SystemTime;
use wefton_feature_ports::model_choice::{BillingChannel, TaskType, Tier, decimal};
use wefton_feature_ports::model_tuning::{
    AttemptCost, CostBasis, DispatchMeasurement, FindingSeverity, PlanPrice, SeverityCounts,
    TuningCell, TuningRole,
};
use wefton_foundation::core_error::WeftonError;
use wefton_model_rules::prices::{ModelPrice, PriceVerified};
use wefton_model_rules::tuning::{
    PoolUse, TokenUse, attempt_cost, decay_weight, expected_cost, expected_minutes, load_per_round,
    objective, severity_of, tuning_defaults,
};

type TestResult = Result<(), WeftonError>;

fn close(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() < 1e-4
}

fn counts(blocker: u32, major: u32, low: u32, unknown: u32) -> SeverityCounts {
    SeverityCounts {
        blocker,
        major,
        low,
        unknown,
    }
}

fn failure(findings: SeverityCounts, fix_rounds: Option<u32>) -> DispatchMeasurement {
    DispatchMeasurement {
        project_id: "p1".to_string(),
        cell: TuningCell {
            role: TuningRole::Worker,
            runtime_key: "rt-a".to_string(),
            model: "model-a".to_string(),
            effort: Some("high".to_string()),
        },
        tier: Tier::Working,
        task_type: TaskType::Implementation,
        task_id: "t1".to_string(),
        ledger_event_id: "e1".to_string(),
        admitted_choice_id: "ac1".to_string(),
        run_id: None,
        batch: None,
        first_round_pass: false,
        fix_rounds,
        escalated: false,
        findings,
        turn_minutes: Some(10.0),
        cost: AttemptCost {
            basis: CostBasis::Unknown,
            channel: None,
            amount: None,
            currency: None,
            percent_used: None,
            price_revision: None,
            price_verified: None,
            reasons: Vec::new(),
        },
        observed_at: SystemTime::UNIX_EPOCH,
    }
}

fn price(
    input: f64,
    cached: Option<f64>,
    output: f64,
    currency: &str,
    verified: PriceVerified,
) -> ModelPrice {
    let source = match verified {
        PriceVerified::FreeRoute => "free-route",
        _ => "https://prices.example/models",
    };
    ModelPrice {
        input_per_mtok: input,
        cached_input_per_mtok: cached,
        output_per_mtok: output,
        currency: currency.to_string(),
        source: source.to_string(),
        fetched_at: "2026-11-01".to_string(),
        verified,
    }
}

fn model_a_price() -> ModelPrice {
    price(2.0, None, 4.0, "USD", PriceVerified::Yes)
}

fn tokens(uncached: u64, cached: u64, output: Option<u64>, complete: bool) -> TokenUse {
    TokenUse {
        uncached_input: Some(uncached),
        cached_input: Some(cached),
        output,
        disjoint_cache: true,
        complete,
    }
}

fn api_tokens() -> TokenUse {
    tokens(1_000_000, 0, Some(250_000), true)
}

fn no_plan() -> PoolUse {
    PoolUse {
        percent_used: None,
        episode_changed: false,
        plan_price: None,
    }
}

fn pool_with_plan(
    percent: Option<f64>,
    changed: bool,
    per_percent: &str,
) -> Result<PoolUse, WeftonError> {
    Ok(PoolUse {
        percent_used: percent,
        episode_changed: changed,
        plan_price: Some(PlanPrice {
            pool: "pb".to_string(),
            window: "five_hour".to_string(),
            currency: "USD".to_string(),
            price_per_percent: decimal(per_percent)?,
        }),
    })
}

fn reasons(cost: &AttemptCost) -> Vec<&str> {
    cost.reasons.iter().map(String::as_str).collect()
}

fn assert_unknown(cost: &AttemptCost, expected_reasons: &[&str]) {
    assert_eq!(cost.basis, CostBasis::Unknown);
    assert!(cost.amount.is_none());
    assert!(cost.currency.is_none());
    assert_eq!(reasons(cost), expected_reasons);
}

#[test]
fn e2_2_objective_null_minutes_null() {
    assert!(objective(3.0, None, 0.05).is_none());
}

#[test]
fn tu09_cost_api_token_price() {
    let tokens = api_tokens();
    let c = attempt_cost(
        Some(BillingChannel::Api),
        Some(&no_plan()),
        Some(&tokens),
        Some(&model_a_price()),
        Some("pr1"),
    );
    assert_eq!(c.basis, CostBasis::TokenPrice);
    assert_eq!(c.channel, Some(BillingChannel::Api));
    assert!(close(c.amount.unwrap_or(f64::NAN), 3.0));
    assert_eq!(c.currency.as_deref(), Some("USD"));
    assert!(c.percent_used.is_none());
    assert_eq!(c.price_revision.as_deref(), Some("pr1"));
    assert_eq!(c.price_verified.as_deref(), Some("true"));
    assert_eq!(reasons(&c), ["no_plan_price"]);
}

#[test]
fn tu09_cost_subscription_pool_percent() -> TestResult {
    let pool = pool_with_plan(Some(2.0), false, "0.5")?;
    let tokens = api_tokens();
    let c = attempt_cost(
        Some(BillingChannel::Subscription),
        Some(&pool),
        Some(&tokens),
        Some(&model_a_price()),
        None,
    );
    assert_eq!(c.basis, CostBasis::PoolPercent);
    assert_eq!(c.channel, Some(BillingChannel::Subscription));
    assert!(close(c.amount.unwrap_or(f64::NAN), 1.0));
    assert_eq!(c.currency.as_deref(), Some("USD"));
    assert_eq!(c.percent_used, Some(2.0));
    assert!(reasons(&c).is_empty());
    Ok(())
}

#[test]
fn tu09_cost_pool_episode_changed() -> TestResult {
    let pool = pool_with_plan(Some(2.0), true, "0.5")?;
    let tokens = api_tokens();
    let c = attempt_cost(
        Some(BillingChannel::Subscription),
        Some(&pool),
        Some(&tokens),
        Some(&model_a_price()),
        None,
    );
    assert_unknown(&c, &["episode_changed", "subscription_token_value"]);
    assert_eq!(c.basis, CostBasis::Unknown);
    Ok(())
}

#[test]
fn tu09_cost_incomplete_tokens() {
    let tokens = tokens(1_000_000, 0, None, false);
    let c = attempt_cost(
        Some(BillingChannel::Api),
        Some(&no_plan()),
        Some(&tokens),
        Some(&model_a_price()),
        None,
    );
    assert_unknown(&c, &["no_plan_price", "tokens_incomplete"]);
    assert_eq!(c.basis, CostBasis::Unknown);
}

#[test]
fn tu09_cost_cached_price_missing() {
    let tokens = tokens(1_000_000, 100_000, Some(250_000), true);
    let c = attempt_cost(
        Some(BillingChannel::Api),
        Some(&no_plan()),
        Some(&tokens),
        Some(&model_a_price()),
        None,
    );
    assert_unknown(&c, &["no_plan_price", "cached_price_missing"]);
    assert_eq!(c.basis, CostBasis::Unknown);
}

#[test]
fn tu09_cost_subscription_without_plan_price() {
    let tokens = api_tokens();
    let c = attempt_cost(
        Some(BillingChannel::Subscription),
        Some(&no_plan()),
        Some(&tokens),
        Some(&model_a_price()),
        None,
    );
    assert_unknown(&c, &["no_plan_price", "subscription_token_value"]);
    assert_eq!(c.channel, Some(BillingChannel::Subscription));
}

#[test]
fn tu09_cost_unknown_channel() {
    let tokens = api_tokens();
    let c = attempt_cost(
        None,
        Some(&no_plan()),
        Some(&tokens),
        Some(&model_a_price()),
        None,
    );
    assert_unknown(&c, &["no_plan_price", "billing_basis_unknown"]);
    assert!(c.channel.is_none());
}

#[test]
fn tu09_cost_free_route_zero_is_known() {
    let tokens = api_tokens();
    let free = price(0.0, None, 0.0, "USD", PriceVerified::FreeRoute);
    let c = attempt_cost(
        Some(BillingChannel::FreeRoute),
        Some(&no_plan()),
        Some(&tokens),
        Some(&free),
        None,
    );
    assert_eq!(c.basis, CostBasis::TokenPrice);
    assert_eq!(c.channel, Some(BillingChannel::FreeRoute));
    assert_eq!(c.amount, Some(0.0));
    assert_eq!(c.currency.as_deref(), Some("USD"));
    assert_eq!(c.price_verified.as_deref(), Some("free-route"));
    assert_eq!(reasons(&c), ["no_plan_price"]);
}

#[test]
fn tu09_cost_unverified_price_labelled() {
    let tokens = api_tokens();
    let unverified = price(2.0, None, 4.0, "USD", PriceVerified::No);
    let c = attempt_cost(
        Some(BillingChannel::Api),
        Some(&no_plan()),
        Some(&tokens),
        Some(&unverified),
        None,
    );
    assert_eq!(c.basis, CostBasis::TokenPrice);
    assert!(close(c.amount.unwrap_or(f64::NAN), 3.0));
    assert_eq!(c.price_verified.as_deref(), Some("false"));
}

#[test]
fn m01_cost_cached_tokens_priced() {
    let tokens = tokens(1_000_000, 500_000, Some(250_000), true);
    let cached = price(2.0, Some(1.0), 4.0, "USD", PriceVerified::Yes);
    let c = attempt_cost(
        Some(BillingChannel::Api),
        Some(&no_plan()),
        Some(&tokens),
        Some(&cached),
        None,
    );
    assert_eq!(c.basis, CostBasis::TokenPrice);
    assert!(close(c.amount.unwrap_or(f64::NAN), 3.5));
}

#[test]
fn e2_1_cost_cache_ignored_when_not_disjoint() {
    let mut tokens = tokens(1_000_000, 100_000, Some(250_000), true);
    tokens.disjoint_cache = false;
    let c = attempt_cost(
        Some(BillingChannel::Api),
        Some(&no_plan()),
        Some(&tokens),
        Some(&model_a_price()),
        None,
    );
    assert_eq!(c.basis, CostBasis::TokenPrice);
    assert!(close(c.amount.unwrap_or(f64::NAN), 3.0));
}

#[test]
fn e2_1_cost_invalid_price_reason() {
    let tokens = api_tokens();
    let bad = price(2.0, None, 4.0, "usd", PriceVerified::Yes);
    let c = attempt_cost(
        Some(BillingChannel::Api),
        Some(&no_plan()),
        Some(&tokens),
        Some(&bad),
        None,
    );
    assert_unknown(&c, &["no_plan_price", "price_invalid"]);
    assert_eq!(c.basis, CostBasis::Unknown);
}

#[test]
fn e2_1_cost_missing_price_reason() {
    let tokens = api_tokens();
    let c = attempt_cost(
        Some(BillingChannel::Api),
        Some(&no_plan()),
        Some(&tokens),
        None,
        None,
    );
    assert_unknown(&c, &["no_plan_price", "price_missing"]);
    assert_eq!(c.basis, CostBasis::Unknown);
}

#[test]
fn e2_1_cost_no_attribution_reason() -> TestResult {
    let pool = pool_with_plan(None, false, "0.5")?;
    let tokens = api_tokens();
    let c = attempt_cost(
        Some(BillingChannel::Subscription),
        Some(&pool),
        Some(&tokens),
        Some(&model_a_price()),
        None,
    );
    assert_unknown(&c, &["no_attribution", "subscription_token_value"]);
    assert_eq!(c.basis, CostBasis::Unknown);
    Ok(())
}

#[test]
fn e2_1_cost_zero_plan_price_known_zero() -> TestResult {
    let pool = pool_with_plan(Some(2.0), false, "0")?;
    let c = attempt_cost(
        Some(BillingChannel::Subscription),
        Some(&pool),
        None,
        None,
        None,
    );
    assert_eq!(c.basis, CostBasis::PoolPercent);
    assert_eq!(c.amount, Some(0.0));
    Ok(())
}

#[test]
fn e2_1_cost_negative_plan_price_invalid() -> TestResult {
    let pool = pool_with_plan(Some(2.0), false, "-0.5")?;
    let tokens = api_tokens();
    let c = attempt_cost(
        Some(BillingChannel::Api),
        Some(&pool),
        Some(&tokens),
        Some(&model_a_price()),
        None,
    );
    assert_eq!(c.basis, CostBasis::TokenPrice);
    assert!(close(c.amount.unwrap_or(f64::NAN), 3.0));
    assert_eq!(reasons(&c), ["price_invalid"]);
    Ok(())
}

#[test]
fn e2_5_severity_whitespace_only_unknown() {
    for text in [" ", "\t", " \n "] {
        assert_eq!(severity_of(text), FindingSeverity::Unknown, "{text:?}");
    }
}

#[test]
fn e2_5_severity_non_ascii_unknown() {
    for text in ["blocker\u{e9}", "\u{ff22}locker", "maj\u{f6}r"] {
        assert_eq!(severity_of(text), FindingSeverity::Unknown, "{text}");
    }
}

#[test]
fn e2_5_decay_weight_zero_half_life_forgets_older() {
    assert_eq!(decay_weight(1, 0.0), 0.0);
    assert_eq!(decay_weight(10, 0.0), 0.0);
}

#[test]
fn e2_5_decay_weight_negative_half_life_formula() {
    assert!(close(decay_weight(10, -10.0), 2.0));
}

#[test]
fn e2_5_load_per_round_duplicate_failures_each_counted() {
    let a = || failure(counts(0, 4, 0, 0), Some(1));
    let list = [a(), a(), failure(counts(0, 2, 0, 0), Some(3))];
    assert!(close(load_per_round(&list, &tuning_defaults()), 2.0));
    assert!(close(load_per_round(&list[1..], &tuning_defaults()), 1.5));
}

#[test]
fn e2_5_expected_cost_zero_inputs() {
    assert!(close(expected_cost(0.0, 0.2, 0.5, 2.0), 0.4));
    assert!(close(expected_cost(1.0, 0.0, 0.5, 2.0), 2.0));
    assert!(close(expected_cost(1.0, 0.2, 0.0, 2.0), 3.6));
    assert!(close(expected_cost(1.0, 0.2, 0.5, 0.0), 1.2));
}

#[test]
fn e2_5_expected_cost_negative_inputs_follow_formula() {
    assert!(close(expected_cost(-0.1, 0.2, 0.5, 2.0), 0.2));
    assert!(close(expected_cost(1.0, -0.1, 0.5, 2.0), 1.8));
    assert!(close(expected_cost(1.0, 0.2, -1.0, 2.0), 6.0));
    assert!(close(expected_cost(1.0, 0.2, 0.5, -1.0), 0.6));
}

#[test]
fn e2_5_expected_cost_ordinary_review_and_retry() {
    assert!(close(expected_cost(0.5, 0.5, 0.75, 4.0), 2.0));
}

#[test]
fn e2_5_expected_minutes_zero_inputs() {
    let t = expected_minutes;
    assert!(close(
        t(Some(30.0), 0.0, 0.5, 2.0).unwrap_or(f64::NAN),
        60.0
    ));
    assert!(close(
        t(Some(0.0), 10.0, 0.5, 2.0).unwrap_or(f64::NAN),
        20.0
    ));
    assert!(close(
        t(Some(30.0), 10.0, 0.0, 2.0).unwrap_or(f64::NAN),
        120.0
    ));
    assert!(close(
        t(Some(30.0), 10.0, 0.5, 0.0).unwrap_or(f64::NAN),
        40.0
    ));
}

#[test]
fn e2_5_expected_minutes_negative_inputs_follow_formula() {
    let t = expected_minutes;
    assert!(close(
        t(Some(30.0), -10.0, 0.5, 2.0).unwrap_or(f64::NAN),
        40.0
    ));
    assert!(close(
        t(Some(-5.0), 10.0, 0.5, 2.0).unwrap_or(f64::NAN),
        10.0
    ));
    assert!(close(
        t(Some(30.0), 10.0, -1.0, 2.0).unwrap_or(f64::NAN),
        200.0
    ));
    assert!(close(
        t(Some(30.0), 10.0, 0.5, -1.0).unwrap_or(f64::NAN),
        20.0
    ));
}

#[test]
fn e2_5_expected_minutes_ordinary_values() {
    let minutes = expected_minutes(Some(20.0), 5.0, 0.75, 4.0);
    assert!(close(minutes.unwrap_or(f64::NAN), 50.0));
}

#[test]
fn e2_5_objective_zero_inputs() {
    assert!(close(
        objective(3.0, Some(10.0), 0.0).unwrap_or(f64::NAN),
        3.0
    ));
    assert!(close(
        objective(3.0, Some(0.0), 0.05).unwrap_or(f64::NAN),
        3.0
    ));
    assert!(close(
        objective(0.0, Some(10.0), 0.05).unwrap_or(f64::NAN),
        0.5
    ));
}

#[test]
fn e2_5_objective_negative_inputs_follow_formula() {
    assert!(close(
        objective(3.0, Some(10.0), -0.05).unwrap_or(f64::NAN),
        2.5
    ));
    assert!(close(
        objective(3.0, Some(-10.0), 0.05).unwrap_or(f64::NAN),
        2.5
    ));
    assert!(close(
        objective(-1.0, Some(10.0), 0.05).unwrap_or(f64::NAN),
        -0.5
    ));
}

#[test]
fn e2_5_objective_ordinary_values() {
    assert!(close(
        objective(2.0, Some(20.0), 0.1).unwrap_or(f64::NAN),
        4.0
    ));
}

#[test]
fn e2_5_cost_absent_tokens_incomplete() {
    let c = attempt_cost(
        Some(BillingChannel::Api),
        Some(&no_plan()),
        None,
        Some(&model_a_price()),
        None,
    );
    assert_unknown(&c, &["no_plan_price", "tokens_incomplete"]);
    assert_eq!(c.basis, CostBasis::Unknown);
}

#[test]
fn e2_5_cost_absent_pool_is_no_plan_price() {
    let tokens = api_tokens();
    let c = attempt_cost(
        Some(BillingChannel::Api),
        None,
        Some(&tokens),
        Some(&model_a_price()),
        None,
    );
    assert_eq!(c.basis, CostBasis::TokenPrice);
    assert!(close(c.amount.unwrap_or(f64::NAN), 3.0));
    assert_eq!(reasons(&c), ["no_plan_price"]);
}

#[test]
fn e2_5_cost_absent_price_revision_stays_none() {
    let tokens = api_tokens();
    let c = attempt_cost(
        Some(BillingChannel::Api),
        None,
        Some(&tokens),
        Some(&model_a_price()),
        None,
    );
    assert_eq!(c.basis, CostBasis::TokenPrice);
    assert!(c.price_revision.is_none());
}

#[test]
fn e2_5_cost_price_revision_kept_cases() {
    for (name, revision) in [
        ("e2_5_cost_empty_price_revision_kept", ""),
        ("e2_5_cost_whitespace_price_revision_kept", " "),
        ("e2_5_cost_non_ascii_price_revision_kept", "révision-中"),
    ] {
        let _case_name = crate::CaseName(name);
        let tokens = api_tokens();
        let c = attempt_cost(
            Some(BillingChannel::Api),
            None,
            Some(&tokens),
            Some(&model_a_price()),
            Some(revision),
        );
        assert_eq!(c.basis, CostBasis::TokenPrice, "case {name}");
        assert_eq!(c.price_revision.as_deref(), Some(revision), "case {name}");
    }
}

#[test]
fn extra_cost_https_source_control() {
    let value = attempt_cost(
        Some(BillingChannel::Api),
        Some(&no_plan()),
        Some(&api_tokens()),
        Some(&model_a_price()),
        None,
    );
    assert_eq!(value.basis, CostBasis::TokenPrice);
    assert!(close(value.amount.unwrap_or(f64::NAN), 3.0));
    assert_eq!(value.currency.as_deref(), Some("USD"));
    assert_eq!(reasons(&value), ["no_plan_price"]);
}

#[test]
fn extra_cost_invalid_https_sources() {
    for source in [
        "https://exa mple.com",
        "https://",
        "https://user:pw@example.com",
    ] {
        let mut price = model_a_price();
        price.source = source.to_string();
        let value = attempt_cost(
            Some(BillingChannel::Api),
            Some(&no_plan()),
            Some(&api_tokens()),
            Some(&price),
            None,
        );
        assert_eq!(value.basis, CostBasis::Unknown);
        assert!(value.amount.is_none());
        assert!(value.currency.is_none());
        assert_eq!(reasons(&value), ["no_plan_price", "price_invalid"]);
    }
}

#[test]
fn extra_cost_free_route_source_controls() {
    let mut price = price(2.0, None, 4.0, "USD", PriceVerified::FreeRoute);
    for source in ["free-route", "https://prices.example/models"] {
        price.source = source.to_string();
        let value = attempt_cost(
            Some(BillingChannel::Api),
            Some(&no_plan()),
            Some(&api_tokens()),
            Some(&price),
            None,
        );
        assert_eq!(value.basis, CostBasis::TokenPrice);
        assert!(close(value.amount.unwrap_or(f64::NAN), 3.0));
        assert_eq!(value.currency.as_deref(), Some("USD"));
        assert_eq!(reasons(&value), ["no_plan_price"]);
    }
}

#[test]
fn extra_cost_missing_disjoint_cache() {
    let mut token_use = api_tokens();
    token_use.cached_input = None;
    let value = attempt_cost(
        Some(BillingChannel::Api),
        Some(&no_plan()),
        Some(&token_use),
        Some(&model_a_price()),
        None,
    );
    assert_eq!(value.basis, CostBasis::Unknown);
    assert!(value.amount.is_none());
    assert!(value.currency.is_none());
    assert_eq!(reasons(&value), ["no_plan_price", "tokens_incomplete"]);
}

#[test]
fn extra_cost_missing_nondisjoint_cache_control() {
    let mut token_use = api_tokens();
    token_use.cached_input = None;
    token_use.disjoint_cache = false;
    let value = attempt_cost(
        Some(BillingChannel::Api),
        Some(&no_plan()),
        Some(&token_use),
        Some(&model_a_price()),
        None,
    );
    assert_eq!(value.basis, CostBasis::TokenPrice);
    assert!(close(value.amount.unwrap_or(f64::NAN), 3.0));
    assert_eq!(value.currency.as_deref(), Some("USD"));
    assert_eq!(reasons(&value), ["no_plan_price"]);
}
