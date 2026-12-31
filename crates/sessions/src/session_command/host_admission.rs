use super::*;
use std::borrow::Cow;
use std::cell::Cell;
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use wefton_contracts::model_ids::SeatPool;
use wefton_feature_ports::{agents::AgentService, projects::ProjectService};
use wefton_state_ports::audit::{AuditRelayBudget, relay_audit_obligations, sanitize_audit_event};
use wefton_state_ports::store::AuditObligation;

pub(super) struct Ready {
    pub(super) pool: SeatPool,
    pub(super) _rest_trial: Option<Box<dyn wefton_state_ports::store::AdvisoryLock>>,
    pub(super) runtime_labels: std::collections::BTreeMap<String, JsonValue>,
    pub(super) admitted: turn_context::HostAdmitted,
    pub(super) instructions: Option<String>,
    pub(super) review: Option<review_turn::LaunchAssignment>,
    pub(super) clock: wefton_contracts::platform_policy_records::OperationClock,
    pub(super) snapshot: Option<wefton_state_ports::store::StoredRecord>,
    pub(super) context_decision: wefton_session_rules::context::ContextDecision,
    pub(super) explicit_context: Option<ContextPolicy>,
    pub(super) repair_resume: bool,
    pub(super) context_message: Option<String>,
    pub(super) obligations: Vec<AuditObligation>,
    pub(super) send_boundary: Arc<AtomicU8>,
    /// Set when this launch routed the message and no runtime has seen it yet.
    pub(super) routed_message: Option<String>,
    pub(super) model_choice: model_retirement::TurnChoice,
    /// Set when a changed effort dropped a stored conversation the runtime
    /// cannot switch: the command answer names it.
    pub(super) conversation_restarted:
        Option<wefton_feature_ports::sessions::ConversationRestarted>,
    /// Why a resumable policy started a new conversation instead.
    pub(super) continuity_fallback_reason: Option<&'static str>,
}

impl Ready {
    pub(super) fn first_prompt(&self) -> bool {
        self.admitted.runtime_session_id.is_none()
            || self.snapshot.as_ref().is_some_and(|row| {
                row.fields.get("rolePromptSent") == Some(&JsonValue::Bool(false))
            })
    }

    pub(super) fn with_instructions<'a>(&self, prompt: Cow<'a, str>) -> Cow<'a, str> {
        match &self.instructions {
            Some(text) => Cow::Owned(format!(
                "## Session instructions\n\n{text}\n\n---\n\n{prompt}"
            )),
            None => prompt,
        }
    }

    pub(super) fn launch_access(
        &self,
        write: bool,
    ) -> wefton_execution_ports::transport::RuntimeWriteAccess {
        use wefton_execution_ports::transport::RuntimeWriteAccess;
        if write || self.review.is_some() {
            RuntimeWriteAccess::Write
        } else {
            RuntimeWriteAccess::Read
        }
    }
}

pub(super) fn new_id(kind: &str) -> Result<String, WeftonError> {
    let id = wefton_foundation::core_ids::new_id(kind)?;
    Ok(wefton_foundation::core_ids::opaque_id_text(&id).to_owned())
}

pub(super) fn bound_request(
    store: &dyn wefton_state_ports::store::StorePort,
    run: &str,
    identity: &host_resolution::HostIdentity,
) -> Result<Option<String>, WeftonError> {
    let wefton_state_ports::store::Bounded::Complete(rows) = store.list_bounded(
        "runs",
        &|row| matches!(row.fields.get("runId"), Some(JsonValue::String(id)) if id == run),
        2,
        100_000,
    )?
    else {
        return Err(turn_context_error(
            ErrorCode::LimitExceeded,
            "session_run_lookup_limit",
        ));
    };
    let row = match rows.as_slice() {
        [] => return Ok(None),
        [row] => row,
        _ => {
            return Err(turn_context_error(
                ErrorCode::Conflict,
                "turn_run_ambiguous",
            ));
        }
    };
    let field = |name: &str| match row.fields.get(name) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.as_str()),
        _ => None,
    };
    if field("projectId") != Some(identity.project_id.as_str())
        || field("agentId") != Some(identity.agent_id.as_str())
    {
        return Err(turn_context_error(
            ErrorCode::Conflict,
            "turn_run_scope_mismatch",
        ));
    }
    if let Some(id) = field("requestMessageId")
        && restart::released_message(store, id)?
    {
        return Ok(None);
    }
    if field("status") != Some("queued") {
        return Err(turn_context_error(
            ErrorCode::Conflict,
            "turn_run_not_queued",
        ));
    }
    field("requestMessageId")
        .map(str::to_owned)
        .map(Some)
        .ok_or_else(|| turn_context_error(ErrorCode::IntegrityFailure, "turn_run_request_missing"))
}

pub(super) fn sfield<'a>(
    row: &'a wefton_state_ports::store::StoredRecord,
    key: &str,
) -> Option<&'a str> {
    match row.fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.as_str()),
        _ => None,
    }
}

/// The task a turn is working on, recorded at turn start: the routed
/// message's task when the agent is its assignee or reviewer, else the
/// agent's single active assignment. Ambiguous or unassigned agents record
/// no task rather than a guessed one.
pub(super) fn resolve_current_task(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    agent: &str,
    message_id: &str,
) -> Result<Option<String>, WeftonError> {
    if let Some(message) = store.get("messages", message_id)?
        && let Some(task_id) = sfield(&message, "task_id")
        && let Some(task) = store.get("tasks", task_id)?
        && sfield(&task, "projectId") == Some(project)
        && (sfield(&task, "assignee") == Some(agent)
            || sfield(&task, "reviewerAgentId") == Some(agent))
    {
        return Ok(Some(task_id.to_owned()));
    }
    let mut active: Vec<String> = store
        .list("tasks", &|_| true)?
        .into_iter()
        .filter(|row| {
            sfield(row, "projectId") == Some(project)
                && sfield(row, "assignee") == Some(agent)
                && matches!(sfield(row, "state"), Some("ASSIGNED" | "IN_PROGRESS"))
        })
        .map(|row| row.id)
        .collect();
    if active.len() == 1 {
        Ok(active.pop())
    } else {
        Ok(None)
    }
}

