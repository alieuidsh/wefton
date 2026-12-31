use super::*;
use sha2::Digest;
use std::cell::RefCell;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use wefton_contracts::turn_contract::{TurnRequest, TurnResult};
use wefton_foundation::core_error::JsonNumber;

pub(super) struct Window {
    round: u64,
    verdict: RefCell<Option<(String, SystemTime)>>,
}

fn number(value: Option<&JsonValue>) -> Option<u64> {
    match value {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => Some(*n),
        Some(JsonValue::Number(JsonNumber::Signed(n))) => u64::try_from(*n).ok(),
        _ => None,
    }
}
fn object(value: Option<&JsonValue>) -> Option<&BTreeMap<String, JsonValue>> {
    if let Some(JsonValue::Object(value)) = value {
        Some(value)
    } else {
        None
    }
}
fn text<'a>(fields: &'a BTreeMap<String, JsonValue>, name: &str) -> Option<&'a str> {
    if let Some(JsonValue::String(value)) = fields.get(name) {
        Some(value)
    } else {
        None
    }
}
fn stable_review_id(request: &str) -> String {
    let hash = sha2::Sha256::digest(request.as_bytes());
    format!(
        "review_{}",
        hash[..16]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    )
}

pub(super) fn snapshot(
    coordinator: &SessionCoordinator,
    ready: &host_admission::Ready,
) -> Result<Window, WeftonError> {
    let mut round = 0;
    if let Some(review) = &ready.review {
        let store = coordinator
            ._store
            .project_store(&ready.admitted.work.project_id)?;
        let task = store.get("tasks", &review.task)?.ok_or_else(|| {
            turn_context_error(
                wefton_foundation::core_error::ErrorCode::NotFound,
                "review_task_missing",
            )
        })?;
        round = match task.fields.get("reworkRound") {
            None | Some(JsonValue::Null) => 0,
            value => number(value).ok_or_else(|| {
                turn_context_error(
                    wefton_foundation::core_error::ErrorCode::IntegrityFailure,
                    "review_round_invalid",
                )
            })?,
        };
    }
    Ok(Window {
        round,
        verdict: RefCell::new(None),
    })
}

pub(super) fn verify(
    coordinator: &SessionCoordinator,
    ready: &host_admission::Ready,
    window: &Window,
    original: &dyn Fn() -> Result<(), WeftonError>,
) -> Result<(), WeftonError> {
    let error = match original() {
        Ok(()) => return Ok(()),
        Err(error) => error,
    };
    let Some(expected) = &ready.review else {
        return Err(error);
    };
    let work = &ready.admitted.work;
    let [message] = work.request_message_ids.as_slice() else {
        return Err(error);
    };
    let store = coordinator._store.project_store(&work.project_id)?;
    let request =
        verdict_intake::original_request(store, &work.project_id, &work.agent_id, message)?;
    if let Some(row) = store.get("messages", &request)?
        && text(&row.fields, "project_id") == Some(work.project_id.as_str())
        && text(&row.fields, "to") == Some(work.agent_id.as_str())
        && text(&row.fields, "task_id") == Some(expected.task.as_str())
        && let Some(body) = object(row.fields.get("body"))
        && text(body, "kind") == Some("review_request")
        && text(body, "taskId") == Some(expected.task.as_str())
        && text(body, "reviewPart").is_some()
        && number(body.get("reportRevision")) == Some(expected.revision)
        && verdict_intake::recorded_part(
            store,
            &work.project_id,
            &work.agent_id,
            &request,
            &expected.task,
        )?
        .is_some()
    {
        return Ok(());
    }
    let Some(task) = store.get("tasks", &expected.task)? else {
        return Err(error);
    };
    if !matches!(task.fields.get("reviewCopy"), None | Some(JsonValue::Null))
        || text(&task.fields, "projectId") != Some(work.project_id.as_str())
        || text(&task.fields, "reviewerAgentId") != Some(work.agent_id.as_str())
        || text(&task.fields, "reviewRequestMessageId") != Some(request.as_str())
        || number(task.fields.get("reportRevision")) != Some(expected.revision)
    {
        return Err(error);
    }
    let id = stable_review_id(&request);
    let Some(review) = store.get("review-records", &id)? else {
        return Err(error);
    };
    let Some(event) = store.get("quality-events", &id)? else {
        return Err(error);
    };
    let f = &event.fields;
    let Some(date) = object(f.get("date")) else {
        return Err(error);
    };
    let Some((secs, nanos)) = number(date.get("secs")).zip(number(date.get("nanos"))) else {
        return Err(error);
    };
    let Some(at) = u32::try_from(nanos)
        .ok()
        .filter(|n| *n < 1_000_000_000)
        .and_then(|n| UNIX_EPOCH.checked_add(Duration::new(secs, n)))
    else {
        return Err(error);
    };
    let now = coordinator._clock.now();
    if text(&review.fields, "reviewer_agent_id") != Some(work.agent_id.as_str())
        || number(review.fields.get("report_revision")) != Some(expected.revision)
        || review.fields.get("at") != f.get("date")
        || text(f, "event_type") != Some("verdict")
        || text(f, "project_id") != Some(work.project_id.as_str())
        || text(f, "task_id") != Some(expected.task.as_str())
        || text(f, "request_id") != Some(request.as_str())
        || text(f, "review_id") != Some(id.as_str())
        || object(f.get("reviewer")).and_then(|v| text(v, "identity"))
            != Some(work.agent_id.as_str())
        || number(f.get("round")) != Some(window.round)
        || at < ready.clock.started_utc
        || at > now
    {
        return Err(error);
    }
    *window.verdict.borrow_mut() = Some((id, now));
    Ok(())
}

pub(super) fn after_settlement(
    coordinator: &SessionCoordinator,
    ready: &host_admission::Ready,
    window: &Window,
    agent: &JsonValue,
    turn: &TurnRequest,
    result: &TurnResult,
    counts: &super::host_run_record::EventCounts,
) -> Result<(), WeftonError> {
    if let Some((id, end)) = window.verdict.borrow().as_ref() {
        let start = host_launch_runtime::updated_at(ready.clock.started_utc);
        let end = host_launch_runtime::updated_at(*end);
        if let (Ok(start), Ok(end)) = (start, end) {
            let data = JsonValue::Object(
                [
                    ("verdict_id".into(), JsonValue::String(id.clone())),
                    (
                        "run_id".into(),
                        JsonValue::String(ready.admitted.work.run_id.clone()),
                    ),
                    ("window_start".into(), JsonValue::String(start)),
                    ("window_end".into(), JsonValue::String(end)),
                ]
                .into(),
            );
            if let Ok(event) = wefton_state_ports::audit::sanitize_audit_event(
                &format!("agent:{}", turn.agent_id),
                "review.settled_after_record",
                &JsonValue::String(turn.project_id.clone()),
                &JsonValue::String(turn.turn_id.clone()),
                &data,
                &wefton_foundation::redact::held_value_registry(),
            ) {
                let _ = coordinator._store.audit().append(&event, &mut |_| {});
            }
        }
    } else {
        return verdict_intake::after_settlement(coordinator, agent, turn, result, counts);
    }
    Ok(())
}
