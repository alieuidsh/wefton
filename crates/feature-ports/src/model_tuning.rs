#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TuningRole {
    Worker,
    Reviewer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuningCell {
    pub role: crate::model_tuning::TuningRole,
    pub runtime_key: String,
    pub model: String,
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuningSlot {
    pub project_id: String,
    pub role: crate::model_tuning::TuningRole,
    pub tier: crate::model_choice::Tier,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FindingSeverity {
    Blocker,
    Major,
    Low,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeverityCounts {
    pub blocker: u32,
    pub major: u32,
    pub low: u32,
    pub unknown: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CostBasis {
    PoolPercent,
    TokenPrice,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanPrice {
    pub pool: String,
    pub window: String,
    pub currency: String,
    pub price_per_percent: crate::model_choice::Decimal,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AttemptCost {
    pub basis: crate::model_tuning::CostBasis,
    pub channel: Option<crate::model_choice::BillingChannel>,
    pub amount: Option<f64>,
    pub currency: Option<String>,
    pub percent_used: Option<f64>,
    pub price_revision: Option<String>,
    pub price_verified: Option<String>,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DispatchMeasurement {
    pub project_id: String,
    pub cell: crate::model_tuning::TuningCell,
    pub tier: crate::model_choice::Tier,
    pub task_type: crate::model_choice::TaskType,
    pub task_id: String,
    pub ledger_event_id: String,
    pub admitted_choice_id: String,
    pub run_id: Option<String>,
    pub batch: Option<String>,
    pub first_round_pass: bool,
    pub fix_rounds: Option<u32>,
    pub escalated: bool,
    pub findings: crate::model_tuning::SeverityCounts,
    pub turn_minutes: Option<f64>,
    pub cost: crate::model_tuning::AttemptCost,
    pub observed_at: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReviewMeasurement {
    pub project_id: String,
    pub cell: crate::model_tuning::TuningCell,
    pub tier: crate::model_choice::Tier,
    pub task_id: String,
    pub artifact_id: String,
    pub ledger_event_id: String,
    pub admitted_choice_id: String,
    pub passed: bool,
    pub findings: crate::model_tuning::SeverityCounts,
    pub audited: bool,
    pub audit_event_id: Option<String>,
    pub escape_event_id: Option<String>,
    pub review_minutes: Option<f64>,
    pub cost: crate::model_tuning::AttemptCost,
    pub observed_at: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TuningParameters {
    pub version: u32,
    pub half_life_results: f64,
    pub window_results: u32,
    pub prior_pass: f64,
    pub prior_fail: f64,
    pub weight_blocker: f64,
    pub weight_major: f64,
    pub weight_low: f64,
    pub weight_unknown: f64,
    pub load_per_round_default: f64,
    pub fix_rounds_prior: f64,
    pub lambda_per_minute: f64,
    pub quality_floor: f64,
    pub min_results: u32,
    pub escape_charge_multiplier: f64,
    pub audit_window: u32,
    pub audit_min_passes: u32,
    pub audit_every: u32,
    pub max_escape_rate: f64,
    pub shadow_min: f64,
    pub shadow_max: f64,
    pub step_window: u32,
    pub step_cooldown: u32,
    pub step_hold: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObjectiveMode {
    Money,
    Minutes,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CellEstimate {
    pub cell: crate::model_tuning::TuningCell,
    pub tier: Option<crate::model_choice::Tier>,
    pub results: u32,
    pub decayed_pass: f64,
    pub decayed_fail: f64,
    pub p_mean: f64,
    pub r: f64,
    pub k: Option<f64>,
    pub currency: Option<String>,
    pub cost_basis: crate::model_tuning::CostBasis,
    pub shadow_price: Option<f64>,
    pub minutes: Option<f64>,
    pub list_price: Option<f64>,
    pub escape_rate: Option<f64>,
    pub e: Option<f64>,
    pub t: Option<f64>,
    pub j: Option<f64>,
    pub meets_floor: bool,
    pub excluded: Option<String>,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecisionKind {
    Keep,
    Change,
    Explore,
    Pinned,
    NoData,
    BelowFloor,
    StepUp,
    StepDown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TuningChoice {
    pub kind: crate::model_tuning::DecisionKind,
    pub chosen: Option<crate::model_tuning::TuningCell>,
    pub mode: crate::model_tuning::ObjectiveMode,
    pub ranked: Vec<crate::model_tuning::CellEstimate>,
    pub draws: Vec<f64>,
    pub reason: String,
    pub step: Option<crate::model_tuning::ReviewerStep>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditDue {
    pub task_id: String,
    pub artifact_id: String,
    pub review_event_id: String,
    pub reviewer: crate::model_tuning::TuningCell,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepReason {
    PassTrigger,
    Escape,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepState {
    Open,
    Confirmed,
    Returned,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewerStep {
    pub slot: crate::model_tuning::TuningSlot,
    pub base: crate::model_tuning::TuningCell,
    pub stronger: crate::model_tuning::TuningCell,
    pub reason: crate::model_tuning::StepReason,
    pub state: crate::model_tuning::StepState,
    pub opened_by: String,
    pub window_target: u32,
    pub window_done: u32,
    pub majors_found: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuningPin {
    pub slot: crate::model_tuning::TuningSlot,
    pub cell: crate::model_tuning::TuningCell,
    pub actor: String,
    pub changed_at: std::time::SystemTime,
    pub event_id: String,
    pub scope: String,
    pub agent_id: Option<String>,
    pub task_class: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub reason: String,
    pub expires_at: Option<std::time::SystemTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapKind {
    NeverModel,
    NeverEffort,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuningCap {
    pub cap_id: String,
    pub kind: crate::model_tuning::CapKind,
    pub runtime_key: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub actor: String,
    pub changed_at: std::time::SystemTime,
    pub event_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuningSettings {
    pub project_id: String,
    pub revision: u64,
    pub pins: Vec<crate::model_tuning::TuningPin>,
    pub caps: Vec<crate::model_tuning::TuningCap>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TuningDecision {
    pub version: u32,
    pub decision_id: String,
    pub slot: crate::model_tuning::TuningSlot,
    pub task_type: crate::model_choice::TaskType,
    pub batch: Option<String>,
    pub low_risk: bool,
    pub automatic: bool,
    pub scope_runtime: Option<String>,
    pub kind: crate::model_tuning::DecisionKind,
    pub previous: Option<crate::model_tuning::TuningCell>,
    pub chosen: Option<crate::model_tuning::TuningCell>,
    pub current_changed: bool,
    pub mode: crate::model_tuning::ObjectiveMode,
    pub compared: Vec<crate::model_tuning::CellEstimate>,
    pub step: Option<crate::model_tuning::ReviewerStep>,
    pub seed: u64,
    pub draws: Vec<f64>,
    pub reason: String,
    pub actor: String,
    pub tuning_revision: u64,
    pub decided_at: std::time::SystemTime,
    pub event_id: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SlotView {
    pub slot: crate::model_tuning::TuningSlot,
    pub current: Option<crate::model_tuning::TuningCell>,
    pub pin: Option<crate::model_tuning::TuningPin>,
    pub step: Option<crate::model_tuning::ReviewerStep>,
    pub mode: crate::model_tuning::ObjectiveMode,
    pub ranked: Vec<crate::model_tuning::CellEstimate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuningCoverage {
    pub included: u64,
    pub total: u64,
    pub complete: bool,
    pub unattributed: u64,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TuningView {
    pub version: u32,
    pub project_id: String,
    pub tuning_revision: u64,
    pub parameters: crate::model_tuning::TuningParameters,
    pub slots: Vec<crate::model_tuning::SlotView>,
    pub decisions: Vec<crate::model_tuning::TuningDecision>,
    pub audits_due: Vec<crate::model_tuning::AuditDue>,
    pub coverage: crate::model_tuning::TuningCoverage,
    pub reviewer_statistics: Vec<wefton_foundation::core_error::JsonValue>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickRequest {
    pub project_id: String,
    pub role: crate::model_tuning::TuningRole,
    pub task_type: crate::model_choice::TaskType,
    pub batch: Option<String>,
    pub low_risk: bool,
    pub automatic: bool,
    pub scope_runtime: Option<String>,
    pub actor: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinRequest {
    pub project_id: String,
    pub role: crate::model_tuning::TuningRole,
    pub tier: crate::model_choice::Tier,
    pub cell: Option<crate::model_tuning::TuningCell>,
    pub expected_revision: u64,
    pub actor: String,
    pub scope: Option<String>,
    pub agent_id: Option<String>,
    pub task_class: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub reason: Option<String>,
    pub expires_at: Option<std::time::SystemTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapRequest {
    pub project_id: String,
    pub kind: Option<crate::model_tuning::CapKind>,
    pub runtime_key: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub remove_cap_id: Option<String>,
    pub expected_revision: u64,
    pub actor: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TuningRefusal {
    TuningInputInvalid,
    TuningCellInvalid,
    TuningPinCapped,
    TuningChanged,
    HumanRequired,
    ModelsActorRefused,
    TuningStoreUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuningMutationResult {
    pub settings: crate::model_tuning::TuningSettings,
    pub changed: bool,
}

pub trait TuningSource: Send + Sync {
    fn view(
        &self,
        _project_id: &str,
        _role: Option<crate::model_tuning::TuningRole>,
        _tier: Option<crate::model_choice::Tier>,
        _actor: &str,
    ) -> Result<crate::model_tuning::TuningView, wefton_foundation::core_error::WeftonError>;
    fn pick(
        &self,
        _request: &crate::model_tuning::PickRequest,
    ) -> Result<crate::model_tuning::TuningDecision, wefton_foundation::core_error::WeftonError>;
    fn pin(
        &self,
        _request: &crate::model_tuning::PinRequest,
    ) -> Result<crate::model_tuning::TuningMutationResult, wefton_foundation::core_error::WeftonError>;
    fn cap(
        &self,
        _request: &crate::model_tuning::CapRequest,
    ) -> Result<crate::model_tuning::TuningMutationResult, wefton_foundation::core_error::WeftonError>;
}
