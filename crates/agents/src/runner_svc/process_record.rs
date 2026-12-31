//! The runner process record for hosts where one OS lock owns the runner
//! (the Windows `runner run --once`): the lock decides who runs; this record
//! only says which process runs and whether it is still there.
use super::daemon::{query_process_started_at, record_audit, self_pid, write_daemon_pid};
use super::*;

/// How many times a record write is retried when a status reader changed
/// the row between the read and the write.
const WRITE_ATTEMPTS: u32 = 8;

/// What the stored runner record says, checked against the live process table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordedRunner {
    /// No runner has ever been recorded for the project.
    Absent,
    /// The record says the runner stopped.
    Stopped { pid: Option<u32> },
    /// The recorded runner process is alive.
    Live { pid: u32 },
    /// The record said running but its process is gone (or the pid now names
    /// another process); the record was set to stopped.
    Gone { pid: u32 },
}

/// Writes this process as the project's runner with `status`. The caller
/// holds the runner lock, so it is the only writer of `running`; a write that
/// races a status reader's reconcile is retried.
pub fn record_runner_process(
    runner: &RunnerService,
    request: &RunnerRequest,
    status: &str,
) -> Result<(), WeftonError> {
    let pid = self_pid(runner, &request.project_id)?;
    let started = query_process_started_at(runner, pid)?;
    let mut attempt = 0;
    loop {
        match write_daemon_pid(runner, request, pid, started, status) {
            Err(error) if error.code == ErrorCode::Conflict && attempt + 1 < WRITE_ATTEMPTS => {
                attempt += 1;
            }
            result => return result,
        }
    }
}

/// How many times the reconcile reads the record again after another
/// writer changed it between the read and the write.
const RECONCILE_ATTEMPTS: u32 = 4;

/// Reads the project's runner record and checks it against the runner lock
/// and the live process table. The record is live only when another process
/// holds the runner lock (`lock_free` is false) and the recorded process is
/// still the same one: its start identity is the recorded one, or
/// it cannot be queried (another account) while the lock is held. A free lock
/// always means no runner runs, however close a reused pid's start identity
/// is. A record that says `running` and is not live is set to `stopped` with
/// `stopReason=process_gone` and audited. The caller decides `lock_free` once
/// and holds the lock while it acts on a free answer, so no runner can start
/// in between.
pub fn reconcile_runner_record(
    runner: &RunnerService,
    project_id: &str,
    lock_free: bool,
) -> Result<RecordedRunner, WeftonError> {
    for _ in 0..RECONCILE_ATTEMPTS {
        let Some(record) = store_get(runner, COLL_PID, project_id)? else {
            return Ok(RecordedRunner::Absent);
        };
        let pid = field_pid(&record, "pid");
        if field_str(&record, "status").as_deref() != Some("running") {
            return Ok(RecordedRunner::Stopped { pid });
        }
        let pid = pid.unwrap_or(0);
        let recorded = field_process_identity_ms(&record, "processStartedAt");
        let live = !lock_free
            && pid != 0
            && match (query_process_started_at(runner, pid), recorded) {
                (Ok(None), _) => false,
                // Any other creation time means the pid now names another process.
                (Ok(Some(actual)), Some(expected)) => {
                    super::daemon::compare_process(runner, expected, actual, 0)
                        != wefton_execution_ports::runner_host::StartComparison::Other
                }
                // Not readable (another account): the held lock decides.
                (Ok(Some(_)), None) | (Err(_), _) => true,
            };
        if live {
            return Ok(RecordedRunner::Live { pid });
        }
        match runner.store_update_status(project_id, record.version) {
            Ok(()) => {
                let data = BTreeMap::from([
                    (
                        "pid".into(),
                        JsonValue::Number(JsonNumber::Unsigned(u64::from(pid))),
                    ),
                    ("reason".into(), JsonValue::String("process_gone".into())),
                ]);
                record_audit(
                    runner,
                    "system:runner",
                    "runner.record_reconciled",
                    project_id,
                    data,
                )?;
                return Ok(RecordedRunner::Gone { pid });
            }
            // Another writer changed the record first (a runner started or
            // stopped): check the new record the same way.
            Err(error) if error.code == ErrorCode::Conflict => continue,
            Err(error) => return Err(error),
        }
    }
    Err(err(
        ErrorCode::Conflict,
        "the runner record kept changing while it was checked / 檢查期間執行器紀錄持續變動",
        BTreeMap::from([(
            "reason".into(),
            JsonValue::String("runner_record_contended".into()),
        )]),
    ))
}

impl RunnerService {
    fn store_update_status(&self, project_id: &str, version: u64) -> Result<(), WeftonError> {
        self._state
            .store()
            .update(COLL_PID, project_id, Some(version), &mut |record| {
                record
                    .fields
                    .insert("status".into(), JsonValue::String("stopped".into()));
                record.fields.insert(
                    "stopReason".into(),
                    JsonValue::String("process_gone".into()),
                );
                Ok(Some(record.clone()))
            })
            .map(|_| ())
    }
}

/// Settles the turns a runner that is gone left behind, so status never
/// shows a turn of a dead runner as running and its work is never stranded.
/// A row whose process is gone (or whose pid now names another process) is
/// settled (its message returns to QUEUED unless its reply is recorded, its
/// run ends interrupted, its agent is released) and removed; a row whose
/// process is still there stays, because status never hides a live process.
/// Call it only while the caller itself holds the project's runner lock, so
/// no runner can start and own these rows meanwhile. Returns how many rows
/// were settled.
pub fn reap_orphan_turns(runner: &RunnerService, project_id: &str) -> Result<usize, WeftonError> {
    let rows = runner._state.store().list(COLL_RUNNING, &|record| {
        field_str(record, "project_id").as_deref() == Some(project_id)
    })?;
    let live = super::wake::reap_children(runner, project_id)?;
    Ok(rows.len().saturating_sub(live.len()))
}

/// Who may run a runner round: a human principal, or the project's live
/// leader agent. An agent that is unknown, in another project, retired or not
/// the live leader is refused before anything starts. The actor only narrows:
/// it never grants more than the caller's own process already has.
pub fn authorize_runner_run(
    runner: &RunnerService,
    project_id: &str,
    actor: &str,
) -> Result<(), WeftonError> {
    super::control::authorize_runner(runner, project_id, actor, true)
}

/// Who may read the runner status: a human principal, or the project's
/// leader agent.
pub fn authorize_runner_read(
    runner: &RunnerService,
    project_id: &str,
    actor: &str,
) -> Result<(), WeftonError> {
    super::control::authorize_runner(runner, project_id, actor, false)
}

/// The pid the runner record names while it says `running`; read only.
pub fn recorded_running_pid(
    runner: &RunnerService,
    project_id: &str,
) -> Result<Option<u32>, WeftonError> {
    Ok(store_get(runner, COLL_PID, project_id)?
        .filter(|record| field_str(record, "status").as_deref() == Some("running"))
        .and_then(|record| field_pid(&record, "pid")))
}
