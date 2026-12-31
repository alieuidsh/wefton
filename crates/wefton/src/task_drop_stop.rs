//! What `task close --drop` ends besides the task: the running turns of
//! the dropped task, the documented way (`session stop` ends a turn by
//! terminating its own process tree and settling its rows; this does the
//! same for the turns whose message names the dropped task, worker and
//! reviewer turns alike). A queued or held turn never starts: the drop
//! already withdrew its message, and only queued messages start turns. A
//! turn caught mid-start (its starting row, written before its child
//! exists) is waited on, bounded, until it settles or runs.
//!
//! The half work stays where it is (nothing here touches git or
//! worktrees) and the caller names the seat folder in its answer.
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_execution_ports::process::{LocalProbePort, ProcessPort};
use wefton_execution_ports::runner_host::{
    RunnerHostPort, RunnerTerminationPolicy, StartComparison,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{StatePorts, StoredRecord};

/// How long ending one turn's tree may take, like `session stop`.
const TERMINATE_TIMEOUT: Duration = Duration::from_secs(10);
const IDENTITY_TIMEOUT: Duration = Duration::from_secs(2);
/// How long the drop waits for one starting turn to settle or run. Past
/// it the turn is reported unstopped; the next drop finishes it.
const STARTING_TIMEOUT: Duration = Duration::from_secs(10);
/// A turn being started, written before its child exists (the runner
/// owns these rows; the drop only reads and waits on them).
const COLL_STARTING: &str = "runner-starting";

/// The process ports one stop needs, bundled so the call stays small.
struct StopPorts<'a> {
    host: &'a dyn RunnerHostPort,
    probe: &'a dyn LocalProbePort,
    process: &'a dyn ProcessPort,
}

/// One running turn of the dropped task, and whether it is gone now.
pub(crate) struct StoppedTurn {
    pub agent_id: String,
    pub run_id: String,
    pub pid: u32,
    /// The process is gone (it was ended, or it was already gone).
    pub ended: bool,
    /// The start never confirmed its child: reconciliation still owns
    /// it, so the drop claims nothing about it having stopped.
    pub uncertain: bool,
    /// The seat folder that keeps the half work, when the seat names one.
    pub worktree: Option<String>,
}

/// One attached review copy that holds changes, for the drop to name.
/// The drop removes no copy at all, neither the task's own (`part`
/// none) nor one divided-review part's.
pub(crate) struct NamedDropCopy {
    pub part: Option<String>,
    pub dir: std::path::PathBuf,
}

/// Every divided-review part's attached copy, by part id. At most sixteen.
fn part_copies_of(
    fields: &std::collections::BTreeMap<String, JsonValue>,
) -> Vec<(Option<String>, JsonValue)> {
    let mut copies = Vec::new();
    if let Some(JsonValue::Object(parts)) = fields.get(wefton_review::review::parts::PARTS_FIELD) {
        let mut ids: Vec<&String> = parts.keys().collect();
        ids.sort();
        for id in ids.into_iter().take(16) {
            if let Some(JsonValue::Object(entry)) = parts.get(id)
                && let Some(value @ JsonValue::Object(_)) = entry.get("copy")
            {
                copies.push((Some(id.clone()), value.clone()));
            }
        }
    }
    copies
}

/// The review copies attached to a task row: the single copy and every
/// part's copy.
fn attached_copies_of(
    fields: &std::collections::BTreeMap<String, JsonValue>,
) -> Vec<(Option<String>, JsonValue)> {
    let mut copies = Vec::new();
    if let Some(value @ JsonValue::Object(_)) = fields.get("reviewCopy") {
        copies.push((None, value.clone()));
    }
    copies.extend(part_copies_of(fields));
    copies
}

