use crate::msg_send::message_time as task_time;
use std::collections::BTreeMap;
use wefton_contracts::proto_vocab::{
    ContextPolicy, DeliveryState, MessagePriority, MessageType, TaskState,
};
use wefton_foundation::core_error::{JsonNumber, JsonValue as J};
fn obj(items: Vec<(&str, J)>) -> J {
    J::Object(items.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}
fn s(v: impl Into<String>) -> J {
    J::String(v.into())
}
fn opt(v: Option<String>) -> J {
    v.map(s).unwrap_or(J::Null)
}
fn n(v: u64) -> J {
    J::Number(JsonNumber::Unsigned(v))
}
fn on(v: Option<u64>) -> J {
    v.map(n).unwrap_or(J::Null)
}

fn strings(v: Vec<String>) -> J {
    J::Array(v.into_iter().map(s).collect())
}
fn state(v: TaskState) -> &'static str {
    match v {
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
pub(super) fn task(mut t: crate::task_lifecycle::TaskRecord) -> J {
    let worker_failure = t.worker_report_failure.take();
    let worker_message = t.worker_report_message.take();
    let worker_replies = std::mem::take(&mut t.worker_turn_replies);
    let source = t
        .directive_source
        .map(|v| {
            obj(vec![
                ("sourceId", s(v.source_id)),
                ("index", n(v.index.into())),
            ])
        })
        .unwrap_or(J::Null);
    let meta = t
        .meta
        .map(|v| obj(vec![("checks", strings(v.checks))]))
        .unwrap_or(J::Null);
    let reason = t
        .cancel_reason
        .map(|v| {
            s(match v {
                crate::task_lifecycle::CancelReason::UpstreamFailed => "upstream_failed",
                crate::task_lifecycle::CancelReason::UpstreamCancelled => "upstream_cancelled",
            })
        })
        .unwrap_or(J::Null);
    let mut result = obj(vec![
        ("id", s(t.id)),
        ("projectId", s(t.project_id)),
        ("creator", s(t.creator)),
        ("assignee", opt(t.assignee)),
        ("directiveSource", source),
        ("meta", meta),
        ("role", opt(t.role)),
        ("description", s(t.description)),
        ("acceptanceCriteria", strings(t.acceptance_criteria)),
        ("dependencies", strings(t.dependencies)),
        ("state", s(state(t.state))),
        ("cancelReason", reason),
        ("attempt", n(t.attempt.into())),
        ("maxAttempt", n(t.max_attempt.into())),
        ("reportedArtifacts", J::Array(t.reported_artifacts)),
        ("reportedChecks", J::Array(t.reported_checks)),
        ("checks", J::Array(t.checks)),
        ("runnerEvidence", t.runner_evidence.unwrap_or(J::Null)),
        ("summary", opt(t.summary)),
        ("createdAt", iso_time(t.created_at)),
        ("updatedAt", iso_time(t.updated_at)),
        ("reportRevision", n(t.report_revision)),
        ("blocked", J::Bool(t.blocked)),
        ("closeNote", opt(t.close_note)),
        ("returnedPatchRef", opt(t.returned_patch_ref)),
        ("skills", strings(t.skills)),
        (
            "loopguard",
            crate::task_lifecycle::loopguard::encode(&t.loopguard),
        ),
        (
            "lastTurnOutcome",
            t.loopguard.last_outcome.map_or(J::Null, |outcome| {
                s(crate::task_lifecycle::loopguard::outcome_text(outcome))
            }),
        ),
    ]);
    if let J::Object(fields) = &mut result {
        if let Some(failure) = worker_failure {
            fields.insert("workerReportFailure".into(), s(failure));
        }
        if let Some(message) = worker_message {
            fields.insert("workerReportMessage".into(), s(message));
        }
        if !worker_replies.is_empty() {
            fields.insert("workerTurnReplies".into(), J::Array(worker_replies));
        }
    }
    result
}

fn totals(t: wefton_usage_rules::aggregate::TokenTotals, known: bool) -> J {
    let count = |v: u64| if known { n(v) } else { J::Null };
    obj(vec![
        ("turns", count(t.turns)),
        ("unknown_turns", count(t.unknown_turns)),
        ("input_tokens", on(t.input_tokens)),
        ("output_tokens", on(t.output_tokens)),
        ("cached_input_tokens", on(t.cached_input_tokens)),
        ("cached_output_tokens", on(t.cached_output_tokens)),
        ("total_tokens", on(t.total_tokens)),
    ])
}
fn group(g: crate::msg_query::TaskTokenGroup, key: &str) -> J {
    let mut m = match totals(g.totals, true) {
        J::Object(m) => m,
        _ => BTreeMap::new(),
    };
    m.insert(key.to_string(), opt(g.key));
    J::Object(m)
}
pub(super) fn view(v: crate::msg_query::TaskView) -> J {
    let reviewer = v
        .review
        .reviewer
        .map(|r| {
            obj(vec![
                ("id", s(r.id)),
                ("name", opt(r.name)),
                ("verdict", opt(r.verdict)),
            ])
        })
        .unwrap_or(J::Null);
    let artifact = v
        .review
        .artifact
        .map(|a| {
            obj(vec![
                ("head", opt(a.head)),
                ("current", a.current.map(J::Bool).unwrap_or(J::Null)),
                (
                    "status",
                    s(match a.status {
                        crate::msg_query::ArtifactFreshness::Current => "current",
                        crate::msg_query::ArtifactFreshness::Stale => "stale",
                        crate::msg_query::ArtifactFreshness::Unknown => "unknown",
                    }),
                ),
            ])
        })
        .unwrap_or(J::Null);
    let review = obj(vec![
        ("status", s(v.review.status)),
        ("reviewer", reviewer),
        ("artifact", artifact),
    ]);
    let u = v.token_usage;
    let turns = u
        .turns
        .into_iter()
        .map(|t| {
            let counts = t
                .tokens
                .map(|c| {
                    obj(vec![
                        ("input_count", on(c.input_count)),
                        ("output_count", on(c.output_count)),
                        ("cache_read_count", on(c.cache_read_count)),
                        ("cache_write_count", on(c.cache_write_count)),
                        ("total_count", on(c.total_count)),
                    ])
                })
                .unwrap_or(J::Null);
            obj(vec![
                ("at", t.at.map(iso_time).unwrap_or(J::Null)),
                ("agent_id", opt(t.agent_id)),
                ("task_id", opt(t.task_id)),
                ("model", opt(t.model)),
                ("tokens", counts),
                ("unknown", J::Bool(t.unknown)),
            ])
        })
        .collect();
    let known = u.coverage == wefton_contracts::usage_records::TokenIntervalCoverage::Complete;
    let coverage = match u.coverage {
        wefton_contracts::usage_records::TokenIntervalCoverage::Complete => "complete",
        wefton_contracts::usage_records::TokenIntervalCoverage::Partial => "partial",
        wefton_contracts::usage_records::TokenIntervalCoverage::Unknown => "unknown",
        wefton_contracts::usage_records::TokenIntervalCoverage::Unavailable => "unavailable",
    };
    let mut usage = obj(vec![
        ("totals", totals(u.totals, known)),
        (
            "by_agent",
            J::Array(
                u.by_agent
                    .into_iter()
                    .map(|g| group(g, "agentId"))
                    .collect(),
            ),
        ),
        (
            "by_model",
            J::Array(u.by_model.into_iter().map(|g| group(g, "model")).collect()),
        ),
        ("turns", J::Array(turns)),
    ]);
    if !known && let J::Object(fields) = &mut usage {
        fields.insert("coverage".into(), s(coverage));
        fields.insert("reasons".into(), strings(u.reasons));
    }
    let mut m = match task(v.task) {
        J::Object(m) => m,
        _ => BTreeMap::new(),
    };
    m.insert("review".into(), review);
    m.insert("token_usage".into(), usage);
    J::Object(m)
}
fn message_type(v: MessageType) -> &'static str {
    match v {
        MessageType::Info => "INFO",
        MessageType::Question => "QUESTION",
        MessageType::Answer => "ANSWER",
        MessageType::TaskAssign => "TASK_ASSIGN",
        MessageType::TaskResult => "TASK_RESULT",
        MessageType::ReviewRequest => "REVIEW_REQUEST",
        MessageType::ReviewResult => "REVIEW_RESULT",
        MessageType::Blocker => "BLOCKER",
        MessageType::ApprovalRequest => "APPROVAL_REQUEST",
        MessageType::Cancel => "CANCEL",
        MessageType::Heartbeat => "HEARTBEAT",
        MessageType::Handoff => "HANDOFF",
    }
}
fn delivery(v: DeliveryState) -> &'static str {
    match v {
        DeliveryState::Queued => "QUEUED",
        DeliveryState::Routed => "ROUTED",
        DeliveryState::Injected => "INJECTED",
        DeliveryState::Acknowledged => "ACKNOWLEDGED",
        DeliveryState::Failed => "FAILED",
        DeliveryState::Expired => "EXPIRED",
        DeliveryState::Withdrawn => "WITHDRAWN",
    }
}
pub(super) fn delivery_record(r: crate::msg_send::MessageRecord) -> J {
    let e = r.envelope;
    let policy = e
        .context_policy
        .map(|v| {
            s(match v {
                ContextPolicy::Continue => "continue",
                ContextPolicy::Compact => "compact",
                ContextPolicy::Fresh => "fresh",
            })
        })
        .unwrap_or(J::Null);
    obj(vec![
        ("id", s(r.id)),
        ("schema_version", s(e.schema_version)),
        ("message_id", s(e.message_id)),
        ("project_id", s(e.project_id)),
        ("from", s(e.from)),
        ("to", s(e.to)),
        ("type", s(message_type(e.message_type))),
        ("body", J::Object(e.body)),
        ("idempotency_key", s(e.idempotency_key)),
        ("task_id", opt(e.task_id)),
        ("thread_id", opt(e.thread_id)),
        ("correlation_id", opt(e.correlation_id)),
        (
            "priority",
            s(match e.priority {
                MessagePriority::Low => "low",
                MessagePriority::Normal => "normal",
                MessagePriority::High => "high",
                MessagePriority::Urgent => "urgent",
            }),
        ),
        ("response_required", J::Bool(e.response_required)),
        ("context_policy", policy),
        ("seq", n(r.seq)),
        ("delivery_state", s(delivery(r.delivery_state))),
        ("queued_at", iso_time(r.queued_at)),
        ("outcome", opt(r.outcome)),
    ])
}

