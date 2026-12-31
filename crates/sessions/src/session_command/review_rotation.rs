use super::*;
use wefton_contracts::runtime_list::vendor::{Vendor, vendor_of_runtime_model};
use wefton_feature_ports::launch_judge::{Unknown, advice, as_worked, judged_by_run};
use wefton_feature_ports::notice_policy::send_addressed_user_notice;
#[path = "review_outbox.rs"]
mod outbox;
fn persist_pending_rotation(
    store: &dyn StorePort,
    task_id: &str,
    revision: u64,
    part: Option<&str>,
    from_request: &str,
    from_reviewer: &str,
    to_reviewer: Option<&str>,
    history: JsonValue,
) -> Result<(), WeftonError> {
    let mut fields = std::collections::BTreeMap::new();
    fields.insert("task_id".into(), JsonValue::String(task_id.into()));
    fields.insert(
        "revision".into(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
            revision,
        )),
    );
    fields.insert(
        "part".into(),
        JsonValue::String(part.unwrap_or("_single").into()),
    );
    fields.insert(
        "from_request".into(),
        JsonValue::String(from_request.into()),
    );
    fields.insert(
        "from_reviewer".into(),
        JsonValue::String(from_reviewer.into()),
    );
    if let Some(to) = to_reviewer {
        fields.insert("to_reviewer".into(), JsonValue::String(to.into()));
    }
    fields.insert("history".into(), history);
    store.insert(
        PENDING_ROTATIONS,
        &InsertRecord {
            id: from_request.into(),
            fields,
        },
    )?;
    Ok(())
}

fn clear_pending_rotation(store: &dyn StorePort, from_request: &str) -> Result<(), WeftonError> {
    // Preserve completed intents for idempotent retries of the same miss.
    if store.get(PENDING_ROTATIONS, from_request)?.is_some() {
        store.update(PENDING_ROTATIONS, from_request, None, &mut |current| {
            current.fields.insert("done".into(), JsonValue::Bool(true));
            Ok(None)
        })?;
    }
    Ok(())
}

fn assigned_request(value: &JsonValue) -> Result<String, WeftonError> {
    if let JsonValue::Object(fields) = value
        && let Some(request) =
            text(fields, "reviewRequestMessageId").or_else(|| match fields.get("review_request") {
                Some(JsonValue::Object(r)) => text(r, "message_id"),
                _ => None,
            })
    {
        return Ok(request.to_owned());
    }
    Err(WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Conflict,
        message: "Missing replacement review request".into(),
        details: Default::default(),
    })
}

fn pending_part(
    task: &wefton_state_ports::store::StoredRecord,
    reviewer: &str,
    request: &str,
    revision: u64,
    part: Option<&str>,
) -> bool {
    let f = &task.fields;
    if text(f, "state") != Some("REPORTED")
        || f.contains_key("integratedBatch")
        || wefton_feature_ports::review_freshness::repair_confirmation_pending(f)
        || f.get("reportRevision")
            != Some(&JsonValue::Number(
                wefton_foundation::core_error::JsonNumber::Unsigned(revision),
            ))
        || f.get("reviewPartsSuperseded") == f.get("reportRevision")
        || wefton_feature_ports::review_freshness::selected_pass(f).is_some()
    {
        return false;
    }
    if let Some(name) = part {
        current_part_id(task, reviewer, request, revision).as_deref() == Some(name)
            && !matches!(f.get("reviewPartVerdicts"),Some(JsonValue::Object(done)) if done.contains_key(name))
            && text(f, "reviewPartsOid")
                .is_some_and(|oid| text(f, "tip").is_none_or(|tip| tip == oid))
    } else {
        text(f, "reviewRequestMessageId") == Some(request)
            && text(f, "reviewerAgentId") == Some(reviewer)
            && !(f.get("reviewPartsRevision") == f.get("reportRevision")
                && f.contains_key("reviewParts"))
    }
}

