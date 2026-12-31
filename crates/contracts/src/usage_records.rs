#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageTurn {
    pub agent_id: String,
    pub turn_id: String,
}

impl UsageTurn {
    pub fn from_work(work: &crate::platform_tree_records::WorkIdentity) -> Option<Self> {
        Some(Self {
            agent_id: work.agent_id.clone(),
            turn_id: work.turn_id.clone()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaIdentity {
    pub project_id: String,
    pub runtime_or_route_id: String,
    pub opaque_source_id: String,
    pub pool: String,
    pub window: String,
    pub model_scope: Option<String>,
}

/// A quota group: the pool a reading belongs to, optionally scoped to one
/// model. `model_scope: None` means the whole pool (all models in it).
/// Holds and readings are keyed by this type, never by runtime alone, so a
/// runtime with several groups (for example an agy runtime whose Gemini
/// models and Claude models draw on different pools) cannot express a
/// runtime-wide hold.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct QuotaGroup {
    pub pool: String,
    pub model_scope: Option<String>,
}

impl QuotaGroup {
    pub fn of(identity: &QuotaIdentity) -> Self {
        Self {
            pool: identity.pool.clone(),
            model_scope: identity.model_scope.clone(),
        }
    }

    /// Whether a hold on this group applies to a turn for `model`.
    /// A pool-wide group (`model_scope: None`) applies to every model;
    /// a model-scoped group applies only to the models it names (`a|b|c`).
    /// An empty scope identifies a display-only limit.
    pub fn applies_to(&self, model: Option<&str>) -> bool {
        crate::model_ids::SeatPool::new("", None, model, None)
            .matches_quota_scope(&[], self.model_scope.as_deref())
    }

    pub fn label(&self) -> String {
        match &self.model_scope {
            Some(scope) if !scope.is_empty() => format!("{}:{}", self.pool, scope),
            _ => self.pool.clone(),
        }
    }
}

/// Whether a vendor's name for a model ("Claude Opus 5.5") means the model a
/// turn asks for ("claude-opus-5-5"): the two are the same whole sequence of
/// words and numbers, never a part of one another. A name without any number
/// also means an id whose only further parts are numbers ("Gemini Neon",
/// "gemini-4-neon"). A provider prefix is no part of it. A level ending is
/// stripped only by the catalogue row that lists that level, before this
/// comparison sees the name.
pub(crate) fn names_model(name: &str, model: &str) -> bool {
    let parts = |text: &str| -> Vec<String> {
        text.split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|part| !part.is_empty())
            .map(str::to_ascii_lowercase)
            .collect()
    };
    let named = parts(name);
    let asked = parts(model.rsplit(['/', ':']).next().unwrap_or(model));
    let number = |part: &String| part.bytes().all(|byte| byte.is_ascii_digit());
    if named.is_empty() {
        false
    } else if named.iter().any(number) {
        named == asked
    } else {
        named == asked || asked.iter().filter(|part| !number(part)).eq(named.iter())
    }
}

impl QuotaIdentity {
    pub fn group(&self) -> QuotaGroup {
        QuotaGroup::of(self)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolModelAssociation {
    pub pool: String,
    pub model_scope: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageBinding {
    pub project_id: String,
    pub runtime_or_route_id: String,
    pub opaque_source_binding: String,
    pub pool_model_associations: Vec<crate::usage_records::PoolModelAssociation>,
    pub selected_at: std::time::SystemTime,
    pub assigned_at: Option<std::time::SystemTime>,
    pub statuses: std::collections::BTreeMap<String, String>,
    pub agent_id: Option<String>,
    pub current_turn: Option<String>,
    pub latest_admitted_turn_start: Option<std::time::SystemTime>,
    pub configured: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeCapability {
    pub mode: String,
    pub capabilities: std::collections::BTreeMap<String, crate::proto_vocab::CapabilityLevel>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeCapabilityRecord {
    pub runtime_id: String,
    pub runtime_version: String,
    pub modes: Vec<crate::usage_records::ModeCapability>,
    pub probed_at: std::time::SystemTime,
    pub evidence_refs: Vec<String>,
}

pub fn usage_reading_capability_key() -> String {
    "usage-reading".to_string()
}

/// The one storage name of a runtime's sign-in on this computer: a
/// person has one sign-in per runtime, so one binding per runtime,
/// shared by all its seats. The turn writer and every reader (bare
/// usage, status, report, pacing, holds) build it with this one
/// function; no second key, and no digest of a program in it (the
/// digest stays an informational binding status, never the key).
pub fn signin_source_binding(runtime: &str) -> String {
    format!("{runtime}:signin")
}

#[derive(Clone, PartialEq, Eq)]
pub struct UsageLaunchContext {
    pub effective_os_identity: String,
    pub launch_context_ref: String,
    pub credential_reference: Option<String>,
    pub access_requirements: Vec<String>,
}

impl std::fmt::Debug for UsageLaunchContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsageLaunchContext")
            .field("effective_os_identity", &self.effective_os_identity)
            .field("launch_context_ref", &self.launch_context_ref)
            .field("credential_reference", &format_args!("<redacted>"))
            .field("access_requirements", &self.access_requirements)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeProbeContextInput {
    pub runtime: String,
    pub version_hash: String,
    pub manifest_revision: String,
    pub mode: String,
    pub protocol_version: Option<String>,
    pub os: String,
    pub arch: String,
    pub isolation_profile: String,
    pub auth_principal: String,
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResetSemantics {
    FixedReset,
    Rolling,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MeasurementBasis {
    Measured,
    Estimated,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadingCompleteness {
    Complete,
    Partial,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadingValidity {
    Valid,
    Stale,
    Invalid,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageSourceEvidence {
    pub source_id: String,
    pub source_version: Option<String>,
    pub runtime_version: Option<String>,
    pub probed_at: Option<std::time::SystemTime>,
    pub evidence_refs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QuotaReading {
    pub quota: crate::usage_records::QuotaIdentity,
    pub record_id: String,
    pub sequence: u64,
    pub observed_at_utc: std::time::SystemTime,
    pub used_percent: Option<f64>,
    pub remaining_percent: Option<f64>,
    pub reset_at_utc: Option<std::time::SystemTime>,
    pub reset_semantics: crate::usage_records::ResetSemantics,
    pub quota_episode_id: String,
    pub source_evidence: crate::usage_records::UsageSourceEvidence,
    pub basis: Option<crate::usage_records::MeasurementBasis>,
    pub completeness: crate::usage_records::ReadingCompleteness,
    pub validity: crate::usage_records::ReadingValidity,
    pub reason: Option<String>,
    pub history_incomplete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadAttemptStatus {
    Success,
    Partial,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadAttempt {
    pub attempt_id: String,
    pub observed_at_utc: std::time::SystemTime,
    pub status: crate::usage_records::ReadAttemptStatus,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageBindingHealth {
    pub project_id: String,
    pub opaque_source_binding: String,
    pub latest_attempt: crate::usage_records::ReadAttempt,
    pub last_success_at: Option<std::time::SystemTime>,
    pub failure_episode_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageReadSnapshot {
    pub binding: crate::usage_records::UsageBinding,
    pub readings: Vec<crate::usage_records::QuotaReading>,
    pub last_good_readings: Vec<crate::usage_records::QuotaReading>,
    pub attempts: Vec<crate::usage_records::ReadAttempt>,
    pub health: crate::usage_records::UsageBindingHealth,
    pub history: Vec<crate::usage_records::QuotaReading>,
    pub unknown_blocking_windows: Vec<String>,
    pub applicability_known: bool,
    pub effective_check_minutes: u64,
    pub observed_at_utc: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenCursor {
    pub source_identity: String,
    pub sequence: u64,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct TokenCounters {
    pub input_count: Option<u64>,
    pub output_count: Option<u64>,
    pub cache_read_count: Option<u64>,
    pub cache_write_count: Option<u64>,
    pub total_count: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenCoverageReason {
    AccountingDisabled,
    VersionUnpinned,
    CounterUnknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenCompleteness {
    pub total_unknown: bool,
    pub components_complete: bool,
    pub coverage_reasons: Vec<crate::usage_records::TokenCoverageReason>,
    pub other_reasons: Vec<String>,
    pub cache_schema: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenContribution {
    pub project_id: String,
    pub contribution_id: String,
    pub turn_id: String,
    pub cursor: crate::usage_records::TokenCursor,
    pub runtime_id: String,
    pub agent_id: String,
    pub task_id: Option<String>,
    pub model_id: Option<String>,
    pub event_at: std::time::SystemTime,
    pub committed_at: std::time::SystemTime,
    pub counters: crate::usage_records::TokenCounters,
    pub reported_total: Option<u64>,
    pub completeness: crate::usage_records::TokenCompleteness,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenIntervalCoverage {
    Complete,
    Partial,
    Unknown,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenInterval {
    pub previous_cursor: Option<crate::usage_records::TokenCursor>,
    pub high_water_cursor: Option<crate::usage_records::TokenCursor>,
    pub coverage: crate::usage_records::TokenIntervalCoverage,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenSnapshot {
    pub project_id: String,
    pub contributions: Vec<crate::usage_records::TokenContribution>,
    pub earliest_retained_cursor: Option<crate::usage_records::TokenCursor>,
    pub current_cursor: Option<crate::usage_records::TokenCursor>,
    pub coverage: crate::usage_records::TokenIntervalCoverage,
    pub reasons: Vec<String>,
    pub observed_at_utc: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingReadiness {
    pub opaque_source_binding: String,
    pub ready: Option<bool>,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EligibilitySnapshot {
    pub project_id: String,
    pub evaluated_bindings: Vec<String>,
    pub readiness: Vec<crate::usage_records::BindingReadiness>,
    pub eligible_agents: Option<Vec<String>>,
    pub eligible_queued_task_ids: Option<Vec<String>>,
    pub eligible_queued_task_count: Option<u64>,
    pub evaluation_id: String,
    pub observed_at_utc: std::time::SystemTime,
    pub unknown: bool,
    pub reasons: Vec<String>,
}
