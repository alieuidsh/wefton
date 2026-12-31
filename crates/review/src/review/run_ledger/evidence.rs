//! Run-ledger evidence: attributions, evidence bodies and collect.

use super::*;

/// Deterministic reviewer-facing alias for a review author. The alias carries
/// no identity on its own; the sealed record maps it back afterwards.
pub fn author_alias(task_id: &str, request_id: &str, author_id: &str) -> String {
    let mut input = Vec::with_capacity(128);
    input.extend_from_slice(b"blind-review-v1");
    for part in [task_id, request_id, author_id] {
        input.push(0);
        input.extend_from_slice(part.as_bytes());
    }
    let digest = wefton_foundation::sha256_hex(&input);
    format!("author-{}", &digest[..12])
}

/// Seal the blind-review attribution for one review request. Idempotent for
/// the same request; a conflicting seal is refused.
pub fn seal_attribution(
    store: &dyn StorePort,
    task_id: &str,
    request_id: &str,
    author_id: &str,
    reviewer_id: &str,
    sealed_at: std::time::SystemTime,
) -> Result<String, WeftonError> {
    let alias = author_alias(task_id, request_id, author_id);
    if let Some(sealed) = sealed_outcome(store, task_id, request_id, author_id, &alias)? {
        return sealed;
    }
    let mut fields = BTreeMap::from([
        ("request_id".to_string(), text(request_id)),
        ("task_id".to_string(), text(task_id)),
        ("author_alias".to_string(), text(&alias)),
        ("author_identity".to_string(), text(author_id)),
        ("reviewer".to_string(), text(reviewer_id)),
        ("sealed_at".to_string(), encode_date(&sealed_at)),
    ]);
    let body_hash = chain_body_hash(&fields)?;
    fields.insert("ledgerBodyHash".to_string(), text(&body_hash));
    // The seal stages inside the review command: a lost chain number runs
    // the command again, and request ids are unique per run, so no second
    // seal meets this one between the check above and the commit.
    commit_chained(
        store,
        wefton_state_ports::store::AuditedChange::Insert {
            collection: BLIND_REVIEWS_COLLECTION.to_string(),
            record: InsertRecord {
                id: request_id.to_string(),
                fields,
            },
        },
        BLIND_REVIEWS_COLLECTION,
        request_id,
        &body_hash,
        &[(task_id, KIND_ATTRIBUTION)],
    )?;
    Ok(alias)
}

/// The sealed outcome for one review request when a seal row is present:
/// the alias for an identical seal, a refusal for a conflicting one.
fn sealed_outcome(
    store: &dyn StorePort,
    task_id: &str,
    request_id: &str,
    author_id: &str,
    alias: &str,
) -> Result<Option<Result<String, WeftonError>>, WeftonError> {
    let Some(existing) = store.get(BLIND_REVIEWS_COLLECTION, request_id)? else {
        return Ok(None);
    };
    let same = field_string(&existing.fields, "author_alias").as_deref() == Some(alias)
        && field_string(&existing.fields, "author_identity").as_deref() == Some(author_id)
        && field_string(&existing.fields, "task_id").as_deref() == Some(task_id);
    if same {
        return Ok(Some(Ok(alias.to_string())));
    }
    Ok(Some(Err(refuse(
        wefton_foundation::core_error::ErrorCode::Conflict,
        "review request already sealed with a different attribution",
        "blind_seal_conflict",
    ))))
}

fn decode_attribution(row: &StoredRecord) -> Option<BlindAttribution> {
    Some(BlindAttribution {
        request_id: field_string(&row.fields, "request_id")?,
        task_id: field_string(&row.fields, "task_id")?,
        author_alias: field_string(&row.fields, "author_alias")?,
        author_identity: field_string(&row.fields, "author_identity")?,
        reviewer: field_string(&row.fields, "reviewer")?,
    })
}

/// Read one sealed attribution by review request id.
pub fn sealed_attribution(
    store: &dyn StorePort,
    request_id: &str,
) -> Result<Option<BlindAttribution>, WeftonError> {
    Ok(store
        .get(BLIND_REVIEWS_COLLECTION, request_id)?
        .as_ref()
        .and_then(decode_attribution))
}

/// Read the sealed author alias for one review request, if any.
pub fn sealed_alias(
    store: &dyn StorePort,
    request_id: &str,
) -> Result<Option<String>, WeftonError> {
    Ok(sealed_attribution(store, request_id)?.map(|seal| seal.author_alias))
}

