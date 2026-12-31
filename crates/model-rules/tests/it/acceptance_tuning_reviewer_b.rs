use crate::acceptance_tuning_support::{
    advanced, candidates, cap, close, counts, est, fx0_policy, fx0_tiers, obj, pass, rc, repair,
    review, slot, with_findings,
};
use wefton_feature_ports::model_choice::Tier;
use wefton_feature_ports::model_tuning::{
    CapKind, CellEstimate, ObjectiveMode, ReviewMeasurement, StepState, TuningCell, TuningRole,
};
use wefton_model_rules::tuning::{
    candidate_cells, escape_rate, estimate_reviewer_cell, mean_fix_cost, mean_fix_minutes,
    next_stronger_cell, tuning_defaults,
};

fn all_worker_cells() -> Vec<wefton_model_rules::tuning::CandidateCell> {
    let bound = ["rt-a", "rt-b", "rt-r"].map(str::to_string);
    candidate_cells(
        &slot(TuningRole::Worker, Tier::Working),
        &fx0_policy(),
        &fx0_tiers(),
        &bound,
        &[],
    )
}

fn sorted(list: &[&str]) -> Vec<String> {
    let mut out: Vec<String> = list.iter().map(|l| l.to_string()).collect();
    out.sort();
    out
}

#[test]
fn e2_3_mean_fix_cost_mixed_currency_none() {
    let list = [
        repair(Some((0.40, "USD")), None),
        repair(Some((0.60, "EUR")), None),
    ];
    assert!(mean_fix_cost(&list).is_none());
}

#[test]
fn e2_3_mean_fix_cost_skips_unknown() {
    let list = [
        repair(Some((0.40, "USD")), None),
        repair(None, None),
        repair(Some((0.60, "USD")), None),
    ];
    assert!(close(mean_fix_cost(&list), 0.5));
}

#[test]
fn e2_3_mean_fix_minutes_known_only() {
    let list = [
        repair(None, Some(10.0)),
        repair(None, None),
        repair(None, Some(20.0)),
    ];
    assert!(close(mean_fix_minutes(&list), 15.0));
}

#[test]
fn e2_3_mean_fix_minutes_none() {
    assert!(mean_fix_minutes(&[repair(None, None), repair(None, None)]).is_none());
    assert!(mean_fix_minutes(&[]).is_none());
}

#[test]
fn tu02_escape_rate_no_audits_is_zero() {
    let list: Vec<ReviewMeasurement> = (0..5).map(|_| pass()).collect();
    assert_eq!(escape_rate(&list, &tuning_defaults()), Some(0.0));
}

#[test]
fn e2_3_escape_rate_single_escape() {
    let list = [review(true, true, Some("e13"), counts(0, 0, 0, 0))];
    assert_eq!(escape_rate(&list, &tuning_defaults()), Some(1.0));
}

#[test]
fn e2_3_escape_rate_decayed_weights() {
    let list = [
        review(true, true, Some("e13"), counts(0, 0, 0, 0)),
        pass(),
        review(true, true, None, counts(0, 0, 0, 0)),
    ];
    assert!(close(escape_rate(&list, &tuning_defaults()), 0.4654));
}

#[test]
fn tu02_reviewer_objective_money_clean() {
    use ObjectiveMode::Money;
    assert!(close(
        obj(Money, Some(0.10), Some(8.0), 0.0, Some(0.5)),
        0.5
    ));
    assert!(close(
        obj(Money, Some(0.40), Some(12.0), 0.0, Some(0.5)),
        1.0
    ));
}

#[test]
fn tu02_reviewer_objective_money_escape() {
    assert!(close(
        obj(ObjectiveMode::Money, Some(0.10), Some(8.0), 1.0, Some(0.5)),
        2.0
    ));
}

#[test]
fn e2_3_reviewer_objective_minutes_mode() {
    assert!(close(
        obj(ObjectiveMode::Minutes, None, Some(8.0), 0.5, Some(10.0)),
        23.0
    ));
}

#[test]
fn e2_3_reviewer_objective_minutes_zero_escape_needs_no_fix() {
    assert!(close(
        obj(ObjectiveMode::Minutes, None, Some(8.0), 0.0, None),
        8.0
    ));
}

