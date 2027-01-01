use super::*;

pub(super) fn stamp(tasks: &TaskLifecycle) -> Result<JsonValue, WeftonError> {
    task_time::format_time(tasks._clock.now())
        .map(JsonValue::String)
        .ok_or_else(|| invalid("clock time is out of range"))
}

/// The expired-lease refusal for `actor` in `project`, when the lease
/// row still names this actor, was not released, and its expiry has
/// passed. `None` when the actor holds no expired lease there.
pub(super) fn expired_lease_refusal(
    tasks: &TaskLifecycle,
    project_id: &str,
    actor: &str,
    action: &str,
) -> Option<WeftonError> {
    let row = tasks._state.store().get("leases", project_id).ok()??;
    wefton_policy_rules::lead::expired_holder(
        &row.fields,
        &task_time::format_time(tasks._clock.now())?,
        actor,
        project_id,
        action,
    )
}

pub(super) fn refuse(code: ErrorCode, message: String) -> WeftonError {
    WeftonError {
        code,
        message,
        details: BTreeMap::new(),
    }
}

pub(super) fn refuse_detail(
    code: ErrorCode,
    message: String,
    key: &str,
    value: JsonValue,
) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(key.to_string(), value);
    WeftonError {
        code,
        message,
        details,
    }
}

pub(super) fn invalid(message: &str) -> WeftonError {
    refuse(ErrorCode::InvalidInput, message.to_string())
}

pub(super) fn invalid_meta(message: &str) -> WeftonError {
    refuse_detail(
        ErrorCode::InvalidInput,
        message.to_string(),
        "reason",
        JsonValue::String("task_meta_invalid".to_string()),
    )
}

pub(super) fn is_human(actor: &str) -> bool {
    actor
        .strip_prefix("human:")
        .is_some_and(|rest| !rest.trim().is_empty())
}

pub(super) fn agent_id_of(actor: &str) -> Option<&str> {
    actor
        .strip_prefix("agent:")
        .filter(|rest| !rest.trim().is_empty())
}

pub fn state_text(state: &TaskState) -> &'static str {
    match state {
        TaskState::Pending => "PENDING",
        TaskState::Ready => "READY",
        TaskState::Assigned => "ASSIGNED",
        TaskState::InProgress => "IN_PROGRESS",
        TaskState::Reported => "REPORTED",
        TaskState::Verified => "VERIFIED",
        TaskState::Done => "DONE",
        TaskState::Failed => "FAILED",
        TaskState::Cancelled => "CANCELLED",
    }
}

pub(super) fn parse_state(text: &str) -> Option<TaskState> {
    match text {
        "PENDING" => Some(TaskState::Pending),
        "READY" => Some(TaskState::Ready),
        "ASSIGNED" => Some(TaskState::Assigned),
        "IN_PROGRESS" => Some(TaskState::InProgress),
        "REPORTED" => Some(TaskState::Reported),
        "VERIFIED" => Some(TaskState::Verified),
        "DONE" => Some(TaskState::Done),
        "FAILED" => Some(TaskState::Failed),
        "CANCELLED" => Some(TaskState::Cancelled),
        _ => None,
    }
}

pub(super) fn cancel_reason_text(reason: &CancelReason) -> &'static str {
    match reason {
        CancelReason::UpstreamFailed => "upstream_failed",
        CancelReason::UpstreamCancelled => "upstream_cancelled",
    }
}

pub(super) fn parse_cancel_reason(value: &JsonValue) -> Option<CancelReason> {
    match value {
        JsonValue::String(text) if text == "upstream_failed" => Some(CancelReason::UpstreamFailed),
        JsonValue::String(text) if text == "upstream_cancelled" => {
            Some(CancelReason::UpstreamCancelled)
        }
        _ => None,
    }
}

pub(super) fn str_field(fields: &BTreeMap<String, JsonValue>, key: &str) -> String {
    match fields.get(key) {
        Some(JsonValue::String(value)) => value.clone(),
        _ => String::new(),
    }
}

