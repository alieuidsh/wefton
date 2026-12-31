mod decimal;
mod snapshot_validate;

use decimal::is_decimal_text;

#[derive(Debug, Clone)]
pub struct Decimal {
    _text: String,
}

pub fn decimal(
    text: &str,
) -> Result<crate::model_choice::Decimal, wefton_foundation::core_error::WeftonError> {
    if is_decimal_text(text) {
        Ok(Decimal {
            _text: text.to_string(),
        })
    } else {
        Err(wefton_foundation::core_error::wefton_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "not a Decimal: expected a base-10 decimal string with at most 24 significant and 9 fractional digits",
            &std::collections::BTreeMap::new(),
            &wefton_foundation::redact::held_value_registry(),
        ))
    }
}

pub fn decimal_text(value: &crate::model_choice::Decimal) -> &str {
    &value._text
}

pub fn decimal_to_f64(value: &crate::model_choice::Decimal) -> f64 {
    value._text.parse::<f64>().unwrap_or(0.0)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tier {
    Top,
    Working,
    Light,
    High,
    Mid,
    Low,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskType {
    DesignDraft,
    Review,
    Implementation,
    TestRun,
    CodeFix,
    Build,
    MechanicalEdit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TierEvidenceSource {
    Registry,
    Discovery,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TierConfidence {
    Curated,
    Declared,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectiveTierSource {
    Human,
    Registry,
    Discovery,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogState {
    Listed,
    SuspectedRemoved,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TierEvidence {
    pub tier: crate::model_choice::Tier,
    pub source: crate::model_choice::TierEvidenceSource,
    pub source_ref: String,
    pub observed_at: std::time::SystemTime,
    pub revised_at: std::time::SystemTime,
    pub rule: String,
    pub version: String,
    pub confidence: crate::model_choice::TierConfidence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TierOverride {
    pub tier: crate::model_choice::Tier,
    pub actor: String,
    pub changed_at: std::time::SystemTime,
    pub reason: String,
    pub policy_revision: u64,
    pub event_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskTierMapEntries {
    pub design_draft: crate::model_choice::Tier,
    pub review: crate::model_choice::Tier,
    pub implementation: crate::model_choice::Tier,
    pub test_run: crate::model_choice::Tier,
    pub code_fix: crate::model_choice::Tier,
    pub build: crate::model_choice::Tier,
    pub mechanical_edit: crate::model_choice::Tier,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskTierMapProvenance {
    pub actor: String,
    pub changed_at: std::time::SystemTime,
    pub policy_revision: u64,
    pub event_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskTierMap {
    pub version: u32,
    pub entries: crate::model_choice::TaskTierMapEntries,
    pub provenance: Option<crate::model_choice::TaskTierMapProvenance>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TierRow {
    pub runtime_key: String,
    pub canonical_model_id: String,
    pub cli_id: String,
    pub effective_tier: Option<crate::model_choice::Tier>,
    pub untiered_reason: Option<String>,
    pub effective_source: crate::model_choice::EffectiveTierSource,
    pub evidence: Option<crate::model_choice::TierEvidence>,
    pub classification_override: Option<crate::model_choice::TierOverride>,
    pub conflicts: Vec<String>,
    pub catalog_state: crate::model_choice::CatalogState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TierProjection {
    pub version: u32,
    pub policy_revision: u64,
    pub registry_revision: String,
    pub rows: Vec<crate::model_choice::TierRow>,
}

pub trait TierSource: Send + Sync {
    fn tiers(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<crate::model_choice::TierProjection, wefton_foundation::core_error::WeftonError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateKind {
    Authority,
    BindingValidity,
    ModelValidity,
    Sensitivity,
    Session,
    Quota,
    Budget,
    ReviewDiversity,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateOutcome {
    Pass,
    Held,
    Refused,
    Unknown,
    NotApplicable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gate {
    pub gate: crate::model_choice::GateKind,
    pub owner: String,
    pub revision: u64,
    pub outcome: crate::model_choice::GateOutcome,
    pub project_id: String,
    pub actor: String,
    pub runtime_key: String,
    pub canonical_model_id: Option<String>,
    pub binding_id: String,
    pub task_id: Option<String>,
    pub request_scope: String,
    pub record_id: String,
    pub evaluation_id: String,
    pub observed_at: std::time::SystemTime,
    pub valid_until: std::time::SystemTime,
    pub reason: String,
    pub reset_at: Option<std::time::SystemTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestedChoice {
    pub task_type: Option<crate::model_choice::TaskType>,
    pub tier: Option<crate::model_choice::Tier>,
    pub runtime_key: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub require_tier: bool,
    pub task_class: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveChoice {
    pub task_type: Option<crate::model_choice::TaskType>,
    pub tier: Option<crate::model_choice::Tier>,
    pub runtime_key: String,
    pub model: Option<String>,
    pub cli_id: Option<String>,
    pub catalog_identity_reason: Option<String>,
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionSource {
    HumanDispatch,
    HumanTask,
    LeaderExplicit,
    Tuned,
    TaskMap,
    Legacy,
    RetainedF3,
    ProductRetained,
    UntieredFallback,
    /// The choice was reconstructed from current records; no historical
    /// selection event backs it. This is not a recorded spawn decision.
    Reconstructed,
    /// The choice recorded on the agent row at spawn time: model, tier,
    /// effort and reason as they were chosen then.
    SpawnRecorded,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProposedStage {
    Proposed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmittedStage {
    Admitted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProposedChoice {
    pub version: u32,
    pub choice_id: String,
    pub stage: crate::model_choice::ProposedStage,
    pub project_id: String,
    pub task_id: Option<String>,
    pub run_id: Option<String>,
    pub requested: crate::model_choice::RequestedChoice,
    pub effective: crate::model_choice::EffectiveChoice,
    pub recommended_tier: Option<crate::model_choice::Tier>,
    pub classification_reason: Option<String>,
    pub tier_reason: Option<String>,
    pub selection_source: crate::model_choice::SelectionSource,
    pub override_ref: Option<String>,
    pub actor: String,
    pub policy_revision: u64,
    pub map_version: u32,
    pub registry_revision: String,
    pub evidence_refs: Vec<String>,
    pub gate_outcomes: Vec<crate::model_choice::Gate>,
    pub proposed_at: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedChoice {
    pub version: u32,
    pub choice_id: String,
    pub stage: crate::model_choice::AdmittedStage,
    pub proposed_choice_id: String,
    pub proposed_body_hash: String,
    pub actual_request_id: String,
    pub request_message_id: String,
    pub task_id: Option<String>,
    pub run_id: String,
    pub admitted_at: std::time::SystemTime,
    pub requested: crate::model_choice::RequestedChoice,
    pub effective: crate::model_choice::EffectiveChoice,
    pub recommended_tier: Option<crate::model_choice::Tier>,
    pub classification_reason: Option<String>,
    pub tier_reason: Option<String>,
    pub selection_source: crate::model_choice::SelectionSource,
    pub override_ref: Option<String>,
    pub actor: String,
    pub policy_revision: u64,
    pub map_version: u32,
    pub registry_revision: String,
    pub evidence_refs: Vec<String>,
    pub gate_outcomes: Vec<crate::model_choice::Gate>,
    pub proposed_at: std::time::SystemTime,
    pub association: Option<crate::model_choice::Association>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverrideMode {
    Tier,
    Model,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskModelOverride {
    pub id: String,
    pub revision: u64,
    pub policy_revision: u64,
    pub project_id: String,
    pub task_id: String,
    pub mode: crate::model_choice::OverrideMode,
    pub tier: Option<crate::model_choice::Tier>,
    pub runtime_key: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub actor: String,
    pub changed_at: std::time::SystemTime,
    pub event_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChoiceOrigin {
    Explicit,
    Review,
    Queued,
    F3,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChoiceDimension {
    Runtime,
    Model,
    Effort,
    Tier,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutingRole {
    Author,
    Reviewer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutingReviewKind {
    Unit,
    CalibrationSample,
    StrongerCompanion,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchChannel {
    SubscriptionLogin,
    ApiKey,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutingSourceKind {
    Shipped,
    Researched,
    Ledger,
    Human,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutingEffortSource {
    Cli,
    ValidatedManifest,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutingPinScope {
    Agent(String),
    Class(String),
    Project,
    LegacySlot(crate::model_tuning::TuningSlot),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutingIdentity {
    pub runtime_key: String,
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutomaticScope {
    pub project_id: String,
    pub agent_id: String,
    pub runtime_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutingAuthor {
    pub identity: crate::model_choice::RoutingIdentity,
    pub tier: crate::model_choice::Tier,
    pub vendor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutingTierEvidence {
    pub value: crate::model_choice::Tier,
    pub source_kind: crate::model_choice::RoutingSourceKind,
    pub source_ref: String,
    pub date: std::time::SystemTime,
    pub verified: bool,
    pub source_revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutingEffortEvidence {
    pub levels: Vec<String>,
    pub source: crate::model_choice::RoutingEffortSource,
    pub observed_at: std::time::SystemTime,
    pub current: Option<String>,
    pub role_default: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutingCandidate {
    pub identity: crate::model_choice::RoutingIdentity,
    pub listing_revision: Option<u64>,
    pub available: Option<bool>,
    pub channel: Option<crate::model_choice::LaunchChannel>,
    pub channel_revision: Option<u64>,
    pub vendor: Option<String>,
    pub efforts: Option<crate::model_choice::RoutingEffortEvidence>,
    pub effort_required: bool,
    pub tier_provenance: Option<crate::model_choice::RoutingTierEvidence>,
    pub prices_complete: bool,
    pub sample_only: bool,
    pub rank: u32,
    pub research_task_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutingPin {
    pub scope: crate::model_choice::RoutingPinScope,
    pub model: Option<crate::model_choice::RoutingIdentity>,
    pub effort: Option<String>,
    pub event_id: String,
    pub reason: Option<String>,
    pub expires_at: Option<std::time::SystemTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceGateExpectation {
    pub identity: crate::model_choice::RoutingIdentity,
    pub binding_id: String,
    pub request_scope: String,
    pub gate: crate::model_choice::GateKind,
    pub owner: String,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutingSnapshotV1 {
    pub version: u32,
    pub routing_auto: bool,
    pub automatic: Option<crate::model_choice::AutomaticScope>,
    pub origin: crate::model_choice::ChoiceOrigin,
    pub retained: crate::model_choice::EffectiveChoice,
    pub human_dimensions: Vec<crate::model_choice::ChoiceDimension>,
    pub task_map: crate::model_choice::TaskTierMap,
    pub task_class: Option<String>,
    pub role: Option<crate::model_choice::RoutingRole>,
    pub audit_of: Option<String>,
    pub authors: Vec<crate::model_choice::RoutingAuthor>,
    pub effective_author: Option<u32>,
    pub review_kind: crate::model_choice::RoutingReviewKind,
    pub verified_companion: Option<crate::model_choice::RoutingIdentity>,
    pub class_map:
        std::collections::BTreeMap<String, (crate::model_choice::Tier, crate::model_choice::Tier)>,
    pub settings_revision: u64,
    pub decision_revision: Option<u64>,
    pub retained_request_ref: Option<String>,
    pub allowed_models: Vec<String>,
    pub denied_models: Vec<String>,
    pub restrictions_valid: bool,
    pub allow_api_key_models: bool,
    pub pins: Vec<crate::model_choice::RoutingPin>,
    pub tuning_pin_event_id: Option<String>,
    pub candidates: Vec<crate::model_choice::RoutingCandidate>,
    pub gate_expectations: Vec<crate::model_choice::ChoiceGateExpectation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedRoutingSnapshot {
    _value: crate::model_choice::RoutingSnapshotV1,
}

pub fn validate_routing_snapshot(
    _snapshot: crate::model_choice::RoutingSnapshotV1,
) -> Result<crate::model_choice::ValidatedRoutingSnapshot, wefton_foundation::core_error::WeftonError>
{
    snapshot_validate::validate(_snapshot)
}

pub fn routing_snapshot(
    _snapshot: &crate::model_choice::ValidatedRoutingSnapshot,
) -> &crate::model_choice::RoutingSnapshotV1 {
    &_snapshot._value
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChoiceWarningCode {
    TierReasonRequired,
    TaskTierMismatch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChoiceWarningDetail {
    ReasonMissing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceWarning {
    pub code: crate::model_choice::ChoiceWarningCode,
    pub detail: Option<crate::model_choice::ChoiceWarningDetail>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChoiceHoldReason {
    ClassMissing,
    MissingTier,
    TierUnknown,
    EffortEvidenceMissing,
    PinConflict,
    DiversityUnavailable,
    GatesUnavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChoiceCandidateStatus {
    CatalogCandidate,
    Eligible,
    Unavailable,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceCandidate {
    pub identity: crate::model_choice::RoutingIdentity,
    pub tier: Option<crate::model_choice::Tier>,
    pub status: crate::model_choice::ChoiceCandidateStatus,
    pub gates: Vec<crate::model_choice::Gate>,
    pub missing_gates: Vec<crate::model_choice::GateKind>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceHold {
    pub reason: crate::model_choice::ChoiceHoldReason,
    pub tier: Option<crate::model_choice::Tier>,
    pub role: Option<crate::model_choice::RoutingRole>,
    pub evidence_refs: Vec<String>,
    pub research_task_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceNotice {
    pub key: String,
    pub hold: crate::model_choice::ChoiceHold,
    pub research_task_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChoiceOutcome {
    Selected(Box<crate::model_choice::ProposedChoice>),
    Held(Vec<crate::model_choice::ChoiceHold>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceSelection {
    pub outcome: crate::model_choice::ChoiceOutcome,
    pub warnings: Vec<crate::model_choice::ChoiceWarning>,
    pub candidates: Vec<crate::model_choice::ChoiceCandidate>,
    pub notices: Vec<crate::model_choice::ChoiceNotice>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChoiceRequest {
    pub project_id: String,
    pub actor: String,
    pub task_id: Option<String>,
    pub agent_id: String,
    pub requested: crate::model_choice::RequestedChoice,
    pub tier_reason: Option<String>,
    pub classification_reason: Option<String>,
    pub evaluation_id: String,
    pub proposed_at: std::time::SystemTime,
    pub routing_context: crate::model_choice::ValidatedRoutingSnapshot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChoiceSelector {
    Task(String),
    Run(String),
}

pub trait ChoiceSource: Send + Sync {
    fn select(
        &self,
        _request: &crate::model_choice::ChoiceRequest,
        _tiers: &crate::model_choice::TierProjection,
        _capability: &[wefton_contracts::usage_records::RuntimeCapabilityRecord],
        _gates: &[crate::model_choice::Gate],
        _override: Option<&crate::model_choice::TaskModelOverride>,
    ) -> Result<crate::model_choice::ChoiceSelection, wefton_foundation::core_error::WeftonError>;
    fn admitted_choices(
        &self,
        _project_id: &str,
        _selector: &crate::model_choice::ChoiceSelector,
        _actor: &str,
    ) -> Result<Vec<crate::model_choice::AdmittedChoice>, wefton_foundation::core_error::WeftonError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanApplicability {
    pub q: wefton_contracts::usage_records::QuotaIdentity,
    pub episode_id: String,
    pub blocking: bool,
    pub evidence_id: String,
    pub observed_at: std::time::SystemTime,
    pub valid_until: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanBinding {
    pub binding_id: String,
    pub revision: u64,
    pub source_ref_id: String,
    pub applicability: Vec<crate::model_choice::PlanApplicability>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanTaskState {
    Proposed,
    Queued,
    Admitted,
    Running,
    Completed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskStatus {
    pub state: crate::model_choice::PlanTaskState,
    pub owner: Option<String>,
    pub record_id: Option<String>,
    pub revision: Option<u64>,
    pub request_id: Option<String>,
    pub retry_of_request_id: Option<String>,
    pub run_id: Option<String>,
    pub observed_at: Option<std::time::SystemTime>,
    pub valid_until: Option<std::time::SystemTime>,
    pub remaining_work: crate::model_choice::Decimal,
    pub additional_to_baseline: Option<bool>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkloadUnits {
    LeaderMinutes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkloadSegment {
    pub start_at: std::time::SystemTime,
    pub end_at: std::time::SystemTime,
    pub remaining_fraction: crate::model_choice::Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workload {
    pub units: crate::model_choice::WorkloadUnits,
    pub remaining: crate::model_choice::Decimal,
    pub concurrency_group: String,
    pub max_parallel: u32,
    pub segments: Vec<crate::model_choice::WorkloadSegment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DemandSource {
    LeaderEstimate,
    HumanCalibration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DemandUnits {
    PercentagePoints,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DemandShape {
    Uniform,
    AtEnd,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemandSegment {
    pub start_at: std::time::SystemTime,
    pub end_at: std::time::SystemTime,
    pub points: crate::model_choice::Decimal,
    pub uncertainty_pp: crate::model_choice::Decimal,
    pub shape: crate::model_choice::DemandShape,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlapInterval {
    pub start_at: std::time::SystemTime,
    pub end_at: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Overlap {
    pub owner: String,
    pub source_record_id: String,
    pub observed_at: std::time::SystemTime,
    pub valid_until: std::time::SystemTime,
    pub q: wefton_contracts::usage_records::QuotaIdentity,
    pub episode_id: String,
    pub forecast_id: String,
    pub interval: crate::model_choice::OverlapInterval,
    pub included_points: crate::model_choice::Decimal,
    pub included_uncertainty_pp: crate::model_choice::Decimal,
    pub basis: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Demand {
    pub id: String,
    pub q: wefton_contracts::usage_records::QuotaIdentity,
    pub episode_id: String,
    pub choice_id: String,
    pub source: crate::model_choice::DemandSource,
    pub source_id: String,
    pub revision: u64,
    pub actor: String,
    pub basis: String,
    pub observed_at: std::time::SystemTime,
    pub valid_until: std::time::SystemTime,
    pub runtime_key: String,
    pub model: String,
    pub tier: Option<crate::model_choice::Tier>,
    pub effort: Option<String>,
    pub units: crate::model_choice::DemandUnits,
    pub segments: Vec<crate::model_choice::DemandSegment>,
    pub overlap: Option<crate::model_choice::Overlap>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenEstimateSource {
    LeaderEstimate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BillingChannel {
    Api,
    Subscription,
    FreeRoute,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenEstimateCounts {
    pub uncached_input: crate::model_choice::Decimal,
    pub cached_input: crate::model_choice::Decimal,
    pub output: crate::model_choice::Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenEstimate {
    pub source: crate::model_choice::TokenEstimateSource,
    pub actor: String,
    pub source_id: String,
    pub revision: u64,
    pub observed_at: std::time::SystemTime,
    pub basis: String,
    pub counts: crate::model_choice::TokenEstimateCounts,
    pub uncertainty: crate::model_choice::TokenEstimateCounts,
    pub billing_channel: crate::model_choice::BillingChannel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanTask {
    pub task_id: String,
    pub choice: crate::model_choice::ProposedChoice,
    pub choice_hash: String,
    pub binding: crate::model_choice::PlanBinding,
    pub status: crate::model_choice::TaskStatus,
    pub workload: crate::model_choice::Workload,
    pub demand: Vec<crate::model_choice::Demand>,
    pub tokens: Option<crate::model_choice::TokenEstimate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchPlan {
    pub version: u32,
    pub plan_id: String,
    pub revision: u64,
    pub project_id: String,
    pub policy_revision: u64,
    pub registry_revision: String,
    pub created_at: std::time::SystemTime,
    pub content_hash: String,
    pub tasks: Vec<crate::model_choice::PlanTask>,
    pub outside_work_assumption: String,
    pub assumptions: Vec<String>,
}

pub trait BatchPlanSource: Send + Sync {
    fn normalize_plan(
        &self,
        _input: &crate::model_choice::BatchPlan,
    ) -> Result<crate::model_choice::BatchPlan, wefton_foundation::core_error::WeftonError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchDecision {
    Proceed,
    Revise,
    Postpone,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssociationState {
    Current,
    CheckStale,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Association {
    pub plan_id: String,
    pub revision: u64,
    pub plan_hash: Option<String>,
    pub plan_task_id: Option<String>,
    pub proposed_choice_id: Option<String>,
    pub check_id: Option<String>,
    pub check_body_hash: Option<String>,
    pub check_evaluated_at: Option<std::time::SystemTime>,
    pub check_valid_until: Option<std::time::SystemTime>,
    pub decision: Option<crate::model_choice::BatchDecision>,
    pub decision_actor: Option<String>,
    pub decision_reason: Option<String>,
    pub evidence_refs: Vec<String>,
    pub state: crate::model_choice::AssociationState,
    pub reason: Option<String>,
    pub workflow_reason: Option<String>,
}
