use std::time::SystemTime;
use wefton_feature_ports::model_choice::{BillingChannel, TaskType, Tier};
use wefton_feature_ports::model_tuning::{
    AttemptCost, CellEstimate, CostBasis, DispatchMeasurement, SeverityCounts, TuningCell,
    TuningRole,
};
use wefton_model_rules::tuning::{estimate_worker_cell, shadow_price, tuning_defaults};

fn close(actual: f64, expected: f64) -> bool {
    (actual - expected).abs() < 1e-4
}

fn cell(model: &str, effort: &str) -> TuningCell {
    TuningCell {
        role: TuningRole::Worker,
        runtime_key: "rt-a".to_string(),
        model: model.to_string(),
        effort: Some(effort.to_string()),
    }
}

fn counts(blocker: u32, major: u32, low: u32) -> SeverityCounts {
    SeverityCounts {
        blocker,
        major,
        low,
        unknown: 0,
    }
}

fn known_cost(amount: f64, currency: &str) -> AttemptCost {
    AttemptCost {
        basis: CostBasis::TokenPrice,
        channel: Some(BillingChannel::Api),
        amount: Some(amount),
        currency: Some(currency.to_string()),
        percent_used: None,
        price_revision: None,
        price_verified: Some("true".to_string()),
        reasons: Vec::new(),
    }
}

fn unknown_cost() -> AttemptCost {
    AttemptCost {
        basis: CostBasis::Unknown,
        channel: Some(BillingChannel::Subscription),
        amount: None,
        currency: None,
        percent_used: None,
        price_revision: None,
        price_verified: None,
        reasons: vec![
            "no_plan_price".to_string(),
            "subscription_token_value".to_string(),
        ],
    }
}

fn result(
    pass: bool,
    findings: SeverityCounts,
    fix_rounds: u32,
    cost: AttemptCost,
    minutes: Option<f64>,
) -> DispatchMeasurement {
    DispatchMeasurement {
        project_id: "p1".to_string(),
        cell: cell("model-a", "high"),
        tier: Tier::Working,
        task_type: TaskType::Implementation,
        task_id: "t1".to_string(),
        ledger_event_id: "e1".to_string(),
        admitted_choice_id: "ac1".to_string(),
        run_id: None,
        batch: None,
        first_round_pass: pass,
        fix_rounds: Some(fix_rounds),
        escalated: false,
        findings,
        turn_minutes: minutes,
        cost,
        observed_at: SystemTime::UNIX_EPOCH,
    }
}

fn series(pattern: &str, k: f64, minutes: f64) -> Vec<DispatchMeasurement> {
    pattern
        .chars()
        .map(|ch| {
            if ch == 'P' {
                result(
                    true,
                    counts(0, 0, 0),
                    0,
                    known_cost(k, "USD"),
                    Some(minutes),
                )
            } else {
                result(
                    false,
                    counts(0, 1, 0),
                    1,
                    known_cost(k, "USD"),
                    Some(minutes),
                )
            }
        })
        .collect()
}

fn estimate(cell: &TuningCell, results: &[DispatchMeasurement]) -> CellEstimate {
    estimate_worker_cell(cell, Some(Tier::Working), results, 1.0, &tuning_defaults())
}

fn reasons(est: &CellEstimate) -> Vec<&str> {
    est.reasons.iter().map(String::as_str).collect()
}

#[test]
fn tu01_estimate_worker_cell_a() {
    let est = estimate(&cell("model-a", "high"), &series("PPPPPPPPPP", 1.0, 30.0));
    assert_eq!(est.results, 10);
    assert!(close(est.decayed_pass, 7.4664));
    assert_eq!(est.decayed_fail, 0.0);
    assert!(close(est.p_mean, 0.8944));
    assert!(close(est.r, 1.0));
    assert!(close(est.k.unwrap_or(f64::NAN), 1.0));
    assert_eq!(est.currency.as_deref(), Some("USD"));
    assert_eq!(est.cost_basis, CostBasis::TokenPrice);
    assert!(close(est.minutes.unwrap_or(f64::NAN), 30.0));
    assert!(est.meets_floor);
    assert!(est.excluded.is_none());
    assert!(est.e.is_none() && est.t.is_none() && est.j.is_none());
}

#[test]
fn tu01_estimate_worker_cell_b() {
    let est = estimate(&cell("model-a", "medium"), &series("PPPPFPPPPP", 0.5, 20.0));
    assert_eq!(est.results, 10);
    assert!(close(est.decayed_pass, 6.7593));
    assert!(close(est.decayed_fail, std::f64::consts::FRAC_1_SQRT_2));
    assert!(close(est.p_mean, 0.8197));
    assert!(close(est.r, 1.0));
    assert!(close(est.k.unwrap_or(f64::NAN), 0.5));
    assert!(close(est.minutes.unwrap_or(f64::NAN), 20.0));
    assert!(est.meets_floor);
}