/// The attached review copies that hold changes, for the drop to name.
/// Read-only: the drop removes no copy at all, and the regular sweep
/// takes idle ones later by its own rules. Running it twice names the
/// same copies again.
pub(crate) fn changed_drop_copies(
    state: &Arc<dyn StatePorts>,
    project: &str,
    task_id: &str,
) -> Result<Vec<NamedDropCopy>, WeftonError> {
    let store = state.project_store(project)?;
    let Some(task) = store.get("tasks", task_id)? else {
        return Ok(Vec::new());
    };
    let attached = attached_copies_of(&task.fields);
    if attached.is_empty() {
        return Ok(Vec::new());
    }
    let copies_handle = wefton_review::review_copy::review_copies(
        state.clone(),
        project.to_owned(),
        Arc::new(wefton_process::clock::NativeClock),
    );
    let mut named = Vec::new();
    for (part, value) in &attached {
        // A value that is no copy (legacy shape) names nothing.
        let outcome =
            wefton_review::review_copy::drop_copy_changed(&copies_handle, task_id, value)?;
        if let Some((true, dir)) = outcome {
            named.push(NamedDropCopy {
                part: part.clone(),
                dir,
            });
        }
    }
    named.sort_by(|left, right| left.part.cmp(&right.part));
    Ok(named)
}

fn text(row: &StoredRecord, key: &str) -> Option<String> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.clone()),
        _ => None,
    }
}

fn unsigned(row: &StoredRecord, key: &str) -> Option<u64> {
    match row.fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
        Some(JsonValue::Number(JsonNumber::Signed(value))) if *value >= 0 => Some(*value as u64),
        _ => None,
    }
}

fn ms_to_system_time(ms: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(ms)
}

fn system_time_to_ms(time: SystemTime) -> Option<u64> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
}

/// How the recorded start compares with the pid's start now. Only a
/// confirmed match may be signalled; anything else settles at most. A
/// probe that fails fails the check (like the runner's own): a live
/// turn is never settled on a guess.
fn identity(
    ports: &StopPorts<'_>,
    pid: u32,
    recorded: Option<u64>,
) -> Result<Identity, WeftonError> {
    if pid < 2 {
        return Ok(Identity::Damaged);
    }
    let alive = ports.probe.is_pid_alive(pid)?;
    // A zombie has exited: only its parent's reap is missing, which a
    // non-parent can neither do nor wait for. The runner's own
    // liveness reads it dead the same way.
    if alive && ports.process.process_zombie(pid).unwrap_or(false) {
        return Ok(Identity::Gone);
    }
    let Some(recorded) = recorded else {
        return Ok(if alive {
            Identity::Unconfirmed
        } else {
            Identity::Gone
        });
    };
    if !alive {
        return Ok(Identity::Gone);
    }
    let current = ports
        .host
        .process_start_identity(pid, IDENTITY_TIMEOUT)
        .ok()
        .flatten()
        .and_then(system_time_to_ms);
    let Some(current) = current else {
        return Ok(if ports.probe.is_pid_alive(pid)? {
            Identity::Unconfirmed
        } else {
            Identity::Gone
        });
    };
    Ok(match ports.host.compare_start(recorded, current) {
        Some(StartComparison::Same) => Identity::Match(ms_to_system_time(recorded)),
        Some(StartComparison::Possible) => Identity::Unconfirmed,
        Some(StartComparison::Other) => Identity::Gone,
        None if recorded.abs_diff(current) <= 2_000 => Identity::Match(ms_to_system_time(recorded)),
        None => Identity::Gone,
    })
}

enum Identity {
    /// A damaged row: never signalled.
    Damaged,
    /// The recorded process.
    Match(SystemTime),
    /// Gone, or the pid now names another process.
    Gone,
    /// Alive but not proven the recorded one: never signalled.
    Unconfirmed,
}

