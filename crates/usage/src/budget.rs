#[allow(dead_code)]
pub(crate) mod admission;
#[allow(dead_code)]
mod attempt_map;
#[allow(dead_code)]
mod attempt_proof;
#[allow(dead_code)]
pub(crate) mod attempt_reconcile;
#[allow(dead_code)]
mod attempt_store;
pub mod work_identity_store;

pub use attempt_map::{AttemptEntry, AttemptKey, AttemptState};
pub use attempt_store::{
    FullNotice, OwnerEvidence, ProjectBindingGuard, attempts_for_message_with_held_lock,
    prepare_attempt_resolution, prepare_route_interruption, recover_binding_locked,
    recover_binding_with_held_lock, write_binding_locked, write_binding_with_held_lock,
};
pub(crate) use attempt_store::{route_turn_ids, settle_not_sent_held};
#[allow(dead_code)]
mod audited_claim;
pub(crate) use admission::PoolAdmissionMode;
pub(crate) use admission::PoolAdmissionSpec;
mod config;
mod ledger;
mod notice;
mod pool_ledger;

std::thread_local! {
    static PENDING_POOL_SPEC: std::cell::RefCell<Option<PoolAdmissionSpec>> =
        const { std::cell::RefCell::new(None) };
}

pub(crate) fn with_pending_pool_spec<R>(
    pool: Option<&PoolAdmissionSpec>,
    f: impl FnOnce() -> R,
) -> R {
    struct Reset(Option<PoolAdmissionSpec>);
    impl Drop for Reset {
        fn drop(&mut self) {
            PENDING_POOL_SPEC.with(|cell| {
                *cell.borrow_mut() = self.0.take();
            });
        }
    }
    let prev =
        PENDING_POOL_SPEC.with(|cell| std::mem::replace(&mut *cell.borrow_mut(), pool.cloned()));
    let _guard = Reset(prev);
    f()
}

pub(crate) fn take_pending_pool_spec() -> Option<PoolAdmissionSpec> {
    PENDING_POOL_SPEC.with(|cell| cell.borrow_mut().take())
}

pub(crate) fn utc_midnight_ms(now_ms: u64) -> u64 {
    (now_ms / 86_400_000) * 86_400_000
}

pub(crate) fn next_utc_midnight_ms(now_ms: u64) -> u64 {
    utc_midnight_ms(now_ms).saturating_add(86_400_000)
}

pub(crate) fn ensure_pool_dir(
    state: &dyn wefton_state_ports::store::StatePorts,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use std::path::Path;
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    use wefton_state_ports::filesystem::{AcquisitionRequest, EntryKind};
    let data_dir = state.filesystem().bound_data_root()?;
    let pinned = state.filesystem().checked_path(&data_dir, false)?;
    pinned.check()?;
    pinned.check_parents()?;
    let identity = pinned.identity().ok_or_else(|| WeftonError {
        code: ErrorCode::IoError,
        message: "budget pool directory unavailable / 預算資源池目錄不可用".into(),
        details: std::collections::BTreeMap::new(),
    })?;
    if !matches!(identity.kind, EntryKind::Directory) {
        return Err(WeftonError {
            code: ErrorCode::IoError,
            message: "budget pool directory unavailable / 預算資源池目錄不可用".into(),
            details: std::collections::BTreeMap::new(),
        });
    }
    let boundary = state.filesystem().acquire(&AcquisitionRequest {
        registered_source: data_dir,
        authorized_identity: identity,
    })?;
    let made = (|| {
        for relative in ["budget", "budget/_pool"] {
            let path = Path::new(relative);
            if boundary.stat(path)?.is_none()
                && let Err(error) = boundary.create_private_directory(path)
                && boundary.stat(path)?.is_none()
            {
                return Err(error);
            }
        }
        Ok(())
    })();
    let closed = boundary.close();
    let _ = pinned.close();
    made.and(closed)
}

#[cfg(test)]
pub(crate) fn count_pool_turns_since_utc_midnight(
    ledger: &BudgetLedger,
    project_id: &str,
    runtime_plugin_id: &str,
    pool_key: &str,
    now: std::time::SystemTime,
) -> Result<u64, wefton_foundation::core_error::WeftonError> {
    count_pool_turns_since(
        ledger,
        project_id,
        runtime_plugin_id,
        pool_key,
        utc_midnight_ms(ledger::millis(now)),
    )
}

pub(crate) fn count_pool_turns_since(
    ledger: &BudgetLedger,
    project_id: &str,
    runtime_plugin_id: &str,
    pool_key: &str,
    day_start_ms: u64,
) -> Result<u64, wefton_foundation::core_error::WeftonError> {
    ledger::validate_project_id(project_id)?;
    let store = ledger._state.project_store(project_id)?;
    let rows = ledger::list_ledger(store, project_id)?;
    ledger::validate_reservations(&rows)?;
    pool_ledger::count_pool_turns_today(
        ledger,
        project_id,
        &rows,
        pool_key,
        runtime_plugin_id,
        day_start_ms,
    )
}

