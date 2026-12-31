//! What `runner stop` does once the daemon is gone: end the turns that are
//! still on record, check that they are gone, and name the ones that are not.
use super::daemon::process_identity_status;
use super::*;
use wefton_execution_ports::runner_host::RunnerTerminationPolicy;

/// Ends every recorded turn of the project. Returns the process ids of the
/// turns that could not be ended; every turn is tried.
pub(super) fn end_turns(
    runner: &RunnerService,
    project_id: &str,
    policy: RunnerTerminationPolicy,
) -> Result<Vec<String>, WeftonError> {
    let rows = runner._state.store().list(COLL_RUNNING, &|row| {
        field_str(row, "project_id").as_deref() == Some(project_id)
    })?;
    let mut left = Vec::new();
    for row in rows {
        let Some(pid) = field_pid(&row, "pid") else {
            continue;
        };
        let started = field_process_identity_ms(&row, "process_started_at");
        if end_turn(runner, project_id, &row, pid, started, policy).unwrap_or(false) {
            // Put the turn back as an interrupted one, not a failed one. A
            // later round finishes this if it cannot be written now.
            let _ = super::interrupted::settle_stopped_turn(
                runner._state.clone(),
                runner._clock.clone(),
                project_id,
                &row,
            );
        } else {
            left.push(pid.to_string());
        }
    }
    Ok(left)
}

/// True when the process on record is gone (its number free or held by another).
fn end_turn(
    runner: &RunnerService,
    project: &str,
    row: &StoredRecord,
    pid: u32,
    started: Option<u64>,
    policy: RunnerTerminationPolicy,
) -> Result<bool, WeftonError> {
    let gone = |identity| matches!(identity, ProcessIdentity::Dead | ProcessIdentity::Mismatch);
    let identity = process_identity_status(runner, pid, started)?;
    if gone(identity) {
        return Ok(true);
    }
    runner._host.terminate_tree(
        pid,
        started.map(ms_to_system_time),
        policy,
        Duration::from_secs(2),
    )?;
    let ended = gone(super::control::identity_after_termination(
        runner, pid, started,
    )?);
    if ended
        && identity == ProcessIdentity::Match
        && let Ok(store) = runner._state.project_store(project)
    {
        let _ = wefton_messages::tasks_messages::route_owner::note_runner_stop(store, project, row);
    }
    Ok(ended)
}