#[test]
fn e2_3_reviewer_objective_null_fix_minutes() {
    assert!(obj(ObjectiveMode::Minutes, None, Some(8.0), 0.5, None).is_none());
}

#[test]
fn e2_3_reviewer_objective_null_review_minutes() {
    assert!(obj(ObjectiveMode::Money, Some(0.10), None, 0.0, Some(0.5)).is_none());
    assert!(obj(ObjectiveMode::Minutes, None, None, 0.0, Some(10.0)).is_none());
}

#[test]
fn tu02_estimate_reviewer_cell_clean() {
    let list: Vec<ReviewMeasurement> = (0..5).map(|_| pass()).collect();
    let est = estimate_reviewer_cell(
        &rc("rt-b", "model-b", None),
        Some(Tier::Working),
        &list,
        &tuning_defaults(),
    );
    assert_eq!(est.results, 5);
    assert_eq!(est.escape_rate, Some(0.0));
    assert!(close(est.k, 0.1));
    assert_eq!(est.currency.as_deref(), Some("USD"));
    assert!(close(est.minutes, 8.0));
    assert!(est.meets_floor);
    assert_eq!(est.reasons, ["no_audit_yet"]);
    assert!(est.e.is_none() && est.j.is_none());
}

#[test]
fn e2_3_estimate_reviewer_cell_floor_is_inclusive() {
    let list = [review(true, true, Some("e13"), counts(0, 0, 0, 0))];
    let target = rc("rt-b", "model-b", None);
    let mut params = tuning_defaults();
    params.max_escape_rate = 1.0;
    let lenient = estimate_reviewer_cell(&target, Some(Tier::Working), &list, &params);
    assert_eq!(lenient.escape_rate, Some(1.0));
    assert!(lenient.meets_floor);
    let strict = estimate_reviewer_cell(&target, Some(Tier::Working), &list, &tuning_defaults());
    assert!(!strict.meets_floor);
}

fn working(cell: TuningCell) -> CellEstimate {
    est(cell, Some(Tier::Working), None, None, None)
}

fn top(cell: TuningCell, j: Option<f64>, price: Option<f64>) -> CellEstimate {
    est(cell, Some(Tier::Top), j, price, None)
}

#[test]
fn tu02_next_stronger_cell_effort_first() {
    let current = rc("rt-a", "model-a", Some("medium"));
    let estimates = [
        working(current.clone()),
        working(rc("rt-a", "model-a", Some("high"))),
        top(rc("rt-r", "model-r", Some("high")), Some(1.0), None),
    ];
    let next = next_stronger_cell(&current, &estimates, &fx0_policy());
    assert_eq!(next, Some(rc("rt-a", "model-a", Some("high"))));
}

#[test]
fn tu02_next_stronger_cell_next_tier_when_no_effort() {
    let current = rc("rt-b", "model-b", None);
    let estimates = [
        working(current.clone()),
        working(rc("rt-a", "model-a", Some("high"))),
        working(rc("rt-a", "model-a", Some("medium"))),
        top(rc("rt-r", "model-r", Some("high")), None, None),
    ];
    let next = next_stronger_cell(&current, &estimates, &fx0_policy());
    assert_eq!(next, Some(rc("rt-r", "model-r", Some("high"))));
}

#[test]
fn e2_3_next_stronger_cell_effort_top_goes_to_tier() {
    let current = rc("rt-a", "model-a", Some("high"));
    let estimates = [
        working(current.clone()),
        working(rc("rt-a", "model-a", Some("medium"))),
        top(rc("rt-r", "model-r", Some("high")), None, None),
    ];
    let next = next_stronger_cell(&current, &estimates, &fx0_policy());
    assert_eq!(next, Some(rc("rt-r", "model-r", Some("high"))));
}

#[test]
fn e2_3_next_stronger_cell_lowest_j_rev() {
    let current = rc("rt-b", "model-b", None);
    let estimates = [
        working(current.clone()),
        top(rc("rt-r", "model-r", Some("high")), Some(2.0), None),
        top(rc("rt-r", "model-r", Some("low")), Some(1.0), None),
    ];
    let next = next_stronger_cell(&current, &estimates, &fx0_policy());
    assert_eq!(next, Some(rc("rt-r", "model-r", Some("low"))));
}

