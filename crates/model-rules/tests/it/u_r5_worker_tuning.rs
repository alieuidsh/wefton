use std::time::UNIX_EPOCH;
use wefton_feature_ports::model_choice::Tier;
use wefton_feature_ports::model_tuning::{
    CellEstimate, CostBasis, DecisionKind, TuningCell, TuningPin, TuningRole, TuningSlot,
};
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_model_rules::tuning::{TuningChoiceInput, choose_cell, tuning_defaults};

fn cell(effort: &str) -> TuningCell {
    TuningCell {
        role: TuningRole::Worker,
        runtime_key: "m1".to_string(),
        model: "mid".to_string(),
        effort: Some(effort.to_string()),
    }
}

fn object(entries: Vec<(&str, JsonValue)>) -> JsonValue {
    JsonValue::Object(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn number(n: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(n))
}

fn text(s: &str) -> JsonValue {
    JsonValue::String(s.to_string())
}

fn cell_json(effort: &str) -> JsonValue {
    object(vec![
        ("role", text("worker")),
        ("runtime_key", text("m1")),
        ("model", text("mid")),
        ("effort", text(effort)),
    ])
}

fn context(verdicts: &str) -> JsonValue {
    let results = verdicts
        .chars()
        .enumerate()
        .map(|(i, v)| {
            object(vec![
                ("event_id", text(&i.to_string())),
                ("verdict", text(&v.to_string())),
            ])
        })
        .collect();
    object(vec![
        ("version", number(1)),
        ("window", number(6)),
        ("pass_percent", number(90)),
        ("fail_percent", number(50)),
        ("results", JsonValue::Array(results)),
        ("down_targets", JsonValue::Array(vec![cell_json("low")])),
        ("up_targets", JsonValue::Array(vec![cell_json("high")])),
        ("settings_revision", number(1)),
    ])
}

fn estimate(effort: &str, minutes: f64) -> CellEstimate {
    CellEstimate {
        cell: cell(effort),
        tier: Some(Tier::Mid),
        results: 6,
        decayed_pass: 0.0,
        decayed_fail: 0.0,
        p_mean: 0.8,
        r: 0.0,
        k: None,
        currency: None,
        cost_basis: CostBasis::Unknown,
        shadow_price: None,
        minutes: Some(minutes),
        list_price: None,
        escape_rate: None,
        e: None,
        t: None,
        j: None,
        meets_floor: true,
        excluded: None,
        reasons: Vec::new(),
    }
}

fn input(verdicts: &str) -> TuningChoiceInput {
    TuningChoiceInput {
        slot: TuningSlot {
            project_id: "p".to_string(),
            role: TuningRole::Worker,
            tier: Tier::Mid,
        },
        estimates: vec![
            estimate("medium", 1.0),
            estimate("low", 2.0),
            estimate("high", 3.0),
        ],
        current: Some(cell("medium")),
        results_since_change: Some(6),
        pin: None,
        batch: None,
        low_risk: false,
        explored_in_batch: false,
        review_k: None,
        review_currency: None,
        review_minutes: Some(0.0),
        fix_cost: None,
        fix_currency: None,
        fix_minutes: None,
        automatic: true,
        step: None,
        stronger: None,
        escape_on_current: false,
        trigger_on_current: false,
        cooldown_on_current: false,
        stepped_over: Vec::new(),
        draws: vec![0.8; 3],
        worker_transition_context: Some(context(verdicts)),
    }
}

fn context_map(
    value: &mut TuningChoiceInput,
) -> &mut std::collections::BTreeMap<String, JsonValue> {
    match value.worker_transition_context.as_mut() {
        Some(JsonValue::Object(map)) => map,
        _ => panic!("fixture requires an object"),
    }
}

fn result_map(value: &mut TuningChoiceInput) -> &mut std::collections::BTreeMap<String, JsonValue> {
    match context_map(value).get_mut("results") {
        Some(JsonValue::Array(results)) => match &mut results[0] {
            JsonValue::Object(map) => map,
            _ => panic!("fixture requires a result object"),
        },
        _ => panic!("fixture requires results"),
    }
}

#[test]
fn r5_six_passes_moves_down() {
    let result = choose_cell(&input("PPPPPP"), &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Change);
    assert_eq!(result.chosen, Some(cell("low")));
    assert_eq!(result.draws, vec![0.8]);
    assert_eq!(result.reason, "worker_pass_trigger");
    assert_eq!(result.step, None);
}

#[test]
fn r5_five_passes_keeps_current() {
    let result = choose_cell(&input("PPPPPF"), &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Keep);
    assert_eq!(result.chosen, Some(cell("medium")));
    assert_eq!(result.reason, "lowest_expected_cost");
    assert_eq!(result.step, None);
}

#[test]
fn r5_three_failures_moves_up() {
    let result = choose_cell(&input("PPPFFF"), &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Change);
    assert_eq!(result.chosen, Some(cell("high")));
    assert_eq!(result.draws, vec![0.8]);
    assert_eq!(result.reason, "worker_fail_trigger");
    assert_eq!(result.step, None);
}

#[test]
fn r5_unknown_count_cases() {
    for (name, verdicts, reason) in [
        ("r5_unknown_change_count_holds", "PPPPPP", "change_pending"),
        (
            "r5_incomplete_unknown_count_legacy",
            "PPPPP",
            "lowest_expected_cost",
        ),
        (
            "r5_no_due_unknown_count_legacy",
            "PPPPPF",
            "lowest_expected_cost",
        ),
    ] {
        let _case_name = crate::CaseName(name);
        let mut value = input(verdicts);
        value.results_since_change = None;
        let result = choose_cell(&value, &tuning_defaults());
        assert_eq!(result.kind, DecisionKind::Keep, "case {name}");
        assert_eq!(result.chosen, Some(cell("medium")), "case {name}");
        assert_eq!(result.reason, reason, "case {name}");
        assert_eq!(result.step, None, "case {name}");
    }
}

#[test]
fn r5_duplicate_event_rejected() {
    let mut value = input("PPPPPP");
    if let Some(JsonValue::Object(ref mut context)) = value.worker_transition_context
        && let Some(JsonValue::Array(results)) = context.get_mut("results")
    {
        results[1] = results[0].clone();
    }
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::NoData);
    assert_eq!(result.chosen, None);
    assert_eq!(result.reason, "worker_context_invalid");
    assert_eq!(result.step, None);
}

