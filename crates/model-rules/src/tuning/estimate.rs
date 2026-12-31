use wefton_feature_ports::model_choice::Tier;
use wefton_feature_ports::model_tuning::{
    AttemptCost, CellEstimate, CostBasis, DispatchMeasurement, FindingSeverity, ObjectiveMode,
    TuningCell, TuningParameters,
};

pub fn severity_of(text: &str) -> wefton_feature_ports::model_tuning::FindingSeverity {
    match text.to_ascii_lowercase().as_str() {
        "blocker" | "blocking" => FindingSeverity::Blocker,
        "major" => FindingSeverity::Major,
        "low" | "minor" | "nit" => FindingSeverity::Low,
        _ => FindingSeverity::Unknown,
    }
}

pub fn finding_load(
    counts: &wefton_feature_ports::model_tuning::SeverityCounts,
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> f64 {
    params.weight_blocker * f64::from(counts.blocker)
        + params.weight_major * f64::from(counts.major)
        + params.weight_low * f64::from(counts.low)
        + params.weight_unknown * f64::from(counts.unknown)
}

pub fn decay_weight(age: u32, half_life_results: f64) -> f64 {
    0.5_f64.powf(f64::from(age) / half_life_results)
}

fn age_at(n: usize, i: usize) -> u32 {
    u32::try_from(n - 1 - i).unwrap_or(u32::MAX)
}

pub fn load_per_round(
    closed_failures: &[wefton_feature_ports::model_tuning::DispatchMeasurement],
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> f64 {
    let closed: Vec<&DispatchMeasurement> = closed_failures
        .iter()
        .filter(|m| !m.first_round_pass && m.fix_rounds.is_some_and(|rounds| rounds > 0))
        .collect();
    let start = closed.len().saturating_sub(params.window_results as usize);
    let mut load = 0.0;
    let mut rounds = 0.0;
    for m in &closed[start..] {
        load += finding_load(&m.findings, params);
        rounds += f64::from(m.fix_rounds.unwrap_or(0));
    }
    if load > 0.0 && rounds > 0.0 {
        load / rounds
    } else {
        params.load_per_round_default
    }
}

struct CostStats {
    k: Option<f64>,
    currency: Option<String>,
    basis: CostBasis,
    minutes: Option<f64>,
    reasons: Vec<String>,
}

fn cost_stats(items: &[(&AttemptCost, Option<f64>)], half_life: f64) -> CostStats {
    let n = items.len();
    let (mut k_sum, mut k_weight, mut m_sum, mut m_weight) = (0.0, 0.0, 0.0, 0.0);
    let mut currencies: Vec<&str> = Vec::new();
    let mut basis = CostBasis::Unknown;
    for (i, (cost, minutes)) in items.iter().enumerate() {
        let w = super::decay_weight(age_at(n, i), half_life);
        if let (Some(amount), Some(currency)) = (cost.amount, cost.currency.as_deref()) {
            k_sum += w * amount;
            k_weight += w;
            if !currencies.contains(&currency) {
                currencies.push(currency);
            }
            basis = cost.basis.clone();
        }
        if let Some(m) = minutes {
            m_sum += w * m;
            m_weight += w;
        }
    }
    let mut reasons = Vec::new();
    let (k, currency) = match currencies.as_slice() {
        [one] if k_weight > 0.0 => (Some(k_sum / k_weight), Some((*one).to_string())),
        [] | [_] => {
            reasons.push("cost_unknown".to_string());
            (None, None)
        }
        _ => {
            reasons.push("mixed_currency".to_string());
            (None, None)
        }
    };
    if k.is_none() {
        basis = CostBasis::Unknown;
    }
    let minutes = if m_weight > 0.0 {
        Some(m_sum / m_weight)
    } else {
        reasons.push("minutes_unknown".to_string());
        None
    };
    CostStats {
        k,
        currency,
        basis,
        minutes,
        reasons,
    }
}

fn blank_estimate(
    cell: &TuningCell,
    tier: Option<Tier>,
    results: usize,
    s: f64,
    f: f64,
    params: &TuningParameters,
) -> CellEstimate {
    CellEstimate {
        cell: cell.clone(),
        tier,
        results: u32::try_from(results).unwrap_or(u32::MAX),
        decayed_pass: s,
        decayed_fail: f,
        p_mean: (s + params.prior_pass) / (s + f + params.prior_pass + params.prior_fail),
        r: params.fix_rounds_prior,
        k: None,
        currency: None,
        cost_basis: CostBasis::Unknown,
        shadow_price: None,
        minutes: None,
        list_price: None,
        escape_rate: None,
        e: None,
        t: None,
        j: None,
        meets_floor: false,
        excluded: None,
        reasons: Vec::new(),
    }
}

pub fn estimate_worker_cell(
    cell: &wefton_feature_ports::model_tuning::TuningCell,
    tier: Option<wefton_feature_ports::model_choice::Tier>,
    results: &[wefton_feature_ports::model_tuning::DispatchMeasurement],
    load_per_round: f64,
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> wefton_feature_ports::model_tuning::CellEstimate {
    let n = results.len();
    let (mut s, mut f, mut fail_weight, mut fail_load) = (0.0, 0.0, 0.0, 0.0);
    for (i, m) in results.iter().enumerate() {
        let w = super::decay_weight(age_at(n, i), params.half_life_results);
        if m.first_round_pass {
            s += w;
        } else {
            f += w;
            fail_weight += w;
            fail_load += w * super::finding_load(&m.findings, params);
        }
    }
    let mut est = blank_estimate(cell, tier, n, s, f, params);
    if fail_weight > 0.0 {
        let kappa = if load_per_round.is_finite() && load_per_round > 0.0 {
            load_per_round
        } else {
            params.load_per_round_default
        };
        est.r = (fail_load / fail_weight / kappa).max(1.0);
    }
    let items: Vec<(&AttemptCost, Option<f64>)> =
        results.iter().map(|m| (&m.cost, m.turn_minutes)).collect();
    let stats = cost_stats(&items, params.half_life_results);
    est.k = stats.k;
    est.currency = stats.currency;
    est.cost_basis = stats.basis;
    est.minutes = stats.minutes;
    est.reasons = stats.reasons;
    est.meets_floor = est.p_mean >= params.quality_floor;
    est
}

pub fn shadow_price(
    used_percent: f64,
    elapsed_percent: f64,
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> f64 {
    let ratio = used_percent / elapsed_percent.max(1.0);
    (ratio * ratio).clamp(params.shadow_min, params.shadow_max)
}

pub fn expected_cost(k_author: f64, k_review: f64, p: f64, r: f64) -> f64 {
    (k_author + k_review) * (1.0 + (1.0 - p) * r)
}

pub fn expected_minutes(t_author: Option<f64>, t_review: f64, p: f64, r: f64) -> Option<f64> {
    t_author.map(|t| (t + t_review) * (1.0 + (1.0 - p) * r))
}

pub fn objective(e: f64, expected_minutes: Option<f64>, lambda_per_minute: f64) -> Option<f64> {
    expected_minutes.map(|t| e + lambda_per_minute * t)
}

pub fn escape_rate(
    results: &[wefton_feature_ports::model_tuning::ReviewMeasurement],
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> Option<f64> {
    let n = results.len();
    let (mut escaped, mut audited) = (0.0, 0.0);
    for (i, m) in results.iter().enumerate() {
        if m.passed && m.audited {
            let w = super::decay_weight(age_at(n, i), params.half_life_results);
            audited += w;
            if m.escape_event_id.is_some() {
                escaped += w;
            }
        }
    }
    Some(if audited > 0.0 {
        escaped / audited
    } else {
        0.0
    })
}

pub fn audit_due(
    trigger_held: bool,
    triggered_ordinal: u64,
    audited: bool,
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> bool {
    trigger_held
        && !audited
        && params.audit_every > 0
        && triggered_ordinal > 0
        && triggered_ordinal.is_multiple_of(u64::from(params.audit_every))
}

pub fn pass_trigger(
    recent_passes: &[bool],
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> bool {
    let start = recent_passes
        .len()
        .saturating_sub(params.audit_window as usize);
    let passes = recent_passes[start..].iter().filter(|p| **p).count();
    passes >= params.audit_min_passes as usize
}

pub fn mean_fix_cost(
    repairs: &[wefton_feature_ports::model_tuning::DispatchMeasurement],
) -> Option<f64> {
    let mut currency: Option<&str> = None;
    let (mut sum, mut count) = (0.0, 0_u32);
    for m in &repairs[repairs.len().saturating_sub(50)..] {
        if let (Some(amount), Some(cur)) = (m.cost.amount, m.cost.currency.as_deref()) {
            if currency.is_some_and(|c| c != cur) {
                return None;
            }
            currency = Some(cur);
            sum += amount;
            count += 1;
        }
    }
    if count > 0 {
        Some(sum / f64::from(count))
    } else {
        None
    }
}

pub fn mean_fix_minutes(
    repairs: &[wefton_feature_ports::model_tuning::DispatchMeasurement],
) -> Option<f64> {
    let known: Vec<f64> = repairs[repairs.len().saturating_sub(50)..]
        .iter()
        .filter_map(|m| m.turn_minutes)
        .collect();
    (!known.is_empty()).then(|| known.iter().sum::<f64>() / known.len() as f64)
}

pub fn reviewer_objective(
    mode: wefton_feature_ports::model_tuning::ObjectiveMode,
    k_review: Option<f64>,
    review_minutes: Option<f64>,
    escape_rate: f64,
    fix_cost: Option<f64>,
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> Option<f64> {
    let minutes = review_minutes?;
    let charge = if escape_rate == 0.0 {
        0.0
    } else {
        escape_rate * params.escape_charge_multiplier * fix_cost?
    };
    match mode {
        ObjectiveMode::Money => Some(k_review? + charge + params.lambda_per_minute * minutes),
        ObjectiveMode::Minutes => Some(minutes + charge),
    }
}

pub fn estimate_reviewer_cell(
    cell: &wefton_feature_ports::model_tuning::TuningCell,
    tier: Option<wefton_feature_ports::model_choice::Tier>,
    results: &[wefton_feature_ports::model_tuning::ReviewMeasurement],
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> wefton_feature_ports::model_tuning::CellEstimate {
    let n = results.len();
    let (mut s, mut f) = (0.0, 0.0);
    for (i, m) in results.iter().enumerate() {
        let w = super::decay_weight(age_at(n, i), params.half_life_results);
        if m.passed {
            s += w;
        } else {
            f += w;
        }
    }
    let mut est = blank_estimate(cell, tier, n, s, f, params);
    let items: Vec<(&AttemptCost, Option<f64>)> = results
        .iter()
        .map(|m| (&m.cost, m.review_minutes))
        .collect();
    let stats = cost_stats(&items, params.half_life_results);
    est.k = stats.k;
    est.currency = stats.currency;
    est.cost_basis = stats.basis;
    est.minutes = stats.minutes;
    est.reasons = stats.reasons;
    let q = escape_rate(results, params);
    est.escape_rate = q;
    if !results.iter().any(|m| m.passed && m.audited) {
        est.reasons.push("no_audit_yet".to_string());
    }
    est.meets_floor = q.unwrap_or(0.0) <= params.max_escape_rate;
    est
}