#[derive(Clone)]
pub struct BudgetLedger {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _messages: std::sync::Arc<dyn wefton_feature_ports::messages::MessageService>,
}

pub fn budget_ledger(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    messages: std::sync::Arc<dyn wefton_feature_ports::messages::MessageService>,
) -> crate::budget::BudgetLedger {
    BudgetLedger {
        _state: state,
        _agents: agents,
        _messages: messages,
    }
}

pub fn budget_lock_timeout_seconds() -> u64 {
    30
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetConfig {
    pub max_turns: u64,
    pub per_agent_max_turns: Option<u64>,
    pub window_minutes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BudgetOnExceed {
    Hold,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetLimits {
    pub runtimes: std::collections::BTreeMap<String, crate::budget::BudgetConfig>,
    pub default: Option<crate::budget::BudgetConfig>,
    pub on_exceed: crate::budget::BudgetOnExceed,
}

pub fn budget_limits(
    policy: &wefton_foundation::core_error::JsonValue,
) -> crate::budget::BudgetLimits {
    config::budget_limits(policy)
}

pub fn checked_budget_limits(
    policy: &wefton_foundation::core_error::JsonValue,
) -> Result<crate::budget::BudgetLimits, wefton_foundation::core_error::WeftonError> {
    config::checked_budget_limits(policy)
}

pub fn budget_config_for(
    limits: &crate::budget::BudgetLimits,
    runtime_plugin_id: &str,
) -> Option<crate::budget::BudgetConfig> {
    config::budget_config_for(limits, runtime_plugin_id)
}

pub fn resolve_budget_runtime(
    ledger: &crate::budget::BudgetLedger,
    project_id: &str,
    runtime: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    config::resolve_budget_runtime(ledger, project_id, runtime)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BudgetScope {
    Runtime,
    Agent,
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
    pub scope: Option<crate::budget::BudgetScope>,
}

pub fn reserve_turn(
    ledger: &crate::budget::BudgetLedger,
    request: &crate::budget::TurnReservationRequest,
    limits: &crate::budget::BudgetLimits,
) -> Result<crate::budget::TurnReservation, wefton_foundation::core_error::WeftonError> {
    ledger::validate_project_id(&request.project_id)?;
    ledger::reserve_turn(ledger, request, limits)
}

#[allow(dead_code)]
pub(crate) fn admit_with_owner(
    ledger: &BudgetLedger,
    request: &TurnReservationRequest,
    limits: &BudgetLimits,
    actor: &str,
) -> Result<TurnReservation, wefton_foundation::core_error::WeftonError> {
    admission::admit(ledger, request, limits, actor, &admission::Unavailable)
}

pub fn refund_start_failure(
    ledger: &crate::budget::BudgetLedger,
    request: &crate::budget::TurnReservationRequest,
    reservation_id: &str,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    ledger::validate_project_id(&request.project_id)?;
    ledger::refund_start_failure(ledger, request, reservation_id)
}

pub fn turn_counts(
    ledger: &crate::budget::BudgetLedger,
    project_id: &str,
) -> Result<std::collections::BTreeMap<String, u64>, wefton_foundation::core_error::WeftonError> {
    ledger::turn_counts(ledger, project_id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnDetail {
    pub id: String,
    pub agent_id: String,
    pub runtime: String,
    pub message_id: String,
    pub attempt: u32,
    pub started_at: std::time::SystemTime,
}

pub fn turn_details(
    ledger: &crate::budget::BudgetLedger,
    project_id: &str,
) -> Result<Vec<crate::budget::TurnDetail>, wefton_foundation::core_error::WeftonError> {
    turn_details_for(ledger._state.as_ref(), project_id)
}

pub(crate) fn turn_details_for(
    state: &dyn wefton_state_ports::store::StatePorts,
    project_id: &str,
) -> Result<Vec<TurnDetail>, wefton_foundation::core_error::WeftonError> {
    ledger::turn_details(state, project_id).map(|details| {
        details
            .into_iter()
            .map(|detail| crate::budget::TurnDetail {
                id: detail.id,
                agent_id: detail.agent_id,
                runtime: detail.runtime,
                message_id: detail.message_id,
                attempt: detail.attempt,
                started_at: detail.started_at,
            })
            .collect()
    })
}

pub(crate) fn refund_by_attempt_key(
    ledger: &crate::budget::BudgetLedger,
    request: &crate::budget::TurnReservationRequest,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    ledger::validate_project_id(&request.project_id)?;
    ledger::refund_by_attempt_key(ledger, request)
}

pub(crate) fn settle_stale_attempts_held(
    ledger: &BudgetLedger,
    lock: &wefton_state_ports::store::project_lock::ProjectLock,
    project_store: &dyn wefton_state_ports::store::StorePort,
    request: &TurnReservationRequest,
    current_work: &wefton_contracts::platform_tree_records::WorkIdentity,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    for entry in attempt_store::list_entries(project_store)? {
        if entry.key.project != request.project_id
            || entry.key.runtime != request.runtime_plugin_id
            || entry.key.agent != request.agent_id
            || entry.key.message != request.message_id
            || entry.key.attempt >= request.attempt
            || entry.state != AttemptState::New
            || entry.reconciled
            || entry.work == *current_work
        {
            continue;
        }
        let stale_request = TurnReservationRequest {
            project_id: entry.key.project.clone(),
            runtime_plugin_id: entry.key.runtime.clone(),
            agent_id: entry.key.agent.clone(),
            message_id: entry.key.message.clone(),
            attempt: entry.key.attempt,
            now: request.now,
        };
        if !refund_by_attempt_key(ledger, &stale_request)? {
            return Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::IntegrityFailure,
                message: "Budget reservation refund was not confirmed; the attempt was not settled (reason: budget_reservation_missing) / 預算保留退款未確認，嘗試未結清（原因：budget_reservation_missing）".into(),
                details: std::collections::BTreeMap::from([
                    ("reason".into(), wefton_foundation::core_error::JsonValue::String("budget_reservation_missing".into())),
                    ("message_zh_tw".into(), wefton_foundation::core_error::JsonValue::String("預算保留退款未確認，嘗試未結清".into())),
                ]),
            });
        }
        settle_not_sent_held(lock, project_store, &entry.key, &entry.work)?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldMessage {
    pub agent_id: String,
    pub oldest_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetStatus {
    pub channel: Option<String>,
    pub used: u64,
    pub max: Option<u64>,
    pub remaining: Option<u64>,
    pub window_start: Option<std::time::SystemTime>,
    pub window_ends: Option<std::time::SystemTime>,
    pub per_agent: std::collections::BTreeMap<String, u64>,
    pub held_messages: Vec<crate::budget::HeldMessage>,
}

pub fn budget_usage(
    ledger: &crate::budget::BudgetLedger,
    project_id: &str,
    runtime_plugin_id: &str,
    limits: &crate::budget::BudgetLimits,
    now: std::time::SystemTime,
) -> Result<crate::budget::BudgetStatus, wefton_foundation::core_error::WeftonError> {
    ledger::validate_project_id(project_id)?;
    ledger::budget_usage(ledger, project_id, runtime_plugin_id, limits, now)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetChannelGroup {
    pub runtimes: Vec<String>,
    pub used: u64,
    pub max: u64,
}

pub fn budget_by_channel(
    status: &std::collections::BTreeMap<String, crate::budget::BudgetStatus>,
) -> std::collections::BTreeMap<String, crate::budget::BudgetChannelGroup> {
    ledger::budget_by_channel(status)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetEpoch {
    pub runtime_plugin_id: String,
    pub epoch: u64,
}

pub fn reset_budget(
    ledger: &crate::budget::BudgetLedger,
    project_id: &str,
    runtime: &str,
    actor: &str,
    now: std::time::SystemTime,
) -> Result<crate::budget::BudgetEpoch, wefton_foundation::core_error::WeftonError> {
    ledger::validate_project_id(project_id)?;
    ledger::reset_budget(ledger, project_id, runtime, actor, now)
}

pub fn reset_budget_with_held_lock(
    ledger: &BudgetLedger,
    project_id: &str,
    runtime: &str,
    actor: &str,
    now: std::time::SystemTime,
    lock: &wefton_state_ports::store::project_lock::ProjectLock,
) -> Result<BudgetEpoch, wefton_foundation::core_error::WeftonError> {
    ledger::validate_project_id(project_id)?;
    ledger::reset_budget_with_held_lock(ledger, project_id, runtime, actor, now, lock)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExhaustionRequest {
    pub project_id: String,
    pub runtime_plugin_id: String,
    pub agent_id: String,
    pub message_id: String,
    pub actor: String,
    pub scope: crate::budget::BudgetScope,
    pub used: Option<u64>,
    pub max: Option<u64>,
    pub now: std::time::SystemTime,
}

pub fn announce_budget_exhausted(
    ledger: &crate::budget::BudgetLedger,
    request: &crate::budget::ExhaustionRequest,
    limits: &crate::budget::BudgetLimits,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    ledger::validate_project_id(&request.project_id)?;
    notice::announce_budget_exhausted(ledger, request, limits)
}
