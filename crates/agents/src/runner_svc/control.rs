use super::daemon::{pid_alive, process_identity_status, record_audit};
use super::*;

pub(super) fn run_one_round(
    runner: &RunnerService,
    request: &RunnerRequest,
    owner: Option<(u32, u64)>,
) -> Result<(), WeftonError> {
    // Before anything is written: a runner whose data folder is gone ends
    // instead of running the round.
    super::check_data_dir(runner)?;
    runner._state.verify_write_format()?;
    // The round tidies up the install leases: run-use rows whose install
    // lock is free are dead turns' books, so they go with their audits.
    if let Some(tidy) = runner.lease_tidy.as_ref() {
        tidy(runner._state.as_ref(), &request.project_id);
    }
    // A round writes one record after another; on a hard disk the cost of
    // reopening the journal each time would make one round take minutes.
    let _journal = runner._state.store().hold_open();
    run_steps(&[
        &|| {
            super::recover_routed_messages(
                runner._state.clone(),
                runner._clock.clone(),
                runner._host.as_ref(),
                &request.project_id,
                None,
                false,
            )
            .map(|_| ())
        },
        &|| {
            #[cfg(feature = "stall-zero-b")]
            if runner.typed_liveness
                && let Some(safety_round) = super::round::SAFETY_ROUND
            {
                return safety_round(runner, request, owner);
            }
            run_legacy_round(runner, request, owner)
        },
    ])
}

/// Results of finished turns that are still to be written down.
fn register_pending_reports(runner: &RunnerService, project: &str) -> Result<(), WeftonError> {
    runner._sessions.register_pending_reports(project)
}

pub(super) fn run_timers(runner: &RunnerService, project: &str) -> Result<(), WeftonError> {
    #[cfg(feature = "stall-zero-c")]
    if let Some(consumption_round) = super::board_impl::CONSUMPTION_ROUND {
        consumption_round(runner, project)?;
    }
    super::timers::timers_round(runner, project)
}

pub(super) fn validate_round(runner: &RunnerService) -> Result<(), WeftonError> {
    if runner.maintenance.is_none() && !runner.maintenance_absent {
        return Err(err(
            ErrorCode::Unsupported,
            "runner round and container removal are unavailable",
            BTreeMap::new(),
        ));
    }
    Ok(())
}

pub(super) fn run_legacy_round(
    runner: &RunnerService,
    request: &RunnerRequest,
    owner: Option<(u32, u64)>,
) -> Result<(), WeftonError> {
    let mut scoped = runner.clone();
    scoped.launches_paused = request.paused;
    let runner = &scoped;
    let project_id = &request.project_id;
    let mut stopped = || match owner {
        Some((pid, started_ms)) => {
            super::daemon::stop_requested(runner, project_id, pid, started_ms)
        }
        None => Ok(false),
    };
    super::round::observe_stop(&mut stopped)?;
    validate_round(runner)?;
    let maintenance = &runner.maintenance;
    let now = runner._clock.now();
    let pass = (|| -> Result<(), WeftonError> {
        if let Some(holds) = &runner.holds {
            holds(now)?;
        }
        let Some(maintenance) = maintenance else {
            return Ok(());
        };
        if runner.maintenance_owns_schedule {
            return maintenance(project_id);
        }
        let existing = store_get(runner, "runner-maintenance", project_id)?;
        let last = existing
            .as_ref()
            .and_then(|record| field_u64(record, "last_ok"))
            .map(ms_to_system_time);
        let retry_ready = runner
            .maintenance_failed_at
            .lock()
            .map_err(|_| {
                err(
                    ErrorCode::IoError,
                    "maintenance retry lock failed",
                    BTreeMap::new(),
                )
            })?
            .is_none_or(|failed| {
                now.duration_since(failed)
                    .is_ok_and(|elapsed| elapsed >= Duration::from_secs(60))
            });
        if retry_ready
            && super::maintenance_due::maintenance_due(now, last, Duration::from_secs(6 * 60 * 60))
        {
            maintenance(project_id)?;
            let fields = BTreeMap::from([(
                "last_ok".into(),
                JsonValue::Number(JsonNumber::Unsigned(now_ms(runner, project_id)?)),
            )]);
            if let Some(record) = existing {
                runner._state.store().update(
                    "runner-maintenance",
                    project_id,
                    Some(record.version),
                    &mut |record| {
                        record.fields = fields.clone();
                        Ok(Some(record.clone()))
                    },
                )?;
            } else {
                store_insert(runner, "runner-maintenance", project_id, fields)?;
            }
        }
        Ok(())
    })();
    if let Err(error) = pass {
        // A gone or unreachable folder is not a maintenance failure to
        // report and retry: it ends the round at once, without writing a
        // maintenance-failed audit row below the folder.
        if !matches!(
            super::classify_store_error(&error),
            super::StoreError::Other
        ) {
            return Err(error);
        }
        if let Ok(mut failed_at) = runner.maintenance_failed_at.lock() {
            *failed_at = Some(now);
        }
        if record_audit(
            runner,
            "system:runner",
            "runner.maintenance_failed",
            project_id,
            BTreeMap::new(),
        )
        .is_err()
        {
            wefton_foundation::eprintln_clean!("runner maintenance failed / runner 維護失敗");
        }
    }
    run_steps(&[
        &|| super::wake::wake_round(runner, project_id, request.once),
        &|| super::reminders::round(runner, request),
        &|| run_timers(runner, project_id),
        &|| super::stall::stall_round(runner, project_id),
        &|| register_pending_reports(runner, project_id),
        &|| super::loopguard::loopguard_round(runner, request, owner),
    ])
}

