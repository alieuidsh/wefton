use super::*;

pub(in super::super) fn queue_review_run(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    task: &str,
    reviewer: &str,
    message_id: &str,
    actor: &str,
) -> Result<RunStart, WeftonError> {
    let store = state.project_store(project)?;
    let invalid = || {
        dispatch_error(
            ErrorCode::Conflict,
            "review run requires the task's assigned request and reviewer",
            Some("review_run_binding_unconfirmed"),
        )
    };
    let message = store.get("messages", message_id)?.ok_or_else(invalid)?;
    if let Some(JsonValue::Object(body)) = message.fields.get("body")
        && let Some(JsonValue::String(part)) = body.get("reviewPart")
    {
        let Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(revision))) =
            body.get("reportRevision")
        else {
            return Err(invalid());
        };
        let Some(JsonValue::String(run)) = body.get("reviewRunId") else {
            return Err(invalid());
        };
        return queue_review_run_for_part(
            state, project, task, reviewer, message_id, actor, part, *revision, run,
        );
    }
    let _guard = wefton_state_ports::store::project_lock::ProjectLock::acquire(store, project)?;
    let task_row = store.get("tasks", task)?.ok_or_else(invalid)?;
    let legacy_binding = text_field(&task_row, "reviewerAgentId") == Some(reviewer)
        && text_field(&task_row, "reviewRequestMessageId") == Some(message_id)
        && !(part_binding_revision_matches(&task_row)
            && matches!(task_row.fields.get("reviewParts"),Some(JsonValue::Object(p)) if !p.is_empty()));
    if text_field(&task_row, "projectId") != Some(project)
        || !legacy_binding
        || text_field(&message, "project_id") != Some(project)
        || text_field(&message, "message_id") != Some(message_id)
        || !matches!(
            text_field(&message, "type"),
            Some("QUESTION" | "REVIEW_REQUEST")
        )
        || text_field(&message, "task_id") != Some(task)
        || text_field(&message, "to") != Some(reviewer)
        || !matches!(message.fields.get("body"), Some(JsonValue::Object(body))
            if body.get("kind") == Some(&text_value("review_request")))
    {
        return Err(invalid());
    }
    let from = text_field(&message, "from").ok_or_else(invalid)?;
    let (model, effort) = reviewer_choice(store, reviewer);
    if cfg!(feature = "stall-zero-a") {
        use wefton_contracts::stall_zero::{DispatchOrigin, LivenessSnapshotV1};
        use wefton_state_ports::stall_zero::{DISPATCHES, decode};
        let mut matched = None;
        for row in store.list(DISPATCHES, &|_| true)? {
            let dispatch = decode::<LivenessSnapshotV1>(&row)?.dispatch;
            if dispatch.origin == DispatchOrigin::Review
                && dispatch.project == project
                && dispatch.message_id.as_deref() == Some(message_id)
                && matched.replace(dispatch).is_some()
            {
                return Err(invalid());
            }
        }
        if let Some(dispatch) = matched {
            if dispatch.target != reviewer || dispatch.task_id.as_deref() != Some(task) {
                return Err(invalid());
            }
            return Ok(RunStart {
                run_id: dispatch.run_id.ok_or_else(invalid)?,
                request_message_id: message_id.into(),
                agent_id: reviewer.into(),
                project_id: project.into(),
                task_id: Some(task.into()),
                request_id: dispatch.request_id,
                task_changed: false,
                assignee: text_field(&task_row, "assignee").map(str::to_string),
            });
        }
    }
    let request_id = format!("review:{message_id}");
    let intent = Intent {
        actor,
        text: "",
        routing: None,
        context: None,
        write: true,
        task_assign: false,
        task_tier: None,
        use_task_brief: false,
        dispatch_decision: false,
        model,
        effort,
        named_choice: Default::default(),
        ask_options: None,
        agent_id: reviewer.into(),
        project_id: project.into(),
        row_id: reservation_id(project, &request_id),
        binding: None,
        request_id,
        from: from.into(),
        named_task: Some(task.into()),
        files: Vec::new(),
        dispatch_origin: false,
    };
    let existing = |row: &StoredRecord| {
        check_owner(row, &intent)?;
        if text_field(row, "requestMessageId") != Some(message_id)
            || text_field(row, "from") != Some(from)
        {
            return Err(reused());
        }
        start_of(row, &intent)
    };
    if let Some(row) = store.get(RUNS, &intent.row_id)? {
        return existing(&row);
    }
    if text_field(&task_row, "state") != Some("REPORTED")
        || text_field(&message, "delivery_state") != Some("QUEUED")
    {
        return Err(invalid());
    }
    match insert_run(store, &intent, Some(message_id), None)? {
        Some(row) => start_of(&row, &intent),
        None => existing(&store.get(RUNS, &intent.row_id)?.ok_or_else(reused)?),
    }
}

