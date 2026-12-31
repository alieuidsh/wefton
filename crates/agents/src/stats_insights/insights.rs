use super::{
    AGENTS, PROJECTS, TASKS, belongs_to, error, read_audit, stored_field, stored_number,
    usage_error,
};
use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{StatePorts, StoredRecord};

pub(super) fn assert_insights_actor(
    service: &crate::stats_insights::StatsInsights,
    actor: &str,
    project_id: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if actor.trim().is_empty() {
        return Err(error(ErrorCode::InvalidInput, "actor is required"));
    }
    if project_id.trim().is_empty() {
        return Err(error(ErrorCode::InvalidInput, "project id is required"));
    }
    if let Some(name) = actor.strip_prefix("human:")
        && !name.trim().is_empty()
    {
        return Ok(());
    }
    let _ = service;
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("insights_actor_refused".to_string()),
    );
    Err(WeftonError {
        code: ErrorCode::Forbidden,
        message: "insights_actor_refused".to_string(),
        details,
    })
}

pub(super) fn parse_group_by(
    value: &str,
) -> Result<Vec<crate::orch_insights::InsightsGroupBy>, wefton_foundation::core_error::WeftonError>
{
    let mut groups = Vec::new();
    for token in value.split(',') {
        let group = match token.trim() {
            "" => continue,
            "runtime" => crate::orch_insights::InsightsGroupBy::Runtime,
            "model" => crate::orch_insights::InsightsGroupBy::Model,
            "effort" => crate::orch_insights::InsightsGroupBy::Effort,
            _ => {
                return Err(error(ErrorCode::InvalidInput, "invalid --group-by value"));
            }
        };
        if !groups.contains(&group) {
            groups.push(group);
        }
    }
    if groups.is_empty() {
        groups.push(crate::orch_insights::InsightsGroupBy::Runtime);
        groups.push(crate::orch_insights::InsightsGroupBy::Model);
    }
    Ok(groups)
}

pub(super) fn parse_min_sample(
    value: &str,
) -> Result<u64, wefton_foundation::core_error::WeftonError> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(0);
    }
    if let Ok(parsed) = trimmed.parse::<f64>() {
        if parsed < 0.0 {
            return Err(error(ErrorCode::InvalidInput, "negative --min-sample"));
        }
        if parsed.is_finite() && parsed.fract() == 0.0 && parsed < u64::MAX as f64 {
            return Ok(parsed as u64);
        }
    }
    Err(usage_error(
        "invalid --min-sample value",
        "invalid_min_sample",
    ))
}

fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        (sorted[mid - 1] + sorted[mid]) / 2.0
    }
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.iter().sum::<f64>() / values.len() as f64
}

struct GroupAcc {
    assigned: u64,
    done: u64,
    cancelled_failed: u64,
    turns: Vec<f64>,
    durations: Vec<f64>,
    holds: u64,
    blockers: u64,
    reviewed: u64,
    passed_first: u64,
    rework: Vec<f64>,
}

impl GroupAcc {
    fn new() -> Self {
        Self {
            assigned: 0,
            done: 0,
            cancelled_failed: 0,
            turns: Vec::new(),
            durations: Vec::new(),
            holds: 0,
            blockers: 0,
            reviewed: 0,
            passed_first: 0,
            rework: Vec::new(),
        }
    }
}

fn dimension_value(
    task: &StoredRecord,
    agent: Option<&StoredRecord>,
    dimension: &crate::orch_insights::InsightsGroupBy,
) -> String {
    let from_agent = |keys: &[&str]| agent.and_then(|record| stored_field(record, keys));
    match dimension {
        crate::orch_insights::InsightsGroupBy::Runtime => {
            stored_field(task, &["runtime", "runtime_plugin_id", "runtimePluginId"])
                .or_else(|| from_agent(&["runtime_plugin_id", "runtimePluginId", "runtime"]))
                .unwrap_or("(unknown)")
                .to_string()
        }
        crate::orch_insights::InsightsGroupBy::Model => {
            stored_field(task, &["model_id", "modelId", "model"])
                .or_else(|| from_agent(&["model_id", "modelId", "model"]))
                .unwrap_or("(none)")
                .to_string()
        }
        crate::orch_insights::InsightsGroupBy::Effort => stored_field(task, &["effort"])
            .or_else(|| from_agent(&["effort"]))
            .unwrap_or("(none)")
            .to_string(),
    }
}

