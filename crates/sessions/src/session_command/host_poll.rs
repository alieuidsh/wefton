use super::*;
use wefton_feature_ports::sessions::SessionService as _;

const DEFAULT_POLL_MS: u64 = 2_000;

fn body_starts_turn(record: &wefton_state_ports::store::StoredRecord) -> bool {
    let body = match record.fields.get("body") {
        Some(JsonValue::Object(body)) => body.clone(),
        _ => std::collections::BTreeMap::new(),
    };
    wefton_feature_ports::notice_policy::starts_turn(&body)
}

fn text_field(record: &wefton_state_ports::store::StoredRecord, key: &str) -> Option<String> {
    match record.fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.clone()),
        _ => None,
    }
}

pub(super) fn is_queued(record: &wefton_state_ports::store::StoredRecord) -> bool {
    record.fields.get("delivery_state") == Some(&JsonValue::String("QUEUED".into()))
}

fn actionable(record: &wefton_state_ports::store::StoredRecord, consuming: Option<&str>) -> bool {
    if !is_queued(record) {
        return false;
    }
    let (Some(from), Some(to)) = (text_field(record, "from"), text_field(record, "to")) else {
        return false;
    };
    if from == to {
        return false;
    }
    let Some(kind) = text_field(record, "type") else {
        return false;
    };
    if kind == "HEARTBEAT" {
        return false;
    }
    if !body_starts_turn(record) {
        return false;
    }
    let id = text_field(record, "message_id").unwrap_or_else(|| record.id.clone());
    consuming != Some(id.as_str())
}

fn next_actionable(
    coordinator: &SessionCoordinator,
    project_id: &str,
    agent_id: &str,
) -> Result<Option<wefton_state_ports::store::StoredRecord>, WeftonError> {
    let project_store = coordinator._store.project_store(project_id)?;
    let agent = project_store.get("agents", agent_id)?;
    let consuming = agent
        .as_ref()
        .and_then(|agent| match agent.fields.get("currentTurn") {
            Some(JsonValue::Object(turn)) => match turn.get("messageId") {
                Some(JsonValue::String(id)) if !id.is_empty() => Some(id.clone()),
                _ => None,
            },
            _ => None,
        });
    let rows = project_store.list_bounded(
        "messages",
        &|record| {
            text_field(record, "to").as_deref() == Some(agent_id)
                && actionable(record, consuming.as_deref())
                && agent.as_ref().is_none_or(|agent| {
                    wefton_state_ports::stall_zero::model_request_hold(agent, record).is_none()
                })
        },
        2000,
        100_000,
    )?;
    let wefton_state_ports::store::Bounded::Complete(rows) = rows else {
        return Err(turn_context_error(
            ErrorCode::LimitExceeded,
            "session_queue_scan_limit",
        ));
    };
    let mut oldest: Option<(u64, wefton_state_ports::store::StoredRecord)> = None;
    for record in rows {
        let seq = match record.fields.get("seq") {
            Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(seq))) => {
                *seq
            }
            Some(JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(seq)))
                if *seq >= 0 =>
            {
                *seq as u64
            }
            _ => u64::MAX,
        };
        if oldest.as_ref().is_none_or(|best| seq < best.0) {
            oldest = Some((seq, record));
        }
    }
    Ok(oldest.map(|(_, record)| record))
}

fn pin_next_hop(
    coordinator: &SessionCoordinator,
    project_id: &str,
    agent_id: &str,
    message_id: &str,
) -> Result<String, WeftonError> {
    let run_id = host_admission::new_id("run")?;
    let project_store = coordinator._store.project_store(project_id)?;
    let mut fields = BTreeMap::new();
    fields.insert("runId".to_string(), JsonValue::String(run_id.clone()));
    fields.insert(
        "projectId".to_string(),
        JsonValue::String(project_id.to_string()),
    );
    fields.insert(
        "agentId".to_string(),
        JsonValue::String(agent_id.to_string()),
    );
    fields.insert(
        "status".to_string(),
        JsonValue::String("queued".to_string()),
    );
    fields.insert(
        "requestMessageId".to_string(),
        JsonValue::String(message_id.to_string()),
    );
    project_store.insert(
        "runs",
        &wefton_state_ports::store::InsertRecord {
            id: run_id.clone(),
            fields,
        },
    )?;
    Ok(run_id)
}