pub(super) fn inbox(p: crate::msg_query::InboxPage) -> J {
    let rows = p
        .messages
        .into_iter()
        .map(|row| {
            let J::Object(mut fields) = delivery_record(row.record) else {
                unreachable!("delivery record is an object");
            };
            let category = match row.category {
                crate::msg_query::MessageCategory::Action => "action",
                crate::msg_query::MessageCategory::Notice => "notice",
            };
            fields.insert("category".into(), s(category));
            fields.insert("fromName".into(), opt(row.from_name));
            J::Object(fields)
        })
        .collect();
    obj(vec![
        ("messages", J::Array(rows)),
        ("nextCursor", n(p.next_cursor)),
    ])
}
pub(super) fn queue(p: crate::msg_query::QueuePage) -> J {
    let rows = p
        .items
        .into_iter()
        .map(|r| {
            obj(vec![
                ("id", s(r.id)),
                ("from", s(r.from)),
                ("type", s(message_type(r.message_type))),
                ("status", s(delivery(r.status))),
                ("seq", n(r.seq)),
                ("consuming", J::Bool(r.consuming)),
                ("mayWithdraw", J::Bool(r.may_withdraw)),
                (
                    "withdrawReason",
                    r.withdraw_reason
                        .map(|v| {
                            s(match v {
                                crate::msg_query::WithdrawRefusal::NotSender => "not_sender",
                                crate::msg_query::WithdrawRefusal::NotAuthorized => {
                                    "not_authorized"
                                }
                                crate::msg_query::WithdrawRefusal::NotWithdrawable => {
                                    "not_withdrawable"
                                }
                            })
                        })
                        .unwrap_or(J::Null),
                ),
            ])
        })
        .collect();
    obj(vec![
        ("agentId", s(p.agent_id)),
        ("items", J::Array(rows)),
        ("nextCursor", n(p.next_cursor)),
    ])
}

