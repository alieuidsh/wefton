use crate::acceptance_tuning_support::{
    advanced, candidates, cap, close, counts, est, fx0_policy, obj, pass, rc, repair, review,
    with_findings,
};
use wefton_feature_ports::model_choice::Tier;
use wefton_feature_ports::model_tuning::{
    CapKind, CellEstimate, ObjectiveMode, StepState, TuningCell, TuningRole,
};
use wefton_model_rules::tuning::{
    audit_due, escape_rate, estimate_reviewer_cell, mean_fix_cost, mean_fix_minutes,
    next_stronger_cell, reviewer_objective, tuning_defaults,
};

fn working(cell: TuningCell) -> CellEstimate {
    est(cell, Some(Tier::Working), None, None, None)
}

#[test]
fn e2_5_audit_due_default_params_valid_case() {
    assert!(audit_due(true, 12, false, &tuning_defaults()));
    assert!(!audit_due(true, 11, false, &tuning_defaults()));
}

#[test]
fn e2_5_mean_fix_cost_duplicate_repairs_counted_each() {
    let list = [
        repair(Some((0.40, "USD")), None),
        repair(Some((0.40, "USD")), None),
        repair(Some((1.00, "USD")), None),
    ];
    assert!(close(mean_fix_cost(&list), 0.6));
}

#[test]
fn e2_5_mean_fix_minutes_duplicate_repairs_counted_each() {
    let list = [
        repair(None, Some(10.0)),
        repair(None, Some(10.0)),
        repair(None, Some(40.0)),
    ];
    assert!(close(mean_fix_minutes(&list), 20.0));
}

#[test]
fn e2_5_escape_rate_empty_results_is_zero() {
    assert_eq!(escape_rate(&[], &tuning_defaults()), Some(0.0));
}

#[test]
fn e2_5_escape_rate_duplicate_results_counted_each() {
    let list = [
        review(true, true, Some("esc1"), counts(0, 0, 0, 0)),
        review(true, true, Some("esc1"), counts(0, 0, 0, 0)),
        review(true, true, None, counts(0, 0, 0, 0)),
    ];
    assert!(close(escape_rate(&list, &tuning_defaults()), 0.6433));
}

#[test]
fn e2_5_reviewer_objective_zero_k_review() {
    assert!(close(
        obj(ObjectiveMode::Money, Some(0.0), Some(8.0), 0.0, None),
        0.4
    ));
}

#[test]
fn e2_5_reviewer_objective_absent_k_review_money_null() {
    assert!(obj(ObjectiveMode::Money, None, Some(8.0), 0.0, None).is_none());
}

#[test]
fn e2_5_reviewer_objective_negative_k_review_follows_formula() {
    assert!(close(
        obj(ObjectiveMode::Money, Some(-0.10), Some(8.0), 0.0, None),
        0.3
    ));
}

#[test]
fn e2_5_reviewer_objective_zero_fix_cost() {
    assert!(close(
        obj(ObjectiveMode::Money, Some(0.10), Some(8.0), 1.0, Some(0.0)),
        0.5
    ));
}

#[test]
fn e2_5_reviewer_objective_negative_fix_cost_follows_formula() {
    assert!(close(
        obj(ObjectiveMode::Money, Some(0.10), Some(8.0), 1.0, Some(-0.5)),
        -1.0
    ));
}

#[test]
fn e2_5_reviewer_objective_negative_escape_rate_follows_formula() {
    assert!(close(
        obj(ObjectiveMode::Money, Some(0.10), Some(8.0), -0.5, Some(0.5)),
        -0.25
    ));
}

#[test]
fn e2_5_reviewer_objective_ordinary_escape_rate() {
    assert!(close(
        obj(ObjectiveMode::Money, Some(0.10), Some(8.0), 0.5, Some(0.2)),
        0.8
    ));
}

#[test]
fn e2_5_reviewer_objective_zero_review_minutes() {
    assert!(close(
        obj(ObjectiveMode::Money, Some(0.10), Some(0.0), 0.0, None),
        0.1
    ));
}

#[test]
fn e2_5_reviewer_objective_negative_review_minutes_follows_formula() {
    assert!(close(
        obj(ObjectiveMode::Money, Some(0.10), Some(-8.0), 0.0, None),
        -0.3
    ));
}

#[test]
fn e2_5_reviewer_objective_ordinary_review_minutes() {
    assert!(close(
        obj(ObjectiveMode::Minutes, None, Some(10.0), 0.5, Some(2.0)),
        13.0
    ));
}

