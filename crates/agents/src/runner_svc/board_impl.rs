use super::*;
use wefton_contracts::stall_zero::*;
use wefton_state_ports::stall_zero::{
    CONSUMPTION, DISPATCHES, DispatchLedger, RUNNER_HEALTH, decode, read, stall_error,
};
use wefton_state_ports::store::StorePort;

type Board = fn(&RunnerService, &str, &str, &RunnerStatus) -> Result<BoardSnapshotV1, WeftonError>;
type Timer = fn(&RunnerService, &str) -> Result<(), WeftonError>;
pub(super) const SNAPSHOT: Option<Board> = Some(snapshot);
pub(super) const CONSUMPTION_ROUND: Option<Timer> = Some(super::timers::consumption_round);

pub(super) fn live_leader(
    store: &dyn StorePort,
    project: &str,
    now: SystemTime,
) -> Result<Option<String>, WeftonError> {
    let Some(lease) = store.get("leases", project)? else {
        return Ok(None);
    };
    if field_str(&lease, "expiresAt")
        .and_then(|at| time_from_iso(&at))
        .is_none_or(|expiry| expiry <= now)
    {
        return Ok(None);
    }
    let Some(leader) = field_str(&lease, "leaderId") else {
        return Ok(None);
    };
    let agent = store.get("agents", &leader)?;
    Ok(agent
        .filter(|row| {
            field_str(row, "projectId").as_deref() == Some(project)
                && field_str(row, "role").as_deref() == Some("leader")
                && matches!(field_str(row, "status").as_deref(), Some("IDLE" | "BUSY"))
                && matches!(row.fields.get("retiredAt"), None | Some(JsonValue::Null))
                && matches!(
                    row.fields.get("revoked"),
                    None | Some(JsonValue::Bool(false))
                )
        })
        .map(|row| format!("agent:{}", row.id)))
}

pub(super) fn pending(result: &PendingConsumptionV1) -> bool {
    matches!(result.disposition, None | Some(ResultDisposition::Deferred))
}

fn millis(time: SystemTime) -> Option<u64> {
    u64::try_from(time.duration_since(UNIX_EPOCH).ok()?.as_millis()).ok()
}

fn row_time(row: &StoredRecord, key: &str) -> Option<u64> {
    field_str(row, key)
        .and_then(|value| time_from_iso(&value))
        .and_then(millis)
}

