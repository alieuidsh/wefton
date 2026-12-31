use super::*;
use wefton_contracts::stall_zero::*;
use wefton_state_ports::stall_zero::{
    DISPATCHES, DispatchFinalizer, DispatchLedger, EVENTS, FinishChanges, RUNNER_HEALTH,
    WAKE_OBLIGATIONS, decode, insert, read, replace, stall_error,
};
use wefton_state_ports::store::{AuditedChange, StorePort};

mod prelaunch_replay;
mod reviews;

type Watchdog = fn(&RunnerService, &RunnerRequest) -> Result<(), WeftonError>;
pub(super) const WATCHDOG: Option<Watchdog> = Some(watchdog);
pub(super) const STALL_OUTBOX: &str = "stall-notice-outbox";
const RECOVERY: &str = "stall-runner-recovery";
pub(super) const QUARANTINE: &str = "stall-runner-quarantine";

fn watchdog(runner: &RunnerService, request: &RunnerRequest) -> Result<(), WeftonError> {
    super::control::authorize_runner(runner, &request.project_id, &request.actor, true)?;
    sweep(runner, &request.project_id, None)
}

pub(super) fn sweep(
    runner: &RunnerService,
    project: &str,
    local_owner: Option<RunnerPidV1>,
) -> Result<(), WeftonError> {
    let store = runner._state.project_store(project)?;
    let ledger = DispatchLedger::new(store, project);
    let now = now_ms(runner, project)?;
    let window = wefton_state_ports::effects::AdmissionWindow::read(runner._state.root_store())?;
    let mut oldest = None;
    let mut fault = None;
    for row in store.list(STALL_OUTBOX, &|_| true)? {
        if let Err(error) = publish_stall(store, &ledger, &row)
            && !matches!(error.code, ErrorCode::Conflict | ErrorCode::NotFound)
        {
            fault = Some("stall_publication_failed");
        }
    }
    for row in store.list(DISPATCHES, &|_| true)? {
        let result = (|| {
            let snapshot = decode::<LivenessSnapshotV1>(&row)?;
            if snapshot.dispatch.project != project || snapshot.dispatch.dispatch_id != row.id {
                return Err(stall_error(
                    ErrorCode::IntegrityFailure,
                    "invalid dispatch identity",
                ));
            }
            if snapshot.dispatch.phase == DispatchPhase::Ended {
                return publish_ended_stall(store, &ledger, &snapshot, now);
            }
            oldest = Some(oldest.map_or(snapshot.dispatch.created_at, |at: u64| {
                at.min(snapshot.dispatch.created_at)
            }));
            reconcile(runner, project, store, &ledger, snapshot, now, window)
        })();
        if let Err(error) = result
            && !matches!(error.code, ErrorCode::Conflict | ErrorCode::StaleEpoch)
        {
            fault = Some("dispatch_reconciliation_failed");
        }
    }
    for row in store.list(WAKE_OBLIGATIONS, &|_| true)? {
        let mut obligation: WakeObligationV1 = decode(&row)?;
        if obligation.project == project
            && window.deadline(obligation.deadline) <= now
            && obligation.state == WakeState::Pending
        {
            obligation.state = WakeState::Expired;
            match store.commit_batch(&[replace(WAKE_OBLIGATIONS, &row, &obligation)?]) {
                Ok(_) => {}
                Err(error) if error.code == ErrorCode::Conflict => {}
                Err(_) => fault = Some("wake_expiry_failed"),
            }
        }
    }
    #[cfg(feature = "stall-zero-c")]
    if super::timers::consumption_round(runner, project).is_err() {
        fault.get_or_insert("result_consumption_failed");
    }
    if reviews::escalate_unanswered(store, &ledger, project, now).is_err() {
        fault.get_or_insert("review_clarification_reconciliation_failed");
    }
    write_health(store, &ledger, project, now, local_owner, oldest, fault)
}