pub(super) fn pending_review_run(
    coordinator: &SessionCoordinator,
    identity: &host_resolution::HostIdentity,
    request: &wefton_feature_ports::sessions::SessionHostRequest,
) -> Result<Option<String>, WeftonError> {
    let agent = coordinator._services.get_agent(&identity.agent_id)?;
    if !matches!(&agent, JsonValue::Object(fields)
        if matches!(fields.get("role"), Some(JsonValue::String(role)) if forces_fresh_conversation(role)))
    {
        return Ok(None);
    }
    let actor = request
        .actor
        .as_deref()
        .ok_or_else(|| turn_context_error(ErrorCode::Forbidden, "turn_actor_unavailable"))?;
    actor::validate(coordinator._services.as_ref(), &identity.project_id, actor)?;
    let store = coordinator._store.project_store(&identity.project_id)?;
    let rows = store.list_bounded("runs", &|row| {
        let field = |key: &str, value: &str| matches!(row.fields.get(key), Some(JsonValue::String(text)) if text == value);
        field("projectId", &identity.project_id) && field("agentId", &identity.agent_id) && field("status", "queued")
    }, 1024, 100_000)?;
    let wefton_state_ports::store::Bounded::Complete(rows) = rows else {
        return Err(turn_context_error(
            ErrorCode::Conflict,
            "review_run_request_scan_limit",
        ));
    };
    let mut runs = Vec::new();
    for row in rows {
        let Some(JsonValue::String(message_id)) = row.fields.get("requestMessageId") else {
            continue;
        };
        let Some(message) = store.get("messages", message_id)? else {
            continue;
        };
        let field = |key: &str, value: &str| matches!(message.fields.get(key), Some(JsonValue::String(text)) if text == value);
        if !host_poll::is_queued(&message)
            || !field("project_id", &identity.project_id)
            || !field("to", &identity.agent_id)
            || !matches!(message.fields.get("body"), Some(JsonValue::Object(body)) if matches!(body.get("kind"), Some(JsonValue::String(kind)) if kind == "review_request"))
        {
            continue;
        }
        let Some(JsonValue::String(run)) = row.fields.get("runId") else {
            return Err(turn_context_error(
                ErrorCode::IntegrityFailure,
                "review_run_request_invalid",
            ));
        };
        if wefton_foundation::core_ids::validate_id(run).is_err() {
            return Err(turn_context_error(
                ErrorCode::IntegrityFailure,
                "review_run_request_invalid",
            ));
        }
        runs.push(run.clone());
    }
    runs.sort();
    match runs.as_slice() {
        [run] => Ok(Some(run.clone())),
        [] => Err(WeftonError {
            code: ErrorCode::NotFound,
            message: "No pending review requests / 沒有待處理的審查請求".into(),
            details: [(
                "reason".into(),
                JsonValue::String("review_run_request_none".into()),
            )]
            .into(),
        }),
        _ => Err(WeftonError {
            code: ErrorCode::Conflict,
            message: format!(
                "Several pending review requests: {}. Run: {run} / 有多個待處理的審查請求：{}。執行：{run}",
                runs.iter().take(10).cloned().collect::<Vec<_>>().join(", "),
                runs.iter().take(10).cloned().collect::<Vec<_>>().join(", "),
                run = wefton_foundation::next_command::PrintedCommand::wefton(&["session", "run",])
                    .flag("agent", &identity.agent_id)
                    .flag_raw("run-id", "<run>"),
            ),
            details: [(
                "reason".into(),
                JsonValue::String("review_run_request_ambiguous".into()),
            )]
            .into(),
        }),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn admit<'a>(
    coordinator: &'a SessionCoordinator,
    request: &wefton_feature_ports::sessions::SessionHostRequest,
    identity: &host_resolution::HostIdentity,
    evidence: &'a wefton_feature_ports::intake::EffectEvidence,
    scope: &wefton_feature_ports::intake::EffectScope,
    claim: Option<&wefton_contracts::stall_zero::DispatchClaimV1>,
    choice: &model_retirement::TurnChoice,
    check_lock: &dyn Fn() -> Result<(), WeftonError>,
) -> Result<(Ready, AdmissionRelease<'a>), WeftonError> {
    let instructions = request
        .instructions
        .as_deref()
        .map(|file| crate::instructions::load_instructions(coordinator._store.as_ref(), file))
        .transpose()?
        .map(|loaded| loaded.text);
    let project_store = coordinator._store.project_store(&identity.project_id)?;
    let limits = coordinator
        ._services
        .effective_project_limits(&identity.project_id)?;
    let host_limits = wefton_policy_rules::policy_limits::retention_limits_of(&limits)?;
    if let Some(warning) = crate::disk_admission::check_disk(
        coordinator._store.filesystem(),
        &coordinator._data_dir,
        &host_limits,
    )? {
        wefton_foundation::eprintln_clean!("{warning}");
    }
    let mut request = request.clone();
    request.operation_budget_ms = Some(host_budget::resolve_requested(
        &limits,
        request.operation_budget_ms,
    )?);
    let budget = request.operation_budget_ms.ok_or_else(|| {
        turn_context_error(ErrorCode::IntegrityFailure, "turn_operation_budget_invalid")
    })?;
    let run = scope
        .run_id
        .as_ref()
        .filter(|run| !run.is_empty())
        .ok_or_else(|| turn_context_error(ErrorCode::IntegrityFailure, "turn_run_id_unavailable"))?
        .clone();
    if request
        .run_id
        .as_ref()
        .is_some_and(|requested| requested != &run)
    {
        return Err(turn_context_error(
            ErrorCode::IntegrityFailure,
            "turn_run_id_mismatch",
        ));
    }
    let lock = crate::continuity::acquire_project_lock(
        coordinator._store.store(),
        Some(&identity.project_id),
    )?;
    let epoch = crate::sessions::recovery_identity::current_epoch_for(
        project_store,
        &identity.project_id,
        &identity.agent_id,
        &run,
    );
    let released = lock.release();
    let epoch = epoch?;
    released?;
    let launch_pool = SeatPool::new(
        &identity.runtime_plugin_id,
        None,
        request.model.as_deref(),
        None,
    );
    let seat = host_runtime_holds::seat_pool_for(
        coordinator,
        &identity.project_id,
        &identity.agent_id,
        &launch_pool,
    )?;
    host_runtime_holds::admit_agent(
        coordinator,
        &identity.project_id,
        &identity.agent_id,
        &seat,
        request.model.as_deref(),
    )?;
    let mut platform_scope = coordinator._platform_scope.clone();
    platform_scope.project_id = Some(identity.project_id.clone());
    let clock = host_operation_clock(
        coordinator._lifecycle_clocks.as_ref(),
        &new_id("operation")?,
        HostClockStart {
            scope: &platform_scope,
            owner_epoch: epoch,
            phase: "turn",
            budget_ms: budget,
        },
    )?;
    let agent = coordinator._services.get_agent(&identity.agent_id)?;
    let reviewer = matches!(&agent, JsonValue::Object(fields)
        if matches!(fields.get("role"), Some(JsonValue::String(role)) if forces_fresh_conversation(role)));
    let continuation = claim.is_some_and(|claim| {
        claim.dispatch.origin == wefton_contracts::stall_zero::DispatchOrigin::Continuation
    });
    let obligation = claim.and_then(|claim| match &claim.source {
        wefton_contracts::stall_zero::TurnSourceV1::Obligation { event_id } => Some(event_id),
        _ => None,
    });
    let restart = restart::reserved(
        project_store,
        &identity.project_id,
        &identity.agent_id,
        &run,
    )?;
    let mut bound_request = match request.run_id.as_deref().filter(|_| obligation.is_none()) {
        Some(run) => bound_request(project_store, run, identity)?,
        None => None,
    };
    if let Some(next) = &restart {
        let [message] = next.request_message_ids.as_slice() else {
            return Err(crate::sessions::recovery_provider::refusal("claim_lost"));
        };
        if !request.fresh || request.write || bound_request.as_ref().is_some_and(|id| id != message)
        {
            return Err(crate::sessions::recovery_provider::refusal("claim_lost"));
        }
        bound_request = Some(message.clone());
    }
    if bound_request.is_none()
        && let Some(claim) = claim
        && matches!(
            claim.dispatch.origin,
            wefton_contracts::stall_zero::DispatchOrigin::LegacyMessage
                | wefton_contracts::stall_zero::DispatchOrigin::Continuation
        )
        && let wefton_contracts::stall_zero::TurnSourceV1::Message { message_id } = &claim.source
    {
        // An imported message has a canonical run ID even if the old sender
        // never created a run row. The claimed ledger is its binding.
        bound_request = Some(message_id.clone());
    }
    if let Some(claim) = claim
        && bound_request != claim.dispatch.message_id
    {
        return Err(turn_context_error(
            ErrorCode::Conflict,
            "dispatch_message_mismatch",
        ));
    }
    if bound_request.is_none() && choice.flags.named() {
        bound_request.clone_from(&choice.message);
    }
    let review_resume = if reviewer
        && identity.runtime_plugin_id == "openai.codex"
        && let Some(message) = bound_request.as_deref()
        && let Some(row) = project_store.get(
            super::research_report::continuation::REVIEW_RUNTIME_RESUMES,
            message,
        )? {
        let runtime = sfield(&row, "runtimeSessionId").ok_or_else(|| {
            turn_context_error(ErrorCode::IntegrityFailure, "review_resume_invalid")
        })?;
        review_turn::launch_assignment(
            project_store,
            &identity.project_id,
            &identity.agent_id,
            message,
        )?;
        Some(runtime.to_owned())
    } else {
        None
    };
    // A reviewer discards stale continuity even if no review request can
    // be routed. A pinned retry of a review already in progress is fenced
    // separately by its request and runtime identity.
    if reviewer
        && review_resume.is_none()
        && let Some(stale) = project_store.get(
            &crate::continuity::runtime_sessions_collection(),
            &identity.agent_id,
        )?
    {
        discard_continuity(
            coordinator,
            &identity.project_id,
            &identity.agent_id,
            stale.version,
        )?;
    }
    let turn = match &restart {
        Some(next) => next
            .turn_id
            .clone()
            .ok_or_else(|| crate::sessions::recovery_provider::refusal("claim_lost"))?,
        None => new_id("turn")?,
    };
    let pid = coordinator._runner_host.self_pid()?;
    let route = wefton_feature_ports::messages::RouteRun {
        run_id: &run,
        turn_id: &turn,
        pid,
        started_at: coordinator
            ._runner_host
            .process_start_identity(pid, Duration::from_secs(2))
            .ok()
            .flatten(),
        dispatch: claim.map(|claim| {
            (
                claim.dispatch.dispatch_id.as_str(),
                claim.dispatch.generation,
            )
        }),
    };
    let route_host = if obligation.is_none() {
        Some(RouteHost {
            turn: turn.clone(),
            store: project_store,
            _lock: wefton_messages::tasks_messages::route_owner::lock_host(project_store, &turn)?,
        })
    } else {
        None
    };
    let legacy_route = || {
        let review = if reviewer {
            let selected = bound_request.as_deref().ok_or_else(|| {
                turn_context_error(ErrorCode::InvalidInput, "review_run_request_required")
            })?;
            // A review request (or its correction) launches the review; any
            // other bound message — a leader's question about a task — runs
            // a plain turn whose reply goes back as an answer.
            if review_request_message(project_store, selected)? {
                Some(review_turn::launch_assignment(
                    project_store,
                    &identity.project_id,
                    &identity.agent_id,
                    selected,
                )?)
            } else {
                None
            }
        } else {
            None
        };
        let message = if let Some(event_id) = obligation {
            if coordinator
                ._services
                .current_leader(&identity.project_id)?
                .as_deref()
                != Some(identity.agent_id.as_str())
            {
                return Err(turn_context_error(
                    ErrorCode::Forbidden,
                    "wake_leader_unavailable",
                ));
            }
            wefton_state_ports::stall_zero::wake_prompt_key(event_id)
        } else {
            host_message::select_and_route(
                project_store,
                coordinator._services.as_ref(),
                &identity.agent_id,
                &evidence.principal,
                bound_request.as_deref(),
                Some(&route),
                coordinator._clock.now(),
                choice,
            )?
        };
        let task = if let Some(review) = &review {
            Some(review.task.clone())
        } else if cfg!(windows) && request.write && !reviewer {
            let row = project_store.get("messages", &message)?.ok_or_else(|| {
                turn_context_error(ErrorCode::IntegrityFailure, "turn_run_request_missing")
            })?;
            match row.fields.get("task_id") {
                Some(JsonValue::String(task)) if !task.is_empty() => Some(task.clone()),
                _ => None,
            }
        } else {
            None
        };
        // Worker turns arrive with no task in the request: record the task
        // the agent is currently assigned to, so the turn record (and the
        // run ledger reading it) is bound to that task from the start.
        let task = match task {
            Some(task) => Some(task),
            None => resolve_current_task(
                project_store,
                &identity.project_id,
                &identity.agent_id,
                &message,
            )?,
        };
        Ok::<_, WeftonError>((review, message, task))
    };
    #[cfg(all(windows, target_arch = "x86_64"))]
    let (review, message, task, windows_context) = if coordinator.native_standalone {
        let routed = windows_standalone::route(
            coordinator,
            identity,
            &request,
            &evidence.principal,
            bound_request.as_deref(),
            &route,
            reviewer,
            choice,
        )?;
        (
            routed.review,
            routed.message,
            Some(routed.task),
            Some(routed.explicit_context),
        )
    } else {
        let (review, message, task) = legacy_route()?;
        (review, message, task, None)
    };
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    let (review, message, task) = legacy_route()?;
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    let windows_context: Option<Option<ContextPolicy>> = None;
    /* A direct launch (no dispatch claim) routed this message itself, so it */
    /* alone may put it back; claimed dispatches are replayed by their ledger. */
    /* The Windows standalone route owns its settlement (snapshot/cancel), */
    /* so only legacy routing — on any OS — may requeue here. */
    let routed_here = claim.is_none() && obligation.is_none() && windows_context.is_none();
    let mut release = AdmissionRelease::new(
        coordinator,
        &evidence.principal,
        routed_here.then(|| message.clone()),
    );
    release._route_host = route_host;
    #[cfg(all(target_os = "linux", feature = "test-runtime", not(test)))]
    if coordinator
        ._store
        .filesystem()
        .entry_stat(&coordinator._data_dir.join("scratch/route-recovery-pause"))
        .is_ok()
    {
        let root =
            research_report::boundary(coordinator._store.filesystem(), &coordinator._data_dir)?;
        let marker = std::path::Path::new("route-recovery-point");
        root.create_file(marker, b"routed", 0o600)?;
        let elapsed = coordinator._clock.elapsed_origin();
        while elapsed() < Duration::from_secs(60) && root.stat(marker)?.is_some() {
            coordinator._clock.sleep(20);
        }
    }
    let reserve = |admitted: &crate::turn_admission::AdmittedTurn| release.reserve(admitted);
    let after_route = || -> Result<Ready, WeftonError> {
        if let Some(id) = task.as_deref() {
            let row = project_store.get("tasks", id)?.ok_or_else(|| {
                turn_context_error(ErrorCode::IntegrityFailure, "turn_task_missing")
            })?;
            wefton_messages::task_lifecycle::check_turn_budget(
                coordinator._store.store(),
                &identity.project_id,
                &row,
                &identity.agent_id,
            )?;
        }
        let current = host_context::read_message(
            project_store,
            &identity.project_id,
            &identity.agent_id,
            &message,
        )?;
        let current_task = current.as_ref().and_then(host_context::task_id);
        let snapshot = project_store.get(
            &crate::continuity::runtime_sessions_collection(),
            &identity.agent_id,
        )?;
        let previous = if let Some(snapshot) = &snapshot
            && !reviewer
        {
            host_context::conversation_message(
                project_store,
                &identity.project_id,
                &identity.agent_id,
                snapshot,
            )?
        } else {
            None
        };
        let prior_task = previous.as_ref().and_then(host_context::task_id);
        let repair_session = if let Some(message) = current
            .as_ref()
            .filter(|row| row.id.starts_with("repair-confirm:"))
        {
            use wefton_feature_ports::review_freshness::{
                repair_confirmation_request, repair_question_session,
            };
            let missing = || {
                turn_context_error(
                    ErrorCode::Conflict,
                    "repair_confirmation_session_unavailable",
                )
            };
            let task = current_task.ok_or_else(missing)?;
            let task = project_store.get("tasks", task)?.ok_or_else(missing)?;
            if repair_confirmation_request(&task.fields).as_deref() != Some(&message.id)
                || sfield(&task, "assignee") != Some(identity.agent_id.as_str())
            {
                return Err(missing());
            }
            Some(repair_question_session(message).ok_or_else(missing)?)
        } else {
            None
        };
        let explicit_context = match windows_context {
            Some(policy) => policy,
            None if repair_session.is_some() => Some(ContextPolicy::Continue),
            None => explicit_context(coordinator, &request, identity, current.as_ref(), reviewer)?,
        };
        let decision = host_context::decide(
            reviewer,
            explicit_context.clone(),
            current_task.map(str::to_owned),
            prior_task.map(str::to_owned),
            current.as_ref().and_then(host_context::dispatched_policy),
        );
        let can_resume =
            decision.policy != ContextPolicy::Fresh && !continuation && restart.is_none();
        let selection = select_continuity(
            coordinator,
            &request,
            identity,
            &agent,
            snapshot.as_ref(),
            can_resume,
            review_resume.as_deref(),
        )?;
        let selected = selection.selected;
        let continuity = selected.as_ref().map(|selected| &selected.record);
        if repair_session.is_some_and(|session| {
            continuity.is_none_or(|record| record.runtime_session_id != session)
        }) {
            return Err(turn_context_error(
                ErrorCode::Conflict,
                "repair_confirmation_session_unavailable",
            ));
        }
        let repair_resume = repair_session.is_some();
        let context_message = current
            .filter(|row| host_context::task_id(row).is_some())
            .or(selected.as_ref().and(previous))
            .map(|row| row.id);

        let return_instructions = if review.is_none()
            && let Some(row) = project_store.get("messages", &message)?
        {
            wefton_messages::task_lifecycle::start_dependent(
                &coordinator._store,
                &coordinator._clock,
                check_lock,
                &identity.project_id,
                &identity.agent_id,
                &row,
                coordinator._clock.now(),
            )?
        } else {
            None
        };
        let session = match &selected {
            Some(selected) => selected.work_session.clone(),
            None => new_id("session")?,
        };
        let session = restart
            .as_ref()
            .map_or(session, |next| next.session_id.clone());
        let cancel_revision = coordinator
            ._running_hosts
            .lock()
            .map_err(|_| {
                turn_context_error(ErrorCode::IntegrityFailure, "turn_host_registry_invalid")
            })?
            .initial_cancel_revision();
        let opaque = format!("session.run/{}/{}/{}", identity.project_id, session, turn);
        let encoded: String = opaque.bytes().map(|b| format!("{b:02x}")).collect();
        let key = format!("audit.obligation/{encoded}");
        let event = sanitize_audit_event(
            &evidence.principal,
            "session.run",
            &JsonValue::String(identity.project_id.clone()),
            &JsonValue::String(run.clone()),
            &JsonValue::Object(BTreeMap::from([(
                "outboxKey".into(),
                JsonValue::String(key.clone()),
            )])),
            &coordinator._held,
        )?;
        let tail = coordinator._store.audit().read_tail(1, &mut |_| {})?;
        let obligations = [AuditObligation {
            key,
            after_seq: tail.last().map_or(0, |row| row.seq),
            event,
        }];
        let launch_opaque = format!("session.open/{}/{}/{}", identity.project_id, session, turn);
        let launch_encoded: String = launch_opaque.bytes().map(|b| format!("{b:02x}")).collect();
        let launch_key = format!("audit.obligation/{launch_encoded}");
        let launch_event = sanitize_audit_event(
            &evidence.principal,
            "session.open",
            &JsonValue::String(identity.project_id.clone()),
            &JsonValue::String(run.clone()),
            &JsonValue::Object(BTreeMap::from([(
                "outboxKey".into(),
                JsonValue::String(launch_key.clone()),
            )])),
            &coordinator._held,
        )?;
        let launch_obligations = vec![AuditObligation {
            key: launch_key,
            after_seq: tail.last().map_or(0, |row| row.seq),
            event: launch_event,
        }];
        let admission = crate::turn_admission::UsageTurnAdmission::new(
            coordinator._services.clone(),
            coordinator._clock.clone(),
        );
        let barrier = coordinator
            ._data_dir
            .join("locks")
            .join("audit-obligations.lock");
        let elapsed = coordinator._clock.elapsed_origin();
        let mut relay_budget = AuditRelayBudget {
            max_clear_attempts: 3,
            max_rows: 64,
            max_steps: 512,
            max_elapsed: Duration::from_secs(10),
            rows_used: 0,
            steps_used: 0,
            cleared: 0,
            last_elapsed: Duration::ZERO,
        };
        // A pool that cannot be read (corrupt, unavailable, over-limit) fails
        // the turn: only a successfully read empty pool falls back to legacy
        // admission.
        let has_pool = !wefton_usage::vendor_accounts::ordered(
            coordinator._store.store(),
            &identity.runtime_plugin_id,
        )?
        .is_empty();
        let runtime_labels = coordinator
            ._retained_planner
            .as_ref()
            .map(|p| p.runtime_labels(&identity.runtime_plugin_id))
            .transpose()?
            .unwrap_or_default();
        let capability_probe = |runtime: &str| {
            use wefton_feature_ports::agents::AgentService as _;
            coordinator._services.capabilities(runtime)
        };
        let prepare_usage = |pool: SeatPool| -> Result<_, WeftonError> {
            use wefton_feature_ports::usage::UsageService;
            let host = turn_context::HostAdmissionInput {
                lock_store: coordinator._store.store(),
                project_store,
                project: &identity.project_id,
                agent: &identity.agent_id,
                runtime: &identity.runtime_plugin_id,
                run: &run,
                session: &session,
                turn: &turn,
                message: &message,
                task_ids: task.as_slice(),
                actor: &evidence.principal,
                model: request.model.clone(),
                pool,
                ignore_quota: request.ignore_quota,
                cancel_revision,
                continuity,
                clock: clock.clone(),
                stop_owner: coordinator._lifecycle.as_ref(),
                admission: &admission,
                reserved: &reserve,
                effects: coordinator._services.as_ref(),
                capability_probe: &capability_probe,
                evidence,
                scope,
                obligations: &obligations,
            };
            coordinator._services.prepare_turn_usage(
                host.project,
                Some(&host.usage_turn()),
                &host.pool,
                host.ignore_quota,
                request.operation_budget_ms,
                coordinator._clock.now(),
            )?;
            Ok(host)
        };
        let mut relay = || {
            relay_audit_obligations(
                coordinator._store.as_ref(),
                &barrier,
                Some(&identity.project_id),
                &coordinator._held,
                &mut relay_budget,
                elapsed.as_ref(),
            )
        };
        let (admitted, pool) = if !has_pool {
            let admitted = turn_context::admit_host(prepare_usage(seat.clone())?, &mut relay)
                .map_err(|error| {
                    if error.details.get("exhausted") == Some(&JsonValue::Bool(true))
                        && let Err(write) = host_runtime_holds::record_measured_hold(
                            coordinator,
                            &seat,
                            &error,
                            host_runtime_holds::ledger_hold_reason(&error),
                        )
                    {
                        return write;
                    }
                    error
                })?;
            (admitted, seat.clone())
        } else {
            let mut last_error: Option<WeftonError> = None;
            let mut admitted_ok = None;
            host_runtime_holds::release_daily_count_holds(
                coordinator,
                &identity.project_id,
                &identity.agent_id,
                &launch_pool,
            )?;
            let accounts = wefton_usage::vendor_accounts::ordered(
                coordinator._store.store(),
                &identity.runtime_plugin_id,
            )?
            .len();
            let mut counted_out = 0usize;
            for _ in 0..=wefton_usage::vendor_accounts::MAX_ACCOUNTS_PER_VENDOR {
                // Every account has used its count: say that, with its command.
                if counted_out >= accounts {
                    break;
                }
                let (_, pool) = host_runtime_holds::admit_with_failover(
                    coordinator,
                    &identity.project_id,
                    &identity.agent_id,
                    &launch_pool,
                    &turn,
                    &evidence.principal,
                )?;
                let attempt = turn_context::admit_host(prepare_usage(pool.clone())?, &mut relay);
                match attempt {
                    Ok(admitted) => {
                        admitted_ok = Some((admitted, pool));
                        break;
                    }
                    Err(error)
                        if matches!(
                            error.details.get("reason"),
                            Some(JsonValue::String(reason)) if reason == "turn_quota_held"
                        ) =>
                    {
                        // Preserve the ledger's reset instant so the hold (and
                        // the exhaustion notice built from it) names the actual
                        // earliest reset instead of a fixed estimate.
                        let by_count = matches!(
                            error.details.get("window"),
                            Some(JsonValue::String(window))
                                if window == host_runtime_holds::DAILY_COUNT
                        );
                        counted_out += usize::from(by_count);
                        host_runtime_holds::record_measured_hold(
                            coordinator,
                            &pool,
                            &error,
                            if by_count {
                                host_runtime_holds::DAILY_COUNT
                            } else {
                                host_runtime_holds::ledger_hold_reason(&error)
                            },
                        )?;
                        last_error = Some(error);
                    }
                    Err(error) => return Err(error),
                }
            }
            match admitted_ok {
                Some(admitted) => admitted,
                None => {
                    return Err(last_error.unwrap_or_else(|| {
                        turn_context_error(ErrorCode::Conflict, "turn_quota_held")
                    }));
                }
            }
        };
        let rest_trial = host_runtime_holds::rest_trial(
            coordinator,
            &identity.project_id,
            &identity.agent_id,
            &pool,
        )?;
        let mut instructions = instructions;
        if let Some(prefix) = return_instructions {
            instructions
                .get_or_insert_with(String::new)
                .insert_str(0, &format!("{prefix}\n"));
        }
        let mut review = review;
        if review.is_some()
            && let Some(planner) = &coordinator._retained_planner
            && let Some(notice) = planner.prepare_review_copy(&admitted.work)?
        {
            review = Some(review_turn::launch_assignment(
                project_store,
                &identity.project_id,
                &identity.agent_id,
                &message,
            )?);
            let instructions = instructions.get_or_insert_with(String::new);
            if !instructions.is_empty() {
                instructions.push('\n');
            }
            instructions.push_str(&notice);
        }
        Ok(Ready {
            pool,
            _rest_trial: rest_trial,
            runtime_labels,
            admitted,
            instructions,
            review,
            clock,
            snapshot,
            explicit_context: explicit_context.filter(|_| {
                decision.reason == wefton_session_rules::context::ContextDecisionReason::Explicit
            }),
            context_decision: decision,
            repair_resume,
            context_message,
            obligations: launch_obligations,
            send_boundary: release.boundary(),
            model_choice: choice.clone(),
            routed_message: release.routed_message.clone(),
            conversation_restarted: selection.restarted,
            continuity_fallback_reason: selection.fallback_reason,
        })
    };
    let ready = after_route();
    if let Err(error) = &ready {
        let _ = host_runtime_holds::notify_hold(
            coordinator,
            &identity.project_id,
            &identity.agent_id,
            &identity.runtime_plugin_id,
            error,
        );
    }
    match ready {
        Ok(ready) => Ok((ready, release)),
        Err(error) => Err(release.reject(error)),
    }
}

/// Owns the routed message and budget charge until dispatch owns the send.
/// The same boundary fences a worker which is still waiting to claim it.
struct RouteHost<'a> {
    turn: String,
    store: &'a dyn wefton_state_ports::store::StorePort,
    _lock: Box<dyn wefton_state_ports::store::AdvisoryLock>,
}

