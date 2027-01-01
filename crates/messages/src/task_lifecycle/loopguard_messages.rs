use super::*;

/// Stable follow-up message id for one report revision of a task.
pub fn followup_message_id(task_id: &str, revision: u64) -> String {
    format!("loopguard:{task_id}:r{revision}")
}

/// One loop-guard follow-up send: grouped so the shared writer stays under
/// the argument-count lint at both call sites.
pub struct Followup<'a> {
    pub project: &'a str,
    pub task_id: &'a str,
    pub from: &'a str,
    pub to: &'a str,
    pub revision: u64,
    pub open_conditions: &'a [String],
    pub attempt: u32,
    pub queued_at: &'a str,
}

/// Persist a loop-guard follow-up for one report revision, then record the
/// continuation on the task row. Both the session hook and the runner sweep
/// use this one writer, so the row shape never diverges. Returns the message
/// row id, or `None` when a row with the stable id already exists (the send
/// is idempotent per revision). On a task-row version conflict the caller
/// retries; the message row itself is never duplicated.
pub fn insert_followup(
    store: &dyn wefton_state_ports::store::StorePort,
    followup: &Followup<'_>,
) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
    use wefton_state_ports::store::InsertRecord;
    let project = followup.project;
    let task_id = followup.task_id;
    let from = followup.from;
    let to = followup.to;
    let revision = followup.revision;
    let open_conditions = followup.open_conditions;
    let attempt = followup.attempt;
    let queued_at = followup.queued_at;
    let _lock = match wefton_state_ports::store::project_lock::ProjectLock::acquire(store, project)
    {
        Ok(lock) => Some(lock),
        Err(error) if error.code == wefton_foundation::core_error::ErrorCode::Unsupported => None,
        Err(error) => return Err(error),
    };
    let message_id = followup_message_id(task_id, revision);
    if store.get("messages", &message_id)?.is_some() {
        return Ok(None);
    }
    let mut fields = BTreeMap::new();
    fields.insert("schema_version".into(), s("1.0"));
    fields.insert("message_id".into(), s(&message_id));
    fields.insert("project_id".into(), s(project));
    fields.insert("from".into(), s(from));
    fields.insert("to".into(), s(to));
    let task =
        store
            .get("tasks", task_id)?
            .ok_or_else(|| wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::NotFound,
                message: format!("task {task_id} is gone; follow-up dropped"),
                details: BTreeMap::new(),
            })?;
    if task.fields.get("assignee") != Some(&s(to)) {
        return Err(super::super::owner_fenced());
    }
    fields.insert("type".into(), s("TASK_ASSIGN"));
    // With no condition on record, what the worker itself said is open.
    let own_open;
    let open_conditions = if open_conditions.is_empty() {
        own_open = reported_open(&task.fields);
        &own_open[..]
    } else {
        open_conditions
    };
    fields.insert(
        "body".into(),
        JsonValue::Object(followup_body(task_id, revision, open_conditions, attempt)),
    );
    fields.insert("idempotency_key".into(), s(&message_id));
    fields.insert("task_id".into(), s(task_id));
    fields.insert("thread_id".into(), s(&message_id));
    fields.insert("correlation_id".into(), s(&message_id));
    fields.insert("priority".into(), s("normal"));
    fields.insert("response_required".into(), JsonValue::Bool(false));
    fields.insert("contextPolicy".into(), JsonValue::Null);
    let (seq, counter) = crate::msg_send::next_message_sequence(store, project)?;
    crate::msg_send::reserve_message_sequence(store, project, counter.as_ref(), seq)?;
    fields.insert("seq".into(), u(seq));
    fields.insert("delivery_state".into(), s("QUEUED"));
    fields.insert("queued_at".into(), s(queued_at));
    fields.insert("outcome".into(), JsonValue::Null);
    crate::task_message::stamp(store, &mut fields)?;
    let row = match store.insert(
        "messages",
        &InsertRecord {
            id: message_id.clone(),
            fields,
        },
    ) {
        Ok(row) => row,
        Err(error) if error.code == wefton_foundation::core_error::ErrorCode::Conflict => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let version = task.version;
    let mut guard = read(&task.fields);
    guard.continued_from_revision = Some(revision);
    guard.followup_attempts = guard.followup_attempts.max(attempt);
    let encoded = encode(&guard);
    store.update("tasks", task_id, Some(version), &mut |current| {
        current.fields.insert(FIELD.into(), encoded.clone());
        Ok(Some(current.clone()))
    })?;
    Ok(Some(row.value.id))
}

/// Whether a stored message body is a loop-guard follow-up.
pub fn is_followup_body(body: &BTreeMap<String, JsonValue>) -> bool {
    matches!(body.get("kind"), Some(JsonValue::String(kind)) if kind == FOLLOWUP_KIND)
}

