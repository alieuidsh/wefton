use super::*;
use wefton_contracts::stall_zero::{DispatchPhase, DispatchSelector};
use wefton_state_ports::store::{AuditedChange, StorePort, StoredRecord};

pub(crate) fn send_actionable_envelope(
    sender: &MessageSender,
    input: &wefton_contracts::proto_envelope::EnvelopeInput,
    reviewer_requester: Option<&str>,
) -> Result<Envelope, WeftonError> {
    use wefton_contracts::stall_zero::{ADMISSION_MAX_MS, DispatchOrigin};
    let kind = input.body.get("kind").and_then(|value| match value {
        JsonValue::String(value) => Some(value.as_str()),
        _ => None,
    });
    let origin = match kind {
        Some("review_request") => DispatchOrigin::Review,
        Some("rework_request" | "task_rework" | "repair_confirmation") => DispatchOrigin::Rework,
        Some("verdict_correction") => DispatchOrigin::VerdictCorrection,
        _ => return send_envelope(sender, input),
    };
    let requester = reviewer_requester
        .filter(|_| origin == DispatchOrigin::Review)
        .map_or_else(|| format!("agent:{}", input.from), str::to_owned);
    if matches!(
        wefton_policy_rules::rbac::parse_principal(&requester),
        wefton_policy_rules::rbac::Principal::Invalid
    ) || requester.chars().any(char::is_control)
    {
        return Err(sender_mismatch());
    }
    let hash = |value| {
        wefton_foundation::core_error::canonical_body_digest(&JsonValue::Array(value))
            .map(|(_, digest)| digest)
    };
    let text = |v: &str| JsonValue::String(v.into());
    let optional = |v: Option<&str>| v.map_or(JsonValue::Null, text);
    let request_id = format!("message:{}", input.idempotency_key);
    let id = hash(vec![
        text(&input.project_id),
        text(&input.from),
        text(&request_id),
    ])?;
    let intent_digest = hash(vec![
        text(&id),
        text(&requester),
        text(&input.to),
        JsonValue::Object(input.body.clone()),
        optional(input.task_id.as_deref()),
        optional(input.thread_id.as_deref()),
        optional(input.correlation_id.as_deref()),
        optional(input.message_id.as_deref()),
        text(&format!("{:?}", input.message_type)),
        text(&format!("{:?}", input.priority)),
        text(&format!("{:?}", input.context_policy)),
        JsonValue::Bool(input.response_required.unwrap_or(false)),
    ])?;
    let now = sender
        ._clock
        .now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .and_then(|value| u64::try_from(value.as_millis()).ok())
        .ok_or_else(dispatch_binding_conflict)?;
    let dispatch = DispatchV1 {
        project: input.project_id.clone(),
        dispatch_id: format!("dispatch_{}", &id[..32]),
        request_id,
        intent_digest,
        requester,
        target: input.to.clone(),
        task_id: input.task_id.clone(),
        message_id: Some(
            input
                .message_id
                .clone()
                .unwrap_or_else(|| format!("msg_{}", &id[..32])),
        ),
        run_id: Some(format!("run_{}", &id[..32])),
        model: None,
        effort: None,
        parent_id: None,
        origin,
        grant_requirement: None,
        created_at: now,
        admit_by: now.saturating_add(ADMISSION_MAX_MS),
        generation: 1,
        phase: DispatchPhase::Queued,
    };
    let mut input = input.clone();
    input.message_id.clone_from(&dispatch.message_id);
    send_envelope_bound(sender, &input, Some(&dispatch), false)
}

pub fn enqueue_dispatch(
    sender: &MessageSender,
    request: &SendRequest,
    dispatch: &DispatchV1,
) -> Result<SendResult, WeftonError> {
    if !matches!(
        dispatch.phase,
        DispatchPhase::Reserved | DispatchPhase::Queued
    ) || dispatch.project != request.project_id
        || dispatch.requester != request.actor
        || dispatch
            .target
            .strip_prefix("agent:")
            .unwrap_or(&dispatch.target)
            != request.to
        || dispatch.task_id != request.task_id
        || !wefton_feature_ports::notice_policy::reserves_dispatch(&request.body)
    {
        return Err(dispatch_binding_conflict());
    }
    let scoped = MessageSender {
        _state: crate::project_scope::scoped_state(&sender._state, &request.project_id)?,
        _tasks: sender._tasks.scoped(&request.project_id)?,
        ..sender.clone()
    };
    send_message_inner(
        &scoped,
        request,
        None,
        dispatch.message_id.as_deref(),
        Some(dispatch),
        false,
    )
}