fn group_key(
    task: &StoredRecord,
    agent: Option<&StoredRecord>,
    group_by: &[crate::orch_insights::InsightsGroupBy],
) -> Vec<(String, String)> {
    group_by
        .iter()
        .map(|dimension| {
            let name = match dimension {
                crate::orch_insights::InsightsGroupBy::Runtime => "runtime",
                crate::orch_insights::InsightsGroupBy::Model => "model",
                crate::orch_insights::InsightsGroupBy::Effort => "effort",
            };
            (name.to_string(), dimension_value(task, agent, dimension))
        })
        .collect()
}

pub(super) fn insights_for(
    service: &crate::stats_insights::StatsInsights,
    request: &crate::orch_insights::InsightsRequest,
) -> Result<crate::orch_insights::InsightsReport, wefton_foundation::core_error::WeftonError> {
    let state: &dyn StatePorts = &*service._state;
    if request.actor.trim().is_empty() {
        return Err(error(ErrorCode::InvalidInput, "actor is required"));
    }
    if request.project_id.trim().is_empty() {
        return Err(error(ErrorCode::InvalidInput, "project id is required"));
    }
    let store = state.store();
    if store.get(PROJECTS, &request.project_id)?.is_none() {
        return Err(error(ErrorCode::NotFound, "project not found"));
    }
    assert_insights_actor(service, &request.actor, &request.project_id)?;
    if request
        .since
        .as_deref()
        .is_some_and(|value| !value.is_empty())
        && since_cutoff_seconds(request).is_none()
    {
        return Err(error(ErrorCode::InvalidInput, "invalid --since format"));
    }
    let tasks = store.list(TASKS, &|task| belongs_to(task, &request.project_id))?;
    let agents = store.list(AGENTS, &|agent| belongs_to(agent, &request.project_id))?;
    let events = read_audit(state)?;

    let mut agent_by_id: BTreeMap<String, &StoredRecord> = BTreeMap::new();
    for agent in &agents {
        agent_by_id.insert(agent.id.clone(), agent);
    }

    let since_cutoff = since_cutoff_seconds(request);
    let mut turns_by_agent: BTreeMap<String, Vec<Option<i64>>> = BTreeMap::new();
    let mut turns_by_task: BTreeMap<String, u64> = BTreeMap::new();
    for event in &events {
        if !event_in_project(event, &request.project_id) {
            continue;
        }
        if event_before_since(event, &request.since, since_cutoff) {
            continue;
        }
        if stored_field(event, &["action"]).unwrap_or("") == "session.turn" {
            let agent_id = stored_field(event, &["agentId", "agent_id"]).unwrap_or("");
            let ts = event_time_seconds(event);
            turns_by_agent
                .entry(agent_id.to_string())
                .or_default()
                .push(ts);
            if let Some(task_id) = stored_field(event, &["taskId", "task_id"]) {
                *turns_by_task.entry(task_id.to_string()).or_insert(0) += 1;
            }
        }
    }

    let mut groups: BTreeMap<Vec<(String, String)>, GroupAcc> = BTreeMap::new();
    let mut key_by_task: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    for task in &tasks {
        if !belongs_to(task, &request.project_id) {
            continue;
        }
        if let Some(cutoff) = since_cutoff
            && stored_time_seconds(
                task,
                &["createdAt", "created_at", "updatedAt", "updated_at"],
            )
            .is_none_or(|task_time| task_time < cutoff)
        {
            continue;
        }
        let agent_id = stored_field(task, &["agent_id", "agentId", "assignee"]).unwrap_or("");
        let key = group_key(task, agent_by_id.get(agent_id).copied(), &request.group_by);
        let state = stored_field(task, &["state", "status"])
            .unwrap_or("")
            .to_ascii_uppercase();
        let acc = groups.entry(key.clone()).or_insert_with(GroupAcc::new);
        acc.assigned += 1;
        if state == "DONE" || state == "COMPLETED" {
            acc.done += 1;
        }
        if state == "CANCELLED" || state == "FAILED" {
            acc.cancelled_failed += 1;
        }
        if let Some(turns) = stored_number(task, &["turns"]) {
            acc.turns.push(turns);
        } else if let Some(turns) = turns_by_task.get(task.id.as_str()) {
            acc.turns.push(*turns as f64);
        } else if let Some(window) = turns_by_agent.get(agent_id) {
            let created = stored_time_seconds(task, &["createdAt", "created_at"]);
            let updated = stored_time_seconds(task, &["updatedAt", "updated_at"]);
            let in_window = window
                .iter()
                .filter(|ts| match (created, updated, ts) {
                    (Some(start), Some(end), Some(moment)) => *moment >= start && *moment <= end,
                    (Some(start), None, Some(moment)) => *moment >= start,
                    (None, Some(end), Some(moment)) => *moment <= end,
                    _ => false,
                })
                .count();
            if in_window > 0 {
                acc.turns.push(in_window as f64);
            }
        }
        if matches!(state.as_str(), "REPORTED" | "DONE" | "CANCELLED" | "FAILED") {
            if let Some(duration) = stored_number(task, &["duration_seconds", "durationSeconds"]) {
                acc.durations.push(duration);
            } else if let (Some(start), Some(end)) = (
                stored_time_seconds(task, &["createdAt", "created_at"]),
                stored_time_seconds(task, &["updatedAt", "updated_at"]),
            ) && end >= start
                && let Some(span) = end.checked_sub(start)
            {
                acc.durations.push(span as f64);
            }
        }
        key_by_task.insert(task.id.clone(), key);
    }

    let mut reviews: BTreeMap<String, (Option<String>, u64)> = BTreeMap::new();
    for event in &events {
        if !event_in_project(event, &request.project_id) {
            continue;
        }
        if event_before_since(event, &request.since, since_cutoff) {
            continue;
        }
        let action = stored_field(event, &["action"]).unwrap_or("");
        if action == "task.review" {
            if let Some(task_id) = stored_field(event, &["taskId", "task_id"])
                && key_by_task.contains_key(task_id)
            {
                let verdict = stored_field(event, &["verdict"]).unwrap_or("");
                let review = reviews.entry(task_id.to_string()).or_insert((None, 0));
                if review.0.is_none() {
                    review.0 = Some(verdict.to_string());
                }
                if verdict == "FAIL" {
                    review.1 += 1;
                }
            }
            continue;
        }
        let is_hold = action == "budget.exhausted" || action == "budget.held";
        if !is_hold {
            continue;
        }
        let agent_id = stored_field(event, &["agentId", "agent_id"]).unwrap_or("");
        let agent = agent_by_id.get(agent_id).copied();
        let key = match agent {
            Some(record) => group_key(record, Some(record), &request.group_by),
            None => group_by_key_only(&request.group_by),
        };
        let acc = groups.entry(key).or_insert_with(GroupAcc::new);
        if is_hold {
            acc.holds += 1;
        }
    }

    for task in &tasks {
        let Some(key) = key_by_task.get(&task.id) else {
            continue;
        };
        let review = reviews.get(&task.id);
        let rounds = stored_number(
            task,
            &[
                "reworkRound",
                "rework_round",
                "rework_rounds",
                "reworkRounds",
            ],
        )
        .unwrap_or(review.map_or(0.0, |item| item.1 as f64));
        let task_reviews = match task.fields.get("reviews") {
            Some(JsonValue::Array(items)) => items.len() as u64,
            Some(JsonValue::Number(JsonNumber::Unsigned(count))) => *count,
            Some(JsonValue::Number(JsonNumber::Signed(count))) => (*count).max(0) as u64,
            _ => 0,
        };
        let acc = groups.entry(key.clone()).or_insert_with(GroupAcc::new);
        if review.is_some() || task_reviews > 0 || rounds > 0.0 {
            acc.rework.push(rounds);
            acc.reviewed += 1;
            let first_verdict = match review {
                Some(item) => item.0.as_deref(),
                None => match task.fields.get("reviews") {
                    Some(JsonValue::Array(items)) => items.first().and_then(|item| match item {
                        JsonValue::Object(fields) => match fields.get("verdict") {
                            Some(JsonValue::String(value)) => Some(value.as_str()),
                            _ => None,
                        },
                        _ => None,
                    }),
                    _ => None,
                },
            };
            if rounds == 0.0 && first_verdict == Some("PASS") {
                acc.passed_first += 1;
            }
        }
    }

    let messages = store.list("messages", &|message| {
        belongs_to(message, &request.project_id)
    })?;
    for message in messages {
        if stored_field(&message, &["type", "message_type"]) != Some("BLOCKER") {
            continue;
        }
        if let Some(cutoff) = since_cutoff
            && let Some(moment) = stored_time_seconds(&message, &["ts", "createdAt", "created_at"])
            && moment < cutoff
        {
            continue;
        }
        let agent_id = stored_field(&message, &["from", "agentId", "agent_id"]).unwrap_or("");
        let agent = agent_by_id.get(agent_id).copied();
        let key = match agent {
            Some(record) => group_key(record, Some(record), &request.group_by),
            None => group_by_key_only(&request.group_by),
        };
        groups.entry(key).or_insert_with(GroupAcc::new).blockers += 1;
    }

    let mut report_groups = Vec::new();
    for (key, acc) in groups {
        let mut group = BTreeMap::new();
        for (name, value) in &key {
            group.insert(name.clone(), value.clone());
        }
        let review_rate = if acc.reviewed > 0 {
            Some((acc.passed_first as f64 / acc.reviewed as f64 * 10000.0).round() / 100.0)
        } else {
            None
        };
        let mut notes = Vec::new();
        if acc.reviewed == 0 {
            notes.push("review data absent".to_string());
        }
        if acc.turns.is_empty() {
            notes.push("no turn evidence for this group".to_string());
        }
        if acc.durations.is_empty() {
            notes.push("no duration evidence for this group".to_string());
        }
        report_groups.push(crate::orch_insights::InsightsGroup {
            group,
            tasks_assigned: acc.assigned,
            tasks_done: acc.done,
            tasks_cancelled_failed: acc.cancelled_failed,
            passed_first_review: acc.passed_first,
            reviewed_tasks: acc.reviewed,
            first_pass_review_rate: review_rate,
            avg_rework_rounds: if acc.rework.is_empty() {
                None
            } else {
                Some(mean(&acc.rework))
            },
            avg_turns_per_task: if acc.turns.is_empty() {
                None
            } else {
                Some(mean(&acc.turns))
            },
            median_turns_per_task: if acc.turns.is_empty() {
                None
            } else {
                Some(median(&acc.turns))
            },
            median_duration_seconds: if acc.durations.is_empty() {
                None
            } else {
                Some(median(&acc.durations))
            },
            budget_holds: acc.holds,
            blocker_messages: acc.blockers,
            small_sample: acc.assigned < request.min_sample,
            notes,
        });
    }
    Ok(crate::orch_insights::InsightsReport {
        project_id: request.project_id.clone(),
        since: request.since.clone().filter(|value| !value.is_empty()),
        group_by: request.group_by.clone(),
        min_sample: request.min_sample,
        groups: report_groups,
    })
}