#[test]
fn e2_3_next_stronger_cell_price_order_without_j() {
    let current = rc("rt-b", "model-b", None);
    let pricey = rc("rt-r", "model-r", Some("high"));
    let cheap = rc("rt-r", "model-r", Some("low"));
    let estimates = [
        working(current.clone()),
        top(pricey.clone(), None, Some(12.0)),
        top(cheap.clone(), None, Some(3.0)),
    ];
    assert_eq!(
        next_stronger_cell(&current, &estimates, &fx0_policy()),
        Some(cheap.clone())
    );
    let estimates = [
        working(current.clone()),
        top(cheap, None, None),
        top(pricey.clone(), None, Some(12.0)),
    ];
    assert_eq!(
        next_stronger_cell(&current, &estimates, &fx0_policy()),
        Some(pricey)
    );
}

#[test]
fn tu02_next_stronger_cell_skips_capped() {
    let current = rc("rt-a", "model-a", Some("medium"));
    let estimates = [
        working(current.clone()),
        est(
            rc("rt-a", "model-a", Some("high")),
            Some(Tier::Working),
            None,
            None,
            Some("capped:cap1"),
        ),
        top(rc("rt-r", "model-r", Some("high")), Some(1.0), None),
    ];
    let next = next_stronger_cell(&current, &estimates, &fx0_policy());
    assert_eq!(next, Some(rc("rt-r", "model-r", Some("high"))));
}

#[test]
fn e2_3_next_stronger_cell_none() {
    let current = rc("rt-r", "model-r", Some("high"));
    let estimates = [
        top(current.clone(), Some(1.0), None),
        working(rc("rt-a", "model-a", Some("high"))),
        working(rc("rt-b", "model-b", None)),
    ];
    assert!(next_stronger_cell(&current, &estimates, &fx0_policy()).is_none());
}

#[test]
fn tu02_advance_step_window_open() {
    assert_eq!(advanced(&[pass(), pass()]), (StepState::Open, 2, 0));
}

#[test]
fn tu02_advance_step_clean_window_returns() {
    let list = [pass(), pass(), pass(), pass()];
    assert_eq!(advanced(&list), (StepState::Returned, 4, 0));
}

#[test]
fn tu02_advance_step_major_confirms() {
    let list = [pass(), with_findings(counts(0, 1, 0, 0))];
    assert_eq!(advanced(&list), (StepState::Confirmed, 2, 1));
}

#[test]
fn e2_3_advance_step_blocker_counts_as_major() {
    let list = [pass(), with_findings(counts(1, 0, 0, 0))];
    assert_eq!(advanced(&list), (StepState::Confirmed, 2, 1));
}

#[test]
fn e2_3_advance_step_low_findings_not_major() {
    let lows: Vec<ReviewMeasurement> = (0..4).map(|_| with_findings(counts(0, 0, 2, 0))).collect();
    assert_eq!(advanced(&lows), (StepState::Returned, 4, 0));
    let unknowns: Vec<ReviewMeasurement> =
        (0..4).map(|_| with_findings(counts(0, 0, 0, 1))).collect();
    assert_eq!(advanced(&unknowns), (StepState::Returned, 4, 0));
}

#[test]
fn e2_3_advance_step_major_in_last_review_confirms() {
    let list = [pass(), pass(), pass(), with_findings(counts(0, 1, 0, 0))];
    assert_eq!(advanced(&list), (StepState::Confirmed, 4, 1));
}

#[test]
fn e2_3_advance_step_no_results_stays_open() {
    assert_eq!(advanced(&[]), (StepState::Open, 0, 0));
}

#[test]
fn e2_4_candidates_worker_working_slot() {
    let got = candidates(
        TuningRole::Worker,
        Tier::Working,
        &["rt-a", "rt-b", "rt-r"],
        &[],
    );
    let expected = sorted(&[
        "rt-a/model-a/high",
        "rt-a/model-a/medium",
        "rt-a/model-l/low",
        "rt-b/model-b/none",
        "rt-r/model-r/high",
        "rt-a/model-u/none!untiered",
    ]);
    assert_eq!(got, expected);
    let all = all_worker_cells();
    let untiered = all.iter().find(|c| c.cell.model == "model-u");
    assert!(untiered.is_some_and(|c| c.tier.is_none()));
    assert!(all.iter().all(|c| c.cell.role == TuningRole::Worker));
}