/// Runs the round steps in order. One step's error does not stop the
/// others and the first one is reported; a gone or unreachable folder ends
/// the round at once instead, without running the rest.
fn run_steps(steps: &[&dyn Fn() -> Result<(), WeftonError>]) -> Result<(), WeftonError> {
    let mut first: Result<(), WeftonError> = Ok(());
    for step in steps {
        match step() {
            Ok(()) => {}
            Err(error) => match super::classify_store_error(&error) {
                super::StoreError::Gone
                | super::StoreError::Unreachable
                | super::StoreError::WriteRefused => return Err(error),
                super::StoreError::Other => {
                    if first.is_ok() {
                        first = Err(error);
                    }
                }
            },
        }
    }
    first
}
pub(super) fn authorize_runner(
    runner: &RunnerService,
    project_id: &str,
    actor: &str,
    stop: bool,
) -> Result<(), WeftonError> {
    let denied = |reason: &str| {
        let details = BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]);
        err(ErrorCode::Forbidden, "runner access forbidden", details)
    };
    if let Some(name) = actor.strip_prefix("human:") {
        if !name.trim().is_empty() && !name.chars().any(char::is_control) {
            return Ok(());
        }
        return Err(denied("runner_actor_invalid"));
    }
    let id = actor
        .strip_prefix("agent:")
        .filter(|id| !id.is_empty() && !id.chars().any(char::is_whitespace))
        .ok_or_else(|| denied("runner_actor_invalid"))?;
    let agent = runner
        ._state
        .store()
        .get("agents", id)?
        .ok_or_else(|| denied("runner_agent_unknown"))?;
    if field_str(&agent, "projectId").as_deref() != Some(project_id) {
        return Err(denied("runner_agent_project"));
    }
    if !matches!(agent.fields.get("retiredAt"), None | Some(JsonValue::Null))
        || !matches!(
            agent.fields.get("revoked"),
            None | Some(JsonValue::Bool(false))
        )
        || !matches!(
            field_str(&agent, "status").as_deref(),
            Some("IDLE" | "BUSY")
        )
    {
        return Err(denied("runner_agent_not_live"));
    }
    if field_str(&agent, "role").as_deref() != Some("leader") {
        return Err(denied(if stop {
            "runner_actor_not_main"
        } else {
            "runner_read_forbidden"
        }));
    }
    // A leader acts, and reads, only while it holds the project's live lease.
    let refused = if stop {
        "runner_actor_not_main"
    } else {
        "runner_read_forbidden"
    };
    let leases = crate::lease_store::lease_store(
        runner._state.clone(),
        Duration::from_millis(crate::lease_store::default_lease_ttl_ms()),
    )
    .map_err(|_| denied(refused))?;
    let live = crate::lease_store::live_leader(&leases, project_id, runner._clock.now())
        .map_err(|_| denied(refused))?;
    if live.as_ref().map(|lease| lease.leader_id.as_str()) != Some(id) {
        return Err(denied(refused));
    }
    Ok(())
}

