//! Runner sweep.
//!
//! After the message-driven wake round, look at open worker tasks whose last
//! recorded turn outcome is partial. A task that is not done and not blocked
//! gets a follow-up (the runner starts the next turn itself); a task with no
//! progress for two turns parks as STALLED, and a task past its turn budget
//! stops, each with exactly one leader notice. Environment setbacks (quota
//! holds, uncertain spawns, busy agents) skip the task without consuming a
//! hop: hops are only ever consumed by recorded worker reports.

use super::RunnerHold;
use std::collections::BTreeMap;
use wefton_state_ports::store::RecordReader;

use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_messages::task_lifecycle::loopguard::{self, NextAction};
use wefton_state_ports::store::StoredRecord;

use super::daemon::{queue_leader_notice, record_audit, stop_requested};
use super::{RunnerRequest, RunnerService, now_ms};

/// Open worker states a follow-up may continue.
const OPEN_STATES: [&str; 2] = ["ASSIGNED", "IN_PROGRESS"];
/// Backstop on driven turns per one-shot invocation.
const MAX_DRAIN_TURNS: u32 = 32;

fn str_field(row: &StoredRecord, key: &str) -> Option<String> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) if !value.trim().is_empty() => Some(value.clone()),
        _ => None,
    }
}

fn u64_field(row: &StoredRecord, key: &str) -> Option<u64> {
    match row.fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => Some(*value),
        _ => None,
    }
}

fn task_state(row: &StoredRecord) -> &str {
    match row.fields.get("state") {
        Some(JsonValue::String(state)) => state.as_str(),
        _ => "",
    }
}

fn is_terminal(state: &str) -> bool {
    matches!(
        state,
        "REPORTED" | "VERIFIED" | "DONE" | "FAILED" | "CANCELLED"
    )
}

/// One sweep pass: enqueue due follow-ups (or adopt existing ones) and park
/// tasks that hit a stop condition. Returns true when the one-shot drain
/// should drive the enqueued work now.
fn sweep_once(runner: &RunnerService, project_id: &str) -> Result<bool, WeftonError> {
    let store = runner._state.store();
    let holds = match &runner.holds {
        Some(holds) => holds(runner._clock.now())?,
        None => Vec::new(),
    };
    let catalog = super::HoldCatalog::new();
    let mut followup_due = false;
    let tasks = store.list("tasks", &|record| {
        str_field(record, "projectId").as_deref() == Some(project_id)
            && OPEN_STATES.contains(&task_state(record))
    })?;
    for task in &tasks {
        let guard = loopguard::read(&task.fields);
        let blocked = matches!(task.fields.get("blocked"), Some(JsonValue::Bool(true)));
        match loopguard::next_action(&guard, is_terminal(task_state(task)), blocked) {
            NextAction::NoTurnYet | NextAction::TaskDone => {}
            NextAction::TaskBlocked => {
                // A park interrupted between the task update and the notice
                // leaves a marked task without its leader notice; retry
                // delivery on later sweeps instead of skipping it forever.
                // queue_leader_notice dedups by escalation id, so the retry
                // is a no-op once the notice is out. Only loopguard-marked
                // tasks retry here: tasks blocked for other reasons keep
                // their own notice path.
                if guard.stalled || guard.hop_exhausted {
                    park_task(runner, project_id, task, &guard)?;
                }
            }
            NextAction::Stalled | NextAction::HopExhausted => {
                park_task(runner, project_id, task, &guard)?;
            }
            NextAction::Continue => {
                if continue_task(runner, project_id, &holds, &catalog, task, &guard)? {
                    followup_due = true;
                }
            }
        }
    }
    Ok(followup_due)
}