/// One withdrawal-and-end call for both `task close --drop` and `task
/// close --force`: the task's live messages (notices, open questions,
/// review and rework requests) are withdrawn first, so no queued or held
/// turn starts, then its running and starting turns end. Delivered
/// messages stay as history. Running it twice ends nothing new.
pub(crate) fn withdraw_and_end_turns(
    state: &Arc<dyn StatePorts>,
    project: &str,
    task_id: &str,
    reason: &str,
) -> Result<Vec<StoppedTurn>, WeftonError> {
    let store = state.project_store(project)?;
    let live: Vec<String> = ["QUEUED", "ROUTED", "INJECTED"].map(str::to_string).into();
    let ending = store.list("messages", &|row| {
        matches!(row.fields.get("task_id"), Some(JsonValue::String(id)) if id == task_id)
            && matches!(row.fields.get("delivery_state"), Some(JsonValue::String(state)) if live.iter().any(|live| live == state))
    })?;
    for mut record in ending {
        let id = record.id.clone();
        record.fields.insert(
            "delivery_state".into(),
            JsonValue::String("WITHDRAWN".into()),
        );
        record.fields.insert(
            "withdrawnReason".into(),
            JsonValue::String(reason.to_string()),
        );
        store.update("messages", &id, None, &mut |_| Ok(Some(record.clone())))?;
    }
    end_task_turns(state, project, task_id)
}

/// One stopped turn as the person reads it: what was stopped and where
/// the half work stays, or the one line that says it was not confirmed
/// ended.
pub(crate) fn format_stopped_turn(turn: &StoppedTurn) -> String {
    let where_kept = turn.worktree.as_deref().unwrap_or("its seat folder");
    if turn.ended {
        format!(
            "stopped turn {} on {} (pid {}), half work stays in {} / 已停止 {} 的回合 {}（程序 {}），未完成的工作留在 {}",
            turn.run_id,
            turn.agent_id,
            turn.pid,
            where_kept,
            turn.agent_id,
            turn.run_id,
            turn.pid,
            where_kept
        )
    } else if turn.uncertain {
        format!(
            "turn {} on {} did not confirm its start (not confirmed ended); the runner's reconciliation ends it if it runs / {} 的回合 {} 未確認啟動（未確認已結束），執行器的核對會在它執行時結束它",
            turn.run_id, turn.agent_id, turn.agent_id, turn.run_id
        )
    } else if turn.pid == 0 {
        format!(
            "could not stop starting turn {} on {}, it may still start / 無法停止 {} 正在啟動的回合 {}，它可能仍會啟動",
            turn.run_id, turn.agent_id, turn.agent_id, turn.run_id
        )
    } else {
        format!(
            "could not stop turn {} on {} (pid {}), it may still run / 無法停止 {} 的回合 {}（程序 {}），可能仍在執行",
            turn.run_id, turn.agent_id, turn.pid, turn.agent_id, turn.run_id, turn.pid
        )
    }
}

/// Ends the running turns whose message names `task_id`: the turn's own
/// process tree only, then the same settle `runner stop` uses (a dropped
/// task's message is withdrawn, so nothing is requeued and no held turn
/// starts again). Every turn is tried; a failure to end one names its
/// pid and keeps the row, so a later round still sees it.
pub(crate) fn end_task_turns(
    state: &Arc<dyn StatePorts>,
    project: &str,
    task_id: &str,
) -> Result<Vec<StoppedTurn>, WeftonError> {
    let host = wefton_process::native_runner_host(None)?;
    let probe = wefton_process::runtime_probe::LocalExecutableProbe;
    let process = wefton_process::tree_supervision::native_tree_supervisor(false);
    let ports = StopPorts {
        host: &host,
        probe: &probe,
        process: &process,
    };
    end_task_turns_with(state, project, task_id, &ports)
}

