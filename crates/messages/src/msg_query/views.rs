use std::collections::BTreeMap;

use wefton_contracts::proto_vocab::TaskState;
use wefton_contracts::usage_records::{
    TokenContribution, TokenCounters, TokenIntervalCoverage, TokenSnapshot,
};
use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{StorePort, StoredRecord};
use wefton_usage_rules::aggregate::{TokenTotals, token_totals};

use super::inbox::{TASKS, agent_name, invalid_field, not_found, store, text, u64_field};
use super::{
    ArtifactFreshness, MessageQuery, ReviewArtifactView, ReviewerView, TaskReviewView,
    TaskTokenGroup, TaskTokenTurn, TaskTokenUsage, TaskView,
};
use crate::msg_send::message_time;
use crate::task_lifecycle::{CancelReason, DirectiveSource, TaskMeta, TaskRecord};

fn parse_task_state(raw: &str) -> Result<TaskState, WeftonError> {
    Ok(match raw {
        "PENDING" => TaskState::Pending,
        "READY" => TaskState::Ready,
        "ASSIGNED" => TaskState::Assigned,
        "IN_PROGRESS" => TaskState::InProgress,
        "REPORTED" => TaskState::Reported,
        "VERIFIED" => TaskState::Verified,
        "DONE" => TaskState::Done,
        "FAILED" => TaskState::Failed,
        "CANCELLED" => TaskState::Cancelled,
        _ => return Err(invalid_field("state")),
    })
}