/// Park a STALLED or hop-exhausted task: mark it once, then send exactly one
/// leader notice (escalation-id deduped, so repeats are safe).
fn park_task(
    runner: &RunnerService,
    project_id: &str,
    task: &StoredRecord,
    guard: &loopguard::LoopguardState,
) -> Result<(), WeftonError> {
    let reason = if guard.no_progress_turns >= loopguard::MAX_NO_PROGRESS_TURNS {
        loopguard::REASON_NO_PROGRESS
    } else {
        loopguard::REASON_HOP_LIMIT
    };
    let marked = guard.stalled || guard.hop_exhausted;
    if !marked {
        let mut next = guard.clone();
        if reason == loopguard::REASON_NO_PROGRESS {
            next.stalled = true;
        } else {
            next.hop_exhausted = true;
        }
        let encoded = loopguard::encode(&next);
        let version = task.version;
        if runner
            ._state
            .store()
            .update("tasks", &task.id, Some(version), &mut |current| {
                current
                    .fields
                    .insert("blocked".into(), JsonValue::Bool(true));
                current
                    .fields
                    .insert(loopguard::FIELD.into(), encoded.clone());
                Ok(Some(current.clone()))
            })
            .is_err()
        {
            return Ok(());
        }
    }
    let (id, text) = loopguard::park_notice(&task.id, reason, guard.hops_used, guard.hops_max);
    let mut data = BTreeMap::new();
    data.insert("taskId".into(), JsonValue::String(task.id.clone()));
    data.insert(
        "hopsUsed".into(),
        JsonValue::Number(JsonNumber::Unsigned(u64::from(guard.hops_used))),
    );
    data.insert(
        "hopsMax".into(),
        JsonValue::Number(JsonNumber::Unsigned(u64::from(guard.hops_max))),
    );
    queue_leader_notice(
        runner,
        project_id,
        if reason == loopguard::REASON_NO_PROGRESS {
            "loopguard.stalled"
        } else {
            "loopguard.hop_exhausted"
        },
        "system:runner",
        reason,
        data,
        wefton_state_ports::leader_inbox::Notice {
            id,
            kind: if reason == loopguard::REASON_NO_PROGRESS {
                "loopguard_stalled".into()
            } else {
                "loopguard_hop_limit".into()
            },
            agent: str_field(task, "assignee").unwrap_or_default(),
            text,
            at_ms: now_ms(runner, project_id)?,
        },
    )
}

/// Continue one open worker task: adopt (or insert) its follow-up for the
/// current report revision. Returns true when a QUEUED follow-up is now due
/// for this task. Skips without side effects on environment setbacks.
fn continue_task(
    runner: &RunnerService,
    project_id: &str,
    holds: &[super::RunnerHold],
    catalog: &super::HoldCatalog,
    task: &StoredRecord,
    guard: &loopguard::LoopguardState,
) -> Result<bool, WeftonError> {
    let store = runner._state.store();
    let revision = match u64_field(task, "reportRevision") {
        Some(revision) => revision,
        None => return Ok(false),
    };
    let Some(assignee) = str_field(task, "assignee") else {
        return Ok(false);
    };
    if guard.followup_attempts >= loopguard::MAX_FOLLOWUP_ATTEMPTS
        && guard.continued_from_revision == Some(revision)
        && !has_queued_followup(RecordReader::Store(store), project_id, &task.id, revision)?
    {
        park_attempts(runner, project_id, task)?;
        return Ok(false);
    }
    if has_queued_followup(RecordReader::Store(store), project_id, &task.id, revision)? {
        return Ok(!agent_unavailable(
            runner, holds, catalog, project_id, &assignee,
        )?);
    }
    if guard.continued_from_revision == Some(revision) {
        return Ok(false);
    }
    if agent_unavailable(runner, holds, catalog, project_id, &assignee)? {
        return Ok(false);
    }
    let from = followup_sender(store, project_id, task, &assignee)?;
    let Some(from) = from else {
        return Ok(false);
    };
    let queued_at = super::iso_from_time(runner._clock.now())
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".into());
    match loopguard::insert_followup(
        store,
        &loopguard::Followup {
            project: project_id,
            task_id: &task.id,
            from: &from,
            to: &assignee,
            revision,
            open_conditions: &guard.open_conditions,
            attempt: guard.followup_attempts.saturating_add(1),
            queued_at: &queued_at,
        },
    ) {
        Ok(_) => Ok(true),
        Err(error) if error.code == ErrorCode::Conflict => Ok(false),
        Err(error) => Err(error),
    }
}

