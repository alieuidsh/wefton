//! `agent` on Linux (moved verbatim from `n01_commands::imp`).
use super::{agent_reference, retire_open_tasks_commands};
use crate::n01_commands::imp::{
    Flags, agents_of, canonical_actor_of, choice_inputs_of, inputs_of, io_failure, leadership_of,
    lifecycle_of, line, text, usage, with_services,
};
use crate::n01_session_command::scoped;
use std::io::Write;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::compose::ServiceHandles;
use wefton_foundation::core_error::{JsonValue, WeftonError};

pub(crate) fn agent(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    // The list comes from the installed command table (BOUND_ROUTES in
    // wefton-cli, the same table that builds `--help`), never a second
    // hand-written list that can drift from the real subcommands.
    let subs = wefton_cli::compose::group_subcommands("agent");
    let en_list = subs.join(", ");
    let zh_list = subs.join("、");
    match argv.get(1).map(String::as_str) {
        Some("spawn") => spawn(argv.get(2..).unwrap_or_default(), context, out),
        Some("list") => super::agent_list::run(argv.get(2..).unwrap_or_default(), context, out),
        Some("ask") => ask(argv.get(2..).unwrap_or_default(), context, out),
        Some("lead") => Err(usage(wefton_cli::ui_text::pick(
            &format!(
                "unknown agent subcommand; agent requires {en_list}; project open takes the lead"
            ),
            &format!("未知的 agent 子命令；agent 需要 {zh_list}；project open 會接手領導"),
        ))),
        Some("retire") => retire(argv.get(2..).unwrap_or_default(), context, out),
        Some("set-model") => set_model(argv.get(2..).unwrap_or_default(), context, out),
        Some("resume") => resume(argv.get(2..).unwrap_or_default(), context, out),
        _ => Err(usage(&format!(
            "agent requires {en_list} / agent 需要 {zh_list}"
        ))),
    }
}

fn ask(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let (project, context) = &scoped(args, context)?;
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
    // With `--run` the ask's `next:` line waits for the whole command: the
    // lines printed while asking are held back, and only printed after the
    // turn succeeded. A refused turn prints its error with nothing before it.
    let (served, deferred) = crate::next_commands::defer_next(|| {
        with_services(context, project.as_deref(), |set, handles| {
            let agents = agents_of(handles)?;
            let mut lines = Vec::new();
            if cfg!(feature = "stall-zero-a") {
                let (state, execution) = inputs_of(set)?;
                crate::app_entry::n01_ask::dispatch_with_ledger(
                    &step_args,
                    context,
                    agents.as_ref(),
                    &|| choice_inputs_of(set, handles, project.as_deref()),
                    handles.as_ref(),
                    state.state.as_ref(),
                    execution.clock.as_ref(),
                    run_requested,
                    &mut |text| lines.push(text),
                )?;
            } else {
                let _admission = crate::app_entry::n01_ask::admit_new_ask(
                    &step_args,
                    context,
                    inputs_of(set)?.0.state.as_ref(),
                    agents.as_ref(),
                )?;
                crate::app_entry::n01_ask::dispatch_with_choice(
                    &step_args,
                    context,
                    agents.as_ref(),
                    Some(handles.as_ref()),
                    crate::app_entry::n01_ask::AskChoices::Read(&|| {
                        choice_inputs_of(set, handles, project.as_deref())
                    }),
                    &mut |text| lines.push(text),
                )?;
            }
            if !run_requested || crate::app_entry::n01_ask::ask_is_held(&lines) {
                return Ok((lines, None, false));
            }
            let held = lines.iter().rev().find_map(|line| {
                serde_json::from_str::<serde_json::Value>(line)
                    .ok()
                    .and_then(|value| value.get("waitingFor").cloned())
            });
            if held
                .as_ref()
                .and_then(|value| value.as_array())
                .is_some_and(|ids| !ids.is_empty())
            {
                return Ok((lines, None, false));
            }
            let (extra, error, failed) = {
                let (state, _) = inputs_of(set)?;
                ask_session_lines(
                    &lines,
                    &step_args,
                    context,
                    state.state.as_ref(),
                    handles.as_ref(),
                    handles,
                )
            };
            // A turn refused before it was sent leaves no work behind: the
            // asked message is withdrawn (a typed dispatch keeps its own
            // ledger recovery).
            if let Some(error) = &error
                && !cfg!(feature = "stall-zero-a")
                && let Some(project) = project.as_deref().or(context.project.as_deref())
            {
                let actor = step_args
                    .windows(2)
                    .find(|pair| pair[0] == "--actor")
                    .map(|pair| pair[1].clone())
                    .or_else(|| context.actor.clone())
                    .unwrap_or_default();
                let (state, _) = inputs_of(set)?;
                let _ = crate::app_entry::n01_ask::withdraw_unrun_ask(
                    &lines,
                    project,
                    &actor,
                    state.state.as_ref(),
                    handles,
                    error,
                );
            }
            lines.extend(extra);
            Ok((lines, error, failed))
        })
    });
    let (lines, session_error, session_failed) = served?;
    // A refusal is the only output: the ask's success line is never printed
    // beside it, and the held-back `next:` lines never print before it.
    if let Some(error) = session_error {
        return Err(error);
    }
    for text in lines {
        writeln!(out, "{text}").map_err(io_failure)?;
    }
    // The command succeeded: print what asking held back, unless a machine
    // reads the answer.
    crate::next_commands::emit_gated(
        context.json_output || step_args.iter().any(|arg| arg == "--json"),
        false,
        &deferred,
    );
    Ok(if session_failed {
        ExitCode::RuntimeFailure
    } else {
        ExitCode::Success
    })
}