#[test]
fn r5_two_failures_keep() {
    let value = input("PPPPFF");
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Keep);
    assert_eq!(result.chosen, Some(cell("medium")));
    assert_eq!(result.reason, "lowest_expected_cost");
    assert_eq!(result.step, None);
}

#[test]
fn r5_pass_fail_cases() {
    for (name, verdicts, key, amount, effort, reason) in [
        (
            "r5_pass_100_six",
            "PPPPPP",
            "pass_percent",
            100u64,
            "low",
            "worker_pass_trigger",
        ),
        (
            "r5_fail_60_four",
            "PPFFFF",
            "fail_percent",
            60u64,
            "high",
            "worker_fail_trigger",
        ),
        (
            "r5_pass_99_six",
            "PPPPPP",
            "pass_percent",
            99u64,
            "low",
            "worker_pass_trigger",
        ),
    ] {
        let _case_name = crate::CaseName(name);
        let mut value = input(verdicts);
        context_map(&mut value).insert(key.to_string(), number(amount));
        let result = choose_cell(&value, &tuning_defaults());
        assert_eq!(result.kind, DecisionKind::Change, "case {name}");
        assert_eq!(result.chosen, Some(cell(effort)), "case {name}");
        assert_eq!(result.reason, reason, "case {name}");
        assert_eq!(result.step, None, "case {name}");
    }
}

#[test]
fn r5_pass_100_five() {
    let mut value = input("PPPPPF");
    context_map(&mut value).insert("pass_percent".to_string(), number(100));
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Keep);
    assert_eq!(result.chosen, Some(cell("medium")));
    assert_eq!(result.reason, "lowest_expected_cost");
    assert_eq!(result.step, None);
}

#[test]
fn r5_fail_60_three() {
    let mut value = input("PPPFFF");
    context_map(&mut value).insert("fail_percent".to_string(), number(60));
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Keep);
    assert_eq!(result.chosen, Some(cell("medium")));
    assert_eq!(result.reason, "lowest_expected_cost");
    assert_eq!(result.step, None);
}

#[test]
fn r5_incomplete_window() {
    let value = input("PPPPP");
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Keep);
    assert_eq!(result.chosen, Some(cell("medium")));
    assert_eq!(result.reason, "lowest_expected_cost");
    assert_eq!(result.step, None);
}

