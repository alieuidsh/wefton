use std::time::SystemTime;
use wefton_feature_ports::model_choice::{BillingChannel, TaskType, Tier};
use wefton_feature_ports::model_tuning::{
    AttemptCost, CellEstimate, CostBasis, DecisionKind, DispatchMeasurement, SeverityCounts,
    TuningCell, TuningChoice, TuningParameters, TuningRole, TuningSlot,
};

use wefton_model_rules::tuning::{
    TuningChoiceInput, audit_due, choose_cell, estimate_worker_cell, pass_trigger, tuning_defaults,
};

fn wc(rt: &str, model: &str, effort: Option<&str>) -> TuningCell {
    TuningCell {
        role: TuningRole::Worker,
        runtime_key: rt.to_string(),
        model: model.to_string(),
        effort: effort.map(str::to_string),
    }
}

fn fx(name: char) -> TuningCell {
    match name {
        'A' => wc("rt-a", "model-a", Some("high")),
        'B' => wc("rt-a", "model-a", Some("medium")),
        'L' => wc("rt-a", "model-l", Some("low")),
        'M' => wc("rt-b", "model-b", None),
        'T' => wc("rt-r", "model-r", Some("high")),
        _ => wc("rt-a", "model-u", None),
    }
}

fn cost(known: Option<(f64, &str)>) -> AttemptCost {
    AttemptCost {
        basis: if known.is_some() {
            CostBasis::TokenPrice
        } else {
            CostBasis::Unknown
        },
        channel: Some(BillingChannel::Api),
        amount: known.map(|k| k.0),
        currency: known.map(|k| k.1.to_string()),
        percent_used: None,
        price_revision: None,
        price_verified: None,
        reasons: Vec::new(),
    }
}

fn series(pattern: &str, k: Option<(f64, &str)>, minutes: Option<f64>) -> Vec<DispatchMeasurement> {
    pattern
        .chars()
        .map(|ch| DispatchMeasurement {
            project_id: "p1".to_string(),
            cell: fx('A'),
            tier: Tier::Working,
            task_type: TaskType::Implementation,
            task_id: "t1".to_string(),
            ledger_event_id: "e1".to_string(),
            admitted_choice_id: "ac1".to_string(),
            run_id: None,
            batch: None,
            first_round_pass: ch == 'P',
            fix_rounds: Some(u32::from(ch != 'P')),
            escalated: false,
            findings: SeverityCounts {
                blocker: 0,
                major: u32::from(ch != 'P'),
                low: 0,
                unknown: 0,
            },
            turn_minutes: minutes,
            cost: cost(k),
            observed_at: SystemTime::UNIX_EPOCH,
        })
        .collect()
}

