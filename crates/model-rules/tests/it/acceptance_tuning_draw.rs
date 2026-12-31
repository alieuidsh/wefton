use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_feature_ports::model_choice::Tier;
use wefton_feature_ports::model_tuning::{
    AttemptCost, CellEstimate, CostBasis, DecisionKind, ReviewMeasurement, ReviewerStep,
    SeverityCounts, StepReason, StepState, TuningCell, TuningChoice, TuningPin, TuningRole,
    TuningSlot,
};
use wefton_model_rules::tuning::{
    TuningChoiceInput, beta_draw, choose_cell, decision_seed, estimate_reviewer_cell,
    tuning_defaults,
};

fn slot(role: TuningRole, tier: Tier) -> TuningSlot {
    TuningSlot {
        project_id: "p1".to_string(),
        role,
        tier,
    }
}

fn rc(rt: &str, model: &str, effort: Option<&str>) -> TuningCell {
    TuningCell {
        role: TuningRole::Reviewer,
        runtime_key: rt.to_string(),
        model: model.to_string(),
        effort: effort.map(str::to_string),
    }
}

fn r1() -> TuningCell {
    rc("rt-b", "model-b", None)
}

fn r2() -> TuningCell {
    rc("rt-r", "model-r", Some("high"))
}

fn review(passed: bool, cell: &TuningCell, k: f64, minutes: f64) -> ReviewMeasurement {
    ReviewMeasurement {
        project_id: "p1".to_string(),
        cell: cell.clone(),
        tier: Tier::Working,
        task_id: "t1".to_string(),
        artifact_id: "x1".to_string(),
        ledger_event_id: "e1".to_string(),
        admitted_choice_id: "ac1".to_string(),
        passed,
        findings: SeverityCounts {
            blocker: 0,
            major: 0,
            low: 0,
            unknown: 0,
        },
        audited: false,
        audit_event_id: None,
        escape_event_id: None,
        review_minutes: Some(minutes),
        cost: AttemptCost {
            basis: CostBasis::PoolPercent,
            channel: None,
            amount: Some(k),
            currency: Some("USD".to_string()),
            percent_used: None,
            price_revision: None,
            price_verified: None,
            reasons: Vec::new(),
        },
        observed_at: UNIX_EPOCH,
    }
}

fn estimates() -> Vec<CellEstimate> {
    let params = tuning_defaults();
    let first = r1();
    let second = r2();
    let clean: Vec<ReviewMeasurement> = (0..5).map(|_| review(true, &first, 0.10, 8.0)).collect();
    let mixed: Vec<ReviewMeasurement> = "PFPPFP"
        .chars()
        .map(|ch| review(ch == 'P', &second, 0.40, 12.0))
        .collect();
    vec![
        estimate_reviewer_cell(&first, Some(Tier::Working), &clean, &params),
        estimate_reviewer_cell(&second, Some(Tier::Top), &mixed, &params),
    ]
}

fn input() -> TuningChoiceInput {
    TuningChoiceInput {
        slot: slot(TuningRole::Reviewer, Tier::Top),
        estimates: estimates(),
        current: Some(r1()),
        results_since_change: Some(5),
        pin: None,
        batch: None,
        low_risk: false,
        explored_in_batch: false,
        review_k: None,
        review_currency: None,
        review_minutes: None,
        fix_cost: Some(0.5),
        fix_currency: Some("USD".to_string()),
        fix_minutes: Some(10.0),
        automatic: false,
        step: None,
        stronger: Some(r2()),
        escape_on_current: false,
        trigger_on_current: true,
        cooldown_on_current: false,
        stepped_over: Vec::new(),
        draws: Vec::new(),
        worker_transition_context: None,
    }
}

fn step(state: StepState, done: u32, majors: u32) -> ReviewerStep {
    ReviewerStep {
        slot: slot(TuningRole::Reviewer, Tier::Top),
        base: r1(),
        stronger: r2(),
        reason: StepReason::PassTrigger,
        state,
        opened_by: "td_1".to_string(),
        window_target: 4,
        window_done: done,
        majors_found: majors,
    }
}

fn cap(input: &mut TuningChoiceInput, cell: &TuningCell, id: &str) {
    for e in input.estimates.iter_mut().filter(|e| e.cell == *cell) {
        e.excluded = Some(format!("capped:{id}"));
    }
}

fn run(inp: &TuningChoiceInput) -> TuningChoice {
    choose_cell(inp, &tuning_defaults())
}

fn chosen_is(choice: &TuningChoice, expected: &TuningCell) -> bool {
    choice.chosen.as_ref() == Some(expected)
}

fn j_of(choice: &TuningChoice, cell: &TuningCell) -> f64 {
    let found = choice.ranked.iter().find(|e| e.cell == *cell);
    found.and_then(|e| e.j).unwrap_or(f64::NAN)
}