fn task_row(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
) -> Result<StoredRecord, WeftonError> {
    store
        .get(TASKS_COLLECTION, task_id)?
        .filter(|row| field_string(&row.fields, "projectId").as_deref() == Some(project))
        .ok_or_else(|| {
            refuse(
                wefton_foundation::core_error::ErrorCode::NotFound,
                "task was not found in the project",
                "run_task_scope",
            )
        })
}

fn verdict_rows(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
    view: &View,
    linked: &BTreeSet<(String, String)>,
) -> Result<Vec<crate::review::ledger::LedgerEvent>, WeftonError> {
    let mut events = Vec::new();
    let mut seen = BTreeSet::new();
    for collection in [
        crate::review::ledger::QUALITY_EVENTS_COLLECTION,
        "quality-events",
    ] {
        for row in store.list(collection, &|_| true)? {
            if field_string(&row.fields, "project_id").as_deref() != Some(project)
                || field_string(&row.fields, "task_id").as_deref() != Some(task_id)
            {
                continue;
            }
            if !seen.insert(row.id.clone()) {
                continue;
            }
            if view.excludes(collection, &row.id) {
                continue;
            }
            // A verdict with no link in the run's chain is not evidence.
            if !is_linked(linked, collection, &row.id) {
                continue;
            }
            events.push(crate::review::ledger::decode_ledger_event(&row)?);
        }
    }
    events.sort_by(|a, b| {
        (a.date, &a.event_id)
            .partial_cmp(&(b.date, &b.event_id))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    Ok(events)
}

fn run_body(task: &StoredRecord) -> JsonValue {
    let fields = &task.fields;
    let mut body = BTreeMap::new();
    // Mutable lifecycle status (state, close state) is deliberately not
    // sealed: completion changes it in the same transaction that commits
    // the anchor, and the sealed evidence must describe the run itself.
    for key in ["assignee", "reviewerAgentId", "reviewRequestMessageId"] {
        body.insert(
            key.to_string(),
            fields.get(key).cloned().unwrap_or(JsonValue::Null),
        );
    }
    for key in ["reportRevision", "reworkRound"] {
        body.insert(
            key.to_string(),
            fields.get(key).cloned().unwrap_or(JsonValue::Null),
        );
    }
    JsonValue::Object(body)
}

fn attribution_body(seal: &BlindAttribution) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("request_id".to_string(), text(&seal.request_id)),
        ("task_id".to_string(), text(&seal.task_id)),
        ("author_alias".to_string(), text(&seal.author_alias)),
        ("author_identity".to_string(), text(&seal.author_identity)),
        ("reviewer".to_string(), text(&seal.reviewer)),
    ]))
}

/// Body for one admission evidence row, written in the admission's own
/// transaction: the requirements the decision evaluated, the capability
/// result it was given, the ready flag it derived and the decision, bound
/// to that turn. `admitted` is the capability decision, nothing later.
fn admission_body(row: &StoredRecord) -> JsonValue {
    let fields = &row.fields;
    let copy = |key: &str| fields.get(key).cloned().unwrap_or(JsonValue::Null);
    JsonValue::Object(BTreeMap::from([
        ("observed".to_string(), text("turn_admission_record")),
        ("agent_id".to_string(), copy("agentId")),
        ("runtime_id".to_string(), copy("runtimeId")),
        ("runtime_version".to_string(), copy("runtimeVersion")),
        ("admitted".to_string(), copy("ready")),
        ("decision".to_string(), copy("decision")),
        ("reason".to_string(), copy("probeResult")),
        ("probe_error".to_string(), copy("probeError")),
        ("requirements".to_string(), copy("requirements")),
        ("modes".to_string(), copy("capabilityResult")),
        ("turn_id".to_string(), copy("turnId")),
        ("run_id".to_string(), copy("runId")),
        ("model".to_string(), copy("model")),
        ("recorded_at".to_string(), copy("recordedAt")),
    ]))
}

/// Body shown when an agent has no turn-admission record in this run.
fn admission_not_recorded_body(agent_id: &str, runtime_id: &str) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("observed".to_string(), text("not_recorded")),
        ("agent_id".to_string(), text(agent_id)),
        ("runtime_id".to_string(), text(runtime_id)),
        ("runtime_version".to_string(), JsonValue::Null),
        ("admitted".to_string(), JsonValue::Bool(false)),
        ("decision".to_string(), JsonValue::Null),
        ("reason".to_string(), text(ADMISSION_NOT_RECORDED)),
        ("probe_error".to_string(), JsonValue::Null),
        ("requirements".to_string(), JsonValue::Array(Vec::new())),
        ("modes".to_string(), JsonValue::Array(Vec::new())),
        ("turn_id".to_string(), JsonValue::Null),
        ("run_id".to_string(), JsonValue::Null),
        ("model".to_string(), JsonValue::Null),
        ("recorded_at".to_string(), JsonValue::Null),
    ]))
}