/// A follow-up may use the still-open transport. Other hops drain the
/// transport and keep the conversation reference for host admission.
fn close_unless_followup(
    coordinator: &SessionCoordinator,
    project_id: &str,
    agent_id: &str,
) -> Result<(), WeftonError> {
    if let Some(next) = next_actionable(coordinator, project_id, agent_id)?
        && let Some(JsonValue::Object(body)) = next.fields.get("body")
        && (wefton_messages::task_lifecycle::loopguard::is_followup_body(body)
            // The turn that asks for a missing report stays in the conversation.
            || matches!(body.get("kind"), Some(JsonValue::String(kind)) if kind == "worker_completion"))
    {
        return Ok(());
    }
    close_hop_session(coordinator, project_id, agent_id)
}

fn close_hop_session(
    coordinator: &SessionCoordinator,
    project_id: &str,
    agent_id: &str,
) -> Result<(), WeftonError> {
    let store = coordinator._store.project_store(project_id)?;
    let collection = crate::continuity::runtime_sessions_collection();
    let row = match store.get(&collection, agent_id)? {
        Some(row) => row,
        None => return Ok(()),
    };
    let session_id = match row.fields.get("runtimeSessionId") {
        Some(JsonValue::String(id)) if !id.is_empty() => id.clone(),
        _ => {
            let _ = store.delete(&collection, agent_id, Some(row.version));
            return Ok(());
        }
    };
    let runtime = store
        .get("agents", agent_id)?
        .and_then(|agent| match agent.fields.get("runtimePluginId") {
            Some(JsonValue::String(runtime)) => Some(runtime.clone()),
            _ => None,
        })
        .ok_or_else(|| WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: "Turn context is unavailable".into(),
            details: [(
                "reason".into(),
                JsonValue::String("turn_runtime_missing".into()),
            )]
            .into_iter()
            .collect(),
        })?;
    let transport = transport_map::select(&coordinator._transports, &runtime)?;
    let expires_at = coordinator
        ._clock
        .deadline_after(Duration::from_secs(5))
        .ok_or_else(|| WeftonError {
            code: ErrorCode::Unsupported,
            message: "Clock deadline unavailable / 時鐘期限無法使用".into(),
            details: BTreeMap::new(),
        })?;
    transport.drain(&wefton_contracts::turn_contract::CloseRequest {
        runtime_session_id: session_id,
        mode: wefton_contracts::platform_tree_records::TreeCloseMode::Drain,
        deadline: wefton_contracts::turn_contract::TurnDeadline {
            expires_at,
            cleanup_budget: Duration::from_secs(5),
        },
    });
    Ok(())
}

/// A sentence a dead host had claimed comes back without anyone asking for it.
fn recover_sentences(
    coordinator: &SessionCoordinator,
    project: &str,
    agent: &str,
) -> Result<(), WeftonError> {
    let store = coordinator._store.project_store(project)?;
    if super::steer::claimed(store, agent)?.is_empty() {
        return Ok(());
    }
    let pid = coordinator._runner_host.self_pid()?;
    let recovered = super::host_agent_lock::with_agent_lock(
        coordinator._services.as_ref(),
        project,
        agent,
        pid,
        |_| super::steer::recover(store, coordinator._services.as_ref(), agent),
    );
    match recovered {
        // Another turn of the agent is alive: the claim is its own.
        Err(error) if error.code == ErrorCode::Conflict => Ok(()),
        other => other,
    }
}

