use super::attempt_proof::Completeness;
use super::attempt_reconcile::{self, ReconcileSource, Trigger};
use super::attempt_store::{self, FullNotice, OwnerEvidence};
use super::audited_claim::{self, ExhaustionPermit, RelayContext};
use super::ledger::{self, active_state, list_ledger, millis, ts_text, with_ledger_lock};
use super::{
    BudgetLedger, BudgetLimits, ExhaustionRequest, TurnReservation, TurnReservationRequest,
    budget_config_for,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::audit::{AuditRelayBudget, relay_audit_obligations};

fn unavailable(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "Turn admission is unavailable".into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

pub(super) trait Source: Completeness + ReconcileSource {
    fn owner(&self, request: &TurnReservationRequest) -> Result<OwnerEvidence, WeftonError>;
    fn audit(&self) -> Result<AuditInputs, WeftonError>;
}
pub(crate) struct AuditInputs {
    pub(crate) barrier: PathBuf,
    pub(crate) budget: AuditRelayBudget,
    pub(crate) elapsed: Box<dyn Fn() -> Duration>,
}
pub(super) struct Unavailable;
impl Completeness for Unavailable {
    fn complete(&self, _: &str, _: &str) -> Result<bool, WeftonError> {
        Err(unavailable("budget_admission_evidence_unavailable"))
    }
}
impl ReconcileSource for Unavailable {
    fn ensure_available(&self) -> Result<(), WeftonError> {
        Err(unavailable("budget_admission_evidence_unavailable"))
    }
    fn evidence(&self, _: &super::attempt_map::AttemptEntry) -> Result<OwnerEvidence, WeftonError> {
        Err(unavailable("budget_admission_evidence_unavailable"))
    }
    fn current_epoch(&self, _: &str, _: &str) -> Result<u64, WeftonError> {
        Err(unavailable("budget_admission_evidence_unavailable"))
    }
}
impl Source for Unavailable {
    fn owner(&self, _: &TurnReservationRequest) -> Result<OwnerEvidence, WeftonError> {
        Err(unavailable("budget_admission_evidence_unavailable"))
    }
    fn audit(&self) -> Result<AuditInputs, WeftonError> {
        Err(unavailable("budget_admission_evidence_unavailable"))
    }
}

fn validate_owner(
    request: &TurnReservationRequest,
    actor: &str,
    proof: &OwnerEvidence,
) -> Result<(), WeftonError> {
    let key = &proof.entry.key;
    if key.project != request.project_id
        || key.runtime != request.runtime_plugin_id
        || key.agent != request.agent_id
        || key.message != request.message_id
        || key.attempt != request.attempt
        || actor.is_empty()
        || proof.entry.work.attempt_id.is_empty()
    {
        return Err(unavailable("budget_attempt_identity_mismatch"));
    }
    if !matches!(
        proof.entry.state,
        super::attempt_map::AttemptState::New | super::attempt_map::AttemptState::NotSent
    ) || proof.entry.reconciled
    {
        return Err(unavailable("budget_attempt_effect_unresolved"));
    }
    Ok(())
}

pub(super) fn admit<S: Source>(
    ledger: &BudgetLedger,
    request: &TurnReservationRequest,
    limits: &BudgetLimits,
    actor: &str,
    source: &S,
) -> Result<TurnReservation, WeftonError> {
    attempt_reconcile::reconcile(
        ledger._state.store(),
        &request.project_id,
        request.now,
        Trigger::Reopen,
        source,
    )?;
    attempt_reconcile::reconcile(
        ledger._state.store(),
        &request.project_id,
        request.now,
        Trigger::Expiry,
        source,
    )?;
    let proof = source.owner(request)?;
    validate_owner(request, actor, &proof)?;
    if !source.complete(&request.project_id, &request.runtime_plugin_id)? {
        return Err(unavailable("budget_charge_history_incomplete"));
    }
    let mut audit = source.audit()?;
    let held = wefton_foundation::redact::held_value_registry();
    relay_audit_obligations(
        ledger._state.as_ref(),
        &audit.barrier,
        None,
        &held,
        &mut audit.budget,
        audit.elapsed.as_ref(),
    )?;
    let tail = ledger._state.audit().read_tail(1, &mut |_| {})?;
    let mut relay = || {
        relay_audit_obligations(
            ledger._state.as_ref(),
            &audit.barrier,
            None,
            &held,
            &mut audit.budget,
            audit.elapsed.as_ref(),
        )
    };
    let mut notice = FullNotice {
        actor,
        after_seq: tail.last().map_or(0, |row| row.seq),
        held: &held,
        relay: &mut relay,
    };
    attempt_store::put_with_notice(ledger._state.store(), &proof, &mut notice)?;
    let reservation = attempt_store::with_lock(ledger._state.store(), &request.project_id, || {
        ledger::reserve_with_proof(ledger, request, limits, source)
    })?;
    if !reservation.ok {
        let config = budget_config_for(limits, &request.runtime_plugin_id)
            .ok_or_else(|| unavailable("budget_claim_policy_unavailable"))?;
        let (epoch, window_key) = with_ledger_lock(ledger, &request.project_id, |store| {
            let rows = list_ledger(store, &request.project_id)?;
            let state = active_state(
                &rows,
                &request.runtime_plugin_id,
                &config,
                millis(request.now),
            );
            let window = match (config.window_minutes, state.oldest_ts) {
                (None, _) => format!("epoch:{}", state.epoch),
                (Some(_), Some(ts)) => ts_text(ts)?,
                _ => return Err(unavailable("budget_claim_window_unavailable")),
            };
            Ok((state.epoch, window))
        })?;
        let claim = ExhaustionRequest {
            project_id: request.project_id.clone(),
            runtime_plugin_id: request.runtime_plugin_id.clone(),
            agent_id: request.agent_id.clone(),
            message_id: request.message_id.clone(),
            actor: actor.into(),
            scope: reservation
                .scope
                .clone()
                .ok_or_else(|| unavailable("budget_claim_scope_unavailable"))?,
            used: Some(reservation.used),
            max: reservation.max,
            now: request.now,
        };
        let permit = ExhaustionPermit {
            request: &claim,
            limits,
            epoch,
            window_key: &window_key,
            completeness: source,
        };
        let mut context = RelayContext {
            barrier: &audit.barrier,
            held: &held,
            budget: &mut audit.budget,
            elapsed: audit.elapsed.as_ref(),
        };
        audited_claim::commit_and_relay(ledger, &permit, &mut context)?;
    }
    relay_audit_obligations(
        ledger._state.as_ref(),
        &audit.barrier,
        None,
        &held,
        &mut audit.budget,
        audit.elapsed.as_ref(),
    )?;
    Ok(reservation)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PoolAdmissionMode {
    Live,
    Fallback { daily_limit: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PoolAdmissionSpec {
    pub(crate) pool_key: String,
    pub(crate) mode: PoolAdmissionMode,
    pub(crate) sample_id: Option<String>,
    pub(crate) sample_observed_at_ms: Option<u64>,
    pub(crate) reset_at_ms: Option<u64>,
    pub(crate) source_generation: Option<String>,
    pub(crate) next_probe_ms: Option<u64>,
    pub(crate) decision: String,
}

#[allow(clippy::too_many_arguments)]
#[rustfmt::skip]
pub(crate) fn admit_with_held_lock(
    ledger: &BudgetLedger,
    request: &TurnReservationRequest,
    limits: &BudgetLimits,
    actor: &str,
    lock: &wefton_state_ports::store::project_lock::ProjectLock,
    completeness: &dyn Completeness,
    audit: AuditInputs,
) -> Result<TurnReservation, WeftonError> {
    admit_with_held_lock_and_pool(ledger, request, limits, actor, lock, completeness, audit, None)
}

#[allow(clippy::too_many_arguments)]
#[rustfmt::skip]
pub(crate) fn admit_with_held_lock_and_pool(
    ledger: &BudgetLedger,
    request: &TurnReservationRequest,
    limits: &BudgetLimits,
    actor: &str,
    lock: &wefton_state_ports::store::project_lock::ProjectLock,
    completeness: &dyn Completeness,
    mut audit: AuditInputs,
    pool: Option<&PoolAdmissionSpec>,
) -> Result<TurnReservation, WeftonError> {
    attempt_store::check_lock(lock, &request.project_id)?;
    let held = wefton_foundation::redact::held_value_registry();
    relay_audit_obligations(ledger._state.as_ref(), &audit.barrier, Some(&request.project_id), &held, &mut audit.budget, audit.elapsed.as_ref())?;
    let reservation = super::with_pending_pool_spec(pool, || {
        ledger::reserve_with_project_proof(ledger, request, limits, completeness, lock)
    })?;
    if !reservation.ok
        && let Some(config) = budget_config_for(limits, &request.runtime_plugin_id)
    {
        let (epoch, window_key) = with_ledger_lock(ledger, &request.project_id, |store| {
            let rows = list_ledger(store, &request.project_id)?;
            let state = active_state(&rows, &request.runtime_plugin_id, &config, millis(request.now));
            let window = match (config.window_minutes, state.oldest_ts) {
                (None, _) => format!("epoch:{}", state.epoch),
                (Some(_), Some(ts)) => ts_text(ts)?,
                _ => return Err(unavailable("budget_claim_window_unavailable")),
            };
            Ok((state.epoch, window))
        })?;
        let claim = ExhaustionRequest { project_id: request.project_id.clone(), runtime_plugin_id: request.runtime_plugin_id.clone(), agent_id: request.agent_id.clone(), message_id: request.message_id.clone(), actor: actor.into(), scope: reservation.scope.clone().ok_or_else(|| unavailable("budget_claim_scope_unavailable"))?, used: Some(reservation.used), max: reservation.max, now: request.now };
        let permit = ExhaustionPermit { request: &claim, limits, epoch, window_key: &window_key, completeness };
        let mut context = RelayContext { barrier: &audit.barrier, held: &held, budget: &mut audit.budget, elapsed: audit.elapsed.as_ref() };
        if let Err(mut err) = audited_claim::commit_and_relay_with_held_lock(ledger, lock, &permit, &mut context) {
            if err.details.get("reason") == Some(&JsonValue::String("budget_notice_delivery_pending".into())) {
                err.message = "Budget limit reached".into();
                err.details.insert("reason".into(), JsonValue::String("budget_limit_reached".into()));
                err.details.insert("notice_pending".into(), JsonValue::Bool(true));
            }
            return Err(err);
        }
    }
    if let Err(mut error) = relay_audit_obligations(
        ledger._state.as_ref(),
        &audit.barrier,
        Some(&request.project_id),
        &held,
        &mut audit.budget,
        audit.elapsed.as_ref(),
    ) {
        // Admission still owns the charge until it returns the reservation.
        if reservation.ok && let Err(refund) = ledger::refund_by_attempt_key(ledger, request) {
            error.details.insert("settlement_error".into(), JsonValue::String(format!("{:?}", refund.code)));
        }
        return Err(error);
    }
    Ok(reservation)
}

#[cfg(test)]
mod tests {
    use super::super::attempt_map::{AttemptEntry, AttemptKey, AttemptState};
    use super::*;
    use std::time::UNIX_EPOCH;
    fn request() -> TurnReservationRequest {
        TurnReservationRequest {
            project_id: "p".into(),
            runtime_plugin_id: "r".into(),
            agent_id: "a".into(),
            message_id: "m".into(),
            attempt: 1,
            now: UNIX_EPOCH,
        }
    }
    fn proof() -> OwnerEvidence {
        OwnerEvidence {
            entry: AttemptEntry {
                key: AttemptKey {
                    project: "p".into(),
                    runtime: "r".into(),
                    agent: "a".into(),
                    message: "m".into(),
                    attempt: 1,
                },
                work: super::super::attempt_map::test_work("p", "r", "a", "m", "w"),
                state: AttemptState::New,
                reconciled: false,
                epoch: 0,
                window_end: None,
            },
            reconciliation: false,
        }
    }
    #[test]
    fn production_source_and_mismatched_or_unresolved_owner_evidence_refuse() {
        let request = request();
        let mut proof = proof();
        assert_eq!(
            Unavailable
                .owner(&request)
                .err()
                .unwrap()
                .details
                .get("reason"),
            Some(&JsonValue::String(
                "budget_admission_evidence_unavailable".into()
            ))
        );
        validate_owner(&request, "agent:a", &proof).unwrap();
        proof.entry.key.message = "other".into();
        assert_eq!(
            validate_owner(&request, "agent:a", &proof)
                .unwrap_err()
                .details
                .get("reason"),
            Some(&JsonValue::String(
                "budget_attempt_identity_mismatch".into()
            ))
        );
        proof.entry.key.message = "m".into();
        proof.entry.state = AttemptState::Unknown;
        assert_eq!(
            validate_owner(&request, "agent:a", &proof)
                .unwrap_err()
                .details
                .get("reason"),
            Some(&JsonValue::String(
                "budget_attempt_effect_unresolved".into()
            ))
        );
    }
}

#[cfg(test)]
#[path = "../../tests/it/common/budget_fakes.rs"]
mod budget_fakes;
#[cfg(test)]
#[path = "../../tests/it/support/budget_map_admission.rs"]
mod integration_tests;
#[cfg(test)]
#[path = "pool_tests.rs"]
mod pool_tests;