/// Step 2: part queueing with a deterministic run-row id derived
/// from the part id. A retry finds the existing row and creates no second
/// run. Also accepts a `reserved` manifest entry for this part, since the
/// reservation exists before the assignment is finalized.
#[allow(clippy::too_many_arguments)]
pub(in super::super) fn queue_review_run_for_part(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    task: &str,
    reviewer: &str,
    message_id: &str,
    actor: &str,
    part: &str,
    revision: u64,
    run_row_id: &str,
) -> Result<RunStart, WeftonError> {
    let store = state.project_store(project)?;
    let _guard = wefton_state_ports::store::project_lock::ProjectLock::acquire(store, project)?;
    let invalid = || {
        dispatch_error(
            ErrorCode::Conflict,
            "review run requires the task's assigned request and reviewer",
            Some("review_run_binding_unconfirmed"),
        )
    };
    let task_row = store.get("tasks", task)?.ok_or_else(invalid)?;
    let message = store.get("messages", message_id)?.ok_or_else(invalid)?;
    let mut expected = format!("reviewpart-{task}-{part}-r{revision}");
    let task_binding = text_field(&task_row, "reviewerAgentId") == Some(reviewer)
        && text_field(&task_row, "reviewRequestMessageId") == Some(message_id);
    let Some(JsonValue::Object(parts)) = task_row.fields.get("reviewParts") else {
        return Err(invalid());
    };
    let Some(JsonValue::Object(entry)) = parts.get(part) else {
        return Err(invalid());
    };
    if entry.get("replacement") == Some(&JsonValue::Bool(true)) {
        expected.push_str(&format!("-{message_id}"));
    }
    let bound = !matches!(task_row.fields.get("reviewPartVerdicts"),Some(JsonValue::Object(done)) if done.contains_key(part))
        && !matches!(task_row.fields.get("reviewExhaustedSets"),Some(JsonValue::Array(sets)) if sets.contains(&text_value(&format!("{revision}:{part}"))))
        && task_row.fields.get("reviewPartsSuperseded") != task_row.fields.get("reportRevision")
        && entry.get("reviewer") == Some(&text_value(reviewer))
        && entry.get("runId") == Some(&text_value(run_row_id))
        && (entry.get("request") == Some(&text_value(message_id))
            || (entry.get("state") == Some(&text_value("reserved")) && task_binding));
    if text_field(&task_row, "projectId") != Some(project)
        || !bound
        || expected != run_row_id
        || !part_binding_revision_matches(&task_row)
        || task_row.fields.get("reviewPartsRevision")
            != Some(&JsonValue::Number(
                wefton_foundation::core_error::JsonNumber::Unsigned(revision),
            ))
        || text_field(&message, "project_id") != Some(project)
        || text_field(&message, "message_id") != Some(message_id)
        || !matches!(
            text_field(&message, "type"),
            Some("QUESTION" | "REVIEW_REQUEST")
        )
        || text_field(&message, "task_id") != Some(task)
        || text_field(&message, "to") != Some(reviewer)
        || !matches!(message.fields.get("body"), Some(JsonValue::Object(body))
            if body.get("kind") == Some(&text_value("review_request"))
                && body.get("reviewPart")==Some(&text_value(part))
                && body.get("reviewRunId")==Some(&text_value(run_row_id))
                && body.get("reviewArea")==entry.get("area") && body.get("reviewOverall")==entry.get("overall")
                && body.get("reviewFiles")==entry.get("files")
                && body.get("reviewOid")==task_row.fields.get("reviewPartsOid")
                && body.get("reportRevision")==task_row.fields.get("reportRevision"))
    {
        return Err(invalid());
    }
    let from = text_field(&message, "from").ok_or_else(invalid)?;
    let (model, effort) = reviewer_choice(store, reviewer);
    let request_id = format!("review-part:{task}:{part}:{revision}:{message_id}");
    let intent = Intent {
        actor,
        text: "",
        routing: None,
        context: None,
        write: true,
        task_assign: false,
        task_tier: None,
        use_task_brief: false,
        dispatch_decision: false,
        model,
        effort,
        named_choice: Default::default(),
        agent_id: reviewer.into(),
        project_id: project.into(),
        row_id: run_row_id.to_owned(),
        binding: None,
        request_id,
        from: from.into(),
        named_task: Some(task.into()),
        files: Vec::new(),
        ask_options: None,
        dispatch_origin: false,
    };
    let existing = |row: &StoredRecord| {
        check_owner(row, &intent)?;
        if text_field(row, "requestMessageId") != Some(message_id)
            || text_field(row, "from") != Some(from)
        {
            return Err(reused());
        }
        start_of(row, &intent)
    };
    if let Some(row) = store.get(RUNS, &intent.row_id)? {
        return existing(&row);
    }
    if text_field(&task_row, "state") != Some("REPORTED")
        || text_field(&message, "delivery_state") != Some("QUEUED")
    {
        return Err(invalid());
    }
    match insert_run(store, &intent, Some(message_id), None)? {
        Some(row) => start_of(&row, &intent),
        None => existing(&store.get(RUNS, &intent.row_id)?.ok_or_else(reused)?),
    }
}