#[test]
fn tu01_estimate_cell_without_results() {
    let est = estimate(&cell("model-l", "low"), &[]);
    assert_eq!(est.results, 0);
    assert_eq!(est.decayed_pass, 0.0);
    assert_eq!(est.decayed_fail, 0.0);
    assert_eq!(est.p_mean, 0.5);
    assert_eq!(est.r, 1.0);
    assert!(est.k.is_none());
    assert!(est.minutes.is_none());
    assert!(!est.meets_floor);
}

#[test]
fn tu07_estimate_worker_cell_decayed_failures() {
    let est = estimate(
        &cell("model-a", "high"),
        &series("PPPPPPPPPPPPPPFFFFFF", 0.5, 20.0),
    );
    assert!(close(est.decayed_pass, 6.1187));
    assert!(close(est.decayed_fail, 5.0808));
    assert!(close(est.p_mean, 0.5393));
    assert!(!est.meets_floor);
}

#[test]
fn tu07_estimate_worker_cell_b_decayed() {
    let est = estimate(&cell("model-a", "medium"), &series("PPFPPPFPPP", 0.8, 25.0));
    assert!(close(est.decayed_pass, 6.0385));
    assert!(close(est.decayed_fail, 1.4278));
    assert!(close(est.p_mean, 0.7435));
    assert!(est.meets_floor);
}

#[test]
fn tu07_estimate_worker_cell_no_decay() {
    let mut params = tuning_defaults();
    params.half_life_results = 1e12;
    let results = series("PPPPPPPPPPPPPPFFFFFF", 0.5, 20.0);
    let est = estimate_worker_cell(
        &cell("model-a", "high"),
        Some(Tier::Working),
        &results,
        1.0,
        &params,
    );
    assert!(close(est.p_mean, 0.6818));
    assert!(est.meets_floor);
}

#[test]
fn e2_2_estimate_r_from_failure_load() {
    let results = [
        result(true, counts(0, 0, 0), 0, known_cost(1.0, "USD"), Some(10.0)),
        result(
            false,
            counts(2, 0, 0),
            3,
            known_cost(1.0, "USD"),
            Some(10.0),
        ),
    ];
    let est = estimate_worker_cell(
        &cell("model-a", "high"),
        Some(Tier::Working),
        &results,
        3.0,
        &tuning_defaults(),
    );
    assert!(close(est.r, 2.0));
}

#[test]
fn e2_2_estimate_r_weighted_by_decay() {
    let results = [
        result(
            false,
            counts(2, 0, 0),
            1,
            known_cost(1.0, "USD"),
            Some(10.0),
        ),
        result(
            false,
            counts(0, 2, 0),
            1,
            known_cost(1.0, "USD"),
            Some(10.0),
        ),
    ];
    let est = estimate(&cell("model-a", "high"), &results);
    assert!(close(est.r, 3.9307));
}

#[test]
fn e2_2_estimate_r_floor_is_one() {
    let results = [result(
        false,
        counts(0, 0, 1),
        1,
        known_cost(1.0, "USD"),
        Some(10.0),
    )];
    let est = estimate_worker_cell(
        &cell("model-a", "high"),
        Some(Tier::Working),
        &results,
        3.0,
        &tuning_defaults(),
    );
    assert_eq!(est.r, 1.0);
}

#[test]
fn e2_2_estimate_floor_is_inclusive() {
    let results = series("P", 1.0, 10.0);
    let mut params = tuning_defaults();
    let target = cell("model-a", "high");
    let est = estimate_worker_cell(&target, Some(Tier::Working), &results, 1.0, &params);
    assert!(close(est.p_mean, 2.0 / 3.0));
    params.quality_floor = 2.0 / 3.0;
    let at_floor = estimate_worker_cell(&target, Some(Tier::Working), &results, 1.0, &params);
    assert!(at_floor.meets_floor);
    params.quality_floor = 0.67;
    let above = estimate_worker_cell(&target, Some(Tier::Working), &results, 1.0, &params);
    assert!(!above.meets_floor);
}

#[test]
fn tu03_estimate_unknown_cost_reason() {
    let results: Vec<DispatchMeasurement> = (0..10)
        .map(|_| result(true, counts(0, 0, 0), 0, unknown_cost(), Some(15.0)))
        .collect();
    let est = estimate(&cell("model-b", "none"), &results);
    assert!(est.k.is_none());
    assert!(est.currency.is_none());
    assert_eq!(est.cost_basis, CostBasis::Unknown);
    assert!(close(est.minutes.unwrap_or(f64::NAN), 15.0));
    assert_eq!(reasons(&est), ["cost_unknown"]);
    assert!(close(est.p_mean, 0.8944));
}

#[test]
fn tu03_estimate_unknown_minutes_reasons() {
    let results: Vec<DispatchMeasurement> = (0..10)
        .map(|_| result(true, counts(0, 0, 0), 0, unknown_cost(), None))
        .collect();
    let est = estimate(&cell("model-b", "none"), &results);
    assert!(est.minutes.is_none());
    assert_eq!(reasons(&est), ["cost_unknown", "minutes_unknown"]);
}