impl Drop for RouteHost<'_> {
    fn drop(&mut self) {
        wefton_messages::tasks_messages::route_owner::finish_host(self.store, &self.turn);
    }
}

pub(super) struct AdmissionRelease<'a> {
    _route_host: Option<RouteHost<'a>>,
    coordinator: &'a SessionCoordinator,
    actor: &'a str,
    routed_message: Option<String>,
    reservation: Cell<Option<crate::turn_admission::AdmittedTurn>>,
    send_boundary: Arc<AtomicU8>,
}

impl<'a> AdmissionRelease<'a> {
    pub(super) fn new(
        coordinator: &'a SessionCoordinator,
        actor: &'a str,
        routed_message: Option<String>,
    ) -> Self {
        Self {
            coordinator,
            actor,
            routed_message,
            reservation: Cell::new(None),
            send_boundary: Arc::default(),
            _route_host: None,
        }
    }

    pub(super) fn reserve(&self, admitted: &crate::turn_admission::AdmittedTurn) {
        self.reservation.set(Some(admitted.clone()));
    }

    pub(super) fn boundary(&self) -> Arc<AtomicU8> {
        Arc::clone(&self.send_boundary)
    }

    pub(super) fn refund(
        &self,
        admitted: &crate::turn_admission::AdmittedTurn,
    ) -> Result<bool, WeftonError> {
        use crate::turn_admission::TurnAdmission as _;
        let usage = crate::turn_admission::UsageTurnAdmission::new(
            self.coordinator._services.clone(),
            self.coordinator._clock.clone(),
        );
        let outcome = usage.refund_start_failure(admitted);
        if outcome.is_ok() {
            self.reservation.take();
        }
        outcome
    }