#[test]
fn r5_legacy_none() {
    let mut value = input("PPPPPP");
    value.worker_transition_context = None;
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Keep);
    assert_eq!(result.chosen, Some(cell("medium")));
    assert_eq!(result.reason, "lowest_expected_cost");
    assert_eq!(result.step, None);
}

#[test]
fn r5_low_change_count_holds() {
    let mut value = input("PPPPPP");
    value.results_since_change = Some(2);
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Keep);
    assert_eq!(result.chosen, Some(cell("medium")));
    assert_eq!(result.reason, "change_pending");
    assert_eq!(result.step, None);
}

#[test]
fn r5_pin_wins() {
    let mut value = input("PPPPPP");
    value.pin = Some(TuningPin {
        slot: value.slot.clone(),
        cell: cell("high"),
        actor: "human".to_string(),
        changed_at: UNIX_EPOCH,
        event_id: "pin".to_string(),
        scope: String::new(),
        agent_id: None,
        task_class: None,
        model: None,
        effort: None,
        reason: String::new(),
        expires_at: None,
    });
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Pinned);
    assert_eq!(result.chosen, Some(cell("high")));
    assert_eq!(result.reason, "pinned");
    assert_eq!(result.step, None);
}

#[test]
fn r5_reviewer_ignores_context() {
    let mut value = input("PPPPPP");
    value.slot.role = TuningRole::Reviewer;
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Keep);
    assert_eq!(result.chosen, Some(cell("medium")));
    assert_eq!(result.reason, "lowest_expected_cost");
    assert_eq!(result.step, None);
}

#[test]
fn r5_floor_blocks_down() {
    let mut value = input("PPPPPP");
    value.estimates[1].p_mean = 0.59;
    value.estimates[1].meets_floor = false;
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Keep);
    assert_eq!(result.chosen, Some(cell("medium")));
    assert_eq!(result.reason, "worker_trigger_blocked");
    assert_eq!(result.step, None);
}

#[test]
fn r5_empty_up_blocks() {
    let mut value = input("PPPFFF");
    context_map(&mut value).insert("up_targets".to_string(), JsonValue::Array(Vec::new()));
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Keep);
    assert_eq!(result.chosen, Some(cell("medium")));
    assert_eq!(result.reason, "worker_trigger_blocked");
    assert_eq!(result.step, None);
}

#[test]
fn r5_down_lowest_j() {
    let mut value = input("PPPPPP");
    value.estimates.push(estimate("z-extra", 1.5));
    context_map(&mut value).insert(
        "down_targets".to_string(),
        JsonValue::Array(vec![cell_json("low"), cell_json("z-extra")]),
    );
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Change);
    assert_eq!(result.chosen, Some(cell("z-extra")));
    assert_eq!(result.reason, "worker_pass_trigger");
    assert_eq!(result.step, None);
}

#[test]
fn r5_down_tie_byte_order() {
    let mut value = input("PPPPPP");
    value.estimates.push(estimate("extra", 2.0));
    context_map(&mut value).insert(
        "down_targets".to_string(),
        JsonValue::Array(vec![cell_json("low"), cell_json("extra")]),
    );
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Change);
    assert_eq!(result.chosen, Some(cell("extra")));
    assert_eq!(result.reason, "worker_pass_trigger");
    assert_eq!(result.step, None);
}

#[test]
fn r5_max_window() {
    let mut value = input("PPPPPP");
    context_map(&mut value).insert("window".to_string(), number(u64::from(u32::MAX)));
    context_map(&mut value).insert("pass_percent".to_string(), number(100));
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Keep);
    assert_eq!(result.chosen, Some(cell("medium")));
    assert_eq!(result.reason, "lowest_expected_cost");
    assert_eq!(result.step, None);
}

