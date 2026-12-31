use super::*;

pub(super) fn settle_exited_wake(watch: &WatchRequest, success: bool) -> bool {
    use wefton_contracts::stall_zero::DispatchPhase;
    let settle = || -> Result<bool, WeftonError> {
        let store = watch.store.project_store(&watch.project_id)?;
        let Some(snapshot) = super::super::watchdog::dispatch_for_run(store, &watch.run_id)? else {
            return Ok(true);
        };
        let dispatch = &snapshot.dispatch;
        if dispatch.phase == DispatchPhase::Queued {
            // The child already returned its claim to the queue.
            return Ok(true);
        }
        if dispatch.phase == DispatchPhase::Claimed && snapshot.resolved.is_none() {
            if let Some(message_id) = dispatch.message_id.as_deref()
                && store.get("messages", message_id)?.is_some_and(|message| {
                    wefton_messages::tasks_messages::route_owner::owns_active_route(
                        &message,
                        &watch.run_id,
                    )
                })
            {
                return Ok(false);
            }
            let now = watch
                .clock
                .now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default();
            let reason = if success {
                "wake_exited_without_turn"
            } else {
                "wake_child_failed"
            };
            super::super::watchdog::failed_wake(
                store,
                dispatch,
                now.as_millis().try_into().unwrap_or(u64::MAX),
                reason,
            )?;
        }
        let ledger = wefton_state_ports::stall_zero::DispatchLedger::new(store, &watch.project_id);
        Ok(ledger.end(&dispatch.dispatch_id)?.is_some())
    };
    settle().unwrap_or(false)
}