pub(super) fn unsupported(
    reason: &str,
    message: &str,
) -> wefton_foundation::core_error::WeftonError {
    refusal(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        reason,
        message,
    )
}

fn invalid(reason: &str, message: &str) -> wefton_foundation::core_error::WeftonError {
    refusal(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        reason,
        message,
    )
}

fn refusal(
    code: wefton_foundation::core_error::ErrorCode,
    reason: &str,
    message: &str,
) -> wefton_foundation::core_error::WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), J::String(reason.to_string()));
    wefton_foundation::core_error::wefton_error(
        code,
        message,
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

pub(super) fn summary(
    task: crate::task_lifecycle::TaskRecord,
) -> wefton_feature_ports::messages::TaskSummary {
    wefton_feature_ports::messages::TaskSummary {
        id: task.id,
        project_id: task.project_id,
        creator: task.creator,
        assignee: task.assignee,
        description: task.description,
        state: task.state,
        created_at: task.created_at,
        updated_at: task.updated_at,
    }
}

pub(super) fn parse_wait_kind(
    kind: &str,
) -> Result<crate::wait_events::WaitKind, wefton_foundation::core_error::WeftonError> {
    match kind {
        "message" => Ok(crate::wait_events::WaitKind::Message),
        "run" => Ok(crate::wait_events::WaitKind::Run),
        "any" => Ok(crate::wait_events::WaitKind::Any),
        _ => Err(invalid("invalid_wait_kind", "invalid wait kind")),
    }
}

pub(super) fn unresolved(method: &str) -> wefton_foundation::core_error::WeftonError {
    unsupported(
        &format!("{method}_owner_unresolved"),
        &format!("{method} owner unresolved"),
    )
}

pub(super) fn held(owner: &str) -> wefton_foundation::core_error::WeftonError {
    unsupported("owner_held", &format!("{owner} is held"))
}

pub(super) fn create_request(
    project_id: &str,
    actor: &str,
    description: &str,
    acceptance_criteria: &[String],
    dependencies: &[String],
    assignee_agent_id: Option<&str>,
) -> crate::task_lifecycle::TaskCreateRequest {
    crate::task_lifecycle::TaskCreateRequest {
        tier: None,
        project_id: project_id.into(),
        actor: actor.into(),
        description: description.into(),
        acceptance_criteria: acceptance_criteria.to_vec(),
        dependencies: dependencies.to_vec(),
        assignee_agent_id: assignee_agent_id.map(str::to_string),
        directive_source: None,
        meta: None,
        hops_max: None,
        // Filled by the service from the global store before insert.
        mod_snapshot: None,
    }
}

pub(super) fn report_request(
    actor: &str,
    artifacts: &[J],
    checks: &[J],
    summary: Option<&str>,
) -> crate::task_lifecycle::TaskReportRequest {
    crate::task_lifecycle::TaskReportRequest {
        actor: actor.into(),
        artifacts: artifacts.to_vec(),
        checks: checks.to_vec(),
        summary: summary.map(str::to_string),
        written_label: None,
    }
}

fn iso_time(at: std::time::SystemTime) -> J {
    match task_time::format_time(at) {
        Some(text) if task_time::decode_time(&text).is_some() => J::String(text),
        _ => J::String("1970-01-01T00:00:00.000Z".to_string()),
    }
}