#[test]
fn e2_2_estimate_mixed_currency_cost_unknown() {
    let mut results = Vec::new();
    for currency in ["USD", "EUR"] {
        for _ in 0..5 {
            results.push(result(
                true,
                counts(0, 0, 0),
                0,
                known_cost(1.0, currency),
                Some(10.0),
            ));
        }
    }
    let est = estimate(&cell("model-a", "high"), &results);
    assert!(est.k.is_none());
    assert!(est.currency.is_none());
    assert_eq!(reasons(&est), ["mixed_currency"]);
}

#[test]
fn e2_2_estimate_k_is_decayed_mean() {
    let results = [
        result(true, counts(0, 0, 0), 0, known_cost(1.0, "USD"), Some(10.0)),
        result(true, counts(0, 0, 0), 0, known_cost(2.0, "USD"), Some(10.0)),
    ];
    let est = estimate(&cell("model-a", "high"), &results);
    assert!(close(est.k.unwrap_or(f64::NAN), 1.5173));
    assert_eq!(est.currency.as_deref(), Some("USD"));
}

#[test]
fn e2_2_estimate_k_skips_unknown_results() {
    let results = [
        result(true, counts(0, 0, 0), 0, known_cost(1.0, "USD"), Some(10.0)),
        result(true, counts(0, 0, 0), 0, unknown_cost(), Some(10.0)),
        result(true, counts(0, 0, 0), 0, known_cost(2.0, "USD"), Some(10.0)),
    ];
    let est = estimate(&cell("model-a", "high"), &results);
    assert!(close(est.k.unwrap_or(f64::NAN), 1.5346));
    assert_eq!(est.currency.as_deref(), Some("USD"));
    assert!(reasons(&est).is_empty());
}

#[test]
fn tu08_shadow_price_over_pace() {
    assert!(close(shadow_price(60.0, 30.0, &tuning_defaults()), 4.0));
}

#[test]
fn tu08_shadow_price_clamped_low() {
    assert!(close(shadow_price(10.0, 80.0, &tuning_defaults()), 0.1));
}

#[test]
fn tu08_shadow_price_on_pace() {
    assert!(close(shadow_price(50.0, 50.0, &tuning_defaults()), 1.0));
}

#[test]
fn tu08_shadow_price_elapsed_floored_and_clamped_high() {
    assert!(close(shadow_price(50.0, 0.5, &tuning_defaults()), 10.0));
}

#[test]
fn tu08_shadow_price_zero_used() {
    assert!(close(shadow_price(0.0, 40.0, &tuning_defaults()), 0.1));
}

#[test]
fn e2_5_estimate_absent_tier_is_none() {
    let est = estimate_worker_cell(&cell("model-a", "high"), None, &[], 1.0, &tuning_defaults());
    assert!(est.tier.is_none());
    assert_eq!(est.results, 0);
}

#[test]
fn e2_5_estimate_duplicate_results_counted_each() {
    let est = estimate(&cell("model-a", "high"), &series("PP", 1.0, 30.0));
    assert_eq!(est.results, 2);
    assert!(close(est.decayed_pass, 1.9330));
    assert_eq!(est.decayed_fail, 0.0);
}

#[test]
fn e2_5_estimate_zero_load_per_round_uses_default() {
    let results = [result(
        false,
        counts(2, 0, 0),
        1,
        known_cost(1.0, "USD"),
        Some(10.0),
    )];
    let est = estimate_worker_cell(
        &cell("model-a", "high"),
        Some(Tier::Working),
        &results,
        0.0,
        &tuning_defaults(),
    );
    assert!(close(est.r, 2.0));
}

#[test]
fn e2_5_estimate_negative_load_per_round_uses_default() {
    let results = [result(
        false,
        counts(2, 0, 0),
        1,
        known_cost(1.0, "USD"),
        Some(10.0),
    )];
    let est = estimate_worker_cell(
        &cell("model-a", "high"),
        Some(Tier::Working),
        &results,
        -1.0,
        &tuning_defaults(),
    );
    assert!(close(est.r, 2.0));
}

#[test]
fn e2_5_shadow_price_negative_used_is_squared() {
    assert!(close(shadow_price(-40.0, 40.0, &tuning_defaults()), 1.0));
}

#[test]
fn e2_5_shadow_price_zero_elapsed_is_floored() {
    assert!(close(shadow_price(5.0, 0.0, &tuning_defaults()), 10.0));
    assert!(close(shadow_price(1.0, 0.0, &tuning_defaults()), 1.0));
}

#[test]
fn e2_5_shadow_price_negative_elapsed_is_floored() {
    assert!(close(shadow_price(5.0, -5.0, &tuning_defaults()), 10.0));
    assert!(close(shadow_price(1.0, -5.0, &tuning_defaults()), 1.0));
}
