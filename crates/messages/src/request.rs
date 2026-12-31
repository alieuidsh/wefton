//! All writers contribute request effects to their existing project transaction.
//! A route owner, its wake watcher and crash recovery may observe the same exit.
//! Only the owner still holding the request in Runs can count that exit.
use crate::tasks_messages::{
    recovery_settlement::ROUTE_RUN_ID,
    route_owner::{ROUTE_TURN, WAKE_FAILURES, bounded, error, field},
};
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::request::{COLLECTION, Event, Kind, Mark, Row, State, step, words};
use wefton_feature_ports::{
    request::{decode, encode, retired},
    required_checks::{number, object, string},
    review_freshness::{REPAIR_WORKER, repair_confirmation_request},
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::{
    leader_inbox::{self, Notice},
    store::{AuditedChange, StorePort, StoredRecord, project_lock::ProjectLock},
};

pub type FolderMark =
    fn(&dyn StorePort, &StoredRecord) -> Result<Option<(String, String)>, WeftonError>;
static FOLDER: std::sync::OnceLock<FolderMark> = std::sync::OnceLock::new();

/// The executable supplies its bounded, identity-checked Git reader.
pub fn install_folder_reader(read: FolderMark) {
    let _ = FOLDER.set(read);
}

/// A runner opened directly on one project has no global registry. In that
/// view there is no registered path to inspect. Never infer a path from
/// the workspace, or mistake a read failure for a missing registration.
pub fn project_registration(
    root: &dyn StorePort,
    project: &str,
) -> Result<Option<StoredRecord>, WeftonError> {
    match root.get("projects", project) {
        Err(error)
            if error.code == ErrorCode::InvalidInput
                && error.message == "collection requires a different store scope" =>
        {
            Ok(None)
        }
        result => result,
    }
}

fn body<'a>(row: &'a StoredRecord, name: &str) -> Option<&'a str> {
    string(object(row.fields.get("body")?)?, name)
}

fn initial(message: &StoredRecord, agent: Option<&StoredRecord>) -> Row {
    let kind = match body(message, "kind") {
        Some("repair_confirmation") => Kind::Confirmation,
        Some("rework_request") => Kind::Rework,
        Some("review_request") => Kind::Review,
        _ if message.id.starts_with("repair-confirm:") => Kind::Confirmation,
        _ if field(message, "type") == Some("REVIEW_REQUEST") => Kind::Review,
        _ if agent.and_then(|a| field(a, "role")) == Some("dispatcher") => Kind::Dispatcher,
        _ if agent.and_then(|a| field(a, "role")) == Some("researcher") => Kind::Researcher,
        Some("task_rework" | "worker_completion" | "loopguard_followup") => Kind::Work,
        _ if field(message, "type") == Some("TASK_ASSIGN") => Kind::Work,
        _ => Kind::Question,
    };
    Row {
        id: message.id.clone(),
        project_id: field(message, "project_id").unwrap_or_default().into(),
        kind,
        part: body(message, "reviewPart")
            .filter(|p| *p != "_single")
            .map(str::to_owned),
        agent_id: field(message, "to").unwrap_or_default().into(),
        task_id: field(message, "task_id").map(str::to_owned),
        leader_seq: number(&message.fields, "seq").unwrap_or_default(),
        ..Row::default()
    }
}