fn ask_session_lines(
    ask_lines: &[String],
    step_args: &[String],
    context: &GlobalContext,
    state: &dyn wefton_state_ports::store::StatePorts,
    sessions: &dyn wefton_feature_ports::sessions::SessionService,
    handles: &ServiceHandles,
) -> (Vec<String>, Option<WeftonError>, bool) {
    let ask_line = ask_lines.last().cloned().unwrap_or_default();
    let parsed: serde_json::Value =
        serde_json::from_str(&ask_line).unwrap_or(serde_json::Value::Null);
    let field = |key: &str| {
        parsed
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned)
    };
    let flag_value =
        |name: &str| crate::context_defaults::last_flag(step_args, name).map(str::to_owned);
    let Some(agent) = field("agentId").or_else(|| flag_value("--agent")) else {
        return (Vec::new(), None, true);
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
        argv.push("--project".to_owned());
        argv.push(project);
    }
    if let Some(actor) = flag_value("--actor").or_else(|| context.actor.clone()) {
        argv.push("--actor".to_owned());
        argv.push(actor);
    }
    if let Some(run_id) = field("runId").filter(|id| !id.is_empty()) {
        // The inline turn uses the request message bound to this run.
        argv.push("--run-id".into());
        argv.push(run_id);
    }
    // Inline and runner turns use the same host admission and turn count.
    match crate::n01_session_command::collect_with_context_record(
        &argv,
        context,
        state,
        sessions,
        handles,
        || Ok(()),
    ) {
        Ok((outcome, events)) => {
            let mut lines: Vec<String> = events
                .iter()
                .map(|event| {
                    wefton_storage::st_audit_log::canonical_json(
                        wefton_foundation::redact::redacted_event_value(event),
                    )
                })
                .collect();
            let failed = serde_json::from_str::<serde_json::Value>(&outcome)
                .ok()
                .and_then(|value| value["exit_code"].as_i64())
                != Some(0);
            lines.push(outcome);
            (lines, None, failed)
        }
        Err(error) => (Vec::new(), Some(error), false),
    }
}

fn spawn(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    if let Some(child) = crate::worker_copy::CopyChild::from_stdin(&context.data_dir)? {
        return child.run(|| spawn_inner(args, context, out, true));
    }
    spawn_inner(args, context, out, false)
}

