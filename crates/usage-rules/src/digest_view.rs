#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DigestViewKind {
    Preview,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuotaScope {
    AccountWide,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DigestForecastView {
    pub rate_points_per_hour: Option<f64>,
    pub projected_percent: Option<f64>,
    pub exhaustion_at: Option<std::time::SystemTime>,
    pub reason: Option<wefton_contracts::usage_outcome_records::NotProjectableReason>,
    pub sample_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DigestQuotaRow {
    pub q: wefton_contracts::usage_records::QuotaIdentity,
    pub used_percent: Option<f64>,
    pub remaining_percent: Option<f64>,
    pub reset_at: Option<std::time::SystemTime>,
    pub measured_at: Option<std::time::SystemTime>,
    pub age_seconds: Option<u64>,
    pub source: Option<String>,
    pub basis: Option<wefton_contracts::usage_records::MeasurementBasis>,
    pub health: Option<wefton_contracts::usage_records::ReadAttemptStatus>,
    pub forecast: crate::digest_view::DigestForecastView,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestEligibilityView {
    pub count: Option<u64>,
    pub observed_at: Option<std::time::SystemTime>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestUnusedView {
    pub value: Option<Vec<wefton_contracts::usage_outcome_records::UnusedAnnotation>>,
    pub observed_at: Option<std::time::SystemTime>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DigestPreview {
    pub version: u32,
    pub project_id: String,
    pub view: crate::digest_view::DigestViewKind,
    pub evaluation_id: String,
    pub evaluated_at: std::time::SystemTime,
    pub quota_scope: crate::digest_view::QuotaScope,
    pub quota_rows: Vec<crate::digest_view::DigestQuotaRow>,
    pub tokens: crate::token_interval::TokenSummary,
    pub eligibility: crate::digest_view::DigestEligibilityView,
    pub unused: crate::digest_view::DigestUnusedView,
    pub pending_digest_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DigestField {
    QuotaRows,
    Tokens,
    Eligibility,
    Unused,
    PendingDigestIds,
}

pub fn digest_fields() -> Vec<crate::digest_view::DigestField> {
    vec![
        DigestField::QuotaRows,
        DigestField::Tokens,
        DigestField::Eligibility,
        DigestField::Unused,
        DigestField::PendingDigestIds,
    ]
}

pub fn escape_value(value: &str) -> String {
    value.replace('\r', "\\r").replace('\n', "\\n")
}

pub fn display_round(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}
