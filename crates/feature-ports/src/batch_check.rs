#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchVerdict {
    Enough,
    Risk,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchCompleteness {
    Complete,
    Partial,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EligibilityResult {
    Known,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchAction {
    ProceedWithReason,
    RevisePlan,
    Postpone,
    AwaitReset,
    ObtainDemandEvidence,
    RepairReading,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WindowBasis {
    ForecastPlusEstimate,
    LowerBound,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputReference {
    pub item: String,
    pub record_id: Option<String>,
    pub observed_at: Option<std::time::SystemTime>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchEligibility {
    pub evaluation_id: String,
    pub observed_at: Option<std::time::SystemTime>,
    pub result: crate::batch_check::EligibilityResult,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CriticalPoint {
    pub at: std::time::SystemTime,
    pub baseline: crate::model_choice::Decimal,
    pub increment: crate::model_choice::Decimal,
    pub upper: crate::model_choice::Decimal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostResetDemand {
    pub points: Option<crate::model_choice::Decimal>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowCheck {
    pub q: wefton_contracts::usage_records::QuotaIdentity,
    pub episode_id: String,
    pub reading_id: Option<String>,
    pub health_id: Option<String>,
    pub forecast_id: Option<String>,
    pub source: Option<String>,
    pub measured_at: Option<std::time::SystemTime>,
    pub age_seconds: Option<crate::model_choice::Decimal>,
    pub reset_at: Option<std::time::SystemTime>,
    pub basis: crate::batch_check::WindowBasis,
    pub baseline_at_reset: Option<crate::model_choice::Decimal>,
    pub incremental_points: Option<crate::model_choice::Decimal>,
    pub uncertainty_pp: Option<crate::model_choice::Decimal>,
    pub upper_at_reset: Option<crate::model_choice::Decimal>,
    pub margin_pp: Option<crate::model_choice::Decimal>,
    pub verdict: crate::batch_check::BatchVerdict,
    pub reason: Option<String>,
    pub limiting: bool,
    pub task_demand_ids: Vec<String>,
    pub overlap_ids: Vec<String>,
    pub critical_points: Vec<crate::batch_check::CriticalPoint>,
    pub post_reset: crate::batch_check::PostResetDemand,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoneyBasis {
    CatalogTokenChargeEstimate,
    CatalogTokenValueEstimate,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoneyCompleteness {
    Complete,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PriceVerification {
    Verified(bool),
    FreeRoute,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceMoneyEstimate {
    pub choice_id: String,
    pub task_id: String,
    pub currency: Option<String>,
    pub basis: crate::batch_check::MoneyBasis,
    pub amount: Option<crate::model_choice::Decimal>,
    pub lower: Option<crate::model_choice::Decimal>,
    pub upper: Option<crate::model_choice::Decimal>,
    pub source: Option<String>,
    pub price_revision: Option<String>,
    pub price_fetched_at: Option<std::time::SystemTime>,
    pub price_verification: Option<crate::batch_check::PriceVerification>,
    pub workload_source_id: Option<String>,
    pub completeness: crate::batch_check::MoneyCompleteness,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrencyMoneyEstimate {
    pub currency: String,
    pub amount: Option<crate::model_choice::Decimal>,
    pub known_subtotal: crate::model_choice::Decimal,
    pub lower: Option<crate::model_choice::Decimal>,
    pub upper: Option<crate::model_choice::Decimal>,
    pub completeness: crate::batch_check::MoneyCompleteness,
    pub unknown_choice_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubscriptionBasis {
    SubscriptionMetadata,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionMetadata {
    pub choice_id: String,
    pub source: String,
    pub basis: crate::batch_check::SubscriptionBasis,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoneyResult {
    pub per_choice: Vec<crate::batch_check::ChoiceMoneyEstimate>,
    pub by_currency: Vec<crate::batch_check::CurrencyMoneyEstimate>,
    pub subscription_metadata: Vec<crate::batch_check::SubscriptionMetadata>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchCheck {
    pub version: u32,
    pub check_id: String,
    pub evaluation_id: String,
    pub evaluated_at: std::time::SystemTime,
    pub project_id: String,
    pub plan_id: String,
    pub plan_revision: u64,
    pub plan_hash: String,
    pub policy_revision: u64,
    pub registry_revision: String,
    pub input_refs: Vec<crate::batch_check::InputReference>,
    pub eligibility: crate::batch_check::BatchEligibility,
    pub verdict: crate::batch_check::BatchVerdict,
    pub completeness: crate::batch_check::BatchCompleteness,
    pub windows: Vec<crate::batch_check::WindowCheck>,
    pub limiting_qs: Vec<wefton_contracts::usage_records::QuotaIdentity>,
    pub money: crate::batch_check::MoneyResult,
    pub assumptions: Vec<String>,
    pub actions: Vec<crate::batch_check::BatchAction>,
    pub valid_until: Option<std::time::SystemTime>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FrozenBatchInputs {
    pub evaluation_id: String,
    pub readings: Vec<wefton_contracts::usage_records::UsageReadSnapshot>,
    pub health: Vec<wefton_contracts::usage_outcome_records::ReadHealthCandidate>,
    pub forecasts: Vec<wefton_contracts::usage_outcome_records::UsageForecast>,
    pub digests: Vec<wefton_contracts::usage_outcome_records::DigestInterval>,
    pub pacing: Vec<wefton_contracts::usage_outcome_records::PacingCandidate>,
    pub unused: Vec<wefton_contracts::usage_outcome_records::UnusedAnnotation>,
    pub eligibility: wefton_contracts::usage_records::EligibilitySnapshot,
}

pub trait BatchCheckSource: Send + Sync {
    fn evaluate(
        &self,
        _plan: &crate::model_choice::BatchPlan,
        _frozen_inputs: &crate::batch_check::FrozenBatchInputs,
    ) -> Result<crate::batch_check::BatchCheck, wefton_foundation::core_error::WeftonError>;
}
