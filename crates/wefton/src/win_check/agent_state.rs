use super::*;

pub(crate) fn win_agent_spawn(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    let (project, context) = &win_scoped(args, context)?;
    let mut step_args = Vec::new();
    let mut items = args.iter();
    while let Some(arg) = items.next() {
        if arg == "--data-dir" {
            items.next();
        } else if !arg.starts_with("--data-dir=") {
            step_args.push(arg.clone());
        }
    }
    let lines = win_with_services(context, project.as_deref(), |set, handles| {
        let lifecycle = win_lifecycle_of(set, handles)?;
        let agents = win_agents_of(handles)?;
        // Same preflight as Linux `agent spawn`: every launch condition,
        // including the Windows signed-egress probe, is checked before the
        // agent record and space are created.
        crate::app_entry::spawn_preflight::check(
            &step_args,
            context,
            win_inputs_of(set)?.0.state.as_ref(),
            agents.as_ref(),
            win_choice_inputs_of(set, project.as_deref(), handles),
            &|runtime, role, model, effort| {
                wefton_agents::agent_lifecycle::check_spawn_model(
                    &lifecycle, runtime, role, model, effort,
                )
            },
        )?;
        let spawner = |request: &wefton_feature_ports::agents::SpawnRequest,
                       request_id: Option<&str>| {
            let record = wefton_agents::agent_registry::spawn_with_lifecycle(
                &lifecycle, request, request_id,
            )?;
            create_agent_space(&context.data_dir, &record)?;
            Ok(record)
        };
        let (leadership, clock) = win_leadership_of(set)?;
        let lead_step = |request: &wefton_feature_ports::agents::SpawnRequest, agent_id: &str| {
            crate::app_entry::n01_lead::take_leaderless_lease(
                handles,
                &leadership,
                clock.now(),
                request,
                agent_id,
            )
        };
        let choice = win_choice_inputs_of(set, project.as_deref(), handles)?;
        let mut lines = Vec::new();
        crate::app_entry::n01_agent::dispatch_with_choice(
            &step_args,
            context,
            agents.as_ref(),
            &spawner,
            Some(&lead_step),
            &choice,
            &mut |text| lines.push(text),
        )?;
        Ok(lines)
    })?;
    for text in lines {
        writeln!(out, "{text}").map_err(win_io)?;
    }
    Ok(ExitCode::Success)
}

pub(crate) fn win_agent_ask(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    let (project, context) = &win_scoped(args, context)?;
    let mut step_args = Vec::new();
    let mut run_requested = false;
    let mut items = args.iter();
    while let Some(arg) = items.next() {
        if arg == "--data-dir" {
            items.next();
        } else if arg == "--run" {
            run_requested = true;
        } else if !arg.starts_with("--data-dir=") {
            step_args.push(arg.clone());
        }
    }
    // `--run`: everything the inline turn needs that can refuse before a turn
    // is sent is checked first, with the data root's session scope held, so a
    // refusal there commits no ask at all.
    #[cfg(all(windows, target_arch = "x86_64"))]
    let held = if run_requested {
        Some(crate::n01_session_command::hold_windows_scope(context)?)
    } else {
        None
    };
    let lines = win_with_services(context, project.as_deref(), |set, handles| {
        let agents = win_agents_of(handles)?;
        if run_requested {
            let (state, _) = super::win_inputs_of(set)?;
            preflight_inline_run(
                &step_args,
                project.as_deref(),
                context,
                agents.as_ref(),
                handles.as_ref(),
                state.state.as_ref(),
            )?;
        }
        let mut lines = Vec::new();
        crate::app_entry::n01_ask::dispatch_with_choice(
            &step_args,
            context,
            agents.as_ref(),
            Some(handles.as_ref()),
            crate::app_entry::n01_ask::AskChoices::Read(&|| {
                win_choice_inputs_of(set, project.as_deref(), handles)
            }),
            &mut |text| lines.push(text),
        )?;
        Ok(lines)
    })?;
    if !run_requested || crate::app_entry::n01_ask::ask_is_held(&lines) {
        for text in &lines {
            writeln!(out, "{text}").map_err(win_io)?;
        }
        return Ok(ExitCode::Success);
    }
    let waiting_for = lines.iter().rev().find_map(|line| {
        serde_json::from_str::<serde_json::Value>(line)
            .ok()
            .and_then(|value| value.get("waitingFor").cloned())
    });
    if waiting_for
        .as_ref()
        .and_then(|value| value.as_array())
        .is_some_and(|ids| !ids.is_empty())
    {
        for text in &lines {
            writeln!(out, "{text}").map_err(win_io)?;
        }
        return Ok(ExitCode::Success);
    }
    // The ask's lines are printed only with the turn's result; a turn refused
    // after the ask committed withdraws the asked message, so the refusal is
    // the only line and no work is left behind.
    let mut turn = Vec::new();
    #[cfg(all(windows, target_arch = "x86_64"))]
    let result = ask_session(&lines, &step_args, context, &mut turn, held);
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    let result = ask_session(&lines, &step_args, context, &mut turn);
    match result {
        Ok(code) => {
            for text in &lines {
                writeln!(out, "{text}").map_err(win_io)?;
            }
            out.write_all(&turn).map_err(win_io)?;
            Ok(code)
        }
        Err(error) => {
            let actor = step_args
                .windows(2)
                .find(|pair| pair[0] == "--actor")
                .map(|pair| pair[1].clone())
                .or_else(|| context.actor.clone())
                .unwrap_or_default();
            withdraw_refused_ask(&lines, project.as_deref(), context, &actor, &error);
            Err(error)
        }
    }
}

