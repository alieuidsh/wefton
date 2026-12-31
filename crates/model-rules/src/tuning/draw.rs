use super::TuningChoiceInput;
use std::cmp::Ordering;
use wefton_feature_ports::model_tuning::{
    CellEstimate, DecisionKind, ObjectiveMode, ReviewerStep, StepReason, StepState, TuningCell,
    TuningChoice, TuningParameters, TuningRole,
};

pub(super) struct Verdict {
    kind: DecisionKind,
    chosen: Option<TuningCell>,
    reason: &'static str,
    step: Option<ReviewerStep>,
    draws: Vec<f64>,
}

pub(super) fn verdict(
    kind: DecisionKind,
    chosen: Option<TuningCell>,
    reason: &'static str,
    step: Option<ReviewerStep>,
) -> Verdict {
    Verdict {
        kind,
        chosen,
        reason,
        step,
        draws: Vec::new(),
    }
}

pub(super) fn pick_mode(
    input: &super::TuningChoiceInput,
    params: &TuningParameters,
    reviewer: bool,
) -> ObjectiveMode {
    let (side_known, currency) = if reviewer {
        (input.fix_cost.is_some(), input.fix_currency.as_deref())
    } else {
        (input.review_k.is_some(), input.review_currency.as_deref())
    };
    let money = side_known
        && currency.is_some()
        && input
            .estimates
            .iter()
            .filter(|e| e.excluded.is_none() && e.results >= params.min_results)
            .all(|e| e.k.is_some() && e.currency.as_deref() == currency);
    if money {
        ObjectiveMode::Money
    } else {
        ObjectiveMode::Minutes
    }
}

pub(super) fn score(
    est: &CellEstimate,
    input: &super::TuningChoiceInput,
    params: &TuningParameters,
    money: bool,
    reviewer: bool,
) -> CellEstimate {
    let mut c = est.clone();
    c.e = None;
    c.t = None;
    c.j = None;
    if reviewer {
        if c.results >= params.min_results {
            let q = c.escape_rate.unwrap_or(0.0);
            let fix = if money {
                input.fix_cost
            } else {
                input.fix_minutes
            };
            let mode = if money {
                ObjectiveMode::Money
            } else {
                ObjectiveMode::Minutes
            };
            c.j = super::reviewer_objective(mode, c.k, c.minutes, q, fix, params);
            if !money && q > 0.0 && fix.is_none() {
                c.reasons.push("fix_minutes_unknown".to_string());
            }
        }
        return c;
    }
    if input.review_minutes.is_none() {
        c.reasons.push("review_minutes_unknown".to_string());
    }
    if c.results >= params.min_results {
        c.t = super::expected_minutes(
            c.minutes,
            input.review_minutes.unwrap_or(0.0),
            c.p_mean,
            c.r,
        );
        if money {
            let same_currency = c.currency.as_deref() == input.review_currency.as_deref();
            if let (Some(k), Some(kr), true) = (c.k, input.review_k, same_currency) {
                let e = super::expected_cost(k, kr, c.p_mean, c.r);
                c.e = Some(e);
                c.j = super::objective(e, c.t, params.lambda_per_minute);
            }
        } else {
            c.j = c.t;
        }
    }
    c
}

pub(super) fn is_eligible(
    c: &CellEstimate,
    input: &super::TuningChoiceInput,
    params: &TuningParameters,
) -> bool {
    c.excluded.is_none()
        && c.results >= params.min_results
        && c.meets_floor
        && c.j.is_some()
        && !input.stepped_over.contains(&c.cell)
}

