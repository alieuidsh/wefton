use std::time::SystemTime;
use wefton_feature_ports::model_choice::{BillingChannel, TaskType, Tier};
use wefton_feature_ports::model_tuning::{
    AttemptCost, CellEstimate, CostBasis, DecisionKind, DispatchMeasurement, ObjectiveMode,
    SeverityCounts, TuningCell, TuningChoice, TuningParameters, TuningPin, TuningRole, TuningSlot,
};
use wefton_model_rules::tuning::{
    TuningChoiceInput, choose_cell, estimate_worker_cell, tuning_defaults,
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

fn close(actual: Option<f64>, expected: f64) -> bool {
    actual.is_some_and(|value| (value - expected).abs() < 1e-4)
}

fn unset(e: &CellEstimate) -> bool {
    e.e.is_none() && e.t.is_none() && e.j.is_none()
}

fn pin_on_a() -> TuningPin {
    TuningPin {
        slot: TuningSlot {
            project_id: "p1".to_string(),
            role: TuningRole::Worker,
            tier: Tier::Working,
        },
        cell: fx('A'),
        actor: "human:H".to_string(),
        changed_at: SystemTime::UNIX_EPOCH,
        event_id: "pin1".to_string(),
        scope: String::new(),
        agent_id: None,
        task_class: None,
        model: None,
        effort: None,
        reason: String::new(),
        expires_at: None,
    }
}

fn order(choice: &TuningChoice) -> String {
    choice.ranked.iter().map(|e| tag(&e.cell)).collect()
}

fn ranked_of(choice: &TuningChoice, name: char) -> &CellEstimate {
    let target = fx(name);
    match choice.ranked.iter().find(|e| e.cell == target) {
        Some(e) => e,
        None => panic!("cell {name} is not ranked"),
    }
}

#[test]
fn tu01_choose_changes_to_cheaper_cell() {
    let params = tuning_defaults();
    let e = tu01(&params);
    let mut inp = input(e.clone());
    inp.draws = draws(&e, "AB");
    let c = choose_cell(&inp, &params);
    assert_eq!(c.kind, DecisionKind::Change);
    assert_eq!(chosen(&c), Some('B'));
    assert_eq!(c.mode, ObjectiveMode::Money);
    assert_eq!(c.reason, "lowest_expected_cost");
}

#[test]
fn tu01_choose_ranked_values() {
    let params = tuning_defaults();
    let e = tu01(&params);
    let mut inp = input(e.clone());
    inp.draws = draws(&e, "AB");
    let c = choose_cell(&inp, &params);
    let b = ranked_of(&c, 'B');
    assert!(close(b.e, 0.8262));
    assert!(close(b.t, 35.41));
    assert!(close(b.j, 2.5967));
    assert!(b.meets_floor);
    let a = ranked_of(&c, 'A');
    assert!(close(a.e, 1.3268));
    assert!(close(a.t, 44.2255));
    assert!(close(a.j, 3.538));
    assert!(a.meets_floor);
}

#[test]
fn tu01_choose_ranked_order() {
    let params = tuning_defaults();
    let e = tu01(&params);
    let mut inp = input(e.clone());
    inp.draws = draws(&e, "AB");
    assert_eq!(order(&choose_cell(&inp, &params)), "BALMTU");
}

#[test]
fn tu01_choose_zero_result_cells_have_null_objective() {
    let params = tuning_defaults();
    let e = tu01(&params);
    let mut inp = input(e.clone());
    inp.draws = draws(&e, "AB");
    let c = choose_cell(&inp, &params);
    for name in ['L', 'M', 'T'] {
        let cell = ranked_of(&c, name);
        assert_eq!(cell.results, 0);
        assert_eq!(cell.p_mean, 0.5);
        assert!(unset(cell));
        assert!(!cell.meets_floor);
    }
}

#[test]
fn e2_2_choose_min_results_boundary() {
    let params = tuning_defaults();
    let a: Fixture = ("PP", Some((1.0, "USD")), Some(30.0));
    let b: Fixture = ("PPP", Some((0.5, "USD")), Some(20.0));
    let e = ests([a, b, NONE, NONE, NONE], &params);
    assert!(e[0].meets_floor && e[1].meets_floor);
    let mut inp = input(e.clone());
    inp.draws = draws(&e, "B");
    let c = choose_cell(&inp, &params);
    assert_eq!(chosen(&c), Some('B'));
    assert!(unset(ranked_of(&c, 'A')));
    let eligible = ranked_of(&c, 'B');
    assert!(eligible.e.is_some() && eligible.t.is_some() && eligible.j.is_some());
}

#[test]
fn tu03_choose_minutes_mode_unknown_cost() {
    let params = tuning_defaults();
    let a: Fixture = ("PPPPPPPPPP", Some((1.0, "USD")), Some(30.0));
    let m: Fixture = ("PPPPPPPPPP", None, Some(15.0));
    let e = ests([a, NONE, NONE, m, NONE], &params);
    let mut inp = input(e.clone());
    inp.draws = draws(&e, "AM");
    let c = choose_cell(&inp, &params);
    assert_eq!(c.mode, ObjectiveMode::Minutes);
    assert_eq!(c.kind, DecisionKind::Change);
    assert_eq!(chosen(&c), Some('M'));
    assert_eq!(c.reason, "lowest_expected_cost");
    let m = ranked_of(&c, 'M');
    assert!(m.e.is_none());
    assert!(close(m.t, 27.6409));
    assert!(close(m.j, 27.6409));
    let a = ranked_of(&c, 'A');
    assert!(a.e.is_none());
    assert!(close(a.t, 44.2255));
    assert!(close(a.j, 44.2255));
}

#[test]
fn tu03_choose_unknown_minutes_cell_is_ineligible() {
    let params = tuning_defaults();
    let a: Fixture = ("PPPPPPPPPP", Some((1.0, "USD")), Some(30.0));
    let m: Fixture = ("PPPPPPPPPP", None, None);
    let e = ests([a, NONE, NONE, m, NONE], &params);
    let mut inp = input(e.clone());
    inp.draws = draws(&e, "A");
    let c = choose_cell(&inp, &params);
    assert_eq!(c.kind, DecisionKind::Keep);
    assert_eq!(chosen(&c), Some('A'));
    assert_eq!(c.reason, "lowest_expected_cost");
    assert_eq!(order(&c), "ABLMTU");
    assert!(close(ranked_of(&c, 'A').j, 44.2255));
    assert!(ranked_of(&c, 'M').j.is_none());
}

#[test]
fn tu03_choose_no_data_when_minutes_unknown() {
    let params = tuning_defaults();
    let a: Fixture = ("PPPPPPPPPP", Some((1.0, "USD")), None);
    let m: Fixture = ("PPPPPPPPPP", None, None);
    let e = ests([a, NONE, NONE, m, NONE], &params);
    assert!(e[0].meets_floor && e[3].meets_floor);
    let mut inp = input(e.clone());
    inp.draws = draws(&e, "AM");
    let c = choose_cell(&inp, &params);
    assert_eq!(c.kind, DecisionKind::NoData);
    assert!(c.chosen.is_none());
    assert_eq!(c.reason, "minutes_unknown");
}

#[test]
fn tu04_choose_pin_wins() {
    let params = tuning_defaults();
    let e = tu01(&params);
    let mut inp = input(e.clone());
    inp.draws = draws(&e, "AB");
    inp.pin = Some(pin_on_a());
    inp.low_risk = true;
    let c = choose_cell(&inp, &params);
    assert_eq!(c.kind, DecisionKind::Pinned);
    assert_eq!(chosen(&c), Some('A'));
    assert_eq!(c.reason, "pinned");
    assert!(order(&c).starts_with("BA"));
    assert!(close(ranked_of(&c, 'B').j, 2.5967));
    assert!(close(ranked_of(&c, 'A').j, 3.538));
}

#[test]
fn tu05_choose_capped_cell_excluded() {
    let params = tuning_defaults();
    let mut e = tu01(&params);
    e[1].excluded = Some("capped:cap1".to_string());
    let mut inp = input(e.clone());
    inp.draws = draws(&e, "A");
    let c = choose_cell(&inp, &params);
    assert_eq!(c.kind, DecisionKind::Keep);
    assert_eq!(chosen(&c), Some('A'));
    assert_eq!(c.reason, "lowest_expected_cost");
    assert_eq!(order(&c), "ALMTBU");
}

#[test]
fn tu07_choose_below_floor_cell_ineligible() {
    let params = tuning_defaults();
    let a: Fixture = ("PPPPPPPPPPPPPPFFFFFF", Some((0.5, "USD")), Some(20.0));
    let b: Fixture = ("PPFPPPFPPP", Some((0.8, "USD")), Some(25.0));
    let e = ests([a, b, NONE, NONE, NONE], &params);
    let mut inp = input(e.clone());
    inp.draws = draws(&e, "B");
    let c = choose_cell(&inp, &params);
    assert_eq!(c.kind, DecisionKind::Change);
    assert_eq!(chosen(&c), Some('B'));
    assert_eq!(c.reason, "lowest_expected_cost");
    assert!(order(&c).starts_with("BA"));
    let a = ranked_of(&c, 'A');
    assert!(!a.meets_floor);
    assert!(close(a.e, 1.0225));
    assert!(close(a.j, 3.2135));
}

#[test]
fn tu07_choose_no_decay_keeps_cheapest() {
    let mut params = tuning_defaults();
    params.half_life_results = 1e12;
    let a: Fixture = ("PPPPPPPPPPPPPPFFFFFF", Some((0.5, "USD")), Some(20.0));
    let b: Fixture = ("PPFPPPFPPP", Some((0.8, "USD")), Some(25.0));
    let e = ests([a, b, NONE, NONE, NONE], &params);
    let mut inp = input(e.clone());
    inp.draws = draws(&e, "AB");
    let c = choose_cell(&inp, &params);
    assert_eq!(c.kind, DecisionKind::Keep);
    assert_eq!(chosen(&c), Some('A'));
    let a = ranked_of(&c, 'A');
    assert!(close(a.e, 0.9227));
    assert!(close(a.j, 2.9));
    let b = ranked_of(&c, 'B');
    assert!(close(b.e, 1.25));
    assert!(close(b.j, 3.4375));
}

#[test]
fn tu13_choose_failing_worker_steps_up_a_tier() {
    let params = tuning_defaults();
    let b: Fixture = ("PFFPFFPFPF", Some((0.5, "USD")), Some(20.0));
    let t: Fixture = ("PPPP", Some((2.0, "USD")), Some(25.0));
    let e = ests([NONE, b, NONE, NONE, t], &params);
    let mut inp = input(e.clone());
    inp.current = Some(fx('B'));
    inp.draws = draws(&e, "T");
    let c = choose_cell(&inp, &params);
    assert_eq!(c.kind, DecisionKind::Change);
    assert_eq!(chosen(&c), Some('T'));
    assert_eq!(c.reason, "lowest_expected_cost");
    let t = ranked_of(&c, 'T');
    assert!(close(t.e, 2.5917));
    assert!(close(t.j, 4.6534));
}

#[test]
fn tu13_choose_below_floor_picks_best_p() {
    let params = tuning_defaults();
    let b: Fixture = ("PFFPFFPFPF", Some((0.5, "USD")), Some(20.0));
    let e = ests([NONE, b, NONE, NONE, NONE], &params);
    assert!(!e[1].meets_floor);
    let mut inp = input(e);
    inp.current = Some(fx('B'));
    let c = choose_cell(&inp, &params);
    assert_eq!(c.kind, DecisionKind::BelowFloor);
    assert_eq!(chosen(&c), Some('B'));
    assert_eq!(c.reason, "below_floor");
}

#[test]
fn e2_2_choose_no_candidate_has_enough_results() {
    let params = tuning_defaults();
    let a: Fixture = ("P", Some((1.0, "USD")), Some(30.0));
    let e = ests([a, NONE, NONE, NONE, NONE], &params);
    let c = choose_cell(&input(e), &params);
    assert_eq!(c.kind, DecisionKind::NoData);
    assert!(c.chosen.is_none());
    assert_eq!(c.reason, "no_data");
}

#[test]
fn e2_2_choose_missing_draw_is_no_data() {
    let params = tuning_defaults();
    let e = tu01(&params);
    let mut inp = input(e.clone());
    inp.draws = draws(&e, "A");
    let c = choose_cell(&inp, &params);
    assert_eq!(c.kind, DecisionKind::NoData);
    assert!(c.chosen.is_none());
    assert_eq!(c.reason, "no_data");
}

#[test]
fn e2_2_choose_nonfinite_draw_counts_missing() {
    let params = tuning_defaults();
    let e = tu01(&params);
    for first in [f64::NAN, 1.5] {
        let mut inp = input(e.clone());
        inp.draws = vec![first, 0.8];
        let c = choose_cell(&inp, &params);
        assert_eq!(c.kind, DecisionKind::NoData, "draw {first}");
        assert!(c.chosen.is_none());
        assert_eq!(c.reason, "no_data");
    }
}

#[test]
fn e2_2_choose_extra_draws_ignored() {
    let params = tuning_defaults();
    let a: Fixture = ("PPPPPPPPPP", Some((1.0, "USD")), Some(30.0));
    let e = ests([a, NONE, NONE, NONE, NONE], &params);
    let p = p_of(&e, 'A');
    let mut exact = input(e.clone());
    exact.draws = vec![p];
    let mut extra = input(e);
    extra.draws = vec![p, 0.1, 0.2];
    let (one, many) = (choose_cell(&exact, &params), choose_cell(&extra, &params));
    assert_eq!(one.kind, DecisionKind::Keep);
    assert_eq!(chosen(&one), Some('A'));
    assert_eq!(many.kind, one.kind);
    assert_eq!(chosen(&many), chosen(&one));
}

#[test]
fn e2_2_choose_mixed_currency_is_minutes_mode() {
    let params = tuning_defaults();
    let a: Fixture = ("PPPPPPPPPP", Some((1.0, "USD")), Some(30.0));
    let b: Fixture = ("PPPPFPPPPP", Some((0.5, "EUR")), Some(20.0));
    let e = ests([a, b, NONE, NONE, NONE], &params);
    let mut inp = input(e.clone());
    inp.draws = draws(&e, "AB");
    let c = choose_cell(&inp, &params);
    assert_eq!(c.mode, ObjectiveMode::Minutes);
    assert!(c.ranked.iter().all(|cell| cell.e.is_none()));
}

#[test]
fn e2_2_choose_unknown_review_cost_is_minutes_mode() {
    let params = tuning_defaults();
    let e = tu01(&params);
    let mut inp = input(e.clone());
    inp.review_k = None;
    inp.draws = draws(&e, "AB");
    assert_eq!(choose_cell(&inp, &params).mode, ObjectiveMode::Minutes);
}

#[test]
fn e2_2_choose_unknown_review_minutes_counts_zero() {
    let params = tuning_defaults();
    let e = tu01(&params);
    let mut inp = input(e.clone());
    inp.review_minutes = None;
    inp.draws = draws(&e, "AB");
    let c = choose_cell(&inp, &params);
    for name in ['A', 'B'] {
        let cell = ranked_of(&c, name);
        let expected = cell.minutes.unwrap_or(f64::NAN) * (1.0 + (1.0 - cell.p_mean) * cell.r);
        assert!(close(cell.t, expected));
    }
    assert!(
        c.ranked
            .iter()
            .all(|cell| { cell.reasons.iter().any(|r| r == "review_minutes_unknown") })
    );
}
