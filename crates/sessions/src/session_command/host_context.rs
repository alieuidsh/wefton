use wefton_contracts::{dispatch_directives::DispatchContext, proto_vocab::ContextPolicy};
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_session_rules::context::{ContextDecision, ContextRequest, PriorContext};
use wefton_state_ports::store::{Bounded, StorePort, StoredRecord};

use super::{host_admission::sfield, host_run_record};

use crate::continuity::CONTEXT_MESSAGE;

pub(super) fn read_message(
    store: &dyn StorePort,
    project: &str,
    agent: &str,
    id: &str,
) -> Result<Option<StoredRecord>, WeftonError> {
    if wefton_state_ports::stall_zero::wake_event_id(id).is_some() {
        return Ok(None);
    }
    let row = match store.get("messages", id)? {
        Some(row) => Some(row),
        None => store.get("messages-archive", id)?,
    };
    Ok(row.filter(|row| {
        sfield(row, "project_id") == Some(project)
            && sfield(row, "to").is_some_and(|to| to.strip_prefix("agent:").unwrap_or(to) == agent)
    }))
}

pub(super) fn message_policy(row: &StoredRecord) -> Result<Option<ContextPolicy>, WeftonError> {
    // A recovery or review notice may carry a transport policy. A user
    // supplied --context is bound to the ask that carries the stored brief.
    if !matches!(row.fields.get("body"), Some(JsonValue::Object(body))
        if body.get("useStoredTaskBrief") == Some(&JsonValue::Bool(true)))
    {
        return Ok(None);
    }
    sfield(row, "contextPolicy")
        .map(wefton_messages::msg_send::parse_context_policy)
        .transpose()
}

/// Find the message that last gave this conversation a task. A row written
/// before this reference existed can prove ownership through its own turns.
pub(super) fn conversation_message(
    store: &dyn StorePort,
    project: &str,
    agent: &str,
    snapshot: &StoredRecord,
) -> Result<Option<StoredRecord>, WeftonError> {
    if snapshot.fields.contains_key(CONTEXT_MESSAGE) {
        return match sfield(snapshot, CONTEXT_MESSAGE) {
            Some(message) => read_message(store, project, agent, message),
            None => Ok(None),
        };
    }
    let Some(runtime) = sfield(snapshot, "runtimeSessionId") else {
        return Ok(None);
    };
    let Bounded::Complete(mut turns) = store.list_bounded(
        host_run_record::COLLECTION,
        &|row| {
            sfield(row, "projectId") == Some(project)
                && sfield(row, "agentId") == Some(agent)
                && sfield(row, "kind") == Some("native-rpc")
                && sfield(row, "runtimeSessionId") == Some(runtime)
        },
        256,
        100_000,
    )?
    else {
        // Incomplete evidence cannot establish which task owns a thread.
        return Ok(None);
    };
    turns.sort_unstable_by(|a, b| sfield(b, "at").cmp(&sfield(a, "at")).then(b.id.cmp(&a.id)));
    for turn in turns {
        if let Some(JsonValue::Array(ids)) = turn.fields.get("requestMessageIds")
            && let Some(JsonValue::String(id)) = ids.first()
            && let Some(message) = read_message(store, project, agent, id)?
            && sfield(&message, "task_id").is_some()
        {
            return Ok(Some(message));
        }
    }
    Ok(None)
}

/// The task reference the host uses when comparing a queued turn with the seat.
pub fn conversation_task(
    store: &dyn StorePort,
    project: &str,
    agent: &str,
) -> Result<Option<String>, WeftonError> {
    let Some(snapshot) = store.get(&crate::continuity::runtime_sessions_collection(), agent)?
    else {
        return Ok(None);
    };
    Ok(conversation_message(store, project, agent, &snapshot)?
        .as_ref()
        .and_then(|row| sfield(row, "task_id"))
        .map(str::to_owned))
}

