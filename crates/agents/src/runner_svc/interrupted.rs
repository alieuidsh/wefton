//! A turn whose process ended without settling it: the runner that watched
//! it was killed, or the turn process died. Its message, run, agent and
//! running row are converged here, so accepted work is never stranded and a
//! dead turn never stays visible.
use super::*;
use wefton_messages::tasks_messages::recovery_ops::{
    InterruptedMessage, has_other_route_owner, recover_interrupted_message,
};
use wefton_messages::tasks_messages::route_owner::{
    ROUTE_TURN, early_route_end, owns_active_route,
};

const COLL_RUNS: &str = "runs";
/// The auditable identity recovery acts under; the requeue rule admits it.
const RECOVERY_ACTOR: &str = "recovery:runner";

/// Recover orphaned routes whether or not a runner wake exists for them.
pub fn recover_routed_messages(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    host: &dyn wefton_execution_ports::runner_host::RunnerHostPort,
    project: &str,
    agent: Option<&str>,
    dry: bool,
) -> Result<bool, WeftonError> {
    let settlement =
        wefton_messages::tasks_messages::recovery_settlement::production_settlement(state, clock);
    wefton_messages::tasks_messages::route_owner::recover_routes(
        &settlement,
        project,
        agent,
        host,
        dry,
        &wefton_usage::budget::prepare_route_interruption,
    )
}

/// The running row is the retry record for every step, including explicit stops.
pub fn settle_stopped_turn(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    project: &str,
    row: &StoredRecord,
) -> Result<Option<InterruptedMessage>, WeftonError> {
    settle_before_release(state, clock, project, row, |_| Ok(()))
}

