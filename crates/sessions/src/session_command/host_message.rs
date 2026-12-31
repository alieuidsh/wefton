use wefton_contracts::proto_vocab::DeliveryState;
use wefton_feature_ports::messages::MessageService;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

fn refusal(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: "session message is unavailable".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}

fn first_queued(
    page: JsonValue,
    wanted: Option<&str>,
    eligible: &mut impl FnMut(&str) -> Result<bool, WeftonError>,
) -> Result<(Option<String>, u64, usize), WeftonError> {
    let invalid = || refusal(ErrorCode::IntegrityFailure, "session_queue_invalid");
    let JsonValue::Object(fields) = page else {
        return Err(invalid());
    };
    let Some(JsonValue::Array(items)) = fields.get("items") else {
        return Err(invalid());
    };
    let cursor = match fields.get("nextCursor") {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
        _ => return Err(invalid()),
    };
    for row in items {
        let JsonValue::Object(row) = row else {
            return Err(invalid());
        };
        match (row.get("id"), row.get("status"), row.get("consuming")) {
            (
                Some(JsonValue::String(id)),
                Some(JsonValue::String(status)),
                Some(JsonValue::Bool(consuming)),
            ) if !id.is_empty() => {
                if status == "QUEUED"
                    && !consuming
                    && wanted.is_none_or(|wanted| wanted == id)
                    && eligible(id)?
                {
                    return Ok((Some(id.clone()), cursor, items.len()));
                }
            }
            _ => return Err(invalid()),
        }
    }
    Ok((None, cursor, items.len()))
}

