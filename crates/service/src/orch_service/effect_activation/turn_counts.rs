//! A snapshot for the operator, taken while starts are excluded. No new
//! counts are persisted. A stale send journal alone is not a running turn.
use super::WeftonService;
use std::collections::BTreeSet;
use std::time::Duration;
use wefton_contracts::stall_zero::{WakeObligationV1, WakeState};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::stall_zero::{WAKE_OBLIGATIONS, decode, wake_prompt_key};
use wefton_state_ports::store::{self, Bounded, StorePort, StoredRecord};

fn text<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value),
        _ => None,
    }
}

fn rows(
    store: &dyn StorePort,
    collection: &str,
    filter: &dyn Fn(&StoredRecord) -> bool,
    limit: usize,
) -> Result<Vec<StoredRecord>, WeftonError> {
    match store.list_bounded(collection, filter, limit, 100_000)? {
        Bounded::Complete(rows) => Ok(rows),
        Bounded::Exceeded { .. } => Err(WeftonError {
            code: ErrorCode::LimitExceeded,
            message: "Turn count reached its scan limit".into(),
            details: Default::default(),
        }),
    }
}

fn running(store: &dyn StorePort, project: &str) -> Result<BTreeSet<String>, WeftonError> {
    let mut running = BTreeSet::new();
    let attempts = rows(
        store,
        "tasks_messages_recovery",
        &|row| {
            matches!(text(row, "send_state"), Some("sending" | "accepted"))
                && row.fields.get("settled") != Some(&JsonValue::Bool(true))
        },
        4096,
    )?;
    for row in attempts {
        let (Some(agent), Some(message), Some(run), Some(attempt)) = (
            text(&row, "agent_id"),
            text(&row, "message_id"),
            text(&row, "run_id"),
            text(&row, "attempt_id"),
        ) else {
            continue;
        };
        if !store
            .get("recovery_work_scope", &format!("{project}/{agent}/{run}"))?
            .is_some_and(|scope| text(&scope, "activeAttemptId") == Some(attempt))
        {
            continue;
        }
        let options = store::LockOptions {
            timeout: Duration::ZERO,
            ..store::default_lock_options()
        };
        match store.acquire_file_lock(&store::seat_turn_lock_path(project, agent), &options) {
            Ok(lock) => lock.release()?,
            Err(error) if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "lock_timeout") =>
            {
                running.insert(message.to_owned());
            }
            Err(error) => return Err(error),
        }
    }
    Ok(running)
}

pub(super) fn count(service: &WeftonService) -> Result<(usize, usize), WeftonError> {
    let mut live = 0;
    let mut waiting = 0;
    for project in rows(service._state.store(), "projects", &|_| true, 1024)? {
        let store = service._state.project_store(&project.id)?;
        let active = running(store, &project.id)?;
        live += active.len();
        let pending = rows(
            store,
            "messages",
            &|row| {
                text(row, "project_id") == Some(&project.id)
                    && !active.contains(&row.id)
                    && wefton_agents::runner_svc::wake::is_turn_request(row)
            },
            100_000,
        )?;
        for message in pending {
            if let Some(to) = text(&message, "to")
                && let Some(agent) = store.get("agents", to)?
                && wefton_agents::runner_svc::wake::seat_can_retry(&agent, &message)
            {
                waiting += 1;
            }
        }
        for row in rows(store, WAKE_OBLIGATIONS, &|_| true, 100_000)? {
            let wake: WakeObligationV1 = decode(&row)?;
            if wake.project == project.id
                && matches!(wake.state, WakeState::Pending | WakeState::Claimed { .. })
                && !active.contains(&wake_prompt_key(&wake.event_id))
            {
                waiting += 1;
            }
        }
    }
    Ok((live, waiting))
}