fn token_number(fields: &BTreeMap<String, JsonValue>, key: &str) -> JsonValue {
    match fields.get(key) {
        Some(JsonValue::Number(number)) => JsonValue::Number(*number),
        _ => JsonValue::Null,
    }
}

fn turn_body(row: &StoredRecord) -> JsonValue {
    let fields = &row.fields;
    let mut tokens = BTreeMap::new();
    for key in [
        "tokensIn",
        "tokensOut",
        "tokensCacheRead",
        "tokensCacheWrite",
        "tokensTotal",
    ] {
        tokens.insert(key.to_string(), token_number(fields, key));
    }
    for key in ["tokensSource", "tokensModel", "tokensReason"] {
        tokens.insert(
            key.to_string(),
            fields.get(key).cloned().unwrap_or(JsonValue::Null),
        );
    }
    let body = BTreeMap::from([
        (
            "kind".to_string(),
            fields.get("kind").cloned().unwrap_or(JsonValue::Null),
        ),
        (
            "task_ids".to_string(),
            fields.get("taskIds").cloned().unwrap_or(JsonValue::Null),
        ),
        (
            "task_id".to_string(),
            fields.get("taskId").cloned().unwrap_or(JsonValue::Null),
        ),
        (
            "run_id".to_string(),
            fields.get("runId").cloned().unwrap_or(JsonValue::Null),
        ),
        (
            "agent_id".to_string(),
            fields.get("agentId").cloned().unwrap_or(JsonValue::Null),
        ),
        (
            "runtime_id".to_string(),
            fields.get("runtimeId").cloned().unwrap_or(JsonValue::Null),
        ),
        (
            "model".to_string(),
            fields.get("model").cloned().unwrap_or(JsonValue::Null),
        ),
        (
            "effort".to_string(),
            fields.get("effort").cloned().unwrap_or(JsonValue::Null),
        ),
        (
            "turn_id".to_string(),
            fields.get("turnId").cloned().unwrap_or(JsonValue::Null),
        ),
        (
            "status".to_string(),
            fields.get("status").cloned().unwrap_or(JsonValue::Null),
        ),
        (
            "ok".to_string(),
            fields.get("ok").cloned().unwrap_or(JsonValue::Null),
        ),
        (
            "duration_ms".to_string(),
            fields.get("durationMs").cloned().unwrap_or(JsonValue::Null),
        ),
        ("tokens".to_string(), JsonValue::Object(tokens)),
    ]);
    JsonValue::Object(body)
}

fn approval_body_verdict(
    event: &crate::review::ledger::LedgerEvent,
    seal: Option<&BlindAttribution>,
) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("action".to_string(), text("review_verdict")),
        (
            "request_id".to_string(),
            text(&event.request_id.clone().unwrap_or_default()),
        ),
        ("artifact_id".to_string(), text(&event.artifact_id)),
        (
            "report_revision".to_string(),
            event.report_revision.map_or(JsonValue::Null, |revision| {
                JsonValue::Number(JsonNumber::Unsigned(revision))
            }),
        ),
        (
            "verdict".to_string(),
            text(match event.verdict {
                wefton_review_rules::review_directives::Verdict::Pass => "PASS",
                wefton_review_rules::review_directives::Verdict::Fail => "FAIL",
            }),
        ),
        ("reviewer".to_string(), text(&event.reviewer.identity)),
        ("author".to_string(), text(&event.author.identity)),
        (
            "author_alias".to_string(),
            seal.map_or(JsonValue::Null, |seal| text(&seal.author_alias)),
        ),
        (
            "round".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(u64::from(event.round))),
        ),
    ]))
}

