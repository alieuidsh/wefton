mod adhoc;
mod verify_impl;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyRequest {
    pub task_id: String,
    pub project_id: Option<String>,
    pub actor: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReviewFreshness {
    Fresh,
    Stale,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyStatus {
    Fresh,
    Stale,
    Unverifiable,
    NoReview,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReviewVerification {
    pub review_id: String,
    pub reviewer_agent_id: Option<String>,
    pub verdict: Option<wefton_review_rules::review_directives::Verdict>,
    pub recorded_fingerprint: Option<wefton_foundation::core_error::JsonValue>,
    pub current_fingerprint: Option<wefton_foundation::core_error::JsonValue>,
    pub changed_paths: Vec<String>,
    pub status: crate::review_verify_cli::ReviewFreshness,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VerifyResult {
    pub task_id: String,
    pub status: crate::review_verify_cli::VerifyStatus,
    pub reason: Option<String>,
    pub reviews: Vec<crate::review_verify_cli::ReviewVerification>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdhocRequest {
    pub what: String,
    pub project_id: String,
    pub worker: Option<String>,
    pub actor: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdhocReviewOutcome {
    Reply(String),
    Blocker(String),
    OlderReply(String),
    StillRunning { reviewer_id: String, run_id: String },
}

#[derive(Clone)]
pub struct ReviewCli {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _sessions: std::sync::Arc<dyn wefton_feature_ports::sessions::SessionService>,
    _history: std::sync::Arc<crate::review_history::ReviewHistory>,
    _copies: std::sync::Arc<crate::review_copy::ReviewCopies>,
}

pub fn review_cli(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _sessions: std::sync::Arc<dyn wefton_feature_ports::sessions::SessionService>,
    _history: std::sync::Arc<crate::review_history::ReviewHistory>,
    _copies: std::sync::Arc<crate::review_copy::ReviewCopies>,
) -> crate::review_verify_cli::ReviewCli {
    ReviewCli {
        _state,
        _agents,
        _sessions,
        _history,
        _copies,
    }
}

pub fn verify_reviews(
    _cli: &crate::review_verify_cli::ReviewCli,
    _request: &crate::review_verify_cli::VerifyRequest,
) -> Result<crate::review_verify_cli::VerifyResult, wefton_foundation::core_error::WeftonError> {
    verify_impl::verify(_cli, _request)
}

pub fn verify_exit_code(_status: crate::review_verify_cli::VerifyStatus) -> i32 {
    match _status {
        VerifyStatus::Fresh | VerifyStatus::NoReview => 0,
        VerifyStatus::Stale => 3,
        VerifyStatus::Unverifiable => 1,
    }
}

pub fn adhoc_review(
    _cli: &crate::review_verify_cli::ReviewCli,
    _request: &crate::review_verify_cli::AdhocRequest,
) -> Result<crate::review_verify_cli::AdhocReviewOutcome, wefton_foundation::core_error::WeftonError>
{
    adhoc::run(_cli, _request)
}

pub fn adhoc_review_ceiling_ms() -> u64 {
    600_000
}

pub fn verify_exact_tip(
    state: &dyn wefton_state_ports::store::StatePorts,
    git: &dyn wefton_execution_ports::process::GitRunPort,
    request: &VerifyRequest,
) -> Result<
    wefton_feature_ports::review_freshness::Freshness,
    wefton_foundation::core_error::WeftonError,
> {
    verify_impl::verify_exact_tip(state, git, request).map(|display| display.freshness)
}

pub struct ExactTipDisplay {
    pub freshness: wefton_feature_ports::review_freshness::Freshness,
    pub failed_tip: Option<String>,
    pub promotion_hold: Option<String>,
}

pub fn verify_exact_tip_display(
    state: &dyn wefton_state_ports::store::StatePorts,
    git: &dyn wefton_execution_ports::process::GitRunPort,
    request: &VerifyRequest,
) -> Result<ExactTipDisplay, wefton_foundation::core_error::WeftonError> {
    verify_impl::verify_exact_tip(state, git, request)
}