fn spawn_inner(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
    copy_child: bool,
) -> Result<ExitCode, WeftonError> {
    let (project, context) = &scoped(args, context)?;
    let mut step_args = Vec::new();
    let mut items = args.iter();
    while let Some(arg) = items.next() {
        if arg == "--data-dir" {
            items.next();
        } else if !arg.starts_with("--data-dir=") {
            step_args.push(arg.clone());
        }
    }
    let lines = with_services(context, project.as_deref(), |set, handles| {
        let lifecycle = lifecycle_of(set, handles)?;
        let lifecycle = if copy_child {
            lifecycle.with_background_worker_copy()
        } else {
            lifecycle
        };
        let agents = agents_of(handles)?;
        crate::app_entry::spawn_preflight::check(
            &step_args,
            context,
            inputs_of(set)?.0.state.as_ref(),
            agents.as_ref(),
            choice_inputs_of(set, handles, project.as_deref()),
            &|runtime, role, model, effort| {
                wefton_agents::agent_lifecycle::check_spawn_model(
                    &lifecycle, runtime, role, model, effort,
                )
            },
        )?;
        let _admission = crate::app_entry::n01_agent::admit_first_turn(
            &step_args,
            context,
            inputs_of(set)?.0.state.as_ref(),
        )?;
        use wefton_feature_ports::projects::ProjectService;
        if !copy_child
            && let Some(project) = project.as_deref()
            && let Some(repo) = handles.get_project(project)?.repo
            && crate::worker_copy::large_history(std::path::Path::new(&repo))
            && let Some(seat) =
                crate::app_entry::n01_agent::copy_candidate(&step_args, context, agents.as_ref())?
        {
            let copy = crate::worker_copy::start(&context.data_dir, seat, &step_args)?;
            return Ok(vec![copy.to_string()]);
        }
        let spawner = |request: &wefton_feature_ports::agents::SpawnRequest,
                       request_id: Option<&str>| {
            wefton_agents::agent_registry::spawn_with_lifecycle(&lifecycle, request, request_id)
        };
        let (leadership, clock) = leadership_of(set)?;
        let lead_step = |request: &wefton_feature_ports::agents::SpawnRequest, agent_id: &str| {
            crate::app_entry::n01_lead::take_leaderless_lease(
                handles,
                &leadership,
                clock.now(),
                request,
                agent_id,
            )
        };
        let mut lines = Vec::new();
        if cfg!(feature = "stall-zero-a") {
            let (state, execution) = inputs_of(set)?;
            crate::app_entry::n01_agent::dispatch_with_ledger(
                &step_args,
                context,
                agents.as_ref(),
                &spawner,
                Some(&lead_step),
                &|| choice_inputs_of(set, handles, project.as_deref()),
                state.state.as_ref(),
                execution.clock.as_ref(),
                &mut |text| lines.push(text),
            )?;
        } else {
            let choice = choice_inputs_of(set, handles, project.as_deref())?;
            crate::app_entry::n01_agent::dispatch_with_choice(
                &step_args,
                context,
                agents.as_ref(),
                &spawner,
                Some(&lead_step),
                &choice,
                &mut |text| lines.push(text),
            )?;
        }
        // The queued first turn was noted in the composition's recorder
        // when it committed; the composition exit starts the runner. A
        // refused spawn notes nothing and starts nothing.
        Ok(lines)
    })?;
    for text in lines {
        writeln!(out, "{text}").map_err(io_failure)?;
    }
    Ok(ExitCode::Success)
}

fn retire(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(args, wefton_feature_ports::commands::flags::AGENT_RETIRE)?;
    let agent = agent_reference(&flags, "agent retire takes one agent id or name")?;
    let request = wefton_agents::agent_lifecycle::RetireRequest {
        agent: Some(agent.clone()),
        actor: flags.actor(context)?,
        project_id: flags.project(context),
        keep_refs: flags.has("keep-refs"),
        keep_state: flags.has("keep-state"),
    };
    let retired = with_services(context, request.project_id.as_deref(), |set, handles| {
        let lifecycle = lifecycle_of(set, handles)?;
        // One word for one thing: the guide's seat name counts as the actor.
        let mut request = request.clone();
        let actor = canonical_actor_of(handles, &request.actor, request.project_id.as_deref());
        request.actor = actor;
        wefton_agents::agent_lifecycle::retire_agent(&lifecycle, &request)
    })
    .map_err(|error| {
        retire_open_tasks_commands(
            error,
            request.project_id.as_deref(),
            &request.actor,
            &context.data_dir,
            &context.data_source,
        )
    })?;
    for result in retired {
        crate::code_index_triggers::on_space_discarded(
            &context.data_dir,
            &result.agent.project_id,
            &result.agent.id,
        );
        line(
            out,
            vec![
                ("agentId", text(&result.agent.id)),
                ("projectId", text(&result.agent.project_id)),
                ("status", text("RETIRED")),
                (
                    "warnings",
                    JsonValue::Array(result.warnings.iter().map(|w| text(w)).collect()),
                ),
            ],
        )?;
    }
    Ok(ExitCode::Success)
}

