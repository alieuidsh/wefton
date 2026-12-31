use crate::n01_commands::imp::io_failure;
use std::io::Write;
use wefton_contracts::stall_zero::BoardSnapshotV1;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::stall_zero::stall_error;

type Json = fn(&mut serde_json::Value, &BoardSnapshotV1) -> Result<(), WeftonError>;
type Text = fn(&mut dyn Write, &BoardSnapshotV1) -> Result<(), WeftonError>;
pub(super) const JSON: Option<Json> = Some(render_json);
pub(super) const TEXT: Option<Text> = Some(render_text);

fn render_json(value: &mut serde_json::Value, board: &BoardSnapshotV1) -> Result<(), WeftonError> {
    let status = value.as_object_mut().ok_or_else(|| {
        stall_error(
            ErrorCode::IntegrityFailure,
            "runner_board_invalid_json: Runner status is not a JSON object. / 執行狀態不是 JSON 物件。",
        )
    })?;
    let age = |at: Option<u64>| at.map(|at| board.observed_at.saturating_sub(at));
    let mut extension = serde_json::to_value(board).map_err(|_| {
        stall_error(
            ErrorCode::IntegrityFailure,
            "runner_board_serialize_failed: Could not serialize the runner board. / 無法序列化執行狀態看板。",
        )
    })?;
    extension["oldest_unsettled_age_ms"] = age(board.oldest_unsettled_at).into();
    extension["oldest_pending_result_age_ms"] = age(board.oldest_pending_result_at).into();
    extension["watchdog_age_ms"] = age(board.health.as_ref().and_then(|h| h.last_sweep_at)).into();
    if let Some(agents) = extension["agents"].as_array_mut() {
        for (value, agent) in agents.iter_mut().zip(&board.agents) {
            value["state_age_ms"] = age(agent.state_since).into();
        }
    }
    status.insert("board".into(), extension);
    Ok(())
}

fn show_age(board: &BoardSnapshotV1, at: Option<u64>) -> String {
    at.map_or_else(
        || "unknown".into(),
        |at| format!("{}s", board.observed_at.saturating_sub(at) / 1_000),
    )
}

fn render_text(out: &mut dyn Write, board: &BoardSnapshotV1) -> Result<(), WeftonError> {
    writeln!(
        out,
        "runner_supervision: Supervision: {}, generation {}, sweep age {} / 監督狀態、世代與上次掃描經過時間如前。",
        board.supervision.as_deref().unwrap_or("unknown"),
        board
            .health
            .as_ref()
            .map_or_else(|| "unknown".into(), |h| h.generation.to_string()),
        show_age(board, board.health.as_ref().and_then(|h| h.last_sweep_at))
    )
    .map_err(io_failure)?;
    if let Some(event) = &board.watchdog_hook_failure {
        writeln!(
            out,
            "watchdog_hook_failed: Watchdog alert hook did not deliver {event}; check the configured hook. / 看門狗警示未送達；請檢查已設定的通知程式。"
        )
        .map_err(io_failure)?;
    }
    writeln!(
        out,
        "runner_pending: Oldest unsettled: {}; oldest pending result: {} / 最久未完成及待處理結果時間如前。",
        show_age(board, board.oldest_unsettled_at),
        show_age(board, board.oldest_pending_result_at)
    )
    .map_err(io_failure)?;
    for event in &board.unresolved_escalations {
        writeln!(
            out,
            "runner_owner_escalation: Owner escalation {} ({}): {} / 已向擁有者升級，請檢查專案事件。",
            event.event_id,
            show_age(board, Some(event.observed_at)),
            event
                .prompt_ref
                .as_deref()
                .unwrap_or("inspect project events")
        )
        .map_err(io_failure)?;
    }
    for agent in &board.agents {
        writeln!(
            out,
            "runner_agent_status: {}: {} ({}), current task {}, last task {}, last activity {} / 代理狀態、目前與上次任務及最後活動如前。",
            agent.agent,
            agent.state,
            show_age(board, agent.state_since),
            agent.current_task.as_deref().unwrap_or("none"),
            agent.last_task.as_deref().unwrap_or("none"),
            show_age(board, agent.last_activity_at)
        )
        .map_err(io_failure)?;
        if let Some(event) = &agent.last_event {
            writeln!(
                out,
                "  runner_last_event: Last event {:?} {} ({}) / 最近事件如前：",
                event.kind,
                event.event_id,
                show_age(board, Some(event.observed_at))
            )
            .map_err(io_failure)?;
        }
        for hold in &agent.holds {
            writeln!(out, "  runner_hold: Hold: {hold} / 目前有保留限制。").map_err(io_failure)?;
        }
        for action in &agent.next_steps {
            writeln!(out, "  runner_next: Next: {action} / 請依上述建議處理。")
                .map_err(io_failure)?;
        }
    }
    Ok(())
}
