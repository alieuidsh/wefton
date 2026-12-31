use std::collections::BTreeMap;
use std::time::SystemTime;
use wefton_feature_ports::model_choice::{
    CatalogState, EffectiveTierSource, TaskType, Tier, TierProjection, TierRow,
};
use wefton_feature_ports::model_tuning::{
    AttemptCost, CapKind, CellEstimate, CostBasis, DispatchMeasurement, ObjectiveMode,
    ReviewMeasurement, ReviewerStep, SeverityCounts, StepReason, StepState, TuningCap, TuningCell,
    TuningRole, TuningSlot,
};
use wefton_model_rules::model_policy::{CatalogEntry, ModelAssignments, ModelPolicy};
use wefton_model_rules::prices::{ModelPrice, PriceVerified};
use wefton_model_rules::tuning::{
    advance_step, candidate_cells, reviewer_objective, tuning_defaults,
};
pub(crate) fn close(actual: Option<f64>, expected: f64) -> bool {
    actual.is_some_and(|value| (value - expected).abs() < 1e-4)
}

pub(crate) fn counts(blocker: u32, major: u32, low: u32, unknown: u32) -> SeverityCounts {
    SeverityCounts {
        blocker,
        major,
        low,
        unknown,
    }
}

pub(crate) fn cell_of(role: TuningRole, rt: &str, model: &str, effort: Option<&str>) -> TuningCell {
    TuningCell {
        role,
        runtime_key: rt.to_string(),
        model: model.to_string(),
        effort: effort.map(str::to_string),
    }
}

pub(crate) fn rc(rt: &str, model: &str, effort: Option<&str>) -> TuningCell {
    cell_of(TuningRole::Reviewer, rt, model, effort)
}

