use super::*;
pub(super) type SpawnChildResult = (
    bool,
    Option<std::sync::mpsc::Receiver<()>>,
    Option<WaitingAgent>,
);

/// One stop point of a start, for tests that drop the task mid-start.
/// Production sets no hook, so this is a no-op there.
fn spawn_stop(runner: &RunnerService, step: &str) {
    #[cfg(feature = "test-runtime")]
    if let Some(hook) = &runner.test_spawn_stops {
        hook(step);
    }
    #[cfg(not(feature = "test-runtime"))]
    let _ = (runner, step);
}

pub(super) fn starting_row_id(project_id: &str, agent_id: &str) -> String {
    format!("{project_id}:{agent_id}")
}

/// The start's row, written before the child exists: the seat, the task
/// (through the message) and the request. The drop reads it, so no start
/// escapes the drop. One row per seat at most; a second start for the
/// seat conflicts and waits.
pub(super) fn write_starting_row(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    candidate: &Candidate,
    run_id: &str,
    now_ms: u64,
) -> Result<(), WeftonError> {
    let fields = BTreeMap::from([
        (
            "project_id".to_string(),
            JsonValue::String(project_id.to_string()),
        ),
        (
            "agent_id".to_string(),
            JsonValue::String(candidate.agent_id.clone()),
        ),
        (
            "message_id".to_string(),
            JsonValue::String(candidate.message_id.clone()),
        ),
        ("run_id".to_string(), JsonValue::String(run_id.to_string())),
        (
            "started_ms".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(now_ms)),
        ),
    ]);
    store.insert(
        COLL_STARTING,
        &wefton_state_ports::store::InsertRecord {
            id: starting_row_id(project_id, &candidate.agent_id),
            fields,
        },
    )?;
    Ok(())
}

/// The process's identity on the start's row, added after the spawn.
/// The row is the starter's own (single writer: the starter; the drop
/// never deletes it, recovery only between rounds), so a missing row is
/// an error, never silently remade.
pub(super) fn update_starting_row(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    agent_id: &str,
    pid: Option<u32>,
    started_at: Option<u64>,
) -> Result<(), WeftonError> {
    store.update(
        COLL_STARTING,
        &starting_row_id(project_id, agent_id),
        None,
        &mut |row| {
            if let Some(pid) = pid {
                row.fields.insert(
                    "pid".into(),
                    JsonValue::Number(JsonNumber::Unsigned(u64::from(pid))),
                );
            }
            if let Some(started_at) = started_at {
                row.fields.insert(
                    "process_started_at".into(),
                    JsonValue::Number(JsonNumber::Unsigned(started_at)),
                );
            }
            Ok(Some(row.clone()))
        },
    )?;
    Ok(())
}

pub(super) fn remove_starting_row(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    agent_id: &str,
) -> Result<(), WeftonError> {
    store.delete(COLL_STARTING, &starting_row_id(project_id, agent_id), None)?;
    Ok(())
}

/// Marks the start's own row uncertain with the reconcile token: the
/// row stays until reconciliation has found the child or proved that
/// there is none. The drop counts such a row as not confirmed ended.
pub(super) fn mark_starting_uncertain(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    agent_id: &str,
    token: &str,
) -> Result<(), WeftonError> {
    store.update(
        COLL_STARTING,
        &starting_row_id(project_id, agent_id),
        None,
        &mut |row| {
            row.fields
                .insert("state".into(), JsonValue::String("uncertain".to_string()));
            row.fields
                .insert("token".into(), JsonValue::String(token.to_string()));
            Ok(Some(row.clone()))
        },
    )?;
    Ok(())
}