/// Each intent has an independent transaction. A failed send rolls back the
/// new binding and leaves just the old generation's intent to retry.
pub fn recover_review_rotations(
    services: &wefton_feature_ports::compose::ServiceHandles,
    store: &dyn StorePort,
    project: &str,
) -> Result<(), WeftonError> {
    outbox::recover(services, store, project)?;
    let pending = store.list(PENDING_ROTATIONS, &|row| {
        row.fields.get("done") != Some(&JsonValue::Bool(true))
    })?;
    for candidate in pending {
        let decides = wefton_state_ports::store::REVIEW_DECIDES;
        // Rotation assigns, so it stages the seal's chain entry: a lost
        // number runs again. Outbox and run rows are staged under their keys.
        let result = wefton_state_ports::store::project_command_retry_on_conflict(
            store,
            project,
            true,
            decides,
            || {
                let Some(row) = store.get(PENDING_ROTATIONS, &candidate.id)? else {
                    return Ok(());
                };
                if row.fields.get("done") == Some(&JsonValue::Bool(true)) {
                    return Ok(());
                }
                let retire = || clear_pending_rotation(store, &row.id);
                let f = &row.fields;
                let (
                    Some(task_id),
                    Some(from),
                    Some(to),
                    Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                        revision,
                    ))),
                ) = (
                    text(f, "task_id"),
                    text(f, "from_reviewer"),
                    text(f, "to_reviewer"),
                    f.get("revision"),
                )
                else {
                    return retire();
                };
                let Some(task) = store.get("tasks", task_id)? else {
                    return retire();
                };
                let part = text(f, "part").filter(|p| *p != "_single");
                let new = text(f, "new_request");
                let (expected, request) = new.map_or((from, row.id.as_str()), |id| (to, id));
                if text(&task.fields, "projectId") != Some(project)
                    || text(f, "from_request").is_some_and(|id| id != row.id)
                    || !pending_part(&task, expected, request, *revision, part)
                    || f.get("oid").is_some_and(|oid| {
                        Some(oid)
                            != task
                                .fields
                                .get("reviewPartsOid")
                                .or_else(|| task.fields.get("tip"))
                    })
                {
                    return retire();
                }
                let Some(leader) = services.current_leader(project)? else {
                    return Ok(());
                };
                if new.is_none()
                    && let Some(ends) = quota_wait(services, project, to)?
                {
                    let deadline = ends.as_deref().unwrap_or("unknown / 未知");
                    send_addressed_user_notice(services, &EnvelopeInput {
                        project_id: project.into(),
                        from: from.into(),
                        to: leader,
                        message_type: MessageType::Info,
                        body: [pair("text", &format!(
                            "Review for {task_id} waits for {to} until {deadline} / {task_id} 的審查等待 {to} 至 {deadline}"
                        )), pair("kind", "review_pool_wait")].into(),
                        idempotency_key: format!("review-pool-wait:{}", row.id),
                        task_id: Some(task_id.into()),
                        thread_id: None,
                        correlation_id: None,
                        priority: None,
                        response_required: None,
                        message_id: None,
                        context_policy: None,
                    })?;
                    return Ok(());
                }
                let actor = format!("agent:{leader}");
                let request = if let Some(id) = new
                    && store.get("messages", id)?.is_some()
                {
                    id.to_owned()
                } else {
                    assigned_request(
                        &services.assign_review(task_id, &actor, to, None, false, None)?,
                    )?
                };
                // Previous releases could commit a replacement message and the
                // intent's new request without an outbox. Adopt only the exact
                // live request checked above, in the transaction that queues it.
                if new == Some(request.as_str()) && store.get("review-outbox", &request)?.is_none()
                {
                    let oid = text(&task.fields, "reviewPartsOid")
                        .or_else(|| text(&task.fields, "tip"))
                        .unwrap_or_default();
                    store.insert(
                        "review-outbox",
                        &InsertRecord {
                            id: request.clone(),
                            fields: [
                                pair("projectId", project),
                                pair("task", task_id),
                                ("revision".into(), f["revision"].clone()),
                                pair("part", part.unwrap_or("_single")),
                                pair("reviewer", to),
                                pair("request", &request),
                                pair("actor", &actor),
                                pair("oid", oid),
                                pair("state", "pending"),
                            ]
                            .into(),
                        },
                    )?;
                }
                let run = services.queue_review_request(project, task_id, to, &request, &actor)?;
                // An older intent may already have delivered a message without
                // its run. Wake must see the run ID that recovery actually queued.
                if let Some(delivery) = store.get("review-outbox", &request)?
                    && (text(&delivery.fields, "runId") != Some(run.as_str())
                        || text(&delivery.fields, "state") != Some("ready"))
                {
                    store.update(
                        "review-outbox",
                        &request,
                        Some(delivery.version),
                        &mut |out| {
                            out.fields
                                .insert("runId".into(), JsonValue::String(run.clone()));
                            out.fields
                                .insert("state".into(), JsonValue::String("ready".into()));
                            Ok(None)
                        },
                    )?;
                }
                mark_rotated(store, &row.id, task_id, from, &request)?;
                retire()
            },
        );
        if let Err(error) = result {
            wefton_foundation::eprintln_clean!(
                "review rotation deferred for {}: {:?} {:?}",
                candidate.id,
                error.code,
                error.details.get("reason")
            );
        }
    }
    Ok(())
}
fn mark_rotated(
    store: &dyn StorePort,
    request: &str,
    task_id: &str,
    reviewer: &str,
    new: &str,
) -> Result<(), WeftonError> {
    let misses = JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1));
    if let Some(row) = store.get(ATTEMPTS, request)? {
        store.update(ATTEMPTS, request, Some(row.version), &mut |r| {
            r.fields.insert("misses".into(), misses.clone());
            r.fields
                .insert("rotated".into(), JsonValue::String(new.into()));
            Ok(None)
        })?;
    } else {
        store.insert(
            ATTEMPTS,
            &InsertRecord {
                id: request.into(),
                fields: [
                    pair("task_id", task_id),
                    pair("reviewer", reviewer),
                    pair("reply", ""),
                    ("misses".into(), misses),
                    pair("rotated", new),
                ]
                .into(),
            },
        )?;
    }
    Ok(())
}