fn step_state(choice: &TuningChoice) -> Option<StepState> {
    choice.step.as_ref().map(|s| s.state.clone())
}

fn assert_close(actual: f64, expected: f64) {
    assert!(
        (actual - expected).abs() < 1e-4,
        "expected {expected}, got {actual}"
    );
}

#[test]
fn tu02_choose_pass_trigger_steps_up() {
    let c = run(&input());
    assert_eq!(c.kind, DecisionKind::StepUp);
    assert!(chosen_is(&c, &r2()));
    assert_eq!(c.reason, "pass_trigger");
    let Some(s) = c.step else {
        panic!("a pass trigger opens a step");
    };
    assert_eq!(s.state, StepState::Open);
    assert_eq!(s.window_target, 4);
    assert_eq!(s.window_done, 0);
    assert_eq!(s.majors_found, 0);
    assert_eq!(s.base, r1());
    assert_eq!(s.stronger, r2());
    assert_eq!(s.reason, StepReason::PassTrigger);
}

#[test]
fn tu02_choose_cooldown_blocks_trigger() {
    let mut inp = input();
    inp.cooldown_on_current = true;
    let c = run(&inp);
    assert_eq!(c.kind, DecisionKind::Keep);
    assert!(chosen_is(&c, &r1()));
    assert_eq!(c.reason, "lowest_expected_cost");
    assert_close(j_of(&c, &r1()), 0.5);
    assert_close(j_of(&c, &r2()), 1.0);
}

#[test]
fn tu02_choose_open_step_keeps_stronger() {
    let mut inp = input();
    inp.current = Some(r2());
    inp.step = Some(step(StepState::Open, 2, 0));
    let c = run(&inp);
    assert_eq!(c.kind, DecisionKind::Keep);
    assert!(chosen_is(&c, &r2()));
    assert_eq!(c.reason, "step_window_open");
}

#[test]
fn tu02_choose_clean_window_steps_down() {
    let mut inp = input();
    inp.current = Some(r2());
    inp.step = Some(step(StepState::Returned, 4, 0));
    let c = run(&inp);
    assert_eq!(c.kind, DecisionKind::StepDown);
    assert!(chosen_is(&c, &r1()));
    assert_eq!(c.reason, "window_clean");
    assert_eq!(step_state(&c), Some(StepState::Returned));
}

#[test]
fn tu02_choose_major_confirms_step() {
    let mut inp = input();
    inp.current = Some(r2());
    inp.step = Some(step(StepState::Confirmed, 2, 1));
    let c = run(&inp);
    assert_eq!(c.kind, DecisionKind::Keep);
    assert!(chosen_is(&c, &r2()));
    assert_eq!(c.reason, "window_found_major");
}

#[test]
fn tu02_choose_escape_steps_up_at_once() {
    let mut inp = input();
    inp.escape_on_current = true;
    let c = run(&inp);
    assert_eq!(c.kind, DecisionKind::StepUp);
    assert!(chosen_is(&c, &r2()));
    assert_eq!(c.reason, "escape");
    assert_eq!(step_state(&c), Some(StepState::Confirmed));
}

#[test]
fn tu02_choose_capped_stronger_returns_to_base() {
    let mut inp = input();
    inp.current = Some(r2());
    inp.step = Some(step(StepState::Open, 1, 0));
    cap(&mut inp, &r2(), "cap2");
    let c = run(&inp);
    assert_eq!(c.kind, DecisionKind::StepDown);
    assert!(chosen_is(&c, &r1()));
    assert_eq!(c.reason, "capped_step");
    assert_eq!(step_state(&c), Some(StepState::Returned));
}

#[test]
fn tu02_choose_both_capped_no_data() {
    let mut inp = input();
    inp.current = Some(r2());
    inp.step = Some(step(StepState::Open, 1, 0));
    cap(&mut inp, &r2(), "cap2");
    cap(&mut inp, &r1(), "cap3");
    let c = run(&inp);
    assert_eq!(c.kind, DecisionKind::NoData);
    assert!(c.chosen.is_none());
    assert_eq!(c.reason, "capped_step");
    assert_eq!(step_state(&c), Some(StepState::Returned));
}

#[test]
fn tu02_choose_base_capped_keeps_stronger() {
    let mut inp = input();
    inp.current = Some(r2());
    inp.step = Some(step(StepState::Returned, 4, 0));
    cap(&mut inp, &r1(), "cap3");
    let c = run(&inp);
    assert_eq!(c.kind, DecisionKind::Keep);
    assert!(chosen_is(&c, &r2()));
    assert_eq!(c.reason, "capped_step");
    assert_eq!(step_state(&c), Some(StepState::Confirmed));
}