pub(super) fn order(
    mut cells: Vec<CellEstimate>,
    input: &super::TuningChoiceInput,
    params: &TuningParameters,
) -> Vec<CellEstimate> {
    let group = |c: &CellEstimate| -> u8 {
        if c.excluded.is_some() {
            2
        } else if is_eligible(c, input, params) {
            0
        } else {
            1
        }
    };
    cells.sort_by(|a, b| {
        let (ga, gb) = (group(a), group(b));
        ga.cmp(&gb)
            .then_with(|| {
                if ga == 2 {
                    Ordering::Equal
                } else {
                    super::explore::known_first(a.j, b.j)
                }
            })
            .then_with(|| super::explore::cmp_cell(&a.cell, &b.cell))
    });
    cells
}

pub(super) fn new_step(
    input: &TuningChoiceInput,
    base: &TuningCell,
    stronger: TuningCell,
    reason: StepReason,
    state: StepState,
    window_target: u32,
) -> ReviewerStep {
    ReviewerStep {
        slot: input.slot.clone(),
        base: base.clone(),
        stronger,
        reason,
        state,
        opened_by: String::new(),
        window_target,
        window_done: 0,
        majors_found: 0,
    }
}

pub(super) fn reviewer_steps(
    input: &super::TuningChoiceInput,
    params: &TuningParameters,
) -> Option<Verdict> {
    let current = input.current.as_ref()?;
    let capped = |cell: &TuningCell| {
        input.estimates.iter().any(|e| {
            e.cell == *cell
                && e.excluded
                    .as_deref()
                    .is_some_and(|x| x.starts_with("capped:"))
        })
    };
    if let Some(step) = &input.step {
        let mut next = step.clone();
        let base_capped = capped(&step.base);
        if capped(&step.stronger) {
            next.state = StepState::Returned;
            return Some(if base_capped {
                verdict(DecisionKind::NoData, None, "capped_step", Some(next))
            } else {
                verdict(
                    DecisionKind::StepDown,
                    Some(step.base.clone()),
                    "capped_step",
                    Some(next),
                )
            });
        }
        let up = Some(step.stronger.clone());
        return Some(match step.state {
            StepState::Open => verdict(DecisionKind::Keep, up, "step_window_open", Some(next)),
            StepState::Confirmed => {
                verdict(DecisionKind::Keep, up, "window_found_major", Some(next))
            }
            StepState::Returned if base_capped => {
                next.state = StepState::Confirmed;
                verdict(DecisionKind::Keep, up, "capped_step", Some(next))
            }
            StepState::Returned => verdict(
                DecisionKind::StepDown,
                Some(step.base.clone()),
                "window_clean",
                Some(next),
            ),
        });
    }
    let stronger = input.stronger.clone()?;
    if input.escape_on_current {
        let step = new_step(
            input,
            current,
            stronger.clone(),
            StepReason::Escape,
            StepState::Confirmed,
            0,
        );
        return Some(verdict(
            DecisionKind::StepUp,
            Some(stronger),
            "escape",
            Some(step),
        ));
    }
    if input.trigger_on_current && !input.cooldown_on_current {
        let step = new_step(
            input,
            current,
            stronger.clone(),
            StepReason::PassTrigger,
            StepState::Open,
            params.step_window,
        );
        return Some(verdict(
            DecisionKind::StepUp,
            Some(stronger),
            "pass_trigger",
            Some(step),
        ));
    }
    None
}