pub(crate) fn cost(amount: Option<(f64, &str)>) -> AttemptCost {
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

pub(crate) fn review(
    passed: bool,
    audited: bool,
    escape: Option<&str>,
    findings: SeverityCounts,
) -> ReviewMeasurement {
    ReviewMeasurement {
        project_id: "p1".to_string(),
        cell: rc("rt-b", "model-b", None),
        tier: Tier::Working,
        task_id: "t1".to_string(),
        artifact_id: "x1".to_string(),
        ledger_event_id: "e1".to_string(),
        admitted_choice_id: "ac1".to_string(),
        passed,
        findings,
        audited,
        audit_event_id: audited.then(|| "a1".to_string()),
        escape_event_id: escape.map(str::to_string),
        review_minutes: Some(8.0),
        cost: cost(Some((0.10, "USD"))),
        observed_at: SystemTime::UNIX_EPOCH,
    }
}

pub(crate) fn pass() -> ReviewMeasurement {
    review(true, false, None, counts(0, 0, 0, 0))
}

pub(crate) fn with_findings(findings: SeverityCounts) -> ReviewMeasurement {
    review(false, false, None, findings)
}

pub(crate) fn repair(amount: Option<(f64, &str)>, minutes: Option<f64>) -> DispatchMeasurement {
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

pub(crate) fn est(
    cell: TuningCell,
    tier: Option<Tier>,
    j: Option<f64>,
    list_price: Option<f64>,
    excluded: Option<&str>,
) -> CellEstimate {
    CellEstimate {
        cell,
        tier,
        results: 10,
        decayed_pass: 0.0,
        decayed_fail: 0.0,
        p_mean: 0.5,
        r: 1.0,
        k: None,
        currency: None,
        cost_basis: CostBasis::Unknown,
        shadow_price: None,
        minutes: None,
        list_price,
        escape_rate: None,
        e: None,
        t: None,
        j,
        meets_floor: true,
        excluded: excluded.map(str::to_string),
        reasons: Vec::new(),
    }
}

pub(crate) fn price(input: f64, output: f64) -> ModelPrice {
    ModelPrice {
        input_per_mtok: input,
        cached_input_per_mtok: None,
        output_per_mtok: output,
        currency: "USD".to_string(),
        source: "https://prices.example/models".to_string(),
        fetched_at: "2026-11-01".to_string(),
        verified: PriceVerified::Yes,
    }
}

pub(crate) fn entry(
    rt: &str,
    model: &str,
    efforts: &[&str],
    price: Option<ModelPrice>,
) -> CatalogEntry {
    CatalogEntry {
        cli: rt.to_string(),
        model: model.to_string(),
        efforts: efforts.iter().map(|e| e.to_string()).collect(),
        cli_id: None,
        price,
        effort_multipliers: None,
        tier_evidence: None,
        tier_override: None,
        available: None,
        discovery_source: None,
        raw_ids: Vec::new(),
        tier_provenance: None,
        price_provenance: None,
        usage_provenance: None,
        research_state: None,
        alias_for: None,
        probed_at: None,
        probed_binary_hash: None,
        probed_sign_in: None,
    }
}

pub(crate) fn fx0_policy() -> ModelPolicy {
    ModelPolicy {
        catalog: vec![
            entry(
                "rt-a",
                "model-a",
                &["medium", "high"],
                Some(price(2.0, 4.0)),
            ),
            entry("rt-a", "model-l", &["low"], Some(price(0.5, 1.5))),
            entry("rt-a", "model-u", &[], None),
            entry("rt-b", "model-b", &[], None),
            entry("rt-r", "model-r", &["high"], Some(price(3.0, 9.0))),
        ],
        assignments: ModelAssignments {
            leader: None,
            runtimes: BTreeMap::new(),
        },
        leader_agent_id: None,
        agent_overrides: BTreeMap::new(),
        task_tier_map: None,
        revision: 0,
        allowed_models: Vec::new(),
        denied_models: Vec::new(),
    }
}

pub(crate) fn tier_row(rt: &str, model: &str, tier: Option<Tier>) -> TierRow {
    TierRow {
        runtime_key: rt.to_string(),
        canonical_model_id: model.to_string(),
        cli_id: rt.to_string(),
        effective_source: if tier.is_some() {
            EffectiveTierSource::Registry
        } else {
            EffectiveTierSource::Unknown
        },
        untiered_reason: tier.is_none().then(|| "no_tier_evidence".to_string()),
        effective_tier: tier,
        evidence: None,
        classification_override: None,
        conflicts: Vec::new(),
        catalog_state: CatalogState::Listed,
    }
}

pub(crate) fn fx0_tiers() -> TierProjection {
    TierProjection {
        version: 1,
        policy_revision: 0,
        registry_revision: "r1".to_string(),
        rows: vec![
            tier_row("rt-a", "model-a", Some(Tier::Working)),
            tier_row("rt-a", "model-l", Some(Tier::Light)),
            tier_row("rt-a", "model-u", None),
            tier_row("rt-b", "model-b", Some(Tier::Working)),
            tier_row("rt-r", "model-r", Some(Tier::Top)),
        ],
    }
}

pub(crate) fn slot(role: TuningRole, tier: Tier) -> TuningSlot {
    TuningSlot {
        project_id: "p1".to_string(),
        role,
        tier,
    }
}

pub(crate) fn cap(
    id: &str,
    kind: CapKind,
    rt: &str,
    model: Option<&str>,
    effort: Option<&str>,
) -> TuningCap {
    TuningCap {
        cap_id: id.to_string(),
        kind,
        runtime_key: rt.to_string(),
        model: model.map(str::to_string),
        effort: effort.map(str::to_string),
        actor: "human:H".to_string(),
        changed_at: SystemTime::UNIX_EPOCH,
        event_id: "ev1".to_string(),
    }
}

pub(crate) fn labels(cells: &[wefton_model_rules::tuning::CandidateCell]) -> Vec<String> {
    let mut out: Vec<String> = cells
        .iter()
        .map(|c| {
            let excluded = c.excluded.as_ref().map(|e| format!("!{e}"));
            format!(
                "{}/{}/{}{}",
                c.cell.runtime_key,
                c.cell.model,
                c.cell.effort.as_deref().unwrap_or("none"),
                excluded.unwrap_or_default()
            )
        })
        .collect();
    out.sort();
    out
}

pub(crate) fn candidates(
    role: TuningRole,
    tier: Tier,
    bound: &[&str],
    caps: &[TuningCap],
) -> Vec<String> {
    let bound: Vec<String> = bound.iter().map(|b| b.to_string()).collect();
    let cells = candidate_cells(&slot(role, tier), &fx0_policy(), &fx0_tiers(), &bound, caps);
    labels(&cells)
}

pub(crate) fn open_step(state: StepState, done: u32, majors: u32) -> ReviewerStep {
    ReviewerStep {
        slot: slot(TuningRole::Reviewer, Tier::Top),
        base: rc("rt-b", "model-b", None),
        stronger: rc("rt-r", "model-r", Some("high")),
        reason: StepReason::PassTrigger,
        state,
        opened_by: "td_1".to_string(),
        window_target: 4,
        window_done: done,
        majors_found: majors,
    }
}

pub(crate) fn obj(
    mode: ObjectiveMode,
    k: Option<f64>,
    minutes: Option<f64>,
    q: f64,
    fix: Option<f64>,
) -> Option<f64> {
    reviewer_objective(mode, k, minutes, q, fix, &tuning_defaults())
}

pub(crate) fn advanced(results: &[ReviewMeasurement]) -> (StepState, u32, u32) {
    let next = advance_step(
        &open_step(StepState::Open, 0, 0),
        results,
        &tuning_defaults(),
    );
    (next.state, next.window_done, next.majors_found)
}
