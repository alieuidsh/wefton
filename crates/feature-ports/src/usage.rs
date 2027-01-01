pub type NoticeBody = String;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationUsageFailure {
    pub runtime: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationUsageResult {
    pub rows: u64,
    pub failures: Vec<crate::usage::VerificationUsageFailure>,
}

/// Where the ledger learned that the pool is held. The reason a hold
/// is recorded with follows this source, never a guess from the error:
/// a recorded refusal is `quota` (it holds with paid room); only a
/// reading of usage is `measured_plan_limit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaHoldSource {
    /// A recorded vendor refusal (audit event `runtime.quota_exhausted`
    /// or a durable hold row).
    Refusal,
    /// A reading of usage at the plan limit.
    Reading,
    /// A person's own daily turn count.
    Counted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaHold {
    /// All full windows from the reading. The single window below names
    /// the reason displayed to the caller, never the scope of other limits.
    pub limits: Vec<wefton_contracts::vendor_fault::QuotaDeadline>,
    pub runtime: String,
    pub pool: String,
    /// The quota group this hold applies to. A hold is per group, never
    /// per runtime: a model outside this group is not held.
    pub quota_group: wefton_contracts::usage_records::QuotaGroup,
    pub window: String,
    pub exhausted: bool,
    pub resets_at: Option<std::time::SystemTime>,
    pub hint: String,
    pub source: QuotaHoldSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BudgetScope {
    Runtime,
    Agent,
}

#[derive(Debug)]
pub struct AdmissionToken {
    project_id: String,
    actor: String,
    work: wefton_contracts::platform_tree_records::WorkIdentity,
    _seal: (),
}

impl AdmissionToken {
    pub fn work(&self) -> &wefton_contracts::platform_tree_records::WorkIdentity {
        &self.work
    }

    pub fn matches(&self, project_id: &str, actor: &str) -> bool {
        self.project_id == project_id && self.actor == actor
    }
}

#[doc(hidden)]
pub fn __mint_from_session_grant(
    project_id: &str,
    actor: &str,
    work: &wefton_contracts::platform_tree_records::WorkIdentity,
) -> AdmissionToken {
    AdmissionToken {
        project_id: project_id.into(),
        actor: actor.into(),
        work: work.clone(),
        _seal: (),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnReservationRequest {
    pub project_id: String,
    pub runtime_plugin_id: String,
    pub agent_id: String,
    pub message_id: String,
    pub attempt: u32,
    pub now: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnReservation {
    pub ok: bool,
    pub reservation_id: Option<String>,
    pub used: u64,
    pub max: Option<u64>,
    pub window_start: Option<std::time::SystemTime>,
    pub window_ends: Option<std::time::SystemTime>,
    pub scope: Option<crate::usage::BudgetScope>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreTurnAdmission {
    Budget(crate::usage::TurnReservation),
    QuotaHeld(crate::usage::QuotaHold),
}

pub trait UsageService: Send + Sync {
    fn notice_body(
        &self,
        _candidate: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate,
    ) -> Result<crate::usage::NoticeBody, wefton_foundation::core_error::WeftonError>;
    fn check(
        &self,
        _request: &wefton_contracts::usage_check_records::CheckRequest,
        _now: std::time::SystemTime,
    ) -> Result<
        wefton_contracts::usage_check_records::UsageCheckResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn collect_for_verification(
        &self,
        _runtimes: &[String],
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<crate::usage::VerificationUsageResult, wefton_foundation::core_error::WeftonError>;
    fn quota_before_turn(
        &self,
        _project_id: &str,
        _actor: &str,
        _pool: &wefton_contracts::model_ids::SeatPool,
        _ignore_quota: bool,
        _now: std::time::SystemTime,
    ) -> Result<Option<crate::usage::QuotaHold>, wefton_foundation::core_error::WeftonError>;
    fn quota_peek(
        &self,
        _project_id: &str,
        _agent_id: Option<&str>,
        _pool: &wefton_contracts::model_ids::SeatPool,
        _now: std::time::SystemTime,
    ) -> Result<Option<crate::usage::QuotaHold>, wefton_foundation::core_error::WeftonError> {
        Ok(None)
    }
    /// Read the vendor's usage anew (never from the store cache) and return a
    /// hold if any window binding this pool is at 100% used / 0% remaining
    /// with a reset still ahead (or unknown). Returns `Ok(None)` if the fresh
    /// reading fails, is unavailable, or shows headroom.
    fn fresh_quota_exhausted(
        &self,
        _project_id: &str,
        _agent_id: Option<&str>,
        _pool: &wefton_contracts::model_ids::SeatPool,
        _ended_turn: Option<&str>,
        _now: std::time::SystemTime,
    ) -> Result<Option<crate::usage::QuotaHold>, wefton_foundation::core_error::WeftonError> {
        Ok(None)
    }
    /// Whether the project's human-set ceiling and this seat's current
    /// vendor counter allow admission beyond a measured plan limit.
    fn extra_plan_headroom(
        &self,
        _project_id: &str,
        _agent_id: Option<&str>,
        _pool: &wefton_contracts::model_ids::SeatPool,
        _refresh: bool,
        _now: std::time::SystemTime,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Ok(false)
    }
    fn budget_status(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn usage_status(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;

    fn admit_turn(
        &self,
        request: &TurnReservationRequest,
        actor: &str,
        pool: &wefton_contracts::model_ids::SeatPool,
        ignore_quota: bool,
        token: &AdmissionToken,
        lock: &wefton_state_ports::store::project_lock::ProjectLock,
    ) -> Result<PreTurnAdmission, wefton_foundation::core_error::WeftonError>;

    fn prepare_turn_usage(
        &self,
        _project_id: &str,
        _turn: Option<&wefton_contracts::usage_records::UsageTurn>,
        _pool: &wefton_contracts::model_ids::SeatPool,
        _ignore_quota: bool,
        _timeout_ms: Option<u64>,
        _now: std::time::SystemTime,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }
    fn refund_start_failure(
        &self,
        _request: &crate::usage::TurnReservationRequest,
        _reservation_id: &str,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError>;
}

#[cfg(test)]
mod admission_token_tests {
    #[test]
    fn token_binds_both_project_and_actor() {
        let token = crate::test_admission::token("p", "agent:a");
        assert!(token.matches("p", "agent:a"));
        assert!(!token.matches("other", "agent:a"));
        assert!(!token.matches("p", "agent:b"));
    }
}