pub fn last_decision(
    store: &dyn StorePort,
    agent: &str,
) -> Result<Option<std::collections::BTreeMap<String, String>>, WeftonError> {
    Ok(store
        .get(&crate::continuity::runtime_sessions_collection(), agent)?
        .and_then(
            |mut row| match row.fields.remove(crate::continuity::CONTEXT_DECISION) {
                Some(JsonValue::Object(fields)) => Some(
                    fields
                        .into_iter()
                        .filter_map(|(key, value)| match value {
                            JsonValue::String(value) => Some((key, value)),
                            _ => None,
                        })
                        .collect(),
                ),
                _ => None,
            },
        ))
}

/// Preview the pending dispatch for the requested task and seat. The runner
/// uses the exact queued message selected by admission.
pub fn pending_dispatch(
    store: &dyn StorePort,
    project: &str,
    agent: &str,
    task: &str,
) -> Result<Option<DispatchContext>, WeftonError> {
    let Bounded::Complete(rows) = store.list_bounded(
        "messages",
        &|row| {
            sfield(row, "project_id") == Some(project)
                && sfield(row, "to")
                    .is_some_and(|to| to.strip_prefix("agent:").unwrap_or(to) == agent)
                && sfield(row, "task_id") == Some(task)
                && sfield(row, "delivery_state") == Some("QUEUED")
                && dispatched_policy(row).is_some()
        },
        32,
        100_000,
    )?
    else {
        return Ok(None);
    };
    Ok(rows
        .iter()
        .max_by(|a, b| {
            sfield(a, "queued_at")
                .cmp(&sfield(b, "queued_at"))
                .then(a.id.cmp(&b.id))
        })
        .and_then(dispatched_policy))
}

pub(super) fn dispatched_policy(row: &StoredRecord) -> Option<DispatchContext> {
    let JsonValue::Object(body) = row.fields.get("body")? else {
        return None;
    };
    if body.get("dispatchDecision") != Some(&JsonValue::Bool(true)) {
        return None;
    }
    match sfield(row, "contextPolicy")? {
        "continue" => Some(DispatchContext::Continue),
        "compact" => Some(DispatchContext::Compact),
        "fresh" => Some(DispatchContext::New),
        _ => None,
    }
}

pub fn state_name(policy: &ContextPolicy) -> &'static str {
    match policy {
        ContextPolicy::Continue => "continue",
        ContextPolicy::Compact => "compact",
        ContextPolicy::Fresh => "new",
    }
}

/// The rule used for an admitted turn and for the CLI's read-only preview.
/// The vendor manages the length of a continued conversation.
pub fn decide(
    reviewer: bool,
    explicit: Option<ContextPolicy>,
    task: Option<String>,
    prior_task: Option<String>,
    dispatched: Option<DispatchContext>,
) -> ContextDecision {
    wefton_session_rules::context::context_decision(&ContextRequest {
        explicit,
        task_id: task,
        prior: PriorContext {
            task_id: prior_task,
            turn_count: 0,
            topic_closed: false,
        },
        reviewer,
        dispatched,
    })
}

/// The prompt task comes from the request binding, also for a seat that is
/// being asked about work it does not own. The work ledger's task association
/// has different rules and does not supply a conversation identity.
pub(super) fn task_id(row: &StoredRecord) -> Option<&str> {
    sfield(row, "task_id")
}

pub(super) struct TurnContextAudit {
    pub(super) shortened: bool,
    pub(super) shortened_skill_ids: Option<Vec<String>>,
    pub(super) decision: JsonValue,
    pub(super) obligation: wefton_state_ports::store::AuditObligation,
}

