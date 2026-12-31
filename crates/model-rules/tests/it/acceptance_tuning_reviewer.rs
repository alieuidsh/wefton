use std::time::SystemTime;
use wefton_feature_ports::model_choice::{TaskType, Tier};
use wefton_feature_ports::model_tuning::{
    AttemptCost, CostBasis, DispatchMeasurement, SeverityCounts, TuningCell, TuningRole,
};

use wefton_model_rules::tuning::{
    audit_due, mean_fix_cost, mean_fix_minutes, pass_trigger, tuning_defaults,
};

fn close(actual: Option<f64>, expected: f64) -> bool {
    actual.is_some_and(|value| (value - expected).abs() < 1e-4)
}

fn counts(blocker: u32, major: u32, low: u32, unknown: u32) -> SeverityCounts {
    SeverityCounts {
        blocker,
        major,
        low,
        unknown,
    }
}

fn cell_of(role: TuningRole, rt: &str, model: &str, effort: Option<&str>) -> TuningCell {
    TuningCell {
        role,
        runtime_key: rt.to_string(),
        model: model.to_string(),
        effort: effort.map(str::to_string),
    }
}

fn cost(amount: Option<(f64, &str)>) -> AttemptCost {
    AttemptCost {
        basis: if amount.is_some() {
            CostBasis::PoolPercent
        } else {
            CostBasis::Unknown
        },
        channel: None,
        amount: amount.map(|a| a.0),
        currency: amount.map(|a| a.1.to_string()),
        percent_used: None,
        price_revision: None,
        price_verified: None,
        reasons: Vec::new(),
    }
}

fn repair(amount: Option<(f64, &str)>, minutes: Option<f64>) -> DispatchMeasurement {
    DispatchMeasurement {
        project_id: "p1".to_string(),
        cell: cell_of(TuningRole::Worker, "rt-a", "model-a", Some("high")),
        tier: Tier::Working,
        task_type: TaskType::CodeFix,
        task_id: "t1".to_string(),
        ledger_event_id: "e1".to_string(),
        admitted_choice_id: "ac1".to_string(),
        run_id: None,
        batch: None,
        first_round_pass: false,
        fix_rounds: Some(1),
        escalated: false,
        findings: counts(0, 0, 0, 0),
        turn_minutes: minutes,
        cost: cost(amount),
        observed_at: SystemTime::UNIX_EPOCH,
    }
}

#[test]
fn e2_3_pass_trigger_five_of_five() {
    assert!(pass_trigger(&[true; 5], &tuning_defaults()));
}

#[test]
fn e2_3_pass_trigger_five_of_six() {
    let list = [true, false, true, true, true, true];
    assert!(pass_trigger(&list, &tuning_defaults()));
}

#[test]
fn tu02_pass_trigger_four_of_six_false() {
    let list = [true, false, true, true, false, true];
    assert!(!pass_trigger(&list, &tuning_defaults()));
}

#[test]
fn e2_3_pass_trigger_only_newest_six() {
    let params = tuning_defaults();
    assert!(pass_trigger(
        &[false, true, true, true, true, true, true],
        &params
    ));
    let list = [true, true, true, true, true, true, false, false];
    assert!(!pass_trigger(&list, &params));
}

#[test]
fn e2_3_pass_trigger_too_few_passes() {
    assert!(!pass_trigger(&[true; 4], &tuning_defaults()));
}

#[test]
fn tu14_audit_due_every_fourth() {
    let params = tuning_defaults();
    assert!(audit_due(true, 4, false, &params));
    assert!(audit_due(true, 8, false, &params));
}

#[test]
fn tu14_audit_not_due_off_ordinal() {
    let params = tuning_defaults();
    assert!(!audit_due(true, 3, false, &params));
    assert!(!audit_due(true, 5, false, &params));
}

#[test]
fn tu14_audit_due_late_ordinal() {
    let params = tuning_defaults();
    assert!(audit_due(true, 56, false, &params));
    assert!(!audit_due(true, 55, false, &params));
}

#[test]
fn e2_3_audit_not_due_when_audited() {
    assert!(!audit_due(true, 4, true, &tuning_defaults()));
}

#[test]
fn e2_3_audit_not_due_without_trigger() {
    assert!(!audit_due(false, 4, false, &tuning_defaults()));
}

#[test]
fn e2_3_audit_never_due_when_every_zero() {
    let mut params = tuning_defaults();
    params.audit_every = 0;
    assert!(!audit_due(true, 4, false, &params));
}

#[test]
fn tu02_mean_fix_cost_two_repairs() {
    let list = [
        repair(Some((0.40, "USD")), None),
        repair(Some((0.60, "USD")), None),
    ];
    assert!(close(mean_fix_cost(&list), 0.5));
}

#[test]
fn e2_3_mean_fix_cost_none_without_repairs() {
    assert!(mean_fix_cost(&[]).is_none());
}

#[test]
fn extra_repair_newest_fifty() {
    let mut repairs = vec![repair(Some((100.0, "USD")), Some(100.0))];
    repairs.extend((0..50).map(|_| repair(Some((1.0, "USD")), Some(1.0))));
    assert!(close(mean_fix_cost(&repairs), 1.0));
    assert!(close(mean_fix_minutes(&repairs), 1.0));
}

#[test]
fn extra_repair_fifty_control() {
    let repairs: Vec<_> = (0..50)
        .map(|_| repair(Some((1.0, "USD")), Some(1.0)))
        .collect();
    assert!(close(mean_fix_cost(&repairs), 1.0));
    assert!(close(mean_fix_minutes(&repairs), 1.0));
}