#[test]
fn e2_3_choose_no_stronger_cell_uses_objective() {
    let mut inp = input();
    inp.stronger = None;
    let c = run(&inp);
    assert!(c.step.is_none());
    assert_eq!(c.kind, DecisionKind::Keep);
    assert!(chosen_is(&c, &r1()));
    assert_eq!(c.reason, "lowest_expected_cost");
}

#[test]
fn tu02_choose_reviewer_needs_no_draws() {
    let mut inp = input();
    inp.current = Some(r2());
    inp.results_since_change = Some(10);
    inp.trigger_on_current = false;
    inp.draws = Vec::new();
    let c = run(&inp);
    assert_eq!(c.kind, DecisionKind::Change);
    assert!(chosen_is(&c, &r1()));
    assert_eq!(c.reason, "lowest_expected_cost");
}

#[test]
fn e2_3_choose_stepped_over_cell_skipped() {
    let mut inp = input();
    inp.current = Some(r2());
    inp.results_since_change = Some(10);
    inp.trigger_on_current = false;
    inp.stepped_over = vec![r1()];
    let c = run(&inp);
    assert_eq!(c.kind, DecisionKind::Keep);
    assert!(chosen_is(&c, &r2()));
}

#[test]
fn tu04_choose_pin_turns_off_reviewer_steps() {
    let mut inp = input();
    inp.pin = Some(TuningPin {
        slot: slot(TuningRole::Reviewer, Tier::Top),
        cell: r1(),
        actor: "human:H".to_string(),
        changed_at: UNIX_EPOCH,
        event_id: "pin1".to_string(),
        scope: String::new(),
        agent_id: None,
        task_class: None,
        model: None,
        effort: None,
        reason: String::new(),
        expires_at: None,
    });
    let c = run(&inp);
    assert_eq!(c.kind, DecisionKind::Pinned);
    assert!(chosen_is(&c, &r1()));
    assert_eq!(c.reason, "pinned");
    assert!(c.step.is_none());
}

#[test]
fn e2_2_beta_draw_is_deterministic() {
    let first = beta_draw(8.4664, 1.0, 5433760758804952582, 0);
    let second = beta_draw(8.4664, 1.0, 5433760758804952582, 0);
    assert_eq!(first.to_bits(), second.to_bits());
}

#[test]
fn e2_2_beta_draw_is_in_open_unit_interval() {
    for (alpha, beta) in [(1.0, 1.0), (0.5, 0.5), (8.4664, 1.0), (1.0, 8.0)] {
        for stream in 0..200 {
            let value = beta_draw(alpha, beta, 7, stream);
            assert!(value.is_finite(), "({alpha}, {beta}) stream {stream}");
            assert!(
                value > 0.0 && value < 1.0,
                "({alpha}, {beta}) stream {stream}: {value}"
            );
        }
    }
}

#[test]
fn e2_2_beta_draw_streams_differ() {
    assert_ne!(
        beta_draw(1.0, 1.0, 7, 0).to_bits(),
        beta_draw(1.0, 1.0, 7, 1).to_bits()
    );
    assert_ne!(
        beta_draw(1.0, 1.0, 7, 0).to_bits(),
        beta_draw(1.0, 1.0, 8, 0).to_bits()
    );
}

#[test]
fn e2_2_beta_draw_mean_matches_beta() {
    let mean = |alpha: f64, beta: f64, seed: u64| -> f64 {
        let sum: f64 = (0..2000).map(|s| beta_draw(alpha, beta, seed, s)).sum();
        sum / 2000.0
    };
    assert!((mean(8.4664, 1.0, 42) - 0.8944).abs() < 0.02);
    assert!((mean(1.0, 1.0, 42) - 0.5).abs() < 0.03);
}

fn frozen() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_794_225_600)
}

fn worker_slot() -> TuningSlot {
    slot(TuningRole::Worker, Tier::Working)
}

#[test]
fn e2_2_decision_seed_known_answer() {
    let seed = decision_seed("p1", &worker_slot(), None, 0, frozen());
    assert_eq!(seed, 5433760758804952582);
}

#[test]
fn e2_2_decision_seed_batch_changes_seed() {
    let seed = decision_seed("p1", &worker_slot(), Some("b1"), 0, frozen());
    assert_eq!(seed, 18114648885219930537);
}

#[test]
fn e2_2_decision_seed_revision_changes_seed() {
    let seed = decision_seed("p1", &worker_slot(), None, 1, frozen());
    assert_eq!(seed, 9565411131912627367);
}

#[test]
fn e2_2_decision_seed_millisecond_changes_seed() {
    let later = frozen() + Duration::from_millis(1);
    let seed = decision_seed("p1", &worker_slot(), None, 0, later);
    assert_eq!(seed, 10560353260991374851);
}