pub(super) fn before_turn(
    coordinator: &super::SessionCoordinator,
    ready: &super::host_admission::Ready,
    transport: &dyn wefton_execution_ports::transport::TransportPort,
    open: &wefton_execution_ports::transport::RuntimeOpenRequest,
    runtime_id: &str,
    gate: &dyn Fn() -> Result<(), WeftonError>,
) -> Result<TurnContextAudit, WeftonError> {
    let decision = &ready.context_decision;
    let resumed = ready.admitted.runtime_session_id.as_deref() == Some(runtime_id);
    let (reason, source) = if !resumed && decision.policy != ContextPolicy::Fresh {
        (
            ready
                .continuity_fallback_reason
                .unwrap_or("no-resumable-conversation"),
            "host",
        )
    } else if resumed && decision.policy == ContextPolicy::Fresh {
        // An interrupted review can resume its already admitted review turn.
        ("review-retry", "host")
    } else {
        (
            wefton_service::core_context_policy::decision_reason_code(&decision.reason),
            decision.decided_by(),
        )
    };
    let mut shortened = false;
    let (state, shortening) = if !resumed {
        ("new", None)
    } else if decision.policy == ContextPolicy::Compact {
        let (outcome, completed) = shorten(coordinator, ready, transport, open, runtime_id, gate);
        shortened = completed;
        #[cfg(feature = "test-runtime")]
        if outcome == "completed" {
            super::retry_brief::maybe_retry_stop(
                coordinator,
                &ready.admitted.work.project_id,
                "after-context-compaction",
            );
        }
        (
            if shortened { "compact" } else { "continue" },
            Some(outcome),
        )
    } else if decision.policy == ContextPolicy::Fresh {
        ("continue", None)
    } else {
        (state_name(&decision.policy), None)
    };
    let work = &ready.admitted.work;
    let turn = work.turn_id.as_deref().unwrap_or(&work.run_id);
    let mut data = std::collections::BTreeMap::from([
        ("state".into(), JsonValue::String(state.into())),
        ("reason".into(), JsonValue::String(reason.into())),
        ("decidedBy".into(), JsonValue::String(source.into())),
        ("agent".into(), JsonValue::String(work.agent_id.clone())),
    ]);
    if let Some(outcome) = shortening {
        data.insert("shortening".into(), JsonValue::String(outcome.into()));
    }
    let opaque = format!("session.context/{}/{turn}", work.project_id);
    let encoded: String = opaque.bytes().map(|byte| format!("{byte:02x}")).collect();
    let key = format!("audit.obligation/{encoded}");
    let mut audit_data = data.clone();
    audit_data.insert("outboxKey".into(), JsonValue::String(key.clone()));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        &format!("agent:{}", work.agent_id),
        "session.context",
        &JsonValue::String(work.project_id.clone()),
        &JsonValue::String(turn.into()),
        &JsonValue::Object(audit_data),
        &coordinator._held,
    )?;
    // The context and session-open obligations share one transaction and cursor.
    let after_seq = ready
        .obligations
        .first()
        .map(|obligation| obligation.after_seq)
        .ok_or_else(|| {
            super::turn_context_error(
                wefton_foundation::core_error::ErrorCode::IntegrityFailure,
                "session_context_audit_cursor_unavailable",
            )
        })?;
    Ok(TurnContextAudit {
        shortened,
        shortened_skill_ids: None,
        decision: JsonValue::Object(data),
        obligation: wefton_state_ports::store::AuditObligation {
            key,
            after_seq,
            event,
        },
    })
}

fn show_shortening(
    coordinator: &super::SessionCoordinator,
    work: &wefton_contracts::platform_tree_records::WorkIdentity,
    active: bool,
) {
    let id = format!("{}:{}", work.project_id, work.agent_id);
    let Ok(store) = coordinator._store.project_store(&work.project_id) else {
        return;
    };
    let _ = wefton_state_ports::store::without_lock_wait(|| {
        store.update("runner-running", &id, None, &mut |row| {
            if sfield(row, "run_id") != Some(work.run_id.as_str()) {
                return Err(super::turn_context_error(
                    wefton_foundation::core_error::ErrorCode::Conflict,
                    "shortening_status_run_changed",
                ));
            }
            if active {
                row.fields
                    .insert("shortening_context".into(), JsonValue::Bool(true));
            } else {
                row.fields.remove("shortening_context");
            }
            Ok(None)
        })
    });
}

