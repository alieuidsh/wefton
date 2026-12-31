use rand_chacha::ChaCha8Rng;
use rand_chacha::rand_core::{Rng, SeedableRng};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use wefton_feature_ports::model_choice::Tier;
use wefton_feature_ports::model_tuning::{
    CapKind, CellEstimate, StepState, TuningCap, TuningCell, TuningParameters, TuningRole,
};

pub(super) fn cmp_cell(a: &TuningCell, b: &TuningCell) -> Ordering {
    (&a.runtime_key, &a.model, &a.effort).cmp(&(&b.runtime_key, &b.model, &b.effort))
}

pub(super) fn known_first(a: Option<f64>, b: Option<f64>) -> Ordering {
    match (a, b) {
        (Some(x), Some(y)) => x.total_cmp(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}

pub(super) fn tier_up(tier: &Tier) -> Option<Tier> {
    match tier {
        Tier::Light => Some(Tier::Working),
        Tier::Working => Some(Tier::Top),
        Tier::Top => None,
        Tier::High | Tier::Mid | Tier::Low => None,
    }
}

pub fn next_stronger_cell(
    current: &wefton_feature_ports::model_tuning::TuningCell,
    estimates: &[wefton_feature_ports::model_tuning::CellEstimate],
    policy: &crate::model_policy::ModelPolicy,
) -> Option<wefton_feature_ports::model_tuning::TuningCell> {
    let usable: Vec<&CellEstimate> = estimates.iter().filter(|e| e.excluded.is_none()).collect();
    let next_effort = policy
        .catalog
        .iter()
        .find(|c| c.cli == current.runtime_key && c.model == current.model)
        .and_then(|entry| {
            let cur = current.effort.as_ref()?;
            let pos = entry.efforts.iter().position(|e| e == cur)?;
            entry.efforts.get(pos + 1)
        })
        .and_then(|next| {
            usable.iter().find(|e| {
                e.cell.runtime_key == current.runtime_key
                    && e.cell.model == current.model
                    && e.cell.effort.as_deref() == Some(next.as_str())
            })
        });
    if let Some(found) = next_effort {
        return Some(found.cell.clone());
    }
    let up = estimates
        .iter()
        .find(|e| e.cell == *current)
        .and_then(|e| e.tier.as_ref())
        .and_then(tier_up)?;
    let mut pool: Vec<&CellEstimate> = usable
        .iter()
        .copied()
        .filter(|e| e.tier.as_ref() == Some(&up))
        .collect();
    pool.sort_by(|a, b| {
        known_first(a.j, b.j)
            .then_with(|| {
                if a.j.is_none() && b.j.is_none() {
                    known_first(a.list_price, b.list_price)
                } else {
                    Ordering::Equal
                }
            })
            .then_with(|| cmp_cell(&a.cell, &b.cell))
    });
    pool.first().map(|e| e.cell.clone())
}

pub fn advance_step(
    step: &wefton_feature_ports::model_tuning::ReviewerStep,
    stronger_results: &[wefton_feature_ports::model_tuning::ReviewMeasurement],
    _params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> wefton_feature_ports::model_tuning::ReviewerStep {
    let mut next = step.clone();
    if step.state != StepState::Open {
        return next;
    }
    next.window_done = u32::try_from(stronger_results.len()).unwrap_or(u32::MAX);
    let majors = stronger_results
        .iter()
        .filter(|m| m.findings.blocker > 0 || m.findings.major > 0)
        .count();
    next.majors_found = u32::try_from(majors).unwrap_or(u32::MAX);
    next.state = if next.majors_found >= 1 {
        StepState::Confirmed
    } else if next.window_done >= next.window_target {
        StepState::Returned
    } else {
        StepState::Open
    };
    next
}

fn in_band(slot: &Tier, cell: &Tier) -> bool {
    !matches!(
        (slot, cell),
        (Tier::Top, Tier::Light) | (Tier::Light, Tier::Top)
    )
}

fn cap_covers(cap: &TuningCap, cell: &TuningCell) -> bool {
    cap.runtime_key == cell.runtime_key
        && match cap.kind {
            CapKind::NeverModel => cap.model.as_deref() == Some(cell.model.as_str()),
            CapKind::NeverEffort => cap.effort.is_some() && cap.effort == cell.effort,
        }
}

pub fn candidate_cells(
    slot: &wefton_feature_ports::model_tuning::TuningSlot,
    policy: &crate::model_policy::ModelPolicy,
    tiers: &wefton_feature_ports::model_choice::TierProjection,
    bound_runtimes: &[String],
    caps: &[wefton_feature_ports::model_tuning::TuningCap],
) -> Vec<super::CandidateCell> {
    let mut out = Vec::new();
    for entry in &policy.catalog {
        if !bound_runtimes.contains(&entry.cli) {
            continue;
        }
        let tier = tiers
            .rows
            .iter()
            .find(|r| r.runtime_key == entry.cli && r.canonical_model_id == entry.model)
            .and_then(|r| r.effective_tier.clone());
        if tier.as_ref().is_some_and(|t| !in_band(&slot.tier, t)) {
            continue;
        }
        let list_price = entry
            .price
            .as_ref()
            .map(|p| p.input_per_mtok + p.output_per_mtok);
        let efforts: Vec<Option<String>> = if entry.efforts.is_empty() {
            vec![None]
        } else {
            entry.efforts.iter().cloned().map(Some).collect()
        };
        for effort in efforts {
            let cell = TuningCell {
                role: slot.role.clone(),
                runtime_key: entry.cli.clone(),
                model: entry.model.clone(),
                effort,
            };
            let excluded = if tier.is_none() {
                Some("untiered".to_string())
            } else {
                caps.iter()
                    .find(|c| cap_covers(c, &cell))
                    .map(|c| format!("capped:{}", c.cap_id))
            };
            out.push(super::CandidateCell {
                cell,
                tier: tier.clone(),
                list_price,
                excluded,
            });
        }
    }
    out
}

pub(super) fn drawn_objective(
    c: &CellEstimate,
    p: f64,
    input: &crate::tuning::TuningChoiceInput,
    params: &TuningParameters,
    money: bool,
) -> f64 {
    let t = super::expected_minutes(c.minutes, input.review_minutes.unwrap_or(0.0), p, c.r);
    let j = if money {
        match (c.k, input.review_k) {
            (Some(k), Some(kr)) => super::objective(
                super::expected_cost(k, kr, p, c.r),
                t,
                params.lambda_per_minute,
            ),
            _ => None,
        }
    } else {
        t
    };
    j.unwrap_or(f64::INFINITY)
}

pub(super) fn no_eligible(
    ranked: &[CellEstimate],
    reviewer: bool,
    params: &TuningParameters,
) -> super::draw::Verdict {
    let mut seen: Vec<&CellEstimate> = ranked
        .iter()
        .filter(|e| e.excluded.is_none() && e.results >= params.min_results)
        .collect();
    if seen.iter().any(|e| e.meets_floor) {
        return super::draw::verdict(super::DecisionKind::NoData, None, "minutes_unknown", None);
    }
    seen.sort_by(|a, b| {
        let by_quality = if reviewer {
            a.escape_rate
                .unwrap_or(0.0)
                .total_cmp(&b.escape_rate.unwrap_or(0.0))
        } else {
            b.p_mean.total_cmp(&a.p_mean)
        };
        by_quality.then_with(|| cmp_cell(&a.cell, &b.cell))
    });
    match seen.first() {
        Some(best) => super::draw::verdict(
            super::DecisionKind::BelowFloor,
            Some(best.cell.clone()),
            "below_floor",
            None,
        ),
        None => super::draw::verdict(super::DecisionKind::NoData, None, "no_data", None),
    }
}

fn open01(rng: &mut ChaCha8Rng) -> f64 {
    const SCALE: f64 = (1_u64 << 53) as f64;
    let mut bytes = [0_u8; 8];
    rng.fill_bytes(&mut bytes);
    ((u64::from_le_bytes(bytes) >> 11) as f64) / SCALE
}

fn standard_normal(rng: &mut ChaCha8Rng) -> f64 {
    loop {
        let u = 2.0 * open01(rng) - 1.0;
        let v = 2.0 * open01(rng) - 1.0;
        let s = u * u + v * v;
        if s < 1.0 && s > 0.0 {
            return u * (-2.0 * s.ln() / s).sqrt();
        }
    }
}

fn gamma_draw(shape: f64, rng: &mut ChaCha8Rng) -> f64 {
    if shape >= 1.0 {
        let d = shape - 1.0 / 3.0;
        let c = 1.0 / (9.0 * d).sqrt();
        loop {
            let x = standard_normal(rng);
            let v = 1.0 + c * x;
            if v <= 0.0 {
                continue;
            }
            let v3 = v * v * v;
            let u = loop {
                let u = open01(rng);
                if u > 0.0 {
                    break u;
                }
            };
            let x2 = x * x;
            if u < 1.0 - 0.0331 * x2 * x2 {
                return d * v3;
            }
            if u.ln() < 0.5 * x2 + d * (1.0 - v3 + v3.ln()) {
                return d * v3;
            }
        }
    }
    let boosted = gamma_draw(shape + 1.0, rng);
    let u = loop {
        let u = open01(rng);
        if u > 0.0 {
            break u;
        }
    };
    boosted * u.powf(1.0 / shape)
}

pub fn beta_draw(alpha: f64, beta: f64, seed: u64, stream: u64) -> f64 {
    if !alpha.is_finite() || !beta.is_finite() || alpha <= 0.0 || beta <= 0.0 {
        return f64::NAN;
    }
    let mut rng = ChaCha8Rng::seed_from_u64(seed);
    rng.set_stream(stream);
    let x = gamma_draw(alpha, &mut rng);
    let y = gamma_draw(beta, &mut rng);
    x / (x + y)
}

fn json_string(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn time_text(time: std::time::SystemTime) -> String {
    let epoch = std::time::UNIX_EPOCH;
    let millis: i128 = match time.duration_since(epoch) {
        Ok(after) => after.as_nanos() as i128 / 1_000_000,
        Err(before) => -((before.duration().as_nanos() as i128 + 999_999) / 1_000_000),
    };
    let days = millis.div_euclid(86_400_000) as i64;
    let in_day = millis.rem_euclid(86_400_000) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    let (h, m, s, ms) = (
        in_day / 3_600_000,
        in_day / 60_000 % 60,
        in_day / 1000 % 60,
        in_day % 1000,
    );
    format!("{year:04}-{month:02}-{day:02}T{h:02}:{m:02}:{s:02}.{ms:03}Z")
}

pub fn decision_seed(
    project_id: &str,
    slot: &wefton_feature_ports::model_tuning::TuningSlot,
    batch: Option<&str>,
    tuning_revision: u64,
    decided_at: std::time::SystemTime,
) -> u64 {
    let role = match slot.role {
        TuningRole::Worker => "worker",
        TuningRole::Reviewer => "reviewer",
    };
    let tier = match slot.tier {
        Tier::Top => "top",
        Tier::Working => "working",
        Tier::Light => "light",
        Tier::High | Tier::Mid | Tier::Low => panic!("unsupported class tier"),
    };
    let batch = batch.map_or_else(|| "null".to_string(), json_string);
    let decided_at = json_string(&time_text(decided_at));
    let project = json_string(project_id);
    let body = format!(
        "{{\"batch\":{batch},\"decided_at\":{decided_at},\"project_id\":{project},\"role\":\"{role}\",\"tier\":\"{tier}\",\"tuning_revision\":{tuning_revision}}}"
    );
    let digest = Sha256::digest(body.as_bytes());
    let mut first = [0_u8; 8];
    for (dst, src) in first.iter_mut().zip(digest.iter()) {
        *dst = *src;
    }
    u64::from_be_bytes(first)
}

pub fn tuning_defaults() -> wefton_feature_ports::model_tuning::TuningParameters {
    TuningParameters {
        version: 1,
        half_life_results: 10.0,
        window_results: 50,
        prior_pass: 1.0,
        prior_fail: 1.0,
        weight_blocker: 3.0,
        weight_major: 1.0,
        weight_low: 0.25,
        weight_unknown: 1.0,
        load_per_round_default: 3.0,
        fix_rounds_prior: 1.0,
        lambda_per_minute: 0.05,
        quality_floor: 0.6,
        min_results: 3,
        escape_charge_multiplier: 3.0,
        audit_window: 6,
        audit_min_passes: 5,
        audit_every: 4,
        max_escape_rate: 0.1,
        shadow_min: 0.1,
        shadow_max: 10.0,
        step_window: 4,
        step_cooldown: 12,
        step_hold: 20,
    }
}