    pub(super) fn reject(&self, mut error: WeftonError) -> WeftonError {
        if self
            .send_boundary
            .compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire)
            == Err(1)
        {
            return error;
        }
        if let Some(admitted) = self.reservation.take() {
            match self.refund(&admitted) {
                Ok(applied) => {
                    error.details.remove("settlement_error");
                    error
                        .details
                        .insert("refund_applied".into(), JsonValue::Bool(applied));
                }
                Err(refund) => {
                    error.details.insert(
                        "settlement_error".into(),
                        JsonValue::String(format!("{:?}", refund.code)),
                    );
                }
            }
            error
                .details
                .insert("send_state".into(), JsonValue::String("not_sent".into()));
        }
        if super::model_retirement::refusal_recorded(&error)
            || matches!(
                error.details.get("reason"),
                Some(JsonValue::String(reason)) if reason == "sign_in_required"
            )
        {
            return error;
        }
        if let (Some(message), Some(host)) = (&self.routed_message, &self._route_host)
            && error
                .details
                .get(wefton_contracts::review_wait::COPY_START_REFUSAL)
                == Some(&JsonValue::Bool(true))
        {
            if let Err(record) = wefton_messages::tasks_messages::route_owner::record_start_refusal(
                host.store, &host.turn, message, &error,
            ) {
                error.details.insert(
                    "start_refusal_record_failed".into(),
                    JsonValue::String(record.message),
                );
            }
            // The existing route transaction owns the retry limit, wake and
            // seat. Dropping the host makes that exact route recoverable.
            return error;
        }
        match &self.routed_message {
            Some(message) => requeue_routed(self.coordinator, message, self.actor, error),
            None => error,
        }
    }
}