/// Whether the candidate's task was dropped or force-cancelled: CANCELLED
/// by a drop (`droppedAt`) or by a forced close (`forceCancelledAt`); a
/// plain cancel carries neither. Read after the running row is written:
/// dropped means the start ends its own child at once.
fn task_dropped(
    store: &dyn wefton_state_ports::store::StorePort,
    candidate: &Candidate,
) -> Result<bool, WeftonError> {
    let Some(message) = store.get(COLL_MESSAGES, &candidate.message_id)? else {
        return Ok(false);
    };
    let Some(task_id) = field_str(&message, "task_id") else {
        return Ok(false);
    };
    let Some(task) = store.get("tasks", &task_id)? else {
        return Ok(false);
    };
    // A waiver can leave work REPORTED. A review claimed before the
    // waiver must obey it even if the child starts after the stop scan.
    if matches!(message.fields.get("body"),Some(wefton_foundation::core_error::JsonValue::Object(body))
        if wefton_feature_ports::required_checks::string(body, "kind")==Some("review_request"))
        && wefton_feature_ports::messages::review_waiver_for_current(&task.fields).is_some()
    {
        return Ok(true);
    }
    Ok(field_str(&task, "state").as_deref() == Some("CANCELLED")
        && (task.fields.contains_key("droppedAt") || task.fields.contains_key("forceCancelledAt")))
}

