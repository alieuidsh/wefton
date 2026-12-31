use super::super::resource_turn;
use super::*;
use wefton_state_ports::store::{AuditedChange, StorePort, StoredRecord};

pub(super) fn finish_error(
    coordinator: &SessionCoordinator,
    claim: &DispatchClaimV1,
    error: &WeftonError,
) -> Result<(), WeftonError> {
    if error.code == ErrorCode::StaleEpoch
        && error.details.get("dispatch_retry_unsent") != Some(&JsonValue::Bool(true))
    {
        return Ok(());
    }
    let dispatch = &claim.dispatch;
    let project = &dispatch.project;
    let store = coordinator._store.project_store(project)?;
    let ledger = DispatchLedger::new(store, project);
    if ledger.end(&dispatch.dispatch_id)?.is_some() {
        return Ok(());
    }
    let value = |key| match error.details.get(key) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    };
    if super::super::model_retirement::refusal_recorded(error)
        || value("reason") == Some("model_refusal_uncommitted")
    {
        // A recorded refusal already transitioned the queue. A failed write
        // leaves the request for claim recovery.
        return Ok(());
    }
    if wefton_state_ports::effects::is_suspended(error)
        || error.details.get("dispatch_retry_unsent") == Some(&JsonValue::Bool(true))
        || value("requestDisposition") == Some("named_run_refused")
        || matches!(
            value("reason"),
            Some(
                "turn_quota_held"
                    | "runtime_quota_held"
                    | "runtime_rate_held"
                    | "model_retirement_hold"
                    | "disk_space_low"
                    | "worker_disk_floor_wait"
            )
        )
    {
        return requeue_waiting(
            store,
            &ledger,
            claim,
            epoch_ms(coordinator._clock.now()),
            error.details.get("steering_read_failure") == Some(&JsonValue::Bool(true)),
        );
    }
    if value("reason") == Some(resource_turn::UNAVAILABLE) && dispatch.grant_requirement.is_some() {
        let scope = coordinator
            .resource_ports
            .preflight(dispatch)
            .map(|(_, scope)| scope);
        resource_turn::blocked(
            coordinator,
            claim,
            scope.as_ref(),
            resource_turn::UNAVAILABLE,
        )?;
        return Ok(());
    }
    let (class, reason) = match (value("reason"), value("turn_status"), value("turn_reason")) {
        (Some("model_unknown"), _, _) => (EndClass::Failed, "model_not_found"),
        (_, Some("failed"), Some("model_not_found")) => (EndClass::Failed, "model_not_found"),
        (
            _,
            Some("timed_out"),
            Some(
                reason @ ("timeout_first_event"
                | "timeout_idle"
                | "timeout_tool"
                | "timeout_total"
                | "timeout_stall"),
            ),
        ) => (EndClass::TimedOut, reason),
        (_, Some("timed_out"), _) => (EndClass::TimedOut, "timeout_total"),
        (Some("dispatch_admission_expired"), _, _) => {
            (EndClass::Failed, "dispatch_admission_expired")
        }
        (Some("continuation_checkpoint_changed"), _, _) => {
            (EndClass::Failed, "continuation_checkpoint_changed")
        }
        (_, _, _) if error.code == ErrorCode::Forbidden => {
            (EndClass::Failed, "authorization_refused")
        }
        _ => (EndClass::Failed, "dispatch_failed"),
    };
    let now = coordinator._clock.now();
    let observed_at = epoch_ms(now);
    let staged = ledger
        .read_liveness_snapshot(&dispatch.dispatch_id)?
        .and_then(|row| row.staged_timeout);
    let evidence = match staged {
        Some(mut evidence) => {
            use wefton_contracts::stall_zero::CleanupV1;
            evidence.cleanup = Some(if value("cleanup") == Some("verified_stopped") {
                CleanupV1::VerifiedStopped
            } else {
                CleanupV1::CleanupUnconfirmed
            });
            evidence
        }
        None => TurnEndEvidenceV1 {
            agent: Some(
                dispatch
                    .target
                    .strip_prefix("agent:")
                    .unwrap_or(&dispatch.target)
                    .into(),
            ),
            turn_id: None,
            ended_at: observed_at,
            observed_at,
            class,
            reason: reason.into(),
            need: None,
            cleanup: None,
            reply_ref: None,
            result_ref: None,
            turn_outcome: None,
        },
    };
    coordinator
        ._services
        .finish_dispatch_failure(claim, evidence)?;
    Ok(())
}

/// Keep a refused request's original row, queue position and id.
pub(in crate::session_command) fn queued_message(
    store: &dyn StorePort,
    project: &str,
    target: &str,
    message_id: &str,
) -> Result<(StoredRecord, bool), WeftonError> {
    let stale = || turn_context_error(ErrorCode::StaleEpoch, "dispatch_claim_stale");
    let mut row = claim_message(store, project, target, message_id)?;
    match row.fields.get("delivery_state") {
        Some(JsonValue::String(state)) if state == "QUEUED" => return Ok((row, false)),
        Some(JsonValue::String(state)) if state == "ROUTED" => {}
        _ => return Err(stale()),
    }
    row.fields
        .insert("delivery_state".into(), JsonValue::String("QUEUED".into()));
    row.fields.remove("routed_at");
    row.fields
        .insert("outcome".into(), JsonValue::String("route_released".into()));
    Ok((row, true))
}

