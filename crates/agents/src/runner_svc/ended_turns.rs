//! Turns that ended without an answer, for runner status.

use super::*;

/// One line for every open task whose agent's last turns brought no answer.
/// A new run hides an old end only for the same task and agent.
pub(super) fn ended_turns(
    runner: &RunnerService,
    project_id: &str,
) -> Result<Vec<String>, WeftonError> {
    let store = runner._state.store();
    let limit = || {
        err(
            ErrorCode::LimitExceeded,
            "Ended turn scan limit",
            BTreeMap::new(),
        )
    };
    let Bounded::Complete(rows) = store.list_bounded(
        "turn-continuations",
        &|row| {
            field_str(row, "projectId").as_deref() == Some(project_id)
                && field_u64(row, "count").is_some_and(|count| count > 0)
        },
        4096,
        100_000,
    )?
    else {
        return Err(limit());
    };
    // A seat can work on another task while an earlier failure still needs
    // attention. Match both the seat and the task of its current message.
    let mut live = std::collections::BTreeSet::new();
    let Bounded::Complete(running) = store.list_bounded(
        COLL_RUNNING,
        &|row| field_str(row, "project_id").as_deref() == Some(project_id),
        1024,
        100_000,
    )?
    else {
        return Err(limit());
    };
    for row in running {
        if !super::wake::turn_row_dead(runner, &row)?
            && let Some(agent) = field_str(&row, "agent_id")
            && let Some(message_id) = field_str(&row, "message_id")
            && let Some(message) = store.get("messages", &message_id)?
            && let Some(task) = field_str(&message, "task_id")
        {
            live.insert((agent, task));
        }
    }
    let mut lines = Vec::new();
    for row in rows {
        let task_id = field_str(&row, "taskId").unwrap_or_default();
        if field_str(&row, "agentId").is_some_and(|agent| live.contains(&(agent, task_id.clone())))
        {
            continue;
        }
        let open = store.get("tasks", &task_id)?.is_some_and(|task| {
            matches!(
                field_str(&task, "state").as_deref(),
                Some("ASSIGNED" | "IN_PROGRESS")
            )
        });
        if !open {
            continue;
        }
        let agent = field_str(&row, "agentId").unwrap_or_default();
        let mut reason = field_str(&row, "reason").unwrap_or_default();
        if let Some(running) = field_u64(&row, "running").filter(|running| *running > 0) {
            reason = format!("{reason}, ended while {running} commands were running");
        }
        let count = field_u64(&row, "count").unwrap_or(0);
        if field(&row, "refused") == Some(JsonValue::Bool(true)) {
            lines.push(format!("{agent} on {task_id}: {reason}"));
            continue;
        }
        if field_u64(&row, "owed") == Some(1) {
            lines.push(format!(
                "{agent} on {task_id}: {reason}; stopped after {count} turns, no leader to tell yet: it is told as soon as there is one / 已停止接續，目前沒有領導者可通知，一有領導者就會通知"
            ));
            continue;
        }
        lines.push(if field_u64(&row, "told") == Some(1) {
            format!(
                "{agent} on {task_id}: {reason}; no longer continued after {count} turns, the leader was told / 連續 {count} 回合沒有回覆，已停止自動接續並通知領導者"
            )
        } else {
            format!(
                "{agent} on {task_id}: {reason}; continued {count} time(s) / 已自動接續 {count} 次"
            )
        });
    }
    // Current requests and the project folder are observed together by
    // the leader queue. This list contains historical ends alone.
    use wefton_messages::tasks_messages::{
        recovery_settlement::ROUTE_RUN_ID, route_owner::START_FAILED,
    };
    use wefton_state_ports::store::Bounded;
    let failed_starts = store.list_bounded(
        "messages",
        &|row| {
            field_str(row, "project_id").as_deref() == Some(project_id)
                && field_str(row, "outcome").as_deref() == Some(START_FAILED)
        },
        256,
        100_000,
    )?;
    match failed_starts {
        Bounded::Complete(rows) => lines.extend(rows.into_iter().map(|message| {
            let run = field_str(&message, ROUTE_RUN_ID).unwrap_or_default();
            format!(
                "message {} (run {run}): failed repeatedly before sending / 訊息 {}（執行 {run}）在送出前連續失敗",
                message.id, message.id
            )
        })),
        Bounded::Exceeded { .. } => lines.push(
            "Failed-start scan exceeded its limit / 失敗啟動的掃描已達上限".into(),
        ),
    }
    lines.sort();
    Ok(lines)
}