#[test]
fn e2_4_candidates_list_price() {
    let all = all_worker_cells();
    let price_of = |model: &str| -> Vec<Option<f64>> {
        all.iter()
            .filter(|c| c.cell.model == model)
            .map(|c| c.list_price)
            .collect()
    };
    assert_eq!(price_of("model-a"), [Some(6.0), Some(6.0)]);
    assert_eq!(price_of("model-l"), [Some(2.0)]);
    assert_eq!(price_of("model-r"), [Some(12.0)]);
    assert_eq!(price_of("model-b"), [None]);
}

#[test]
fn e2_4_candidates_tiers_of_cells() {
    let all = all_worker_cells();
    let tier_of = |model: &str| -> Vec<Option<Tier>> {
        all.iter()
            .filter(|c| c.cell.model == model)
            .map(|c| c.tier.clone())
            .collect()
    };
    assert_eq!(
        tier_of("model-a"),
        [Some(Tier::Working), Some(Tier::Working)]
    );
    assert_eq!(tier_of("model-b"), [Some(Tier::Working)]);
    assert_eq!(tier_of("model-l"), [Some(Tier::Light)]);
    assert_eq!(tier_of("model-r"), [Some(Tier::Top)]);
}

#[test]
fn e2_4_candidates_top_slot_band() {
    let got = candidates(
        TuningRole::Reviewer,
        Tier::Top,
        &["rt-a", "rt-b", "rt-r"],
        &[],
    );
    let expected = sorted(&[
        "rt-r/model-r/high",
        "rt-a/model-a/high",
        "rt-a/model-a/medium",
        "rt-b/model-b/none",
        "rt-a/model-u/none!untiered",
    ]);
    assert_eq!(got, expected);
}

#[test]
fn e2_4_candidates_light_slot_band() {
    let got = candidates(
        TuningRole::Worker,
        Tier::Light,
        &["rt-a", "rt-b", "rt-r"],
        &[],
    );
    let expected = sorted(&[
        "rt-a/model-a/high",
        "rt-a/model-a/medium",
        "rt-b/model-b/none",
        "rt-a/model-l/low",
        "rt-a/model-u/none!untiered",
    ]);
    assert_eq!(got, expected);
}

#[test]
fn e2_4_candidates_unbound_runtime_absent() {
    let got = candidates(TuningRole::Worker, Tier::Working, &["rt-a"], &[]);
    assert!(!got.is_empty());
    assert!(got.iter().all(|l| l.starts_with("rt-a/")));
}

#[test]
fn tu05_candidates_never_effort_cap() {
    let caps = [cap(
        "cap1",
        CapKind::NeverEffort,
        "rt-a",
        None,
        Some("medium"),
    )];
    let got = candidates(
        TuningRole::Worker,
        Tier::Working,
        &["rt-a", "rt-b", "rt-r"],
        &caps,
    );
    assert!(got.contains(&"rt-a/model-a/medium!capped:cap1".to_string()));
    assert!(got.contains(&"rt-a/model-a/high".to_string()));
}

#[test]
fn tu05_candidates_never_model_cap() {
    let caps = [cap(
        "cap2",
        CapKind::NeverModel,
        "rt-r",
        Some("model-r"),
        None,
    )];
    let got = candidates(
        TuningRole::Worker,
        Tier::Working,
        &["rt-a", "rt-b", "rt-r"],
        &caps,
    );
    assert!(got.contains(&"rt-r/model-r/high!capped:cap2".to_string()));
    assert!(got.contains(&"rt-a/model-a/high".to_string()));
}

#[test]
fn e2_4_candidates_empty_effort_list_is_one_null_effort_cell() {
    let got = candidates(
        TuningRole::Worker,
        Tier::Working,
        &["rt-a", "rt-b", "rt-r"],
        &[],
    );
    let of = |prefix: &str| got.iter().filter(|l| l.starts_with(prefix)).count();
    assert_eq!(of("rt-b/model-b/"), 1);
    assert!(got.contains(&"rt-b/model-b/none".to_string()));
    assert_eq!(of("rt-a/model-a/"), 2);
}