/// Keep the wake until its exit evidence has either been recorded in
/// the request transaction or taken over by an independent route owner.
pub(super) fn settle_before_release(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    project: &str,
    row: &StoredRecord,
    record: impl FnOnce(Option<InterruptedMessage>) -> Result<(), WeftonError>,
) -> Result<Option<InterruptedMessage>, WeftonError> {
    let store = state.project_store(project)?;
    let run_id = field_str(row, "run_id").unwrap_or_default();
    let mut acknowledged = false;
    let message_id = field_str(row, "message_id").filter(|id| !id.is_empty());
    let message = match &message_id {
        Some(id) => store.get("messages", id)?,
        None => None,
    };
    let matches_wake = |current: &StoredRecord| {
        field_pid(current, "pid") == field_pid(row, "pid")
            && field_u64(current, "process_started_at") == field_u64(row, "process_started_at")
            && field_str(current, "run_id") == field_str(row, "run_id")
    };
    let routed = message
        .as_ref()
        .filter(|message| field_str(message, ROUTE_TURN).is_some());
    let _released_route = if let Some(message) = routed
        && field_str(message, "delivery_state").as_deref() == Some("QUEUED")
    {
        // A foreground session can take a released route while the watcher
        // finishes the old wake. Fence the run, claim and seat cleanup
        // against the same project lock used to bind the next route.
        let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(store, project)?;
        if !store
            .get("messages", &message.id)?
            .is_some_and(|fresh| fresh.version == message.version)
        {
            return Err(conflict(
                "the message route changed during wake cleanup",
                "message_route_changed",
                BTreeMap::new(),
            ));
        }
        Some(lock)
    } else {
        None
    };
    // The route transaction owns this wake and its seat until it commits.
    // A watcher holding the old wake after that commit has no work left.
    if let Some(message) = routed
        && (owns_active_route(message, &run_id)
            || store
                .get(COLL_RUNNING, &row.id)?
                .as_ref()
                .is_none_or(|current| !matches_wake(current)))
    {
        return Ok(Some(InterruptedMessage::OtherOwner));
    }
    let host_owns_route = routed.is_some_and(|message| {
        matches!(
            field_str(message, "delivery_state").as_deref(),
            Some("ROUTED" | "INJECTED")
        )
    });
    let outcome = if host_owns_route {
        // The independent route pass determines the exact host, even if the
        // stopped wake and a foreground review share the same logical run.
        Some(InterruptedMessage::OtherOwner)
    } else if let Some(message) = &message {
        match field_str(message, "delivery_state").as_deref() {
            Some("ROUTED" | "INJECTED" | "ACKNOWLEDGED")
                if has_other_route_owner(message, &run_id) =>
            {
                Some(InterruptedMessage::OtherOwner)
            }
            Some("QUEUED") if let Some(turn) = field_str(message, ROUTE_TURN) => {
                early_route_end(store, project, message, &run_id, &turn)?
                    .map(|_| InterruptedMessage::EarlyEnd)
            }
            Some("ACKNOWLEDGED") => {
                acknowledged = true;
                None
            }
            Some("ROUTED" | "INJECTED") => {
                let settlement =
                    wefton_messages::tasks_messages::recovery_settlement::production_settlement(
                        state.clone(),
                        clock,
                    );
                Some(recover_interrupted_message(
                    &settlement,
                    &message.id,
                    &run_id,
                    RECOVERY_ACTOR,
                )?)
            }
            _ => None,
        }
    } else {
        None
    };
    if _released_route.is_none() {
        record(outcome)?;
    }
    // Each step below asks for the state it wants, not for what an earlier one
    // returned: a round that finds any of them open does it. The running row,
    // which brings the round back here, goes last.
    let other_owner = outcome == Some(InterruptedMessage::OtherOwner);
    let waits = !other_owner
        && (outcome == Some(InterruptedMessage::EarlyEnd)
            || queued_review(store, message_id.as_deref())?
            || (message
                .as_ref()
                .is_some_and(|row| field_str(row, "delivery_state").as_deref() == Some("QUEUED"))
                && wefton_state_ports::effects::current(state.root_store())?.is_some()));
    if waits {
        run_waits_again(store, project, row, &run_id)?;
    } else if !run_id.is_empty() {
        finish_run(
            store,
            &run_id,
            acknowledged || matches!(outcome, Some(InterruptedMessage::Settled)),
        )?;
    }
    if !other_owner && let Some(agent_id) = field_str(row, "agent_id") {
        super::stall::release_agent(store, row, &agent_id)?;
    }
    // A delete+insert restarts the row version at 1, so a version-only
    // delete can remove a successor row. Settle only the row that was read:
    // pid, start identity and run must still match.
    match store.get(COLL_RUNNING, &row.id)? {
        Some(current) if matches_wake(&current) => {
            store.delete(COLL_RUNNING, &row.id, Some(current.version))?;
        }
        Some(_) => {
            return Err(conflict(
                "the running row changed during stop; refusing to settle it",
                "runner_row_replaced",
                BTreeMap::new(),
            ));
        }
        None => {}
    }
    Ok(outcome)
}

/// A start whose starter died mid-start: its message, run and agent
/// settle like any lost turn, then the starting row goes. Nothing is
/// started again: a withdrawn (dropped) message stays withdrawn, and a
/// queued one waits for the next ordinary wake.
pub(super) fn settle_abandoned_start(
    runner: &RunnerService,
    row: &StoredRecord,
) -> Result<Option<InterruptedMessage>, WeftonError> {
    let project_id = field_str(row, "project_id").unwrap_or_default();
    let outcome = settle_stopped_turn(
        runner._state.clone(),
        runner._clock.clone(),
        &project_id,
        row,
    )?;
    // Only the row that was read: run and message must still match, or a
    // new start owns this seat now.
    match runner._state.store().get(COLL_STARTING, &row.id)? {
        Some(current)
            if current.version == row.version
                && field_str(&current, "run_id") == field_str(row, "run_id")
                && field_str(&current, "message_id") == field_str(row, "message_id") =>
        {
            runner
                ._state
                .store()
                .delete(COLL_STARTING, &row.id, Some(current.version))?;
        }
        Some(_) => {
            return Err(conflict(
                "the starting row changed during recovery; refusing to settle it",
                "runner_row_replaced",
                BTreeMap::new(),
            ));
        }
        None => {}
    }
    super::daemon::record_audit(
        runner,
        "system:runner",
        "runner.turn_interrupted",
        &project_id,
        BTreeMap::from([("row".into(), JsonValue::String(row.id.clone()))]),
    )?;
    Ok(outcome)
}

