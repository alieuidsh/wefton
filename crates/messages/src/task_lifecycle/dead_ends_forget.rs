use super::*;

const MAX_FORGOTTEN_ENTRIES: usize = 1000;
const MAX_FORGET_TEXT_CHARS: usize = 20_000;

pub(super) fn dead_end_fingerprint(text: &str) -> String {
    sha256_hex(text.trim().as_bytes())
}

fn forgotten_fingerprints(
    fields: &BTreeMap<String, JsonValue>,
) -> std::collections::BTreeSet<String> {
    match fields.get("deadEndsForgotten") {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                JsonValue::String(text) => Some(text.clone()),
                _ => None,
            })
            .collect(),
        _ => std::collections::BTreeSet::new(),
    }
}

fn sourced_lines(
    fields: &BTreeMap<String, JsonValue>,
    task_id: &str,
) -> Vec<(String, String, &'static str)> {
    let mut lines = Vec::new();
    if let Some(JsonValue::String(findings)) = fields.get("lastReworkFindings") {
        let round = num_field(fields, "reworkRound", 0);
        let source = format!("review:{task_id}:{round}");
        for line in findings.split('\n') {
            let line = line.trim();
            if !line.is_empty() {
                lines.push((line.to_string(), source.clone(), "reviewed"));
            }
        }
    }
    let mut reports = Vec::new();
    if let Some(JsonValue::String(summary)) = fields.get("summary") {
        reports.push(summary);
    }
    if let Some(JsonValue::Object(partial)) = fields.get("partialReport")
        && let Some(JsonValue::String(summary)) = partial.get("summary")
    {
        reports.push(summary);
    }
    let source = format!("report:{task_id}");
    for report in reports {
        let scan = wefton_contracts::directive_lines::fence_scan_of(report);
        for (idx, line) in report.split('\n').enumerate() {
            let line = line.trim();
            if !scan.hidden[idx]
                && report_field(line).is_some_and(|(head, _)| {
                    head.eq_ignore_ascii_case("NOT DONE") || head.eq_ignore_ascii_case("BLOCKERS")
                })
            {
                lines.push((line.to_string(), source.clone(), "unverified"));
            }
        }
    }
    lines
}

pub(super) fn sourced_entries(
    fields: &BTreeMap<String, JsonValue>,
    task_id: &str,
    producer: &str,
) -> Vec<JsonValue> {
    let forgotten = forgotten_fingerprints(fields);
    let held = wefton_foundation::redact::held_value_registry();
    sourced_lines(fields, task_id)
        .into_iter()
        .filter_map(|(raw, source, state)| {
            let text = wefton_foundation::redact::scrub_secrets(&raw, &held);
            let text = text.trim().to_string();
            if text.is_empty()
                || forgotten.contains(&dead_end_fingerprint(&raw))
                || forgotten.contains(&dead_end_fingerprint(&text))
            {
                return None;
            }
            Some(JsonValue::Object(BTreeMap::from([
                (
                    "producerAgentId".to_string(),
                    JsonValue::String(producer.to_string()),
                ),
                ("source".to_string(), JsonValue::String(source)),
                ("state".to_string(), JsonValue::String(state.to_string())),
                ("text".to_string(), JsonValue::String(text)),
            ])))
        })
        .collect()
}

fn entry_text(entry: &JsonValue) -> Option<&str> {
    match entry {
        JsonValue::Object(map) => match map.get("text") {
            Some(JsonValue::String(text)) => Some(text),
            _ => None,
        },
        _ => None,
    }
}

pub(super) fn forget_dead_end(
    tasks: &TaskLifecycle,
    task_id: &str,
    request: &DeadEndForgetRequest,
    attempt: &mut wefton_state_ports::store::WriteAttempt,
) -> Result<TaskRecord, WeftonError> {
    if request.actor.trim().is_empty() {
        return Err(invalid("actor must be a non-empty string"));
    }
    let target_text = match (&request.text, request.index) {
        (Some(text), None) => {
            let text = text.trim();
            if text.is_empty() || text.chars().count() > MAX_FORGET_TEXT_CHARS {
                return Err(invalid("dead-end text must be a non-empty string"));
            }
            Some(text.to_string())
        }
        (None, Some(_)) => None,
        _ => {
            return Err(invalid(
                "exactly one of dead-end text or index must be given",
            ));
        }
    };
    let project_id = decode_record(&load_stored(tasks, task_id)?)?.project_id;
    let _lock = flow::project_lock(tasks, &project_id)?;
    let stored = load_stored(tasks, task_id)?;
    let task = decode_record(&stored)?;
    require_leader_or_human(
        tasks,
        &task.project_id,
        &request.actor,
        "task.dead_end_forget",
    )?;
    let mut entries: Vec<JsonValue> = match stored.fields.get("deadEnds") {
        Some(JsonValue::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    let position = match (target_text.as_deref(), request.index) {
        (Some(text), _) => entries
            .iter()
            .position(|entry| entry_text(entry) == Some(text)),
        (None, Some(index)) => usize::try_from(index)
            .ok()
            .filter(|index| *index < entries.len()),
        _ => None,
    };
    let Some(position) = position else {
        return Err(refuse_detail(
            ErrorCode::NotFound,
            "dead-end entry not found".to_string(),
            "taskId",
            JsonValue::String(task_id.to_string()),
        ));
    };
    let removed = entries.remove(position);
    let removed_text = entry_text(&removed).unwrap_or_default().to_string();
    let fingerprint = dead_end_fingerprint(&removed_text);
    let mut forgotten: Vec<JsonValue> = match stored.fields.get("deadEndsForgotten") {
        Some(JsonValue::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    if !forgotten
        .iter()
        .any(|item| *item == JsonValue::String(fingerprint.clone()))
    {
        if forgotten.len() >= MAX_FORGOTTEN_ENTRIES {
            return Err(refuse(
                ErrorCode::LimitExceeded,
                "forgotten dead-end list is full".to_string(),
            ));
        }
        forgotten.push(JsonValue::String(fingerprint.clone()));
    }
    let mut patch = BTreeMap::new();
    put(&mut patch, "deadEnds", JsonValue::Array(entries));
    put(&mut patch, "deadEndsForgotten", JsonValue::Array(forgotten));
    put(
        &mut patch,
        "updatedAt",
        JsonValue::String(
            task_time::format_time(tasks._clock.now())
                .ok_or_else(|| invalid("clock time is out of range"))?,
        ),
    );
    let written = attempt.write(patch_stored(tasks, task_id, stored.version, patch))?;
    let result = decode_record(&written)?;
    let mut data = BTreeMap::from([
        ("fingerprint".to_string(), JsonValue::String(fingerprint)),
        (
            "index".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(position as u64)),
        ),
    ]);
    if let JsonValue::Object(map) = &removed
        && let Some(JsonValue::String(source)) = map.get("source")
    {
        data.insert("source".to_string(), JsonValue::String(source.clone()));
    }
    flow::audit_task_details(
        tasks,
        &request.actor,
        "task.dead_end_forget",
        &result,
        &JsonValue::Object(data),
    )?;
    Ok(result)
}
