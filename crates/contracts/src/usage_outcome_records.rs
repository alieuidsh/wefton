#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsageLifecycleKind {
    RunnerTick,
    LeaderTurnStart,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageLifecycleEvent {
    pub event_id: String,
    pub project_id: String,
    pub event: crate::usage_outcome_records::UsageLifecycleKind,
    pub current_leader_id: Option<String>,
    pub active_work: Option<bool>,
    pub evaluation_id: String,
    pub observed_at_utc: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForecastStatus {
    Projectable,
    NotProjectable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotProjectableReason {
    InvalidScope,
    FailedLatestRead,
    StaleLatestRead,
    InsufficientHistory,
    TruncatedHistory,
    MissingReset,
    FutureInvalidReset,
    UnsupportedRollingSemantics,
    ZeroRate,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageForecast {
    pub quota: crate::usage_records::QuotaIdentity,
    pub quota_episode_id: String,
    pub snapshot_at: std::time::SystemTime,
    pub measurement_at: Option<std::time::SystemTime>,
    pub selected_sample_ids: Vec<String>,
    pub rate_points_per_hour: Option<f64>,
    pub projected_percent: Option<f64>,
    pub exhaustion_at: Option<std::time::SystemTime>,
    pub status: crate::usage_outcome_records::ForecastStatus,
    pub reason: Option<crate::usage_outcome_records::NotProjectableReason>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnusedState {
    Unused,
    Paused,
    Unavailable,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnusedAnnotation {
    pub project_id: String,
    pub opaque_source_binding: String,
    pub agent_id: Option<String>,
    pub evaluation_id: String,
    pub observed_at_utc: std::time::SystemTime,
    pub state: crate::usage_outcome_records::UnusedState,
    pub latest_admitted_turn_start: Option<std::time::SystemTime>,
    pub activity_baseline_at: Option<std::time::SystemTime>,
    pub age_ms: Option<u64>,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PacingKind {
    Fast,
    Slow,
    Unused,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsageNoticeKind {
    ReadHealth,
    Fast,
    Slow,
    Unused,
    Digest,
    LegacyIdle,
    Threshold,
    Countdown,
    TokenHealth,
    Composite,
    DiskLow,
    RoutingHold,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsageNoticeKey {
    ReadHealth {
        project_id: String,
        source_binding: String,
        normalized_reason: String,
        failure_episode_id: String,
    },
    Pacing {
        kind: crate::usage_outcome_records::PacingKind,
        quota: crate::usage_records::QuotaIdentity,
        quota_episode_id: String,
    },
    Digest {
        project_id: String,
        digest_id: String,
    },
    Legacy {
        identity: String,
    },
    Composite {
        identity: String,
    },
    Routing {
        project_id: String,
        identity: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeDestinationRole {
    CurrentLeader,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CandidateEvidence {
    pub evaluation_id: String,
    pub observed_at_utc: std::time::SystemTime,
    pub readings: Vec<crate::usage_records::QuotaReading>,
    pub binding_health: Option<crate::usage_records::UsageBindingHealth>,
    pub forecast: Option<crate::usage_outcome_records::UsageForecast>,
    pub eligibility: Option<crate::usage_records::EligibilitySnapshot>,
    pub unused_annotations: Option<Vec<crate::usage_outcome_records::UnusedAnnotation>>,
    pub evidence_refs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageNoticeCandidate {
    pub key: crate::usage_outcome_records::UsageNoticeKey,
    pub kind: crate::usage_outcome_records::UsageNoticeKind,
    pub body: String,
    pub evidence_snapshot: crate::usage_outcome_records::CandidateEvidence,
    pub created_at_utc: std::time::SystemTime,
    pub destination_role: crate::usage_outcome_records::NoticeDestinationRole,
    pub initial_wake_request: bool,
    pub reset_at: Option<std::time::SystemTime>,
    pub latest_presentation_at: Option<std::time::SystemTime>,
}

pub type ReadHealthCandidate = crate::usage_outcome_records::UsageNoticeCandidate;

pub type PacingCandidate = crate::usage_outcome_records::UsageNoticeCandidate;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestInterval {
    pub project_id: String,
    pub digest_id: String,
    pub body: String,
    pub cursor_interval: crate::usage_records::TokenInterval,
    pub token_contributions: Vec<crate::usage_records::TokenContribution>,
    pub created_at_utc: std::time::SystemTime,
    pub durable_intent_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsageDeliveryStatus {
    Accepted,
    Pending,
    Delivered,
    Presented,
    Uncertain,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeKeyCoverage {
    pub key: crate::usage_outcome_records::UsageNoticeKey,
    pub local_record_id: String,
    pub status: crate::usage_outcome_records::UsageDeliveryStatus,
    pub presented_at: Option<std::time::SystemTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageDeliveryReceipt {
    pub key: crate::usage_outcome_records::UsageNoticeKey,
    pub local_record_id: String,
    pub status: crate::usage_outcome_records::UsageDeliveryStatus,
    pub accepted_at: Option<std::time::SystemTime>,
    pub delivered_at: Option<std::time::SystemTime>,
    pub presented_at: Option<std::time::SystemTime>,
    pub current_leader_id: Option<String>,
    pub covered_keys: Vec<crate::usage_outcome_records::NoticeKeyCoverage>,
    pub covered_interval_ids: Vec<String>,
    pub wake_requested_at: Option<std::time::SystemTime>,
    pub gate_refusal_reason: Option<String>,
    pub expired: bool,
    pub late_discovery: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryControlKind {
    Wake,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeEscalationIntent {
    pub kind: crate::usage_outcome_records::DeliveryControlKind,
    pub candidate_key: crate::usage_outcome_records::UsageNoticeKey,
    pub latest_presentation_at: std::time::SystemTime,
    pub requested_at: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CompositeUsageCandidate {
    pub candidate: crate::usage_outcome_records::UsageNoticeCandidate,
    pub covered_keys: Vec<crate::usage_outcome_records::UsageNoticeKey>,
    pub initial_wake_request: bool,
    pub latest_presentation_at: Option<std::time::SystemTime>,
}