/// Stops the daemon, then ends the turns it left behind.
pub(super) fn stop_runner_impl(
    runner: &RunnerService,
    project_id: &str,
    actor: &str,
    grace: std::time::Duration,
    policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
    keep_wanted: bool,
) -> Result<crate::runner_svc::DaemonStopReceipt, wefton_foundation::core_error::WeftonError> {
    let mut receipt = match stop_daemon(runner, project_id, actor, grace, policy, keep_wanted) {
        Ok(receipt) => receipt,
        Err(mut error) => {
            // The number on record belongs to another process, so the daemon
            // is gone; its turns still have to be ended.
            if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "pid_identity_mismatch")
            {
                let left = super::stop_turns::end_turns(runner, project_id, policy)?;
                if !left.is_empty() {
                    // The message is what reaches the person.
                    error.message = format!(
                        "{}; turns still running, processes {} / 回合仍在執行，程序 {}",
                        error.message,
                        left.join(" "),
                        left.join(" ")
                    );
                    error.details.insert(
                        "children_not_stopped".into(),
                        JsonValue::String(left.join(", ")),
                    );
                }
            }
            return Err(error);
        }
    };
    // While the daemon may still live, its turns are its own.
    if !matches!(
        receipt.reason.as_deref(),
        Some("pid_identity_unconfirmed" | "process_still_alive")
    ) {
        receipt.children_not_stopped = super::stop_turns::end_turns(runner, project_id, policy)?;
    }
    Ok(receipt)
}

/// Identity of a process just ended, re-checked until it reads gone: a
/// kill that succeeded can still read alive while its zombie is unreaped.
pub(super) fn identity_after_termination(
    runner: &crate::runner_svc::RunnerService,
    pid: u32,
    started: Option<u64>,
) -> Result<ProcessIdentity, wefton_foundation::core_error::WeftonError> {
    let mut identity = process_identity_status(runner, pid, started)?;
    for _ in 0..10 {
        if matches!(identity, ProcessIdentity::Dead | ProcessIdentity::Mismatch) {
            return Ok(identity);
        }
        runner._clock.sleep(50);
        identity = process_identity_status(runner, pid, started)?;
    }
    Ok(identity)
}