/// Follow-up body sending the worker back for the still-open conditions.
/// Carries EN + zh-TW text and the stable kind as its reason code.
pub fn followup_body(
    task_id: &str,
    revision: u64,
    open_conditions: &[String],
    attempt: u32,
) -> BTreeMap<String, JsonValue> {
    let held = wefton_foundation::redact::held_value_registry();
    let conditions = open_conditions
        .iter()
        .map(|item| {
            wefton_contracts::outside_text::OutsideText::new(item).plain_for_person(
                &held,
                wefton_contracts::outside_text::PersonStyle::OneLine,
                usize::MAX,
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    let text = format!(
        "Loop-guard follow-up {attempt} for task {task_id} (report revision {revision}). Still open: {conditions}. Finish the remaining work and report again. / 迴路守衛第 {attempt} 次接續任務 {task_id}（報告版本 {revision}）。尚未完成：{conditions}。請完成剩餘工作後再次回報。"
    );
    [
        ("kind".into(), s(FOLLOWUP_KIND)),
        ("taskId".into(), s(task_id)),
        (
            "reportRevision".into(),
            JsonValue::Number(JsonNumber::Unsigned(revision)),
        ),
        ("attempt".into(), u(u64::from(attempt))),
        ("text".into(), s(&text)),
    ]
    .into()
}

/// Leader-inbox notice for a parked task. EN + zh-TW text, stable reason.
pub fn park_notice(task_id: &str, reason: &str, hops_used: u32, hops_max: u32) -> (String, String) {
    let id = format!("loopguard:{task_id}:{reason}");
    let text = if reason == REASON_HOP_LIMIT {
        format!(
            "{reason}: Task {task_id} reached its turn budget ({hops_used}/{hops_max}); automatic turns stopped. As project leader, decide what happens next (split, re-scope, or close). / {reason}：任務 {task_id} 已用完回合預算（{hops_used}/{hops_max}），自動回合已停止。請以專案負責人身分決定後續（拆分、縮小範圍或關閉）。"
        )
    } else {
        format!(
            "{reason}: Task {task_id} made no progress for two turns and is parked as STALLED ({hops_used}/{hops_max} turns used). As project leader, decide what happens next (split, re-scope, or close). / {reason}：任務 {task_id} 連續兩回合沒有進展，已停為 STALLED（已用 {hops_used}/{hops_max} 回合）。請以專案負責人身分決定後續（拆分、縮小範圍或關閉）。"
        )
    };
    (id, text)
}

/// Longest text one follow-up repeats from the worker's report.
const OPEN_MAX_CHARS: usize = 1_500;

/// The `NOT DONE` and `BLOCKERS` parts of the newest reply on the task.
fn reported_open(task: &BTreeMap<String, JsonValue>) -> Vec<String> {
    let reply = match task.get("workerTurnReplies") {
        Some(JsonValue::Array(replies)) => match replies.last() {
            Some(JsonValue::Object(entry)) => match entry.get("reply") {
                Some(JsonValue::String(reply)) => reply.as_str(),
                _ => "",
            },
            _ => "",
        },
        _ => "",
    };
    let open = open_parts(reply);
    if open.is_empty() {
        vec!["what the task's acceptance still asks for / 任務驗收條件中尚未達成的部分".into()]
    } else {
        open
    }
}

/// Each open part as its heading line and the lines that belong to it.
fn open_parts(reply: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut inside = false;
    let mut length = 0;
    let scan = wefton_contracts::directive_lines::fence_scan_of(reply);
    for (idx, line) in reply.lines().enumerate() {
        let trimmed = line.trim();
        if scan.hidden[idx] || trimmed.starts_with('>') {
            inside = false;
            continue;
        }
        let field = crate::task_lifecycle::report_field(trimmed);
        let opens = field.is_some_and(|(head, _)| {
            ["NOT DONE", "BLOCKER", "BLOCKERS"]
                .iter()
                .any(|name| head.eq_ignore_ascii_case(name))
        });
        let belongs = inside
            && (line.starts_with([' ', '\t']) || trimmed.starts_with(['-', '*']))
            && !trimmed.is_empty();
        if !opens && !belongs {
            inside = false;
            continue;
        }
        inside = true;
        // "NOT DONE: none" leaves nothing open.
        let rest = field.map_or("", |(_, value)| {
            crate::task_lifecycle::worker_reply::typography(value)
        });
        if opens
            && matches!(
                rest.to_ascii_lowercase().trim_end_matches('.'),
                "none" | "-"
            )
        {
            inside = false;
            continue;
        }
        length += trimmed.chars().count();
        if length > OPEN_MAX_CHARS {
            break;
        }
        match parts.last_mut() {
            Some(part) if !opens => {
                part.push(' ');
                part.push_str(trimmed);
            }
            _ => parts.push(trimmed.to_string()),
        }
    }
    parts
}

#[cfg(test)]
mod open_tests {
    use super::open_parts;

    #[test]
    fn open_parts_are_the_not_done_and_blocker_sections() {
        assert_eq!(
            open_parts("**Not done:** docs\nBlockers - none\n```\nBLOCKER: example\n```"),
            ["**Not done:** docs"]
        );
        assert_eq!(open_parts("### Not done\n- docs"), ["### Not done - docs"]);
        let reply = "DONE: a\nNOT DONE:\n- run the suite\n- docs\nCHECK x: exit 0\nBLOCKERS: no key\nBLOCKER: none\nTASK_REPORT t: PARTIAL x";
        assert_eq!(
            open_parts(reply),
            ["NOT DONE: - run the suite - docs", "BLOCKERS: no key"]
        );
    }
}
