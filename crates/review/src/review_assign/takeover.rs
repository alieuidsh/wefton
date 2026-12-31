use super::lifecycle::{reviewer, string, unsigned};
use crate::review::{fix_loop::LoopStatus, loop_sync};
use wefton_feature_ports::messages::MessageService;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_state_ports::store::{StorePort, project_command};

/// A refused assignment is read-only. The open loop itself is the durable
/// request to notify its owner when its designated reviewer becomes ineligible.
pub fn recover_takeovers(
    store: &dyn StorePort,
    messages: &dyn MessageService,
    project: &str,
) -> Result<(), WeftonError> {
    let candidates = store.list("review_fix_loops", &|row| {
        string(&row.fields, "status") == Some("open")
            && matches!(row.fields.get("takeover"), Some(JsonValue::Object(_)))
    })?;
    for candidate in candidates {
        let id = &candidate.id;
        let result = project_command(store, project, true, || {
            let Some(task) = store.get("tasks", id)? else {
                return Ok(());
            };
            let f = &task.fields;
            let Some(task_round) = unsigned(f, "reworkRound") else {
                return Ok(());
            };
            let Ok(task_round) = u32::try_from(task_round) else {
                return Ok(());
            };
            if string(f, "projectId") != Some(project)
                || string(f, "state") != Some("REPORTED")
                || f.contains_key("integratedBatch")
                || string(f, "reviewerAgentId").is_some()
                || super::scoped_restack_verdict(f)
                || wefton_feature_ports::review_freshness::selected_pass(f).is_some()
            {
                return Ok(());
            }
            let Some(pair) = loop_sync::stored_takeover(store, id)? else {
                return Ok(());
            };
            if pair.status != LoopStatus::Open {
                return Ok(());
            }
            let base = loop_sync::cycle_base_round(store, id)?;
            let round =
                crate::review::rework_round::ReworkRound::at_stored(task_round, base, pair.limit);
            if !round.takeover_window() {
                return Ok(());
            }
            match reviewer(store, project, &task, &pair.reviewer) {
                Ok(_) => return Ok(()),
                Err(e) if string(&e.details, "reason") == Some("reviewer_invalid") => {}
                Err(e) => return Err(e),
            }
            let Some(previous) = string(f, "reviewRequestMessageId") else {
                return Ok(());
            };
            let Some(request) = store.get("messages", previous)? else {
                return Ok(());
            };
            let Some(from) = string(&request.fields, "to") else {
                return Ok(());
            };
            if string(&request.fields, "project_id") != Some(project)
                || string(&request.fields, "task_id") != Some(id)
            {
                return Ok(());
            }
            loop_sync::escalate_takeover_unavailable(store, messages, project, id, from, task_round)
        });
        if let Err(error) = result {
            wefton_foundation::eprintln_clean!(
                "review takeover deferred for {id}: {:?}",
                error.code
            );
        }
    }
    Ok(())
}