pub(super) fn settle_interrupted_turn(
    runner: &RunnerService,
    row: &StoredRecord,
) -> Result<Option<InterruptedMessage>, WeftonError> {
    let project_id = field_str(row, "project_id").unwrap_or_default();
    let message_id = field_str(row, "message_id");
    let result = settle_stopped_turn(
        runner._state.clone(),
        runner._clock.clone(),
        &project_id,
        row,
    );
    let mut data = BTreeMap::from([("row".into(), JsonValue::String(row.id.clone()))]);
    if let Some(message_id) = message_id {
        data.insert("message".into(), JsonValue::String(message_id));
    }
    if let Ok(Some(outcome)) = &result {
        let label = match outcome {
            InterruptedMessage::Requeued => "requeued",
            InterruptedMessage::EarlyEnd => "early_end",
            InterruptedMessage::Settled => "settled",
            InterruptedMessage::Untouched => "untouched",
            InterruptedMessage::OtherOwner => "other_owner",
        };
        data.insert("outcome".into(), JsonValue::String(label.into()));
    }
    if let Err(error) = &result {
        let reason = match error.details.get("reason") {
            Some(JsonValue::String(reason)) => reason.clone(),
            _ => format!("{:?}", error.code),
        };
        data.insert(
            "outcome".into(),
            JsonValue::String("recovery_failed".into()),
        );
        data.insert("reason".into(), JsonValue::String(reason));
    }
    super::daemon::record_audit(
        runner,
        "system:runner",
        "runner.turn_interrupted",
        &project_id,
        data,
    )?;
    result
}

fn wake_run(
    store: &dyn wefton_state_ports::store::StorePort,
    run_id: &str,
) -> Result<Option<StoredRecord>, WeftonError> {
    // A wake run is keyed by its run id; an ask's run by its reservation,
    // naming the run id in its fields.
    if let Some(run) = store.get(COLL_RUNS, run_id)? {
        return Ok(Some(run));
    }
    match store.list_bounded(
        COLL_RUNS,
        &|row| field_str(row, "runId").as_deref() == Some(run_id),
        1,
        100_000,
    )? {
        wefton_state_ports::store::Bounded::Complete(mut rows) => Ok(rows.pop()),
        wefton_state_ports::store::Bounded::Exceeded { .. } => {
            Err(err(ErrorCode::Conflict, "ambiguous run", BTreeMap::new()))
        }
    }
}

/// A retry after delivery can use the durable acknowledgement even if run finalization failed.
fn finish_run(
    store: &dyn wefton_state_ports::store::StorePort,
    run_id: &str,
    acknowledged: bool,
) -> Result<(), WeftonError> {
    for _ in 0..2 {
        let Some(run) = wake_run(store, run_id)? else {
            return Ok(());
        };
        // Route recovery can give an ask's reservation back before this
        // cleanup sees the dead wake. A queued run is ready to be taken again.
        if field_str(&run, "status").as_deref() != Some("running") {
            return Ok(());
        }
        match store.update(COLL_RUNS, &run.id, Some(run.version), &mut |record| {
            let (status, reason) = if acknowledged {
                ("completed", "reply_settled")
            } else {
                ("interrupted", "turn_process_gone")
            };
            record
                .fields
                .insert("status".into(), JsonValue::String(status.into()));
            record
                .fields
                .insert("endReason".into(), JsonValue::String(reason.into()));
            Ok(Some(record.clone()))
        }) {
            Ok(_) => return Ok(()),
            Err(error) if matches!(error.code, ErrorCode::Conflict | ErrorCode::NotFound) => {}
            Err(error) => return Err(error),
        }
    }
    Err(err(
        ErrorCode::Conflict,
        "run interruption raced another writer",
        BTreeMap::new(),
    ))
}