/// Returns the original failure; a failed release is appended to it, never swallowed.
pub(super) fn requeue_routed(
    coordinator: &SessionCoordinator,
    message: &str,
    actor: &str,
    mut error: WeftonError,
) -> WeftonError {
    use wefton_feature_ports::messages::MessageService;
    if let Err(release) = coordinator._services.release_route(message, actor) {
        append_release_failure(&mut error, message, &release.message);
    }
    error
}

/// Both languages are in the one `message` string, like every other refusal text.
fn append_release_failure(error: &mut WeftonError, message: &str, release: &str) {
    error.message = format!(
        "{}; the message could not be returned to QUEUED ({release}) / 訊息無法退回 QUEUED（{release}）",
        error.message
    );
    error.details.insert(
        "route_release_failed".into(),
        JsonValue::String(message.into()),
    );
}

pub fn forces_fresh_conversation(role: &str) -> bool {
    role.eq_ignore_ascii_case("reviewer")
}

/// Whether the bound message opens a review: a review request or the
/// correction of one. Anything else bound to a reviewer runs a plain turn.
pub(super) fn review_request_message(
    store: &dyn wefton_state_ports::store::StorePort,
    message_id: &str,
) -> Result<bool, WeftonError> {
    let message = store.get("messages", message_id)?;
    Ok(message.as_ref().is_some_and(|row| {
        matches!(
            row.fields.get("body"),
            Some(JsonValue::Object(body)) if matches!(
                body.get("kind"),
                Some(JsonValue::String(kind))
                    if kind == "review_request" || kind == "verdict_correction"
            )
        )
    }))
}