fn task_from_store(stored: &StoredRecord) -> Result<TaskRecord, WeftonError> {
    let fields = &stored.fields;
    let strings = |key: &str| match fields.get(key) {
        Some(JsonValue::Array(items)) => {
            items.iter().filter_map(text).map(str::to_string).collect()
        }
        _ => Vec::new(),
    };
    let values = |key: &str| match fields.get(key) {
        Some(JsonValue::Array(items)) => items.clone(),
        _ => Vec::new(),
    };
    let checked_u32 = |key: &str| -> Result<u32, WeftonError> {
        let value = match fields.get(key) {
            None => 0,
            Some(JsonValue::Number(JsonNumber::Unsigned(v))) => *v,
            Some(JsonValue::Number(JsonNumber::Signed(v))) if *v >= 0 => *v as u64,
            Some(JsonValue::String(v)) => v.parse().map_err(|_| invalid_field(key))?,
            _ => return Err(invalid_field(key)),
        };
        u32::try_from(value).map_err(|_| invalid_field(key))
    };
    let directive_source = match fields.get("directiveSource") {
        Some(JsonValue::Object(map)) => Some(DirectiveSource {
            source_id: map.get("sourceId").and_then(text).unwrap_or("").to_string(),
            index: u32::try_from(u64_field(map, "index")?)
                .map_err(|_| invalid_field("directive_source.index"))?,
        }),
        _ => None,
    };
    let cancel_reason = match fields.get("cancelReason").and_then(text) {
        None => None,
        Some("upstream_failed") | Some("UPSTREAM_FAILED") => Some(CancelReason::UpstreamFailed),
        Some("upstream_cancelled") | Some("UPSTREAM_CANCELLED") => {
            Some(CancelReason::UpstreamCancelled)
        }
        Some(_) => return Err(invalid_field("cancelReason")),
    };
    Ok(TaskRecord {
        id: stored.id.clone(),
        project_id: fields
            .get("projectId")
            .and_then(text)
            .unwrap_or("")
            .to_string(),
        creator: fields
            .get("creator")
            .and_then(text)
            .unwrap_or("")
            .to_string(),
        assignee: fields.get("assignee").and_then(text).map(str::to_string),
        directive_source,
        meta: fields.get("meta").and_then(|value| match value {
            JsonValue::Object(map) => Some(TaskMeta {
                checks: map
                    .get("checks")
                    .and_then(|checks| match checks {
                        JsonValue::Array(items) => {
                            Some(items.iter().filter_map(text).map(str::to_string).collect())
                        }
                        _ => None,
                    })
                    .unwrap_or_default(),
                task_class: None,
            }),
            _ => None,
        }),
        role: fields.get("role").and_then(text).map(str::to_string),
        brief_sha256: fields.get("briefSha256").and_then(text).map(str::to_owned),
        brief_origin: fields
            .get("briefOrigin")
            .and_then(text)
            .unwrap_or("legacy")
            .into(),
        create_request_id: fields
            .get("createRequestId")
            .and_then(text)
            .map(str::to_owned),
        description: fields
            .get("description")
            .and_then(text)
            .unwrap_or("")
            .to_string(),
        acceptance_criteria: fields
            .get("acceptanceCriteria")
            .and_then(|value| match value {
                JsonValue::Array(items) => {
                    Some(items.iter().filter_map(text).map(str::to_string).collect())
                }
                _ => None,
            })
            .unwrap_or_default(),
        dependencies: strings("dependencies"),
        state: parse_task_state(fields.get("state").and_then(text).unwrap_or("READY"))?,
        cancel_reason,
        attempt: checked_u32("attempt")?,
        max_attempt: checked_u32("maxAttempt")?,
        reported_artifacts: values("reportedArtifacts"),
        reported_checks: values("reportedChecks"),
        checks: values("checks"),
        runner_evidence: fields
            .get("runnerEvidence")
            .filter(|v| !matches!(v, JsonValue::Null))
            .cloned(),
        summary: fields.get("summary").and_then(text).map(str::to_string),
        worker_report_failure: fields
            .get("workerReportFailure")
            .and_then(text)
            .map(str::to_string),
        worker_report_message: fields
            .get("workerReportMessage")
            .and_then(text)
            .map(str::to_string),
        worker_turn_replies: values("workerTurnReplies"),
        created_at: task_time(fields.get("createdAt")),
        updated_at: task_time(fields.get("updatedAt")),
        report_revision: u64_field(fields, "reportRevision")?,
        blocked: fields
            .get("blocked")
            .and_then(|value| match value {
                JsonValue::Bool(v) => Some(*v),
                _ => None,
            })
            .unwrap_or(false),
        close_note: fields.get("closeNote").and_then(text).map(str::to_string),
        returned_patch_ref: fields
            .get("returnedPatchRef")
            .and_then(text)
            .map(str::to_string),
        skills: fields
            .get("skills")
            .and_then(|value| match value {
                JsonValue::Array(items) => {
                    Some(items.iter().filter_map(text).map(str::to_string).collect())
                }
                _ => None,
            })
            .unwrap_or_default(),
        loopguard: crate::task_lifecycle::loopguard::read(fields),
        version: stored.version,
    })
}

fn task_time(value: Option<&JsonValue>) -> std::time::SystemTime {
    match value {
        Some(JsonValue::String(s)) => message_time::decode_time(s).unwrap_or(std::time::UNIX_EPOCH),
        _ => std::time::UNIX_EPOCH,
    }
}

fn review_view(task: &StoredRecord, store: &dyn StorePort) -> Result<TaskReviewView, WeftonError> {
    let fields = &task.fields;
    let reviewer_id = fields
        .get("reviewerAgentId")
        .and_then(text)
        .map(str::to_string);
    let report_revision = u64_field(fields, "reportRevision")?;
    let mut review = None;
    if let (Some(id), Some(JsonValue::Array(reviews))) = (&reviewer_id, fields.get("reviews")) {
        for entry in reviews.iter().rev() {
            let JsonValue::Object(map) = entry else {
                continue;
            };
            if map.get("reviewerAgentId").and_then(text) != Some(id.as_str()) {
                continue;
            }
            if map.contains_key("reportRevision")
                && u64_field(map, "reportRevision")? != report_revision
            {
                continue;
            }
            review = Some(map);
            break;
        }
    }
    let reviewer = reviewer_id
        .as_ref()
        .map(|id| -> Result<ReviewerView, WeftonError> {
            Ok(ReviewerView {
                id: id.clone(),
                name: agent_name(store, id)?,
                verdict: review
                    .filter(|_| {
                        !wefton_feature_ports::review_freshness::repair_confirmation_pending(fields)
                    })
                    .and_then(|map| map.get("verdict"))
                    .and_then(text)
                    .map(str::to_string),
            })
        })
        .transpose()?;
    let status = if reviewer_id.is_some() {
        reviewer
            .as_ref()
            .and_then(|view| view.verdict.clone())
            .unwrap_or_else(|| "PENDING".to_string())
    } else {
        "NONE".to_string()
    };
    let artifact = review.and_then(|map| map.get("artifact")).map(|artifact| {
        let JsonValue::Object(artifact_map) = artifact else {
            return ReviewArtifactView {
                head: None,
                current: None,
                status: ArtifactFreshness::Unknown,
            };
        };
        ReviewArtifactView {
            head: artifact_map.get("head").and_then(text).map(str::to_string),
            current: None,
            status: ArtifactFreshness::Unknown,
        }
    });
    Ok(TaskReviewView {
        status,
        reviewer,
        artifact,
    })
}