#[test]
fn r5_invalid_context_cases() {
    for (name, key, value) in [
        ("r5_invalid_unknown_key", "extra", number(0)),
        ("r5_invalid_version_wrong_type", "version", text("1")),
        ("r5_invalid_version_other", "version", number(2)),
        (
            "r5_invalid_version_overflow",
            "version",
            number(u64::from(u32::MAX) + 1),
        ),
        (
            "r5_invalid_window_wrong_type",
            "window",
            JsonValue::Bool(true),
        ),
        ("r5_invalid_window_zero", "window", number(0)),
        (
            "r5_invalid_window_overflow",
            "window",
            number(u64::from(u32::MAX) + 1),
        ),
        ("r5_invalid_pass_zero", "pass_percent", number(0)),
        ("r5_invalid_pass_over_100", "pass_percent", number(101)),
        (
            "r5_invalid_pass_overflow",
            "pass_percent",
            number(u64::from(u32::MAX) + 1),
        ),
        ("r5_invalid_pass_wrong_type", "pass_percent", text("90")),
        ("r5_invalid_fail_zero", "fail_percent", number(0)),
        ("r5_invalid_fail_over_100", "fail_percent", number(101)),
        (
            "r5_invalid_fail_overflow",
            "fail_percent",
            number(u64::from(u32::MAX) + 1),
        ),
        (
            "r5_invalid_fail_wrong_type",
            "fail_percent",
            JsonValue::Null,
        ),
        ("r5_invalid_joint_threshold", "pass_percent", number(50)),
        ("r5_invalid_too_many_results", "window", number(5)),
        ("r5_invalid_results_wrong_type", "results", text("PPPPPP")),
        ("r5_invalid_down_wrong_type", "down_targets", text("low")),
        ("r5_invalid_up_wrong_type", "up_targets", text("high")),
        (
            "r5_invalid_revision_wrong_type",
            "settings_revision",
            text("1"),
        ),
    ] {
        let _case_name = crate::CaseName(name);
        let mut state = input("PPPPPP");
        context_map(&mut state).insert(key.to_string(), value);
        let result = choose_cell(&state, &tuning_defaults());
        assert_eq!(result.kind, DecisionKind::NoData, "case {name}");
        assert_eq!(result.chosen, None, "case {name}");
        assert_eq!(result.reason, "worker_context_invalid", "case {name}");
        assert_eq!(result.step, None, "case {name}");
    }
}

#[test]
fn r5_invalid_missing_key() {
    let mut value = input("PPPPPP");
    context_map(&mut value).remove("version");
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::NoData);
    assert_eq!(result.chosen, None);
    assert_eq!(result.reason, "worker_context_invalid");
    assert_eq!(result.step, None);
}

#[test]
fn r5_invalid_context_wrong_type() {
    let mut value = input("PPPPPP");
    value.worker_transition_context = Some(text("wrong"));
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::NoData);
    assert_eq!(result.chosen, None);
    assert_eq!(result.reason, "worker_context_invalid");
    assert_eq!(result.step, None);
}

#[test]
fn r5_invalid_result_cases() {
    for (name, key, value) in [
        ("r5_invalid_result_extra_key", "extra", number(1)),
        ("r5_invalid_event_id_wrong_type", "event_id", number(1)),
        ("r5_invalid_verdict_wrong_type", "verdict", number(1)),
        ("r5_invalid_verdict_unknown", "verdict", text("X")),
    ] {
        let _case_name = crate::CaseName(name);
        let mut state = input("PPPPPP");
        result_map(&mut state).insert(key.to_string(), value);
        let result = choose_cell(&state, &tuning_defaults());
        assert_eq!(result.kind, DecisionKind::NoData, "case {name}");
        assert_eq!(result.chosen, None, "case {name}");
        assert_eq!(result.reason, "worker_context_invalid", "case {name}");
        assert_eq!(result.step, None, "case {name}");
    }
}

#[test]
fn r5_invalid_result_missing_key() {
    let mut value = input("PPPPPP");
    result_map(&mut value).remove("event_id");
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::NoData);
    assert_eq!(result.chosen, None);
    assert_eq!(result.reason, "worker_context_invalid");
    assert_eq!(result.step, None);
}

#[test]
fn r5_invalid_target_wrong_shape() {
    let mut value = input("PPPPPP");
    context_map(&mut value).insert(
        "down_targets".to_string(),
        JsonValue::Array(vec![text("low")]),
    );
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::NoData);
    assert_eq!(result.chosen, None);
    assert_eq!(result.reason, "worker_context_invalid");
    assert_eq!(result.step, None);
}

#[test]
fn r5_invalid_revision_negative() {
    let mut value = input("PPPPPP");
    context_map(&mut value).insert(
        "settings_revision".to_string(),
        JsonValue::Number(JsonNumber::Signed(-1)),
    );
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::NoData);
    assert_eq!(result.chosen, None);
    assert_eq!(result.reason, "worker_context_invalid");
    assert_eq!(result.step, None);
}

#[test]
fn r5_invalid_fractional_window() {
    let mut value = input("PPPPPP");
    context_map(&mut value).insert(
        "window".to_string(),
        JsonValue::Number(JsonNumber::Float(6.5)),
    );
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::NoData);
    assert_eq!(result.chosen, None);
    assert_eq!(result.reason, "worker_context_invalid");
    assert_eq!(result.step, None);
}