pub(super) fn check_dispatch_replay(
    ledger: &DispatchLedger<'_>,
    dispatch: Option<&DispatchV1>,
    message_id: &str,
) -> Result<(), WeftonError> {
    if let Some(dispatch) = dispatch {
        let mut expected = dispatch.clone();
        expected.phase = DispatchPhase::Queued;
        expected.message_id = Some(message_id.into());
        let existing = ledger
            .lookup(
                &expected.requester,
                &DispatchSelector::RequestId(expected.request_id.clone()),
            )?
            .ok_or_else(dispatch_binding_conflict)?;
        if existing.dispatch_id != expected.dispatch_id
            || existing.message_id != expected.message_id
        {
            return Err(dispatch_binding_conflict());
        }
        ledger.reserve(expected, Vec::new())?;
    }
    Ok(())
}

pub(super) fn commit_queue(
    store: &dyn StorePort,
    request: &SendRequest,
    dispatch: &DispatchV1,
    message_id: &str,
    mut insert: InsertRecord,
    mut queue_writes: Vec<AuditedChange>,
) -> Result<StoredRecord, WeftonError> {
    insert.fields.insert(
        "dispatch_id".into(),
        JsonValue::String(dispatch.dispatch_id.clone()),
    );
    queue_writes.push(wefton_state_ports::store::AuditedChange::Insert {
        collection: MESSAGES.into(),
        record: insert,
    });
    let existing = DispatchLedger::new(store, &request.project_id)
        .read_liveness_snapshot(&dispatch.dispatch_id)?;
    let restoring = existing.as_ref().is_some_and(|row| {
        row.dispatch.phase == DispatchPhase::Queued
            && row.source.is_none()
            && row.dispatch.generation == dispatch.generation
            && row.dispatch.origin == dispatch.origin
            && row.dispatch.intent_digest == dispatch.intent_digest
            && row.dispatch.requester == dispatch.requester
            && row.dispatch.run_id == dispatch.run_id
            && row.dispatch.message_id.as_deref() == Some(message_id)
            && matches!(
                dispatch.origin,
                wefton_contracts::stall_zero::DispatchOrigin::Review
            )
    });
    if matches!(
        dispatch.origin,
        wefton_contracts::stall_zero::DispatchOrigin::Review
            | wefton_contracts::stall_zero::DispatchOrigin::Rework
            | wefton_contracts::stall_zero::DispatchOrigin::VerdictCorrection
    ) && let Some(run_id) = &dispatch.run_id
    {
        let text = |value: &str| JsonValue::String(value.into());
        if restoring {
            let run = store
                .get("runs", run_id)?
                .ok_or_else(dispatch_binding_conflict)?;
            if run.fields.get("status") != Some(&text("queued"))
                || run.fields.get("runId") != Some(&text(run_id))
                || run.fields.get("projectId") != Some(&text(&dispatch.project))
                || run.fields.get("actor") != Some(&text(&dispatch.requester))
                || run.fields.get("requestMessageId") != Some(&text(message_id))
                || run.fields.get("agentId") != Some(&text(&request.to))
            {
                return Err(dispatch_binding_conflict());
            }
        } else {
            queue_writes.push(wefton_state_ports::store::AuditedChange::Insert {
                collection: "runs".into(),
                record: InsertRecord {
                    id: run_id.clone(),
                    fields: [
                        ("runId".into(), text(run_id)),
                        ("projectId".into(), text(&dispatch.project)),
                        ("agentId".into(), text(&request.to)),
                        ("requestMessageId".into(), text(message_id)),
                        ("status".into(), text("queued")),
                        ("actor".into(), text(&dispatch.requester)),
                    ]
                    .into(),
                },
            });
        }
    }
    let obligations =
        crate::message_service::ask_queue_change(store, dispatch, message_id, &request.to)?
            .map(|(write, obligation)| {
                queue_writes.push(write);
                obligation
            })
            .into_iter()
            .collect::<Vec<_>>();
    let audited =
        crate::tasks_messages::recovery_settlement::audited_dispatch_store(store, &obligations);
    let ledger = DispatchLedger::new(&audited, &request.project_id);
    let mut queued = dispatch.clone();
    queued.message_id = Some(message_id.into());
    queued.phase = DispatchPhase::Queued;
    if let Some(existing) = existing {
        if !restoring
            && (existing.dispatch != *dispatch
                || existing.dispatch.phase != DispatchPhase::Reserved)
        {
            return Err(dispatch_binding_conflict());
        }
        ledger.compare_and_swap(
            &dispatch.dispatch_id,
            dispatch.generation,
            &mut |row| {
                if *row != existing {
                    return Err(dispatch_binding_conflict());
                }
                if !restoring {
                    row.dispatch = queued.clone();
                }
                Ok(())
            },
            queue_writes,
        )?;
    } else if ledger.reserve(queued.clone(), queue_writes)? != queued {
        return Err(dispatch_binding_conflict());
    }
    store
        .get(MESSAGES, message_id)?
        .ok_or_else(dispatch_binding_conflict)
}