fn approval_body_message(row: &StoredRecord) -> Option<JsonValue> {
    let fields = &row.fields;
    let body = match fields.get("body") {
        Some(JsonValue::Object(body)) => body.clone(),
        _ => return None,
    };
    let mut record = BTreeMap::from([
        ("action".to_string(), text("review_message")),
        ("message_id".to_string(), text(&row.id)),
        (
            "from".to_string(),
            fields.get("from").cloned().unwrap_or(JsonValue::Null),
        ),
        (
            "to".to_string(),
            fields.get("to").cloned().unwrap_or(JsonValue::Null),
        ),
        (
            "type".to_string(),
            fields.get("type").cloned().unwrap_or(JsonValue::Null),
        ),
        // Delivery progress (delivery_state, outcome) is not governance
        // evidence: closing rewrites it in the same transaction that
        // commits the anchor, and sealing it would make every completion
        // anchor stale by construction.
        (
            "queued_at".to_string(),
            fields.get("queued_at").cloned().unwrap_or(JsonValue::Null),
        ),
    ]);
    for key in ["kind", "taskId", "reportRevision"] {
        record.insert(
            format!("body_{key}"),
            body.get(key).cloned().unwrap_or(JsonValue::Null),
        );
    }
    Some(JsonValue::Object(record))
}

/// The historical fields of one decided action approval: the gated action,
/// who requested and decided it, and when it was consumed or revoked.
fn approval_body_action(row: &StoredRecord) -> JsonValue {
    let fields = &row.fields;
    let mut record = BTreeMap::from([
        ("action".to_string(), text("action_approval")),
        ("approval_id".to_string(), text(&row.id)),
    ]);
    for (key, field) in [
        ("approved_action", "action"),
        ("scope", "scope"),
        ("requested_by", "requestedBy"),
        ("rationale", "rationale"),
        ("requires_human", "requiresHuman"),
        ("decision", "decision"),
        ("decided_by", "decidedBy"),
        ("decided_at", "decidedAt"),
        ("created_at", "createdAt"),
        ("expires_at", "expiresAt"),
        ("consumed_at", "consumedAt"),
        ("consumed_task_id", "consumedTaskId"),
        ("consumed_binding_agent_id", "consumedBindingAgentId"),
        ("revoked_by", "revokedBy"),
        ("revoked_at", "revokedAt"),
    ] {
        record.insert(
            key.to_string(),
            fields.get(field).cloned().unwrap_or(JsonValue::Null),
        );
    }
    JsonValue::Object(record)
}

/// The source rows linked in this run's chain, as (collection, id).
fn chain_linked(
    store: &dyn StorePort,
    task_id: &str,
) -> Result<BTreeSet<(String, String)>, WeftonError> {
    let head = chain_head_id(task_id);
    Ok(store
        .list(LEDGER_CHAIN_COLLECTION, &|_| true)?
        .iter()
        .filter(|row| {
            row.id != head && field_string(&row.fields, "task_id").as_deref() == Some(task_id)
        })
        .filter_map(decode_chain_entry)
        .map(|entry| (entry.source_collection, entry.source_id))
        .collect())
}

/// Whether a row has a link in the run's chain. The two quality-event
/// spellings alias to one stored row, so a link under either covers it.
fn is_linked(linked: &BTreeSet<(String, String)>, collection: &str, id: &str) -> bool {
    let has = |name: &str| linked.contains(&(name.to_string(), id.to_string()));
    if collection == "quality_events" || collection == "quality-events" {
        return has("quality_events") || has("quality-events");
    }
    has(collection)
}

/// Whether one turn row was dropped for lack of a recorded task: its task
/// list was truncated, no task was recorded at turn start, and the stored
/// part of the list does not name this run. Such a row may belong to any
/// run of the project, so it is attributed to none.
fn turn_not_recorded(row: &StoredRecord, task_id: &str) -> bool {
    if field_string(&row.fields, "taskId").is_some() {
        return false;
    }
    let ids = row_task_ids(row);
    let truncated = matches!(row.fields.get("truncated"), Some(JsonValue::Bool(true)))
        || field_u64(&row.fields, "taskIdsTotal").is_some_and(|total| total as usize > ids.len());
    truncated && !ids.iter().any(|id| id == task_id)
}

fn turn_not_recorded_body(count: u64) -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("observed".to_string(), text(TURN_EVIDENCE_NOT_RECORDED)),
        (
            "reason".to_string(),
            text("truncated_turn_without_recorded_task"),
        ),
        (
            "count".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(count)),
        ),
    ]))
}

/// Collect the run's evidence records in deterministic chain order.
///
/// Turns are scoped by the task recorded at turn start, runtime evidence by
/// the admission records written at turn admission, and action approvals by
/// the consumed approval ids recorded at consumption — never by a later
/// probe or by requesting agent.
pub fn collect(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
) -> Result<Vec<ChainedBody>, WeftonError> {
    collect_view(store, project, task_id, &View::default())
}