/// Whether the turn's message is a review request that waits to be taken.
fn queued_review(
    store: &dyn wefton_state_ports::store::StorePort,
    message_id: Option<&str>,
) -> Result<bool, WeftonError> {
    let Some(id) = message_id.filter(|id| !id.is_empty()) else {
        return Ok(false);
    };
    Ok(store.get("messages", id)?.is_some_and(|message| {
        field_str(&message, "delivery_state").as_deref() == Some("QUEUED")
            && matches!(message.fields.get("body"), Some(JsonValue::Object(body))
                if body.get("kind") == Some(&JsonValue::String("review_request".into())))
    }))
}

/// A held request keeps the run it was assigned under, so a stopped turn
/// can only start again when that run waits once more and the dead turn's
/// claim on it is given back.
fn run_waits_again(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    row: &StoredRecord,
    run_id: &str,
) -> Result<(), WeftonError> {
    let agent_id = field_str(row, "agent_id").unwrap_or_default();
    if run_id.is_empty() || agent_id.is_empty() {
        return Ok(());
    }
    release_dead_claim(store, project, &agent_id, run_id)?;
    let message_id = field_str(row, "message_id").unwrap_or_default();
    if let Some(run) = wake_run(store, run_id)?
        && field_str(&run, "requestMessageId").as_deref() == Some(message_id.as_str())
        && matches!(
            field_str(&run, "status").as_deref(),
            Some("interrupted" | "running")
        )
    {
        store.update(COLL_RUNS, &run.id, Some(run.version), &mut |record| {
            record
                .fields
                .insert("status".into(), JsonValue::String("queued".into()));
            record.fields.remove("endReason");
            Ok(Some(record.clone()))
        })?;
    }
    Ok(())
}

/// The process is proven gone, so its attempt no longer owns the work: the
/// claim is retired, then a higher epoch fences whatever it might still write.
fn release_dead_claim(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    agent_id: &str,
    run_id: &str,
) -> Result<(), WeftonError> {
    let wefton_state_ports::store::Bounded::Complete(claims) = store.list_bounded(
        "recovery-dispatch-claims",
        &|claim| {
            field_str(claim, "projectId").as_deref() == Some(project)
                && field_str(claim, "agentId").as_deref() == Some(agent_id)
                && field_str(claim, "runId").as_deref() == Some(run_id)
                && field_str(claim, "status").as_deref() != Some("retired")
        },
        128,
        100_000,
    )?
    else {
        return Err(err(
            ErrorCode::LimitExceeded,
            "wake claim lookup exceeds its bound",
            BTreeMap::new(),
        ));
    };
    for claim in claims {
        store.update(
            "recovery-dispatch-claims",
            &claim.id,
            Some(claim.version),
            &mut |record| {
                record
                    .fields
                    .insert("status".into(), JsonValue::String("retired".into()));
                Ok(Some(record.clone()))
            },
        )?;
    }
    let scope_key = format!("{project}/{agent_id}/{run_id}");
    let Some(scope) = store.get("recovery-work-scope", &scope_key)? else {
        return Ok(());
    };
    if field_str(&scope, "activeAttemptId").is_none() {
        return Ok(());
    }
    store.update(
        "recovery-work-scope",
        &scope_key,
        Some(scope.version),
        &mut |record| {
            for name in ["ownerEpoch", "durableRevision"] {
                let next = field_u64(record, name).unwrap_or(1).saturating_add(1);
                record
                    .fields
                    .insert(name.into(), JsonValue::Number(JsonNumber::Unsigned(next)));
            }
            record
                .fields
                .insert("activeAttemptId".into(), JsonValue::Null);
            record.fields.remove("claimIntent");
            Ok(Some(record.clone()))
        },
    )?;
    Ok(())
}