/// The next reviewer. With an unknown current reviewer nobody counts as
/// another maker: a project that requires one waits, else a known maker
/// is taken first and an unknown one after it, so work goes on.
fn next_reviewer(
    current_unknown: bool,
    require: bool,
    mut eligible: Vec<(String, String)>,
    mut fallback: Vec<(bool, String, String)>,
) -> Option<(String, String)> {
    eligible.sort();
    if current_unknown {
        if require {
            return None;
        }
        fallback.sort();
        return fallback
            .into_iter()
            .next()
            .map(|(_, id, label)| (id, label));
    }
    eligible.into_iter().next()
}

#[allow(clippy::too_many_arguments)]
/// Whether the task still waits for this reviewer's verdict on this request.
pub(in crate::session_command) fn still_waits(
    store: &dyn StorePort,
    turn: &TurnRequest,
    task_id: &str,
    revision: u64,
) -> Result<bool, WeftonError> {
    let Some(task) = store.get("tasks", task_id)? else {
        return Ok(false);
    };
    if text(&task.fields, "projectId") != Some(turn.project_id.as_str()) {
        return Ok(false);
    }
    let part = current_part_id(&task, &turn.agent_id, &turn.message_id, revision);
    let given_up = matches!(
        task.fields.get(EXHAUSTED_REVISION_FIELD),
        Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(at)))
            if *at == revision && part.is_none()
    );
    Ok(!given_up
        && pending_part(
            &task,
            &turn.agent_id,
            &turn.message_id,
            revision,
            part.as_deref(),
        ))
}