#[test]
fn r5_event_id_cases() {
    for (name, text_value) in [
        ("r5_empty_event_id", ""),
        ("r5_space_event_id", " "),
        ("r5_unicode_event_id", "é"),
    ] {
        let _case_name = crate::CaseName(name);
        let mut value = input("PPPPPP");
        result_map(&mut value).insert("event_id".to_string(), text(text_value));
        let result = choose_cell(&value, &tuning_defaults());
        assert_eq!(result.kind, DecisionKind::Change, "case {name}");
        assert_eq!(result.chosen, Some(cell("low")), "case {name}");
        assert_eq!(result.reason, "worker_pass_trigger", "case {name}");
        assert_eq!(result.step, None, "case {name}");
    }
}

#[test]
fn r5_empty_results() {
    let mut value = input("PPPPPP");
    context_map(&mut value).insert("results".to_string(), JsonValue::Array(Vec::new()));
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Keep);
    assert_eq!(result.chosen, Some(cell("medium")));
    assert_eq!(result.reason, "lowest_expected_cost");
    assert_eq!(result.step, None);
}

#[test]
fn r5_params_cases() {
    for (name, min_results) in [
        ("r5_params_zero", 0u32),
        ("r5_params_below", 5u32),
        ("r5_params_equal", 6u32),
    ] {
        let _case_name = crate::CaseName(name);
        let value = input("PPPPPP");
        let mut params = tuning_defaults();
        params.min_results = min_results;
        let result = choose_cell(&value, &params);
        assert_eq!(result.kind, DecisionKind::Change, "case {name}");
        assert_eq!(result.chosen, Some(cell("low")), "case {name}");
        assert_eq!(result.reason, "worker_pass_trigger", "case {name}");
        assert_eq!(result.step, None, "case {name}");
    }
}

#[test]
fn r5_params_above() {
    let value = input("PPPPPP");
    let mut params = tuning_defaults();
    params.min_results = 7;
    let result = choose_cell(&value, &params);
    assert_eq!(result.kind, DecisionKind::Keep);
    assert_eq!(result.chosen, Some(cell("medium")));
    assert_eq!(result.reason, "change_pending");
    assert_eq!(result.step, None);
}

#[test]
fn r5_params_max() {
    let value = input("PPPPPP");
    let mut params = tuning_defaults();
    params.min_results = u32::MAX;
    let result = choose_cell(&value, &params);
    assert_eq!(result.kind, DecisionKind::Keep);
    assert_eq!(result.chosen, Some(cell("medium")));
    assert_eq!(result.reason, "change_pending");
    assert_eq!(result.step, None);
}

#[test]
fn r5_invalid_target_extra() {
    let mut value = input("PPPPPP");
    if let Some(JsonValue::Array(targets)) = context_map(&mut value).get_mut("down_targets")
        && let JsonValue::Object(target) = &mut targets[0]
    {
        target.insert("extra".to_string(), number(1));
    }
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::NoData);
    assert_eq!(result.chosen, None);
    assert_eq!(result.reason, "worker_context_invalid");
    assert_eq!(result.step, None);
}

#[test]
fn r5_invalid_target_missing() {
    let mut value = input("PPPPPP");
    if let Some(JsonValue::Array(targets)) = context_map(&mut value).get_mut("down_targets")
        && let JsonValue::Object(target) = &mut targets[0]
    {
        target.remove("role");
    }
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::NoData);
    assert_eq!(result.chosen, None);
    assert_eq!(result.reason, "worker_context_invalid");
    assert_eq!(result.step, None);
}

#[test]
fn r5_invalid_target_role() {
    let mut value = input("PPPPPP");
    if let Some(JsonValue::Array(targets)) = context_map(&mut value).get_mut("down_targets")
        && let JsonValue::Object(target) = &mut targets[0]
    {
        target.insert("role".to_string(), text("other"));
    }
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::NoData);
    assert_eq!(result.chosen, None);
    assert_eq!(result.reason, "worker_context_invalid");
    assert_eq!(result.step, None);
}

#[test]
fn r5_invalid_target_effort() {
    let mut value = input("PPPPPP");
    if let Some(JsonValue::Array(targets)) = context_map(&mut value).get_mut("down_targets")
        && let JsonValue::Object(target) = &mut targets[0]
    {
        target.insert("effort".to_string(), number(1));
    }
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::NoData);
    assert_eq!(result.chosen, None);
    assert_eq!(result.reason, "worker_context_invalid");
    assert_eq!(result.step, None);
}

