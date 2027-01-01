use super::{SessionCoordinator, actor, turn_context_error};
pub(super) use finish::{
    claim_message, lease_for_catalogue, queued_message, requeue_claim, update_running_claim,
};
use wefton_contracts::stall_zero::{DispatchClaimV1, DispatchPhase, EndClass, TurnEndEvidenceV1};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::stall_zero::DispatchLedger;

pub(super) fn no_unbound() -> Result<wefton_feature_ports::sessions::SessionHostOutcome, WeftonError>
{
    Err(turn_context_error(
        ErrorCode::NotFound,
        "session_message_unavailable",
    ))
}

pub(super) fn run_queued_by_run_id(
    coordinator: &SessionCoordinator,
    request: &wefton_feature_ports::sessions::SessionHostRequest,
) -> Result<Option<wefton_feature_ports::sessions::SessionHostOutcome>, WeftonError> {
    use wefton_contracts::stall_zero::TurnSourceV1;
    let (Some(project), Some(run)) = (request.project.as_deref(), request.run_id.as_deref()) else {
        return Ok(None);
    };
    if !coordinator.stall_zero {
        return Ok(None);
    }
    let store = match coordinator._store.project_store(project) {
        Ok(store) => store,
        Err(error) if error.code == ErrorCode::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    crate::sessions::recovery_identity::ensure_run_available(store, project, &request.agent, run)?;
    let matching = find_dispatch(store, project, |dispatch| {
        dispatch.run_id.as_deref() == Some(run)
    })?;
    let Some(row) = matching else {
        let identity = super::host_resolution::resolve(
            request,
            coordinator._services.as_ref(),
            coordinator._services.as_ref(),
        )?;
        let actor = request
            .actor
            .as_deref()
            .ok_or_else(|| turn_context_error(ErrorCode::Forbidden, "turn_actor_unavailable"))?;
        actor::validate(coordinator._services.as_ref(), project, actor)?;
        let mut records = store.list("runs", &|row| {
            row.fields.get("runId") == Some(&JsonValue::String(run.into()))
        })?;
        if let [row] = records.as_slice()
            && row.fields.get("projectId") == Some(&JsonValue::String(project.into()))
            && row.fields.get("agentId") == Some(&JsonValue::String(identity.agent_id.clone()))
            && let Some(JsonValue::String(id)) = row.fields.get("requestMessageId")
            && super::restart::released_message(store, id)?
        {
            records.clear();
        }
        let legacy = match records.as_slice() {
            [legacy] => legacy,
            [] => {
                let agent = store
                    .get("agents", &identity.agent_id)?
                    .ok_or_else(|| turn_context_error(ErrorCode::NotFound, "agent_not_found"))?;
                if matches!(agent.fields.get("role"), Some(JsonValue::String(role)) if role.eq_ignore_ascii_case("reviewer"))
                {
                    return Err(turn_context_error(
                        ErrorCode::InvalidInput,
                        "review_run_request_required",
                    ));
                }
                use wefton_feature_ports::messages::MessageService;
                let flags = super::model_retirement::requested_flags(request);
                let message = super::host_message::next_queued(
                    None,
                    |cursor| {
                        coordinator
                            ._services
                            .queue(&identity.agent_id, actor, cursor, 200)
                    },
                    |id| {
                        super::model_retirement::queued_is_available(
                            store,
                            &identity.agent_id,
                            id,
                            flags.named().then_some(&flags),
                        )
                    },
                )?;
                let mut scoped = request.clone();
                scoped.agent = identity.agent_id;
                return run_for_message(coordinator, &scoped, &message, None)?.map_or_else(
                    || {
                        Err(turn_context_error(
                            ErrorCode::NotFound,
                            "session_message_unavailable",
                        ))
                    },
                    |outcome| Ok(Some(outcome)),
                );
            }
            _ => {
                return Err(turn_context_error(
                    ErrorCode::Conflict,
                    "turn_run_ambiguous",
                ));
            }
        };
        let field = |key: &str| match legacy.fields.get(key) {
            Some(JsonValue::String(value)) if !value.is_empty() => Some(value.as_str()),
            _ => None,
        };
        if field("projectId") != Some(project)
            || field("agentId") != Some(identity.agent_id.as_str())
            || field("status") != Some("queued")
        {
            return Err(turn_context_error(
                ErrorCode::Conflict,
                "turn_run_scope_mismatch",
            ));
        }
        let message = field("requestMessageId").ok_or_else(|| {
            turn_context_error(ErrorCode::IntegrityFailure, "turn_run_request_missing")
        })?;
        let mut scoped = request.clone();
        scoped.agent = identity.agent_id;
        return run_for_message(coordinator, &scoped, message, Some(legacy))?.map_or_else(
            || {
                Err(turn_context_error(
                    ErrorCode::NotFound,
                    "session_message_unavailable",
                ))
            },
            |outcome| Ok(Some(outcome)),
        );
    };
    let actor = request
        .actor
        .as_deref()
        .ok_or_else(|| turn_context_error(ErrorCode::Forbidden, "turn_actor_unavailable"))?;
    actor::validate(coordinator._services.as_ref(), project, actor)?;
    let target = bound_target(store, &row.dispatch)?;
    if !may_execute(coordinator, &row.dispatch, actor, &target)? {
        return Err(turn_context_error(
            ErrorCode::Forbidden,
            "dispatch_actor_mismatch",
        ));
    }
    let message_id = row.dispatch.message_id.clone().ok_or_else(|| {
        turn_context_error(ErrorCode::Conflict, "dispatch_message_binding_invalid")
    })?;
    if let Some(pause) = wefton_state_ports::effects::current(coordinator._store.root_store())? {
        return Err(pause.refusal());
    }
    super::model_retirement::check_unnamed_request(
        coordinator,
        request,
        store,
        project,
        &target,
        Some(&message_id),
    )?;
    let ledger = DispatchLedger::new(store, project);
    let _turn = store.begin_host_work(
        wefton_state_ports::host_work::WorkKind::Turn,
        &row.dispatch.dispatch_id,
    )?;
    let claimed = ledger.compare_and_swap(
        &row.dispatch.dispatch_id,
        row.dispatch.generation,
        &mut |current| {
            let source = TurnSourceV1::Message {
                message_id: message_id.clone(),
            };
            if current.dispatch.phase != DispatchPhase::Queued
                || current
                    .source
                    .as_ref()
                    .is_some_and(|prior| prior != &source)
            {
                return Err(turn_context_error(
                    ErrorCode::StaleEpoch,
                    "dispatch_claim_stale",
                ));
            }
            current.dispatch.phase = DispatchPhase::Claimed;
            current.source = Some(source);
            Ok(())
        },
        Vec::new(),
    )?;
    let claim = DispatchClaimV1 {
        dispatch: claimed.dispatch,
        source: TurnSourceV1::Message { message_id },
    };
    run_claim(coordinator, request, &claim, true).map(Some)
}

fn find_dispatch(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    mut matches: impl FnMut(&wefton_contracts::stall_zero::DispatchV1) -> bool,
) -> Result<Option<wefton_contracts::stall_zero::LivenessSnapshotV1>, WeftonError> {
    use wefton_contracts::stall_zero::LivenessSnapshotV1;
    use wefton_state_ports::stall_zero::{DISPATCHES, decode};

    let mut matching = None;
    for record in store.list(DISPATCHES, &|_| true)? {
        let row: LivenessSnapshotV1 = decode(&record)?;
        if row.dispatch.project != project || !matches(&row.dispatch) {
            continue;
        }
        if row.dispatch.phase == DispatchPhase::Ended
            && let Some(message) = &row.dispatch.message_id
            && super::restart::released_message(store, message)?
        {
            continue;
        }
        if matching.replace(row).is_some() {
            return Err(turn_context_error(
                ErrorCode::Conflict,
                "dispatch_binding_ambiguous",
            ));
        }
    }
    Ok(matching)
}

pub(super) fn run_for_message(
    coordinator: &SessionCoordinator,
    request: &wefton_feature_ports::sessions::SessionHostRequest,
    message_id: &str,
    legacy_run: Option<&wefton_state_ports::store::StoredRecord>,
) -> Result<Option<wefton_feature_ports::sessions::SessionHostOutcome>, WeftonError> {
    let Some(project) = request
        .project
        .as_deref()
        .filter(|_| coordinator.stall_zero)
    else {
        return Ok(None);
    };
    let store = coordinator._store.project_store(project)?;
    super::restart::ensure_message_available(store, message_id)?;
    let matching = |dispatch: &wefton_contracts::stall_zero::DispatchV1| {
        dispatch.message_id.as_deref() == Some(message_id)
    };
    let Some(row) = find_dispatch(store, project, |dispatch| {
        matching(dispatch) && dispatch.phase != DispatchPhase::Ended
    })?
    else {
        if find_dispatch(store, project, matching)?.is_some() {
            return Err(turn_context_error(
                ErrorCode::NotFound,
                "session_message_unavailable",
            ));
        }
        let Some(row) = store.get("messages", message_id)? else {
            return Ok(None);
        };
        let field = |key: &str| match row.fields.get(key) {
            Some(JsonValue::String(value)) if !value.is_empty() => Some(value.as_str()),
            _ => None,
        };
        if field("project_id") != Some(project)
            || field("delivery_state") != Some("QUEUED")
            || field("to") != Some(request.agent.as_str())
        {
            return Err(turn_context_error(
                ErrorCode::Conflict,
                "dispatch_message_binding_invalid",
            ));
        }
        let agent = store
            .get("agents", &request.agent)?
            .ok_or_else(|| turn_context_error(ErrorCode::NotFound, "agent_not_found"))?;
        if matches!(agent.fields.get("role"), Some(JsonValue::String(role)) if role.eq_ignore_ascii_case("reviewer"))
            && legacy_run.is_none()
        {
            return Err(turn_context_error(
                ErrorCode::InvalidInput,
                "review_run_request_required",
            ));
        }
        let from = field("from").ok_or_else(|| {
            turn_context_error(
                ErrorCode::IntegrityFailure,
                "dispatch_message_binding_invalid",
            )
        })?;
        let requester = if from.starts_with("agent_") {
            format!("agent:{from}")
        } else {
            from.to_owned()
        };
        let id = format!("legacy:{message_id}");
        let now = epoch_ms(coordinator._clock.now());
        let dispatch = wefton_contracts::stall_zero::DispatchV1 {
            project: project.into(),
            dispatch_id: id.clone(),
            request_id: id.clone(),
            intent_digest: id.clone(),
            requester,
            target: request.agent.clone(),
            task_id: field("task_id").map(str::to_owned),
            message_id: Some(message_id.into()),
            run_id: Some(
                request
                    .run_id
                    .clone()
                    .unwrap_or_else(|| format!("run:{id}")),
            ),
            model: None,
            effort: None,
            parent_id: None,
            origin: wefton_contracts::stall_zero::DispatchOrigin::LegacyMessage,
            grant_requirement: None,
            created_at: now,
            admit_by: now.saturating_add(wefton_contracts::stall_zero::ADMISSION_MAX_MS),
            generation: 1,
            phase: DispatchPhase::Queued,
        };
        let actor = request
            .actor
            .as_deref()
            .ok_or_else(|| turn_context_error(ErrorCode::Forbidden, "turn_actor_unavailable"))?;
        actor::validate(coordinator._services.as_ref(), project, actor)?;
        if !may_execute(coordinator, &dispatch, actor, &request.agent)? {
            return Err(turn_context_error(
                ErrorCode::Forbidden,
                "dispatch_actor_mismatch",
            ));
        }
        let ledger = DispatchLedger::new(store, project);
        let mut writes = vec![
            wefton_state_ports::store::AuditedChange::Replace {
                collection: "messages".into(),
                record: row,
            },
            wefton_state_ports::store::AuditedChange::Replace {
                collection: "agents".into(),
                record: agent,
            },
        ];
        if let Some(run) = legacy_run {
            writes.push(wefton_state_ports::store::AuditedChange::Replace {
                collection: "runs".into(),
                record: run.clone(),
            });
        }
        ledger.reserve(dispatch, writes)?;
        let mut pinned = request.clone();
        pinned.run_id = Some(
            request
                .run_id
                .clone()
                .unwrap_or_else(|| format!("run:{id}")),
        );
        return run_queued_by_run_id(coordinator, &pinned);
    };
    let run = row
        .dispatch
        .run_id
        .ok_or_else(|| turn_context_error(ErrorCode::IntegrityFailure, "dispatch_run_missing"))?;
    if request
        .run_id
        .as_ref()
        .is_some_and(|requested| requested != &run)
    {
        return Err(turn_context_error(
            ErrorCode::Conflict,
            "dispatch_run_mismatch",
        ));
    }
    let mut pinned = request.clone();
    pinned.run_id = Some(run);
    run_queued_by_run_id(coordinator, &pinned)
}

pub(super) fn run_next_bound(
    coordinator: &SessionCoordinator,
    request: &wefton_feature_ports::sessions::SessionHostRequest,
) -> Result<Option<wefton_feature_ports::sessions::SessionHostOutcome>, WeftonError> {
    use wefton_feature_ports::{agents::AgentService, messages::MessageService};
    if !coordinator.stall_zero || request.run_id.is_some() {
        return Ok(None);
    }
    let Ok(identity) = super::host_resolution::resolve(
        request,
        coordinator._services.as_ref(),
        coordinator._services.as_ref(),
    ) else {
        return Ok(None);
    };
    let actor = request
        .actor
        .as_deref()
        .ok_or_else(|| turn_context_error(ErrorCode::Forbidden, "turn_actor_unavailable"))?;
    actor::validate(coordinator._services.as_ref(), &identity.project_id, actor)?;
    let store = coordinator._store.project_store(&identity.project_id)?;
    let flags = super::model_retirement::requested_flags(request);
    let named_run = flags.named().then_some(&flags);
    if named_run.is_some() {
        // Refuse unrunnable caller flags before competing for a queued
        // dispatch. A missing or stale dispatch cannot explain this choice.
        let agent = coordinator._services.get_agent(&identity.agent_id)?;
        super::model_check::for_seat(
            coordinator,
            &super::seat_start::SeatStartCheck {
                agent: &agent,
                project_id: &identity.project_id,
                agent_id: &identity.agent_id,
                model_override: flags.model.as_deref(),
                effort_override: flags.effort.as_deref(),
                check_login: false,
                ignore_quota: request.ignore_quota,
                mode: super::seat_start::SeatStartMode::ReadOnly,
                replayed: false,
            },
        )?;
    }
    let next = || {
        super::host_message::next_queued(
            None,
            |cursor| {
                coordinator
                    ._services
                    .queue(&identity.agent_id, actor, cursor, 200)
            },
            |id| {
                super::model_retirement::queued_is_available(
                    store,
                    &identity.agent_id,
                    id,
                    named_run,
                )
            },
        )
    };
    let message = match next() {
        Err(error) if error.code == ErrorCode::NotFound && named_run.is_none() => {
            super::model_retirement::refresh_held(
                coordinator,
                &identity.project_id,
                &identity.agent_id,
                store,
            )?;
            next()
        }
        result => result,
    };
    let message = match message {
        Ok(message) => message,
        Err(error) if error.code == ErrorCode::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut scoped = request.clone();
    scoped.project = Some(identity.project_id);
    scoped.agent = identity.agent_id;
    let mut result = run_for_message(coordinator, &scoped, &message, None)?;
    if let Some(outcome) = &mut result {
        super::host_poll::poll_more_turns(coordinator, &scoped, outcome)?;
    }
    Ok(result)
}

pub(super) fn run_by_id(
    coordinator: &SessionCoordinator,
    request: &wefton_feature_ports::sessions::SessionHostRequest,
    dispatch_id: &str,
) -> Result<wefton_feature_ports::sessions::SessionHostOutcome, WeftonError> {
    if !coordinator.stall_zero {
        return Err(wefton_feature_ports::stall_zero::unavailable());
    }
    let project = request
        .project
        .as_deref()
        .ok_or_else(|| turn_context_error(ErrorCode::InvalidInput, "dispatch_project_required"))?;
    let actor = request
        .actor
        .as_deref()
        .ok_or_else(|| turn_context_error(ErrorCode::Forbidden, "turn_actor_unavailable"))?;
    actor::validate(coordinator._services.as_ref(), project, actor)?;
    let ledger = DispatchLedger::new(coordinator._store.project_store(project)?, project);
    let not_found = || turn_context_error(ErrorCode::NotFound, "dispatch_not_found");
    let row = ledger
        .read_liveness_snapshot(dispatch_id)?
        .ok_or_else(not_found)?;
    let store = coordinator._store.project_store(project)?;
    let source = row.source.ok_or_else(not_found)?;
    let target = source_target(coordinator, store, &row.dispatch, &source)?;
    if !may_execute(coordinator, &row.dispatch, actor, &target)? {
        return Err(not_found());
    }
    let claim = DispatchClaimV1 {
        dispatch: row.dispatch,
        source,
    };
    run_claimed(coordinator, request, &claim)
}
pub(super) fn run_claimed(
    coordinator: &SessionCoordinator,
    request: &wefton_feature_ports::sessions::SessionHostRequest,
    claim: &wefton_contracts::stall_zero::DispatchClaimV1,
) -> Result<wefton_feature_ports::sessions::SessionHostOutcome, WeftonError> {
    run_claim(coordinator, request, claim, false)
}

fn run_claim(
    coordinator: &SessionCoordinator,
    request: &wefton_feature_ports::sessions::SessionHostRequest,
    claim: &wefton_contracts::stall_zero::DispatchClaimV1,
    admission_taken: bool,
) -> Result<wefton_feature_ports::sessions::SessionHostOutcome, WeftonError> {
    use wefton_contracts::stall_zero::TurnSourceV1;
    if !coordinator.stall_zero {
        return Err(wefton_feature_ports::stall_zero::unavailable());
    }
    let dispatch = &claim.dispatch;
    let project = &dispatch.project;
    let store = coordinator._store.project_store(project)?;
    let target = source_target(coordinator, store, dispatch, &claim.source)?;
    let actor = request
        .actor
        .as_deref()
        .ok_or_else(|| turn_context_error(ErrorCode::Forbidden, "turn_actor_unavailable"))?;
    actor::validate(coordinator._services.as_ref(), project, actor)?;
    if !may_execute(coordinator, dispatch, actor, &target)? {
        return Err(turn_context_error(
            ErrorCode::Forbidden,
            "dispatch_actor_mismatch",
        ));
    }
    if let Some(run) = &dispatch.run_id {
        crate::sessions::recovery_identity::ensure_run_available(store, project, &target, run)?;
    }
    let ledger = DispatchLedger::new(coordinator._store.project_store(project)?, project);
    let stale = || turn_context_error(ErrorCode::StaleEpoch, "dispatch_claim_stale");
    let snapshot = ledger
        .read_liveness_snapshot(&dispatch.dispatch_id)?
        .ok_or_else(stale)?;
    if snapshot.dispatch != *dispatch
        || snapshot.source.as_ref() != Some(&claim.source)
        || dispatch.phase != DispatchPhase::Claimed
    {
        return Err(stale());
    }
    let message_id = match &claim.source {
        TurnSourceV1::Message { message_id } => Some(message_id),
        TurnSourceV1::Obligation { .. } => None,
        TurnSourceV1::Direct => {
            return Err(turn_context_error(
                ErrorCode::Unsupported,
                "dispatch_source_unavailable",
            ));
        }
    };
    if dispatch.message_id.as_ref() != message_id || dispatch.run_id.is_none() {
        return Err(turn_context_error(
            ErrorCode::Unsupported,
            "dispatch_binding_unavailable",
        ));
    }
    let mut bound = request.clone();
    bound.project = Some(project.clone());
    bound.agent = target;
    bound.run_id = dispatch.run_id.clone();
    let mut route_default = wefton_state_ports::stall_zero::ModelFlags {
        model: dispatch.model.clone(),
        effort: dispatch.effort.clone(),
    };
    if matches!(
        dispatch.origin,
        wefton_contracts::stall_zero::DispatchOrigin::Ask
            | wefton_contracts::stall_zero::DispatchOrigin::AskRun
            | wefton_contracts::stall_zero::DispatchOrigin::SpawnTask
            | wefton_contracts::stall_zero::DispatchOrigin::AfterSettlement
    ) {
        let run = store
            .get("runs", &dispatch.dispatch_id)?
            .ok_or_else(stale)?;
        let field = |key| {
            run.fields.get(key).and_then(|value| match value {
                JsonValue::String(text) => Some(text.clone()),
                _ => None,
            })
        };
        if field("runId") != dispatch.run_id
            || field("requestMessageId").as_ref() != message_id
            || field("actor").as_ref() != Some(&dispatch.requester)
            || field("agentId").as_ref() != Some(&bound.agent)
        {
            return Err(stale());
        }
        let resolved = wefton_contracts::stall_zero::ResolvedDispatchV1 {
            agent_id: bound.agent.clone(),
            task_id: field("taskId"),
            model: field("model"),
            effort: field("effort"),
            write: run.fields.get("write") == Some(&JsonValue::Bool(true)),
        };
        if snapshot
            .resolved
            .as_ref()
            .is_some_and(|value| value != &resolved)
        {
            return Err(stale());
        }
        route_default.model = resolved.model;
        route_default.effort = resolved.effort;
        bound.write = resolved.write;
    }
    if dispatch.origin == wefton_contracts::stall_zero::DispatchOrigin::Continuation {
        bound.write = false;
        bound.fresh = false;
        bound.context = None;
        bound.ignore_quota = false;
    }
    if matches!(claim.source, TurnSourceV1::Obligation { .. }) {
        bound.write = false;
    }
    bound.once = true;
    if dispatch.grant_requirement.is_some() {
        bound.fresh = true;
    }
    let _turn = if admission_taken {
        None
    } else {
        store.begin_host_work(
            wefton_state_ports::host_work::WorkKind::Turn,
            &dispatch.dispatch_id,
        )?
    };
    let accepted = start(coordinator, claim)?;
    let outcome = (|| {
        if let Some(pause) = wefton_state_ports::effects::current(coordinator._store.root_store())?
        {
            return Err(pause.refusal());
        }
        super::model_retirement::check_unnamed_request(
            coordinator,
            &bound,
            store,
            project,
            &bound.agent,
            message_id.map(String::as_str),
        )?;
        let deadline =
            wefton_state_ports::effects::AdmissionWindow::read(coordinator._store.root_store())?
                .dispatch(store, dispatch)?;
        if deadline.is_some_and(|at| epoch_ms(coordinator._clock.now()) >= at) {
            return Err(turn_context_error(
                ErrorCode::Conflict,
                "dispatch_admission_expired",
            ));
        }
        super::prelaunch_replay::verify_queued_child(store, &accepted)?;
        coordinator.run_host_impl(&bound, Some(&accepted), Some(&route_default))
    })();
    if dispatch.grant_requirement.is_some()
        && let Some(end) = ledger.end(&dispatch.dispatch_id)?
        && end.evidence.class == EndClass::Blocked
        && end.evidence.reason.starts_with("windows_grant_")
    {
        let mut error = turn_context_error(ErrorCode::Unsupported, &end.evidence.reason);
        error.details.insert(
            "dispatchId".into(),
            JsonValue::String(dispatch.dispatch_id.clone()),
        );
        return Err(error);
    }
    match outcome {
        Ok(outcome) => Ok(outcome),
        Err(error) => {
            let mut error = match finish::finish_error(coordinator, &accepted, &error) {
                Ok(()) => error,
                Err(commit_error) => commit_error,
            };
            error.details.insert(
                "dispatchId".into(),
                JsonValue::String(dispatch.dispatch_id.clone()),
            );
            Err(error)
        }
    }
}

fn may_execute(
    coordinator: &SessionCoordinator,
    dispatch: &wefton_contracts::stall_zero::DispatchV1,
    actor: &str,
    target: &str,
) -> Result<bool, WeftonError> {
    use wefton_feature_ports::{agents::AgentService, projects::ProjectService};
    if actor == dispatch.requester || actor.strip_prefix("agent:") == Some(target) {
        return Ok(true);
    }
    let current = &coordinator._services;
    if let Some(leader) = actor.strip_prefix("agent:") {
        return Ok(current.current_leader(&dispatch.project)?.as_deref() == Some(leader));
    }
    Ok(current.project_owner(&dispatch.project)?.as_deref() == Some(actor))
}

fn source_target(
    coordinator: &SessionCoordinator,
    store: &dyn wefton_state_ports::store::StorePort,
    dispatch: &wefton_contracts::stall_zero::DispatchV1,
    source: &wefton_contracts::stall_zero::TurnSourceV1,
) -> Result<String, WeftonError> {
    use wefton_contracts::stall_zero::{DispatchOrigin, TurnSourceV1};
    use wefton_feature_ports::agents::AgentService;
    let TurnSourceV1::Obligation { event_id } = source else {
        return bound_target(store, dispatch);
    };
    let agent = dispatch
        .target
        .strip_prefix("agent:")
        .unwrap_or(&dispatch.target);
    if dispatch.origin != DispatchOrigin::WakeObligation
        || dispatch.message_id.is_some()
        || coordinator
            ._services
            .current_leader(&dispatch.project)?
            .as_deref()
            != Some(agent)
    {
        return Err(turn_context_error(
            ErrorCode::Forbidden,
            "wake_leader_unavailable",
        ));
    }
    let obligation =
        wefton_state_ports::stall_zero::claimed_wake(store, &dispatch.project, agent, event_id)?;
    if wefton_state_ports::effects::AdmissionWindow::read(coordinator._store.root_store())?
        .dispatch(store, dispatch)?
        .is_some_and(|deadline| deadline <= epoch_ms(coordinator._clock.now()))
        || !matches!(&obligation.state, wefton_contracts::stall_zero::WakeState::Claimed {
            dispatch_id, generation
        } if dispatch_id == &dispatch.dispatch_id && *generation == dispatch.generation)
    {
        return Err(turn_context_error(
            ErrorCode::Conflict,
            "wake_claim_expired",
        ));
    }
    Ok(agent.into())
}

fn bound_target(
    store: &dyn wefton_state_ports::store::StorePort,
    dispatch: &wefton_contracts::stall_zero::DispatchV1,
) -> Result<String, WeftonError> {
    let invalid = || turn_context_error(ErrorCode::Conflict, "dispatch_message_binding_invalid");
    let message_id = dispatch.message_id.as_deref().ok_or_else(invalid)?;
    let row = store.get("messages", message_id)?.ok_or_else(invalid)?;
    if row.fields.get("project_id") != Some(&JsonValue::String(dispatch.project.clone())) {
        return Err(invalid());
    }
    match row.fields.get("to") {
        Some(JsonValue::String(target)) if !target.is_empty() => Ok(target.clone()),
        _ => Err(invalid()),
    }
}

pub(super) fn epoch_ms(now: std::time::SystemTime) -> u64 {
    now.duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

pub(super) fn start(
    coordinator: &SessionCoordinator,
    claim: &DispatchClaimV1,
) -> Result<DispatchClaimV1, WeftonError> {
    let dispatch = &claim.dispatch;
    let project = &dispatch.project;
    let ledger = DispatchLedger::new(coordinator._store.project_store(project)?, project);
    let now = epoch_ms(coordinator._clock.now());
    let row = ledger.compare_and_swap(
        &dispatch.dispatch_id,
        dispatch.generation,
        &mut |row| {
            if row.dispatch != *dispatch || row.source.as_ref() != Some(&claim.source) {
                return Err(turn_context_error(
                    ErrorCode::StaleEpoch,
                    "dispatch_claim_stale",
                ));
            }
            row.dispatch.phase = DispatchPhase::Running;
            row.lease_until = Some(now.saturating_add(30_000));
            Ok(())
        },
        Vec::new(),
    )?;
    Ok(DispatchClaimV1 {
        dispatch: row.dispatch,
        source: claim.source.clone(),
    })
}

mod finish;

pub(super) struct Observation<'a> {
    pub(super) coordinator: &'a SessionCoordinator,
    pub(super) claim: &'a DispatchClaimV1,
    pub(super) turn: &'a wefton_contracts::turn_contract::TurnRequest,
    lease_refresh: u64,
    output_flush: u64,
    sequence: u64,
    pending_output: bool,
    active_tools: std::collections::BTreeSet<String>,
    completed_tools: std::collections::BTreeSet<String>,
}

impl<'a> Observation<'a> {
    pub(super) fn new(
        coordinator: &'a SessionCoordinator,
        claim: &'a DispatchClaimV1,
        turn: &'a wefton_contracts::turn_contract::TurnRequest,
    ) -> Self {
        Self {
            coordinator,
            claim,
            turn,
            lease_refresh: 0,
            output_flush: 0,
            sequence: 0,
            pending_output: false,
            active_tools: Default::default(),
            completed_tools: Default::default(),
        }
    }

    fn ledger(&self) -> Result<DispatchLedger<'_>, WeftonError> {
        let project = &self.claim.dispatch.project;
        Ok(DispatchLedger::new(
            self.coordinator._store.project_store(project)?,
            project,
        ))
    }

    fn progress(
        &mut self,
        observed_at: u64,
        kind: wefton_contracts::stall_zero::ProgressKind,
        activity_id: Option<String>,
    ) -> Result<(), WeftonError> {
        use wefton_contracts::stall_zero::ProgressV1;
        self.sequence = self.sequence.saturating_add(1);
        self.ledger()?.record_progress(ProgressV1 {
            dispatch_id: self.claim.dispatch.dispatch_id.clone(),
            generation: self.claim.dispatch.generation,
            source_seq: self.sequence,
            observed_at,
            kind,
            activity_id,
        })?;
        Ok(())
    }
}

impl crate::turn_dispatch::DurableObservation for Observation<'_> {
    fn tick(&mut self) -> Result<(), WeftonError> {
        use wefton_contracts::stall_zero::ProgressKind;
        let now = epoch_ms(self.coordinator._clock.now());
        if now >= self.lease_refresh {
            self.ledger()?.compare_and_swap(
                &self.claim.dispatch.dispatch_id,
                self.claim.dispatch.generation,
                &mut |row| {
                    if row.dispatch != self.claim.dispatch {
                        return Err(turn_context_error(
                            ErrorCode::StaleEpoch,
                            "dispatch_claim_stale",
                        ));
                    }
                    row.started_at.get_or_insert(now);
                    row.lease_until = Some(now.saturating_add(30_000));
                    Ok(())
                },
                Vec::new(),
            )?;
            self.lease_refresh = now.saturating_add(10_000);
        }
        if self.pending_output && now >= self.output_flush {
            self.progress(now, ProgressKind::AssistantOutput, None)?;
            self.pending_output = false;
            self.output_flush = now.saturating_add(5_000);
        }
        Ok(())
    }

    fn event(
        &mut self,
        event: &wefton_contracts::turn_contract::TurnEvent,
    ) -> Result<(), WeftonError> {
        use wefton_contracts::{stall_zero::ProgressKind, turn_contract::TurnEventKind};
        let now = epoch_ms(self.coordinator._clock.now());
        match &event.event {
            TurnEventKind::Text { text } if !text.is_empty() => {
                self.pending_output = true;
                self.tick()?;
            }
            TurnEventKind::ToolStart { activity_id }
                if !self.completed_tools.contains(activity_id)
                    && self.active_tools.insert(activity_id.clone()) =>
            {
                self.progress(now, ProgressKind::ToolStarted, Some(activity_id.clone()))?;
            }
            TurnEventKind::ToolEnd { activity_id } if self.active_tools.remove(activity_id) => {
                self.completed_tools.insert(activity_id.clone());
                self.progress(now, ProgressKind::ToolEnded, Some(activity_id.clone()))?;
            }
            _ => {}
        }
        Ok(())
    }

    fn timeout(&mut self, reason: &str) -> Result<(), WeftonError> {
        let observed_at = epoch_ms(self.coordinator._clock.now());
        self.ledger()?.stage_timeout(
            &self.claim.dispatch.dispatch_id,
            self.claim.dispatch.generation,
            TurnEndEvidenceV1 {
                agent: Some(self.turn.agent_id.clone()),
                turn_id: Some(self.turn.turn_id.clone()),
                ended_at: observed_at,
                observed_at,
                class: EndClass::TimedOut,
                reason: if matches!(reason, "max_turn_time" | "timeout") {
                    "timeout_total"
                } else {
                    reason
                }
                .into(),
                need: None,
                cleanup: None,
                reply_ref: None,
                result_ref: None,
                turn_outcome: None,
            },
        )?;
        Ok(())
    }
}

