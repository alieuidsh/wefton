mod cost;
mod draw;
mod estimate;
mod explore;
mod worker_trigger;

use wefton_feature_ports::model_tuning::DecisionKind;

#[derive(Debug, Clone, PartialEq)]
pub struct PoolUse {
    pub percent_used: Option<f64>,
    pub episode_changed: bool,
    pub plan_price: Option<wefton_feature_ports::model_tuning::PlanPrice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenUse {
    pub uncached_input: Option<u64>,
    pub cached_input: Option<u64>,
    pub output: Option<u64>,
    pub disjoint_cache: bool,
    pub complete: bool,
}

pub fn next_stronger_cell(
    current: &wefton_feature_ports::model_tuning::TuningCell,
    estimates: &[wefton_feature_ports::model_tuning::CellEstimate],
    policy: &crate::model_policy::ModelPolicy,
) -> Option<wefton_feature_ports::model_tuning::TuningCell> {
    explore::next_stronger_cell(current, estimates, policy)
}

pub fn advance_step(
    step: &wefton_feature_ports::model_tuning::ReviewerStep,
    stronger_results: &[wefton_feature_ports::model_tuning::ReviewMeasurement],
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> wefton_feature_ports::model_tuning::ReviewerStep {
    explore::advance_step(step, stronger_results, params)
}

#[derive(Debug, Clone, PartialEq)]
pub struct CandidateCell {
    pub cell: wefton_feature_ports::model_tuning::TuningCell,
    pub tier: Option<wefton_feature_ports::model_choice::Tier>,
    pub list_price: Option<f64>,
    pub excluded: Option<String>,
}

pub fn candidate_cells(
    slot: &wefton_feature_ports::model_tuning::TuningSlot,
    policy: &crate::model_policy::ModelPolicy,
    tiers: &wefton_feature_ports::model_choice::TierProjection,
    bound_runtimes: &[String],
    caps: &[wefton_feature_ports::model_tuning::TuningCap],
) -> Vec<crate::tuning::CandidateCell> {
    explore::candidate_cells(slot, policy, tiers, bound_runtimes, caps)
}

#[derive(Debug, Clone, PartialEq)]
pub struct TuningChoiceInput {
    pub slot: wefton_feature_ports::model_tuning::TuningSlot,
    pub estimates: Vec<wefton_feature_ports::model_tuning::CellEstimate>,
    pub current: Option<wefton_feature_ports::model_tuning::TuningCell>,
    pub results_since_change: Option<u32>,
    pub pin: Option<wefton_feature_ports::model_tuning::TuningPin>,
    pub batch: Option<String>,
    pub low_risk: bool,
    pub explored_in_batch: bool,
    pub review_k: Option<f64>,
    pub review_currency: Option<String>,
    pub review_minutes: Option<f64>,
    pub fix_cost: Option<f64>,
    pub fix_currency: Option<String>,
    pub fix_minutes: Option<f64>,
    pub automatic: bool,
    pub step: Option<wefton_feature_ports::model_tuning::ReviewerStep>,
    pub stronger: Option<wefton_feature_ports::model_tuning::TuningCell>,
    pub escape_on_current: bool,
    pub trigger_on_current: bool,
    pub cooldown_on_current: bool,
    pub stepped_over: Vec<wefton_feature_ports::model_tuning::TuningCell>,
    pub draws: Vec<f64>,
    pub worker_transition_context: Option<wefton_foundation::core_error::JsonValue>,
}

pub fn attempt_cost(
    channel: Option<wefton_feature_ports::model_choice::BillingChannel>,
    pool: Option<&crate::tuning::PoolUse>,
    tokens: Option<&crate::tuning::TokenUse>,
    price: Option<&crate::prices::ModelPrice>,
    price_revision: Option<&str>,
) -> wefton_feature_ports::model_tuning::AttemptCost {
    cost::attempt_cost(channel, pool, tokens, price, price_revision)
}

pub fn severity_of(text: &str) -> wefton_feature_ports::model_tuning::FindingSeverity {
    estimate::severity_of(text)
}

pub fn finding_load(
    counts: &wefton_feature_ports::model_tuning::SeverityCounts,
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> f64 {
    estimate::finding_load(counts, params)
}

pub fn decay_weight(age: u32, half_life_results: f64) -> f64 {
    estimate::decay_weight(age, half_life_results)
}

pub fn load_per_round(
    closed_failures: &[wefton_feature_ports::model_tuning::DispatchMeasurement],
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> f64 {
    estimate::load_per_round(closed_failures, params)
}

pub fn shadow_price(
    used_percent: f64,
    elapsed_percent: f64,
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> f64 {
    estimate::shadow_price(used_percent, elapsed_percent, params)
}

pub fn expected_cost(k_author: f64, k_review: f64, p: f64, r: f64) -> f64 {
    estimate::expected_cost(k_author, k_review, p, r)
}

pub fn expected_minutes(t_author: Option<f64>, t_review: f64, p: f64, r: f64) -> Option<f64> {
    estimate::expected_minutes(t_author, t_review, p, r)
}

pub fn objective(e: f64, expected_minutes: Option<f64>, lambda_per_minute: f64) -> Option<f64> {
    estimate::objective(e, expected_minutes, lambda_per_minute)
}

pub fn escape_rate(
    results: &[wefton_feature_ports::model_tuning::ReviewMeasurement],
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> Option<f64> {
    estimate::escape_rate(results, params)
}

pub fn audit_due(
    trigger_held: bool,
    triggered_ordinal: u64,
    audited: bool,
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> bool {
    estimate::audit_due(trigger_held, triggered_ordinal, audited, params)
}

pub fn pass_trigger(
    recent_passes: &[bool],
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> bool {
    estimate::pass_trigger(recent_passes, params)
}

pub fn mean_fix_cost(
    repairs: &[wefton_feature_ports::model_tuning::DispatchMeasurement],
) -> Option<f64> {
    estimate::mean_fix_cost(repairs)
}

pub fn mean_fix_minutes(
    repairs: &[wefton_feature_ports::model_tuning::DispatchMeasurement],
) -> Option<f64> {
    estimate::mean_fix_minutes(repairs)
}

pub fn reviewer_objective(
    mode: wefton_feature_ports::model_tuning::ObjectiveMode,
    k_review: Option<f64>,
    review_minutes: Option<f64>,
    escape_rate: f64,
    fix_cost: Option<f64>,
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> Option<f64> {
    estimate::reviewer_objective(
        mode,
        k_review,
        review_minutes,
        escape_rate,
        fix_cost,
        params,
    )
}

pub fn estimate_worker_cell(
    cell: &wefton_feature_ports::model_tuning::TuningCell,
    tier: Option<wefton_feature_ports::model_choice::Tier>,
    results: &[wefton_feature_ports::model_tuning::DispatchMeasurement],
    load_per_round: f64,
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> wefton_feature_ports::model_tuning::CellEstimate {
    estimate::estimate_worker_cell(cell, tier, results, load_per_round, params)
}

pub fn estimate_reviewer_cell(
    cell: &wefton_feature_ports::model_tuning::TuningCell,
    tier: Option<wefton_feature_ports::model_choice::Tier>,
    results: &[wefton_feature_ports::model_tuning::ReviewMeasurement],
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> wefton_feature_ports::model_tuning::CellEstimate {
    estimate::estimate_reviewer_cell(cell, tier, results, params)
}

pub fn beta_draw(alpha: f64, beta: f64, seed: u64, stream: u64) -> f64 {
    explore::beta_draw(alpha, beta, seed, stream)
}

pub fn decision_seed(
    project_id: &str,
    slot: &wefton_feature_ports::model_tuning::TuningSlot,
    batch: Option<&str>,
    tuning_revision: u64,
    decided_at: std::time::SystemTime,
) -> u64 {
    explore::decision_seed(project_id, slot, batch, tuning_revision, decided_at)
}

pub fn tuning_defaults() -> wefton_feature_ports::model_tuning::TuningParameters {
    explore::tuning_defaults()
}

pub fn choose_cell(
    input: &crate::tuning::TuningChoiceInput,
    params: &wefton_feature_ports::model_tuning::TuningParameters,
) -> wefton_feature_ports::model_tuning::TuningChoice {
    draw::choose_cell(input, params)
}