#[test]
fn r5_invalid_result_shape() {
    let mut value = input("PPPPPP");
    if let Some(JsonValue::Array(results)) = context_map(&mut value).get_mut("results") {
        results[0] = text("P");
    }
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::NoData);
    assert_eq!(result.chosen, None);
    assert_eq!(result.reason, "worker_context_invalid");
    assert_eq!(result.step, None);
}

#[test]
fn r5_invalid_missing_draw() {
    let mut value = input("PPPPPP");
    value.draws.clear();
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::NoData);
    assert_eq!(result.chosen, None);
    assert_eq!(result.reason, "no_data");
    assert_eq!(result.step, None);
}

#[test]
fn r5_explore_before_trigger() {
    let mut value = input("PPPPPP");
    value.automatic = false;
    value.batch = Some("batch".to_string());
    value.low_risk = true;
    value.estimates.push(estimate("fresh", 0.5));
    value.estimates[3].results = 1;
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Explore);
    assert_eq!(result.chosen, Some(cell("fresh")));
    assert_eq!(result.reason, "explore");
    assert_eq!(result.step, None);
}

#[test]
fn r5_params_default() {
    let value = input("PPPPPP");
    let params = tuning_defaults();
    let result = choose_cell(&value, &params);
    assert_eq!(result.kind, DecisionKind::Change);
    assert_eq!(result.chosen, Some(cell("low")));
    assert_eq!(result.reason, "worker_pass_trigger");
    assert_eq!(result.step, None);
}

#[test]
fn r5_params_negative() {
    let value = input("PPPPPP");
    let mut params = tuning_defaults();
    params.quality_floor = -1.0;
    let result = choose_cell(&value, &params);
    assert_eq!(result.kind, DecisionKind::Change);
    assert_eq!(result.chosen, Some(cell("low")));
    assert_eq!(result.reason, "worker_pass_trigger");
    assert_eq!(result.step, None);
}

#[test]
fn r5_invalid_preserves_ranking_and_mode() {
    let mut value = input("PPPPPP");
    value.worker_transition_context = None;
    let legacy = choose_cell(&value, &tuning_defaults());
    value.worker_transition_context = Some(context("PPPPPP"));
    context_map(&mut value).insert("version".to_string(), number(2));
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::NoData);
    assert_eq!(result.chosen, None);
    assert_eq!(result.reason, "worker_context_invalid");
    assert_eq!(result.step, None);
    assert_eq!(result.mode, legacy.mode);
    assert_eq!(result.ranked, legacy.ranked);
}

#[test]
fn r6_manual_six_passes_keep() {
    let mut value = input("PPPPPP");
    value.automatic = false;
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Keep);
    assert_eq!(result.chosen, Some(cell("medium")));
    assert_eq!(result.reason, "lowest_expected_cost");
    assert_eq!(result.step, None);
}

#[test]
fn r6_manual_three_failures_keep() {
    let mut value = input("PPPFFF");
    value.automatic = false;
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Keep);
    assert_eq!(result.chosen, Some(cell("medium")));
    assert_eq!(result.reason, "lowest_expected_cost");
    assert_eq!(result.step, None);
}

#[test]
fn r6_manual_unknown_count_keeps_base_choice() {
    let mut value = input("PPPPPP");
    value.automatic = false;
    value.results_since_change = None;
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Keep);
    assert_eq!(result.chosen, Some(cell("medium")));
    assert_eq!(result.reason, "lowest_expected_cost");
    assert_eq!(result.step, None);
}

#[test]
fn r6_manual_invalid_context_is_rejected() {
    let mut value = input("PPPPPP");
    value.automatic = false;
    context_map(&mut value).insert("version".to_string(), number(2));
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::NoData);
    assert_eq!(result.chosen, None);
    assert_eq!(result.reason, "worker_context_invalid");
    assert_eq!(result.step, None);
}

#[test]
fn r6_manual_low_count_keeps_pending_hold() {
    let mut value = input("PPPPPP");
    value.automatic = false;
    value.results_since_change = Some(2);
    let result = choose_cell(&value, &tuning_defaults());
    assert_eq!(result.kind, DecisionKind::Keep);
    assert_eq!(result.chosen, Some(cell("medium")));
    assert_eq!(result.reason, "change_pending");
    assert_eq!(result.step, None);
}