/// The review turn runs with the reviewer's own model and effort, like a
/// worker turn runs with its seat's. Without them the turn cannot start and
/// the review waits for somebody to set the reviewer's effort by hand.
fn reviewer_choice(
    store: &dyn wefton_state_ports::store::StorePort,
    reviewer: &str,
) -> (Option<String>, Option<String>) {
    let Ok(Some(row)) = store.get("agents", reviewer) else {
        return (None, None);
    };
    let choice = |key: &str| match text_field(&row, key) {
        Some(value) if !value.is_empty() => Some(value.to_string()),
        _ => None,
    };
    (choice("modelId"), choice("effort"))
}

fn part_binding_revision_matches(task_row: &StoredRecord) -> bool {
    let rev = |key| match task_row.fields.get(key) {
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(v))) => Some(*v),
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(v))) => {
            u64::try_from(*v).ok()
        }
        _ => None,
    };
    rev("reviewPartsRevision") == Some(rev("reportRevision").unwrap_or(1))
}

#[cfg(test)]
mod review_part_generation_tests {
    use super::*;

    #[test]
    fn stale_part_manifest_does_not_bind_a_run() {
        use wefton_foundation::core_error::JsonNumber;
        let number = |n| JsonValue::Number(JsonNumber::Unsigned(n));
        let mut row = StoredRecord {
            id: "task".into(),
            version: 1,
            fields: [
                ("reportRevision".into(), number(2)),
                ("reviewPartsRevision".into(), number(1)),
            ]
            .into(),
        };
        assert!(!part_binding_revision_matches(&row));
        row.fields.insert("reviewPartsRevision".into(), number(2));
        assert!(part_binding_revision_matches(&row));
    }
}
