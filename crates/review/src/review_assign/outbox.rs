use super::*;
#[allow(clippy::too_many_arguments)]
pub(super) fn deliver(
    coordinator: &ReviewCoordinator,
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    task_id: &str,
    revision: u64,
    reviewer_id: &str,
    request_id: &str,
    actor: &str,
    tip: &str,
    part: Option<&str>,
    envelope: &wefton_contracts::proto_envelope::EnvelopeInput,
) -> Result<wefton_contracts::proto_envelope::Envelope, WeftonError> {
    let outbox = wefton_state_ports::store::InsertRecord {
        id: request_id.to_string(),
        fields: [
            ("projectId".into(), text(project)),
            ("task".into(), text(task_id)),
            ("revision".into(), number(revision)),
            ("part".into(), text(part.unwrap_or("_single"))),
            ("reviewer".into(), text(reviewer_id)),
            ("request".into(), text(request_id)),
            ("actor".into(), text(actor)),
            ("oid".into(), text(tip)),
            ("state".into(), text("pending")),
        ]
        .into(),
    };
    let existing = store.get("review-outbox", request_id)?;
    if let Some(saved) = &existing {
        if !matches!(string(&saved.fields, "state"), Some("ready" | "pending"))
            || outbox
                .fields
                .iter()
                .any(|(k, v)| k != "state" && saved.fields.get(k) != Some(v))
        {
            return Err(err_with_reason(
                ErrorCode::Conflict,
                "Outbox binding changed",
                "review_run_binding_unconfirmed",
            ));
        }
    } else {
        store.insert("review-outbox", &outbox)?;
    }
    let message = coordinator
        .messages
        .send_review_assignment(envelope, actor)?;
    if message.message_id != request_id {
        return Err(err_with_reason(
            ErrorCode::Conflict,
            "Mismatched review message",
            "review_run_binding_unconfirmed",
        ));
    }
    let run = coordinator.agents.queue_review_request(
        project,
        task_id,
        reviewer_id,
        request_id,
        actor,
    )?;
    if let Some(saved) = existing
        && string(&saved.fields, "state") == Some("ready")
    {
        if string(&saved.fields, "runId") != Some(run.as_str()) {
            return Err(err_with_reason(
                ErrorCode::Conflict,
                "Outbox run changed",
                "review_run_binding_unconfirmed",
            ));
        }
        return Ok(message);
    }
    store.update("review-outbox", request_id, None, &mut |row| {
        row.fields.insert("runId".into(), text(&run));
        row.fields.insert("state".into(), text("ready"));
        Ok(None)
    })?;
    Ok(message)
}