pub(super) fn opt_field(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    }
}

pub(super) fn num_field(fields: &BTreeMap<String, JsonValue>, key: &str, default: u64) -> u64 {
    match fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
        Some(JsonValue::Number(JsonNumber::Signed(value))) if *value >= 0 => *value as u64,
        _ => default,
    }
}

pub(super) fn flag_field(fields: &BTreeMap<String, JsonValue>, key: &str, default: bool) -> bool {
    match fields.get(key) {
        Some(JsonValue::Bool(value)) => *value,
        _ => default,
    }
}

pub(super) fn arr_strings(fields: &BTreeMap<String, JsonValue>, key: &str) -> Vec<String> {
    match fields.get(key) {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                JsonValue::String(text) => Some(text.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

pub(super) fn arr_values(fields: &BTreeMap<String, JsonValue>, key: &str) -> Vec<JsonValue> {
    match fields.get(key) {
        Some(JsonValue::Array(items)) => items.clone(),
        _ => Vec::new(),
    }
}

pub(super) fn field_is(
    record: &wefton_state_ports::store::StoredRecord,
    key: &str,
    text: &str,
) -> bool {
    record
        .fields
        .get(key)
        .is_some_and(|value| *value == JsonValue::String(text.to_string()))
}

pub(super) fn put(patch: &mut BTreeMap<String, JsonValue>, key: &str, value: JsonValue) {
    patch.insert(key.to_string(), value);
}

pub(super) fn put_state(
    tasks: &TaskLifecycle,
    patch: &mut BTreeMap<String, JsonValue>,
    state: &str,
) -> Result<(), WeftonError> {
    let now = stamp(tasks)?;
    put(patch, "state", JsonValue::String(state.to_string()));
    put(patch, "updatedAt", now);
    Ok(())
}

pub(super) fn decode_meta(value: &JsonValue) -> Result<TaskMeta, WeftonError> {
    match value {
        JsonValue::Null => Ok(TaskMeta {
            checks: Vec::new(),
            task_class: None,
        }),
        JsonValue::Object(map) => {
            if map.keys().any(|key| key != "checks") {
                return Err(invalid_meta("task meta must contain only checks"));
            }
            match map.get("checks") {
                None => Ok(TaskMeta {
                    checks: Vec::new(),
                    task_class: None,
                }),
                Some(JsonValue::Array(items)) => {
                    let mut checks = Vec::with_capacity(items.len());
                    for item in items {
                        match item {
                            JsonValue::String(name) => checks.push(name.clone()),
                            _ => {
                                return Err(invalid_meta(
                                    "task checks must be distinct check names",
                                ));
                            }
                        }
                    }
                    check_names(&checks)?;
                    Ok(TaskMeta {
                        checks,
                        task_class: None,
                    })
                }
                Some(_) => Err(invalid_meta("task checks must be distinct check names")),
            }
        }
        _ => Err(invalid_meta("task meta must contain only checks")),
    }
}

pub(super) fn decode_record(
    stored: &wefton_state_ports::store::StoredRecord,
) -> Result<TaskRecord, WeftonError> {
    let fields = &stored.fields;
    let state = match fields.get("state") {
        Some(JsonValue::String(text)) => parse_state(text).ok_or_else(|| {
            refuse(
                ErrorCode::IntegrityFailure,
                "stored task has an unknown state".to_string(),
            )
        })?,
        _ => {
            return Err(refuse(
                ErrorCode::IntegrityFailure,
                "stored task has an unknown state".to_string(),
            ));
        }
    };
    let directive_source = match fields.get("directiveSource") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::Object(map)) => match (map.get("sourceId"), map.get("index")) {
            (
                Some(JsonValue::String(source)),
                Some(JsonValue::Number(JsonNumber::Unsigned(index))),
            ) => Some(DirectiveSource {
                source_id: source.clone(),
                index: *index as u32,
            }),
            _ => None,
        },
        _ => None,
    };
    let meta = match fields.get("meta") {
        None | Some(JsonValue::Null) => None,
        Some(value) => Some(decode_meta(value)?),
    };
    Ok(TaskRecord {
        id: stored.id.clone(),
        project_id: str_field(fields, "projectId"),
        creator: str_field(fields, "creator"),
        assignee: opt_field(fields, "assignee"),
        directive_source,
        meta,
        role: opt_field(fields, "role"),
        description: str_field(fields, "description"),
        brief_sha256: opt_field(fields, "briefSha256"),
        brief_origin: opt_field(fields, "briefOrigin").unwrap_or_else(|| "legacy".into()),
        create_request_id: opt_field(fields, "createRequestId"),
        acceptance_criteria: arr_strings(fields, "acceptanceCriteria"),
        dependencies: arr_strings(fields, "dependencies"),
        state,
        cancel_reason: fields.get("cancelReason").and_then(parse_cancel_reason),
        attempt: num_field(fields, "attempt", 0) as u32,
        max_attempt: num_field(fields, "maxAttempt", u64::from(DEFAULT_MAX_ATTEMPT)) as u32,
        reported_artifacts: arr_values(fields, "reportedArtifacts"),
        reported_checks: arr_values(fields, "reportedChecks"),
        checks: arr_values(fields, "checks"),
        runner_evidence: match fields.get("runnerEvidence") {
            None | Some(JsonValue::Null) => None,
            Some(value) => Some(value.clone()),
        },
        summary: opt_field(fields, "summary"),
        worker_report_failure: opt_field(fields, "workerReportFailure"),
        worker_report_message: opt_field(fields, "workerReportMessage"),
        worker_turn_replies: arr_values(fields, "workerTurnReplies"),
        created_at: opt_field(fields, "createdAt")
            .and_then(|s| task_time::decode_time(&s))
            .unwrap_or(SystemTime::UNIX_EPOCH),
        updated_at: opt_field(fields, "updatedAt")
            .and_then(|s| task_time::decode_time(&s))
            .unwrap_or(SystemTime::UNIX_EPOCH),
        report_revision: num_field(fields, "reportRevision", 0),
        blocked: flag_field(fields, "blocked", false),
        close_note: opt_field(fields, "closeNote"),
        returned_patch_ref: opt_field(fields, "returnedPatchRef"),
        skills: arr_strings(fields, "skills"),
        loopguard: loopguard::read(fields),
        version: stored.version,
    })
}

pub(super) fn encode_new(
    request: &TaskCreateRequest,
    state: &TaskState,
    cancel_reason: Option<&CancelReason>,
    now: SystemTime,
    base_tip: Option<&str>,
    origin: &str,
) -> Result<BTreeMap<String, JsonValue>, WeftonError> {
    let strings = |values: &[String]| {
        JsonValue::Array(
            values
                .iter()
                .map(|v| JsonValue::String(v.clone()))
                .collect(),
        )
    };
    let timestamp =
        task_time::format_time(now).ok_or_else(|| invalid("clock time is out of range"))?;
    let mut fields = BTreeMap::new();
    put(
        &mut fields,
        "tier",
        JsonValue::String(
            request
                .tier
                .as_deref()
                .unwrap_or(leader_plan::DEFAULT_TIER)
                .into(),
        ),
    );
    put(
        &mut fields,
        "briefSha256",
        JsonValue::String(sha256_hex(request.description.as_bytes())),
    );
    put(&mut fields, "briefOrigin", JsonValue::String(origin.into()));
    if origin == "create"
        && let Some(link) = &request.directive_source
        && let Some(id) = link.source_id.strip_prefix("create:")
    {
        put(&mut fields, "createRequestId", JsonValue::String(id.into()));
    }
    put(
        &mut fields,
        "projectId",
        JsonValue::String(request.project_id.clone()),
    );
    put(
        &mut fields,
        "creator",
        JsonValue::String(request.actor.clone()),
    );
    put(
        &mut fields,
        "directiveSource",
        match &request.directive_source {
            Some(source) => {
                let mut link = BTreeMap::new();
                link.insert(
                    "sourceId".to_string(),
                    JsonValue::String(source.source_id.clone()),
                );
                link.insert(
                    "index".to_string(),
                    JsonValue::Number(JsonNumber::Unsigned(u64::from(source.index))),
                );
                JsonValue::Object(link)
            }
            None => JsonValue::Null,
        },
    );
    put(
        &mut fields,
        "meta",
        match &request.meta {
            Some(meta) => {
                let mut held = BTreeMap::new();
                held.insert("checks".to_string(), strings(&meta.checks));
                JsonValue::Object(held)
            }
            None => JsonValue::Null,
        },
    );
    put(&mut fields, "role", JsonValue::Null);
    put(
        &mut fields,
        "description",
        JsonValue::String(request.description.clone()),
    );
    // Spawn and ask may carry a complete leader brief with a placeholder
    // criterion. A split child's proposed detail is never a command.
    let structured = if origin == "legacy"
        && request.directive_source.is_some()
        && let Ok(items) = wefton_task_rules::brief_cap::parse_brief(&request.description)
        && items.iter().any(|s| s.starts_with("run:"))
    {
        Some(parse_task_brief(request.description.as_bytes())?)
    } else {
        None
    };
    let parsed;
    let criteria = if let Some(brief) = &structured {
        parsed = brief
            .acceptance
            .iter()
            .map(|s| (*s).to_owned())
            .collect::<Vec<_>>();
        &parsed
    } else {
        &request.acceptance_criteria
    };
    put(&mut fields, "acceptanceCriteria", strings(criteria));
    #[cfg(target_os = "linux")]
    if matches!(origin, "create" | "dispatch") || structured.is_some() {
        use wefton_feature_ports::required_checks::acceptance;
        let mut commands = BTreeMap::new();
        for (i, item) in criteria.iter().enumerate() {
            if let Some(argv) = wefton_task_rules::brief_cap::acceptance_argv(item)? {
                commands.insert(acceptance::name(i), strings(&argv));
            }
        }
        if !commands.is_empty() {
            put(
                &mut fields,
                acceptance::COMMANDS,
                JsonValue::Object(commands),
            );
        }
    }
    put(&mut fields, "dependencies", strings(&request.dependencies));
    put(
        &mut fields,
        "state",
        JsonValue::String(state_text(state).to_string()),
    );
    put(
        &mut fields,
        "cancelReason",
        match cancel_reason {
            Some(reason) => JsonValue::String(cancel_reason_text(reason).to_string()),
            None => JsonValue::Null,
        },
    );
    put(
        &mut fields,
        "attempt",
        JsonValue::Number(JsonNumber::Unsigned(0)),
    );
    put(
        &mut fields,
        "maxAttempt",
        JsonValue::Number(JsonNumber::Unsigned(u64::from(DEFAULT_MAX_ATTEMPT))),
    );
    put(
        &mut fields,
        "reportedArtifacts",
        JsonValue::Array(Vec::new()),
    );
    put(&mut fields, "reportedChecks", JsonValue::Array(Vec::new()));
    put(&mut fields, "checks", JsonValue::Array(Vec::new()));
    put(&mut fields, "runnerEvidence", JsonValue::Null);
    put(&mut fields, "summary", JsonValue::Null);
    put(
        &mut fields,
        "createdAt",
        JsonValue::String(timestamp.clone()),
    );
    put(&mut fields, "updatedAt", JsonValue::String(timestamp));
    put(
        &mut fields,
        "reportRevision",
        JsonValue::Number(JsonNumber::Unsigned(0)),
    );
    put(&mut fields, "blocked", JsonValue::Bool(false));
    put(&mut fields, "closeNote", JsonValue::Null);
    put(&mut fields, "reviews", JsonValue::Array(Vec::new()));
    put(&mut fields, "reviewerAgentId", JsonValue::Null);
    put(
        &mut fields,
        "reworkRound",
        JsonValue::Number(JsonNumber::Unsigned(0)),
    );
    put(&mut fields, "reworkLimitReached", JsonValue::Bool(false));
    // Absent on pre-change tickets, which
    // still load (dispatch derives fail count from reworkRound then).
    put(
        &mut fields,
        "tierFailCount",
        JsonValue::Number(JsonNumber::Unsigned(0)),
    );
    put(&mut fields, "tierLastWorker", JsonValue::Null);
    put(
        &mut fields,
        "tierStepUpCount",
        JsonValue::Number(JsonNumber::Unsigned(0)),
    );
    put(&mut fields, "redesignRequired", JsonValue::Bool(false));
    put(&mut fields, "tierReturnedToLeader", JsonValue::Bool(false));
    put(
        &mut fields,
        "budgetModelCallsSpent",
        JsonValue::Number(JsonNumber::Unsigned(0)),
    );
    put(
        &mut fields,
        "budgetTokensSpent",
        JsonValue::Number(JsonNumber::Unsigned(0)),
    );
    put(&mut fields, "budgetExhausted", JsonValue::Bool(false));
    put(&mut fields, "lastReworkFindings", JsonValue::Null);
    put(&mut fields, "lastReworkReviewer", JsonValue::Null);
    put(&mut fields, "reviewCopy", JsonValue::Null);
    put(&mut fields, "lastTurnOutcome", JsonValue::Null);
    put(
        &mut fields,
        loopguard::FIELD,
        loopguard::initial(criteria, request.hops_max, base_tip),
    );
    // Integrator assignment pin: the host-verified assignee tip at
    // creation is the immutable row base. Absent (no assignee or no live
    // tip) stays absent; the planner holds such rows as base-unknown rather
    // than borrowing a later tip.
    let base = base_tip.map_or(JsonValue::Null, |tip| JsonValue::String(tip.to_string()));
    match &request.assignee_agent_id {
        Some(a) => {
            wefton_state_ports::assignee::set_holder(&mut fields, a, base, None)?;
        }
        None => wefton_state_ports::assignee::clear_assignee(&mut fields)?,
    }
    Ok(fields)
}

pub(super) fn assert_transition(from: &TaskState, to: &TaskState) -> Result<(), WeftonError> {
    wefton_task_rules::task_dag::assert_task_transition(from.clone(), to.clone())
}

pub(super) fn require_leader_or_human(
    tasks: &TaskLifecycle,
    project_id: &str,
    actor: &str,
    action: &str,
) -> Result<(), WeftonError> {
    if is_human(actor) {
        return Ok(());
    }
    let holder = tasks._agents.current_leader(project_id)?;
    if let Some(id) = agent_id_of(actor)
        && holder.as_deref() == Some(id)
    {
        return Ok(());
    }
    if let Some(error) = expired_lease_refusal(tasks, project_id, actor, action) {
        return Err(error);
    }
    if holder.is_some() {
        return Err(wefton_policy_rules::lead::leader_required(
            action,
            Some(project_id),
            holder.as_deref(),
        ));
    }
    let take_lead = agent_id_of(actor).map_or_else(
        || {
            wefton_foundation::next_command::PrintedCommand::wefton(&["leader", "acquire"])
                .flag_raw("agent", "<id>")
                .to_string()
        },
        |id| {
            wefton_foundation::next_command::PrintedCommand::wefton(&["leader", "acquire"])
                .flag("agent", id)
                .flag("project", project_id)
                .flag("actor", actor)
                .to_string()
        },
    );
    Err(refuse_detail(
        ErrorCode::Forbidden,
        format!(
            "{action} is not permitted for this principal: only the leader or a human may do this (take the lead: {take_lead}) / 只有領導者或人類可以執行（取得領導權：{take_lead}）"
        ),
        "action",
        JsonValue::String(action.to_string()),
    ))
}

pub(super) fn require_holder(
    tasks: &TaskLifecycle,
    project_id: &str,
    agent_id: &str,
) -> Result<(), WeftonError> {
    let present =
        tasks._agents.roster(project_id)?.into_iter().any(|entry| {
            entry.project_id == project_id && entry.agent_id.as_deref() == Some(agent_id)
        });
    if !present {
        let mut details = BTreeMap::new();
        details.insert(
            "agentId".to_string(),
            JsonValue::String(agent_id.to_string()),
        );
        details.insert(
            "projectId".to_string(),
            JsonValue::String(project_id.to_string()),
        );
        return Err(WeftonError {
            code: ErrorCode::NotFound,
            message: "agent not found in project".to_string(),
            details,
        });
    }
    Ok(())
}

pub(super) fn load_stored(
    tasks: &TaskLifecycle,
    task_id: &str,
) -> Result<wefton_state_ports::store::StoredRecord, WeftonError> {
    match tasks._state.store().get(TASKS, task_id) {
        Ok(Some(record)) => Ok(record),
        Ok(None) => Err(refuse_detail(
            ErrorCode::NotFound,
            "task not found".to_string(),
            "id",
            JsonValue::String(task_id.to_string()),
        )),
        Err(error) => Err(error),
    }
}

pub(super) fn patch_stored(
    tasks: &TaskLifecycle,
    id: &str,
    version: u64,
    patch: BTreeMap<String, JsonValue>,
) -> Result<wefton_state_ports::store::StoredRecord, WeftonError> {
    let commit = tasks._state.store().update(
        TASKS,
        id,
        Some(version),
        &mut |current: &mut wefton_state_ports::store::StoredRecord| {
            if patch.contains_key("state") || patch.contains_key("assignee") {
                wefton_contracts::review_wait::end_review_wait(&mut current.fields);
            }
            for (key, value) in &patch {
                current.fields.insert(key.clone(), value.clone());
            }
            Ok(Some(current.clone()))
        },
    )?;
    Ok(commit.value)
}

pub(super) fn get_task(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _task_id: &str,
) -> Result<crate::task_lifecycle::TaskRecord, wefton_foundation::core_error::WeftonError> {
    decode_record(&load_stored(_tasks, _task_id)?)
}

pub(super) fn list_tasks(
    _tasks: &crate::task_lifecycle::TaskLifecycle,
    _project_id: &str,
) -> Result<Vec<crate::task_lifecycle::TaskRecord>, wefton_foundation::core_error::WeftonError> {
    let stored = _tasks._state.store().list(TASKS, &|record| {
        wefton_feature_ports::task_wait::delivery_task(record)
            && field_is(record, "projectId", _project_id)
    })?;
    let mut tasks: Vec<TaskRecord> = Vec::with_capacity(stored.len());
    for record in &stored {
        tasks.push(decode_record(record)?);
    }
    tasks.sort_by(|left, right| {
        left.created_at
            .cmp(&right.created_at)
            .then_with(|| left.id.cmp(&right.id))
    });
    Ok(tasks)
}

pub(super) fn new_task_id() -> Result<String, WeftonError> {
    wefton_foundation::core_ids::new_id("task")
        .map(|id| wefton_foundation::core_ids::opaque_id_text(&id).to_string())
}

fn is_dispatcher_role(tasks: &TaskLifecycle, agent_id: &str) -> bool {
    tasks
        ._agents
        .get_agent(agent_id)
        .ok()
        .and_then(|record| match record {
            JsonValue::Object(fields) => match fields.get("role") {
                Some(JsonValue::String(role)) => Some(role == "dispatcher"),
                _ => None,
            },
            _ => None,
        })
        .unwrap_or(false)
}

fn is_valid_dead_end_producer(
    tasks: &TaskLifecycle,
    fields: &BTreeMap<String, JsonValue>,
    candidate: &str,
    new_assignee: &str,
    dispatcher_actor: Option<&str>,
) -> bool {
    if candidate.trim().is_empty() || candidate == new_assignee {
        return false;
    }
    let creator = str_field(fields, "creator");
    if creator == candidate || agent_id_of(&creator) == Some(candidate) {
        return false;
    }
    if dispatcher_actor == Some(candidate) {
        return false;
    }
    !is_dispatcher_role(tasks, candidate)
}

pub(super) fn dead_ends_mover(
    tasks: &TaskLifecycle,
    fields: &BTreeMap<String, JsonValue>,
    new_assignee: &str,
    dispatcher_actor: Option<&str>,
) -> Option<String> {
    let prev = opt_field(fields, "assignee")?;
    is_valid_dead_end_producer(tasks, fields, &prev, new_assignee, dispatcher_actor).then_some(prev)
}

fn fallback_dead_ends_worker(
    tasks: &TaskLifecycle,
    fields: &BTreeMap<String, JsonValue>,
    new_assignee: &str,
    dispatcher_actor: Option<&str>,
) -> Option<String> {
    let assignee = opt_field(fields, "assignee")?;
    if dispatcher_actor != Some(assignee.as_str()) && !is_dispatcher_role(tasks, &assignee) {
        return None;
    }
    let worker = opt_field(fields, "tierLastWorker")?;
    is_valid_dead_end_producer(tasks, fields, &worker, new_assignee, dispatcher_actor)
        .then_some(worker)
}

fn dead_end_key(entry: &JsonValue) -> Option<(String, String, String)> {
    let JsonValue::Object(map) = entry else {
        return None;
    };
    let producer = match map.get("producerAgentId") {
        Some(JsonValue::String(text)) => text.clone(),
        _ => return None,
    };
    let source = match map.get("source") {
        Some(JsonValue::String(text)) => text.clone(),
        _ => String::new(),
    };
    let text = match map.get("text") {
        Some(JsonValue::String(text)) => text.clone(),
        _ => return None,
    };
    Some((producer, source, text))
}

pub(super) fn append_dead_ends(
    tasks: &TaskLifecycle,
    fields: &BTreeMap<String, JsonValue>,
    task_id: &str,
    new_assignee: &str,
    dispatcher_actor: Option<&str>,
    patch: &mut BTreeMap<String, JsonValue>,
) {
    if let Some(prev) = dead_ends_mover(tasks, fields, new_assignee, dispatcher_actor) {
        let mut entries: Vec<JsonValue> = match fields.get("deadEnds") {
            Some(JsonValue::Array(items)) => items.clone(),
            _ => Vec::new(),
        };
        entries.extend(super::dead_ends_forget::sourced_entries(
            fields, task_id, &prev,
        ));
        put(patch, "deadEnds", JsonValue::Array(entries));
        put(patch, "deadEndsFrom", JsonValue::String(prev));
        return;
    }
    let Some(worker) = fallback_dead_ends_worker(tasks, fields, new_assignee, dispatcher_actor)
    else {
        return;
    };
    let mut entries: Vec<JsonValue> = match fields.get("deadEnds") {
        Some(JsonValue::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    let existing: std::collections::BTreeSet<(String, String, String)> =
        entries.iter().filter_map(dead_end_key).collect();
    let harvested: Vec<JsonValue> =
        super::dead_ends_forget::sourced_entries(fields, task_id, &worker)
            .into_iter()
            .filter(|entry| {
                dead_end_key(entry)
                    .as_ref()
                    .is_none_or(|key| !existing.contains(key))
            })
            .collect();
    if harvested.is_empty() {
        return;
    }
    entries.extend(harvested);
    put(patch, "deadEnds", JsonValue::Array(entries));
    put(patch, "deadEndsFrom", JsonValue::String(worker));
}