/// Re-evaluate the binding, including the exact review part or the verdict
/// that issued this rework. A FAIL belongs to the review, never its repair.
pub fn wanted(
    store: &dyn StorePort,
    message: &StoredRecord,
    row: &Row,
) -> Result<bool, WeftonError> {
    if field(message, "project_id") != Some(&row.project_id)
        || field(message, "to") != Some(&row.agent_id)
        || field(message, "task_id") != row.task_id.as_deref()
        || matches!(
            field(message, "delivery_state"),
            Some("WITHDRAWN" | "EXPIRED" | "ACKNOWLEDGED")
        )
    {
        return Ok(false);
    }
    let Some(task_id) = &row.task_id else {
        return Ok(!matches!(
            row.kind,
            Kind::Review | Kind::Confirmation | Kind::Rework
        ));
    };
    let Some(task) = store.get("tasks", task_id)? else {
        return Ok(false);
    };
    let t = &task.fields;
    let state = field(&task, "state");
    if matches!(
        state,
        Some("DONE" | "CLOSED" | "DROPPED" | "CANCELLED" | "FAILED")
    ) || field(&task, "projectId").is_some_and(|p| p != row.project_id)
        || number(&message.fields, "ownerEpoch")
            .is_some_and(|epoch| epoch != number(t, "ownerEpoch").unwrap_or(0))
    {
        return Ok(false);
    }
    let worker = field(&task, "assignee") == Some(&row.agent_id);
    Ok(match row.kind {
        Kind::Work => {
            worker
                && matches!(
                    state,
                    Some("PENDING" | "READY" | "ASSIGNED" | "IN_PROGRESS")
                )
        }
        Kind::Rework => {
            worker
                && state == Some("IN_PROGRESS")
                && field(&task, "lastReworkReviewId").is_some_and(|review| {
                    let key =
                        wefton_review_rules::review_directives::rework_request_key(task_id, review);
                    field(message, "idempotency_key") == Some(&key)
                })
        }
        Kind::Confirmation => {
            worker
                && state == Some("REPORTED")
                && field(&task, REPAIR_WORKER) == Some(&row.agent_id)
                && repair_confirmation_request(t).as_ref() == Some(&row.id)
        }
        Kind::Review => {
            if state != Some("REPORTED")
                || t.contains_key("integratedBatch")
                || wefton_feature_ports::task_wait::review_by_request(store, &row.id)?.is_some()
                || wefton_feature_ports::review_freshness::selected_pass(t).is_some()
            {
                return Ok(false);
            }
            let revision = number(t, "reportRevision").unwrap_or(1);
            if let Some(part) = &row.part {
                number(t, "reviewPartsRevision") == Some(revision)
                    && number(t, "reviewPartsSuperseded") != Some(revision)
                    && !t
                        .get("reviewPartVerdicts")
                        .and_then(object)
                        .is_some_and(|done| done.contains_key(part))
                    && t.get("reviewParts")
                        .and_then(object)
                        .and_then(|parts| parts.get(part))
                        .and_then(object)
                        .is_some_and(|binding| {
                            string(binding, "request") == Some(&row.id)
                                && string(binding, "reviewer") == Some(&row.agent_id)
                        })
            } else {
                number(t, "reviewPartsRevision") != Some(revision)
                    && field(&task, "reviewRequestMessageId") == Some(&row.id)
                    && field(&task, "reviewerAgentId") == Some(&row.agent_id)
            }
        }
        Kind::Question | Kind::Dispatcher | Kind::Researcher => true,
    })
}

fn correspondence(
    store: &dyn StorePort,
    message: &StoredRecord,
    row: &Row,
) -> Result<(u64, Option<String>), WeftonError> {
    let leader = leader_inbox::leader_of_record(store, &row.project_id)?;
    let seq = number(&message.fields, "seq").unwrap_or_default();
    let mut word = row.leader_seq.max(seq);
    let mut answer = None;
    let mut latest = seq;
    for m in bounded(
        store,
        "messages",
        &|m| {
            if m.id == row.id
                || body(m, "kind") == Some("request_exit")
                || field(m, "project_id") != Some(&row.project_id)
                || field(m, "task_id") != row.task_id.as_deref()
                || number(&m.fields, "seq").unwrap_or_default() <= seq
            {
                return false;
            }
            let directed = body(m, "inReplyTo")
                .or_else(|| field(m, "correlation_id").filter(|id| *id != m.id));
            if let Some(id) = directed {
                return id == row.id;
            }
            row.task_id.is_some()
                && row.part.is_none()
                && !matches!(field(m, "type"), Some("TASK_ASSIGN" | "REVIEW_REQUEST"))
                && !matches!(
                    body(m, "kind"),
                    Some(
                        "review_request" | "rework_request" | "repair_confirmation" | "wake_failed"
                    )
                )
                && (field(m, "from") == Some(&row.agent_id)
                    || field(m, "to") == Some(&row.agent_id))
        },
        4096,
    )? {
        let from = field(&m, "from").unwrap_or_default();
        let seq = number(&m.fields, "seq").unwrap_or_default();
        if field(&m, "to") == Some(&row.agent_id)
            && (Some(from) == leader.as_deref()
                || wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
                    actor: from,
                    leader_id: leader.as_deref(),
                }))
        {
            word = word.max(seq);
        }
        if from == row.agent_id
            && seq > latest
            && let Some(text) = body(&m, "text").filter(|v| !v.is_empty())
        {
            latest = seq;
            answer = Some(wefton_foundation::sha256_hex(text.as_bytes()));
        }
    }
    Ok((word, answer))
}