pub fn construct_with_verified_turns(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    planner: Option<std::sync::Arc<dyn crate::retained_plan::RetainedLaunchPlanner>>,
    resources: std::sync::Arc<dyn Fn() -> String + Send + Sync>,
    links: Option<std::sync::Arc<dyn wefton_skills::SkillFolders>>,
) -> Result<(), WeftonError> {
    construct_with_grant_ports(
        state,
        execution,
        services,
        planner,
        resources,
        links,
        Default::default(),
    )
}

pub fn construct_with_grant_ports(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    planner: Option<std::sync::Arc<dyn crate::retained_plan::RetainedLaunchPlanner>>,
    resources: std::sync::Arc<dyn Fn() -> String + Send + Sync>,
    links: Option<std::sync::Arc<dyn wefton_skills::SkillFolders>>,
    resource_ports: wefton_execution_ports::resource_grant::ResourcePorts,
) -> Result<(), WeftonError> {
    construct_with_grant_ports_l1_and_mods(
        state,
        execution,
        services,
        planner,
        resources,
        links,
        resource_ports,
        None,
        None,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn construct_with_grant_ports_l1_and_mods(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
    planner: Option<std::sync::Arc<dyn crate::retained_plan::RetainedLaunchPlanner>>,
    resources: std::sync::Arc<dyn Fn() -> String + Send + Sync>,
    links: Option<std::sync::Arc<dyn wefton_skills::SkillFolders>>,
    resource_ports: wefton_execution_ports::resource_grant::ResourcePorts,
    l1_staging: Option<super::l1_staging::L1StagingHook>,
    mod_store: Option<std::sync::Arc<dyn wefton_state_ports::mod_store::ModStorePort>>,
    brief_guard: Option<super::BriefGuard>,
) -> Result<(), WeftonError> {
    super::construct_with(
        state,
        execution,
        services,
        planner,
        resources,
        links,
        false,
        Some(resource_ports),
        l1_staging,
        None,
        mod_store,
        brief_guard,
    )
}