fn counters_of(
    contribution: &wefton_contracts::usage_records::TokenContribution,
) -> Option<wefton_contracts::usage_records::TokenCounters> {
    let counts = &contribution.counters;
    // With no component counters, only a total explicitly reported by
    // the source is evidence. A derived total alone is insufficient.
    if counts.input_count.is_none()
        && contribution.reported_total.is_none()
        && counts.output_count.is_none()
        && counts.cache_read_count.is_none()
        && counts.cache_write_count.is_none()
    {
        return None;
    }
    let mut counts = counts.clone();
    counts.total_count = contribution.reported_total.or(counts.total_count);
    Some(counts)
}

fn unknown_totals() -> TokenTotals {
    TokenTotals {
        turns: 0,
        unknown_turns: 0,
        input_tokens: None,
        output_tokens: None,
        cached_input_tokens: None,
        cached_output_tokens: None,
        total_tokens: None,
    }
}

fn task_observations<'a>(
    snapshot: &'a TokenSnapshot,
    project: &str,
) -> BTreeMap<&'a str, Vec<&'a TokenContribution>> {
    let mut tasks = BTreeMap::<_, Vec<_>>::new();
    if snapshot.project_id == project {
        for row in &snapshot.contributions {
            if row.project_id == project
                && let Some(task) = row.task_id.as_deref()
            {
                tasks.entry(task).or_default().push(row);
            }
        }
    }
    tasks
}

fn task_totals(counts: &[Option<TokenCounters>]) -> TokenTotals {
    let mut totals = token_totals(counts);
    // A provider total can include cache components outside input/output.
    if counts
        .iter()
        .any(|c| c.as_ref().is_some_and(|c| c.total_count.is_some()))
    {
        totals.total_tokens = counts
            .iter()
            .try_fold(0u64, |sum, c| sum.checked_add(c.as_ref()?.total_count?));
    }
    totals
}