fn observe(
    store: &dyn StorePort,
    root: &dyn StorePort,
    message: &StoredRecord,
    agent: Option<&StoredRecord>,
    mut row: Row,
    now: u64,
    folder: bool,
) -> Result<Row, WeftonError> {
    let (word, answer) = correspondence(store, message, &row)?;
    row = step(row, Event::NewWord(word), now).0;
    let mut mark: Mark = row.work_mark.clone();
    if let Some(answer) = answer {
        mark.answer = answer;
    }
    if folder {
        if let Some(task) = &row.task_id
            && let Some(t) = store.get("tasks", task)?
            && let Some(tip) = field(&t, "tip")
        {
            mark.tip = tip.into();
        }
        if let (Some(reader), Some(seat)) = (FOLDER.get(), agent)
            && let Some((tip, digest)) = reader(root, seat)?
        {
            mark.tip = tip;
            mark.folder = digest;
        }
    }
    Ok(step(row, Event::Progress(mark), now).0)
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

/// Only the reservation for this request can change. Ambiguous history
/// never creates two runnable reservations. The route proof may have
/// already staged its run in this batch.
fn project_run(
    store: &dyn StorePort,
    message: &StoredRecord,
    row: &Row,
    writes: &mut Vec<AuditedChange>,
) -> Result<(), WeftonError> {
    let (status, reason) = match row.state {
        State::Runs => ("running", None),
        State::Done => ("completed", Some("reply_settled")),
        State::Unwanted => ("interrupted", Some("superseded")),
        State::Queued => ("queued", None),
        State::Stopped | State::Waits => ("interrupted", Some(row.cause.as_str())),
        State::Held => return Ok(()),
    };
    let mut candidates = bounded(
        store,
        "runs",
        &|run| {
            let previous = field(run, "status");
            field(run, "requestMessageId") == Some(&row.id)
                && field(run, "projectId").is_none_or(|p| p == row.project_id)
                && field(run, "agentId").is_none_or(|a| a == row.agent_id)
                && previous != Some(status)
                && match row.state {
                    State::Queued => matches!(previous, Some("running" | "interrupted" | "failed")),
                    State::Runs => previous == Some("queued"),
                    _ => matches!(previous, Some("running" | "queued")),
                }
        },
        64,
    )?;
    if candidates.len() > 1 {
        if let Some(owner) = field(message, ROUTE_RUN_ID) {
            candidates.retain(|run| run.id == owner || field(run, "runId") == Some(owner));
        } else if row.terminal() {
            // A verdict can be recorded directly before a route is claimed.
            // Future reservations have never run and cannot be completed.
            candidates.retain(|run| field(run, "status") == Some("running"));
            if candidates.is_empty() {
                return Ok(());
            }
        }
        if candidates.len() != 1 {
            return Err(error(ErrorCode::Conflict, "ambiguous_request_run"));
        }
    }
    if let Some(mut run) = candidates.pop() {
        if writes.iter().any(|change| matches!(change,AuditedChange::Replace{collection,record} if collection=="runs" && record.id==run.id)){
            return Ok(())
        }
        run.fields.insert("status".into(), text(status));
        if let Some(reason) = reason {
            run.fields.insert("endReason".into(), text(reason));
        } else {
            run.fields.remove("endReason");
        }
        writes.push(AuditedChange::Replace {
            collection: "runs".into(),
            record: run,
        });
    }
    Ok(())
}

/// Dispatch and recovery carry their own queue metadata in a replacement.
/// Keep it in the same transaction as the release. A cap reached while
/// returning the route wins over that proposed queue projection.
pub fn release_to_queue(
    store: &dyn StorePort,
    lock: &ProjectLock,
    mut queued: StoredRecord,
    now: u64,
    writes: &mut Vec<AuditedChange>,
) -> Result<(), WeftonError> {
    if field(&queued, "delivery_state") != Some("QUEUED") {
        return Err(error(ErrorCode::Conflict, "request_not_queued"));
    }
    let row = commit_request(store, lock, &queued, Event::Released, now, writes)?;
    if matches!(row.state, State::Queued | State::Held) {
        queued.fields.remove(ROUTE_RUN_ID);
        writes.push(AuditedChange::Replace {
            collection: "messages".into(),
            record: queued,
        });
    } else if row.state != State::Stopped {
        return Err(error(ErrorCode::Conflict, "request_not_releasable"));
    }
    Ok(())
}

/// Append every consequence to the *same* transaction as the caller's
/// route claim / release, dispatch CAS, reply receipt or review audit.
/// The caller owns the lock until publication and must propagate errors.
pub fn commit_request(
    store: &dyn StorePort,
    lock: &ProjectLock,
    message: &StoredRecord,
    event: Event,
    now: u64,
    writes: &mut Vec<AuditedChange>,
) -> Result<Row, WeftonError> {
    commit_with_worktree(store, store, lock, message, event, now, writes)
}

/// Route transitions also need the project registration in the root
/// store. Only the project store participates in the write transaction.
pub fn commit_with_worktree(
    store: &dyn StorePort,
    root: &dyn StorePort,
    lock: &ProjectLock,
    message: &StoredRecord,
    mut event: Event,
    now: u64,
    writes: &mut Vec<AuditedChange>,
) -> Result<Row, WeftonError> {
    let prior = store.get(COLLECTION, &message.id)?;
    let agent = match field(message, "to") {
        Some(id) => store.get("agents", id)?,
        None => None,
    };
    let mut row = match &prior {
        Some(record) => decode(record)?,
        None => initial(message, agent.as_ref()),
    };
    if lock.project() != row.project_id {
        return Err(error(ErrorCode::Conflict, "request_project_changed"));
    }
    let original = row.clone();
    let released = matches!(event, Event::Released);
    let prefailed =
        matches!(event, Event::Refused(_)) && field(message, "delivery_state") == Some("FAILED");
    let start = matches!(event, Event::Started(_));
    let retry = matches!(event, Event::Retry);
    let broken = matches!(event, Event::Broken(_) | Event::Exited { .. });
    if broken
        || matches!(event, Event::Tick | Event::Retry | Event::HoldOver)
        || start && row.broken_ms.is_some()
    {
        if !wanted(store, message, &row)? {
            event = Event::Unwanted;
        } else if agent.as_ref().is_some_and(retired) {
            event = Event::SeatChanged;
        }
    }
    let broken = matches!(event, Event::Broken(_) | Event::Exited { .. });
    if broken && !matches!(row.state, State::Runs | State::Queued) {
        return Ok(row);
    }
    if broken || matches!(event, Event::Started(_) | Event::Tick) {
        let folder = !matches!(event, Event::Tick);
        row = observe(store, root, message, agent.as_ref(), row, now, folder)?;
    }
    if broken && row.state == State::Queued {
        // A routed request first observed during recovery still owns a start.
        row = step(
            row,
            Event::Started(field(message, ROUTE_TURN).unwrap_or(&message.id).into()),
            now,
        )
        .0;
    }
    let (row, effects) = step(row, event, now);
    if (start && !effects.start) || (retry && !effects.queue) {
        return Err(error(ErrorCode::Conflict, "request_not_startable"));
    }
    if prior.is_some() && row == original && !effects.queue {
        if released && row.state == State::Queued {
            project_run(store, message, &row, writes)?;
        }
        return Ok(row);
    }
    let record = encode(&row)?;
    writes.push(match prior {
        Some(prior) => AuditedChange::Replace {
            collection: COLLECTION.into(),
            record: StoredRecord {
                fields: record.fields,
                ..prior
            },
        },
        None => AuditedChange::Insert {
            collection: COLLECTION.into(),
            record,
        },
    });
    let withdraw = row.state == State::Unwanted
        && !matches!(
            field(message, "delivery_state"),
            Some("WITHDRAWN" | "ACKNOWLEDGED" | "EXPIRED")
        );
    let projected = effects.queue && released && field(message, "delivery_state") == Some("QUEUED");
    if (effects.fail || effects.queue || withdraw) && !prefailed && !projected {
        let mut changed = message.clone();
        if effects.queue {
            wefton_task_rules::msg_state::retry_fields(
                &mut changed.fields,
                UNIX_EPOCH + Duration::from_millis(now),
            );
            if released {
                changed
                    .fields
                    .insert("outcome".into(), text("route_released"));
            }
            for key in ["wake_failed", "routed_at", "injected_at", ROUTE_RUN_ID] {
                changed.fields.remove(key);
            }
        } else if row.state == State::Unwanted {
            changed
                .fields
                .insert("delivery_state".into(), text("WITHDRAWN"));
            changed.fields.insert("outcome".into(), text("superseded"));
        } else {
            changed
                .fields
                .insert("delivery_state".into(), text("FAILED"));
            changed
                .fields
                .insert("wake_failed".into(), JsonValue::Bool(true));
            if let Some(at) =
                crate::msg_send::message_time::format_time(UNIX_EPOCH + Duration::from_millis(now))
            {
                changed.fields.insert("failed_at".into(), text(&at));
            }
            changed.fields.insert("outcome".into(), text(&row.cause));
        }
        writes.push(AuditedChange::Replace {
            collection: "messages".into(),
            record: changed,
        });
    }
    if (effects.queue || effects.fail || row.terminal()) && !prefailed && !released {
        for collection in [WAKE_FAILURES, "runner-wake-pauses"] {
            if let Some(old) = store.get(collection, &row.id)? {
                writes.push(AuditedChange::Delete {
                    collection: collection.into(),
                    id: old.id,
                    version: old.version,
                });
            }
        }
    }
    if effects.start
        || effects.fail
        || effects.queue
        || row.terminal()
        || (released && row.state == State::Queued)
    {
        project_run(store, message, &row, writes)?;
    }
    if effects.notify && (!prefailed || row.cause == "model_not_found") {
        let explanation = words(&row, None, None, None);
        // A failed turn can have a different requester from the project
        // leader. Tell the original sender exactly once, at the stop. A
        // quiet exit notice must never start another turn or count as work.
        if broken && let Some(to) = field(message, "from").filter(|id| !id.is_empty()) {
            let key = format!("request-stop:{}", row.told.as_deref().unwrap_or_default());
            let id = format!("msg_{:.32}", wefton_foundation::sha256_hex(key.as_bytes()));
            let at =
                crate::msg_send::message_time::format_time(UNIX_EPOCH + Duration::from_millis(now))
                    .ok_or_else(|| error(ErrorCode::InvalidInput, "request_exit_time"))?;
            writes.extend(crate::msg_send::prepare_info_notice(
                store,
                wefton_contracts::proto_envelope::EnvelopeInput {
                    project_id: row.project_id.clone(),
                    from: row.agent_id.clone(),
                    to: to.into(),
                    message_type: wefton_contracts::proto_vocab::MessageType::Blocker,
                    body: [
                        ("kind".into(), text("request_exit")),
                        ("messageId".into(), text(&row.id)),
                        ("text".into(), text(&explanation)),
                    ]
                    .into(),
                    task_id: None,
                    thread_id: None,
                    correlation_id: None,
                    priority: None,
                    response_required: Some(false),
                    idempotency_key: id.clone(),
                    message_id: Some(id),
                    context_policy: None,
                },
                &at,
            )?);
        }
        // A model fallback may already have planned a queue notice. At
        // the daily cap the stop replaces that now inaccurate advice.
        if released && row.stop == Some(wefton_contracts::request::Stop::Daily) {
            writes.retain(|c| !matches!(c, AuditedChange::Replace {collection, ..} | AuditedChange::Insert{collection, ..} if collection == "leader-inbox"));
        }
        writes.push(leader_inbox::enqueue(
            store,
            lock.project(),
            Notice {
                id: row.told.clone().unwrap_or_default(),
                kind: "request_stopped".into(),
                agent: row.agent_id.clone(),
                text: format!(
                    "{} on {} ({}): {}",
                    row.agent_id,
                    row.task_id.as_deref().unwrap_or(&row.id),
                    row.id,
                    explanation
                ),
                at_ms: now,
            },
        )?);
    }
    Ok(row)
}

/// Remove sign-in hold markers from a message once a fresh login replaced the
/// failed holder bytes.
pub fn clear_sign_in_hold_fields(fields: &mut std::collections::BTreeMap<String, JsonValue>) {
    for key in [
        "loginAuthFp",
        "loginAuthRuntime",
        "loginForcedSpent",
        "loginAttemptFp",
    ] {
        fields.remove(key);
    }
}

/// Release a running (or queued) request and hold it in ONE atomic batch:
/// `Released` then `Held`, returning the message to `QUEUED` (clearing route
/// markers) with `extra_message_fields` folded into the same message replace
/// so no second write can clobber the release. Already-held, terminal, or
/// unwanted rows are left untouched.
pub fn commit_release_and_hold(
    store: &dyn StorePort,
    lock: &ProjectLock,
    message: &StoredRecord,
    hold: wefton_contracts::request::Hold,
    extra_message_fields: &[(&str, JsonValue)],
    now: u64,
    writes: &mut Vec<AuditedChange>,
) -> Result<Row, WeftonError> {
    let prior = store.get(COLLECTION, &message.id)?;
    let agent = match field(message, "to") {
        Some(id) => store.get("agents", id)?,
        None => None,
    };
    let row = match &prior {
        Some(record) => decode(record)?,
        None => initial(message, agent.as_ref()),
    };
    if lock.project() != row.project_id {
        return Err(error(ErrorCode::Conflict, "request_project_changed"));
    }
    if row.state == State::Held || row.terminal() || !wanted(store, message, &row)? {
        return Ok(row);
    }
    let original = row.clone();
    let (released_row, released_effects) = step(row, Event::Released, now);
    let (held_row, _) = step(released_row.clone(), Event::Held(hold), now);
    let claimed = field(message, "delivery_state") == Some("CLAIMED");
    if held_row == original
        && !released_effects.queue
        && !claimed
        && extra_message_fields.is_empty()
    {
        return Ok(held_row);
    }
    let record = encode(&held_row)?;
    writes.push(match prior {
        Some(prior) => AuditedChange::Replace {
            collection: COLLECTION.into(),
            record: StoredRecord {
                fields: record.fields,
                ..prior
            },
        },
        None => AuditedChange::Insert {
            collection: COLLECTION.into(),
            record,
        },
    });
    if released_effects.queue || claimed {
        let mut changed = message.clone();
        wefton_task_rules::msg_state::retry_fields(
            &mut changed.fields,
            UNIX_EPOCH + Duration::from_millis(now),
        );
        changed
            .fields
            .insert("outcome".into(), text("route_released"));
        for key in ["wake_failed", "routed_at", "injected_at", ROUTE_RUN_ID] {
            changed.fields.remove(key);
        }
        for (name, value) in extra_message_fields {
            changed.fields.insert((*name).into(), value.clone());
        }
        writes.push(AuditedChange::Replace {
            collection: "messages".into(),
            record: changed,
        });
        project_run(store, message, &released_row, writes)?;
    } else if !extra_message_fields.is_empty() {
        let mut changed = message.clone();
        for (name, value) in extra_message_fields {
            changed.fields.insert((*name).into(), value.clone());
        }
        writes.push(AuditedChange::Replace {
            collection: "messages".into(),
            record: changed,
        });
    }
    Ok(held_row)
}