type Fixture<'a> = (&'a str, Option<(f64, &'a str)>, Option<f64>);

fn ests(fixtures: [Fixture; 5], params: &TuningParameters) -> Vec<CellEstimate> {
    let tiers = [
        Tier::Working,
        Tier::Working,
        Tier::Light,
        Tier::Working,
        Tier::Top,
    ];
    let prices = [Some(6.0), Some(6.0), Some(2.0), None, Some(12.0)];
    let mut out = Vec::new();
    for (i, name) in ['A', 'B', 'L', 'M', 'T'].into_iter().enumerate() {
        let (pattern, k, minutes) = fixtures[i];
        let results = series(pattern, k, minutes);
        let tier = Some(tiers[i].clone());
        let mut e = estimate_worker_cell(&fx(name), tier, &results, 1.0, params);
        e.list_price = prices[i];
        out.push(e);
    }
    let mut untiered = estimate_worker_cell(&fx('U'), None, &[], 1.0, params);
    untiered.excluded = Some("untiered".to_string());
    out.push(untiered);
    out
}

const NONE: Fixture = ("", None, None);

fn tu01(params: &TuningParameters) -> Vec<CellEstimate> {
    let a: Fixture = ("PPPPPPPPPP", Some((1.0, "USD")), Some(30.0));
    let b: Fixture = ("PPPPFPPPPP", Some((0.5, "USD")), Some(20.0));
    ests([a, b, NONE, NONE, NONE], params)
}

fn input(estimates: Vec<CellEstimate>) -> TuningChoiceInput {
    TuningChoiceInput {
        slot: TuningSlot {
            project_id: "p1".to_string(),
            role: TuningRole::Worker,
            tier: Tier::Working,
        },
        estimates,
        current: Some(fx('A')),
        results_since_change: Some(10),
        pin: None,
        batch: Some("b0".to_string()),
        low_risk: false,
        explored_in_batch: false,
        review_k: Some(0.2),
        review_currency: Some("USD".to_string()),
        review_minutes: Some(10.0),
        fix_cost: None,
        fix_currency: None,
        fix_minutes: None,
        automatic: false,
        step: None,
        stronger: None,
        escape_on_current: false,
        trigger_on_current: false,
        cooldown_on_current: false,
        stepped_over: Vec::new(),
        draws: Vec::new(),
        worker_transition_context: None,
    }
}

fn p_of(estimates: &[CellEstimate], name: char) -> f64 {
    let target = fx(name);
    let found = estimates.iter().find(|e| e.cell == target);
    found.map_or(f64::NAN, |e| e.p_mean)
}

fn draws(estimates: &[CellEstimate], names: &str) -> Vec<f64> {
    names.chars().map(|n| p_of(estimates, n)).collect()
}

fn tag(cell: &TuningCell) -> char {
    match (cell.model.as_str(), cell.effort.as_deref()) {
        ("model-a", Some("high")) => 'A',
        ("model-a", Some("medium")) => 'B',
        ("model-l", _) => 'L',
        ("model-b", _) => 'M',
        ("model-r", _) => 'T',
        ("model-u", _) => 'U',
        _ => '?',
    }
}

fn chosen(choice: &TuningChoice) -> Option<char> {
    choice.chosen.as_ref().map(tag)
}

fn run(inp: &TuningChoiceInput) -> TuningChoice {
    choose_cell(inp, &tuning_defaults())
}

fn tu01_input(batch: Option<&str>, low_risk: bool) -> TuningChoiceInput {
    let e = tu01(&tuning_defaults());
    let draws = draws(&e, "AB");
    let mut inp = input(e);
    inp.batch = batch.map(str::to_string);
    inp.low_risk = low_risk;
    inp.draws = draws;
    inp
}

#[test]
fn tu06_choose_explore_new_cell() {
    let c = run(&tu01_input(Some("b1"), true));
    assert_eq!(c.kind, DecisionKind::Explore);
    assert_eq!(chosen(&c), Some('L'));
    assert_eq!(c.reason, "explore");
}

#[test]
fn tu06_choose_explore_tiebreak_price_unknown_last() {
    let params = tuning_defaults();
    let a: Fixture = ("PPPPPPPPPP", Some((1.0, "USD")), Some(30.0));
    let b: Fixture = ("PPPPFPPPPP", Some((0.5, "USD")), Some(20.0));
    let l: Fixture = ("PPP", Some((0.3, "USD")), Some(10.0));
    let mut inp = input(ests([a, b, l, NONE, NONE], &params));
    inp.batch = Some("b1".to_string());
    inp.low_risk = true;
    let c = choose_cell(&inp, &params);
    assert_eq!(c.kind, DecisionKind::Explore);
    assert_eq!(chosen(&c), Some('T'));
}

#[test]
fn tu06_choose_explore_fewest_results_first() {
    let params = tuning_defaults();
    let a: Fixture = ("PPPPPPPPPP", Some((1.0, "USD")), Some(30.0));
    let b: Fixture = ("PPPPFPPPPP", Some((0.5, "USD")), Some(20.0));
    let l: Fixture = ("P", Some((0.3, "USD")), Some(10.0));
    let mut inp = input(ests([a, b, l, NONE, NONE], &params));
    inp.batch = Some("b1".to_string());
    inp.low_risk = true;
    let c = choose_cell(&inp, &params);
    assert_eq!(c.kind, DecisionKind::Explore);
    assert_eq!(chosen(&c), Some('T'));
}

#[test]
fn tu06_choose_explore_once_per_batch() {
    let mut inp = tu01_input(Some("b1"), true);
    inp.explored_in_batch = true;
    let c = run(&inp);
    assert_eq!(c.kind, DecisionKind::Change);
    assert_eq!(chosen(&c), Some('B'));
}

#[test]
fn tu06_choose_pending_change_holds() {
    let mut inp = tu01_input(Some("b2"), false);
    inp.current = Some(fx('B'));
    inp.results_since_change = Some(0);
    let c = run(&inp);
    assert_eq!(c.kind, DecisionKind::Keep);
    assert_eq!(chosen(&c), Some('B'));
    assert_eq!(c.reason, "change_pending");
}

#[test]
fn e2_2_choose_pending_threshold_is_min_results() {
    let mut inp = tu01_input(Some("b2"), false);
    inp.current = Some(fx('B'));
    inp.results_since_change = Some(2);
    let pending = run(&inp);
    assert_eq!(pending.kind, DecisionKind::Keep);
    assert_eq!(pending.reason, "change_pending");
    inp.results_since_change = Some(3);
    let settled = run(&inp);
    assert_eq!(settled.reason, "lowest_expected_cost");
    assert_eq!(settled.kind, DecisionKind::Keep);
    assert_eq!(chosen(&settled), Some('B'));
}

#[test]
fn tu06_choose_explore_beats_pending_hold() {
    let mut inp = tu01_input(Some("b2"), true);
    inp.current = Some(fx('B'));
    inp.results_since_change = Some(0);
    let c = run(&inp);
    assert_eq!(c.kind, DecisionKind::Explore);
    assert_eq!(chosen(&c), Some('L'));
    assert!(inp.current.as_ref().is_some_and(|cur| tag(cur) == 'B'));
}

#[test]
fn tu06_choose_automatic_never_explores() {
    let mut inp = tu01_input(Some("b2"), true);
    inp.current = Some(fx('B'));
    inp.results_since_change = Some(0);
    inp.automatic = true;
    let c = run(&inp);
    assert_eq!(c.kind, DecisionKind::Keep);
    assert_eq!(chosen(&c), Some('B'));
    assert_eq!(c.reason, "change_pending");
}

#[test]
fn tu06_choose_no_explore_without_low_risk() {
    let c = run(&tu01_input(Some("b1"), false));
    assert_ne!(c.kind, DecisionKind::Explore);
    assert_eq!(c.kind, DecisionKind::Change);
    assert_eq!(chosen(&c), Some('B'));
}

#[test]
fn e2_5_pass_trigger_empty_list_false() {
    assert!(!pass_trigger(&[], &tuning_defaults()));
}

#[test]
fn e2_5_pass_trigger_repeated_values_counted_each() {
    assert!(!pass_trigger(
        &[true, true, true, true, false, false],
        &tuning_defaults()
    ));
    assert!(pass_trigger(
        &[true, true, true, true, true, false],
        &tuning_defaults()
    ));
}

#[test]
fn e2_5_audit_due_zero_ordinal_never_due() {
    assert!(!audit_due(true, 0, false, &tuning_defaults()));
}