pub(super) fn spawn_child(
    runner: &RunnerService,
    wake: &WakeConfig,
    project_id: &str,
    candidate: &Candidate,
    daemon: bool,
) -> Result<SpawnChildResult, WeftonError> {
    let store = runner._state.store();
    let admission = runner._state.project_store(project_id)?.begin_host_work(
        wefton_state_ports::host_work::WorkKind::Turn,
        &candidate.message_id,
    );
    let _admission = match admission {
        Err(error)
            if matches!(error.details.get("reason"), Some(JsonValue::String(reason))
            if reason == "host_work_admission_closed") =>
        {
            return Ok((false, None, None));
        }
        result => result?,
    };
    let now_ms = now_ms(runner, project_id)?;
    let window = wefton_state_ports::effects::AdmissionWindow::read(runner._state.root_store())?;
    let retry = wefton_feature_ports::request::load(store, &candidate.message_id)?;
    let review_lock = if retry.as_ref().is_some_and(|r| r.broken_ms.is_some())
        || store.get("review-outbox", &candidate.message_id)?.is_some()
    {
        Some(wefton_state_ports::store::project_lock::ProjectLock::acquire(store, project_id)?)
    } else {
        None
    };
    if let Some(row) = wefton_feature_ports::request::load(store, &candidate.message_id)? {
        if row.state != wefton_contracts::request::State::Queued {
            return Ok((false, None, None));
        }
        // A different owner, a question or a new hold may have appeared
        // between the retry being queued and this locked reservation.
        if row.broken_ms.is_some() {
            let Some(message) = store.get(COLL_MESSAGES, &row.id)? else {
                return Ok((false, None, None));
            };
            let Some(seat) = store.get(COLL_AGENTS, &row.agent_id)? else {
                return Ok((false, None, None));
            };
            let holds = super::super::idle_exit::current_holds(runner)?;
            if agent_retired(&seat)
                || bool_field(&seat, "paused")
                || super::super::seat_hold(runner, project_id, &seat, &holds, &Default::default())?
                    .is_some()
                || watch::occupied(store, project_id, &row)?
                || missing_folder(runner, project_id)?.is_some()
                || !wefton_messages::request::wanted(store, &message, &row)?
                || wefton_feature_ports::request::waiting_for_answer(store, &row)?
            {
                return Ok((false, None, None));
            }
        }
    }
    let bound = review::bound(store, project_id, candidate)?;
    if matches!(bound, review::Run::Refused | review::Run::Settled) {
        return Ok((false, None, None));
    }
    #[cfg(feature = "stall-zero-b")]
    let prepared = if runner.typed_liveness {
        let Some(prepared) = prepare_dispatch(store, project_id, candidate, now_ms, window)? else {
            return Ok((false, None, None));
        };
        Some(prepared)
    } else {
        None
    };
    #[cfg(not(feature = "stall-zero-b"))]
    let prepared: Option<wefton_contracts::stall_zero::LivenessSnapshotV1> = None;
    if let (Some(dispatch), review::Run::Review(id)) = (&prepared, &bound)
        && dispatch.dispatch.run_id.as_deref() != Some(id.as_str())
    {
        return Ok((false, None, None));
    }
    // An ask already reserved this message's run: the wake runs that run, not
    // a new one (its model and effort are the agent's, checked at the ask).
    // Review-bound messages keep their review run instead.
    let asked = if prepared.is_none() && matches!(bound, review::Run::Other) {
        asked_run(store, project_id, candidate)?
    } else {
        None
    };
    let run_id = match (&prepared, &asked) {
        (Some(snapshot), _) => snapshot
            .dispatch
            .run_id
            .clone()
            .unwrap_or_else(|| format!("run:{}", snapshot.dispatch.dispatch_id)),
        (None, Some(asked)) => asked.run_id.clone(),
        (None, None) => match &bound {
            review::Run::Other => format!("wake-run-{}", unique_suffix(now_ms)),
            review::Run::Review(run) if review_lock.is_some() => run.clone(),
            _ => return Ok((false, None, None)),
        },
    };
    let run_fields = BTreeMap::from([
        ("runId".to_string(), JsonValue::String(run_id.clone())),
        (
            "projectId".to_string(),
            JsonValue::String(project_id.to_string()),
        ),
        (
            "agentId".to_string(),
            JsonValue::String(candidate.agent_id.clone()),
        ),
        (
            "status".to_string(),
            JsonValue::String("queued".to_string()),
        ),
        (
            "requestMessageId".to_string(),
            JsonValue::String(candidate.message_id.clone()),
        ),
    ]);
    let insert_run = || -> Result<(), WeftonError> {
        // The ask's own run record already binds this run to the message.
        if asked.is_some() {
            return Ok(());
        }
        #[cfg(feature = "stall-zero-b")]
        if prepared.is_some() {
            if candidate.obligation.is_some() {
                return Ok(());
            }
            let rows = store.list(COLL_RUNS, &|row| {
                field_str(row, "runId").as_deref() == Some(run_id.as_str())
            })?;
            match rows.as_slice() {
                [] => {}
                [row]
                    if field_str(row, "projectId").as_deref() == Some(project_id)
                        && field_str(row, "agentId").as_deref()
                            == Some(candidate.agent_id.as_str())
                        && field_str(row, "requestMessageId").as_deref()
                            == Some(candidate.message_id.as_str()) =>
                {
                    return Ok(());
                }
                _ => {
                    return Err(wefton_state_ports::stall_zero::stall_error(
                        ErrorCode::Conflict,
                        "ambiguous wake run binding",
                    ));
                }
            }
        }
        match store.insert(
            COLL_RUNS,
            &wefton_state_ports::store::InsertRecord {
                id: run_id.clone(),
                fields: run_fields,
            },
        ) {
            Ok(_) => Ok(()),
            Err(error) if error.code == ErrorCode::Conflict => Ok(()),
            Err(error) => Err(error),
        }
    };
    // A review wake's run is written with its request, not here.
    let review_run = prepared.is_none() && matches!(bound, review::Run::Review(_));
    let writer = store
        .get(COLL_AGENTS, &candidate.agent_id)?
        .and_then(|agent| text_field(&agent, "role"))
        .as_deref()
        .is_some_and(wefton_isolation_rules::iso_policy::permits_worktree_write);
    let mut argv = vec![
        "session".to_string(),
        "run".to_string(),
        "--agent".to_string(),
        candidate.agent_id.clone(),
        "--project".to_string(),
        project_id.to_string(),
        "--actor".to_string(),
        wake.actor.clone(),
        "--data-dir".to_string(),
        wake.data_dir.to_string_lossy().into_owned(),
        "--once".to_string(),
    ];
    if writer {
        argv.push("--write".to_string());
    }
    argv.extend(["--run-id".to_string(), run_id.clone()]);
    if let Some(snapshot) = &prepared {
        argv.extend(["--dispatch".into(), snapshot.dispatch.dispatch_id.clone()]);
    }
    let admit_by = match &prepared {
        Some(snapshot) => match window.dispatch(store, &snapshot.dispatch)? {
            Some(deadline) => Some(deadline),
            None => return Ok((false, None, None)),
        },
        None => None,
    };
    let request = wefton_execution_ports::process::ProcessSpawnRequest {
        command: wake.exe.to_string_lossy().into_owned(),
        argv,
        cwd: wake.cwd.clone(),
        environment: {
            let mut environment = wake.environment.clone();
            environment.insert(turn_end::REPORT_ENV.to_string(), "1".to_string());
            environment
        },
        controls: wefton_execution_ports::process::SpawnControls::none(),
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "runner-wake".into(),
            phase: "session_run".into(),
            remaining_ms: admit_by.map_or(wake.turn_timeout_ms.max(1), |deadline| {
                deadline
                    .saturating_sub(now_ms)
                    .min(wefton_contracts::stall_zero::UNCERTAIN_MAX_MS)
                    .min(wake.turn_timeout_ms)
                    .max(1)
            }),
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    };
    let waiting_for = |error: String| WaitingAgent {
        until: None,
        agent_id: candidate.agent_id.clone(),
        runtime: candidate.runtime.clone(),
        oldest_seq: candidate.seq,
        reason: WaitingReason::SpawnFailed,
        error: Some(error),
        refused_ms: 0,
    };
    let reservation = uncertain::id(project_id, &candidate.agent_id);
    let ownership = uncertain::reservation(
        project_id,
        candidate,
        &run_id,
        now_ms,
        uncertain::own_identity(runner),
    );
    let claimed = match &prepared {
        #[cfg(feature = "stall-zero-b")]
        Some(snapshot) => dispatch::claim(
            store,
            project_id,
            candidate,
            snapshot,
            &run_id,
            (now_ms, window),
            ownership,
        ),
        _ => store.insert(uncertain::COLLECTION, &ownership).map(|_| ()),
    };
    drop(review_lock);
    match claimed {
        Ok(()) => {}
        Err(error) if error.code == ErrorCode::Conflict && prepared.is_none() => {
            return Ok((
                false,
                None,
                Some(waiting_for(
                    "spawn ownership unresolved / 啟動所有權尚未確認".into(),
                )),
            ));
        }
        Err(error) if matches!(error.code, ErrorCode::Conflict | ErrorCode::StaleEpoch) => {
            return Ok((false, None, None));
        }
        Err(error) => return Err(error),
    }
    if !review_run && let Err(error) = insert_run() {
        uncertain::remove(store, &reservation)?;
        #[cfg(feature = "stall-zero-b")]
        if let Some(snapshot) = &prepared {
            super::super::watchdog::failed_wake(
                store,
                &snapshot.dispatch,
                now_ms,
                "wake_run_record_failed",
            )?;
        }
        return Err(error);
    }
    // The start writes its row before the child exists; the drop reads
    // it, so one of the two always sees the other. A row already here
    // means another start is in flight for this seat: wait like any
    // ownership conflict, holding nothing of our own. The stop below is
    // the pause between the claim (the project lock already dropped)
    // and the starting row: a close that commits here is seen only by
    // the task recheck after the running row.
    spawn_stop(runner, "claimed");
    match write_starting_row(store, project_id, candidate, &run_id, now_ms) {
        Ok(()) => {}
        Err(error) if error.code == ErrorCode::Conflict => {
            if prepared.is_none() && asked.is_none() {
                store.delete(COLL_RUNS, &run_id, None)?;
            }
            uncertain::remove(store, &reservation)?;
            return Ok((
                false,
                None,
                Some(waiting_for(
                    "spawn ownership unresolved / 啟動所有權尚未確認".into(),
                )),
            ));
        }
        Err(error) => return Err(error),
    }
    spawn_stop(runner, "starting-written");
    let outcome = if daemon {
        runner._process.spawn_runner_turn(&request)
    } else {
        runner._process.spawn_owned(&request)
    };
    let handle = match outcome {
        wefton_execution_ports::process::SpawnOutcome::Started(handle) => handle,
        wefton_execution_ports::process::SpawnOutcome::Uncertain { token, .. } => {
            uncertain::token(store, &reservation, token.0.clone())?;
            // The row stays, marked uncertain with the token, until
            // reconciliation has found the child or proved that there is
            // none: the drop counts it as not confirmed ended.
            mark_starting_uncertain(store, project_id, &candidate.agent_id, &token.0)?;
            // It may be running, so it counts against the limits.
            return Ok((true, None, Some(waiting_for("spawn ownership uncertain; waiting for reconciliation / 啟動所有權未確認，等待核對".into()))));
        }
        wefton_execution_ports::process::SpawnOutcome::Refused(error) => {
            #[cfg(feature = "stall-zero-b")]
            if let Some(snapshot) = &prepared {
                super::super::watchdog::failed_wake(
                    store,
                    &snapshot.dispatch,
                    now_ms,
                    "wake_spawn_refused",
                )?;
            }
            // An asked run keeps its record: it is not this launch's.
            if prepared.is_none() && asked.is_none() {
                store.delete(COLL_RUNS, &run_id, None)?;
            }
            uncertain::remove(store, &reservation)?;
            remove_starting_row(store, project_id, &candidate.agent_id)?;
            return Ok((
                false,
                None,
                Some(waiting_for(format!(
                    "spawn refused: {} / 啟動被拒",
                    error.message
                ))),
            ));
        }
    };
    update_starting_row(
        store,
        project_id,
        &candidate.agent_id,
        Some(handle.tree.root_pid),
        None,
    )?;
    spawn_stop(runner, "spawned");
    let result = watch_started(
        runner,
        project_id,
        candidate,
        run_id,
        now_ms,
        handle,
        &wake.data_dir,
    )?;
    if result.0 {
        uncertain::remove(store, &reservation)?;
        #[cfg(feature = "test-runtime")]
        if let Some(hook) = &runner.test_turn_started {
            hook();
        }
    }
    Ok(result)
}