pub(in crate::session_command) fn claim_message(
    store: &dyn StorePort,
    project: &str,
    target: &str,
    message_id: &str,
) -> Result<StoredRecord, WeftonError> {
    let stale = || turn_context_error(ErrorCode::StaleEpoch, "dispatch_claim_stale");
    let row = store.get("messages", message_id)?.ok_or_else(stale)?;
    if row.fields.get("project_id") != Some(&JsonValue::String(project.into()))
        || row.fields.get("to") != Some(&JsonValue::String(target.into()))
    {
        return Err(stale());
    }
    Ok(row)
}

/// Preserve the request and queue position while admission waits.
fn requeue_waiting(
    store: &dyn StorePort,
    ledger: &DispatchLedger<'_>,
    claim: &DispatchClaimV1,
    now: u64,
    steering_read_failure: bool,
) -> Result<(), WeftonError> {
    use wefton_contracts::stall_zero::TurnSourceV1;
    let dispatch = &claim.dispatch;
    let lock =
        wefton_state_ports::store::project_lock::ProjectLock::acquire(store, &dispatch.project)?;
    let mut writes = Vec::new();
    if let TurnSourceV1::Message { message_id } = &claim.source {
        if dispatch.message_id.as_ref() != Some(message_id) {
            return Err(turn_context_error(
                ErrorCode::StaleEpoch,
                "dispatch_claim_stale",
            ));
        }
        let target = dispatch
            .target
            .strip_prefix("agent:")
            .unwrap_or(&dispatch.target);
        let (row, routed) = queued_message(store, &dispatch.project, target, message_id)?;
        if routed {
            wefton_messages::request::release_to_queue(store, &lock, row, now, &mut writes)?;
        }
        if steering_read_failure {
            let collection = "runner-wake-failures";
            let prior = store.get(collection, message_id)?;
            let mut fields = prior
                .as_ref()
                .map_or_else(Default::default, |row| row.fields.clone());
            let count = match fields.get("count") {
                Some(JsonValue::Number(number)) => number.as_u64().unwrap_or(0),
                _ => 0,
            }
            .saturating_add(1)
            .min(u64::from(u32::MAX));
            fields.insert(
                "count".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(count)),
            );
            fields.entry("episode_ms".into()).or_insert_with(|| {
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(now))
            });
            fields.insert(
                "project_id".into(),
                JsonValue::String(dispatch.project.clone()),
            );
            fields.insert(
                "error".into(),
                JsonValue::String("steering messages could not be read".into()),
            );
            fields.remove("refused");
            fields.remove("end_unknown");
            writes.push(match prior {
                Some(mut record) => {
                    record.fields = fields;
                    AuditedChange::Replace {
                        collection: collection.into(),
                        record,
                    }
                }
                None => AuditedChange::Insert {
                    collection: collection.into(),
                    record: wefton_state_ports::store::InsertRecord {
                        id: message_id.clone(),
                        fields,
                    },
                },
            });
        }
    }
    if let TurnSourceV1::Obligation { event_id } = &claim.source {
        writes.push(AuditedChange::Replace {
            collection: wefton_state_ports::stall_zero::WAKE_OBLIGATIONS.into(),
            record: super::super::model_retirement::queued_obligation(store, claim, event_id)?,
        });
    }
    requeue_claim(ledger, claim, now, writes)?;
    lock.release()
}

pub(in crate::session_command) fn requeue_claim(
    ledger: &DispatchLedger<'_>,
    claim: &DispatchClaimV1,
    now: u64,
    writes: Vec<AuditedChange>,
) -> Result<(), WeftonError> {
    let dispatch = &claim.dispatch;
    ledger.compare_and_swap(
        &dispatch.dispatch_id,
        dispatch.generation,
        &mut |current| {
            running_claim(current, claim, now)?;
            current.dispatch.generation =
                dispatch.generation.checked_add(1).ok_or_else(stale_claim)?;
            current.dispatch.phase = DispatchPhase::Queued;
            current.lease_until = None;
            Ok(())
        },
        writes,
    )?;
    Ok(())
}

pub(in crate::session_command) fn update_running_claim(
    ledger: &DispatchLedger<'_>,
    claim: &DispatchClaimV1,
    now: u64,
    writes: Vec<AuditedChange>,
) -> Result<(), WeftonError> {
    ledger.compare_and_swap(
        &claim.dispatch.dispatch_id,
        claim.dispatch.generation,
        &mut |current| running_claim(current, claim, now),
        writes,
    )?;
    Ok(())
}

fn stale_claim() -> WeftonError {
    turn_context_error(ErrorCode::StaleEpoch, "dispatch_claim_stale")
}

fn running_claim(
    current: &wefton_contracts::stall_zero::LivenessSnapshotV1,
    claim: &DispatchClaimV1,
    now: u64,
) -> Result<(), WeftonError> {
    if current.dispatch != claim.dispatch
        || current.source.as_ref() != Some(&claim.source)
        || current.dispatch.phase != DispatchPhase::Running
        || current.staged_timeout.is_some()
        || current.lease_until.is_none_or(|until| until <= now)
    {
        return Err(stale_claim());
    }
    Ok(())
}

pub(in crate::session_command) fn lease_for_catalogue(
    ledger: &DispatchLedger<'_>,
    claim: &DispatchClaimV1,
    now: u64,
) -> Result<(), WeftonError> {
    ledger.compare_and_swap(
        &claim.dispatch.dispatch_id,
        claim.dispatch.generation,
        &mut |current| {
            running_claim(current, claim, now)?;
            // A cold ACP discovery allows 30 seconds and a bounded close.
            current.lease_until = Some(now.saturating_add(45_000));
            Ok(())
        },
        Vec::new(),
    )?;
    Ok(())
}