pub(super) fn decide(
    input: &super::TuningChoiceInput,
    params: &TuningParameters,
    ranked: &[CellEstimate],
    money: bool,
    reviewer: bool,
) -> Verdict {
    if let Some(pin) = &input.pin {
        return verdict(DecisionKind::Pinned, Some(pin.cell.clone()), "pinned", None);
    }
    let stepped = if reviewer {
        reviewer_steps(input, params)
    } else {
        None
    };
    if let Some(v) = stepped {
        return v;
    }
    if !input.automatic && input.batch.is_some() && input.low_risk && !input.explored_in_batch {
        let mut fresh: Vec<&CellEstimate> = ranked
            .iter()
            .filter(|e| e.excluded.is_none() && e.results < params.min_results)
            .collect();
        fresh.sort_by(|a, b| {
            a.results
                .cmp(&b.results)
                .then_with(|| super::explore::known_first(a.list_price, b.list_price))
                .then_with(|| super::explore::cmp_cell(&a.cell, &b.cell))
        });
        if let Some(first) = fresh.first() {
            return verdict(
                DecisionKind::Explore,
                Some(first.cell.clone()),
                "explore",
                None,
            );
        }
    }
    let trigger = if reviewer || !input.automatic {
        None
    } else {
        match super::worker_trigger::decode(input.worker_transition_context.as_ref()) {
            Ok(trigger) => trigger,
            Err(()) => return verdict(DecisionKind::NoData, None, "worker_context_invalid", None),
        }
    };
    let pending = input
        .results_since_change
        .is_some_and(|n| n < params.min_results)
        || (trigger.is_some() && input.results_since_change.is_none());
    if let (Some(current), true) = (&input.current, pending) {
        return verdict(
            DecisionKind::Keep,
            Some(current.clone()),
            "change_pending",
            None,
        );
    }
    let mut eligible: Vec<&CellEstimate> = ranked
        .iter()
        .filter(|e| {
            is_eligible(e, input, params)
                && trigger.as_ref().is_none_or(|t| t.targets.contains(&e.cell))
        })
        .collect();
    if eligible.is_empty() {
        if trigger.is_some() {
            return verdict(
                DecisionKind::Keep,
                input.current.clone(),
                "worker_trigger_blocked",
                None,
            );
        }
        return super::explore::no_eligible(ranked, reviewer, params);
    }
    eligible.sort_by(|a, b| super::explore::cmp_cell(&a.cell, &b.cell));
    let mut draws = Vec::new();
    let scores: Vec<f64> = if reviewer {
        eligible
            .iter()
            .map(|e| e.j.unwrap_or(f64::INFINITY))
            .collect()
    } else {
        for i in 0..eligible.len() {
            match input.draws.get(i) {
                Some(d) if d.is_finite() && (0.0..=1.0).contains(d) => draws.push(*d),
                _ => return verdict(DecisionKind::NoData, None, "no_data", None),
            }
        }
        eligible
            .iter()
            .zip(&draws)
            .map(|(c, p)| super::explore::drawn_objective(c, *p, input, params, money))
            .collect()
    };
    let best = scores
        .iter()
        .enumerate()
        .fold(0, |b, (i, v)| if *v < scores[b] { i } else { b });
    let chosen = eligible[best].cell.clone();
    let kind = if trigger.is_some() {
        DecisionKind::Change
    } else if input.current.as_ref() == Some(&chosen) {
        DecisionKind::Keep
    } else {
        DecisionKind::Change
    };
    let reason = trigger.map_or("lowest_expected_cost", |t| t.reason);
    let mut done = verdict(kind, Some(chosen), reason, None);
    done.draws = draws;
    done
}

pub fn choose_cell(
    input: &crate::tuning::TuningChoiceInput,
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> wefton_feature_ports::model_tuning::TuningChoice {
    let reviewer = input.slot.role == TuningRole::Reviewer;
    let mode = pick_mode(input, params, reviewer);
    let money = mode == ObjectiveMode::Money;
    let scored: Vec<CellEstimate> = input
        .estimates
        .iter()
        .map(|e| score(e, input, params, money, reviewer))
        .collect();
    let ranked = order(scored, input, params);
    let invalid = !reviewer
        && super::worker_trigger::decode(input.worker_transition_context.as_ref()).is_err();
    let v = if invalid {
        verdict(DecisionKind::NoData, None, "worker_context_invalid", None)
    } else {
        decide(input, params, &ranked, money, reviewer)
    };
    TuningChoice {
        kind: v.kind,
        chosen: v.chosen,
        mode,
        ranked,
        draws: v.draws,
        reason: v.reason.to_string(),
        step: v.step,
    }
}