fn has_queued_followup(
    store: RecordReader<'_>,
    project_id: &str,
    task_id: &str,
    revision: u64,
) -> Result<bool, WeftonError> {
    for record in store.list("messages", &|record| {
        str_field(record, "project_id").as_deref() == Some(project_id)
            && str_field(record, "task_id").as_deref() == Some(task_id)
            && str_field(record, "delivery_state").as_deref() == Some("QUEUED")
    })? {
        if str_field(&record, "message_id").as_deref()
            == Some(loopguard::followup_message_id(task_id, revision).as_str())
        {
            return Ok(true);
        }
        let body = match record.fields.get("body") {
            Some(JsonValue::Object(body)) => body.clone(),
            _ => continue,
        };
        if !loopguard::is_followup_body(&body) {
            continue;
        }
        let same_revision = matches!(body.get("reportRevision"), Some(JsonValue::Number(JsonNumber::Unsigned(value))) if *value == revision);
        if same_revision {
            return Ok(true);
        }
    }
    Ok(false)
}

/// True when the next turn cannot start now: busy or live agent, paused or
/// retired roster entry, uncertain spawn ownership, or a quota/rate hold on
/// the agent's runtime. Skipping here retries later and consumes no hop.
fn agent_unavailable(
    runner: &RunnerService,
    holds: &[super::RunnerHold],
    catalog: &super::HoldCatalog,
    project_id: &str,
    assignee: &str,
) -> Result<bool, WeftonError> {
    let store = runner._state.store();
    let Some(agent) = store.get("agents", assignee)? else {
        return Ok(true);
    };
    if super::wake::agent_retired(&agent) {
        return Ok(true);
    }
    if matches!(agent.fields.get("paused"), Some(JsonValue::Bool(true))) {
        return Ok(true);
    }
    if super::wake::agent_consuming_message(&agent).is_some()
        || wefton_feature_ports::agents::seat_activity(store, project_id, assignee)?.is_some()
    {
        return Ok(true);
    }
    #[cfg(feature = "stall-zero-b")]
    if super::wake::uncertain_row(store, project_id, assignee)?.is_some() {
        return Ok(true);
    }
    Ok(super::seat_hold(runner, project_id, &agent, holds, catalog)?.is_some())
}

/// Follow-up sender lineage: the original dispatcher recorded on the task,
/// else the leader of record. Leaderless tasks wait for the session hook,
/// which carries the turn message's own lineage.
fn followup_sender(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    task: &StoredRecord,
    assignee: &str,
) -> Result<Option<String>, WeftonError> {
    if let Some(dispatcher) = str_field(task, "dispatchedBy").filter(|id| id != assignee) {
        return Ok(Some(dispatcher));
    }
    wefton_state_ports::leader_inbox::leader_of_record(store, project_id)
}

/// Audit-only park when follow-up sends keep failing: the runner tried the
/// maximum attempts for this revision and the task produced no new report.
/// No leader notice here; the FAILED message rows stay visible on the board.
fn park_attempts(
    runner: &RunnerService,
    project_id: &str,
    task: &StoredRecord,
) -> Result<(), WeftonError> {
    let mut data = BTreeMap::new();
    data.insert("taskId".into(), JsonValue::String(task.id.clone()));
    data.insert(
        "reason".into(),
        JsonValue::String(loopguard::REASON_SPAWN_FAILED.into()),
    );
    data.insert(
        "message".into(),
        JsonValue::String(
            "The runner could not start a follow-up turn after repeated attempts; the task waits for the leader. / 連續多次無法啟動接續回合，任務等待負責人處理。"
                .into(),
        ),
    );
    record_audit(
        runner,
        "system:runner",
        "loopguard.followup_parked",
        project_id,
        data,
    )
}