/// Takes the agent's next queued message. One that can never be delivered is
/// withdrawn on the way, so that it does not hold back those behind it.
#[allow(clippy::too_many_arguments)]
pub(super) fn select_and_route(
    store: &dyn wefton_state_ports::store::StorePort,
    messages: &dyn MessageService,
    agent: &str,
    actor: &str,
    wanted: Option<&str>,
    run: Option<&wefton_feature_ports::messages::RouteRun<'_>>,
    now: std::time::SystemTime,
    choice: &super::model_retirement::TurnChoice,
) -> Result<String, WeftonError> {
    for _ in 0..64 {
        let mut dropped = false;
        let selected = select_and_route_checked(
            store,
            messages,
            agent,
            actor,
            wanted,
            run,
            |message| {
                choice.check_message(store, agent, message)?;
                super::restart::ensure_message_available(store, message)?;
                if wefton_messages::task_message::withdraw_dead(
                    store,
                    message,
                    "system:runner",
                    now,
                )?
                .is_some()
                {
                    dropped = true;
                    return Err(refusal(ErrorCode::NotFound, "session_message_unavailable"));
                }
                if let Some(row) = store.get("messages", message)?
                && matches!(row.fields.get("body"), Some(JsonValue::Object(body)) if matches!(body.get("kind"), Some(JsonValue::String(kind)) if kind == "worker_completion"))
                && let Some(JsonValue::String(id)) = row.fields.get("task_id")
                // A blocked task waits; everything final was withdrawn above.
                && !store.get("tasks", id)?.is_some_and(|task| {
                    matches!(task.fields.get("state"), Some(JsonValue::String(state)) if state == "ASSIGNED" || state == "IN_PROGRESS")
                        && !matches!(task.fields.get("blocked"), Some(JsonValue::Bool(true)))
                })
            {
                return Err(refusal(ErrorCode::NotFound, "session_message_unavailable"));
            }
                Ok(())
            },
        );
        if !dropped || wanted.is_some() {
            return selected;
        }
    }
    Err(refusal(ErrorCode::Unsupported, "session_queue_scan_limit"))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn select_and_route_checked(
    store: &dyn wefton_state_ports::store::StorePort,
    messages: &dyn MessageService,
    agent: &str,
    actor: &str,
    wanted: Option<&str>,
    run: Option<&wefton_feature_ports::messages::RouteRun<'_>>,
    check: impl FnMut(&str) -> Result<(), WeftonError>,
) -> Result<String, WeftonError> {
    select_matching(
        wanted,
        |cursor| messages.queue(agent, actor, cursor, 200),
        |id| {
            if wanted.is_some() {
                return Ok(true);
            }
            super::model_retirement::queued_is_available(store, agent, id, None)
        },
        check,
        |id| {
            match run {
                Some(run) => messages.route_for_run(id, actor, run),
                None => messages.advance_delivery(id, actor, DeliveryState::Routed, None),
            }
            .map(|_| ())
        },
    )
}

#[cfg(test)]
pub(in crate::session_command) fn select_with(
    queue: impl FnMut(u64) -> Result<JsonValue, WeftonError>,
    advance: impl FnMut(&str) -> Result<(), WeftonError>,
) -> Result<String, WeftonError> {
    select_matching(None, queue, |_| Ok(true), |_| Ok(()), advance)
}

pub(super) fn next_queued(
    wanted: Option<&str>,
    mut queue: impl FnMut(u64) -> Result<JsonValue, WeftonError>,
    mut eligible: impl FnMut(&str) -> Result<bool, WeftonError>,
) -> Result<String, WeftonError> {
    let mut cursor = 0;
    let mut found = None;
    for _ in 0..64 {
        let (candidate, next, count) = first_queued(queue(cursor)?, wanted, &mut eligible)?;
        if let Some(candidate) = candidate {
            found = Some(candidate);
            break;
        }
        if count < 200 {
            return Err(refusal(ErrorCode::NotFound, "session_message_unavailable"));
        }
        if next <= cursor {
            return Err(refusal(
                ErrorCode::IntegrityFailure,
                "session_queue_cursor_invalid",
            ));
        }
        cursor = next;
    }
    found.ok_or_else(|| refusal(ErrorCode::Unsupported, "session_queue_scan_limit"))
}

fn select_matching(
    wanted: Option<&str>,
    mut queue: impl FnMut(u64) -> Result<JsonValue, WeftonError>,
    mut eligible: impl FnMut(&str) -> Result<bool, WeftonError>,
    mut check: impl FnMut(&str) -> Result<(), WeftonError>,
    mut advance: impl FnMut(&str) -> Result<(), WeftonError>,
) -> Result<String, WeftonError> {
    for _ in 0..3 {
        let mut cursor = 0;
        let mut found = None;
        for _ in 0..64 {
            let (candidate, next, count) = first_queued(queue(cursor)?, wanted, &mut eligible)?;
            if let Some(candidate) = candidate {
                found = Some(candidate);
                break;
            }
            if count < 200 {
                return Err(refusal(ErrorCode::NotFound, "session_message_unavailable"));
            }
            if next <= cursor {
                return Err(refusal(
                    ErrorCode::IntegrityFailure,
                    "session_queue_cursor_invalid",
                ));
            }
            cursor = next;
        }
        let id =
            found.ok_or_else(|| refusal(ErrorCode::Unsupported, "session_queue_scan_limit"))?;
        check(&id)?;
        match advance(&id) {
            Ok(()) => return Ok(id),
            Err(error)
                if matches!(
                    error.code,
                    ErrorCode::Conflict | ErrorCode::InvalidTransition
                ) =>
            {
                continue;
            }
            Err(error) => return Err(error),
        }
    }
    Err(refusal(
        ErrorCode::Conflict,
        "session_message_claim_contended",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn page(id: &str) -> JsonValue {
        JsonValue::Object(
            [
                (
                    "items".into(),
                    JsonValue::Array(vec![JsonValue::Object(
                        [
                            ("id".into(), JsonValue::String(id.into())),
                            ("status".into(), JsonValue::String("QUEUED".into())),
                            ("consuming".into(), JsonValue::Bool(false)),
                        ]
                        .into_iter()
                        .collect(),
                    )]),
                ),
                (
                    "nextCursor".into(),
                    JsonValue::Number(JsonNumber::Unsigned(1)),
                ),
            ]
            .into_iter()
            .collect(),
        )
    }
    #[test]
    fn named_request_never_routes_a_different_queue_entry() {
        let wrong = select_matching(
            Some("matching"),
            |_| Ok(page("other")),
            |_| Ok(true),
            |_| Ok(()),
            |_| panic!("unrelated request must not be routed"),
        );
        assert!(matches!(wrong, Err(error) if error.code == ErrorCode::NotFound));
        let selected = select_matching(
            Some("matching"),
            |_| Ok(page("matching")),
            |_| Ok(true),
            |_| Ok(()),
            |id| {
                assert_eq!(id, "matching");
                Ok(())
            },
        );
        assert_eq!(selected.unwrap(), "matching");
    }

    #[test]
    fn preflight_conflict_is_not_delivery_contention() {
        let mut reads = 0;
        let expected = refusal(ErrorCode::Conflict, "windows_session_task_unbound");
        let result = select_matching(
            None,
            |_| {
                reads += 1;
                Ok(page("m"))
            },
            |_| Ok(true),
            |_| Err(expected.clone()),
            |_| panic!("an unbound request must not be routed"),
        );
        assert_eq!(result.unwrap_err(), expected);
        assert_eq!(reads, 1);
    }

    #[test]
    fn rereads_after_conflict_and_bounds_contention() {
        let mut reads = 0;
        let id = select_with(
            |_| {
                reads += 1;
                Ok(page(if reads == 1 { "old" } else { "new" }))
            },
            |id| {
                if id == "old" {
                    Err(refusal(ErrorCode::Conflict, "race"))
                } else {
                    Ok(())
                }
            },
        )
        .unwrap();
        assert_eq!(id, "new");
        assert_eq!(reads, 2);
        let mut attempts = 0;
        let error = select_with(
            |_| Ok(page("m")),
            |_| {
                attempts += 1;
                Err(refusal(ErrorCode::InvalidTransition, "race"))
            },
        )
        .unwrap_err();
        assert_eq!(attempts, 3);
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("session_message_claim_contended".into()))
        );
    }
}