fn event_in_project(event: &StoredRecord, project_id: &str) -> bool {
    stored_field(event, &["projectId", "project_id"]) == Some(project_id)
        || stored_field(event, &["scope"]).and_then(|scope| scope.strip_prefix("project:"))
            == Some(project_id)
}

fn system_now_seconds(request: &crate::orch_insights::InsightsRequest) -> i64 {
    request
        .now
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

fn parse_time_seconds(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(parsed) = trimmed.parse::<i64>() {
        return Some(parsed);
    }
    if let Ok(parsed) = trimmed.parse::<f64>() {
        return Some(parsed as i64);
    }
    let date = trimmed.split('T').next().unwrap_or(trimmed);
    let parts: Vec<&str> = date.split('-').collect();
    if parts.len() != 3 {
        return None;
    }
    let year: i64 = parts[0].parse().ok()?;
    let month: i64 = parts[1].parse().ok()?;
    let day: i64 = parts[2].parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let (hour, minute, second) = if let Some(time) = trimmed.split('T').nth(1) {
        let time = time.trim().trim_end_matches('Z');
        let fields: Vec<&str> = time.split(':').collect();
        if fields.len() < 2 {
            return None;
        }
        let hour: i64 = fields[0].parse().ok()?;
        let minute: i64 = fields[1].parse().ok()?;
        let second: i64 = if fields.len() > 2 {
            fields[2].split('.').next().unwrap_or("0").parse().ok()?
        } else {
            0
        };
        (hour, minute, second)
    } else {
        (0, 0, 0)
    };
    if hour > 23 || minute > 59 || second > 59 || hour < 0 || minute < 0 || second < 0 {
        return None;
    }
    let adjusted_year = if month <= 2 {
        year.checked_sub(1)?
    } else {
        year
    };
    let era = if adjusted_year >= 0 {
        adjusted_year
    } else {
        adjusted_year.checked_sub(399)?
    } / 400;
    let year_of_era = adjusted_year.checked_sub(era.checked_mul(400)?)?;
    let month_shift = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_shift + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era
        .checked_mul(146097)?
        .checked_add(day_of_era)?
        .checked_sub(719468)?;
    days.checked_mul(86400)?
        .checked_add(hour.checked_mul(3600)?)?
        .checked_add(minute.checked_mul(60)?)?
        .checked_add(second)
}

fn stored_time_seconds(record: &StoredRecord, keys: &[&str]) -> Option<i64> {
    for key in keys {
        match record.fields.get(*key) {
            Some(JsonValue::Number(JsonNumber::Signed(value))) => return Some(*value),
            Some(JsonValue::Number(JsonNumber::Unsigned(value))) => return Some(*value as i64),
            Some(JsonValue::Number(JsonNumber::Float(value))) => return Some(*value as i64),
            Some(JsonValue::String(text)) => {
                if let Some(seconds) = parse_time_seconds(text) {
                    return Some(seconds);
                }
            }
            _ => {}
        }
    }
    if let Some(JsonValue::Object(data)) = record.fields.get("data") {
        for key in keys {
            match data.get(*key) {
                Some(JsonValue::Number(JsonNumber::Signed(value))) => return Some(*value),
                Some(JsonValue::Number(JsonNumber::Unsigned(value))) => return Some(*value as i64),
                Some(JsonValue::Number(JsonNumber::Float(value))) => return Some(*value as i64),
                Some(JsonValue::String(text)) => {
                    if let Some(seconds) = parse_time_seconds(text) {
                        return Some(seconds);
                    }
                }
                _ => {}
            }
        }
    }
    None
}

fn event_time_seconds(event: &StoredRecord) -> Option<i64> {
    stored_time_seconds(
        event,
        &["ts", "startedAt", "started_at", "createdAt", "created_at"],
    )
}

fn since_cutoff_seconds(request: &crate::orch_insights::InsightsRequest) -> Option<i64> {
    let since = request.since.as_ref()?;
    let trimmed = since.trim();
    if let Some(days) = trimmed
        .strip_suffix('d')
        .or_else(|| trimmed.strip_suffix('D'))
        && !days.is_empty()
        && days.bytes().all(|digit| digit.is_ascii_digit())
        && let Ok(count) = days.parse::<i64>()
    {
        return count
            .checked_mul(86400)
            .and_then(|span| system_now_seconds(request).checked_sub(span));
    }
    parse_time_seconds(trimmed)
}

fn event_before_since(event: &StoredRecord, since: &Option<String>, cutoff: Option<i64>) -> bool {
    let Some(since) = since else {
        return false;
    };
    if let (Some(cutoff), Some(ts)) = (cutoff, event_time_seconds(event)) {
        return ts < cutoff;
    }
    stored_field(event, &["ts", "startedAt", "started_at"]).is_some_and(|ts| ts < since.as_str())
}

fn group_by_key_only(group_by: &[crate::orch_insights::InsightsGroupBy]) -> Vec<(String, String)> {
    group_by
        .iter()
        .map(|dimension| {
            let name = match dimension {
                crate::orch_insights::InsightsGroupBy::Runtime => "runtime",
                crate::orch_insights::InsightsGroupBy::Model => "model",
                crate::orch_insights::InsightsGroupBy::Effort => "effort",
            };
            (
                name.to_string(),
                match dimension {
                    crate::orch_insights::InsightsGroupBy::Model => "(none)",
                    crate::orch_insights::InsightsGroupBy::Runtime => "(unknown)",
                    _ => "(none)",
                }
                .to_string(),
            )
        })
        .collect()
}