#[rustfmt::skip]
fn set_model(args: &[String], context: &GlobalContext, out: &mut dyn Write) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(args, wefton_feature_ports::commands::flags::AGENT_SET_MODEL)?;
    let agent = agent_reference(&flags, "agent set-model takes one agent")?;
    if flags.has("route-default") == flags.value("model").is_some() && !(flags.value("effort").is_some() && !flags.has("route-default")) { return Err(usage("choose --model or --route-default")); }
    let mut request = wefton_agents::agent_lifecycle::SetModelRequest {
        agent: agent.clone(), model: flags.value("model").map(str::to_owned), route_default: flags.has("route-default"),
        effort: flags.value("effort").map(str::to_owned), actor: flags.actor(context)?, project_id: flags.project(context),
    };
    // Who may do this is asked before anything is looked up; without a
    // stated project the service layer asks after resolving the agent.
    // One word for one thing: the seat name counts as the actor first, so
    // the answer below still refuses a bad actor before any lookup.
    let holder = if request.project_id.is_some() {
        crate::red_list_command::controlling_leader_ids(&context.data_dir, request.project_id.as_deref()).into_iter().next()
    } else {
        None
    };
    let project = request.project_id.clone();
    let (result, notice) = with_services(context, project.as_deref(), |set, handles| {
        let actor = canonical_actor_of(handles, &request.actor, project.as_deref());
        request.actor = actor;
        if project.is_some() {
            wefton_agents::agent_lifecycle::authorize_set_model(&request.actor, holder.as_deref())?;
        }
        let lifecycle = lifecycle_of(set, handles)?;
        let agents = agents_of(handles)?;
        // The effort sentence compares against the agent before the update.
        let before_id = agents.resolve_agent_id(&agent, request.project_id.as_deref())?;
        let before = agents.get_agent(&before_id)?;
        crate::app_entry::dispatch_choice::check_community_choice(
            inputs_of(set)?.0.state.as_ref(),
            &before,
            request.model.as_deref(),
            request.effort.as_deref(),
        )?;
        let outcome = wefton_agents::agent_lifecycle::set_agent_model_outcome(&lifecycle, &request)?;
        let updated = outcome.agent;
        let result = agents.get_agent(&updated.id)?;
        let notice = crate::app_entry::runtime_factories::effort_notice_for_set_model(
            inputs_of(set)?.0.state.clone(),
            &before,
            &updated,
            request.effort.as_deref(),
        )?;
        // A clear carries no `--effort`, so the two sentences never meet.
        let notice = outcome.cleared_effort.map(|cleared| {
            crate::app_entry::runtime_factories::cleared_effort_notice(
                &cleared,
                &updated.id,
                &request.actor,
                request.project_id.as_deref(),
            )
        }).or(notice);
        Ok((result, notice))
    })?;
    writeln!(out, "{}", wefton_storage::st_audit_log::canonical_json(&result)).map_err(io_failure)?;
    if let Some(notice) = notice {
        writeln!(out, "{}", wefton_storage::st_audit_log::canonical_json(&notice)).map_err(io_failure)?;
    }
    // Set-model changes the selection without writing a message,
    // so the hook cannot see it: ensure the runner here, after the
    // change succeeded, so waiting work re-arms at once.
    if let Some(ensure_project) = request.project_id.as_deref().or(context.project.as_deref()) {
        with_services(context, request.project_id.as_deref(), |set, handles| {
            crate::runner_ensure::ensure_runner_after_queue(
                set,
                handles,
                context,
                ensure_project,
                &request.actor,
            );
            Ok(())
        })?;
    }
    Ok(ExitCode::Success)
}

#[rustfmt::skip]
fn resume(args: &[String], context: &GlobalContext, out: &mut dyn Write) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(args, wefton_feature_ports::commands::flags::AGENT_RESUME)?;
    let agent = agent_reference(&flags, "agent resume takes one agent")?;
    let actor = flags.actor(context)?;
    let project = flags.project(context);
    let health = with_services(context, project.as_deref(), |set, handles| {
        let lifecycle = lifecycle_of(set, handles)?;
        // One word for one thing: the guide's seat name counts as the actor.
        let actor = canonical_actor_of(handles, &actor, project.as_deref());
        wefton_agents::agent_lifecycle::resume_agent(&lifecycle, &agent, &actor, project.as_deref())
    })?;
    line(out, vec![("agentId", text(&health.agent_id)), ("wasPaused", JsonValue::Bool(health.was_paused)), ("paused", JsonValue::Bool(health.paused)),
        ("consecutiveFailures", JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(u64::from(health.consecutive_failures)))),
        ("escalated", JsonValue::Array(health.escalated)), ("lastFailure", health.last_failure.unwrap_or(JsonValue::Null))])?;
    Ok(ExitCode::Success)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_foundation::core_error::ErrorCode;

    #[test]
    fn lead_agent_lead_removed_hint() {
        let context = GlobalContext {
            data_dir: std::path::PathBuf::new(),
            data_source: "test".into(),
            actor: None,
            project: None,
            json_output: false,
            platform: "linux".into(),
        };
        let error = agent(&["agent".into(), "lead".into()], &context, &mut Vec::new()).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(error.message.contains("project open"));
    }
}