pub fn conversation_rule(role: &str) -> &'static str {
    if forces_fresh_conversation(role) {
        "forced fresh (never resumes)"
    } else {
        "follows the context decision"
    }
}

struct SelectedContinuity {
    record: crate::continuity::RuntimeSessionRecord,
    work_session: String,
}

struct ContinuitySelection {
    selected: Option<SelectedContinuity>,
    restarted: Option<wefton_feature_ports::sessions::ConversationRestarted>,
    fallback_reason: Option<&'static str>,
}

/// Only the effort differs between the stored conversation and this turn.
fn effort_only_mismatch(
    record: &crate::continuity::RuntimeSessionRecord,
    expected: &crate::continuity::RuntimeSessionExpected,
    now: std::time::SystemTime,
) -> bool {
    let mut equalized = expected.clone();
    equalized.effort = record.effort.clone();
    crate::continuity::compare(Some(record), &equalized, now).ok
}

fn transport_effort_switch(
    coordinator: &SessionCoordinator,
    runtime: &str,
    new_effort: Option<&str>,
) -> wefton_execution_ports::transport::EffortSwitch {
    super::transport_map::select(&coordinator._transports, runtime)
        .map(|transport| transport.effort_switch(new_effort))
        .unwrap_or(wefton_execution_ports::transport::EffortSwitch::Unknown)
}