pub(super) fn poll_more_turns(
    coordinator: &SessionCoordinator,
    request: &wefton_feature_ports::sessions::SessionHostRequest,
    first: &mut wefton_feature_ports::sessions::SessionHostOutcome,
) -> Result<(), WeftonError> {
    let (Some(max_hops), Some(project_id)) = (request.max_hops, request.project.clone()) else {
        return Ok(());
    };
    if request.once || max_hops <= 1 {
        return Ok(());
    }

    close_unless_followup(coordinator, &project_id, &request.agent)?;
    let poll_ms = request.poll_ms.unwrap_or(DEFAULT_POLL_MS).max(1);
    let idle_budget = request.idle_exit_ms.map(Duration::from_millis);
    let idle_elapsed = coordinator._clock.elapsed_origin();
    let agent_id = request.agent.clone();
    let store = coordinator._store.project_store(&project_id)?;
    let mut hops = 1u64;
    loop {
        if hops >= max_hops {
            return Ok(());
        }
        let sleep_ms = if let Some(budget) = idle_budget {
            let remaining = budget.saturating_sub(idle_elapsed());
            if remaining.is_zero() {
                return Ok(());
            }
            let millis = remaining
                .as_millis()
                .saturating_add(u128::from(remaining.subsec_nanos() % 1_000_000 != 0));
            poll_ms.min(u64::try_from(millis).unwrap_or(u64::MAX))
        } else {
            poll_ms
        };
        coordinator._clock.sleep(sleep_ms);
        if idle_budget.is_some_and(|budget| idle_elapsed() >= budget) {
            return Ok(());
        }
        if wefton_state_ports::effects::current(coordinator._store.store())?.is_some() {
            return Ok(());
        }
        let Some(agent) = store.get("agents", &agent_id)? else {
            return Ok(());
        };
        let runtime = text_field(&agent, "runtimePluginId").ok_or_else(|| {
            turn_context_error(ErrorCode::IntegrityFailure, "turn_runtime_missing")
        })?;
        let pool = host_runtime_holds::seat_pool_for(
            coordinator,
            &project_id,
            &agent_id,
            &wefton_contracts::model_ids::SeatPool::new(
                &runtime,
                None,
                request.model.as_deref(),
                None,
            ),
        )?;
        if let Err(error) = host_runtime_holds::admit_agent(
            coordinator,
            &project_id,
            &agent_id,
            &pool,
            request.model.as_deref(),
        ) {
            if !host_runtime_holds::is_held(&error) {
                return Err(error);
            }
            if idle_budget.is_none() {
                return Ok(());
            }
            continue;
        }
        recover_sentences(coordinator, &project_id, &agent_id)?;
        let Some(message) = next_actionable(coordinator, &project_id, &agent_id)? else {
            let idle = idle_budget.is_some_and(|budget| idle_elapsed() < budget);
            if idle {
                continue;
            }
            return Ok(());
        };
        let message_id = text_field(&message, "message_id").unwrap_or(message.id);
        let mut next = request.clone();
        next.max_hops = None;
        next.operation_budget_ms = None;
        next.run_id = None;
        next.model = None;
        next.effort = None;
        let outcome = match stall_dispatch::run_for_message(coordinator, &next, &message_id, None) {
            Ok(Some(outcome)) => Ok(outcome),
            Ok(None) => {
                next.run_id = Some(pin_next_hop(
                    coordinator,
                    &project_id,
                    &agent_id,
                    &message_id,
                )?);
                coordinator.run_host(&next)
            }
            Err(error) => Err(error),
        };
        hops += 1;
        match outcome {
            Ok(hop) => {
                first.notices.extend(hop.notices);
                close_unless_followup(coordinator, &project_id, &agent_id)?;
            }
            Err(error)
                if matches!(
                    error.details.get("reason"),
                    Some(JsonValue::String(reason)) if reason == "session_message_unavailable"
                ) =>
            {
                continue;
            }
            Err(error)
                if error.details.get("requestDisposition")
                    == Some(&JsonValue::String("named_model_refused".into())) =>
            {
                continue;
            }
            Err(error) if wefton_state_ports::effects::is_suspended(&error) => return Ok(()),
            Err(error) => return Err(error),
        }
    }
}
