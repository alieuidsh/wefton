//! Why a queued request is not started: every message the scan passes over is
//! named in runner status, with what ends the wait, whether or not the agent
//! was given another one.

use super::*;

/// The messages of an agent that the round passes over, oldest first. `running`:
/// a turn of this agent is live, so what it holds is not passed over.
pub(super) fn held(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    agent: &StoredRecord,
    typed_liveness: bool,
    running: bool,
) -> Result<Option<WaitingAgent>, WeftonError> {
    let consuming = agent_consuming_message(agent);
    let reviewer_seat = text_field(agent, "role").as_deref() == Some("reviewer");
    let mut passed: Vec<(u64, String)> = Vec::new();
    for message in store.list(COLL_MESSAGES, &|record| {
        text_field(record, "to").as_deref() == Some(agent.id.as_str())
    })? {
        let Some(found) = actionable_message(&message, None, typed_liveness) else {
            continue;
        };
        // A seat brief never starts a reviewer's turn; it waits for nothing.
        if reviewer_seat && !child_reason::starts_reviewer_turn(&message) {
            continue;
        }
        let id = &found.message_id;
        let why = if consuming.as_deref() == Some(id.as_str()) {
            if running {
                continue;
            }
            format!(
                "message {id} is marked as taken by a turn that is not running; `{stop}` frees it / 訊息 {id} 標記為已被一個未在執行的回合取走；用 `{stop}` 釋放",
                stop =
                    wefton_foundation::next_command::PrintedCommand::wefton(&["session", "stop",])
                        .flag("agent", &agent.id)
                        .flag_raw("actor", "<actor>"),
            )
        } else if reviewer_seat
            && matches!(
                review::bound(store, project_id, &found)?,
                review::Run::Refused
            )
        {
            // The outbox row names the task the stale request was for; without
            // it the reader names the task, since a bare assign only answers
            // usage.
            let task = store
                .get("review-outbox", &found.message_id)?
                .and_then(|row| text_field(&row, "task"))
                .unwrap_or_else(|| "<task-id>".to_string());
            format!(
                "review request {id} no longer matches its task and will not start; assign the review again with `{assign}`, to this or another reviewer / 審查要求 {id} 與任務現況不符，不會啟動；請用 `{assign}` 重新指派給此或其他審查者",
                assign =
                    wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign",])
                        .arg_or_placeholder(&task, "<task-id>"),
            )
        } else {
            continue;
        };
        passed.push((found.seq, why));
    }
    passed.sort();
    let Some(oldest_seq) = passed.first().map(|(seq, _)| *seq) else {
        return Ok(None);
    };
    let said = passed
        .into_iter()
        .map(|(_, why)| why)
        .collect::<Vec<_>>()
        .join(" | ");
    Ok(Some(WaitingAgent {
        until: None,
        agent_id: agent.id.clone(),
        runtime: text_field(agent, "runtimePluginId"),
        oldest_seq,
        reason: WaitingReason::Held,
        error: Some(said),
        refused_ms: 0,
    }))
}

/// One row per agent: what is passed over is added to the row the round made
/// for the agent, or gets its own.
pub(super) fn add_to(waiting: &mut Vec<WaitingAgent>, passed_over: Vec<WaitingAgent>) {
    for held in passed_over {
        match waiting.iter_mut().find(|row| row.agent_id == held.agent_id) {
            Some(row) => {
                let also = held.error.unwrap_or_default();
                row.error = Some(match row.error.take() {
                    Some(error) => format!("{error} | {also}"),
                    None => also,
                });
            }
            None => waiting.push(held),
        }
    }
}

/// Withdraws the queued work messages that can never be delivered, before a
/// round picks what to start: none of them holds back the messages behind it.
pub(super) fn withdraw_dead(runner: &RunnerService, project_id: &str) -> Result<(), WeftonError> {
    let store = runner._state.store();
    for message in store.list(COLL_MESSAGES, &|record| {
        text_field(record, "project_id").as_deref() == Some(project_id)
            && text_field(record, "delivery_state").as_deref() == Some("QUEUED")
    })? {
        match wefton_messages::task_message::withdraw_dead(
            store,
            &message.id,
            "system:runner",
            runner._clock.now(),
        ) {
            Ok(_) => {}
            // A row written this moment is looked at again next round.
            Err(error) if error.code == ErrorCode::Conflict => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}
