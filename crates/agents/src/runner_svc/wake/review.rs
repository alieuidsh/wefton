use super::*;

pub(super) enum Run {
    Other,
    /// Stale or mismatched while the task still awaits this review: surface to the person.
    Refused,
    /// Already passed, closed, integrated, or superseded by a newer request: never launch and do not ask to reassign.
    Settled,
    Review(String),
}

/// A review request in the outbox launches only as the outbox binds it. Re-read
/// the actual binding under the same lock used to claim wake ownership.
pub(super) fn bound(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    candidate: &Candidate,
) -> Result<Run, WeftonError> {
    let Some(message) = store.get(COLL_MESSAGES, &candidate.message_id)? else {
        return Ok(Run::Refused);
    };
    let Some(JsonValue::Object(body)) = message.fields.get("body") else {
        return Ok(Run::Other);
    };
    let text = |s: &str| JsonValue::String(s.into());
    if body.get("kind") != Some(&text("review_request")) {
        return Ok(Run::Other);
    }
    // With no outbox row there is nothing to bind: the turn is started like any
    // other, and the session host refuses a review that is not bound.
    let Some(row) = store.get("review-outbox", &candidate.message_id)? else {
        return Ok(Run::Other);
    };
    let Some(task_id) = text_field(&row, "task") else {
        return Ok(Run::Refused);
    };
    let Some(task) = store.get("tasks", &task_id)? else {
        return Ok(Run::Refused);
    };
    let Some(run_id) = text_field(&row, "runId") else {
        return Ok(Run::Refused);
    };
    let revision = u64_field(&task, "reportRevision", 1);
    let fields = &task.fields;
    let part = text_field(&row, "part").unwrap_or_default();
    let bound = if part == "_single" {
        fields.get("reviewRequestMessageId") == Some(&text(&row.id))
            && fields.get("reviewerAgentId") == Some(&text(&candidate.agent_id))
            && fields.get("reviewPartsRevision") != row.fields.get("revision")
            && fields.get("reviewExhaustedRevision") != row.fields.get("revision")
    } else {
        fields.get("reviewPartsRevision") == row.fields.get("revision")
            && body.get("reviewPart") == Some(&text(&part))
            && body.get("reviewOid") == row.fields.get("oid")
            && fields.get("reviewPartsOid") == row.fields.get("oid")
            && matches!(fields.get("reviewParts"),Some(JsonValue::Object(entries))
           if matches!(entries.get(&part),Some(JsonValue::Object(entry))
             if entry.get("request")==Some(&text(&row.id))
             && entry.get("reviewer")==Some(&text(&candidate.agent_id))
             && entry.get("runId")==body.get("reviewRunId")
             && entry.get("files")==body.get("reviewFiles")
             && entry.get("area")==body.get("reviewArea")
             && entry.get("overall")==body.get("reviewOverall")))
            && !matches!(fields.get("reviewPartVerdicts"),Some(JsonValue::Object(done)) if done.contains_key(&part))
            && !matches!(fields.get("reviewExhaustedSets"),Some(JsonValue::Array(sets)) if sets.contains(&text(&format!("{revision}:{part}"))))
    };
    // An old request for a task that is already finished or has its PASS needs no reassign.
    if matches!(
        text_field(&task, "state").as_deref(),
        Some("DONE" | "CANCELLED")
    ) || wefton_feature_ports::review_freshness::selected_pass(fields).is_some()
    {
        return Ok(Run::Settled);
    }
    if !bound
        || fields.get("state") != Some(&text("REPORTED"))
        || fields.contains_key("integratedBatch")
        || fields.get("projectId") != Some(&text(project))
        || row.fields.get("projectId") != Some(&text(project))
        || fields.get("tip").is_some_and(|tip| {
            matches!(tip, JsonValue::String(_)) && Some(tip) != row.fields.get("oid")
        })
        || fields.get("reviewPartsSuperseded") == row.fields.get("revision")
        || u64_field(&row, "revision", 0) != revision
        || row.fields.get("revision") != body.get("reportRevision")
        || row.fields.get("state") != Some(&text("ready"))
        || row.fields.get("reviewer") != Some(&text(&candidate.agent_id))
        || row.fields.get("request") != Some(&text(&candidate.message_id))
        || message.fields.get("task_id") != Some(&text(&task_id))
        || message.fields.get("project_id") != Some(&text(project))
        || message.fields.get("to") != Some(&text(&candidate.agent_id))
        || message.fields.get("delivery_state") != Some(&text("QUEUED"))
        || wefton_feature_ports::review_freshness::repair_confirmation_pending(fields)
    {
        return Ok(Run::Refused);
    }
    let runs = store.list(COLL_RUNS, &|run| {
        run.fields.get("requestMessageId") == Some(&text(&candidate.message_id))
    })?;
    if matches!(runs.as_slice(),[r] if r.fields.get("runId")==Some(&text(&run_id))
        && r.fields.get("agentId")==Some(&text(&candidate.agent_id))
        && r.fields.get("taskId")==Some(&text(&task_id))
        && r.fields.get("status")==Some(&text("queued")))
    {
        Ok(Run::Review(run_id))
    } else {
        Ok(Run::Refused)
    }
}