fn token_usage_for_task(snapshot: &TokenSnapshot, rows: Vec<&TokenContribution>) -> TaskTokenUsage {
    // An explicitly complete, empty interval confirms no work. Observations
    // for other tasks alone cannot establish a measurement for this one.
    // The receipt source marks missing history unavailable at the source.
    let missing_task = snapshot.coverage == TokenIntervalCoverage::Complete
        && rows.is_empty()
        && !snapshot.contributions.is_empty();
    if snapshot.coverage != TokenIntervalCoverage::Complete || missing_task {
        let partial = snapshot.coverage == TokenIntervalCoverage::Partial;
        return TaskTokenUsage {
            coverage: if missing_task {
                TokenIntervalCoverage::Unavailable
            } else {
                snapshot.coverage.clone()
            },
            reasons: if missing_task {
                vec!["usage_unavailable".into()]
            } else {
                snapshot.reasons.clone()
            },
            totals: unknown_totals(),
            by_agent: Vec::new(),
            by_model: Vec::new(),
            turns: if partial {
                rows.into_iter().map(token_turn).collect()
            } else {
                Vec::new()
            },
        };
    }
    let counters: Vec<_> = rows.iter().map(|row| counters_of(row)).collect();
    let totals = task_totals(&counters);
    let mut by_agent: BTreeMap<Option<String>, Vec<_>> = BTreeMap::new();
    let mut by_model: BTreeMap<Option<String>, Vec<_>> = BTreeMap::new();
    for row in &rows {
        by_agent
            .entry(Some(row.agent_id.clone()))
            .or_default()
            .push(counters_of(row));
        let model = row.model_id.clone();
        by_model.entry(model).or_default().push(counters_of(row));
    }
    let mut agent_groups = by_agent
        .into_iter()
        .map(|(key, entries)| TaskTokenGroup {
            key,
            totals: task_totals(&entries),
        })
        .collect::<Vec<_>>();
    agent_groups.sort_by(|left, right| {
        left.key
            .as_deref()
            .unwrap_or("")
            .cmp(right.key.as_deref().unwrap_or(""))
    });
    let mut model_groups = by_model
        .into_iter()
        .map(|(key, entries)| TaskTokenGroup {
            key,
            totals: task_totals(&entries),
        })
        .collect::<Vec<_>>();
    model_groups.sort_by(|left, right| {
        left.key
            .as_deref()
            .unwrap_or("")
            .cmp(right.key.as_deref().unwrap_or(""))
    });
    TaskTokenUsage {
        coverage: snapshot.coverage.clone(),
        reasons: snapshot.reasons.clone(),
        totals,
        by_agent: agent_groups,
        by_model: model_groups,
        turns: rows.into_iter().map(token_turn).collect(),
    }
}

fn token_turn(row: &wefton_contracts::usage_records::TokenContribution) -> TaskTokenTurn {
    let counts = counters_of(row);
    let unknown = counts
        .as_ref()
        .is_none_or(|value| value.input_count.is_none() || value.output_count.is_none());
    TaskTokenTurn {
        at: Some(row.event_at),
        agent_id: Some(row.agent_id.clone()),
        task_id: row.task_id.clone(),
        model: row.model_id.clone(),
        tokens: counts,
        unknown,
    }
}

pub(super) fn task_view(query: &MessageQuery, task_id: &str) -> Result<TaskView, WeftonError> {
    let store = store(query);
    let stored = store
        .get(TASKS, task_id)?
        .ok_or_else(|| not_found("task not found", "task_not_found"))?;
    let task = task_from_store(&stored)?;
    let review = review_view(&stored, store)?;
    let snapshot = query._tokens.snapshot(&task.project_id)?;
    let rows = task_observations(&snapshot, &task.project_id)
        .remove(task_id)
        .unwrap_or_default();
    let token_usage = token_usage_for_task(&snapshot, rows);
    Ok(TaskView {
        task,
        review,
        token_usage,
    })
}

pub(super) fn task_views(
    query: &MessageQuery,
    project_id: &str,
) -> Result<Vec<TaskView>, WeftonError> {
    let store = store(query);
    let wefton_state_ports::store::Bounded::Complete(mut rows) = store.list_bounded(
        TASKS,
        &|row: &StoredRecord| row.fields.get("projectId").and_then(text) == Some(project_id),
        10_000,
        20_000,
    )?
    else {
        return Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::LimitExceeded,
            message: "Task list is too large / 任務清單過長".into(),
            details: Default::default(),
        });
    };
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let snapshot = query._tokens.snapshot(project_id)?;
    let mut observations = task_observations(&snapshot, project_id);
    rows.sort_by(|left, right| {
        let left_at = task_time(left.fields.get("createdAt"));
        let right_at = task_time(right.fields.get("createdAt"));
        left_at.cmp(&right_at).then_with(|| left.id.cmp(&right.id))
    });
    rows.into_iter()
        .map(|row| {
            Ok(TaskView {
                task: task_from_store(&row)?,
                review: review_view(&row, store)?,
                token_usage: token_usage_for_task(
                    &snapshot,
                    observations.remove(row.id.as_str()).unwrap_or_default(),
                ),
            })
        })
        .collect()
}