pub(super) fn try_rotate_vendor(
    coordinator: &SessionCoordinator,
    store: &dyn StorePort,
    turn: &TurnRequest,
    task_id: &str,
    revision: u64,
    rotate: bool,
) -> Result<bool, WeftonError> {
    let Some(task) = store.get("tasks", task_id)? else {
        return Ok(false);
    };
    if text(&task.fields, "projectId") != Some(turn.project_id.as_str()) {
        return Ok(false);
    }
    recover_review_rotations(&coordinator._services, store, &turn.project_id)?;
    let Some(task) = store.get("tasks", task_id)? else {
        return Ok(false);
    };
    if let Some(existing) = store.get(ATTEMPTS, &turn.message_id)?
        && existing.fields.contains_key("rotated")
    {
        return Ok(true);
    }
    let author = text(&task.fields, "assignee")
        .unwrap_or_default()
        .to_owned();
    let current_reviewer = turn.agent_id.clone();
    // Recovery is scoped to one review set (revision + part),
    // not task-wide. Each part keeps its own tried chain.
    let current_part = current_part_id(&task, &current_reviewer, &turn.message_id, revision);
    if !pending_part(
        &task,
        &current_reviewer,
        &turn.message_id,
        revision,
        current_part.as_deref(),
    ) {
        return Ok(true);
    }
    let (tried_reviewers, tried_vendors) = tried_for_set(&task, revision, current_part.as_deref());
    // A set that already exhausted stays frozen; a new explicit assignment
    // starts a new generation (handled by the assign path clearing the flag).
    if let Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(exhausted))) =
        task.fields.get(EXHAUSTED_REVISION_FIELD)
        && *exhausted == revision
        && current_part.as_deref().is_none_or(|part|matches!(task.fields.get("reviewExhaustedSets"),Some(JsonValue::Array(sets)) if sets.contains(&JsonValue::String(set_part_key(revision,Some(part))))))
    {
        return Ok(true);
    }
    if store.get(PENDING_ROTATIONS, &turn.message_id)?.is_some() {
        return Ok(true);
    }
    if !rotate || wefton_feature_ports::review_freshness::repair_followup(&task.fields) {
        // A question generation stays with its reviewer: the correction
        // re-asks them instead of rotating the review away.
        return Ok(false);
    }
    let current_vendor = coordinator
        ._services
        .get_agent(&current_reviewer)
        .ok()
        .map(|agent| agent_vendor(&agent))
        .unwrap_or_else(Vendor::unknown);
    // The author counts by the model the task's work was done with.
    let worked = match store.get("agents", &author)? {
        Some(row) => Some(as_worked(store, row, Some(task_id))?),
        None => None,
    };
    let author_vendor = worked.as_ref().map_or_else(Vendor::unknown, |row| {
        vendor_of_runtime_model(
            text(&row.fields, "runtimePluginId").unwrap_or(""),
            text(&row.fields, "modelId").unwrap_or(""),
        )
    });
    let require = require_diversity(coordinator, &turn.project_id)?;
    let other_parts = parts_reviewers(&task, revision);
    let candidates = match coordinator._services.list_agent_rows(
        &turn.project_id,
        Some("IDLE"),
        Some("reviewer"),
        true,
    ) {
        Ok(rows) => rows,
        Err(_) => return Ok(false),
    };
    let mut eligible: Vec<(String, String)> = Vec::new();
    let mut waiting: Vec<(Option<String>, String, String)> = Vec::new();
    let mut unknown: Vec<(bool, String, String, String, bool)> = Vec::new();
    // With an unknown current reviewer nobody counts as another maker;
    // unless the project requires one, the best of these is taken.
    let mut fallback: Vec<(bool, String, String)> = Vec::new();
    if let Some(row) = worked.as_ref().filter(|_| author_vendor.is_unknown()) {
        unknown.push((
            true,
            author.clone(),
            text(&row.fields, "runtimePluginId")
                .unwrap_or("unset")
                .into(),
            text(&row.fields, "modelId").unwrap_or("unset").into(),
            !judged_by_run(row),
        ));
    }
    for row in candidates {
        let JsonValue::Object(fields) = &row else {
            continue;
        };
        let id = match fields.get("id").or_else(|| fields.get("agentId")) {
            Some(JsonValue::String(id)) => id.clone(),
            _ => continue,
        };
        if id == current_reviewer || id == author {
            continue;
        }
        if tried_reviewers.contains(&id) || other_parts.contains(&id) {
            continue;
        }
        if text(fields, "projectId") != Some(turn.project_id.as_str())
            || text(fields, "role") != Some("reviewer")
            || text(fields, "status") == Some("RETIRED")
        {
            continue;
        }
        let vendor = agent_vendor(&row);
        // A candidate whose vendor is unknown can never prove it
        // differs from the current reviewer, the author, or a tried
        // vendor, so it is never eligible. It is named in the
        // exhaustion notice instead, with the command that helps.
        if vendor.is_unknown() {
            if quota_wait(&coordinator._services, &turn.project_id, &id)?.is_some() {
                continue;
            }
            unknown.push((
                false,
                id.clone(),
                text(fields, "runtimePluginId")
                    .unwrap_or("unset")
                    .to_owned(),
                text(fields, "modelId").unwrap_or("unset").to_owned(),
                true,
            ));
            fallback.push((true, id, String::new()));
            continue;
        }
        if !current_vendor.is_unknown() && !Vendor::differs(&vendor, &current_vendor) {
            continue;
        }
        if !author_vendor.is_unknown() && !Vendor::differs(&vendor, &author_vendor) {
            continue;
        }
        // Stored tried-vendor labels parse back into vendors; labels
        // from before (runtime, model) vendors that parse to Unknown
        // cannot exclude anybody (the tried reviewer ids still do).
        let tried_before = tried_vendors
            .iter()
            .map(|tried| Vendor::from_label(tried))
            .filter(|tried| !tried.is_unknown())
            .any(|tried| !Vendor::differs(&vendor, &tried));
        if tried_before {
            continue;
        }
        let label = vendor
            .label()
            .map(|label| label.into_string())
            .unwrap_or_default();
        let held = quota_wait(&coordinator._services, &turn.project_id, &id)?;
        if held.is_none() {
            fallback.push((false, id.clone(), label.clone()));
        }
        let cross = coordinator._services.cross_vendor(task_id, &id);
        match cross {
            Ok(true) => {}
            Ok(false) => continue,
            Err(error) if error.code == wefton_foundation::core_error::ErrorCode::Unsupported => {}
            Err(_) => continue,
        }
        if let Some(ends_at) = held {
            waiting.push((ends_at, id, label));
        } else {
            eligible.push((id, label));
        }
    }
    if current_vendor.is_unknown() && require {
        let agent = coordinator._services.get_agent(&current_reviewer).ok();
        let value = |key: &str| match &agent {
            Some(JsonValue::Object(fields)) => text(fields, key).unwrap_or("unset").to_owned(),
            _ => "unset".into(),
        };
        unknown.insert(
            0,
            (
                false,
                current_reviewer.clone(),
                value("runtimePluginId"),
                value("modelId"),
                true,
            ),
        );
    }
    let next =
        next_reviewer(current_vendor.is_unknown(), require, eligible, fallback).or_else(|| {
            waiting
                .into_iter()
                .min_by(|left, right| {
                    (left.0.is_none(), &left.0, &left.1).cmp(&(
                        right.0.is_none(),
                        &right.0,
                        &right.1,
                    ))
                })
                .map(|(_, id, label)| (id, label))
        });
    let Some((next_reviewer, next_vendor)) = next else {
        // No eligible alternative freezes the set and escalates
        // exhaustion immediately, even on the first miss. Same-reviewer
        // correction is replaced, never a fallback for exhaustion.
        let pending = pending_parts_for_revision(&task, revision);
        wefton_state_ports::store::project_command(store, &turn.project_id, true, || {
            if !store
                .get("tasks", task_id)?
                .is_some_and(|live| live.version == task.version)
            {
                return Ok(());
            }
            send_exhaustion(
                coordinator,
                store,
                turn,
                task_id,
                revision,
                current_part.as_deref(),
                &pending,
                &tried_reviewers,
                &tried_vendors,
                &unknown,
            )
        })?;
        return Ok(true);
    };
    let Some(_) = coordinator._services.current_leader(&turn.project_id)? else {
        return Ok(false);
    };
    // Persist a recoverable pending rotation before external
    // effects. Reassignment, run queueing and manifest updates must not leave
    // a replacement assigned without a runnable turn.
    let old_vendor = current_vendor
        .label()
        .map(|label| label.into_string())
        .unwrap_or_default();
    let mut reviewers = tried_reviewers.clone();
    let mut vendors = tried_vendors.clone();
    if !reviewers.contains(&current_reviewer) {
        reviewers.push(current_reviewer.clone())
    }
    if !old_vendor.is_empty() && !vendors.contains(&old_vendor) {
        vendors.push(old_vendor)
    }
    let history = JsonValue::Object(
        [
            (
                "reviewers".into(),
                JsonValue::Array(reviewers.iter().cloned().map(JsonValue::String).collect()),
            ),
            (
                "vendors".into(),
                JsonValue::Array(vendors.iter().cloned().map(JsonValue::String).collect()),
            ),
        ]
        .into(),
    );
    wefton_state_ports::store::project_command(store, &turn.project_id, true, || {
        let Some(live) = store.get("tasks", task_id)? else {
            return Ok(());
        };
        if !pending_part(
            &live,
            &current_reviewer,
            &turn.message_id,
            revision,
            current_part.as_deref(),
        ) {
            return Ok(());
        }
        if store.get(PENDING_ROTATIONS, &turn.message_id)?.is_some() {
            return Ok(());
        }
        persist_pending_rotation(
            store,
            task_id,
            revision,
            current_part.as_deref(),
            &turn.message_id,
            &current_reviewer,
            Some(&next_reviewer),
            history.clone(),
        )?;
        if let Some(oid) = live
            .fields
            .get("reviewPartsOid")
            .or_else(|| live.fields.get("tip"))
        {
            store.update(PENDING_ROTATIONS, &turn.message_id, None, &mut |row| {
                row.fields.insert("oid".into(), oid.clone());
                Ok(None)
            })?;
        }
        Ok(())
    })?;
    recover_review_rotations(&coordinator._services, store, &turn.project_id)?;
    if !store
        .get(ATTEMPTS, &turn.message_id)?
        .is_some_and(|r| r.fields.contains_key("rotated"))
    {
        return Ok(true);
    }
    audit(
        coordinator,
        turn,
        "review.verdict_rotation",
        [
            pair("task", task_id),
            pair("request", &turn.message_id),
            pair("from", &current_reviewer),
            pair("to", &next_reviewer),
            pair("vendor", &next_vendor),
            pair("outcome", "rotated"),
        ]
        .into(),
    );
    Ok(true)
}