fn inline_busy(project: &str, data: &std::path::Path, source: &str) -> WeftonError {
    let list = wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "list"])
        .flag("project", project);
    let list = crate::next_commands::command_at_data_dir(list.to_string(), data, source);
    win_failure(
        ErrorCode::Conflict,
        &format!(
            "The agent is busy. Nothing was queued. Check {list} and retry after the turn. / 代理忙碌中，未排入任何請求。請執行 {list} 查看，等回合結束後再試。"
        ),
        "agent_busy",
    )
}

/// The checks an inline turn would refuse on before any turn is sent: the
/// asked agent must exist, be startable and, for a Codex agent, the data
/// folder must hold the owner's Windows login approval.
fn preflight_inline_run(
    step_args: &[String],
    project: Option<&str>,
    context: &GlobalContext,
    agents: &dyn wefton_feature_ports::agents::AgentService,
    sessions: &dyn wefton_feature_ports::sessions::SessionService,
    state: &dyn wefton_state_ports::store::StatePorts,
) -> Result<(), WeftonError> {
    let reference = step_args
        .windows(2)
        .find(|pair| pair[0] == "--agent")
        .map(|pair| pair[1].clone());
    let Some(reference) = reference else {
        // The ask itself refuses a missing agent with its own reason.
        return Ok(());
    };
    let project = project.or(context.project.as_deref());
    let id = agents.resolve_agent_id(&reference, project)?;
    if let Some(project) = project {
        let last = |name| {
            step_args
                .windows(2)
                .find(|pair| pair[0] == name)
                .map(|pair| pair[1].trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let flags = wefton_state_ports::stall_zero::ModelFlags {
            model: last("--model"),
            effort: last("--effort"),
        };
        let choice = if flags.named() {
            sessions.named_seat_model(project, &id, &flags)?
        } else {
            sessions.seat_model(project, &id)?
        };
        if matches!(
            choice,
            wefton_feature_ports::sessions::SeatModelAnswer::Hold(_)
        ) {
            return Ok(());
        }
    }
    let record = agents.get_agent(&id)?;
    let text = |key: &str| match &record {
        JsonValue::Object(fields) => match fields.get(key) {
            Some(JsonValue::String(value)) => Some(value.as_str()),
            _ => None,
        },
        _ => None,
    };
    if let Some(project) = text("projectId")
        && wefton_feature_ports::agents::seat_activity(state.project_store(project)?, project, &id)?
            .is_some()
    {
        return Err(inline_busy(
            project,
            &context.data_dir,
            &context.data_source,
        ));
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    if text("runtimePluginId") == Some("openai.codex") {
        wefton_isolation_backends::win_mxc_plan::load_windows_approval(&context.data_dir)?;
    }
    Ok(())
}

/// After a refused inline turn the asked message is withdrawn, so no runner
/// starts it later. Best effort: the refusal itself is what is reported.
fn withdraw_refused_ask(
    lines: &[String],
    project: Option<&str>,
    context: &GlobalContext,
    actor: &str,
    turn_error: &WeftonError,
) {
    let Some(project_id) = project
        .map(str::to_owned)
        .or_else(|| context.project.clone())
    else {
        return;
    };
    let _ = win_with_services(context, project, |set, handles| {
        let (state, _) = win_inputs_of(set)?;
        crate::app_entry::n01_ask::withdraw_unrun_ask(
            lines,
            &project_id,
            actor,
            state.state.as_ref(),
            handles,
            turn_error,
        )
    });
}

/// `agent ask --run`: the asked agent's turn runs inline, through the same
/// one-turn session path as `session run --once` (data-root scope lock,
/// composed-root check, recorded once). The ask above already queued the
/// message, so a turn that cannot start leaves it queued for the runner.
fn ask_session(
    ask_lines: &[String],
    step_args: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
    #[cfg(all(windows, target_arch = "x86_64"))] held: Option<
        crate::n01_session_command::HeldWindowsScope,
    >,
) -> Result<ExitCode, WeftonError> {
    let parsed: serde_json::Value = ask_lines
        .last()
        .and_then(|line| serde_json::from_str(line).ok())
        .unwrap_or(serde_json::Value::Null);
    let flag_value = |name: &str| {
        step_args
            .windows(2)
            .find(|pair| pair[0] == name)
            .map(|pair| pair[1].clone())
    };
    let Some(agent) = parsed["agentId"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| flag_value("--agent"))
    else {
        return Ok(ExitCode::RuntimeFailure);
    };
    let mut argv = vec![
        "session".to_owned(),
        "run".to_owned(),
        "--agent".to_owned(),
        agent,
        "--once".to_owned(),
        "--write".to_owned(),
    ];
    if let Some(project) = flag_value("--project").or_else(|| context.project.clone()) {
        argv.extend(["--project".to_owned(), project]);
    }
    if let Some(actor) = flag_value("--actor").or_else(|| context.actor.clone()) {
        argv.extend(["--actor".to_owned(), actor]);
    }
    // The inline turn uses the request message bound to this run.
    if let Some(run_id) = parsed["runId"].as_str().filter(|id| !id.is_empty()) {
        argv.extend(["--run-id".to_owned(), run_id.to_owned()]);
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        crate::n01_session_command::windows_once_in(&argv, context, out, held)
    }
    #[cfg(not(all(windows, target_arch = "x86_64")))]
    {
        let _ = (argv, out);
        Err(turns_unavailable(wefton_cli::ui_text::pick(
            "agent turns are not available on this Windows build",
            "此 Windows 版本無法執行代理回合",
        )))
    }
}

pub(crate) fn win_agent_retire(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    use crate::n01_commands::review_support::Flags;
    let flags = Flags::parse_declared(args, wefton_feature_ports::commands::flags::AGENT_RETIRE)?;
    let agent =
        crate::commands::agent::agent_reference(&flags, "agent retire takes one agent id or name")?;
    let request = wefton_agents::agent_lifecycle::RetireRequest {
        agent: Some(agent),
        actor: flags.actor(context)?,
        project_id: flags.project(context),
        keep_refs: flags.has("keep-refs"),
        keep_state: flags.has("keep-state"),
    };
    let retired = win_with_services(context, request.project_id.as_deref(), |set, handles| {
        let lifecycle = win_lifecycle_of(set, handles)?;
        wefton_agents::agent_lifecycle::retire_agent(&lifecycle, &request)
    })
    .map_err(|error| {
        crate::commands::agent::retire_open_tasks_commands(
            error,
            request.project_id.as_deref(),
            &request.actor,
            &context.data_dir,
            &context.data_source,
        )
    })?;
    for result in retired {
        win_line(
            out,
            vec![
                ("agentId", win_text(&result.agent.id)),
                ("projectId", win_text(&result.agent.project_id)),
                ("status", win_text("RETIRED")),
                (
                    "warnings",
                    JsonValue::Array(result.warnings.iter().map(|w| win_text(w)).collect()),
                ),
            ],
        )?;
    }
    Ok(ExitCode::Success)
}

pub(crate) fn win_agent_set_model(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    use crate::n01_commands::review_support::Flags;
    let flags =
        Flags::parse_declared(args, wefton_feature_ports::commands::flags::AGENT_SET_MODEL)?;
    let agent = crate::commands::agent::agent_reference(&flags, "agent set-model takes one agent")?;
    if flags.has("route-default") == flags.value("model").is_some()
        && !(flags.value("effort").is_some() && !flags.has("route-default"))
    {
        return Err(win_usage("choose --model or --route-default"));
    }
    let request = wefton_agents::agent_lifecycle::SetModelRequest {
        agent,
        model: flags.value("model").map(str::to_owned),
        route_default: flags.has("route-default"),
        effort: flags.value("effort").map(str::to_owned),
        actor: flags.actor(context)?,
        project_id: flags.project(context),
    };
    // Who may do this is asked before anything is looked up; without a
    // stated project the service layer asks after resolving the agent.
    if request.project_id.is_some() {
        let holder = crate::red_list_command::controlling_leader_ids(
            &context.data_dir,
            request.project_id.as_deref(),
        )
        .into_iter()
        .next();
        wefton_agents::agent_lifecycle::authorize_set_model(&request.actor, holder.as_deref())?;
    }
    let (result, notice) =
        win_with_services(context, request.project_id.as_deref(), |set, handles| {
            let lifecycle = win_lifecycle_of(set, handles)?;
            let agents = win_agents_of(handles)?;
            // The effort sentence compares against the agent before the update.
            let before_id =
                agents.resolve_agent_id(&request.agent, request.project_id.as_deref())?;
            let before = agents.get_agent(&before_id)?;
            let outcome =
                wefton_agents::agent_lifecycle::set_agent_model_outcome(&lifecycle, &request)?;
            let updated = outcome.agent;
            let shown = agents.get_agent(&updated.id)?;
            let notice = crate::app_entry::runtime_factories::effort_notice_for_set_model(
                win_inputs_of(set)?.0.state.clone(),
                &before,
                &updated,
                request.effort.as_deref(),
            )?;
            // A clear carries no `--effort`, so the two sentences never meet.
            let notice = outcome
                .cleared_effort
                .map(|cleared| {
                    crate::app_entry::runtime_factories::cleared_effort_notice(
                        &cleared,
                        &updated.id,
                        &request.actor,
                        request.project_id.as_deref(),
                    )
                })
                .or(notice);
            Ok((shown, notice))
        })?;
    writeln!(
        out,
        "{}",
        wefton_storage::st_audit_log::canonical_json(&result)
    )
    .map_err(win_io)?;
    if let Some(notice) = notice {
        writeln!(
            out,
            "{}",
            wefton_storage::st_audit_log::canonical_json(&notice)
        )
        .map_err(win_io)?;
    }
    Ok(ExitCode::Success)
}

pub(crate) fn win_agent_resume(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn std::io::Write,
) -> Result<ExitCode, WeftonError> {
    use crate::n01_commands::review_support::Flags;
    let flags = Flags::parse_declared(args, wefton_feature_ports::commands::flags::AGENT_RESUME)?;
    let agent = crate::commands::agent::agent_reference(&flags, "agent resume takes one agent")?;
    let actor = flags.actor(context)?;
    let project = flags.project(context);
    let health = win_with_services(context, project.as_deref(), |set, handles| {
        let lifecycle = win_lifecycle_of(set, handles)?;
        wefton_agents::agent_lifecycle::resume_agent(&lifecycle, &agent, &actor, project.as_deref())
    })?;
    win_line(
        out,
        vec![
            ("agentId", win_text(&health.agent_id)),
            ("wasPaused", JsonValue::Bool(health.was_paused)),
            ("paused", JsonValue::Bool(health.paused)),
            (
                "consecutiveFailures",
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                    u64::from(health.consecutive_failures),
                )),
            ),
            ("escalated", JsonValue::Array(health.escalated)),
            (
                "lastFailure",
                health.last_failure.unwrap_or(JsonValue::Null),
            ),
        ],
    )?;
    Ok(ExitCode::Success)
}

/// Agent creation makes the agent's space (WIN-RESTRICTED-TOKEN-SPEC 2.5): every folder comes
/// from the one derive function. A re-run of the same spawn is idempotent.
fn create_agent_space(data_dir: &std::path::Path, record: &JsonValue) -> Result<(), WeftonError> {
    let JsonValue::Object(fields) = record else {
        return Ok(());
    };
    let Some(JsonValue::String(agent_id)) = fields.get("id") else {
        return Ok(());
    };
    wefton_isolation_backends::win_launch_env::SpaceLayout::derive(data_dir, agent_id)?.create_all()
}

/// The bilingual text of the agent refusals `agent ask`, `retire`, `set-model`
/// and `resume` share on Windows; the reason token is the one the agent
/// services give on every platform.
pub(crate) const AGENT_REFUSALS: &[(&str, &str, &str)] = &[
    (
        "leader_required",
        "this agent change needs the project leader: run as the leader, or pass --actor human:<name>",
        "此代理變更需要專案負責人：請以負責人身分執行，或傳入 --actor human:<名稱>",
    ),
    (
        "agent_not_found",
        "the agent was not found in this project",
        "此專案中找不到該代理",
    ),
    (
        "agent_not_in_project",
        "the agent is not in that project",
        "該代理不屬於此專案",
    ),
    ("agent_retired", "the agent is retired", "該代理已退役"),
    (
        "agent_required",
        "name the agent with --agent <id-or-name>",
        "請以 --agent <ID 或名稱> 指定代理",
    ),
    (
        "model_choice_required",
        "choose --model or --route-default",
        "請選擇 --model 或 --route-default",
    ),
    (
        "agent_record_invalid",
        "the stored agent record is not valid",
        "儲存的代理紀錄無效",
    ),
    (
        "ask_actor_not_human",
        "this ask needs --actor human:<name> or the project's leader with a live lease",
        "此請求需要 --actor human:<名稱>，或持有有效租約的專案領導者",
    ),
    // `leader_lease_not_live` and `ask_sender_unresolved` carry commands
    // with values, so `win_bilingual` builds them instead of filling a
    // template: a pasted command must quote its values.
    (
        "ask_self",
        "an agent may not ask itself",
        "代理不可向自己提出請求",
    ),
    (
        "request_id_reused",
        "this request id was already used for a different ask",
        "此請求 ID 已用於另一個請求",
    ),
    (
        "task_not_found",
        "the ask task was not found in the selected project",
        "所選專案中找不到此請求的任務",
    ),
];

pub(crate) fn agent_refusal(error: WeftonError) -> WeftonError {
    win_bilingual(error, AGENT_REFUSALS)
}

/// One bilingual line for a refusal on a Windows route: a known reason gets
/// its English and Traditional Chinese text; any other refusal keeps its
/// message and gains a Chinese part naming the same reason. The reason token
/// itself is never changed.
pub(crate) fn win_bilingual(mut error: WeftonError, known: &[(&str, &str, &str)]) -> WeftonError {
    // A refusal without a reason gets its error code as the stable token.
    let reason = match error.details.get("reason") {
        Some(JsonValue::String(reason)) if !reason.is_empty() => reason.clone(),
        _ => {
            let code =
                wefton_foundation::core_error::error_code_text(error.code).to_ascii_lowercase();
            error
                .details
                .insert("reason".into(), JsonValue::String(code.clone()));
            code
        }
    };
    let detail = |key: &str| match error.details.get(key) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    };
    // Reasons whose text carries a command build it here from the details,
    // so values quote; missing details fall back to the service message,
    // the same rule the template fill uses.
    if reason == "leader_lease_not_live"
        && let (Some(agent), Some(project), Some(actor)) =
            (detail("agent"), detail("project"), detail("actor"))
    {
        let acquire =
            wefton_foundation::next_command::PrintedCommand::wefton(&["leader", "acquire"])
                .flag("agent", agent)
                .flag("project", project)
                .flag("actor", actor);
        error.message = format!(
            "the leader's lease is not live; renew it with {acquire}, or act as a person / 領導者的租約已失效；請以 {acquire} 續約，或以人員身分操作"
        );
        return error;
    }
    if reason == "ask_sender_unresolved"
        && let (Some(project), Some(actor)) = (detail("project"), detail("actor"))
    {
        let spawn = wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "spawn"])
            .flag_raw("name", "<name>")
            .flag("role", "leader")
            .arg("--seat")
            .flag("project", project)
            .flag("actor", actor);
        error.message = format!(
            "this project has no leader yet; seat one first: {spawn} / 此專案尚無負責人；請先讓一位 leader 就座：{spawn}"
        );
        return error;
    }
    let has_chinese = |text: &str| text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
    // A table text may carry {detail} placeholders, filled from the error
    // details; when a placeholder has no value, the service message wins so
    // no placeholder ever reaches the user.
    let fill = |text: &str| {
        let mut filled = text.to_owned();
        for (key, value) in error.details.iter() {
            if let JsonValue::String(value) = value {
                filled = filled.replace(&format!("{{{key}}}"), value);
            }
        }
        (!filled.contains('{')).then_some(filled)
    };
    let service_message = || {
        let message = error.message.replace(['\n', '\r'], " ");
        if has_chinese(&message) {
            message
        } else {
            format!("{message} / 已拒絕（原因：{reason}）")
        }
    };
    error.message = match known.iter().find(|(name, _, _)| *name == reason) {
        Some((_, en, zh)) => match (fill(en), fill(zh)) {
            (Some(en), Some(zh)) => format!("{en} / {zh}"),
            _ => service_message(),
        },
        None => service_message(),
    };
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal(reason: &str, message: &str, details: &[(&str, &str)]) -> WeftonError {
        WeftonError {
            code: ErrorCode::InvalidInput,
            message: message.into(),
            details: details
                .iter()
                .map(|(key, value)| ((*key).to_string(), JsonValue::String((*value).to_string())))
                .chain([("reason".to_string(), JsonValue::String(reason.to_string()))])
                .collect(),
        }
    }

    #[test]
    fn inline_busy_explains_the_unqueued_ask_in_both_languages() {
        let error = agent_refusal(inline_busy(
            "proj_busy",
            std::path::Path::new("chosen"),
            "flag",
        ));
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(
            error.details["reason"],
            JsonValue::String("agent_busy".into())
        );
        assert!(error.message.contains("Nothing was queued"));
        assert!(error.message.contains("未排入任何請求"));
        assert_eq!(
            error
                .message
                .matches("wefton agent list --project proj_busy --data-dir chosen")
                .count(),
            2
        );
    }

    #[test]
    fn known_text_fills_placeholders_from_details() {
        let error = refusal(
            "ask_sender_unresolved",
            "service text",
            &[("project", "proj_1"), ("actor", "human:op")],
        );
        let rendered = win_bilingual(error, AGENT_REFUSALS);
        assert!(
            rendered
                .message
                .contains("wefton agent spawn --name <name> --role leader --seat --project proj_1 --actor human:op"),
            "{}",
            rendered.message
        );
        assert!(!rendered.message.contains('{'), "{}", rendered.message);
    }

    #[test]
    fn missing_placeholder_falls_back_to_the_service_message() {
        let error = refusal("ask_sender_unresolved", "service text", &[]);
        let rendered = win_bilingual(error, AGENT_REFUSALS);
        assert!(
            rendered.message.starts_with("service text"),
            "{}",
            rendered.message
        );
        assert!(!rendered.message.contains('{'), "{}", rendered.message);
    }
}