#[test]
fn e2_5_reviewer_objective_supplied_params() {
    let mut params = tuning_defaults();
    params.escape_charge_multiplier = 2.0;
    let got = reviewer_objective(
        ObjectiveMode::Money,
        Some(0.10),
        Some(8.0),
        1.0,
        Some(0.5),
        &params,
    );
    assert!(close(got, 1.5));
}

#[test]
fn e2_5_estimate_reviewer_cell_empty_results() {
    let target = rc("rt-b", "model-b", None);
    let got = estimate_reviewer_cell(&target, Some(Tier::Working), &[], &tuning_defaults());
    assert_eq!(got.results, 0);
    assert_eq!(got.p_mean, 0.5);
    assert_eq!(got.escape_rate, Some(0.0));
    assert!(got.k.is_none());
    assert!(got.meets_floor);
    assert_eq!(
        got.reasons,
        ["cost_unknown", "minutes_unknown", "no_audit_yet"]
    );
}

#[test]
fn e2_5_estimate_reviewer_cell_duplicate_results_counted_each() {
    let target = rc("rt-b", "model-b", None);
    let results = [pass(), pass()];
    let got = estimate_reviewer_cell(&target, Some(Tier::Working), &results, &tuning_defaults());
    assert_eq!(got.results, 2);
    assert!(close(Some(got.decayed_pass), 1.9330));
}

#[test]
fn e2_5_estimate_reviewer_cell_ordinary_cell_and_tier() {
    let target = rc("rt-r", "model-r", Some("high"));
    let results = [pass(), pass(), pass()];
    let got = estimate_reviewer_cell(&target, Some(Tier::Top), &results, &tuning_defaults());
    assert_eq!(got.cell, target);
    assert_eq!(got.tier, Some(Tier::Top));
    assert_eq!(got.results, 3);
}

#[test]
fn e2_5_estimate_reviewer_cell_absent_tier_is_none() {
    let target = rc("rt-b", "model-b", None);
    let got = estimate_reviewer_cell(&target, None, &[pass()], &tuning_defaults());
    assert!(got.tier.is_none());
    assert_eq!(got.results, 1);
}

#[test]
fn e2_5_next_stronger_cell_empty_estimates_none() {
    let current = rc("rt-a", "model-a", Some("medium"));
    assert_eq!(next_stronger_cell(&current, &[], &fx0_policy()), None);
}

#[test]
fn e2_5_next_stronger_cell_duplicate_estimates_pick_one_cell() {
    let current = rc("rt-a", "model-a", Some("medium"));
    let estimates = [
        working(current.clone()),
        working(rc("rt-a", "model-a", Some("high"))),
        working(rc("rt-a", "model-a", Some("high"))),
    ];
    let next = next_stronger_cell(&current, &estimates, &fx0_policy());
    assert_eq!(next, Some(rc("rt-a", "model-a", Some("high"))));
}

#[test]
fn e2_5_advance_step_duplicate_results_counted_each() {
    let results = [
        with_findings(counts(0, 1, 0, 0)),
        with_findings(counts(0, 1, 0, 0)),
    ];
    assert_eq!(advanced(&results), (StepState::Confirmed, 2, 2));
}

#[test]
fn e2_5_candidates_empty_bound_runtimes_gives_nothing() {
    let got = candidates(TuningRole::Worker, Tier::Working, &[], &[]);
    assert!(got.is_empty());
}

#[test]
fn e2_5_candidates_duplicate_bound_runtimes_no_duplicate_cells() {
    let once = candidates(TuningRole::Worker, Tier::Working, &["rt-a"], &[]);
    let twice = candidates(TuningRole::Worker, Tier::Working, &["rt-a", "rt-a"], &[]);
    assert!(!once.is_empty());
    assert_eq!(once, twice);
}

#[test]
fn e2_5_candidates_empty_caps_exclude_nothing_as_capped() {
    let got = candidates(
        TuningRole::Worker,
        Tier::Working,
        &["rt-a", "rt-b", "rt-r"],
        &[],
    );
    assert!(got.contains(&"rt-a/model-a/high".to_string()));
    assert!(!got.iter().any(|l| l.contains("!capped")));
}

#[test]
fn e2_5_candidates_duplicate_caps_exclude_once() {
    let one = cap("cap1", CapKind::NeverEffort, "rt-a", None, Some("medium"));
    let same = cap("cap1", CapKind::NeverEffort, "rt-a", None, Some("medium"));
    let single = candidates(TuningRole::Worker, Tier::Working, &["rt-a"], &[one]);
    let one = cap("cap1", CapKind::NeverEffort, "rt-a", None, Some("medium"));
    let doubled = candidates(TuningRole::Worker, Tier::Working, &["rt-a"], &[one, same]);
    assert!(single.contains(&"rt-a/model-a/medium!capped:cap1".to_string()));
    assert_eq!(single, doubled);
}