fn quota_wait(
    services: &wefton_feature_ports::compose::ServiceHandles,
    project: &str,
    agent: &str,
) -> Result<Option<Option<String>>, WeftonError> {
    use wefton_feature_ports::sessions::{SeatStartStatus, SessionService};
    // A seat check that cannot answer names no wait: rotation proceeds
    // as before, and turn admission still enforces any hold.
    let status = match services.check_seat_start(project, agent) {
        Ok(status) => status,
        Err(error) if error.code == wefton_foundation::core_error::ErrorCode::Unsupported => {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    Ok(match status {
        SeatStartStatus::Cannot { code, ends_at, .. }
            if matches!(
                code.as_str(),
                "runtime_quota_held" | "runtime_rate_held" | "turn_quota_held"
            ) =>
        {
            Some(ends_at)
        }
        _ => None,
    })
}

fn require_diversity(coordinator: &SessionCoordinator, project: &str) -> Result<bool, WeftonError> {
    let row = coordinator._store.store().get("projects", project)?;
    let policy = row.as_ref().and_then(|row| row.fields.get("policy"));
    Ok(wefton_feature_ports::launch_judge::diversity(policy) == Some("require"))
}

#[allow(clippy::too_many_arguments)]
fn send_exhaustion(
    coordinator: &SessionCoordinator,
    store: &dyn StorePort,
    turn: &TurnRequest,
    task_id: &str,
    revision: u64,
    part: Option<&str>,
    pending_parts: &[String],
    tried_reviewers: &[String],
    tried_vendors: &[String],
    unknown: &[(bool, String, String, String, bool)],
) -> Result<(), WeftonError> {
    // One notice per review set and part, not per request.
    // A new revision or an explicit reassignment (which clears the flag in
    // the assign path) starts a new generation.
    if let Some(task) = store.get("tasks", task_id)?
        && let Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
            exhausted,
        ))) = task.fields.get(EXHAUSTED_REVISION_FIELD)
        && *exhausted == revision
        && part.is_none()
    {
        return Ok(());
    }
    let key = match part {
        Some(part) => format!("review-exhausted:{task_id}:{revision}:part:{part}"),
        None => format!("review-exhausted:{task_id}:{revision}"),
    };
    let id = stable_message_id(&key);
    let requester = requester(store, task_id, &turn.message_id)?;
    let mut tried_list: Vec<String> = if tried_vendors.is_empty() {
        tried_reviewers.to_vec()
    } else {
        tried_vendors.to_vec()
    };
    if tried_list.is_empty() {
        tried_list.push(turn.agent_id.clone());
    }
    tried_list.truncate(8);
    let tried_text: String = tried_list.join(",").chars().take(200).collect();
    let mut parts = pending_parts.to_vec();
    if parts.is_empty() {
        // Single-review sets still name the exhausted scope for the runner.
        parts.push("_single".to_string());
    }
    parts.truncate(4);
    let command = if let Some(part) = part {
        let row = store.get("tasks", task_id)?;
        let area = row
            .as_ref()
            .and_then(|r| match r.fields.get("reviewParts") {
                Some(JsonValue::Object(entries)) => match entries.get(part) {
                    Some(JsonValue::Object(entry)) => text(entry, "area"),
                    _ => None,
                },
                _ => None,
            })
            .unwrap_or("<area>");
        wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign"])
            .arg(task_id)
            .flag("project", &turn.project_id)
            .flag_raw("reviewer", "<agent>")
            .flag("part", part)
            .flag_or_placeholder("area", area, "<area>")
            .to_string()
    } else {
        wefton_foundation::next_command::PrintedCommand::wefton(&["review", "assign"])
            .arg(task_id)
            .flag("project", &turn.project_id)
            .flag_raw("reviewer", "<agent>")
            .to_string()
    };
    // Whoever is left out because its vendor is not known is named
    // here, one sentence each, with the commands that help.
    let mut unknown_en: Vec<String> = Vec::new();
    let mut unknown_zh: Vec<String> = Vec::new();
    for (author, agent, runtime, model, set_model) in unknown.iter().take(4) {
        let (en, zh) = advice(
            &Unknown {
                author: *author,
                agent,
                runtime,
                model,
                set_model: *set_model,
            },
            Some(task_id),
            &turn.project_id,
        );
        unknown_en.push(en);
        unknown_zh.push(zh);
    }
    let unknown_text_en = if unknown_en.is_empty() {
        String::new()
    } else {
        format!(" {}", unknown_en.join("; "))
    };
    let unknown_text_zh = if unknown_zh.is_empty() {
        String::new()
    } else {
        format!(" {}", unknown_zh.join("；"))
    };
    let text_body = format!(
        "Review for task {task_id} has no eligible vendor left (tried {tried_text}).{unknown_text_en} Assign another reviewer or stop the review: `{command}` / 任務 {task_id} 已無可用審查廠商（已試 {tried_text}）。{unknown_text_zh}請指派其他審查者或停止審查：`{command}`",
    );
    if store.get("messages", &id)?.is_none() && store.get("messages-archive", &id)?.is_none() {
        let input = EnvelopeInput {
            project_id: turn.project_id.clone(),
            from: turn.agent_id.clone(),
            to: requester,
            message_type: MessageType::Blocker,
            body: [
                pair("text", &text_body),
                pair("kind", "review_no_verdict"),
                pair("task", task_id),
                pair("taskId", task_id),
                pair("reason", "review_vendor_exhausted"),
                pair("tried", &tried_text),
                (
                    "triedVendors".into(),
                    JsonValue::Array(tried_list.iter().cloned().map(JsonValue::String).collect()),
                ),
                (
                    "revision".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                        revision,
                    )),
                ),
                (
                    "reportRevision".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                        revision,
                    )),
                ),
                (
                    "parts".into(),
                    JsonValue::Array(parts.iter().cloned().map(JsonValue::String).collect()),
                ),
                pair("next", "assign_or_stop"),
                (
                    "hops".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(0)),
                ),
            ]
            .into(),
            idempotency_key: key.clone(),
            task_id: Some(task_id.into()),
            thread_id: None,
            correlation_id: Some(turn.message_id.clone()),
            priority: None,
            response_required: Some(true),
            message_id: Some(id),
            context_policy: None,
        };
        send_addressed_user_notice(coordinator._services.as_ref(), &input)?;
    }
    // Freeze the set so timers and further automatic rotations stop; an
    // explicit reassignment clears this flag (see assign lifecycle).
    store.update("tasks", task_id, None, &mut |record| {
        if let JsonValue::Array(sets) = record
            .fields
            .entry("reviewExhaustedSets".to_string())
            .or_insert(JsonValue::Array(vec![]))
        {
            let key = JsonValue::String(set_part_key(revision, part));
            if !sets.contains(&key) {
                sets.push(key)
            }
        }
        record.fields.insert(
            EXHAUSTED_REVISION_FIELD.into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                revision,
            )),
        );
        record.fields.insert(
            EXHAUSTED_PARTS_FIELD.into(),
            JsonValue::Array(parts.iter().cloned().map(JsonValue::String).collect()),
        );
        Ok(None)
    })?;
    if let Some(row) = store.get(ATTEMPTS, &turn.message_id)? {
        let mut next = row.clone();
        next.fields.insert(
            "misses".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(2)),
        );
        store.update(ATTEMPTS, &row.id, None, &mut |current| {
            *current = next.clone();
            Ok(None)
        })?;
    } else {
        store.insert(
            ATTEMPTS,
            &InsertRecord {
                id: turn.message_id.clone(),
                fields: [
                    pair("task_id", task_id),
                    pair("reviewer", &turn.agent_id),
                    pair("reply", ""),
                    (
                        "misses".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(2)),
                    ),
                ]
                .into(),
            },
        )?;
    }
    audit(
        coordinator,
        turn,
        "review.verdict_correction",
        [
            pair("task", task_id),
            pair("request", &turn.message_id),
            pair("outcome", "no_verdict"),
        ]
        .into(),
    );
    Ok(())
}

#[cfg(test)]
mod next_reviewer_tests {
    use super::next_reviewer;

    #[test]
    fn an_unknown_current_reviewer_counts_nobody_as_another_maker() {
        let known = || vec![("b".to_owned(), "xai".to_owned())];
        let all = || {
            vec![
                (true, "a".to_owned(), String::new()),
                (false, "b".to_owned(), "xai".to_owned()),
            ]
        };
        assert_eq!(next_reviewer(true, true, known(), all()), None);
        // Without the requirement the known maker comes first, else the
        // unknown one, so the review does not stop.
        let taken = next_reviewer(true, false, Vec::new(), all());
        assert_eq!(taken.map(|(id, _)| id).as_deref(), Some("b"));
        let only = vec![(true, "a".to_owned(), String::new())];
        let taken = next_reviewer(true, false, Vec::new(), only.clone());
        assert_eq!(taken.map(|(id, _)| id).as_deref(), Some("a"));
        assert_eq!(next_reviewer(false, false, Vec::new(), only), None);
    }
}