fn stop_daemon(
    runner: &RunnerService,
    project_id: &str,
    actor: &str,
    grace: Duration,
    policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
    keep_wanted: bool,
) -> Result<DaemonStopReceipt, WeftonError> {
    use wefton_execution_ports::runner_host::{
        RunnerTerminationOutcome as Outcome, RunnerTerminationPolicy,
    };
    authorize_runner(runner, project_id, actor, true)?;
    let identity_error = |pid, mismatch| {
        let (message, reason) = if mismatch {
            (
                "the recorded pid belongs to a different process; refusing to stop it (reason: pid_identity_mismatch)",
                "pid_identity_mismatch",
            )
        } else {
            (
                "cannot confirm the recorded process identity; refusing to stop it (reason: pid_identity_unconfirmed)",
                "pid_identity_unconfirmed",
            )
        };
        conflict(
            message,
            reason,
            BTreeMap::from([(
                "pid".into(),
                JsonValue::Number(JsonNumber::Unsigned(u64::from(pid))),
            )]),
        )
    };
    let strict = policy == RunnerTerminationPolicy::RequireConfirmed;
    let audited = std::cell::Cell::new(false);
    let holder = super::control_record::stop(runner, project_id, actor, keep_wanted, |holder| {
        match process_identity_status(runner, holder.pid, holder.started_ms)? {
            ProcessIdentity::Dead => Ok(false),
            ProcessIdentity::Mismatch => Err(identity_error(holder.pid, true)),
            ProcessIdentity::Unconfirmed
            | ProcessIdentity::Possible
            | ProcessIdentity::PidOnlyAlive
                if strict =>
            {
                Err(identity_error(holder.pid, false))
            }
            _ => {
                runner._host.validate_termination_target(holder.pid)?;
                if !audited.get() {
                    record_audit(
                        runner,
                        actor,
                        "runner.daemon_stop",
                        project_id,
                        BTreeMap::new(),
                    )?;
                    audited.set(true);
                }
                Ok(true)
            }
        }
    })?;
    // The daemon ends in order first (it sees the stop in the record and
    // runs stop_children, its audit row and its retire); SIGTERM through
    // the unit comes only after the grace runs out. Only a pending
    // auto-restart with no live process is cancelled first. When the unit
    // state cannot be read at all, nothing is stopped early either.
    let unit_status = runner._host.runner_unit_status(project_id);
    let unit_live = unit_status.as_ref().is_some_and(|status| {
        status.main_pid > 0
            && matches!(
                status.active_state.as_str(),
                "active" | "activating" | "reloading" | "deactivating"
            )
    });
    let mut unit_handled = false;
    if unit_status.is_some() && !unit_live {
        unit_handled = runner._host.stop_runner_unit(project_id)?;
    }
    let live = holder.as_ref().is_some_and(|(_, live)| *live);
    let mut receipt = DaemonStopReceipt {
        stopped: live || unit_handled,
        reason: (!(live || unit_handled)).then(|| "not_running".into()),
        method: if unit_handled { "systemd" } else { "graceful" }.into(),
        pid: holder.as_ref().map(|(holder, _)| holder.pid),
        children_not_stopped: vec![],
    };
    super::daemon::clear_unit_crashes_impl(runner, project_id);
    let Some((holder, true)) = holder else {
        if !unit_handled && runner._host.stop_runner_unit(project_id)? {
            // No holder on record, but a live unit lingers: stop it too.
            receipt.stopped = true;
            receipt.reason = None;
            receipt.method = "systemd".into();
        }
        return Ok(receipt);
    };
    let pid = holder.pid;
    let started = holder.started_ms;
    let identity = || process_identity_status(runner, pid, started);
    let gone = |status| matches!(status, ProcessIdentity::Dead | ProcessIdentity::Mismatch);
    let mut remaining = u64::try_from(grace.as_millis()).unwrap_or(u64::MAX);
    while remaining > 0 && !gone(identity()?) {
        let step = remaining.min(100);
        runner._clock.sleep(step);
        remaining -= step;
    }
    if !gone(identity()?) {
        // Grace ran out: SIGTERM through the unit now, and only now. When
        // the unit's signal ended it, that is the method; otherwise the
        // forced tree termination below decides as before.
        if !unit_handled
            && runner._host.stop_runner_unit(project_id)?
            && gone(identity_after_termination(runner, pid, started)?)
        {
            receipt.method = "systemd".into();
            super::control_record::clear_finished_stop(runner, project_id, &holder)?;
            return Ok(receipt);
        }
        receipt.method = "forced".into();
        let outcome = runner._host.terminate_tree(
            pid,
            started.map(ms_to_system_time),
            policy,
            Duration::from_secs(2),
        )?;
        let final_identity = identity_after_termination(runner, pid, started)?;
        if !gone(final_identity) {
            if outcome == Outcome::IdentityMismatch {
                let mut error = identity_error(pid, true);
                error.details.remove("pid");
                return Err(error);
            }
            if outcome == Outcome::IdentityUnconfirmed
                || matches!(
                    final_identity,
                    ProcessIdentity::Unconfirmed
                        | ProcessIdentity::Possible
                        | ProcessIdentity::PidOnlyAlive
                )
            {
                if !strict {
                    receipt.stopped = false;
                    receipt.reason = Some("pid_identity_unconfirmed".into());
                    return Ok(receipt);
                }
                return Err(identity_error(pid, false));
            }
            return Err(conflict(
                "runner is still alive after termination / 執行器在終止後仍在執行",
                "process_still_alive",
                BTreeMap::new(),
            ));
        }
    } else if !unit_handled {
        // The daemon ended in order during grace: unload its transient
        // unit too, best-effort (the stop already succeeded).
        let _ = runner._host.stop_runner_unit(project_id);
    }
    super::control_record::clear_finished_stop(runner, project_id, &holder)?;
    Ok(receipt)
}