pub(super) fn collect_view(
    store: &dyn StorePort,
    project: &str,
    task_id: &str,
    view: &View,
) -> Result<Vec<ChainedBody>, WeftonError> {
    let task = task_row(store, project, task_id)?;
    let mut bodies = vec![ChainedBody {
        kind: KIND_RUN.to_string(),
        sort_key: format!("{task_id}\0{project}"),
        body: run_body(&task),
    }];
    // Verdict and turn rows are evidence only when the run's chain links
    // them: a row merely stored beside the run is never collected.
    let linked = chain_linked(store, task_id)?;
    let events = verdict_rows(store, project, task_id, view, &linked)?;
    let seals: BTreeMap<String, BlindAttribution> = store
        .list(BLIND_REVIEWS_COLLECTION, &|_| true)?
        .iter()
        .filter(|row| !view.excludes(BLIND_REVIEWS_COLLECTION, &row.id))
        .filter_map(decode_attribution)
        .filter(|seal| seal.task_id == task_id)
        .map(|seal| (seal.request_id.clone(), seal))
        .collect();
    let mut agents = BTreeSet::new();
    if let Some(assignee) = field_string(&task.fields, "assignee") {
        agents.insert(assignee);
    }
    if let Some(reviewer) = field_string(&task.fields, "reviewerAgentId") {
        agents.insert(reviewer);
    }
    for event in &events {
        agents.insert(event.author.identity.clone());
        agents.insert(event.reviewer.identity.clone());
        bodies.push(ChainedBody {
            kind: KIND_VERDICT.to_string(),
            sort_key: format!(
                "{}\0{}",
                event
                    .date
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_nanos())
                    .unwrap_or_default(),
                event.event_id
            ),
            body: JsonValue::Object(crate::review::ledger::encode_ledger_event(event)),
        });
        bodies.push(ChainedBody {
            kind: KIND_APPROVAL.to_string(),
            sort_key: format!("verdict\0{}", event.review_id),
            body: approval_body_verdict(
                event,
                event.request_id.as_deref().and_then(|id| seals.get(id)),
            ),
        });
    }
    let mut seal_ids: Vec<&String> = seals.keys().collect();
    seal_ids.sort();
    for request_id in seal_ids {
        let seal = &seals[request_id];
        agents.insert(seal.author_identity.clone());
        agents.insert(seal.reviewer.clone());
        bodies.push(ChainedBody {
            kind: KIND_ATTRIBUTION.to_string(),
            sort_key: request_id.to_string(),
            body: attribution_body(seal),
        });
    }
    let agent_rows: BTreeMap<String, StoredRecord> = store
        .list(AGENTS_COLLECTION, &|_| true)?
        .into_iter()
        .filter(|row| field_string(&row.fields, "projectId").as_deref() == Some(project))
        .map(|row| (row.id.clone(), row))
        .collect();
    let mut admissions: Vec<StoredRecord> = store
        .list(RUNTIME_ADMISSIONS_COLLECTION, &|_| true)?
        .into_iter()
        .filter(|row| {
            field_string(&row.fields, "taskId").as_deref() == Some(task_id)
                && !view.excludes(RUNTIME_ADMISSIONS_COLLECTION, &row.id)
        })
        .collect();
    admissions.sort_by(|a, b| {
        (field_string(&a.fields, "turnId").unwrap_or_default(), &a.id)
            .cmp(&(field_string(&b.fields, "turnId").unwrap_or_default(), &b.id))
    });
    for agent_id in &agents {
        let runtime = agent_rows
            .get(agent_id)
            .and_then(|row| field_string(&row.fields, "runtimePluginId"))
            .unwrap_or_default();
        let recorded: Vec<&StoredRecord> = admissions
            .iter()
            .filter(|row| {
                field_string(&row.fields, "agentId").as_deref() == Some(agent_id.as_str())
            })
            .collect();
        if recorded.is_empty() {
            bodies.push(ChainedBody {
                kind: KIND_CAPABILITY.to_string(),
                sort_key: format!("admission\0{agent_id}"),
                body: admission_not_recorded_body(agent_id, &runtime),
            });
        }
        for row in recorded {
            bodies.push(ChainedBody {
                kind: KIND_CAPABILITY.to_string(),
                sort_key: format!(
                    "admission\0{}\0{}",
                    field_string(&row.fields, "turnId").unwrap_or_default(),
                    row.id
                ),
                body: admission_body(row),
            });
        }
    }
    let project_turns: Vec<StoredRecord> = store
        .list(HOST_RUN_RECORDS_COLLECTION, &|_| true)?
        .into_iter()
        .filter(|row| {
            field_string(&row.fields, "projectId").as_deref() == Some(project)
                && field_string(&row.fields, "action").as_deref() == Some("send_turn")
        })
        .collect();
    // Dropped truncated turns are stated once, as a count, and attributed
    // to no task: the row cannot say which run it belonged to.
    let dropped = view.turns_not_recorded.unwrap_or_else(|| {
        project_turns
            .iter()
            .filter(|row| turn_not_recorded(row, task_id))
            .count() as u64
    });
    if dropped > 0 {
        bodies.push(ChainedBody {
            kind: KIND_TURN_NOT_RECORDED.to_string(),
            sort_key: String::new(),
            body: turn_not_recorded_body(dropped),
        });
    }
    let mut turns: Vec<StoredRecord> = project_turns
        .into_iter()
        .filter(|row| {
            turn_in_scope(row, task_id)
                && is_linked(&linked, HOST_RUN_RECORDS_COLLECTION, &row.id)
                && !view.excludes(HOST_RUN_RECORDS_COLLECTION, &row.id)
        })
        .collect();
    turns.sort_by(|a, b| {
        (
            field_string(&a.fields, "runId").unwrap_or_default(),
            field_string(&a.fields, "turnId").unwrap_or_default(),
            &a.id,
        )
            .cmp(&(
                field_string(&b.fields, "runId").unwrap_or_default(),
                field_string(&b.fields, "turnId").unwrap_or_default(),
                &b.id,
            ))
    });
    for row in &turns {
        bodies.push(ChainedBody {
            kind: KIND_TURN.to_string(),
            sort_key: format!(
                "{}\0{}\0{}",
                field_string(&row.fields, "runId").unwrap_or_default(),
                field_string(&row.fields, "turnId").unwrap_or_default(),
                row.id
            ),
            body: turn_body(row),
        });
    }
    let mut messages: Vec<StoredRecord> = store
        .list(MESSAGES_COLLECTION, &|_| true)?
        .into_iter()
        .filter(|row| {
            field_string(&row.fields, "project_id").as_deref() == Some(project)
                && field_string(&row.fields, "task_id").as_deref() == Some(task_id)
        })
        .collect();
    messages.sort_by(|a, b| a.id.cmp(&b.id));
    for row in &messages {
        if let Some(body) = approval_body_message(row) {
            bodies.push(ChainedBody {
                kind: KIND_APPROVAL.to_string(),
                sort_key: format!("message\0{}", row.id),
                body,
            });
        }
    }
    // Approvals enter the run only through an `action.execute` audit
    // record of THIS run naming the consumed approval id. Who requested
    // the approval does not matter, and a consumption with no such record
    // (or one bound to another task) stays out.
    let mut executed: BTreeMap<String, String> = BTreeMap::new();
    for row in store.list(ACTION_AUDIT_COLLECTION, &|_| true)? {
        if field_string(&row.fields, "projectId").as_deref() != Some(project)
            || field_string(&row.fields, "action").as_deref() != Some("action.execute")
        {
            continue;
        }
        if let (Some(approval), Some(bound)) = (
            field_string(&row.fields, "approvalId"),
            field_string(&row.fields, "taskId"),
        ) {
            executed.insert(approval, bound);
        }
    }
    let mut action_approvals: Vec<StoredRecord> = store
        .list(APPROVALS_COLLECTION, &|_| true)?
        .into_iter()
        .filter(|row| {
            field_string(&row.fields, "projectId").as_deref() == Some(project)
                && field_string(&row.fields, "decision")
                    .as_deref()
                    .is_some_and(|decision| decision != "PENDING")
                && matches!(row.fields.get("consumedAt"), Some(JsonValue::String(_)))
                && executed.get(&row.id).map(String::as_str) == Some(task_id)
                && !view.excludes(APPROVALS_COLLECTION, &row.id)
        })
        .collect();
    action_approvals.sort_by(|a, b| a.id.cmp(&b.id));
    for row in &action_approvals {
        bodies.push(ChainedBody {
            kind: KIND_APPROVAL.to_string(),
            sort_key: format!("action\0{}", row.id),
            body: approval_body_action(row),
        });
    }
    bodies.sort_by(|a, b| {
        (kind_order(&a.kind), &a.sort_key, &a.kind).cmp(&(
            kind_order(&b.kind),
            &b.sort_key,
            &b.kind,
        ))
    });
    Ok(bodies)
}