pub(super) fn released_absent(
    runner: &RunnerService,
    project: &str,
    row: &StoredRecord,
) -> Result<bool, WeftonError> {
    use wefton_contracts::stall_zero::{DispatchPhase, TurnSourceV1};
    use wefton_state_ports::stall_zero::DispatchLedger;
    use wefton_state_ports::store::AuditedChange;

    let store = runner._state.project_store(project)?;
    let Some(run) = field_str(row, "run_id") else {
        return Ok(false);
    };
    let Some(snapshot) = super::super::watchdog::dispatch_for_run(store, &run)? else {
        uncertain::remove(store, &row.id)?;
        return Ok(true);
    };
    if snapshot.dispatch.phase != DispatchPhase::Claimed
        || snapshot.resolved.is_some()
        || snapshot.started_at.is_some()
        || snapshot.dispatch.project != project
        || !matches!(snapshot.source, Some(TurnSourceV1::Message { .. }))
    {
        return Ok(false);
    }
    let ledger = DispatchLedger::new(store, project);
    let result = ledger.compare_and_swap(
        &snapshot.dispatch.dispatch_id,
        snapshot.dispatch.generation,
        &mut |current| {
            use wefton_state_ports::stall_zero::stall_error;
            if *current != snapshot {
                return Err(stall_error(ErrorCode::StaleEpoch, "wake dispatch changed"));
            }
            current.dispatch.generation =
                current.dispatch.generation.checked_add(1).ok_or_else(|| {
                    stall_error(ErrorCode::LimitExceeded, "dispatch generation exhausted")
                })?;
            current.dispatch.phase = DispatchPhase::Queued;
            current.lease_until = None;
            Ok(())
        },
        vec![AuditedChange::Delete {
            collection: uncertain::COLLECTION.into(),
            id: row.id.clone(),
            version: row.version,
        }],
    );
    match result {
        Ok(_) => Ok(true),
        Err(error) if matches!(error.code, ErrorCode::Conflict | ErrorCode::StaleEpoch) => {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

fn read_dispatch(
    store: RecordReader<'_>,
    project: &str,
    id: &str,
) -> Result<Option<wefton_contracts::stall_zero::LivenessSnapshotV1>, WeftonError> {
    use wefton_state_ports::stall_zero::{DISPATCHES, dispatch_snapshot};
    store
        .get(DISPATCHES, id)?
        .as_ref()
        .map(|row| dispatch_snapshot(row, project, id))
        .transpose()
}

pub(super) fn pending_obligation(
    store: RecordReader<'_>,
    rows: &[StoredRecord],
    project: &str,
    agent: &StoredRecord,
    now: u64,
    window: wefton_state_ports::effects::AdmissionWindow,
) -> Result<Option<Candidate>, WeftonError> {
    use wefton_contracts::stall_zero::{WakeObligationV1, WakeState};
    use wefton_state_ports::stall_zero::{decode, model_admission_window};
    let mut oldest: Option<WakeObligationV1> = None;
    for row in rows {
        let obligation: WakeObligationV1 = decode(row)?;
        if obligation.project == project
            && obligation.event_id == row.id
            && obligation
                .leader
                .strip_prefix("agent:")
                .unwrap_or(&obligation.leader)
                == agent.id
            && model_admission_window(agent, row, obligation.deadline, true)
                .is_some_and(|deadline| window.deadline(deadline) > now)
            && match &obligation.state {
                WakeState::Pending => true,
                WakeState::Claimed {
                    dispatch_id,
                    generation,
                } => read_dispatch(store, project, dispatch_id)?.is_some_and(|snapshot| {
                    snapshot.dispatch.phase == wefton_contracts::stall_zero::DispatchPhase::Queued
                        && snapshot.dispatch.generation == *generation
                }),
                _ => false,
            }
            && oldest
                .as_ref()
                .is_none_or(|prior| prior.deadline > obligation.deadline)
        {
            oldest = Some(obligation);
        }
    }
    Ok(oldest.map(|obligation| Candidate {
        agent_id: agent.id.clone(),
        message_id: obligation.event_id.clone(),
        seq: 0,
        from: "system:runner".into(),
        runtime: None,
        obligation: Some(obligation.event_id),
        dispatch_id: None,
    }))
}

pub(super) fn bound_queue_row(
    store: RecordReader<'_>,
    project: &str,
    candidate: &Candidate,
) -> Result<Option<wefton_contracts::stall_zero::LivenessSnapshotV1>, WeftonError> {
    use wefton_contracts::stall_zero::DispatchPhase;
    let Some(id) = &candidate.dispatch_id else {
        return Ok(None);
    };
    Ok(read_dispatch(store, project, id)?.filter(|snapshot| {
        let dispatch = &snapshot.dispatch;
        dispatch.phase == DispatchPhase::Queued
            && dispatch.message_id.as_deref() == Some(candidate.message_id.as_str())
            && dispatch
                .target
                .strip_prefix("agent:")
                .unwrap_or(&dispatch.target)
                == candidate.agent_id
    }))
}

pub(super) fn prepare_dispatch(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    candidate: &Candidate,
    now: u64,
    window: wefton_state_ports::effects::AdmissionWindow,
) -> Result<Option<wefton_contracts::stall_zero::LivenessSnapshotV1>, WeftonError> {
    if candidate.dispatch_id.is_some() {
        return bound_queue_row(RecordReader::Store(store), project, candidate);
    }
    super::super::watchdog::prepare_wake(
        store,
        project,
        &candidate.agent_id,
        &candidate.from,
        &candidate.message_id,
        candidate.obligation.as_deref(),
        (now, window),
    )
}

pub(in crate::runner_svc) fn close_owned(
    runner: &RunnerService,
    tree: wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    reason: &str,
) -> bool {
    use wefton_contracts::platform_tree_records::{
        TreeCloseMode, TreeCloseRequest, TreeCloseStatus,
    };
    runner
        ._process
        .close_tree(&TreeCloseRequest {
            interface_revision: tree.interface_revision.clone(),
            schema_version: tree.schema_version,
            request_id: tree.request_id.clone(),
            scope: tree.scope.clone(),
            reason_code: reason.into(),
            tree,
            mode: TreeCloseMode::Cancel,
            reason: reason.into(),
            deadline: wefton_contracts::platform_records::PlatformDeadline {
                operation_id: reason.into(),
                phase: "close".into(),
                remaining_ms: 500,
                absolute_not_after_utc: None,
                clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
            },
            cancel_ref: String::new(),
        })
        .is_ok_and(|result| {
            matches!(
                result.status,
                TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone
            )
        })
}

pub(super) fn store_quarantine(
    store: &dyn wefton_state_ports::store::StorePort,
    target: &str,
    tree_id: &str,
) -> Result<(), WeftonError> {
    use wefton_state_ports::stall_zero::encode;
    match store.insert(
        super::super::watchdog::QUARANTINE,
        &encode(target, &tree_id)?,
    ) {
        Ok(_) => Ok(()),
        Err(error) if error.code == ErrorCode::Conflict => Ok(()),
        Err(error) => Err(error),
    }
}

pub(super) fn claim(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    candidate: &Candidate,
    expected: &wefton_contracts::stall_zero::LivenessSnapshotV1,
    run_id: &str,
    (now, window): (u64, wefton_state_ports::effects::AdmissionWindow),
    ownership: wefton_state_ports::store::InsertRecord,
) -> Result<(), WeftonError> {
    use wefton_contracts::stall_zero::{DispatchPhase, TurnSourceV1};
    use wefton_state_ports::stall_zero::{DispatchLedger, stall_error};

    let admit_by = window
        .dispatch(store, &expected.dispatch)?
        .ok_or_else(|| stall_error(ErrorCode::Conflict, "model request remains paused"))?;
    let source = match &candidate.obligation {
        Some(event_id) => TurnSourceV1::Obligation {
            event_id: event_id.clone(),
        },
        None => TurnSourceV1::Message {
            message_id: candidate.message_id.clone(),
        },
    };
    DispatchLedger::new(store, project).compare_and_swap(
        &expected.dispatch.dispatch_id,
        expected.dispatch.generation,
        &mut |current| {
            if current != expected
                || current.dispatch.phase != DispatchPhase::Queued
                || now >= admit_by
                || current
                    .source
                    .as_ref()
                    .is_some_and(|prior| prior != &source)
            {
                return Err(stall_error(
                    ErrorCode::StaleEpoch,
                    "wake is no longer claimable",
                ));
            }
            current.dispatch.phase = DispatchPhase::Claimed;
            current.dispatch.run_id = Some(run_id.into());
            current.source = Some(source.clone());
            current.lease_until = Some(now.saturating_add(30_000).min(admit_by));
            Ok(())
        },
        vec![wefton_state_ports::store::AuditedChange::Insert {
            collection: uncertain::COLLECTION.into(),
            record: ownership,
        }],
    )?;
    Ok(())
}