pub(super) fn watch_started(
    runner: &RunnerService,
    project_id: &str,
    candidate: &Candidate,
    run_id: String,
    now_ms: u64,
    handle: wefton_execution_ports::process::ChildHandle,
    data_dir: &std::path::Path,
) -> Result<SpawnChildResult, WeftonError> {
    let store = runner._state.store();
    // The reconcile path never wrote one: the row goes down before the
    // running row. A row of another run means another start owns this
    // seat now: end the adoptee at once, never rowless.
    match write_starting_row(store, project_id, candidate, &run_id, now_ms) {
        Ok(()) => {}
        Err(error) if error.code == ErrorCode::Conflict => {
            let ours = store
                .get(
                    COLL_STARTING,
                    &starting_row_id(project_id, &candidate.agent_id),
                )?
                .is_some_and(|row| field_str(&row, "run_id").as_deref() == Some(run_id.as_str()));
            if !ours {
                close_child(
                    runner._process.as_ref(),
                    &handle.tree,
                    "wake_start_superseded",
                    wefton_contracts::platform_tree_records::TreeCloseMode::Cancel,
                );
                return Ok((false, None, None));
            }
        }
        Err(error) => return Err(error),
    }
    let pid = handle.tree.root_pid;
    runner
        .wake_trees
        .lock()
        .map_err(|_| {
            err(
                ErrorCode::IoError,
                "Wake tree lock failed / 喚醒程序樹鎖定失敗",
                BTreeMap::new(),
            )
        })?
        .push((handle.tree.clone(), false));
    let observed_start = runner
        ._host
        .process_start_identity(pid, Duration::from_secs(2));
    // An unreadable start time only weakens later checks; the child runs.
    let observed_start = observed_start.unwrap_or(None);
    let started_at = observed_start.and_then(|time| {
        time.duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| u64::try_from(d.as_millis()).ok())
    });
    update_starting_row(store, project_id, &candidate.agent_id, None, started_at)?;
    spawn_stop(runner, "identity-recorded");
    let row = RunningRow {
        project_id: project_id.to_string(),
        agent_id: candidate.agent_id.clone(),
        message_id: candidate.message_id.clone(),
        run_id: run_id.clone(),
        pid,
        process_started_at: started_at,
        runtime: candidate.runtime.clone(),
        now_ms,
    };
    if let Err(error) = write_running_row_with_tree(
        store,
        &row,
        runner
            .typed_liveness
            .then_some(handle.tree.tree_id.as_str()),
    ) {
        #[cfg(feature = "stall-zero-b")]
        if runner.typed_liveness {
            let winner = store.get(
                COLL_RUNNING,
                &format!("{project_id}:{}", candidate.agent_id),
            )?;
            let same_owner = winner.as_ref().is_some_and(|row| {
                field_str(row, "tree_id").as_deref() == Some(handle.tree.tree_id.as_str())
            });
            if !same_owner && !close_owned(runner, handle.tree.clone(), "wake_lost_ownership") {
                store_quarantine(store, &candidate.agent_id, &handle.tree.tree_id)?;
            }
            if error.code == ErrorCode::Conflict {
                // No watcher will reap this tree; mark it exited so idle exit can proceed.
                if let Ok(mut trees) = runner.wake_trees.lock() {
                    let gone = &handle.tree;
                    for (live, exited) in trees.iter_mut() {
                        if live.tree_id == gone.tree_id && live.root_pid == gone.root_pid {
                            *exited = true;
                        }
                    }
                }
                remove_starting_row(store, project_id, &candidate.agent_id)?;
                return Ok((false, None, None));
            }
        }
        if error.code == ErrorCode::Conflict {
            // No running row was written, so no watcher will reap this tree:
            // mark it exited here or the finished child would count as live
            // work forever and block the idle exit. The tree stays listed so
            // stopping the runner still terminates leftover descendants.
            if let Ok(mut trees) = runner.wake_trees.lock() {
                let gone = &handle.tree;
                for (live, exited) in trees.iter_mut() {
                    if live.tree_id == gone.tree_id && live.root_pid == gone.root_pid {
                        *exited = true;
                    }
                }
            }
            if task_dropped(store, candidate)? {
                // Dropped while starting, and another turn owns the row:
                // end the adoptee instead of draining it.
                close_child(
                    runner._process.as_ref(),
                    &handle.tree,
                    "wake_task_dropped",
                    wefton_contracts::platform_tree_records::TreeCloseMode::Cancel,
                );
                remove_starting_row(store, project_id, &candidate.agent_id)?;
                return Ok((false, None, None));
            }
            remove_starting_row(store, project_id, &candidate.agent_id)?;
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            drain_detached(handle, done_tx);
            let _ = done_rx;
            return Ok((true, None, None));
        }
        // Without its row the child would be unknown: end it, then free the
        // agent. An unconfirmed end keeps the reservation for this process.
        if close_child(
            runner._process.as_ref(),
            &handle.tree,
            "wake_row_unwritten",
            wefton_contracts::platform_tree_records::TreeCloseMode::Cancel,
        ) {
            uncertain::remove(store, &uncertain::id(project_id, &candidate.agent_id))?;
        }
        remove_starting_row(store, project_id, &candidate.agent_id)?;
        return Err(error);
    }
    spawn_stop(runner, "running-written");
    // The task is read once more after the running row: dropped means the
    // start ends its own child at once and settles both rows. The message
    // is withdrawn, so nothing is requeued and nothing starts again. One
    // of the two always sees the other: a drop that committed before this
    // read is seen here; a later drop sees one of the two rows.
    let dropped = task_dropped(store, candidate)?;
    spawn_stop(runner, "task-rechecked");
    if dropped {
        let closed = close_child(
            runner._process.as_ref(),
            &handle.tree,
            "wake_task_dropped",
            wefton_contracts::platform_tree_records::TreeCloseMode::Cancel,
        );
        if closed {
            remove_starting_row(store, project_id, &candidate.agent_id)?;
            // Fully settled: the seat's next start needs no wait.
            uncertain::remove(store, &uncertain::id(project_id, &candidate.agent_id))?;
            let running_id = format!("{project_id}:{}", candidate.agent_id);
            if let Some(written) = store.get(COLL_RUNNING, &running_id)? {
                // A Conflict means the drop settled it first: the same end.
                match super::super::interrupted::settle_stopped_turn(
                    runner._state.clone(),
                    runner._clock.clone(),
                    project_id,
                    &written,
                ) {
                    Ok(_) => {}
                    Err(error) if error.code == ErrorCode::Conflict => {}
                    Err(error) => return Err(error),
                }
            }
            // No watcher will reap this tree; mark it exited so idle exit
            // can proceed. The tree stays listed so stopping the runner
            // still terminates leftover descendants.
            if let Ok(mut trees) = runner.wake_trees.lock() {
                let gone = &handle.tree;
                for (live, exited) in trees.iter_mut() {
                    if live.tree_id == gone.tree_id && live.root_pid == gone.root_pid {
                        *exited = true;
                    }
                }
            }
            return Ok((false, None, None));
        }
        // The child would not die: leave the running row for the drop (it
        // ends turns itself) and drop only the starting row. The running
        // row still guards the seat, so the reservation goes too.
        remove_starting_row(store, project_id, &candidate.agent_id)?;
        uncertain::remove(store, &uncertain::id(project_id, &candidate.agent_id))?;
        return Ok((true, None, None));
    }
    remove_starting_row(store, project_id, &candidate.agent_id)?;
    let row_id = format!("{project_id}:{}", candidate.agent_id);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let watch = WatchRequest {
        trees: runner.wake_trees.clone(),
        store: runner._state.clone(),
        process: runner._process.clone(),
        clock: runner._clock.clone(),
        project_id: project_id.to_string(),
        row_id,
        run_id,
        data_dir: data_dir.to_path_buf(),
        typed_liveness: runner.typed_liveness,
        failure_limit: runner.max_message_failures,
        stopping: runner.stopping.clone(),
        done: ChildDone {
            agent_id: candidate.agent_id.clone(),
            message_id: candidate.message_id.clone(),
            sender: candidate.from.clone(),
            end: TurnEnd::SentUnknown,
            reason: None,
            refused_for_good: false,
        },
    };
    let child_wake = runner.child_wake.clone();
    let watcher = child_wake.watch();
    match std::thread::Builder::new()
        .name(format!("runner-wake-{}", candidate.agent_id))
        .spawn(move || {
            if watch_child(watch, handle) {
                let _ = done_tx.send(());
                child_wake.notify();
            }
            drop(watcher);
        }) {
        Ok(_) => Ok((true, Some(done_rx), None)),
        Err(_) => Ok((true, None, None)),
    }
}

