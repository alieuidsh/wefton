use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::UNIX_EPOCH;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsightsGroupBy {
    Runtime,
    Model,
    Effort,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsightsRequest {
    pub project_id: String,
    pub actor: String,
    pub since: Option<String>,
    pub group_by: Vec<crate::orch_insights::InsightsGroupBy>,
    pub min_sample: u64,
    pub now: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InsightsGroup {
    pub group: std::collections::BTreeMap<String, String>,
    pub tasks_assigned: u64,
    pub tasks_done: u64,
    pub tasks_cancelled_failed: u64,
    pub passed_first_review: u64,
    pub reviewed_tasks: u64,
    pub first_pass_review_rate: Option<f64>,
    pub avg_rework_rounds: Option<f64>,
    pub avg_turns_per_task: Option<f64>,
    pub median_turns_per_task: Option<f64>,
    pub median_duration_seconds: Option<f64>,
    pub budget_holds: u64,
    pub blocker_messages: u64,
    pub small_sample: bool,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InsightsReport {
    pub project_id: String,
    pub since: Option<String>,
    pub group_by: Vec<crate::orch_insights::InsightsGroupBy>,
    pub min_sample: u64,
    pub groups: Vec<crate::orch_insights::InsightsGroup>,
}

pub fn compute_median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let sorted = js_sorted(values);
    let mid = sorted.len() / 2;
    if sorted.len() % 2 == 1 {
        sorted[mid]
    } else {
        round2((sorted[mid - 1] + sorted[mid]) / 2.0)
    }
}

fn js_sorted(values: &[f64]) -> Vec<f64> {
    let mut sorted = values.to_vec();
    if !sorted.iter().any(|value| value.is_nan()) {
        sorted.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
        return sorted;
    }
    let len = sorted.len();
    if len < 2 {
        return sorted;
    }
    if len < 64 {
        let descending = sorted[1] < sorted[0];
        let mut run = 2;
        while run < len && (sorted[run] < sorted[run - 1]) == descending {
            run += 1;
        }
        if descending {
            sorted[..run].reverse();
        }
        for start in run..len {
            let pivot = sorted[start];
            let (mut left, mut right) = (0, start);
            while left < right {
                let mid = left + (right - left) / 2;
                if pivot < sorted[mid] {
                    right = mid;
                } else {
                    left = mid + 1;
                }
            }
            sorted.copy_within(left..start, left + 1);
            sorted[left] = pivot;
        }
    } else {
        for index in 1..len {
            let mut cursor = index;
            while cursor > 0 && sorted[cursor] < sorted[cursor - 1] {
                sorted.swap(cursor, cursor - 1);
                cursor -= 1;
            }
        }
    }
    sorted
}

pub fn compute_insights(
    tasks: &[wefton_state_ports::store::StoredRecord],
    agents: &[crate::agent_registry::AgentRecord],
    events: &[wefton_state_ports::audit::AuditRecord],
    request: &crate::orch_insights::InsightsRequest,
) -> Result<crate::orch_insights::InsightsReport, wefton_foundation::core_error::WeftonError> {
    for (value, message) in [
        (request.project_id.as_str(), "projectId is required"),
        (request.actor.as_str(), "actor is required"),
    ] {
        if value.is_empty() {
            return Err(wefton_error(
                ErrorCode::InvalidInput,
                message,
                &BTreeMap::new(),
                &held_value_registry(),
            ));
        }
    }
    let group_by = if request.group_by.is_empty() {
        vec![InsightsGroupBy::Runtime, InsightsGroupBy::Model]
    } else {
        request.group_by.clone()
    };
    let since_ms = parse_since(request.since.as_deref(), request.now)?;
    let agents_by_id: HashMap<&str, &crate::agent_registry::AgentRecord> = agents
        .iter()
        .filter(|agent| agent.project_id == request.project_id)
        .map(|agent| (agent.id.as_str(), agent))
        .collect();
    let (project_tasks, messages) = partition_records(tasks, &request.project_id);
    let project_events: Vec<&wefton_state_ports::audit::AuditRecord> = events
        .iter()
        .filter(|event| event_belongs_to_project(event, &request.project_id))
        .collect();
    let mut project_tasks: Vec<&wefton_state_ports::store::StoredRecord> = project_tasks;
    if let Some(cutoff) = since_ms {
        project_tasks.retain(|task| {
            let key = if task
                .fields
                .get("createdAt")
                .map(|v| !matches!(v, JsonValue::Null))
                .unwrap_or(false)
            {
                "createdAt"
            } else {
                "updatedAt"
            };
            task_time_ms(task, key).is_some_and(|time| time as f64 >= cutoff)
        });
    }

    let mut grouped: BTreeMap<
        String,
        (
            BTreeMap<String, String>,
            Vec<&wefton_state_ports::store::StoredRecord>,
        ),
    > = BTreeMap::new();
    for task in &project_tasks {
        let dims = agent_dims(task, &agents_by_id);
        let key = group_key(&group_by, &dims);
        let entry = grouped
            .entry(key)
            .or_insert_with(|| (group_slice(&group_by, &dims), Vec::new()));
        entry.1.push(task);
    }
    let mut groups: Vec<(
        BTreeMap<String, String>,
        Vec<&wefton_state_ports::store::StoredRecord>,
    )> = grouped.into_values().collect();
    groups.sort_by_key(|left| group_sort_key(&left.0));

    let result_groups = groups
        .into_iter()
        .map(|(descriptor, bucket)| {
            build_group(
                &descriptor,
                &bucket,
                &project_events,
                &messages,
                request.min_sample,
            )
        })
        .collect::<Result<Vec<_>, _>>()?;

    Ok(InsightsReport {
        project_id: request.project_id.clone(),
        since: request.since.clone(),
        group_by,
        min_sample: request.min_sample,
        groups: result_groups,
    })
}

pub fn format_insights_text(report: &crate::orch_insights::InsightsReport) -> String {
    let dims = report
        .group_by
        .iter()
        .map(dimension_name)
        .collect::<Vec<_>>()
        .join(",");
    let mut lines = vec![
        format!(
            "Project: {} (since: {}, group-by: {dims}, min-sample: {})",
            report.project_id,
            report.since.as_deref().unwrap_or("all"),
            report.min_sample
        ),
        String::new(),
    ];
    if report.groups.is_empty() {
        lines.push("No tasks found matching the criteria.".to_string());
        return format!("{}\n", lines.join("\n"));
    }

    let headers = [
        "Group",
        "Assigned",
        "DONE",
        "Canc/Fail",
        "1st Pass",
        "Avg Rework",
        "Turns (avg/med)",
        "Med Duration",
        "Holds",
        "Blockers",
        "Sample",
    ];
    let mut rows = Vec::new();
    for group in &report.groups {
        let label = group_label(&group.group, &report.group_by);
        let first_pass = if group.reviewed_tasks == 0 {
            "n/a".to_string()
        } else {
            group.passed_first_review.to_string()
        };
        let turns = match (group.avg_turns_per_task, group.median_turns_per_task) {
            (None, None) => "n/a".to_string(),
            (Some(avg), Some(med)) => {
                format!("{} / {}", js_number_string(avg), js_number_string(med))
            }
            _ => "n/a".to_string(),
        };
        rows.push(vec![
            label,
            group.tasks_assigned.to_string(),
            group.tasks_done.to_string(),
            group.tasks_cancelled_failed.to_string(),
            first_pass,
            fmt_opt(group.avg_rework_rounds),
            turns,
            match group.median_duration_seconds {
                None => "n/a".to_string(),
                Some(v) => format!("{}s", js_number_string(v)),
            },
            group.budget_holds.to_string(),
            group.blocker_messages.to_string(),
            if group.small_sample {
                "too few tasks to compare".to_string()
            } else {
                "ok".to_string()
            },
        ]);
    }
    let table: Vec<Vec<String>> =
        std::iter::once(headers.iter().map(|h| (*h).to_string()).collect())
            .chain(rows.iter().cloned())
            .collect();
    let widths: Vec<usize> = (0..headers.len())
        .map(|col| {
            table
                .iter()
                .map(|row| row[col].encode_utf16().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    lines.push(pad_row(&table[0], &widths));
    for row in &rows {
        lines.push(pad_row(row, &widths));
    }
    let notes: Vec<String> = report
        .groups
        .iter()
        .filter(|group| !group.notes.is_empty())
        .map(|group| {
            format!(
                "  - {}: {}",
                group_label(&group.group, &report.group_by),
                group.notes.join("; ")
            )
        })
        .collect();
    if !notes.is_empty() {
        lines.push(String::new());
        lines.push("Notes:".to_string());
        lines.extend(notes);
    }
    format!("{}\n", lines.join("\n"))
}

fn group_label(group: &BTreeMap<String, String>, dimensions: &[InsightsGroupBy]) -> String {
    let mut seen = BTreeSet::new();
    dimensions
        .iter()
        .map(dimension_name)
        .filter(|name| seen.insert(*name))
        .filter_map(|name| group.get(name))
        .cloned()
        .collect::<Vec<_>>()
        .join(" / ")
}

fn build_group(
    group: &BTreeMap<String, String>,
    tasks: &[&wefton_state_ports::store::StoredRecord],
    events: &[&wefton_state_ports::audit::AuditRecord],
    messages: &[&wefton_state_ports::store::StoredRecord],
    min_sample: u64,
) -> Result<InsightsGroup, WeftonError> {
    let mut notes = Vec::new();
    let tasks_assigned = tasks.len() as u64;
    let tasks_done = count_state(tasks, "DONE");
    let tasks_cancelled_failed = count_state(tasks, "CANCELLED") + count_state(tasks, "FAILED");
    let task_ids: BTreeSet<String> = tasks.iter().map(|task| task.id.clone()).collect();
    let agent_ids: BTreeSet<BlockerId> = tasks
        .iter()
        .filter_map(|task| task.fields.get("assignee"))
        .filter(|value| js_truthy(value))
        .map(blocker_id)
        .collect();
    let (reviewed, passed_first, rework_total) = review_metrics(tasks, events)?;
    let (passed_first_review, avg_rework_rounds, first_pass_review_rate) = if reviewed == 0 {
        notes.push("review data absent".to_string());
        (0, None, None)
    } else {
        (
            passed_first,
            Some(round2(rework_total / reviewed as f64)),
            Some(js_round(passed_first as f64 / reviewed as f64 * 10_000.0) / 100.0),
        )
    };
    let turns = turn_counts(tasks, events);
    let (avg_turns_per_task, median_turns_per_task) = if turns.is_empty() {
        notes.push("turn data missing".to_string());
        (None, None)
    } else {
        (
            Some(round2(
                turns.iter().fold(0.0, |sum, value| sum + value) / turns.len() as f64,
            )),
            Some(compute_median(&turns)),
        )
    };
    let durations = duration_seconds(tasks, events);
    let median_duration_seconds = if durations.is_empty() {
        notes.push("task duration data missing".to_string());
        None
    } else {
        Some(round1(compute_median(&durations)))
    };
    let budget_holds = budget_holds(group, events, &task_ids, &agent_ids, tasks);
    let blocker_messages = blockers(messages, events, &task_ids, &agent_ids);
    Ok(InsightsGroup {
        group: group.clone(),
        tasks_assigned,
        tasks_done,
        tasks_cancelled_failed,
        passed_first_review,
        reviewed_tasks: reviewed,
        first_pass_review_rate,
        avg_rework_rounds,
        avg_turns_per_task,
        median_turns_per_task,
        median_duration_seconds,
        budget_holds,
        blocker_messages,
        small_sample: tasks_assigned < min_sample,
        notes,
    })
}

fn parse_since(
    since: Option<&str>,
    now: std::time::SystemTime,
) -> Result<Option<f64>, WeftonError> {
    let Some(raw) = since else { return Ok(None) };
    if raw.is_empty() {
        return Ok(None);
    }
    let trimmed = raw.trim_matches(is_ecma_whitespace);
    if let Some(days) = trimmed
        .strip_suffix('d')
        .or_else(|| trimmed.strip_suffix('D'))
        && !days.is_empty()
        && days.bytes().all(|b| b.is_ascii_digit())
    {
        let days = days.parse::<f64>().map_err(|_| invalid_since(raw))?;
        let now_ms = time_ms(now).ok_or_else(|| invalid_since(raw))? as f64;
        return Ok(Some(now_ms - days * 24.0 * 60.0 * 60.0 * 1000.0));
    }
    parse_es_time_ms(raw)
        .map(|ms| Some(ms as f64))
        .ok_or_else(|| invalid_since(raw))
}

fn is_ecma_whitespace(c: char) -> bool {
    matches!(c, '\u{0009}'..='\u{000D}' | '\u{0020}' | '\u{00A0}' | '\u{1680}' | '\u{2000}'..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}')
}

fn parse_es_time_ms(text: &str) -> Option<i128> {
    if !text.is_ascii() {
        return None;
    }
    let (date_part, rest) = if let Some(idx) = text.find('T') {
        (&text[..idx], Some(&text[idx + 1..]))
    } else {
        (text, None)
    };
    let (year, month, day) = parse_date(date_part)?;
    let Some(rt) = rest else {
        let days = i128::from(crate::agent_registry::days_from_civil(year, month, day));
        let ms = days * 86_400_000_i128;
        if ms.abs() > 8_640_000_000_000_000 {
            return None;
        }
        return Some(ms);
    };
    let (dt, off) = split_offset(rt)?;
    let (h, m, s, frac_ms) = parse_time(dt)?;

    let days = i128::from(crate::agent_registry::days_from_civil(year, month, day));
    let clock_ms =
        i128::from(h) * 3_600_000 + i128::from(m) * 60_000 + i128::from(s) * 1_000 + frac_ms;
    let offset_ms = off;
    let result = days * 86_400_000 + clock_ms - offset_ms;
    if result.abs() > 8_640_000_000_000_000 {
        return None;
    }
    Some(result)
}

fn parse_date(s: &str) -> Option<(i64, i64, i64)> {
    let (year, rest) = if s.starts_with('+') || s.starts_with('-') {
        if s.len() < 7 {
            return None;
        }
        let sign = &s[..1];
        let ystr = &s[1..7];
        if !ystr.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let y: i64 = ystr.parse().ok()?;
        let year = if sign == "-" { -y } else { y };
        if year == 0 && sign == "-" {
            return None;
        }
        (year, &s[7..])
    } else {
        if s.len() < 4 {
            return None;
        }
        let ystr = &s[..4];
        if !ystr.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let year: i64 = ystr.parse().ok()?;
        (year, &s[4..])
    };
    let (month, day) = if rest.is_empty() {
        (1, 1)
    } else {
        let r = rest.strip_prefix('-')?;
        if r.len() == 2 {
            let mm = parse_two(r)?;
            if !(1..=12).contains(&mm) {
                return None;
            }
            (mm, 1)
        } else if r.len() == 5 && r.as_bytes()[2] == b'-' {
            let mm = parse_two(&r[..2])?;
            let dd = parse_two(&r[3..])?;
            if !(1..=12).contains(&mm) {
                return None;
            }
            if !(1..=31).contains(&dd) {
                return None;
            }
            (mm, dd)
        } else {
            return None;
        }
    };
    Some((year, month, day))
}

fn parse_two(s: &str) -> Option<i64> {
    if s.len() != 2 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn split_offset(s: &str) -> Option<(&str, i128)> {
    if let Some(dt) = s.strip_suffix('Z') {
        return Some((dt, 0));
    }
    let pos = s.rfind(['+', '-'])?;
    if pos == 0 {
        return None;
    }
    let dt = &s[..pos];
    let off = &s[pos..];
    if off.len() != 6 || off.as_bytes()[3] != b':' {
        return None;
    }
    let sign = &off[..1];
    let oh = parse_two(&off[1..3])?;
    let om = parse_two(&off[4..6])?;
    if !(0..=23).contains(&oh) {
        return None;
    }
    if !(0..=59).contains(&om) {
        return None;
    }
    let base = i128::from(oh) * 3_600_000 + i128::from(om) * 60_000;
    let offset_ms = if sign == "-" { -base } else { base };
    Some((dt, offset_ms))
}

fn parse_time(s: &str) -> Option<(i64, i64, i64, i128)> {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    if parts[0].len() != 2 {
        return None;
    }
    let h: i64 = parse_two(parts[0])?;
    let m: i64 = parse_two(parts[1])?;
    if !(0..=59).contains(&m) {
        return None;
    }
    let (sec, frac_ms) = if parts.len() == 2 {
        (0i64, 0i128)
    } else {
        let secpart = parts[2];
        if let Some(dot) = secpart.find('.') {
            let ss = &secpart[..dot];
            let frac = &secpart[dot + 1..];
            if ss.len() != 2 {
                return None;
            }
            let ssv: i64 = parse_two(ss)?;
            if !(0..=59).contains(&ssv) {
                return None;
            }
            if frac.is_empty() {
                return None;
            }
            if !frac.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let mut ms_str = frac.to_string();
            if ms_str.len() >= 3 {
                ms_str.truncate(3);
            } else {
                while ms_str.len() < 3 {
                    ms_str.push('0');
                }
            }
            let ms: i128 = ms_str.parse().ok()?;
            (ssv, ms)
        } else {
            if secpart.len() != 2 {
                return None;
            }
            let ssv: i64 = parse_two(secpart)?;
            if !(0..=59).contains(&ssv) {
                return None;
            }
            (ssv, 0)
        }
    };
    if h == 24 {
        if m != 0
            || sec != 0
            || frac_ms != 0
            || s.bytes()
                .skip(2)
                .any(|byte| !matches!(byte, b'0' | b':' | b'.'))
        {
            return None;
        }
    } else if !(0..=23).contains(&h) {
        return None;
    }
    Some((h, m, sec, frac_ms))
}

fn invalid_since(value: &str) -> WeftonError {
    wefton_error(
        ErrorCode::InvalidInput,
        &format!("invalid --since format: {value}"),
        &BTreeMap::new(),
        &held_value_registry(),
    )
}

fn partition_records<'a>(
    records: &'a [wefton_state_ports::store::StoredRecord],
    project_id: &str,
) -> (
    Vec<&'a wefton_state_ports::store::StoredRecord>,
    Vec<&'a wefton_state_ports::store::StoredRecord>,
) {
    let mut project_tasks = Vec::new();
    let mut messages = Vec::new();
    for record in records {
        if record.fields.contains_key("type") {
            if ["project_id", "projectId"]
                .iter()
                .any(|key| field_str(&record.fields, key).as_deref() == Some(project_id))
            {
                messages.push(record);
            }
        } else if field_str(&record.fields, "projectId").as_deref() == Some(project_id) {
            project_tasks.push(record);
        }
    }
    (project_tasks, messages)
}

fn event_belongs_to_project(
    event: &wefton_state_ports::audit::AuditRecord,
    project_id: &str,
) -> bool {
    let scope_ok = matches!(&event.scope, JsonValue::String(scope) if scope == &format!("project:{project_id}"));
    let data_ok = json_str(&event.data, "projectId").is_some_and(|id| id == project_id);
    scope_ok || data_ok
}

fn review_metrics(
    tasks: &[&wefton_state_ports::store::StoredRecord],
    events: &[&wefton_state_ports::audit::AuditRecord],
) -> Result<(u64, u64, f64), WeftonError> {
    let mut reviewed: u64 = 0;
    let mut passed_first: u64 = 0;
    let mut rework_total = ReworkTotal::Number(0.0);
    for task in tasks {
        let rev_events: Vec<_> = events
            .iter()
            .copied()
            .filter(|event| {
                event.action == "task.review"
                    && json_str(&event.data, "taskId").as_deref() == Some(task.id.as_str())
            })
            .collect();
        let reviews = match task.fields.get("reviews") {
            Some(JsonValue::Array(items)) => items.len(),
            _ => 0,
        };
        let has_rework =
            field_integer_number(&task.fields, "reworkRound").is_some_and(|value| value > 0.0);
        if rev_events.is_empty() && reviews == 0 && !has_rework {
            continue;
        }
        reviewed += 1;
        let fallback = rev_events
            .iter()
            .filter(|event| json_str(&event.data, "verdict").as_deref() == Some("FAIL"))
            .count() as f64;
        let fallback_value = JsonValue::Number(JsonNumber::Float(fallback));
        let rework = nullish_field(&task.fields, &["reworkRound"]).unwrap_or(&fallback_value);
        rework_total.add(rework)?;
        let first = if let Some(event) = rev_events.first() {
            json_str(&event.data, "verdict")
        } else {
            first_review_verdict(&task.fields)
        };
        if first.as_deref() == Some("PASS") && json_number_is_zero(rework) {
            passed_first += 1;
        }
    }
    Ok((reviewed, passed_first, rework_total.into_number()?))
}

fn turn_counts(
    tasks: &[&wefton_state_ports::store::StoredRecord],
    events: &[&wefton_state_ports::audit::AuditRecord],
) -> Vec<f64> {
    let mut out = Vec::new();
    for task in tasks {
        if let Some(turns) = field_finite_number(&task.fields, "turns") {
            out.push(turns);
            continue;
        }
        let count = events
            .iter()
            .filter(|event| {
                event.action == "session.turn"
                    && json_str(&event.data, "taskId").as_deref() == Some(task.id.as_str())
            })
            .count();
        let count = if count > 0 {
            count
        } else {
            let assignee = task.fields.get("assignee").filter(|value| js_truthy(value));
            let start = task_time_ms(task, "createdAt");
            let terminal = matches!(
                field_str(&task.fields, "state").as_deref(),
                Some("REPORTED" | "DONE" | "CANCELLED" | "FAILED")
            );
            let end = task_time_ms(task, "updatedAt").and_then(|time| time.checked_add(5_000));
            events
                .iter()
                .filter(|event| {
                    event.action == "session.turn"
                        && assignee.is_some_and(|id| {
                            json_field(&event.data, "agentId")
                                .is_some_and(|event_id| blocker_id(event_id) == blocker_id(id))
                        })
                        && event_time_ms(event.ts).is_some_and(|time| {
                            start.is_none_or(|s| time >= s)
                                && (!terminal || end.is_none_or(|e| time <= e))
                        })
                })
                .count()
        };
        if count > 0 {
            out.push(count as f64);
        }
    }
    out
}

fn duration_seconds(
    tasks: &[&wefton_state_ports::store::StoredRecord],
    events: &[&wefton_state_ports::audit::AuditRecord],
) -> Vec<f64> {
    let mut out = Vec::new();
    for task in tasks {
        let state = field_str(&task.fields, "state").unwrap_or_default();
        if !matches!(state.as_str(), "REPORTED" | "DONE" | "CANCELLED" | "FAILED") {
            continue;
        }
        let start = task_time_ms(task, "createdAt");
        let mut end = task_time_ms(task, "updatedAt");
        if let Some(report) = events.iter().find(|event| {
            matches!(event.action.as_str(), "task.report" | "task.verify")
                && json_str(&event.data, "taskId").as_deref() == Some(task.id.as_str())
        }) && let Some(time) = event_time_ms(report.ts)
        {
            end = Some(time);
        }
        if let (Some(start), Some(end)) = (start, end)
            && end >= start
        {
            out.push((end - start) as f64 / 1000.0);
        }
    }
    out
}

fn budget_holds(
    group: &BTreeMap<String, String>,
    events: &[&wefton_state_ports::audit::AuditRecord],
    task_ids: &BTreeSet<String>,
    agent_ids: &BTreeSet<BlockerId>,
    tasks: &[&wefton_state_ports::store::StoredRecord],
) -> u64 {
    let runtime = group.get("runtime").filter(|runtime| !runtime.is_empty());
    let mut count = events
        .iter()
        .filter(|event| {
            matches!(event.action.as_str(), "budget.exhausted" | "budget.held")
                && (runtime.is_some_and(|rt| {
                    json_str(&event.data, "runtimePluginId").as_deref() == Some(rt)
                }) || matches_agent_id(json_field(&event.data, "agentId"), agent_ids)
                    || json_str(&event.data, "taskId").is_some_and(|id| task_ids.contains(&id)))
        })
        .count() as u64;
    if count == 0 {
        count = tasks
            .iter()
            .filter(|task| {
                matches!(task.fields.get("budgetHeld"), Some(JsonValue::Bool(true)))
                    || field_str(&task.fields, "blockedReason").as_deref() == Some("budget")
            })
            .count() as u64;
    }
    count
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum BlockerId {
    Text(String),
    Number(u64),
    Bool(bool),
    Reference(usize),
}

fn blocker_id(value: &JsonValue) -> BlockerId {
    let number = match value {
        JsonValue::String(value) => return BlockerId::Text(value.clone()),
        JsonValue::Bool(value) => return BlockerId::Bool(*value),
        JsonValue::Number(JsonNumber::Signed(value)) => *value as f64,
        JsonValue::Number(JsonNumber::Unsigned(value)) => *value as f64,
        JsonValue::Number(JsonNumber::Float(value)) => *value,
        _ => return BlockerId::Reference(std::ptr::from_ref(value).addr()),
    };
    BlockerId::Number(if number == 0.0 {
        0
    } else if number.is_nan() {
        f64::NAN.to_bits()
    } else {
        number.to_bits()
    })
}

fn nullish_field<'a>(
    fields: &'a BTreeMap<String, JsonValue>,
    keys: &[&str],
) -> Option<&'a JsonValue> {
    keys.iter()
        .filter_map(|key| fields.get(*key))
        .find(|value| !matches!(value, JsonValue::Null))
}

fn matches_id(value: Option<&JsonValue>, ids: &BTreeSet<String>) -> bool {
    matches!(value, Some(JsonValue::String(id)) if ids.contains(id))
}

fn js_truthy(value: &JsonValue) -> bool {
    match value {
        JsonValue::Null => false,
        JsonValue::Bool(value) => *value,
        JsonValue::String(value) => !value.is_empty(),
        JsonValue::Number(JsonNumber::Signed(value)) => *value != 0,
        JsonValue::Number(JsonNumber::Unsigned(value)) => *value != 0,
        JsonValue::Number(JsonNumber::Float(value)) => *value != 0.0 && !value.is_nan(),
        JsonValue::Array(_) | JsonValue::Object(_) => true,
    }
}

fn matches_agent_id(value: Option<&JsonValue>, ids: &BTreeSet<BlockerId>) -> bool {
    value.is_some_and(|value| ids.contains(&blocker_id(value)))
}

fn json_field<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match value {
        JsonValue::Object(fields) => fields.get(key),
        _ => None,
    }
}

fn blockers(
    messages: &[&wefton_state_ports::store::StoredRecord],
    events: &[&wefton_state_ports::audit::AuditRecord],
    task_ids: &BTreeSet<String>,
    agent_ids: &BTreeSet<BlockerId>,
) -> u64 {
    let mut ids = BTreeSet::new();
    for message in messages {
        if field_str(&message.fields, "type").as_deref() == Some("BLOCKER")
            && (matches_id(
                nullish_field(&message.fields, &["task_id", "taskId"]),
                task_ids,
            ) || matches_agent_id(message.fields.get("from"), agent_ids))
        {
            ids.insert(BlockerId::Text(message.id.clone()));
        }
    }
    for event in events {
        let JsonValue::Object(data) = &event.data else {
            continue;
        };
        let blocker = (event.action == "message.send"
            && field_str(data, "type").as_deref() == Some("BLOCKER"))
            || event.action == "task.worker_blocked";
        if blocker
            && (matches_id(data.get("taskId"), task_ids)
                || matches_agent_id(nullish_field(data, &["agentId", "from"]), agent_ids))
        {
            let id = nullish_field(data, &["messageId", "taskId"])
                .map(blocker_id)
                .unwrap_or_else(|| BlockerId::Number((event.seq as f64).to_bits()));
            ids.insert(id);
        }
    }
    ids.len() as u64
}

fn agent_dims(
    task: &wefton_state_ports::store::StoredRecord,
    agents: &HashMap<&str, &crate::agent_registry::AgentRecord>,
) -> BTreeMap<String, String> {
    let agent = field_str(&task.fields, "assignee")
        .filter(|id| !id.is_empty())
        .as_deref()
        .and_then(|id| agents.get(id));
    let mut dims = BTreeMap::new();
    dims.insert(
        "runtime".to_string(),
        agent
            .map(|row| row.runtime_plugin_id.clone())
            .unwrap_or_else(|| "(unknown)".to_string()),
    );
    dims.insert(
        "model".to_string(),
        agent
            .and_then(|row| row.model_id.clone())
            .unwrap_or_else(|| "(none)".to_string()),
    );
    dims.insert(
        "effort".to_string(),
        agent
            .and_then(|row| row.effort.clone())
            .unwrap_or_else(|| "(none)".to_string()),
    );
    dims
}

fn group_slice(
    group_by: &[InsightsGroupBy],
    dims: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for dim in group_by {
        let name = dimension_name(dim);
        if let Some(value) = dims.get(name) {
            out.insert(name.to_string(), value.clone());
        }
    }
    out
}

fn group_key(group_by: &[InsightsGroupBy], dims: &BTreeMap<String, String>) -> String {
    group_by
        .iter()
        .map(|dim| {
            format!(
                "{}:{}",
                dimension_name(dim),
                dims.get(dimension_name(dim)).cloned().unwrap_or_default()
            )
        })
        .collect::<Vec<_>>()
        .join("|")
}

fn group_sort_key(group: &BTreeMap<String, String>) -> String {
    group
        .iter()
        .map(|(key, value)| format!("\"{key}\":\"{value}\""))
        .collect::<Vec<_>>()
        .join(",")
}

fn dimension_name(dim: &InsightsGroupBy) -> &'static str {
    match dim {
        InsightsGroupBy::Runtime => "runtime",
        InsightsGroupBy::Model => "model",
        InsightsGroupBy::Effort => "effort",
    }
}

fn count_state(tasks: &[&wefton_state_ports::store::StoredRecord], want: &str) -> u64 {
    tasks
        .iter()
        .filter(|task| field_str(&task.fields, "state").as_deref() == Some(want))
        .count() as u64
}

fn field_str(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match fields.get(key) {
        Some(JsonValue::String(text)) => Some(text.clone()),
        _ => None,
    }
}

fn field_finite_number(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<f64> {
    let number = match fields.get(key) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value as f64,
        Some(JsonValue::Number(JsonNumber::Signed(value))) => *value as f64,
        Some(JsonValue::Number(JsonNumber::Float(value))) => *value,
        _ => return None,
    };
    number.is_finite().then_some(number)
}

fn field_integer_number(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<f64> {
    field_finite_number(fields, key).filter(|value| value.fract() == 0.0)
}

enum ReworkTotal {
    Number(f64),
    Text(String),
}

fn rework_error() -> WeftonError {
    wefton_error(
        ErrorCode::InvalidInput,
        "rework total out of range",
        &BTreeMap::new(),
        &held_value_registry(),
    )
}

impl ReworkTotal {
    fn add(&mut self, value: &JsonValue) -> Result<(), WeftonError> {
        let number = match value {
            JsonValue::Number(JsonNumber::Signed(v)) => Some(*v as f64),
            JsonValue::Number(JsonNumber::Unsigned(v)) => Some(*v as f64),
            JsonValue::Number(JsonNumber::Float(v)) => Some(*v),
            JsonValue::Bool(v) => Some(if *v { 1.0 } else { 0.0 }),
            JsonValue::Null => Some(0.0),
            _ => None,
        };
        match (&mut *self, number) {
            (Self::Number(total), Some(number)) => {
                *total += number;
                if !total.is_finite() {
                    return Err(rework_error());
                }
            }
            (Self::Number(total), None) => {
                *self = Self::Text(format!(
                    "{}{}",
                    js_number_string(*total),
                    js_value_string(value)
                ));
            }
            (Self::Text(total), _) => total.push_str(&js_value_string(value)),
        }
        Ok(())
    }

    fn into_number(self) -> Result<f64, WeftonError> {
        let number = match self {
            Self::Number(value) => value,
            Self::Text(value) => js_string_number(&value),
        };
        if number.is_finite() {
            Ok(number)
        } else {
            Err(rework_error())
        }
    }
}

fn js_number_string(value: f64) -> String {
    if value == 0.0 {
        "0".to_string()
    } else if value == f64::INFINITY {
        "Infinity".to_string()
    } else if value == f64::NEG_INFINITY {
        "-Infinity".to_string()
    } else {
        value.to_string()
    }
}

fn js_value_string(value: &JsonValue) -> String {
    let mut output = String::new();
    let mut stack = vec![(Some(value), false)];
    while let Some((value, array_element)) = stack.pop() {
        let Some(value) = value else {
            output.push(',');
            continue;
        };
        match value {
            JsonValue::Null if array_element => {}
            JsonValue::Null => output.push_str("null"),
            JsonValue::Bool(value) => output.push_str(if *value { "true" } else { "false" }),
            JsonValue::String(value) => output.push_str(value),
            JsonValue::Number(JsonNumber::Signed(value)) => {
                output.push_str(&js_number_string(*value as f64))
            }
            JsonValue::Number(JsonNumber::Unsigned(value)) => {
                output.push_str(&js_number_string(*value as f64))
            }
            JsonValue::Number(JsonNumber::Float(value)) => {
                output.push_str(&js_number_string(*value))
            }
            JsonValue::Object(_) => output.push_str("[object Object]"),
            JsonValue::Array(values) => {
                for (index, value) in values.iter().enumerate().rev() {
                    stack.push((Some(value), true));
                    if index > 0 {
                        stack.push((None, false));
                    }
                }
            }
        }
    }
    output
}

fn js_string_number(value: &str) -> f64 {
    let value = value.trim_matches(is_ecma_whitespace);
    if value.is_empty() {
        return 0.0;
    }
    for (prefixes, radix) in [(["0x", "0X"], 16), (["0o", "0O"], 8), (["0b", "0B"], 2)] {
        if let Some(digits) = prefixes
            .iter()
            .find_map(|prefix| value.strip_prefix(*prefix))
        {
            if digits.is_empty() {
                return f64::NAN;
            }
            let mut bits = Vec::new();
            for digit in digits.chars() {
                if !digit.is_ascii() {
                    return f64::NAN;
                }
                let Some(digit) = digit.to_digit(radix) else {
                    return f64::NAN;
                };
                for offset in (0..radix.trailing_zeros()).rev() {
                    bits.push((digit >> offset) & 1 != 0);
                }
            }
            let Some(first) = bits.iter().position(|bit| *bit) else {
                return 0.0;
            };
            let bits = &bits[first..];
            if bits.len() > 1024 {
                return f64::INFINITY;
            }
            let mut significant = bits
                .iter()
                .take(53)
                .fold(0_u64, |value, bit| (value << 1) | u64::from(*bit));
            if bits.len() <= 53 {
                return significant as f64;
            }
            if bits[53] && (bits[54..].iter().any(|bit| *bit) || significant & 1 != 0) {
                significant += 1;
            }
            return significant as f64 * 2.0_f64.powi((bits.len() - 53) as i32);
        }
    }
    if value
        .bytes()
        .any(|byte| !matches!(byte, b'0'..=b'9' | b'+' | b'-' | b'.' | b'e' | b'E'))
    {
        return match value {
            "Infinity" | "+Infinity" => f64::INFINITY,
            "-Infinity" => f64::NEG_INFINITY,
            _ => f64::NAN,
        };
    }
    value.parse().unwrap_or(f64::NAN)
}

fn json_number_is_zero(value: &JsonValue) -> bool {
    match value {
        JsonValue::Number(JsonNumber::Signed(v)) => *v == 0,
        JsonValue::Number(JsonNumber::Unsigned(v)) => *v == 0,
        JsonValue::Number(JsonNumber::Float(v)) => *v == 0.0,
        _ => false,
    }
}

fn json_str(value: &JsonValue, key: &str) -> Option<String> {
    match value {
        JsonValue::Object(map) => field_str(map, key),
        _ => None,
    }
}

fn first_review_verdict(fields: &BTreeMap<String, JsonValue>) -> Option<String> {
    match fields.get("reviews") {
        Some(JsonValue::Array(items)) => items.first().and_then(|item| {
            if let JsonValue::Object(map) = item {
                field_str(map, "verdict")
            } else {
                None
            }
        }),
        _ => None,
    }
}

fn task_time_ms(task: &wefton_state_ports::store::StoredRecord, key: &str) -> Option<i128> {
    task.fields
        .get(key)
        .and_then(|value| parse_es_time_ms(&js_value_string(value)))
}

fn event_time_ms(time: std::time::SystemTime) -> Option<i128> {
    time_ms(time).filter(|ms| ms.abs() <= 8_640_000_000_000_000)
}

fn time_ms(time: std::time::SystemTime) -> Option<i128> {
    match time.duration_since(UNIX_EPOCH) {
        Ok(duration) => i128::try_from(duration.as_millis()).ok(),
        Err(error) => i128::try_from(error.duration().as_millis())
            .ok()?
            .checked_neg(),
    }
}

fn js_round(value: f64) -> f64 {
    if (-0.5..0.0).contains(&value) {
        return -0.0;
    }
    let lower = value.floor();
    if value - lower >= 0.5 {
        lower + 1.0
    } else {
        lower
    }
}

fn round2(value: f64) -> f64 {
    js_round(value * 100.0) / 100.0
}

fn round1(value: f64) -> f64 {
    js_round(value * 10.0) / 10.0
}

fn fmt_opt(v: Option<f64>) -> String {
    match v {
        None => "n/a".to_string(),
        Some(n) => js_number_string(n),
    }
}

fn pad_row(row: &[String], widths: &[usize]) -> String {
    row.iter()
        .enumerate()
        .map(|(idx, cell)| {
            let mut padded = cell.clone();
            let want = widths
                .get(idx)
                .copied()
                .unwrap_or_else(|| cell.encode_utf16().count());
            let missing = want.saturating_sub(cell.encode_utf16().count());
            padded.extend(std::iter::repeat_n(' ', missing));
            padded
        })
        .collect::<Vec<_>>()
        .join("  ")
        .trim_end_matches(is_ecma_whitespace)
        .to_string()
}

#[cfg(test)]
mod median_nan_sort_tests {
    use super::js_sorted;

    #[test]
    fn js_sort_vectors_match_nan_aware_order() {
        const N: f64 = f64::NAN;
        let cases: &[(&[f64], &[f64])] = &[
            (&[3., 2., 1., N, 0.], &[0., 1., 2., 3., N]),
            (&[N, 1.], &[N, 1.]),
            (&[1., N, 0.], &[1., N, 0.]),
            (&[2., N, 1., 0.], &[2., N, 0., 1.]),
            (&[N, 3., 2., 1.], &[N, 1., 2., 3.]),
            (&[5., 4., N, 3., 2., 1.], &[1., 2., 3., 4., 5., N]),
            (&[N], &[N]),
            (&[N, N], &[N, N]),
            (&[N, 2., N, 1.], &[N, 2., N, 1.]),
            (&[1., 2., 3., N], &[1., 2., 3., N]),
            (&[0., -0., N, -1.], &[0., -0., N, -1.]),
            (
                &[N, 1., -3., -2., -4., N, -4., 4., N],
                &[N, -4., -4., -3., -2., 1., N, 4., N],
            ),
            (&[-1., 1., 3., -4., 2., 2.], &[-4., -1., 1., 2., 2., 3.]),
            (&[N, 4., 3., -3., 3., 2., 0.], &[N, -3., 0., 2., 3., 3., 4.]),
            (&[2., 3., -2., 3.], &[-2., 2., 3., 3.]),
            (&[1., 2., 4., N], &[1., 2., 4., N]),
            (&[1., -3., 0., 1., -1., -1.], &[-3., -1., -1., 0., 1., 1.]),
            (
                &[0., -3., -1., 0., -3., -2., -3., N],
                &[-3., -3., -3., -2., -1., 0., 0., N],
            ),
            (
                &[0., N, N, 2., 3., 2., 3., -1., -3.],
                &[0., N, N, -3., -1., 2., 2., 3., 3.],
            ),
            (&[-3., -1., 1., -2., 3., -3.], &[-3., -3., -2., -1., 1., 3.]),
            (&[0., -2., 0., 3.], &[-2., 0., 0., 3.]),
            (&[3., N, N, 0., -3., -1.], &[3., N, N, -3., -1., 0.]),
            (
                &[1., 0., N, -1., N, N, 2., N],
                &[-1., 0., 1., N, N, N, 2., N],
            ),
            (&[4., -3., N, -1.], &[-3., -1., 4., N]),
            (
                &[-4., 3., 0., N, -2., 3., 2., 1., 1., -2., 1.],
                &[-4., -2., -2., 0., 1., 1., 2., 3., N, 1., 3.],
            ),
        ];
        for (input, expected) in cases {
            let actual = js_sorted(input);
            assert_eq!(actual.len(), expected.len());
            for (left, right) in actual.iter().zip(expected.iter()) {
                assert!(
                    (left.is_nan() && right.is_nan()) || left.to_bits() == right.to_bits(),
                    "sorted value matches reference"
                );
            }
        }
    }
}
