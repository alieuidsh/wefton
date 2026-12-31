use std::time::SystemTime;
use wefton_feature_ports::model_choice::{BillingChannel, TaskType, Tier};
use wefton_feature_ports::model_tuning::{
    AttemptCost, CostBasis, DispatchMeasurement, FindingSeverity, SeverityCounts, TuningCell,
    TuningRole,
};
use wefton_model_rules::prices::{ModelPrice, PriceVerified};
use wefton_model_rules::tuning::{
    PoolUse, TokenUse, attempt_cost, decay_weight, expected_cost, expected_minutes, finding_load,
    load_per_round, objective, severity_of, tuning_defaults,
};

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

fn first_pass() -> DispatchMeasurement {
    let mut m = failure(counts(0, 0, 0, 0), Some(0));
    m.first_round_pass = true;
    m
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

fn reasons(cost: &AttemptCost) -> Vec<&str> {
    cost.reasons.iter().map(String::as_str).collect()
}

#[test]
fn e2_2_tuning_defaults_version_one() {
    let p = tuning_defaults();
    assert_eq!(p.version, 1);
    assert_eq!(p.half_life_results, 10.0);
    assert_eq!(p.window_results, 50);
    assert_eq!(p.prior_pass, 1.0);
    assert_eq!(p.prior_fail, 1.0);
    assert_eq!(p.weight_blocker, 3.0);
    assert_eq!(p.weight_major, 1.0);
    assert_eq!(p.weight_low, 0.25);
    assert_eq!(p.weight_unknown, 1.0);
    assert_eq!(p.load_per_round_default, 3.0);
    assert_eq!(p.fix_rounds_prior, 1.0);
    assert_eq!(p.lambda_per_minute, 0.05);
    assert_eq!(p.quality_floor, 0.6);
    assert_eq!(p.min_results, 3);
    assert_eq!(p.escape_charge_multiplier, 3.0);
    assert_eq!(p.audit_window, 6);
    assert_eq!(p.audit_min_passes, 5);
    assert_eq!(p.audit_every, 4);
    assert_eq!(p.max_escape_rate, 0.1);
    assert_eq!(p.shadow_min, 0.1);
    assert_eq!(p.shadow_max, 10.0);
    assert_eq!(p.step_window, 4);
    assert_eq!(p.step_cooldown, 12);
    assert_eq!(p.step_hold, 20);
}

#[test]
fn e2_1_severity_blocker_spellings() {
    for text in ["blocker", "BLOCKER", "Blocking"] {
        assert_eq!(severity_of(text), FindingSeverity::Blocker, "{text}");
    }
}

#[test]
fn e2_1_severity_major() {
    for text in ["major", "Major"] {
        assert_eq!(severity_of(text), FindingSeverity::Major, "{text}");
    }
}

#[test]
fn e2_1_severity_low_spellings() {
    for text in ["low", "Minor", "NIT"] {
        assert_eq!(severity_of(text), FindingSeverity::Low, "{text}");
    }
}

#[test]
fn e2_1_severity_other_text_unknown() {
    for text in ["", "critical", "high"] {
        assert_eq!(severity_of(text), FindingSeverity::Unknown, "{text:?}");
    }
}

#[test]
fn e2_2_finding_load_default_weights() {
    let load = finding_load(&counts(1, 2, 4, 1), &tuning_defaults());
    assert!(close(load, 7.0));
}

#[test]
fn e2_2_finding_load_uses_supplied_weights() {
    let mut params = tuning_defaults();
    params.weight_blocker = 5.0;
    assert!(close(finding_load(&counts(1, 0, 0, 0), &params), 5.0));
    assert!(close(
        finding_load(&counts(1, 0, 0, 0), &tuning_defaults()),
        3.0
    ));
}

#[test]
fn e2_2_decay_weight_newest_is_one() {
    assert!(close(decay_weight(0, 10.0), 1.0));
}

#[test]
fn e2_2_decay_weight_one_half_life() {
    assert!(close(decay_weight(10, 10.0), 0.5));
    assert!(close(decay_weight(20, 10.0), 0.25));
}

#[test]
fn e2_2_decay_weight_fractional_exponent() {
    assert!(close(
        decay_weight(5, 10.0),
        std::f64::consts::FRAC_1_SQRT_2
    ));
    assert!(close(decay_weight(1, 10.0), 0.9330));
}

#[test]
fn e2_2_load_per_round_default_without_failures() {
    let params = tuning_defaults();
    assert!(close(load_per_round(&[], &params), 3.0));
    assert!(close(
        load_per_round(&[first_pass(), first_pass()], &params),
        3.0
    ));
}

#[test]
fn tu01_load_per_round_mean_ratio() {
    let list = [
        failure(counts(0, 1, 0, 0), Some(1)),
        failure(counts(0, 1, 0, 0), Some(1)),
    ];
    assert!(close(load_per_round(&list, &tuning_defaults()), 1.0));
}

#[test]
fn e2_2_load_per_round_sums_not_averages() {
    let list = [
        failure(counts(0, 6, 0, 0), Some(2)),
        failure(counts(0, 2, 0, 0), Some(2)),
    ];
    assert!(close(load_per_round(&list, &tuning_defaults()), 2.0));
}

#[test]
fn e2_2_load_per_round_open_failures_skipped() {
    let params = tuning_defaults();
    let mut list = vec![
        failure(counts(0, 5, 0, 0), None),
        failure(counts(0, 5, 0, 0), None),
    ];
    assert!(close(load_per_round(&list, &params), 3.0));
    list.push(failure(counts(0, 2, 0, 0), Some(1)));
    assert!(close(load_per_round(&list, &params), 2.0));
}

#[test]
fn e2_2_load_per_round_zero_load_gives_default() {
    let list = [failure(counts(0, 0, 0, 0), Some(1))];
    assert!(close(load_per_round(&list, &tuning_defaults()), 3.0));
}

#[test]
fn e2_2_load_per_round_newest_fifty_only() {
    let mut list = vec![failure(counts(0, 0, 0, 100), Some(1))];
    for _ in 0..50 {
        list.push(failure(counts(0, 0, 0, 1), Some(1)));
    }
    assert_eq!(list.len(), 51);
    assert!(close(load_per_round(&list, &tuning_defaults()), 1.0));
}

#[test]
fn e2_2_expected_cost_formula() {
    assert!(close(expected_cost(1.0, 0.2, 0.5, 2.0), 2.4));
}

#[test]
fn e2_2_expected_cost_certain_pass() {
    assert!(close(expected_cost(0.5, 0.2, 1.0, 3.0), 0.7));
}

#[test]
fn e2_2_expected_minutes_formula() {
    let minutes = expected_minutes(Some(30.0), 10.0, 0.5, 2.0);
    assert!(close(minutes.unwrap_or(f64::NAN), 80.0));
}

#[test]
fn e2_2_expected_minutes_unknown_author_minutes() {
    assert!(expected_minutes(None, 10.0, 0.5, 2.0).is_none());
}

#[test]
fn e2_2_objective_adds_time_weight() {
    let j = objective(3.0, Some(10.0), 0.05);
    assert!(close(j.unwrap_or(f64::NAN), 3.5));
}

#[test]
fn extra_https_subset_rejects_invalid_authorities() {
    for source in [
        "https://example.com:abc",
        "https://example.com:65536",
        "https://u@example.com",
        "https://exa mple.com",
        "https://[zz]/p",
        "https://[:]/p",
        "https://[:::]/p",
        "https://[1::2::3]/p",
        "https://[12345::1]/p",
        "https://[1:2:3:4:5:6:7:8:9]/p",
        "https://[1:2:3:4:5:6:7]/p",
        "https://[::1.2.3]/p",
        "https://[::256.1.1.1]/p",
        "https://[::01.1.1.1]/p",
        "https://[1.2.3.4::]/p",
        "https://256.256.256.256/p",
        "https://1.2.3.4.5/p",
        "https://1.256.3.4/p",
        "https://1.1.1.08/p",
        "https://1..1.1/p",
        "https://4294967296/p",
    ] {
        let mut price = model_a_price();
        price.source = source.to_string();
        let result = attempt_cost(
            Some(BillingChannel::Api),
            Some(&no_plan()),
            Some(&api_tokens()),
            Some(&price),
            None,
        );
        assert_eq!(result.basis, CostBasis::Unknown);
        assert!(result.amount.is_none());
        assert!(result.currency.is_none());
        assert_eq!(reasons(&result), ["no_plan_price", "price_invalid"]);
    }
}

#[test]
fn extra_https_subset_accepts_valid_authorities() {
    for source in [
        "HTTPS://example.com/p",
        "https://example.com:443/p",
        "https://[::1]:8443/p",
        "https://[::]/p",
        "https://[1:2:3:4:5:6:7:8]/p",
        "https://[2001:db8::1]:443/p",
        "https://[::ffff:192.0.2.1]/p",
        "https://[1::]/p",
        "https://192.0.2.1/p",
        "https://4294967295/p",
        "https://0x7f.1/p",
        "https://1.2.3.4./p",
    ] {
        let mut price = model_a_price();
        price.source = source.to_string();
        let result = attempt_cost(
            Some(BillingChannel::Api),
            Some(&no_plan()),
            Some(&api_tokens()),
            Some(&price),
            None,
        );
        assert_eq!(result.basis, CostBasis::TokenPrice);
        assert!(close(result.amount.unwrap_or(f64::NAN), 3.0));
        assert_eq!(result.currency.as_deref(), Some("USD"));
        assert_eq!(reasons(&result), ["no_plan_price"]);
    }
}

#[test]
fn extra_cost_fetched_at_time_forms() {
    let valid_times = [
        "2026-11-01T08:30Z",
        "2026-11-01T08:30:15Z",
        "2026-11-01T08:30:15.250Z",
        "2026-11-01T08:30+08:00",
    ];
    for fetched_at in valid_times {
        let mut price = model_a_price();
        price.fetched_at = fetched_at.to_string();
        let result = attempt_cost(
            Some(BillingChannel::Api),
            Some(&no_plan()),
            Some(&api_tokens()),
            Some(&price),
            None,
        );
        assert_eq!(
            result.basis,
            CostBasis::TokenPrice,
            "fetched_at={fetched_at}"
        );
        assert!(
            close(result.amount.unwrap_or(f64::NAN), 3.0),
            "fetched_at={fetched_at}"
        );
        assert_eq!(
            result.currency.as_deref(),
            Some("USD"),
            "fetched_at={fetched_at}"
        );
        assert_eq!(
            reasons(&result),
            ["no_plan_price"],
            "fetched_at={fetched_at}"
        );
    }
    let invalid_times = [
        "2026-11-01T25:00Z",
        "2026-11-01T08:60Z",
        "2026-11-01T08:30Zjunk",
        "2026-11-01T0830Z",
    ];
    for fetched_at in invalid_times {
        let mut price = model_a_price();
        price.fetched_at = fetched_at.to_string();
        let result = attempt_cost(
            Some(BillingChannel::Api),
            Some(&no_plan()),
            Some(&api_tokens()),
            Some(&price),
            None,
        );
        assert_eq!(result.basis, CostBasis::Unknown, "fetched_at={fetched_at}");
        assert!(result.amount.is_none(), "fetched_at={fetched_at}");
        assert!(result.currency.is_none(), "fetched_at={fetched_at}");
        assert_eq!(
            reasons(&result),
            ["no_plan_price", "price_invalid"],
            "fetched_at={fetched_at}"
        );
    }
}