/// A run an ask reserved for this message: still `queued`, for this agent
/// in this project, naming the message as its request.
struct AskedRun {
    run_id: String,
}

fn asked_run(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    candidate: &Candidate,
) -> Result<Option<AskedRun>, WeftonError> {
    let rows = store.list(COLL_RUNS, &|row| {
        text_field(row, "requestMessageId").as_deref() == Some(candidate.message_id.as_str())
            && text_field(row, "agentId").as_deref() == Some(candidate.agent_id.as_str())
            && text_field(row, "projectId").as_deref() == Some(project_id)
            && text_field(row, "status").as_deref() == Some("queued")
    })?;
    // Only a single, unambiguous reservation is reused.
    let [row] = rows.as_slice() else {
        return Ok(None);
    };
    let Some(run_id) = text_field(row, "runId").filter(|id| !id.is_empty()) else {
        return Ok(None);
    };
    Ok(Some(AskedRun { run_id }))
}
/// Tests drive one start through the production entry, with stop points
/// (see `with_test_spawn_stops`) instead of helpers that skip steps.
/// Answers whether a turn runs now, and the watcher's done channel.
#[cfg(feature = "test-runtime")]
pub fn test_spawn_child(
    runner: &RunnerService,
    wake: &WakeConfig,
    project_id: &str,
    agent_id: &str,
    message_id: &str,
) -> Result<(bool, Option<std::sync::mpsc::Receiver<()>>), WeftonError> {
    let candidate = Candidate {
        agent_id: agent_id.to_string(),
        message_id: message_id.to_string(),
        seq: 1,
        from: "human:test".to_string(),
        runtime: None,
        #[cfg(feature = "stall-zero-b")]
        obligation: None,
        #[cfg(feature = "stall-zero-b")]
        dispatch_id: None,
    };
    spawn_child(runner, wake, project_id, &candidate, true)
        .map(|(started, done, _)| (started, done))
}