fn shorten(
    coordinator: &super::SessionCoordinator,
    ready: &super::host_admission::Ready,
    transport: &dyn wefton_execution_ports::transport::TransportPort,
    open: &wefton_execution_ports::transport::RuntimeOpenRequest,
    runtime_id: &str,
    gate: &dyn Fn() -> Result<(), WeftonError>,
) -> (&'static str, bool) {
    use wefton_execution_ports::transport::RuntimeCompaction;
    use wefton_foundation::core_error::{ErrorCode, JsonNumber};
    use wefton_usage::accounting::{
        ReceiptOpenRequest, ReceiptOutcome, ReceiptPurpose, compaction_succeeded,
        open_receipt_with_tasks, receipt_store,
    };

    if !transport.offers_compaction(runtime_id) {
        return ("not-offered", false);
    }
    let work = &ready.admitted.work;
    let message = &ready.admitted.admission.reservation().message_id;
    // A request can be admitted as a new host turn after a crash. A revision
    // zero receipt for its message is the exclusive claim to shorten it.
    let attempt = format!(
        "compaction-{}",
        wefton_foundation::sha256_hex(message.as_bytes())
    );
    let receipts = receipt_store(coordinator._store.clone());
    let request = ReceiptOpenRequest {
        project_id: work.project_id.clone(),
        agent_id: work.agent_id.clone(),
        attempt_id: Some(attempt),
        collector_instance_id: None,
        purpose: ReceiptPurpose::Compaction,
        started_at: None,
        task_id: None,
        run_id: Some(work.run_id.clone()),
        request_id: Some(message.clone()),
        runtime: Some(work.runtime_id.clone()),
        host_id: None,
        session_id: Some(work.session_id.clone()),
        turn_id: work.turn_id.clone(),
    };
    let writer =
        match wefton_state_ports::effects::with_turn_start(coordinator._store.store(), || {
            open_receipt_with_tasks(
                &receipts,
                &request,
                &work.task_ids,
                coordinator._clock.as_ref(),
            )
        }) {
            Ok(writer) => writer,
            Err(error) if error.code == ErrorCode::Conflict => {
                return (
                    "already-attempted",
                    compaction_succeeded(&receipts, &request),
                );
            }
            Err(_) => return ("accounting-unavailable", false),
        };
    let result = if gate().is_ok() {
        show_shortening(coordinator, work, true);
        let result = transport.compact_runtime(runtime_id, open);
        show_shortening(coordinator, work, false);
        result
    } else {
        RuntimeCompaction::Interrupted
    };
    let (reason, outcome) = match result {
        RuntimeCompaction::Completed(usage) => {
            let usage = usage.unwrap_or(wefton_contracts::usage_records::TokenCounters {
                input_count: None,
                output_count: None,
                cache_read_count: None,
                cache_write_count: None,
                total_count: None,
            });
            let counts = [
                ("input", usage.input_count),
                ("output", usage.output_count),
                ("cache_read", usage.cache_read_count),
                ("cache_write", usage.cache_write_count),
                ("total", usage.total_count),
                ("requests", Some(1)),
            ]
            .into_iter()
            .filter_map(|(key, count)| {
                count.map(|count| (key.into(), JsonValue::Number(JsonNumber::Unsigned(count))))
            })
            .collect();
            let observation = JsonValue::Object(
                [
                    (
                        "contract_id".into(),
                        JsonValue::String("codex-thread-token-usage".into()),
                    ),
                    ("key".into(), JsonValue::String("native-compaction".into())),
                    ("scope".into(), JsonValue::String("turn".into())),
                    ("kind".into(), JsonValue::String("tokens".into())),
                    ("completeness".into(), JsonValue::String("partial".into())),
                    ("counts".into(), JsonValue::Object(counts)),
                ]
                .into(),
            );
            if let Err(error) = writer.observe(&observation) {
                wefton_foundation::eprintln_clean!(
                    "compaction_receipt_observation_failed: {error:?}"
                );
            }
            ("completed", ReceiptOutcome::Success)
        }
        RuntimeCompaction::NotOffered => ("not-offered", ReceiptOutcome::Abandoned),
        RuntimeCompaction::Refused => ("refused", ReceiptOutcome::Failed),
        RuntimeCompaction::TimedOut => ("timed-out", ReceiptOutcome::Failed),
        RuntimeCompaction::Interrupted => ("interrupted", ReceiptOutcome::Cancelled),
    };
    if reason != "completed" {
        let _ = writer.mark_degraded(reason);
    }
    if let Err(error) = writer.finish(outcome, coordinator._clock.now()) {
        wefton_foundation::eprintln_clean!("compaction_receipt_close_failed: {error:?}");
    }
    (reason, reason == "completed")
}