/// True when an open worker task still wants its follow-up but the runner
/// cannot queue it right now only because a quota or rate hold blocks the
/// assignee. The task is work the runner must stay for: once the hold
/// clears, the next sweep queues the follow-up. Tasks with no queued
/// follow-up for other reasons (already driven, retired or paused assignee,
/// missing agent) are not counted here: retired agents can never serve, and
/// paused agents resume through a fresh start.
pub(super) fn deferred_followup_pending(
    runner: &RunnerService,
    store: RecordReader<'_>,
    project_id: &str,
    holds: impl FnOnce() -> Result<Vec<RunnerHold>, WeftonError>,
) -> Result<bool, WeftonError> {
    let mut candidates: Vec<StoredRecord> = Vec::new();
    for task in store.list("tasks", &|record| {
        str_field(record, "projectId").as_deref() == Some(project_id)
            && OPEN_STATES.contains(&task_state(record))
    })? {
        let guard = loopguard::read(&task.fields);
        let blocked = matches!(task.fields.get("blocked"), Some(JsonValue::Bool(true)));
        if loopguard::next_action(&guard, is_terminal(task_state(&task)), blocked)
            != NextAction::Continue
        {
            continue;
        }
        let revision = match u64_field(&task, "reportRevision") {
            Some(revision) => revision,
            None => continue,
        };
        if guard.continued_from_revision == Some(revision) {
            continue;
        }
        if has_queued_followup(store, project_id, &task.id, revision)? {
            continue;
        }
        candidates.push(task);
    }
    if candidates.is_empty() {
        return Ok(false);
    }
    let holds = holds()?;
    let catalog = super::HoldCatalog::new();
    for task in &candidates {
        let Some(assignee) = str_field(task, "assignee") else {
            continue;
        };
        let Some(agent) = store.get("agents", &assignee)? else {
            continue;
        };
        if super::wake::agent_retired(&agent)
            || matches!(agent.fields.get("paused"), Some(JsonValue::Bool(true)))
        {
            continue;
        }
        if super::seat_hold(runner, project_id, &agent, &holds, &catalog)?.is_some() {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Runner entry: one sweep pass in daemon mode; in one-shot mode keep
/// driving follow-ups through the message-driven wake round until no task
/// wants to continue, a turn produces no new report, or the backstop hits.
pub(super) fn loopguard_round(
    runner: &RunnerService,
    request: &RunnerRequest,
    owner: Option<(u32, u64)>,
) -> Result<(), WeftonError> {
    let project_id = &request.project_id;
    if !request.once {
        sweep_once(runner, project_id)?;
        return Ok(());
    }
    let mut turns = 0u32;
    loop {
        if !sweep_once(runner, project_id)? {
            return Ok(());
        }
        let before = task_revisions(runner, project_id)?;
        super::wake::wake_round(runner, project_id, true)?;
        super::control::run_timers(runner, project_id)?;
        super::stall::stall_round(runner, project_id)?;
        let after = task_revisions(runner, project_id)?;
        if after == before && !followup_pending(runner, project_id)? {
            return Ok(());
        }
        if let Some((pid, started_ms)) = owner
            && stop_requested(runner, project_id, pid, started_ms)?
        {
            return Ok(());
        }
        turns += 1;
        if turns >= MAX_DRAIN_TURNS {
            return Ok(());
        }
        runner._clock.sleep(250);
    }
}

fn task_revisions(
    runner: &RunnerService,
    project_id: &str,
) -> Result<BTreeMap<String, u64>, WeftonError> {
    let mut revisions = BTreeMap::new();
    for task in runner._state.store().list("tasks", &|record| {
        str_field(record, "projectId").as_deref() == Some(project_id)
            && OPEN_STATES.contains(&task_state(record))
    })? {
        revisions.insert(
            task.id.clone(),
            u64_field(&task, "reportRevision").unwrap_or(0),
        );
    }
    Ok(revisions)
}

fn followup_pending(runner: &RunnerService, project_id: &str) -> Result<bool, WeftonError> {
    for task in runner._state.store().list("tasks", &|record| {
        str_field(record, "projectId").as_deref() == Some(project_id)
            && OPEN_STATES.contains(&task_state(record))
    })? {
        let guard = loopguard::read(&task.fields);
        let blocked = matches!(task.fields.get("blocked"), Some(JsonValue::Bool(true)));
        if loopguard::next_action(&guard, is_terminal(task_state(&task)), blocked)
            != NextAction::Continue
        {
            continue;
        }
        let revision = u64_field(&task, "reportRevision").unwrap_or(0);
        if has_queued_followup(
            RecordReader::Store(runner._state.store()),
            project_id,
            &task.id,
            revision,
        )? {
            return Ok(true);
        }
    }
    Ok(false)
}