fn snapshot(
    runner: &RunnerService,
    project: &str,
    actor: &str,
    status: &RunnerStatus,
) -> Result<BoardSnapshotV1, WeftonError> {
    let store = runner._state.store();
    let now = now_ms(runner, project)?;
    let owner = runner
        .project_owner
        .as_ref()
        .is_some_and(|(scope, principal)| scope == project && principal == actor);
    if !owner && live_leader(store, project, ms_to_system_time(now))?.as_deref() != Some(actor) {
        return Err(stall_error(
            ErrorCode::Forbidden,
            "runner board requires the current leader or owner",
        ));
    }
    let health: Option<RunnerHealthV1> = read(store, RUNNER_HEALTH, project)?;
    let watchdog_hook_failure = read::<WatchdogHookV1>(
        store,
        wefton_state_ports::stall_zero::WATCHDOG_HOOK,
        project,
    )?
    .and_then(|hook| hook.failed_event);
    let supervision = match &health {
        None => "unmanaged",
        Some(health) if health.intentionally_stopped => "stopped",
        Some(health)
            if watchdog_hook_failure.is_some()
                || health.fault.is_some()
                || health
                    .last_sweep_at
                    .is_none_or(|at| now.saturating_sub(at) >= HEALTH_STALE_MS) =>
        {
            "degraded"
        }
        Some(_) => "local_sweep_current",
    };
    let ledger = DispatchLedger::new(store, project);
    let events = ledger.read_events(0, ledger.event_head()?, actor, owner)?;
    let dispatches: Vec<LivenessSnapshotV1> = store
        .list(DISPATCHES, &|_| true)?
        .iter()
        .map(decode)
        .collect::<Result<_, _>>()?;
    let results: Vec<PendingConsumptionV1> = store
        .list(CONSUMPTION, &|_| true)?
        .iter()
        .map(decode)
        .collect::<Result<_, _>>()?;
    let tasks = store.list("tasks", &|row| {
        wefton_feature_ports::task_wait::delivery_task(row)
            && field_str(row, "projectId").as_deref() == Some(project)
    })?;
    let agents = store.list("agents", &|row| {
        field_str(row, "projectId").as_deref() == Some(project)
    })?;
    let mut board = BoardSnapshotV1 {
        project: project.into(),
        observed_at: now,
        supervision: Some(supervision.into()),
        oldest_unsettled_at: health
            .as_ref()
            .and_then(|health| health.oldest_unsettled_at),
        health,
        watchdog_hook_failure,
        oldest_pending_result_at: results
            .iter()
            .filter(|result| result.project == project && pending(result))
            .map(|result| result.recorded_at)
            .min(),
        unresolved_escalations: events
            .iter()
            .filter(|event| event.kind == ProjectEventKind::OwnerEscalation)
            .filter(|event| {
                event.result_id.as_ref().is_none_or(|id| {
                    results
                        .iter()
                        .any(|result| &result.result_id == id && pending(result))
                })
            })
            .cloned()
            .collect(),
        ..BoardSnapshotV1::default()
    };

    for row in agents {
        let belongs = |entry: &&LivenessSnapshotV1| {
            entry.dispatch.project == project
                && (entry.dispatch.target == row.id
                    || entry.dispatch.target.strip_prefix("agent:") == Some(row.id.as_str()))
        };
        let active = dispatches
            .iter()
            .filter(belongs)
            .filter(|entry| entry.dispatch.phase != DispatchPhase::Ended)
            .max_by_key(|entry| (entry.dispatch.created_at, &entry.dispatch.dispatch_id));
        // A manually started turn may have no dispatch. Use the same
        // project and process checks as runner status, including for tools.
        let session = status
            .running
            .iter()
            .find(|session| session.agent_id == row.id);
        let last_activity_at = dispatches
            .iter()
            .filter(belongs)
            .filter_map(|entry| {
                entry
                    .last_progress
                    .as_ref()
                    .map(|event| event.observed_at)
                    .or(entry.started_at)
            })
            .chain(session.and_then(|session| millis(session.last_activity_at)))
            .max();
        let last_event = events
            .iter()
            .rev()
            .find(|event| {
                dispatches.iter().filter(belongs).any(|entry| {
                    event.dispatch_id.as_deref() == Some(entry.dispatch.dispatch_id.as_str())
                }) || event
                    .audience
                    .principals
                    .iter()
                    .any(|principal| principal.strip_prefix("agent:") == Some(row.id.as_str()))
            })
            .cloned();
        let recent_task = |open_only: bool| {
            tasks
                .iter()
                .filter(|task| field_str(task, "assignee").as_deref() == Some(row.id.as_str()))
                .filter(|task| {
                    !open_only
                        || matches!(
                            field_str(task, "state").as_deref(),
                            Some("READY" | "ASSIGNED" | "IN_PROGRESS" | "REPORTED")
                        )
                })
                .max_by_key(|task| (row_time(task, "updatedAt"), &task.id))
                .map(|task| task.id.clone())
        };
        let waiting = status.waiting.iter().find(|wait| wait.agent_id == row.id);
        let retired = field_str(&row, "status").as_deref() == Some("RETIRED");
        let (state, since) = if retired {
            ("retired", row_time(&row, "retiredAt"))
        } else if let Some(entry) = active
            && entry.dispatch.phase == DispatchPhase::Running
        {
            ("running", entry.started_at)
        } else if let Some(session) = session {
            ("running", millis(session.started_at))
        } else if waiting.is_some() || active.is_some() {
            ("waiting", None)
        } else if field_str(&row, "status").as_deref() == Some("BUSY") {
            ("busy", None)
        } else {
            (
                "idle",
                last_event
                    .as_ref()
                    .filter(|event| event.kind == ProjectEventKind::TurnEnd)
                    .map(|event| event.observed_at),
            )
        };
        let mut holds = Vec::new();
        let mut next_steps = Vec::new();
        if let Some(waiting) = waiting {
            holds.push(super::wake::waiting_reason_text(&waiting.reason).into());
            let human = super::wake::waiting_reason_human(&waiting.reason);
            let step = match waiting
                .error
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(detail) => format!("{human}: {detail}"),
                None => human.into(),
            };
            next_steps.push(step);
        }
        if let Some(entry) = active
            && let Some(timeout) = &entry.staged_timeout
        {
            holds.push(timeout.reason.clone());
            next_steps.push(
                "Await fenced timeout settlement or check watchdog health. / 請等待圍欄逾時結算，或檢查看門狗健康狀態。"
                    .into(),
            );
        }
        board.agents.push(BoardAgentV1 {
            agent: row.id.clone(),
            state: state.into(),
            state_since: since,
            current_task: active
                .and_then(|entry| entry.dispatch.task_id.clone())
                .or_else(|| recent_task(true)),
            last_task: recent_task(false),
            last_activity_at,
            last_event,
            holds,
            next_steps,
        });
    }
    board.agents.sort_unstable_by(|a, b| a.agent.cmp(&b.agent));
    Ok(board)
}