fn publish_ended_stall(
    store: &dyn StorePort,
    ledger: &DispatchLedger<'_>,
    snapshot: &LivenessSnapshotV1,
    now: u64,
) -> Result<(), WeftonError> {
    let id = &snapshot.dispatch.dispatch_id;
    let event_id = format!("stall-escalation:{id}");
    if snapshot.continuation_id.is_some() || store.get(EVENTS, &event_id)?.is_some() {
        return Ok(());
    }
    if let Some(end) = ledger.end(id)? {
        let safe_id: String = id
            .chars()
            .take(128)
            .map(|c| {
                if c.is_ascii_alphanumeric() || "-_:".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let message = match end.evidence.reason.as_str() {
            "timeout_stall" => format!(
                "timeout_stall: Dispatch {safe_id} exceeded its stall limit. Verify the prior runtime has stopped before retrying. / 執行已超過停滯期限。重新嘗試前，請確認先前執行環境已停止。"
            ),
            "continuation_checkpoint_changed" => format!(
                "continuation_checkpoint_changed: Dispatch {safe_id} did not continue because its approved replay checkpoint changed. / 核准的重播檢查點已變更，執行未繼續。"
            ),
            _ => return Ok(()),
        };
        let mut escalation = event(
            &snapshot.dispatch.project,
            &event_id,
            now,
            ProjectEventKind::OwnerEscalation,
            Some(id),
            None,
        );
        escalation.prompt_ref = Some(message);
        ledger.append_event(escalation, &[])?;
    }
    Ok(())
}

pub(super) fn publish_stall(
    store: &dyn StorePort,
    ledger: &DispatchLedger<'_>,
    row: &StoredRecord,
) -> Result<(), WeftonError> {
    let mut alert: ProjectEventV1 = decode(row)?;
    if alert.kind != ProjectEventKind::Stall || alert.event_id != row.id {
        return Err(stall_error(
            ErrorCode::IntegrityFailure,
            "invalid staged stall event",
        ));
    }
    let id = alert
        .dispatch_id
        .as_deref()
        .ok_or_else(|| stall_error(ErrorCode::IntegrityFailure, "invalid staged stall event"))?;
    let prefix = format!("stall:{id}:");
    let generation = alert
        .event_id
        .strip_prefix(&prefix)
        .and_then(|tail| tail.split_once(':'))
        .and_then(|(value, _)| value.parse::<u64>().ok())
        .ok_or_else(|| {
            stall_error(
                ErrorCode::IntegrityFailure,
                "invalid staged stall generation",
            )
        })?;
    let snapshot = ledger
        .read_liveness_snapshot(id)?
        .ok_or_else(|| stall_error(ErrorCode::NotFound, "staged stall dispatch missing"))?;
    if snapshot.dispatch.project != alert.project || generation > snapshot.dispatch.generation {
        return Err(stall_error(
            ErrorCode::IntegrityFailure,
            "invalid staged stall binding",
        ));
    }
    let prompt = super::stall::stall_prompt(&snapshot.dispatch, generation);
    alert.prompt_ref = Some(prompt.clone());
    let mut writes = vec![wefton_state_ports::leader_inbox::enqueue(
        store,
        &alert.project,
        wefton_state_ports::leader_inbox::Notice {
            id: alert.event_id.clone(),
            kind: "stall_detected".into(),
            agent: snapshot.dispatch.target.clone(),
            text: prompt.clone(),
            at_ms: alert.observed_at,
        },
    )?];
    if let Some(leader) = alert.audience.principals.first() {
        let obligation = WakeObligationV1 {
            project: alert.project.clone(),
            event_id: alert.event_id.clone(),
            dispatch_id: alert.dispatch_id.clone().unwrap_or_default(),
            leader: leader.clone(),
            prompt_ref: prompt.clone(),
            deadline: alert.observed_at.saturating_add(ADMISSION_MAX_MS),
            state: WakeState::Pending,
        };
        writes.push(insert(WAKE_OBLIGATIONS, &row.id, &obligation)?);
    }
    writes.push(AuditedChange::Delete {
        collection: STALL_OUTBOX.into(),
        id: row.id.clone(),
        version: row.version,
    });
    ledger.append_event(alert, &writes)?;
    Ok(())
}

fn write_health(
    store: &dyn StorePort,
    ledger: &DispatchLedger<'_>,
    project: &str,
    now: u64,
    local_owner: Option<RunnerPidV1>,
    oldest: Option<u64>,
    fault: Option<&str>,
) -> Result<(), WeftonError> {
    let row = store.get(RUNNER_HEALTH, project)?;
    let mut health = row
        .as_ref()
        .map(decode::<RunnerHealthV1>)
        .transpose()?
        .unwrap_or(RunnerHealthV1 {
            project: project.into(),
            generation: 0,
            pid_identity: None,
            last_sweep_at: None,
            oldest_unsettled_at: None,
            fault: None,
            intentionally_stopped: false,
        });
    if let Some(owner) = local_owner {
        if health.pid_identity.as_ref() != Some(&owner) {
            health.generation = health.generation.saturating_add(1);
            health.pid_identity = Some(owner);
        }
        health.last_sweep_at = Some(now);
        health.intentionally_stopped = false;
    } else {
        health.intentionally_stopped =
            super::control_record::intentionally_stopped(store, project)?;
    }
    let stale = !health.intentionally_stopped
        && health
            .last_sweep_at
            .is_none_or(|at| now.saturating_sub(at) >= HEALTH_STALE_MS);
    health.oldest_unsettled_at = oldest;
    health.fault = fault
        .or(stale.then_some("runner_safety_stale"))
        .map(str::to_owned);
    let change = match row {
        Some(row) => replace(RUNNER_HEALTH, &row, &health)?,
        None => insert(RUNNER_HEALTH, project, &health)?,
    };
    match store.commit_batch(&[change]) {
        Ok(_) => {}
        Err(error) if error.code == ErrorCode::Conflict => return Ok(()),
        Err(error) => return Err(error),
    }
    if let Some(reason) = &health.fault {
        let id = format!("runner-health:{}:{reason}", health.generation);
        if store.get(EVENTS, &id)?.is_none() {
            ledger.append_event(
                event(
                    project,
                    &id,
                    now,
                    ProjectEventKind::OwnerEscalation,
                    None,
                    None,
                ),
                &[],
            )?;
            wefton_foundation::eprintln_clean!(
                "runner_health_degraded: Runner supervision for {project} needs attention ({reason}). / 監督狀態需要處理。"
            );
        }
    }
    Ok(())
}

pub(super) fn event(
    project: &str,
    id: &str,
    now: u64,
    kind: ProjectEventKind,
    dispatch_id: Option<&str>,
    leader: Option<&str>,
) -> ProjectEventV1 {
    ProjectEventV1 {
        event_id: id.into(),
        project_seq: 0,
        schema_version: SCHEMA_VERSION,
        project: project.into(),
        observed_at: now,
        kind,
        audience: EventAudienceV1 {
            principals: leader.into_iter().map(str::to_owned).collect(),
            owner: leader.is_none(),
        },
        dispatch_id: dispatch_id.map(str::to_owned),
        result_id: None,
        prompt_ref: Some(id.into()),
    }
}

fn reconcile(
    runner: &RunnerService,
    project: &str,
    store: &dyn StorePort,
    ledger: &DispatchLedger<'_>,
    snapshot: LivenessSnapshotV1,
    now: u64,
    window: wefton_state_ports::effects::AdmissionWindow,
) -> Result<(), WeftonError> {
    let dispatch = &snapshot.dispatch;
    let id = &dispatch.dispatch_id;
    if let Some(row) = store.get(RECOVERY, id)? {
        return finish(store, ledger, &snapshot, decode(&row)?, Some(row));
    }
    if let Some(mut staged) = snapshot.staged_timeout.clone() {
        if now.saturating_sub(staged.observed_at) >= 5_000 {
            staged.cleanup = Some(CleanupV1::CleanupUnconfirmed);
            return finish(store, ledger, &snapshot, staged, None);
        }
        return Ok(());
    }
    let admit_by = match window.dispatch(store, dispatch)? {
        Some(deadline) => deadline,
        None if dispatch.phase == DispatchPhase::Queued => return Ok(()),
        None => dispatch.admit_by,
    };
    let target = dispatch
        .target
        .strip_prefix("agent:")
        .unwrap_or(&dispatch.target);
    let agent = store.get("agents", target)?;
    let running = store
        .get(COLL_RUNNING, &format!("{project}:{target}"))?
        .filter(|row| dispatch.run_id.is_some() && field_str(row, "run_id") == dispatch.run_id);
    let identity_lost = if let Some(row) = &running {
        let pid = field_pid(row, "pid").unwrap_or(0);
        let started = field_u64(row, "process_started_at");
        super::daemon::stale_holder(super::daemon::process_identity_status(
            runner, pid, started,
        )?) || matches!(runner._process.process_zombie(pid), Ok(true))
    } else {
        false
    };
    let uncertain = super::wake::uncertain_row(store, project, target)?.filter(|row| {
        (dispatch.run_id.is_some() && field_str(row, "run_id") == dispatch.run_id)
            || (dispatch.message_id.is_some()
                && field_str(row, "message_id") == dispatch.message_id)
    });
    let uncertain_expired = uncertain.as_ref().is_some_and(|row| {
        field_u64(row, "started_ms")
            .is_some_and(|at| now >= at.saturating_add(UNCERTAIN_MAX_MS).min(admit_by))
    });
    let mut prelaunch_stalled = false;
    let mut prelaunch_expired = false;
    if !identity_lost
        && uncertain.is_none()
        && let Some(receipt) = prelaunch_replay::receipt(store, &snapshot)?
    {
        prelaunch_expired = now >= admit_by;
        if !prelaunch_expired
            && !super::stall::observe_dispatch_since(
                runner,
                store,
                ledger,
                &snapshot,
                receipt.1.armed_at,
                now,
            )?
        {
            return Ok(());
        }
        if !prelaunch_expired
            && prelaunch_replay::continue_once(runner, store, ledger, &snapshot, receipt, now)?
        {
            return Ok(());
        }
        prelaunch_stalled = !prelaunch_expired;
    }
    let expired_lease = uncertain.is_none() && snapshot.lease_until.is_some_and(|at| now >= at);
    if (identity_lost || expired_lease)
        && let Some(message) = &dispatch.message_id
        && let Some(row) = store.get("messages", message)?
        && matches!(
            field_str(&row, "delivery_state").as_deref(),
            Some("ROUTED" | "INJECTED")
        )
        && row
            .fields
            .contains_key(wefton_messages::tasks_messages::route_owner::ROUTE_TURN)
    {
        // A wake's death is not proof that its message host died. The route
        // pass fences this owner and the dispatch together if it has gone.
        return Ok(());
    }

    let mut quarantine = false;
    let (class, reason) = if uncertain_expired {
        quarantine = true;
        (EndClass::Failed, "wake_spawn_uncertain")
    } else if prelaunch_expired {
        (EndClass::Blocked, "admission_deadline")
    } else if prelaunch_stalled {
        quarantine = true;
        (EndClass::TimedOut, "timeout_stall")
    } else if identity_lost || expired_lease {
        quarantine = running.is_some();
        (EndClass::Failed, "runner_lost")
    } else if snapshot.dispatch.phase == DispatchPhase::Running {
        if !super::stall::observe_dispatch(runner, store, ledger, &snapshot, now)? {
            return Ok(());
        }
        quarantine = true;
        (EndClass::TimedOut, "timeout_stall")
    } else if agent.as_ref().is_some_and(super::wake::agent_retired) {
        (EndClass::Failed, "agent_retired")
    } else if now >= admit_by {
        (EndClass::Blocked, "admission_deadline")
    } else {
        return Ok(());
    };
    let waiting = store.get("runner-waiting", &format!("{project}:{target}"))?;
    let evidence = TurnEndEvidenceV1 {
        agent: Some(target.into()),
        turn_id: None,
        ended_at: now,
        observed_at: now,
        class,
        reason: reason.into(),
        need: (class == EndClass::Blocked).then(|| BlockedNeedV1 {
            resource_or_decision: waiting
                .as_ref()
                .and_then(|row| field_str(row, "reason"))
                .unwrap_or_else(|| "runner_admission".into()),
            scope: format!("{project}:{target}"),
            authority: "project_owner".into(),
            next_action: "admission_next_action: Resolve the admission hold, then submit a new request. / 請解除准入限制，然後提交新的請求。".into(),
            next_eligible_at: waiting.as_ref().and_then(|row| field_u64(row, "until_ms")),
        }),
        cleanup: (quarantine || reason == "runner_lost").then_some(CleanupV1::CleanupUnconfirmed),
        reply_ref: None,
        result_ref: None,
        turn_outcome: (class == EndClass::Blocked)
            .then_some(wefton_contracts::stall_zero::TurnOutcomeV1::Blocked),
    };
    let mut writes = vec![insert(RECOVERY, id, &evidence)?];
    if quarantine && store.get(QUARANTINE, target)?.is_none() {
        writes.push(insert(QUARANTINE, target, &evidence)?);
    }
    if let Some(row) = uncertain.filter(|_| uncertain_expired) {
        writes.push(AuditedChange::Delete {
            collection: "runner-wake-uncertain".into(),
            id: row.id,
            version: row.version,
        });
    }
    let fenced = ledger.compare_and_swap(
        id,
        dispatch.generation,
        &mut |current| {
            if *current != snapshot {
                return Err(stall_error(
                    ErrorCode::Conflict,
                    "dispatch changed during observation",
                ));
            }
            current.dispatch.generation =
                current.dispatch.generation.checked_add(1).ok_or_else(|| {
                    stall_error(ErrorCode::LimitExceeded, "dispatch generation exhausted")
                })?;
            Ok(())
        },
        writes,
    )?;
    let mut evidence = evidence;
    if reason == "timeout_stall"
        && let Some(row) = &running
        && let Some(tree_id) = field_str(row, "tree_id")
        && let Ok(trees) = runner.wake_trees.lock().map(|trees| trees.clone())
        && let Some((tree, _)) = trees.into_iter().find(|(tree, _)| tree.tree_id == tree_id)
        && super::wake::close_owned(runner, tree, "timeout_stall")
    {
        evidence.cleanup = Some(CleanupV1::VerifiedStopped);
    }
    finish(store, ledger, &fenced, evidence, store.get(RECOVERY, id)?)?;
    if identity_lost && let Some(row) = &running {
        super::interrupted::settle_interrupted_turn(runner, row)?;
    }
    publish_ended_stall(store, ledger, &fenced, now)
}

fn finish(
    store: &dyn StorePort,
    ledger: &DispatchLedger<'_>,
    snapshot: &LivenessSnapshotV1,
    evidence: TurnEndEvidenceV1,
    recovery: Option<StoredRecord>,
) -> Result<(), WeftonError> {
    let dispatch = &snapshot.dispatch;
    let mut writes = Vec::new();
    if let Some(id) = &dispatch.message_id
        && let Some(mut row) = store.get("messages", id)?
        && matches!(
            field_str(&row, "delivery_state").as_deref(),
            Some("QUEUED" | "ROUTED" | "INJECTED")
        )
        && !(evidence.reason == "runner_lost"
            && row
                .fields
                .contains_key(wefton_messages::tasks_messages::route_owner::ROUTE_TURN))
    {
        row.fields
            .insert("delivery_state".into(), JsonValue::String("FAILED".into()));
        row.fields
            .insert("outcome".into(), JsonValue::String(evidence.reason.clone()));
        writes.push(AuditedChange::Replace {
            collection: "messages".into(),
            record: row,
        });
    }
    if let Some(TurnSourceV1::Obligation { event_id }) = &snapshot.source
        && let Some(row) = store.get(WAKE_OBLIGATIONS, event_id)?
    {
        let mut obligation: WakeObligationV1 = decode(&row)?;
        if matches!(&obligation.state, WakeState::Claimed { dispatch_id, .. } if dispatch_id == &dispatch.dispatch_id)
        {
            obligation.state = WakeState::Settled;
            writes.push(replace(WAKE_OBLIGATIONS, &row, &obligation)?);
        }
    }
    if let Some(row) = recovery {
        writes.push(AuditedChange::Delete {
            collection: RECOVERY.into(),
            id: row.id,
            version: row.version,
        });
    }
    ledger.finish(
        &dispatch.dispatch_id,
        dispatch.generation,
        evidence,
        FinishChanges {
            writes,
            child: None,
            audience_owner: true,
        },
    )?;
    Ok(())
}

pub(super) fn snapshots(store: &dyn StorePort) -> Result<Vec<LivenessSnapshotV1>, WeftonError> {
    store
        .list(DISPATCHES, &|_| true)?
        .iter()
        .map(decode)
        .collect()
}

pub(super) fn unfinished_run(
    store: &dyn StorePort,
    row: &StoredRecord,
) -> Result<bool, WeftonError> {
    let Some(run) = field_str(row, "run_id") else {
        return Ok(false);
    };
    Ok(dispatch_for_run(store, &run)?.is_some_and(|snapshot| {
        field_str(row, "project_id").as_deref() == Some(&snapshot.dispatch.project)
            && snapshot.dispatch.phase != DispatchPhase::Ended
    }))
}

pub(super) fn dispatch_for_run(
    store: &dyn StorePort,
    run: &str,
) -> Result<Option<LivenessSnapshotV1>, WeftonError> {
    let mut matches = snapshots(store)?
        .into_iter()
        .filter(|row| row.dispatch.run_id.as_deref() == Some(run));
    let dispatch = matches.next();
    if matches.next().is_some() {
        return Err(stall_error(
            ErrorCode::IntegrityFailure,
            "ambiguous run dispatch binding",
        ));
    }
    Ok(dispatch)
}

pub(super) fn prepare_wake(
    store: &dyn StorePort,
    project: &str,
    agent: &str,
    from: &str,
    source_id: &str,
    obligation_id: Option<&str>,
    (now, window): (u64, wefton_state_ports::effects::AdmissionWindow),
) -> Result<Option<LivenessSnapshotV1>, WeftonError> {
    let ledger = DispatchLedger::new(store, project);
    let canonical_agent = format!("agent:{agent}");
    let mut obligation_change = None;
    if let Some(id) = obligation_id {
        let Some(row) = store.get(WAKE_OBLIGATIONS, id)? else {
            return Ok(None);
        };
        let mut obligation: WakeObligationV1 = decode(&row)?;
        let Some(event) = read::<ProjectEventV1>(store, EVENTS, id)? else {
            return Ok(None);
        };
        if obligation.project != project
            || obligation.event_id != id
            || (obligation.leader != canonical_agent && obligation.leader != agent)
            || event.project != project
            || event.event_id != id
            || event.prompt_ref.as_ref() != Some(&obligation.prompt_ref)
            || !event.audience.principals.contains(&obligation.leader)
            || event.dispatch_id.as_deref() != Some(&obligation.dispatch_id)
            || !matches!(
                event.kind,
                ProjectEventKind::Stall
                    | ProjectEventKind::ConsumptionReminder
                    | ProjectEventKind::ReviewClarification
            )
        {
            return Ok(None);
        }
        match &obligation.state {
            WakeState::Claimed {
                dispatch_id,
                generation,
            } => {
                let Some(snapshot) = ledger.read_liveness_snapshot(dispatch_id)? else {
                    return Ok(None);
                };
                return Ok((snapshot.dispatch.generation == *generation
                    && snapshot.dispatch.phase == DispatchPhase::Queued
                    && window
                        .dispatch(store, &snapshot.dispatch)?
                        .is_some_and(|deadline| deadline > now))
                .then_some(snapshot));
            }
            WakeState::Pending if window.deadline(obligation.deadline) > now => {}
            _ => return Ok(None),
        }
        let id = format!("wake:{id}");
        obligation.state = WakeState::Claimed {
            dispatch_id: id.clone(),
            generation: 1,
        };
        obligation_change = Some((
            replace(WAKE_OBLIGATIONS, &row, &obligation)?,
            id,
            obligation,
        ));
    } else {
        let matching = snapshots(store)?;
        let matches_candidate = |snapshot: &&LivenessSnapshotV1| {
            let dispatch = &snapshot.dispatch;
            dispatch.project == project
                && (dispatch.target == agent || dispatch.target == canonical_agent)
                && dispatch.message_id.as_deref() == Some(source_id)
        };
        let mut matches = matching
            .iter()
            .filter(matches_candidate)
            .filter(|snapshot| snapshot.dispatch.phase != DispatchPhase::Ended);
        if let Some(existing) = matches.next() {
            if matches.next().is_some() || existing.dispatch.phase != DispatchPhase::Queued {
                return Ok(None);
            }
            return Ok(Some(existing.clone()));
        }
        if matching.iter().any(|snapshot| matches_candidate(&snapshot)) {
            return Ok(None);
        }
    }
    let legacy = if obligation_id.is_none() {
        let runs = store.list("runs", &|row| {
            field_str(row, "projectId").as_deref() == Some(project)
                && field_str(row, "agentId").as_deref() == Some(agent)
                && field_str(row, "requestMessageId").as_deref() == Some(source_id)
        })?;
        if runs.len() > 1 {
            return Err(stall_error(
                ErrorCode::IntegrityFailure,
                "ambiguous legacy run binding",
            ));
        }
        runs.into_iter().next()
    } else {
        None
    };
    let legacy_field = |key| legacy.as_ref().and_then(|row| field_str(row, key));
    let (id, deadline, parent, origin, writes) = match obligation_change {
        Some((write, id, obligation)) => (
            id.clone(),
            window
                .deadline(obligation.deadline)
                .min(now.saturating_add(ADMISSION_MAX_MS)),
            (id != obligation.dispatch_id).then_some(obligation.dispatch_id),
            DispatchOrigin::WakeObligation,
            vec![write],
        ),
        None => (
            format!("legacy:{source_id}"),
            now.saturating_add(ADMISSION_MAX_MS),
            None,
            DispatchOrigin::LegacyMessage,
            Vec::new(),
        ),
    };
    let requester = legacy_field("from").unwrap_or_else(|| from.into());
    let requester = if requester.starts_with("agent_") {
        format!("agent:{requester}")
    } else {
        requester
    };
    let dispatch = ledger.reserve(
        DispatchV1 {
            project: project.into(),
            dispatch_id: id.clone(),
            request_id: legacy_field("requestId").unwrap_or_else(|| id.clone()),
            intent_digest: id.clone(),
            requester,
            target: canonical_agent,
            task_id: legacy_field("taskId"),
            message_id: obligation_id.is_none().then(|| source_id.into()),
            run_id: Some(legacy_field("runId").unwrap_or_else(|| format!("run:{id}"))),
            model: legacy_field("model"),
            effort: legacy_field("effort"),
            parent_id: parent,
            origin,
            grant_requirement: None,
            created_at: now,
            admit_by: deadline,
            generation: 1,
            phase: DispatchPhase::Queued,
        },
        writes,
    )?;
    Ok(ledger
        .read_liveness_snapshot(&dispatch.dispatch_id)?
        .filter(|snapshot| snapshot.dispatch.phase == DispatchPhase::Queued))
}

pub(super) fn failed_wake(
    store: &dyn StorePort,
    dispatch: &DispatchV1,
    now: u64,
    reason: &str,
) -> Result<(), WeftonError> {
    let ledger = DispatchLedger::new(store, &dispatch.project);
    let Some(snapshot) = ledger.read_liveness_snapshot(&dispatch.dispatch_id)? else {
        return Ok(());
    };
    if snapshot.dispatch.generation != dispatch.generation
        || snapshot.dispatch.phase != DispatchPhase::Claimed
    {
        return Ok(());
    }
    let evidence = TurnEndEvidenceV1 {
        agent: Some(dispatch.target.clone()),
        turn_id: None,
        ended_at: now,
        observed_at: now,
        class: EndClass::Failed,
        reason: reason.into(),
        need: None,
        cleanup: None,
        reply_ref: None,
        result_ref: None,
        turn_outcome: None,
    };
    let snapshot = ledger.compare_and_swap(
        &dispatch.dispatch_id,
        dispatch.generation,
        &mut |current| {
            if *current != snapshot {
                return Err(stall_error(ErrorCode::StaleEpoch, "wake dispatch changed"));
            }
            current.dispatch.generation =
                current.dispatch.generation.checked_add(1).ok_or_else(|| {
                    stall_error(ErrorCode::LimitExceeded, "dispatch generation exhausted")
                })?;
            Ok(())
        },
        vec![insert(RECOVERY, &dispatch.dispatch_id, &evidence)?],
    )?;
    finish(
        store,
        &ledger,
        &snapshot,
        evidence,
        store.get(RECOVERY, &dispatch.dispatch_id)?,
    )
}