fn end_task_turns_with(
    state: &Arc<dyn StatePorts>,
    project: &str,
    task_id: &str,
    ports: &StopPorts<'_>,
) -> Result<Vec<StoppedTurn>, WeftonError> {
    let store = state.project_store(project)?;
    // One row per agent at most: the scan stays small.
    let rows = store.list("runner-running", &|row| {
        text(row, "project_id").as_deref() == Some(project)
    })?;
    let mut stopped = Vec::new();
    let mut failed: Option<WeftonError> = None;
    for row in rows {
        let agent_id = text(&row, "agent_id").unwrap_or_default();
        let run_id = text(&row, "run_id").unwrap_or_default();
        let message_id = text(&row, "message_id").unwrap_or_default();
        if agent_id.is_empty() || message_id.is_empty() {
            continue;
        }
        // Only the dropped task's own turns: the seat may have moved on.
        let ours = store
            .get("messages", &message_id)?
            .and_then(|message| text(&message, "task_id"))
            .as_deref()
            == Some(task_id);
        if !ours {
            continue;
        }
        let pid = unsigned(&row, "pid").and_then(|pid| u32::try_from(pid).ok());
        let started = unsigned(&row, "process_started_at");
        let worktree = crate::next_commands::seat_worktree(store, &agent_id);
        let Some(pid) = pid else {
            continue;
        };
        match end_one_turn(state, project, &row, pid, started, ports) {
            Ok(ended) => stopped.push(StoppedTurn {
                agent_id,
                run_id,
                pid,
                ended,
                uncertain: false,
                worktree,
            }),
            // Every turn is tried; a failure names its seat and fails
            // the answer at the end, so nothing silently keeps running.
            Err(error) => {
                failed = Some(WeftonError {
                    code: error.code,
                    message: format!("could not end the turn of {agent_id}: {}", error.message),
                    details: error.details,
                });
            }
        }
    }
    // A start that has written its row but no running row yet: the
    // drop committed first, then looks. For a starting row it waits,
    // bounded, until the start settles it or runs; a newly running turn
    // ends like any other, and a settled one needs no word. The starter
    // removes its own row, so the drop never deletes these rows.
    let starting = match store.list_bounded(
        COLL_STARTING,
        &|row| text(row, "project_id").as_deref() == Some(project),
        1_024,
        4_096_000,
    )? {
        wefton_state_ports::store::Bounded::Complete(rows) => rows,
        wefton_state_ports::store::Bounded::Exceeded { .. } => {
            return Err(WeftonError {
                code: ErrorCode::LimitExceeded,
                message: format!(
                    "too many starting turns in {project} to end the drop's turns safely / 專案 {project} 正在啟動的回合太多，無法安全結束捨棄任務的回合"
                ),
                details: Default::default(),
            });
        }
    };
    for row in starting {
        let agent_id = text(&row, "agent_id").unwrap_or_default();
        let run_id = text(&row, "run_id").unwrap_or_default();
        let message_id = text(&row, "message_id").unwrap_or_default();
        if agent_id.is_empty() || run_id.is_empty() || message_id.is_empty() {
            continue;
        }
        let ours = store
            .get("messages", &message_id)?
            .and_then(|message| text(&message, "task_id"))
            .as_deref()
            == Some(task_id);
        if !ours {
            continue;
        }
        // Already covered above: it runs by now under the same run.
        if stopped
            .iter()
            .any(|turn: &StoppedTurn| turn.run_id == run_id)
        {
            continue;
        }
        match wait_starting_turn(state, project, &row, ports) {
            Ok(None) => {}
            Ok(Some(turn)) => stopped.push(turn),
            Err(error) => {
                failed = Some(WeftonError {
                    code: error.code,
                    message: format!("could not end the turn of {agent_id}: {}", error.message),
                    details: error.details,
                });
            }
        }
    }
    if let Some(error) = failed {
        return Err(error);
    }
    // One stable order for the answer: by seat, then by run.
    stopped.sort_by(|left, right| {
        left.agent_id
            .cmp(&right.agent_id)
            .then(left.run_id.cmp(&right.run_id))
    });
    Ok(stopped)
}

