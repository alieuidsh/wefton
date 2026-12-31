//! Returns a ROUTED message to QUEUED when the launch that routed it fails
//! before a runtime session exists (O02). The delivery edge table has no
//! ROUTED->QUEUED edge on purpose (a message that reached the runtime must
//! not be redelivered), so this is a separate, narrowly guarded operation.
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::StatePorts;

use crate::msg_send::message_from_record;

fn refusal(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: "message route cannot be released".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

pub(crate) fn release_route(
    state: &dyn StatePorts,
    message_id: &str,
    actor: &str,
    now: std::time::SystemTime,
) -> Result<(), WeftonError> {
    if actor.trim().is_empty() || message_id.trim().is_empty() {
        return Err(refusal(ErrorCode::InvalidInput, "route_release_input"));
    }
    let store = state.store();
    let load = || {
        store
            .get("messages", message_id)?
            .ok_or_else(|| refusal(ErrorCode::NotFound, "message_not_found"))
    };
    let project = message_from_record(&load()?)?.envelope.project_id;
    if project.trim().is_empty() || project.contains(['/', '\\']) {
        return Err(refusal(
            ErrorCode::IntegrityFailure,
            "message_project_invalid",
        ));
    }
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(store, &project)?;
    let current = load()?;
    let routed = matches!(
        current.fields.get("delivery_state"),
        Some(JsonValue::String(state)) if state == "ROUTED"
    );
    if !routed {
        // Anything past ROUTED means a runtime saw it; leave it to recovery.
        lock.release()?;
        return Err(refusal(ErrorCode::InvalidTransition, "message_not_routed"));
    }
    let mut changes = Vec::new();
    crate::request::commit_request(
        store,
        &lock,
        &current,
        wefton_contracts::request::Event::Released,
        wefton_state_ports::stall_zero_results::epoch_ms(now),
        &mut changes,
    )?;
    use wefton_state_ports::store::AuditedChange;
    if !changes
        .iter()
        .any(|c| matches!(c,AuditedChange::Replace{collection,..} if collection=="messages"))
    {
        let mut row = current;
        row.fields
            .insert("delivery_state".into(), JsonValue::String("QUEUED".into()));
        row.fields.remove("routed_at");
        row.fields.remove(super::recovery_settlement::ROUTE_RUN_ID);
        row.fields
            .insert("outcome".into(), JsonValue::String("route_released".into()));
        changes.push(AuditedChange::Replace {
            collection: "messages".into(),
            record: row,
        });
    }
    store.commit_batch(&changes)?;
    lock.release()
}

pub struct VendorExit<'a> {
    pub cause: &'a str,
    pub evidence: &'a std::collections::BTreeMap<String, JsonValue>,
}

/// Settle a crash of the vendor for the exact turn that owns this route.
/// If the host dies before this write, the runner still owns route recovery.
pub fn fail_exited_route(
    state: &dyn StatePorts,
    project: &str,
    agent: &str,
    message: &str,
    turn: &str,
    now: std::time::SystemTime,
    exit: VendorExit<'_>,
) -> Result<bool, WeftonError> {
    use super::route_owner::{ROUTE_TURN, field, in_flight};
    use wefton_state_ports::store::project_lock::ProjectLock;

    let store = state.project_store(project)?;
    let lock = ProjectLock::acquire(store, project)?;
    let Some(row) = store.get("messages", message)?.filter(|row| {
        field(row, "project_id") == Some(project)
            && field(row, "to") == Some(agent)
            && field(row, ROUTE_TURN) == Some(turn)
    }) else {
        return Ok(false);
    };
    if in_flight(&row) {
        let mut writes = Vec::new();
        use wefton_contracts::{
            proto_envelope::EnvelopeInput, proto_vocab::MessageType, request::Event,
        };
        let leader = wefton_state_ports::leader_inbox::leader_of_record(store, project)?
            .filter(|id| id != agent);
        let key = format!("request-exit:{message}:{turn}");
        let digest = wefton_foundation::sha256_hex(format!("{project}:{key}").as_bytes());
        let id = format!("msg_{}", &digest[..32]);
        let event = if leader.is_some() {
            Event::Exited {
                cause: exit.cause.into(),
                diagnostic: id.clone(),
            }
        } else {
            Event::Broken(exit.cause.into())
        };
        let request = crate::request::commit_with_worktree(
            store,
            state.root_store(),
            &lock,
            &row,
            event,
            wefton_state_ports::stall_zero_results::epoch_ms(now),
            &mut writes,
        )?;
        if let Some(to) = leader
            && request.diagnostic.as_ref() == Some(&id)
            && !writes.is_empty()
        {
            let at = crate::msg_send::message_time::format_time(now)
                .ok_or_else(|| refusal(ErrorCode::InvalidInput, "request_exit_time"))?;
            let mut body = exit.evidence.clone();
            body.insert("kind".into(), JsonValue::String("request_exit".into()));
            writes.extend(crate::msg_send::prepare_info_notice(
                store,
                EnvelopeInput {
                    project_id: project.to_owned(),
                    from: agent.to_owned(),
                    to,
                    // Preserve the ordinary failure notice for a rejected
                    // prompt, including its worktree and hand-over evidence.
                    message_type: if exit.cause == "json_rpc_error" {
                        MessageType::Blocker
                    } else {
                        MessageType::Info
                    },
                    body,
                    task_id: None,
                    thread_id: None,
                    correlation_id: None,
                    priority: None,
                    response_required: Some(false),
                    message_id: Some(id),
                    idempotency_key: key,
                    context_policy: None,
                },
                &at,
            )?);
        }
        if !writes.is_empty() {
            store.commit_batch(&writes)?;
        }
    }
    lock.release()?;
    Ok(true)
}