pub(super) fn explicit_context(
    coordinator: &SessionCoordinator,
    request: &wefton_feature_ports::sessions::SessionHostRequest,
    identity: &host_resolution::HostIdentity,
    message: Option<&wefton_state_ports::store::StoredRecord>,
    reviewer: bool,
) -> Result<Option<ContextPolicy>, WeftonError> {
    if request.fresh {
        return Ok(Some(ContextPolicy::Fresh));
    }
    if request.context.is_some() || reviewer {
        return Ok(request.context.clone());
    }
    if let Some(message) = message
        && let Some(policy) = host_context::message_policy(message)?
    {
        return Ok(Some(policy));
    }
    wefton_service::core_context_policy::read_explicit_policy(
        coordinator._store.as_ref(),
        &identity.agent_id,
        &|name| coordinator._child_env.get(name).cloned(),
    )
}

#[allow(clippy::too_many_arguments)]
fn select_continuity(
    coordinator: &SessionCoordinator,
    request: &wefton_feature_ports::sessions::SessionHostRequest,
    identity: &host_resolution::HostIdentity,
    agent: &JsonValue,
    snapshot: Option<&wefton_state_ports::store::StoredRecord>,
    can_resume: bool,
    review_resume: Option<&str>,
) -> Result<ContinuitySelection, WeftonError> {
    use crate::continuity::{self, ContinuityReason, RuntimeIdentityField, RuntimeSessionExpected};
    use wefton_execution_ports::transport::{EffortSwitch, RuntimeWriteAccess};

    let none_with = |reason: Option<&'static str>| {
        Ok(ContinuitySelection {
            selected: None,
            restarted: None,
            fallback_reason: reason,
        })
    };
    let unavailable = || turn_context_error(ErrorCode::Conflict, "review_resume_unavailable");
    let store = coordinator._store.project_store(&identity.project_id)?;
    let Some(snapshot) = snapshot else {
        return if review_resume.is_some() {
            Err(unavailable())
        } else {
            none_with(Some("no-record"))
        };
    };
    if !(can_resume || review_resume.is_some()) || request.fresh {
        return none_with(None);
    }
    let Some(record) = continuity::record_from_fields(&snapshot.fields) else {
        return if review_resume.is_some() {
            Err(unavailable())
        } else {
            none_with(Some("no-record"))
        };
    };
    if review_resume.is_some_and(|id| record.runtime_session_id != id) {
        return Err(unavailable());
    }
    if continuity::is_expired(&record, coordinator._clock.now()) {
        return if review_resume.is_some() {
            Err(unavailable())
        } else {
            none_with(Some("expired"))
        };
    }
    {
        let (plugin_version, digest) = host_launch::plugin_identity(
            coordinator._services.as_ref(),
            &identity.runtime_plugin_id,
        )?;
        // A takeover can replace the executable without changing its
        // version string. Its predecessor's session belongs to that install.
        if !continuity::matches_plugin_digest(&snapshot.fields, &digest) {
            return if review_resume.is_some() {
                Err(unavailable())
            } else {
                none_with(Some("plugin-digest-mismatch"))
            };
        }
        let pack = wefton_foundation::core_path_key::checked_dispatch_pack_dir(
            &coordinator._data_dir,
            &identity.project_id,
            &identity.agent_id,
        );
        let cwd = if review_resume.is_some() {
            // The correction binds the runtime thread. Its replacement copy
            // is authorized separately from the conversation's recorded cwd.
            record.cwd.clone()
        } else {
            let repo = host_launch_inputs::project_repo(
                coordinator._services.as_ref(),
                &identity.project_id,
                agent,
                request.write,
            )?;
            host_launch_inputs::workdir(agent, repo.as_deref(), request.write, pack.as_deref())?
        };
        let expected = RuntimeSessionExpected {
            transport: host_launch_inputs::mode(&identity.runtime_plugin_id)?,
            plugin_version: Some(plugin_version),
            model: request.model.clone(),
            effort: request.effort.clone(),
            write_access: if request.write || review_resume.is_some() {
                RuntimeWriteAccess::Write
            } else {
                RuntimeWriteAccess::Read
            },
            cwd,
        };
        let comparison = continuity::compare(Some(&record), &expected, coordinator._clock.now());
        let mut resume = comparison.ok;
        let mut restarted = None;
        let mut reason = if resume {
            None
        } else {
            match comparison.reason {
                Some(ContinuityReason::NoRecord) => Some("no-record"),
                Some(ContinuityReason::Expired) => Some("expired"),
                Some(ContinuityReason::FieldMismatch(RuntimeIdentityField::Transport)) => {
                    Some("transport-mismatch")
                }
                Some(ContinuityReason::FieldMismatch(RuntimeIdentityField::PluginVersion)) => {
                    Some("plugin-version-mismatch")
                }
                Some(ContinuityReason::FieldMismatch(RuntimeIdentityField::Model)) => {
                    Some("model-mismatch")
                }
                Some(ContinuityReason::FieldMismatch(RuntimeIdentityField::Effort)) => {
                    Some("effort-mismatch")
                }
                Some(ContinuityReason::FieldMismatch(RuntimeIdentityField::WriteAccess)) => {
                    Some("write-access-mismatch")
                }
                Some(ContinuityReason::FieldMismatch(RuntimeIdentityField::Cwd)) => {
                    Some("cwd-mismatch")
                }
                None => Some("no-resumable-conversation"),
            }
        };
        if !resume
            && matches!(
                comparison.reason,
                Some(ContinuityReason::FieldMismatch(
                    RuntimeIdentityField::Effort
                ))
            )
            && effort_only_mismatch(&record, &expected, coordinator._clock.now())
        {
            // The user changed only the effort: keep the conversation where
            // the runtime applies it, and say so where it starts over. The
            // transport is asked for THIS new effort before the old session
            // is chosen, so the answer never comes from a refusal at open.
            match transport_effort_switch(
                coordinator,
                &identity.runtime_plugin_id,
                request.effort.as_deref(),
            ) {
                EffortSwitch::SwitchInSession => {
                    resume = true;
                    reason = None;
                }
                EffortSwitch::NoSwitch => {
                    let old = record.effort.as_deref().unwrap_or("unset");
                    let new = request.effort.as_deref().unwrap_or("unset");
                    restarted = Some(wefton_feature_ports::sessions::ConversationRestarted {
                        reason: "effort_not_switchable",
                        runtime_id: identity.runtime_plugin_id.clone(),
                        message_en: format!(
                            "Effort changed from {old} to {new}, but {} cannot switch effort inside a running conversation, so a new conversation was started.",
                            identity.runtime_plugin_id
                        ),
                        message_zh_tw: format!(
                            "effort 已從 {old} 改為 {new}，但 {} 無法在進行中的對話內切換 effort，因此已開始新的對話。",
                            identity.runtime_plugin_id
                        ),
                    });
                }
                EffortSwitch::Unknown => {}
            }
        }
        if resume && identity.runtime_plugin_id == "meta.muse" {
            if !wefton_contracts::meta_muse_session::is_valid_session_uuid(
                &record.runtime_session_id,
            ) {
                resume = false;
                reason = Some("muse-session-id-invalid");
            } else {
                match super::muse_session::verify_seat_session_file(
                    coordinator._store.filesystem(),
                    &coordinator._data_dir,
                    &identity.agent_id,
                    &record.runtime_session_id,
                ) {
                    super::muse_session::SessionFileStatus::Ok => {}
                    super::muse_session::SessionFileStatus::Missing => {
                        resume = false;
                        reason = Some("muse-session-file-missing");
                    }
                    super::muse_session::SessionFileStatus::Untrusted => {
                        resume = false;
                        reason = Some("muse-session-file-untrusted");
                    }
                }
            }
        }
        if resume {
            if let Some(work_session) = runtime_binding::work_session_for_runtime(
                store,
                &identity.project_id,
                &record.runtime_session_id,
            )? {
                let context_key = run_context::key(&work_session)?;
                if let Some(row) = store.get(run_context::COLLECTION, &context_key)? {
                    let bound = run_context::decode(&row, &identity.project_id, &context_key)?;
                    if bound.agent_id == identity.agent_id
                        && bound.runtime_plugin_id == identity.runtime_plugin_id
                        && request.actor.as_deref() == Some(bound.actor.as_str())
                        && bound.model == request.model
                        && bound.ignore_quota == request.ignore_quota
                    {
                        return Ok(ContinuitySelection {
                            selected: Some(SelectedContinuity {
                                record,
                                work_session,
                            }),
                            restarted: None,
                            fallback_reason: None,
                        });
                    }
                }
            }
            reason = Some("run-context-mismatch");
        }
        if review_resume.is_some() {
            return Err(unavailable());
        }
        Ok(ContinuitySelection {
            selected: None,
            restarted,
            fallback_reason: reason,
        })
    }
}

pub(super) fn discard_continuity(
    coordinator: &SessionCoordinator,
    project: &str,
    agent: &str,
    version: u64,
) -> Result<(), WeftonError> {
    crate::continuity::clear_version(
        coordinator._store.as_ref(),
        Some(project),
        agent,
        Some(version),
    )
    .map(|_| ())
}

#[cfg(test)]
mod release_failure_tests {
    use super::*;

    #[test]
    fn failed_release_is_reported_in_english_and_zh_tw() {
        let mut error = WeftonError {
            code: ErrorCode::PluginNotReady,
            message: "launch refused".into(),
            details: Default::default(),
        };
        append_release_failure(&mut error, "msg_1", "store locked");
        assert!(
            error
                .message
                .contains("could not be returned to QUEUED (store locked)")
        );
        assert!(
            error
                .message
                .contains("訊息無法退回 QUEUED（store locked）")
        );
        assert!(error.message.starts_with("launch refused"));
        assert_eq!(
            error.details.get("route_release_failed"),
            Some(&JsonValue::String("msg_1".into()))
        );
    }
}
