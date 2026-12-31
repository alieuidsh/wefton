use super::dispatch_choice::{self, ChoiceInputs, Explicit};
use super::flag_pairs::parse_pairs;
use wefton_feature_ports::agents::AgentService;
use wefton_feature_ports::commands::{GlobalContext, flags};
use wefton_feature_ports::sessions::{AskRequest, SeatModelAnswer, SessionService};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn invalid(message: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message,
        details: Default::default(),
    }
}

struct Inputs {
    project: String,
    actor: String,
    agent: String,
    task: String,
    task_text: Option<String>,
    from: Option<String>,
    request_id: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    context: Option<wefton_contracts::proto_vocab::ContextPolicy>,
    tier: Option<String>,
}

/// `--tier` of a task the leader gives out itself.
pub(super) fn checked_tier(value: Option<String>) -> Result<Option<String>, WeftonError> {
    match value.as_deref() {
        None | Some("T0" | "T1" | "T2" | "T3") => Ok(value),
        Some(_) => Err(invalid(
            "--tier must be T0, T1, T2 or T3 / --tier 須為 T0、T1、T2 或 T3".into(),
        )),
    }
}

/// Writes the review plan before the turn runs: (project, task, agent, actor, tier).
type Plan<'a> = &'a dyn Fn(&str, &str, &str, &str, Option<&str>) -> Result<(), WeftonError>;

fn parse_inputs(argv: &[String], context: &GlobalContext) -> Result<Inputs, WeftonError> {
    let pairs = parse_pairs(
        argv,
        |name| flags::find(flags::AGENT_ASK, name).is_some_and(|flag| flag.value.is_some()),
        invalid,
    )?;
    let get = |name: &str| -> Option<String> {
        pairs
            .iter()
            .find(|(seen, _)| seen == name)
            .map(|(_, value)| value.trim().to_string())
            .filter(|value| !value.is_empty())
    };
    if let Some(root) = get("data-dir")
        && std::path::Path::new(&root) != context.data_dir
    {
        return Err(invalid(
            "--data-dir differs from the selected data root".into(),
        ));
    }
    // The resource-aware path takes this flag out before parsing; a flag still
    // here would be accepted and then ignored.
    if pairs.iter().any(|(seen, _)| seen == "require-resource") {
        let mut refused = invalid(
            "--require-resource is not supported by this build; run the command without it".into(),
        );
        refused
            .details
            .insert("reason".into(), JsonValue::String("usage_error".into()));
        return Err(refused);
    }
    let need = |value: Option<String>, flag: &str| -> Result<String, WeftonError> {
        value.ok_or_else(|| invalid(format!("missing input: {flag}")))
    };
    let inputs = Inputs {
        project: need(
            get("project").or_else(|| context.project.clone()),
            "project (--project or the selected project)",
        )
        .map_err(super::readiness::missing_project)?,
        actor: need(
            get("actor").or_else(|| context.actor.clone()),
            "actor (--actor or the selected actor)",
        )?,
        agent: need(get("agent"), "agent (--agent)")?,
        task: need(get("task"), "task (--task)")?,
        task_text: pairs
            .iter()
            .find(|(name, _)| name == "task-text")
            .map(|(_, value)| value.clone()),
        from: get("from"),
        request_id: get("request-id"),
        model: get("model"),
        effort: get("effort"),
        context: pairs
            .iter()
            .find(|(name, _)| name == "context")
            .map(|(_, value)| {
                wefton_service::core_context_policy::parse_policy_text(value, &|name| {
                    std::env::var(name).ok()
                })
            })
            .transpose()?,
        tier: checked_tier(
            pairs
                .iter()
                .find(|(name, _)| name == "tier")
                .map(|(_, value)| value.trim().to_string()),
        )?,
    };
    if let Some(text) = &inputs.task_text {
        if text.trim().is_empty() {
            return Err(invalid(
                "--task-text must contain a brief / --task-text 須包含簡報".into(),
            ));
        }
        wefton_messages::task_lifecycle::validate_ask_brief(text)?;
    }
    Ok(inputs)
}