/// Waits for one starting turn to settle or run: `None` when it settled
/// on its own (the starter saw the drop and withdrew), otherwise the
/// turn to report — ended when it ran and died, still unresolved past
/// the bound, or of uncertain ownership (reconciliation still owns it,
/// so the drop claims nothing about it having stopped).
fn wait_starting_turn(
    state: &Arc<dyn StatePorts>,
    project: &str,
    row: &StoredRecord,
    ports: &StopPorts<'_>,
) -> Result<Option<StoppedTurn>, WeftonError> {
    let store = state.project_store(project)?;
    let agent_id = text(row, "agent_id").unwrap_or_default();
    let run_id = text(row, "run_id").unwrap_or_default();
    let row_id = format!("{project}:{agent_id}");
    let worktree = crate::next_commands::seat_worktree(store, &agent_id);
    let deadline = std::time::Instant::now() + STARTING_TIMEOUT;
    loop {
        // It runs now: end it like any running turn.
        if let Some(running) = store.get("runner-running", &row_id)?
            && text(&running, "run_id").as_deref() == Some(run_id.as_str())
        {
            let pid = unsigned(&running, "pid").and_then(|pid| u32::try_from(pid).ok());
            let started = unsigned(&running, "process_started_at");
            let Some(pid) = pid else {
                // A running row without a pid is damaged: settle at most
                // is the runner's job; report it unresolved here.
                return Ok(Some(StoppedTurn {
                    agent_id,
                    run_id,
                    pid: 0,
                    ended: false,
                    uncertain: false,
                    worktree,
                }));
            };
            let ended = end_one_turn(state, project, &running, pid, started, ports)?;
            return Ok(Some(StoppedTurn {
                agent_id,
                run_id,
                pid,
                ended,
                uncertain: false,
                worktree,
            }));
        }
        // Our start settled on its own, or another start owns the seat
        // now: nothing of ours is left to wait for.
        let current = store.get(COLL_STARTING, &row_id)?;
        let settled = match &current {
            None => true,
            Some(current) => text(current, "run_id").as_deref() != Some(run_id.as_str()),
        };
        if settled {
            return Ok(None);
        }
        if std::time::Instant::now() >= deadline {
            let uncertain = current
                .as_ref()
                .and_then(|row| text(row, "state"))
                .as_deref()
                == Some("uncertain");
            let pid = unsigned(row, "pid")
                .and_then(|pid| u32::try_from(pid).ok())
                .unwrap_or(0);
            return Ok(Some(StoppedTurn {
                agent_id,
                run_id,
                pid: if uncertain { 0 } else { pid },
                ended: false,
                uncertain,
                worktree,
            }));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// True when the process on record is gone (ended, or already gone).
/// Only a confirmed match is ever signalled (the DANGER rule: never a
/// pid below 2, never an unconfirmed one); anything else settles at
/// most. A turn that is still alive keeps its row.
fn end_one_turn(
    state: &Arc<dyn StatePorts>,
    project: &str,
    row: &StoredRecord,
    pid: u32,
    started: Option<u64>,
    ports: &StopPorts<'_>,
) -> Result<bool, WeftonError> {
    ports.host.validate_termination_target(pid)?;
    let clock: Arc<dyn wefton_execution_ports::clock::ClockPort> =
        Arc::new(wefton_process::clock::NativeClock);
    let settle = || {
        wefton_agents::runner_svc::settle_stopped_turn(state.clone(), clock.clone(), project, row)
            .map(|_| ())
    };
    match identity(ports, pid, started)? {
        Identity::Unconfirmed => {
            // Alive but not proven the recorded one: never signalled.
            // The row stays, so a later round still sees it.
            Ok(false)
        }
        Identity::Damaged | Identity::Gone => {
            // No live process to end (a damaged row carries no usable
            // pid): only the rows are settled. A Conflict means the
            // runner settled it first, which is the same end.
            match settle() {
                Ok(()) => Ok(true),
                Err(error) if error.code == ErrorCode::Conflict => Ok(true),
                Err(error) => Err(error),
            }
        }
        Identity::Match(expected) => {
            ports.host.terminate_tree(
                pid,
                Some(expected),
                RunnerTerminationPolicy::RequireConfirmed,
                TERMINATE_TIMEOUT,
            )?;
            // The kill lands asynchronously: re-check until the
            // process reads gone (a zombie counts as gone; only its
            // parent's reap is missing).
            for _ in 0..10 {
                if matches!(identity(ports, pid, started)?, Identity::Gone) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            if !matches!(identity(ports, pid, started)?, Identity::Gone) {
                return Ok(false);
            }
            match settle() {
                Ok(()) => Ok(true),
                Err(error) if error.code == ErrorCode::Conflict => Ok(true),
                Err(error) => Err(error),
            }
        }
    }
}