#[test]
fn e2_2_decision_seed_reviewer_slot() {
    let top = slot(TuningRole::Reviewer, Tier::Top);
    let seed = decision_seed("p1", &top, None, 0, frozen());
    assert_eq!(seed, 11876898676004084281);
}

#[test]
fn e2_2_decision_seed_pre_epoch_time() {
    let before = UNIX_EPOCH - Duration::from_secs(1);
    let seed = decision_seed("p1", &worker_slot(), None, 0, before);
    assert_eq!(seed, 8_352_606_733_069_463_301);
}

#[test]
fn e2_2_beta_draw_known_answer() {
    assert_eq!(
        beta_draw(2.0, 3.0, 42, 0).to_bits(),
        4_599_022_557_125_415_634
    );
}

#[test]
fn e2_2_beta_draw_mean_variance_match_beta() {
    for (alpha, beta) in [(2.0, 3.0), (0.5, 2.0)] {
        let values: Vec<f64> = (0..2000)
            .map(|s| beta_draw(alpha, beta, 12345, s))
            .collect();
        assert!(values.iter().all(|v| v.is_finite() && *v > 0.0 && *v < 1.0));
        let mean = values.iter().sum::<f64>() / values.len() as f64;
        let variance =
            values.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / values.len() as f64;
        let sum = alpha + beta;
        let expected_variance = alpha * beta / (sum * sum * (sum + 1.0));
        assert!(
            (mean - alpha / sum).abs() < 0.02,
            "({alpha}, {beta}) mean {mean}"
        );
        assert!(
            (variance - expected_variance).abs() < 0.01,
            "({alpha}, {beta}) variance {variance}"
        );
    }
}

#[test]
fn e2_5_decision_seed_empty_project_id() {
    let seed = decision_seed("", &worker_slot(), None, 0, frozen());
    assert_eq!(seed, 11770305256345635260);
}

#[test]
fn e2_5_decision_seed_whitespace_project_id() {
    let seed = decision_seed(" ", &worker_slot(), None, 0, frozen());
    assert_eq!(seed, 17224410630207012867);
}

#[test]
fn e2_5_decision_seed_non_ascii_project_id() {
    let seed = decision_seed("\u{e9}", &worker_slot(), None, 0, frozen());
    assert_eq!(seed, 9553386641540783570);
}

#[test]
fn e2_5_decision_seed_empty_batch_differs_from_absent() {
    let seed = decision_seed("p1", &worker_slot(), Some(""), 0, frozen());
    assert_eq!(seed, 2194346524091661765);
}

#[test]
fn e2_5_decision_seed_absent_batch_is_null() {
    let seed = decision_seed("p1", &worker_slot(), None, 0, frozen());
    assert_eq!(seed, 5433760758804952582);
}

#[test]
fn e2_5_decision_seed_non_ascii_batch() {
    let seed = decision_seed("p1", &worker_slot(), Some("\u{e9}"), 0, frozen());
    assert_eq!(seed, 2194817228510469197);
}

#[test]
fn e2_5_decision_seed_whitespace_batch() {
    let seed = decision_seed("p1", &worker_slot(), Some(" "), 0, frozen());
    assert_eq!(seed, 9_359_384_535_052_446_302);
}

#[test]
fn e2_5_decision_seed_zero_revision() {
    let zero = decision_seed("p1", &worker_slot(), None, 0, frozen());
    let one = decision_seed("p1", &worker_slot(), None, 1, frozen());
    assert_eq!(zero, 5433760758804952582);
    assert_ne!(zero, one);
}

#[test]
fn e2_5_beta_draw_zero_seed_is_valid_and_repeatable() {
    let first = beta_draw(1.0, 1.0, 0, 0);
    let second = beta_draw(1.0, 1.0, 0, 0);
    assert!(first > 0.0 && first < 1.0);
    assert_eq!(first.to_bits(), second.to_bits());
}

#[test]
fn e2_5_beta_draw_zero_stream_is_valid_and_repeatable() {
    let first = beta_draw(2.0, 3.0, 7, 0);
    let second = beta_draw(2.0, 3.0, 7, 0);
    assert!(first > 0.0 && first < 1.0);
    assert_eq!(first.to_bits(), second.to_bits());
}

#[test]
fn e2_5_beta_draw_zero_shape_is_nan() {
    assert!(beta_draw(0.0, 1.0, 7, 0).is_nan());
    assert!(beta_draw(1.0, 0.0, 7, 0).is_nan());
}

#[test]
fn e2_5_beta_draw_negative_shape_is_nan() {
    assert!(beta_draw(-1.0, 1.0, 7, 0).is_nan());
    assert!(beta_draw(1.0, -1.0, 7, 0).is_nan());
}