pub(super) fn session_turn_liveness_impl(
    runner: &crate::runner_svc::RunnerService,
    project_id: &str,
    agent: &crate::agent_registry::AgentRecord,
    turn: &crate::agent_registry::CurrentTurn,
) -> Result<crate::runner_svc::TurnLiveness, wefton_foundation::core_error::WeftonError> {
    let child_id = format!("{project_id}:{}", agent.id);
    let record = store_get(runner, COLL_CHILD, &child_id)?;
    let Some(rec) = record else {
        return Ok(TurnLiveness {
            alive: false,
            definitive: false,
            reason: Some(LivenessReason::NoLiveSessionRecord),
        });
    };
    let lost = field_str(&rec, "outcome").as_deref() == Some("lost");
    if lost || field_str(&rec, "status").as_deref() == Some("ended") {
        return Ok(TurnLiveness {
            alive: false,
            definitive: true,
            reason: Some(if lost {
                LivenessReason::SessionLost
            } else {
                LivenessReason::SessionEnded
            }),
        });
    }
    let pid = field_pid(&rec, "pid").unwrap_or(0);
    if !pid_alive(runner, pid)? {
        return Ok(TurnLiveness {
            alive: false,
            definitive: true,
            reason: Some(LivenessReason::DeadPid),
        });
    }
    let started = field_u64(&rec, "process_started_at");
    let identity = process_identity_status(runner, pid, started)?;
    if matches!(identity, ProcessIdentity::Mismatch | ProcessIdentity::Dead) {
        return Ok(TurnLiveness {
            alive: false,
            definitive: true,
            reason: Some(if identity == ProcessIdentity::Mismatch {
                LivenessReason::ProcessIdentityMismatch
            } else {
                LivenessReason::DeadPid
            }),
        });
    }
    let turn_ms = turn
        .started_at
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_millis() as u64);
    let session_ms = field_u64(&rec, "started_at");
    if let (Some(t), Some(s)) = (turn_ms, session_ms)
        && t < s
    {
        return Ok(TurnLiveness {
            alive: false,
            definitive: true,
            reason: Some(LivenessReason::TurnPredatesSession),
        });
    }
    let running = field_str(&rec, "status").as_deref() == Some("running");
    Ok(TurnLiveness {
        alive: running,
        definitive: false,
        reason: if running {
            None
        } else {
            Some(LivenessReason::SessionNotRunning)
        },
    })
}

#[cfg(test)]
mod step_tests {
    use super::*;

    fn tagged(reason: &str) -> WeftonError {
        err(
            ErrorCode::IoError,
            "the step failed",
            BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
        )
    }

    fn untagged() -> WeftonError {
        err(ErrorCode::IoError, "the step failed", BTreeMap::new())
    }

    #[test]
    fn other_errors_run_every_step_and_report_the_first() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let ran = AtomicUsize::new(0);
        let error = run_steps(&[
            &|| {
                ran.fetch_add(1, Ordering::SeqCst);
                Err(err(
                    ErrorCode::IoError,
                    "first step failed",
                    BTreeMap::new(),
                ))
            },
            &|| {
                ran.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            &|| {
                ran.fetch_add(1, Ordering::SeqCst);
                Err(untagged())
            },
        ])
        .unwrap_err();
        assert_eq!(ran.load(Ordering::SeqCst), 3);
        assert_eq!(error.message, "first step failed");
    }

    #[test]
    fn gone_and_unreachable_steps_run_nothing_after_them() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        for reason in ["data_dir_gone", "data_dir_unreachable"] {
            let ran = AtomicUsize::new(0);
            let error = run_steps(&[
                &|| {
                    ran.fetch_add(1, Ordering::SeqCst);
                    Err(untagged())
                },
                &|| {
                    ran.fetch_add(1, Ordering::SeqCst);
                    Err(tagged(reason))
                },
                &|| {
                    ran.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            ])
            .unwrap_err();
            assert_eq!(ran.load(Ordering::SeqCst), 2, "stops at {reason}");
            assert_eq!(
                classify_store_error(&error),
                if reason == "data_dir_gone" {
                    StoreError::Gone
                } else {
                    StoreError::Unreachable
                }
            );
        }
    }
}