fn check_agent_runtime(
    agents: &dyn AgentService,
    to: &str,
    context: &GlobalContext,
    project: &str,
) -> Result<(), WeftonError> {
    let agent = agents.get_agent(to)?;
    if let Some(view) = dispatch_choice::agent_view(&agent, to) {
        let consent = super::paid_models::stored_consent(&context.data_dir);
        super::paid_models::require(consent, &context.data_dir, project, &view.runtime)?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) fn admit_new_ask(
    argv: &[String],
    context: &GlobalContext,
    state: &dyn wefton_state_ports::store::StatePorts,
    agents: &dyn AgentService,
) -> Result<Option<Box<dyn wefton_state_ports::host_work::WorkGuard>>, WeftonError> {
    let inputs = parse_inputs(argv, context)?;
    match state.project_store(&inputs.project) {
        Ok(store) => {
            // A hand-over whose move already landed finishes at this
            // start: the branch is verified, the final record written,
            // and the ask proceeds. Anything else unfinished still
            // refuses below (begin_inner's fence).
            if !inputs.task.trim().is_empty()
                && let Ok(to) = agents.resolve_agent_id(&inputs.agent, Some(&inputs.project))
            {
                check_agent_runtime(agents, &to, context, &inputs.project)?;
                crate::task_handover_carry::finish_moved_handover(
                    store,
                    state.store(),
                    &inputs.project,
                    &inputs.task,
                    &to,
                )?;
            }
            store.begin_host_work(
                wefton_state_ports::host_work::WorkKind::Turn,
                inputs.request_id.as_deref().unwrap_or(&inputs.agent),
            )
        }
        // Let the ordinary ask path report a missing project or seat.
        Err(error) if error.code == ErrorCode::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn required_text(value: &JsonValue, key: &str) -> Result<String, WeftonError> {
    match value {
        JsonValue::Object(fields) => match fields.get(key) {
            Some(JsonValue::String(text)) if !text.is_empty() => Some(text.clone()),
            _ => None,
        },
        _ => None,
    }
    .ok_or_else(|| WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: format!("ask begin returned no {key}"),
        details: Default::default(),
    })
}

fn new_request_id() -> Result<String, WeftonError> {
    let id = wefton_foundation::core_ids::new_id("req")?;
    Ok(wefton_foundation::core_ids::opaque_id_text(&id).to_string())
}

fn json_text(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other if (other as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", other as u32)),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

pub(crate) fn dispatch(
    argv: &[String],
    context: &GlobalContext,
    agents: &dyn AgentService,
    out: &mut dyn FnMut(String),
) -> Result<i32, WeftonError> {
    let lookups = AgentLookups {
        get: &|id| agents.get_agent(id),
        resolve: &|reference, project| agents.resolve_agent_id(reference, project),
        sessions: None,
        list: Some(&|project, role| agents.list_agent_rows(project, None, role, false)),
    };
    run(
        argv,
        context,
        &lookups,
        &|request| agents.begin_ask(request),
        &|project, task, agent, actor, tier| {
            agents.plan_leader_task(project, task, agent, actor, tier)
        },
        None,
        false,
        out,
    )
}

pub(crate) enum AskChoices<'a> {
    #[cfg(test)]
    Provided(&'a ChoiceInputs),
    Read(&'a dyn Fn() -> Result<ChoiceInputs, WeftonError>),
}

pub(crate) fn dispatch_with_choice(
    argv: &[String],
    context: &GlobalContext,
    agents: &dyn AgentService,
    sessions: Option<&dyn SessionService>,
    choice: AskChoices<'_>,
    out: &mut dyn FnMut(String),
) -> Result<i32, WeftonError> {
    let lookups = AgentLookups {
        get: &|id| agents.get_agent(id),
        resolve: &|reference, project| agents.resolve_agent_id(reference, project),
        sessions,
        list: Some(&|project, role| agents.list_agent_rows(project, None, role, false)),
    };
    run(
        argv,
        context,
        &lookups,
        &|request| agents.begin_ask(request),
        &|project, task, agent, actor, tier| {
            agents.plan_leader_task(project, task, agent, actor, tier)
        },
        Some(choice),
        std::io::IsTerminal::is_terminal(&std::io::stdout()),
        out,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn dispatch_with_ledger(
    argv: &[String],
    context: &GlobalContext,
    agents: &dyn AgentService,
    choice: &dyn Fn() -> Result<ChoiceInputs, WeftonError>,
    sessions: &dyn SessionService,
    state: &dyn wefton_state_ports::store::StatePorts,
    clock: &dyn wefton_execution_ports::clock::ClockPort,
    inline: bool,
    out: &mut dyn FnMut(String),
) -> Result<i32, WeftonError> {
    use wefton_contracts::stall_zero::{
        ADMISSION_MAX_MS, DispatchOrigin, DispatchPhase, DispatchV1, ResourceKind,
    };
    use wefton_policy_rules::rbac::{Principal, parse_principal};
    use wefton_state_ports::stall_zero::DispatchLedger;

    let mut ordinary = Vec::new();
    let mut grant_requirement = None;
    let mut items = argv.iter();
    while let Some(arg) = items.next() {
        if arg == "--require-resource" {
            if grant_requirement.is_some()
                || items.next().is_none_or(|value| value != "windows-build")
            {
                return Err(invalid(
                    "--require-resource needs windows-build exactly once".into(),
                ));
            }
            grant_requirement = Some(ResourceKind::WindowsBuild);
        } else {
            ordinary.push(arg.clone());
        }
    }
    let mut inputs = parse_inputs(&ordinary, context)?;
    // One word for one thing: the guide's seat name counts as the actor.
    let actor = crate::n01_commands::review_support::canonical_actor(
        agents,
        &inputs.actor,
        Some(&inputs.project),
    );
    inputs.actor = actor;
    let denied = || WeftonError {
        code: ErrorCode::Forbidden,
        message: "ask principal is not authorized in the project".into(),
        details: Default::default(),
    };
    if inputs.actor.chars().any(char::is_control) {
        return Err(denied());
    }
    match parse_principal(&inputs.actor) {
        Principal::Human(_) => {}
        Principal::Agent(agent) => {
            let JsonValue::Object(row) = agents.get_agent(&agent)? else {
                return Err(denied());
            };
            if row.get("projectId") != Some(&JsonValue::String(inputs.project.clone()))
                || !matches!(row.get("status"), Some(JsonValue::String(value)) if matches!(value.as_str(), "IDLE" | "BUSY"))
                || !matches!(row.get("revoked"), None | Some(JsonValue::Bool(false)))
            {
                return Err(denied());
            }
        }
        Principal::Invalid => return Err(denied()),
    }
    let created_at = dispatch_time(clock.now());
    let id = wefton_foundation::core_ids::new_id("dispatch")?;
    let project_store = state.project_store(&inputs.project).map_err(|error| {
        if error.code == ErrorCode::NotFound {
            WeftonError {
                code: ErrorCode::NotFound,
                message: "agent not found".into(),
                details: Default::default(),
            }
        } else {
            error
        }
    })?;
    let ledger = DispatchLedger::new(project_store, &inputs.project);
    let _admission = project_store.begin_host_work(
        wefton_state_ports::host_work::WorkKind::Turn,
        inputs.request_id.as_deref().unwrap_or(&inputs.agent),
    )?;
    let mut intent = serde_json::json!([
        &inputs.agent,
        &inputs.task,
        inputs.task_text.as_deref().map(str::trim),
        &inputs.from,
        &inputs.model,
        &inputs.effort,
        inline,
        grant_requirement
    ]);
    if let Some(tier) = &inputs.tier {
        intent
            .as_array_mut()
            .expect("ask intent array")
            .push(serde_json::json!(tier));
    }
    if let Some(policy) = &inputs.context {
        intent
            .as_array_mut()
            .expect("ask intent array")
            .push(serde_json::json!({
                "context": wefton_service::core_context_policy::policy_text(policy),
            }));
    }
    let intent = intent.to_string();
    if inputs
        .request_id
        .as_ref()
        .map(|id| {
            ledger.lookup(
                &inputs.actor,
                &wefton_contracts::stall_zero::DispatchSelector::RequestId(id.clone()),
            )
        })
        .transpose()?
        .flatten()
        .is_none()
        && let Ok(to) = agents.resolve_agent_id(&inputs.agent, Some(&inputs.project))
    {
        check_agent_runtime(agents, &to, context, &inputs.project)?;
        // A hand-over whose move already landed finishes at this
        // start: the branch is verified, the final record written, and
        // the ask proceeds. Anything else unfinished still refuses.
        crate::task_handover_carry::finish_moved_handover(
            project_store,
            state.store(),
            &inputs.project,
            &inputs.task,
            &to,
        )?;
        wefton_agents::agent_dispatch::check_transfer_idle(
            project_store,
            &inputs.project,
            &inputs.task,
            &to,
        )?;
    }
    let dispatch = ledger.reserve(
        DispatchV1 {
            project: inputs.project.clone(),
            dispatch_id: wefton_foundation::core_ids::opaque_id_text(&id).into(),
            request_id: match &inputs.request_id {
                Some(id) => id.clone(),
                None => new_request_id()?,
            },
            intent_digest: wefton_foundation::sha256_hex::sha256_hex(intent.as_bytes()),
            requester: inputs.actor.clone(),
            target: inputs.agent.clone(),
            task_id: Some(inputs.task.clone()),
            message_id: None,
            run_id: None,
            model: inputs.model,
            effort: inputs.effort,
            parent_id: None,
            origin: if inline {
                DispatchOrigin::AskRun
            } else {
                DispatchOrigin::Ask
            },
            grant_requirement,
            created_at,
            admit_by: created_at.saturating_add(ADMISSION_MAX_MS),
            generation: 1,
            phase: DispatchPhase::Reserved,
        },
        Vec::new(),
    )?;
    let error_with_id = |error| with_dispatch_ids(&dispatch, error);
    if dispatch.phase == DispatchPhase::Ended {
        return Err(error_with_id(WeftonError {
            code: ErrorCode::Conflict,
            message: "dispatch already ended; use wefton wait with the returned ID".into(),
            details: Default::default(),
        }));
    }
    if dispatch.phase != DispatchPhase::Reserved {
        let agent = agents.resolve_agent_id(&dispatch.target, Some(&inputs.project))?;
        let mut receipt = serde_json::json!({
            "dispatchId": dispatch.dispatch_id,
            "requestId": dispatch.request_id,
            "runId": dispatch.run_id,
            "agentId": agent,
            "taskId": dispatch.task_id,
        });
        if dispatch.phase == DispatchPhase::Queued
            && dispatch.model.is_none()
            && dispatch.effort.is_none()
            && let Some(message) = dispatch.message_id.as_deref()
            && let SeatModelAnswer::Hold(reason) =
                sessions.reconcile_seat_model(&inputs.project, &agent, Some(message))?
        {
            receipt["modelHold"] = serde_json::Value::String(reason);
        }
        if dispatch.phase == DispatchPhase::Queued
            && dispatch.model.is_none()
            && let Some(hold) = pool_hold(sessions, &inputs.project, &agent)
        {
            receipt["poolHold"] = hold;
        }
        out(receipt.to_string());
        return Ok(0);
    }
    let mut args = ordinary;
    if inputs.request_id.is_none() {
        args.extend(["--request-id".into(), dispatch.request_id.clone()]);
    }
    let mut lines = Vec::new();
    let result = dispatch_with_choice(
        &args,
        context,
        agents,
        Some(sessions),
        AskChoices::Read(choice),
        &mut |line| lines.push(line),
    );
    match result {
        Ok(exit) => {
            let row = ledger
                .read_liveness_snapshot(&dispatch.dispatch_id)?
                .ok_or_else(|| {
                    error_with_id(invalid("dispatch disappeared after enqueue".into()))
                })?;
            if row.dispatch.message_id.is_none() || row.dispatch.run_id.is_none() {
                return Err(error_with_id(invalid(
                    "dispatch did not bind the queued request".into(),
                )));
            }
            if let Some(line) = lines.last_mut() {
                let mut value: serde_json::Value = serde_json::from_str(line)
                    .map_err(|_| invalid("ask result is not JSON".into()))?;
                value["dispatchId"] = serde_json::Value::String(dispatch.dispatch_id.clone());
                *line = value.to_string();
            }
            for line in lines {
                out(line);
            }
            Ok(exit)
        }
        Err(error) => {
            let fenced = matches!(error.details.get("reason"), Some(JsonValue::String(reason))
                if matches!(reason.as_str(), "task_owner_changed" | "task_owner_fenced"));
            let resumable = project_store.get("runs", &dispatch.dispatch_id)?.is_some_and(|run| {
                matches!(run.fields.get("status"), Some(JsonValue::String(status)) if status == "reserved")
                    && run.fields.contains_key("expectedEpoch")
                    && run.fields.get("expectedOwner") != run.fields.get("agentId")
            });
            if (resumable || error.code == ErrorCode::IoError) && !fenced {
                Err(error_with_id(error))
            } else {
                Err(finish_preflight(&ledger, &dispatch, clock.now(), error))
            }
        }
    }
}

/// After `ask --run` is refused before any turn was sent, the asked message
/// is withdrawn and its run cancelled, so a refused call leaves no work for a
/// runner. Only a message still `QUEUED` is touched: a message a turn took is
/// settled by that turn's own recovery.
pub(crate) fn withdraw_unrun_ask(
    ask_lines: &[String],
    project_id: &str,
    actor: &str,
    state: &dyn wefton_state_ports::store::StatePorts,
    handles: &wefton_feature_ports::compose::ServiceHandles,
    turn_error: &WeftonError,
) -> Result<(), WeftonError> {
    use wefton_feature_ports::compose::{BoundService, ServiceSlot, bound_service};
    // A suspension defers this same request, including on Windows.
    if wefton_state_ports::effects::is_suspended(turn_error)
        || matches!(turn_error.details.get("failure_class"), Some(JsonValue::String(class)) if class == "model_not_found")
    {
        return Ok(());
    }
    let parsed: serde_json::Value = ask_lines
        .last()
        .and_then(|line| serde_json::from_str(line).ok())
        .unwrap_or(serde_json::Value::Null);
    let Some(run_id) = parsed["runId"].as_str() else {
        return Ok(());
    };
    let store = state.project_store(project_id)?;
    let runs = store.list(
        "runs",
        &|row| matches!(row.fields.get("runId"), Some(JsonValue::String(id)) if id == run_id),
    )?;
    let [run] = runs.as_slice() else {
        return Ok(());
    };
    let Some(JsonValue::String(message_id)) = run.fields.get("requestMessageId").cloned() else {
        return Ok(());
    };
    let queued = store.get("messages", &message_id)?.is_some_and(|message| {
        matches!(
            message.fields.get("delivery_state"),
            Some(JsonValue::String(delivery)) if delivery == "QUEUED"
        ) && !message
            .fields
            .contains_key(wefton_state_ports::stall_zero::MODEL_REQUEST_HOLD)
            && !message
                .fields
                .contains_key(wefton_state_ports::stall_zero::RETRY_SEAT_MODEL)
    });
    if !queued {
        return Ok(());
    }
    let BoundService::Messages(messages) = bound_service(handles, ServiceSlot::Messages)? else {
        return Ok(());
    };
    messages.withdraw_message(&message_id, actor, "inline_turn_refused")?;
    store.update("runs", &run.id, Some(run.version), &mut |record| {
        record
            .fields
            .insert("status".into(), JsonValue::String("cancelled".into()));
        record.fields.insert(
            "endReason".into(),
            JsonValue::String("inline_turn_refused".into()),
        );
        Ok(Some(record.clone()))
    })?;
    Ok(())
}

pub(crate) fn dispatch_time(now: std::time::SystemTime) -> u64 {
    now.duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u128::from(u64::MAX)) as u64
}

pub(crate) fn with_dispatch_ids(
    dispatch: &wefton_contracts::stall_zero::DispatchV1,
    mut error: WeftonError,
) -> WeftonError {
    error.details.insert(
        "dispatchId".into(),
        JsonValue::String(dispatch.dispatch_id.clone()),
    );
    error.details.insert(
        "requestId".into(),
        JsonValue::String(dispatch.request_id.clone()),
    );
    error
}

pub(crate) fn finish_preflight(
    ledger: &wefton_state_ports::stall_zero::DispatchLedger<'_>,
    dispatch: &wefton_contracts::stall_zero::DispatchV1,
    observed: std::time::SystemTime,
    error: WeftonError,
) -> WeftonError {
    use wefton_contracts::stall_zero::{DispatchPhase, EndClass, TurnEndEvidenceV1};
    use wefton_state_ports::stall_zero::{DispatchFinalizer, FinishChanges};

    let result = (|| {
        if !ledger
            .read_liveness_snapshot(&dispatch.dispatch_id)?
            .is_some_and(|row| {
                row.dispatch.phase == DispatchPhase::Reserved
                    && row.dispatch.generation == dispatch.generation
            })
        {
            return Ok(());
        }
        let reason = match error.details.get("reason") {
            Some(JsonValue::String(value))
                if matches!(
                    value.as_str(),
                    "dispatch_no_model" | "model_unknown" | "model_not_in_catalog"
                ) =>
            {
                "model_not_found"
            }
            _ if error.code == ErrorCode::Forbidden => "authorization_refused",
            _ => "dispatch_refused",
        };
        let observed = dispatch_time(observed).max(dispatch.created_at);
        ledger.finish(
            &dispatch.dispatch_id,
            dispatch.generation,
            TurnEndEvidenceV1 {
                agent: None,
                turn_id: None,
                ended_at: observed,
                observed_at: observed,
                class: EndClass::Failed,
                reason: reason.into(),
                need: None,
                cleanup: None,
                reply_ref: None,
                result_ref: None,
                turn_outcome: None,
            },
            FinishChanges::default(),
        )?;
        Ok(())
    })();
    with_dispatch_ids(dispatch, result.err().unwrap_or(error))
}

type AgentLookup<'a> = &'a dyn Fn(&str) -> Result<JsonValue, WeftonError>;

type AgentResolve<'a> = &'a dyn Fn(&str, Option<&str>) -> Result<String, WeftonError>;

/// The project's seats of one role (or every role when `None`).
type AgentList<'a> = &'a dyn Fn(&str, Option<&str>) -> Result<Vec<JsonValue>, WeftonError>;

pub(crate) struct AgentLookups<'a> {
    pub(crate) get: AgentLookup<'a>,
    pub(crate) resolve: AgentResolve<'a>,
    pub(crate) sessions: Option<&'a dyn SessionService>,
    pub(crate) list: Option<AgentList<'a>>,
}

/// Another seat of the same role whose start gate is open, first by id:
/// `Some(Some(seat))` found one, `Some(None)` none can take it now,
/// `None` the lookup itself failed (the notice then degrades, never the
/// ask, which already queued).
fn other_startable_seat(
    lookups: &AgentLookups<'_>,
    project: &str,
    seat: &str,
) -> Option<Option<String>> {
    let list = lookups.list?;
    let sessions = lookups.sessions?;
    let held = (lookups.get)(seat).ok()?;
    let role = match &held {
        JsonValue::Object(fields) => match fields.get("role") {
            Some(JsonValue::String(role)) => Some(role.as_str()),
            _ => None,
        },
        _ => None,
    };
    let rows = list(project, role).ok()?;
    let mut ids: Vec<String> = rows
        .iter()
        .filter_map(|row| {
            let JsonValue::Object(fields) = row else {
                return None;
            };
            let id = match fields.get("id") {
                Some(JsonValue::String(id)) => id,
                _ => return None,
            };
            if id == seat {
                return None;
            }
            if matches!(fields.get("status"), Some(JsonValue::String(status)) if status == "RETIRED")
            {
                return None;
            }
            if matches!(fields.get("revoked"), Some(JsonValue::Bool(true))) {
                return None;
            }
            Some(id.clone())
        })
        .collect();
    ids.sort();
    ids.truncate(50);
    for id in ids {
        match sessions.check_seat_start(project, &id) {
            Ok(wefton_feature_ports::sessions::SeatStartStatus::CanStart) => {
                return Some(Some(id));
            }
            Ok(wefton_feature_ports::sessions::SeatStartStatus::Cannot { .. }) => continue,
            // A failed check fails the notice, never the ask.
            Err(_) => return None,
        }
    }
    Some(None)
}
type BeginAsk<'a> = &'a dyn Fn(&AskRequest) -> Result<JsonValue, WeftonError>;

fn choose_ask(
    lookups: &AgentLookups<'_>,
    inputs: &Inputs,
    source: AskChoices<'_>,
    lang: wefton_cli::cli_output::Language,
) -> Result<(Option<dispatch_choice::Choice>, bool), WeftonError> {
    let agent_id = (lookups.resolve)(&inputs.agent, Some(&inputs.project))?;
    let agent = (lookups.get)(&agent_id)?;
    let view = dispatch_choice::agent_view(&agent, &inputs.agent).ok_or_else(|| WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "agent record has no runtimePluginId".into(),
        details: Default::default(),
    })?;
    let flags = wefton_state_ports::stall_zero::ModelFlags {
        model: inputs.model.clone(),
        effort: inputs.effort.clone(),
    };
    let answer = lookups
        .sessions
        .map(|sessions| {
            if flags.named() {
                sessions.named_seat_model(&inputs.project, &agent_id, &flags)
            } else {
                sessions.seat_model(&inputs.project, &agent_id)
            }
        })
        .transpose()?
        .unwrap_or(SeatModelAnswer::Unpinned);
    let explicit = Explicit {
        runtime: None,
        model: inputs.model.as_deref(),
        effort: inputs.effort.as_deref(),
    };
    match answer {
        SeatModelAnswer::Hold(_) => Ok((None, true)),
        SeatModelAnswer::Run { model, effort, .. } => {
            let choice = dispatch_choice::Choice {
                runtime: view.runtime,
                model: Some(model),
                effort,
                runtime_source: dispatch_choice::DEFAULT,
                model_source: if explicit.model.is_some() {
                    dispatch_choice::FLAG
                } else {
                    dispatch_choice::AGENT
                },
                effort_source: if explicit.effort.is_some() {
                    dispatch_choice::FLAG
                } else {
                    dispatch_choice::AGENT
                },
                not_checked: None,
                same_vendor_fallback: false,
                unknown_vendor_note: None,
                admission_value: None,
            };
            Ok((Some(choice), true))
        }
        SeatModelAnswer::Unpinned => {
            let loaded;
            let choice_inputs = match source {
                #[cfg(test)]
                AskChoices::Provided(choice) => choice,
                AskChoices::Read(read) => {
                    loaded = read()?;
                    &loaded
                }
            };
            Ok((
                Some(dispatch_choice::choose_for_agent(
                    choice_inputs,
                    &view,
                    explicit,
                    lang,
                )?),
                false,
            ))
        }
    }
}

fn pool_hold(
    sessions: &dyn SessionService,
    project: &str,
    seat: &str,
) -> Option<serde_json::Value> {
    use wefton_feature_ports::sessions::SeatStartStatus;
    match sessions.check_seat_start(project, seat).ok()? {
        SeatStartStatus::Cannot {
            code,
            reason,
            ends_at,
        } if matches!(
            code.as_str(),
            "runtime_quota_held" | "runtime_rate_held" | "turn_quota_held"
        ) =>
        {
            Some(serde_json::json!({"reason": reason, "code": code, "until": ends_at}))
        }
        _ => None,
    }
}

pub(crate) fn ask_is_held(lines: &[String]) -> bool {
    // An explicit --run must surface the same pool refusal as session run.
    // Only an unresolved model choice prevents asking the session to start.
    lines
        .last()
        .and_then(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .is_some_and(|value| value["modelHold"].is_string())
}

/// The seat-start refusals that are a hold, not a state: the work
/// waits for a time, and another seat could take it now.
fn is_quota_hold(code: &str) -> bool {
    matches!(
        code,
        "runtime_quota_held" | "runtime_rate_held" | "turn_quota_held" | "runtime_held"
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run(
    argv: &[String],
    context: &GlobalContext,
    lookups: &AgentLookups<'_>,
    begin_ask: BeginAsk<'_>,
    plan: Plan<'_>,
    choice_inputs: Option<AskChoices<'_>>,
    tty: bool,
    out: &mut dyn FnMut(String),
) -> Result<i32, WeftonError> {
    let json = crate::next_commands::json_flag(context, argv);
    let mut inputs = parse_inputs(argv, context)?;
    // One word for one thing: the guide's seat name counts as the actor.
    let actor = crate::n01_commands::review_support::canonical_actor_with(
        lookups.resolve,
        &inputs.actor,
        Some(&inputs.project),
    );
    inputs.actor = actor;
    let request_id = match &inputs.request_id {
        Some(id) => id.clone(),
        None => new_request_id()?,
    };
    let lang = wefton_cli::ui_text::lang();
    let (choice, use_pin) = match choice_inputs {
        Some(source) => choose_ask(lookups, &inputs, source, lang.clone())?,
        None => (None, false),
    };
    if let Some(picked) = &choice {
        let consent = super::paid_models::stored_consent(&context.data_dir);
        super::paid_models::require(consent, &context.data_dir, &inputs.project, &picked.runtime)?;
    }
    let began = begin_ask(&AskRequest {
        routing: None,
        agent: inputs.agent.clone(),
        text: inputs.task_text.clone().unwrap_or_default(),
        actor: inputs.actor.clone(),
        project_id: Some(inputs.project.clone()),
        from: inputs.from.clone(),
        request_id: Some(request_id.clone()),
        task: Some(inputs.task.clone()),
        task_assign: true,
        task_tier: inputs.tier.clone(),
        write: true,
        // Policy defaults can still describe an unpinned seat's run.
        // The caller's flags travel independently with the message.
        model: if use_pin {
            None
        } else {
            choice
                .as_ref()
                .and_then(|value| value.model.clone())
                .or(inputs.model.clone())
        },
        effort: if use_pin {
            None
        } else {
            choice
                .as_ref()
                .and_then(|value| value.effort.clone())
                .or(inputs.effort.clone())
        },
        named_choice: wefton_state_ports::stall_zero::ModelFlags {
            model: inputs.model.clone(),
            effort: inputs.effort.clone(),
        },
        timeout_min: None,
        context: inputs.context.clone(),
        ignore_quota: false,
        kind: Some("task_brief".into()),
        files: Vec::new(),
    })?;
    let run_id = required_text(&began, "runId")?;
    let task_id = required_text(&began, "taskId")?;
    let seat = (lookups.resolve)(&inputs.agent, Some(&inputs.project))
        .unwrap_or_else(|_| inputs.agent.clone());
    // A named choice was answered before anything was recorded; the
    // flags leave the stored seat for the next unnamed admission
    // (never switched, held or released here).
    let named = inputs.model.is_some() || inputs.effort.is_some();
    let model_hold = if use_pin
        && !named
        && let Some(sessions) = lookups.sessions
    {
        let message = required_text(&began, "requestMessageId")?;
        match sessions.reconcile_seat_model(&inputs.project, &seat, Some(&message))? {
            SeatModelAnswer::Hold(reason) => Some(reason),
            _ => None,
        }
    } else {
        None
    };
    // The ask queued a plain question and left the task alone: the seat is
    // not its assignee. Say in one line which command gives the task to
    // this seat, complete with this task's values.
    let task_left_alone = matches!(&began, JsonValue::Object(fields) if fields.get("taskChanged") == Some(&JsonValue::Bool(false)));
    let task_field = |key: &str| match &began {
        JsonValue::Object(fields) => match fields.get(key) {
            Some(JsonValue::String(value)) => Some(value.as_str()),
            _ => None,
        },
        _ => None,
    };
    let present_assignee = task_field("assignee");
    let give_hint = task_left_alone && present_assignee != Some(seat.as_str());
    // A dispatcher seat typing `agent ask` itself gives out nothing: the ask
    // stayed words, and the one line that moves the task names the DISPATCH
    // line in its turn instead of `task hand-over`.
    let actor_is_dispatcher = inputs.actor.strip_prefix("agent:").is_some_and(|id| {
        (lookups.resolve)(id, Some(&inputs.project))
            .ok()
            .and_then(|resolved| (lookups.get)(&resolved).ok())
            .is_some_and(|agent| {
                matches!(&agent, JsonValue::Object(fields)
                    if fields.get("role") == Some(&JsonValue::String("dispatcher".to_string())))
            })
    });
    let dispatch_hint = task_left_alone && present_assignee.is_none() && actor_is_dispatcher;
    // The seat may be held (a used-up pool): the ask queued fine, but
    // nothing runs until the hold ends. Say it at once, with the time
    // and the way to another seat, instead of a bare success. The same
    // one answer a turn start asks, read-only; a check that fails fails
    // the notice, never the ask.
    let seat_hold = match lookups.sessions {
        Some(sessions) => match sessions.check_seat_start(&inputs.project, &seat) {
            Ok(wefton_feature_ports::sessions::SeatStartStatus::Cannot {
                code,
                reason,
                ends_at,
            }) if is_quota_hold(&code) => Some((code, reason, ends_at)),
            _ => None,
        },
        None => None,
    };
    if !task_left_alone {
        plan(
            &inputs.project,
            &task_id,
            &seat,
            &inputs.actor,
            inputs.tier.as_deref(),
        )?;
    }
    let mut fields = if let Some(reason) = model_hold {
        format!(",\"modelHold\":{}", json_text(&reason))
    } else {
        choice
            .as_ref()
            .map_or(String::new(), dispatch_choice::json_fields)
    };
    if !named
        && let Some(sessions) = lookups.sessions
        && let Some(hold) = pool_hold(sessions, &inputs.project, &seat)
    {
        fields.push_str(&format!(",\"poolHold\":{hold}"));
    }
    if let Some((code, reason, ends_at)) = seat_hold.as_ref() {
        let until = ends_at
            .as_deref()
            .map(json_text)
            .unwrap_or_else(|| "null".into());
        fields.push_str(&format!(
            ",\"seatHold\":{{\"reason\":{},\"until\":{until}}}",
            json_text(&format!("{code}: {reason}")),
        ));
    }
    if let Some(choice) = choice.as_ref().filter(|_| tty && !json) {
        out(dispatch_choice::human_line(choice, lang.clone()));
    }
    // Whether the ask may change the task, and the seat that holds it:
    // a leader reading the answer sees a plain question for what it is.
    let changed = if task_left_alone { "false" } else { "true" };
    let holder = present_assignee
        .map(json_text)
        .unwrap_or_else(|| "null".to_string());
    let waiting_for = match &began {
        JsonValue::Object(fields) => match fields.get("waitingFor") {
            Some(JsonValue::Array(ids)) => ids
                .iter()
                .filter_map(|id| match id {
                    JsonValue::String(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        },
        _ => Vec::new(),
    };
    let waiting_json = format!(
        "[{}]",
        waiting_for
            .iter()
            .map(|id| json_text(id))
            .collect::<Vec<_>>()
            .join(",")
    );
    // Before the JSON answer (which stays last: the dispatch ledger
    // rewrites it), never after.
    if let Some((_, reason, ends_at)) = seat_hold.as_ref().filter(|_| !json) {
        let until = ends_at.as_deref().unwrap_or("unknown");
        // The question is kept and answered when the hold ends; a seat
        // that can take it now is named with the whole command. The
        // seat's TASK is another thing: its hand-over shows only when
        // the seat has one, and with a real seat too. No placeholder in
        // any printed command: every word runs as it stands.
        let other = other_startable_seat(lookups, &inputs.project, &seat);
        let (ask_now, ask_now_zh) = match &other {
            Some(Some(found)) => {
                let words = crate::next_commands::ask_words(
                    found,
                    &inputs.project,
                    &inputs.actor,
                    &task_id,
                    inputs.task_text.as_deref(),
                    inputs.from.as_deref(),
                    inputs.model.as_deref(),
                    inputs.effort.as_deref(),
                    inputs.tier.as_deref(),
                    &context.data_dir,
                    &context.data_source,
                );
                let ask = wefton_foundation::next_command::command(&words);
                (
                    format!("; to ask another seat now: `{ask}`"),
                    format!("；要現在問其他席位：`{ask}`"),
                )
            }
            Some(None) => (
                "; no other seat can take it now".to_string(),
                "；目前沒有其他席位可以接".to_string(),
            ),
            None => (String::new(), String::new()),
        };
        out(format!(
            "seat {seat} is held ({reason}): the question (request {request_id} for task {task_id}) stays queued and will be answered when the hold ends ({until}){ask_now} / 席位 {seat} 暫停（{reason}）：問題（任務 {task_id} 的要求 {request_id}）會保留，等暫停結束（{until}）後回答{ask_now_zh}"
        ));
        let seat_has_task = !task_left_alone || present_assignee == Some(seat.as_str());
        if seat_has_task && let Some(Some(found)) = &other {
            let give = crate::next_commands::handover_words(
                &task_id,
                found,
                &inputs.project,
                &inputs.actor,
                &context.data_dir,
                &context.data_source,
            );
            let give = wefton_foundation::next_command::command(&give);
            out(format!(
                "to give the task to another seat: `{give}` / 要把任務交給其他席位：`{give}`"
            ));
        }
    }
    out(format!(
        "{{\"agentId\":{},\"taskId\":{},\"requestId\":{},\"runId\":{},\"taskChanged\":{changed},\"assignee\":{holder},\"waitingFor\":{waiting_json}{fields}}}",
        json_text(
            &(lookups.resolve)(&inputs.agent, Some(&inputs.project))
                .unwrap_or_else(|_| inputs.agent.clone())
        ),
        json_text(&task_id),
        json_text(&request_id),
        json_text(&run_id),
    ));
    if !json && !waiting_for.is_empty() {
        out(format!(
            "queued; waiting for {} to reach main or for the leader's decision / 已排隊；等待 {} 進 main 或領導者決定",
            waiting_for.join(", "),
            waiting_for.join(", ")
        ));
    }
    {
        let words = crate::next_commands::show_words(
            &task_id,
            &inputs.project,
            &inputs.actor,
            &context.data_dir,
            &context.data_source,
        );
        let mut lines = vec![wefton_foundation::next_command::next_line(&words)];
        if dispatch_hint {
            let tier = task_field("taskTier")
                .unwrap_or(wefton_contracts::dispatch_directives::DEFAULT_TASK_TIER);
            if let Some(review) = wefton_messages::task_lifecycle::review_for_tier(tier) {
                let order = format!(
                    "DISPATCH {task_id}: seat {seat}; tier {tier}; review {review}; reviewer any"
                );
                lines.push(format!(
                    "give the task with a DISPATCH line in your turn: {order} / 在你的回合以 DISPATCH 行派發任務：{order}"
                ));
            }
        } else if give_hint {
            let give = crate::next_commands::handover_words(
                &task_id,
                &seat,
                &inputs.project,
                &inputs.actor,
                &context.data_dir,
                &context.data_source,
            );
            lines.push(wefton_foundation::next_command::also_line(&give));
        }
        crate::next_commands::emit_for(context, argv, false, &lines);
    }
    Ok(0)
}