/// Tests reconcile one uncertain start through the production path,
/// the way a runner round does: resolve the token, adopt the child when
/// it runs, end it when its task was dropped. True when a turn runs now.
#[cfg(feature = "test-runtime")]
pub fn test_reconcile_uncertain(
    runner: &RunnerService,
    wake: &WakeConfig,
    project_id: &str,
    agent_id: &str,
) -> Result<bool, WeftonError> {
    let store = runner._state.store();
    let id = uncertain::id(project_id, agent_id);
    let Some(row) = store.get(uncertain::COLLECTION, &id)? else {
        return Ok(false);
    };
    match uncertain::resolve(runner, wake, project_id, &row)? {
        uncertain::Resolution::Adopted(handle) => {
            let candidate = uncertain::candidate(&row);
            let run_id = field_str(&row, "run_id").unwrap_or_default();
            let start = super::u64_field(&row, "started_ms", 0);
            let (running, _, _) = watch_started(
                runner,
                project_id,
                &candidate,
                run_id,
                start,
                *handle,
                &wake.data_dir,
            )?;
            if running {
                uncertain::remove(store, &row.id)?;
            }
            Ok(running)
        }
        uncertain::Resolution::Absent | uncertain::Resolution::Hold => Ok(false),
    }
}

/// Tests reconcile one orphaned marked starting row (no reservation)
/// through the production path: only a proved-absent child removes it.
/// True when the row is gone.
#[cfg(feature = "test-runtime")]
pub fn test_reconcile_orphan(
    runner: &RunnerService,
    project_id: &str,
    agent_id: &str,
) -> Result<bool, WeftonError> {
    let store = runner._state.store();
    let Some(row) = store.get(COLL_STARTING, &starting_row_id(project_id, agent_id))? else {
        return Ok(true);
    };
    uncertain::resolve_orphan(runner, project_id, &row)
}

/// Tests reap through the production entry: what a dead starter left
/// behind settles like a lost turn of a dropped task.
#[cfg(feature = "test-runtime")]
pub fn test_reap_children(
    runner: &RunnerService,
    project_id: &str,
) -> Result<Vec<StoredRecord>, WeftonError> {
    super::reap_children(runner, project_id)
}
