use std::io::Write;

use wefton_cli::cli_output::ExitCode;
use wefton_execution_ports::process::GitRunPort;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_review::review_verify_cli::{VerifyRequest, verify_exact_tip_display};

#[cfg(target_os = "linux")]
use crate::n01_commands::imp::{inputs_of, io_failure, with_services};
#[cfg(windows)]
use crate::n01_commands::review_support::io_failure;
use crate::n01_commands::review_support::{Flags, canonical_actor_of, usage};

fn task_independence(row: &wefton_state_ports::store::StoredRecord) -> Option<String> {
    match row.fields.get("independence") {
        Some(JsonValue::String(kind)) => Some(kind.clone()),
        _ => None,
    }
}

/// Read the task once for the verdict's attribution and next step.
fn verify_guidance(
    state: &dyn wefton_state_ports::store::StatePorts,
    request: &VerifyRequest,
    display: &wefton_review::review_verify_cli::ExactTipDisplay,
    context: &GlobalContext,
) -> Result<(Vec<String>, Option<String>), WeftonError> {
    let Some(project) = request.project_id.as_deref() else {
        return Ok((Vec::new(), None));
    };
    let store = state.project_store(project)?;
    let Some(row) = store
        .get("tasks", &request.task_id)
        .map_err(|e| wefton_messages::reader::read_error("tasks", e))?
    else {
        return Ok((Vec::new(), None));
    };
    let label = crate::next_commands::verify_state_label(
        &display.failed_tip,
        &display.freshness.tip,
        display.freshness.state(),
    );
    let lines = instructions(state, context, request, &label, project, store, &row)?;
    Ok((lines, task_independence(&row)))
}

fn instructions(
    state: &dyn wefton_state_ports::store::StatePorts,
    context: &GlobalContext,
    request: &VerifyRequest,
    label: &str,
    project: &str,
    store: &dyn wefton_state_ports::store::StorePort,
    row: &wefton_state_ports::store::StoredRecord,
) -> Result<Vec<String>, WeftonError> {
    use wefton_feature_ports::task_wait::{ReviewWait, review_statement};
    let task = &request.task_id;
    let actor = (request.actor != "system:wefton").then_some(request.actor.as_str());
    if label == "unverifiable"
        && matches!(row.fields.get("state"), Some(JsonValue::String(value)) if matches!(value.as_str(), "READY" | "PENDING" | "ASSIGNED" | "IN_PROGRESS"))
    {
        let show = wefton_feature_ports::task_wait::show_command(task, project, actor);
        return Ok(vec![format!(
            "next: {}",
            crate::next_commands::command_at_data_dir(
                show,
                &context.data_dir,
                &context.data_source,
            )
        )]);
    }
    if row.fields.get("state") == Some(&JsonValue::String("REPORTED".into())) {
        if let Some(JsonValue::String(request_id)) = row.fields.get("reviewRequestMessageId") {
            let mut items = crate::leader_queue::request_lines(
                state.store(),
                store,
                project,
                wefton_feature_ports::request::Selection::Task(task),
                None,
                actor,
                &context.data_dir,
                |_, _| {},
            )?;
            crate::leader_queue::at_data_dir(&mut items, &context.data_dir, &context.data_source);
            if let Some(item) = items.into_iter().find(|item| item.item_id == *request_id) {
                let mut lines = vec![item.text.lines().next().unwrap_or_default().to_owned()];
                if let Some(next) = item.next {
                    lines.push(format!("next: {next}"));
                }
                return Ok(lines);
            }
        }
        let situation =
            crate::leader_queue::observed_review(store, project, row, &context.data_dir)?;
        // The runner may still be waiting to pick up the original request.
        // A missing verdict then does not call for another assignment.
        if let ReviewWait::Awaiting { request, .. } = &situation
            && !request.is_empty()
        {
            let command = crate::next_commands::command_at_data_dir(
                crate::leader_queue::runner_status_command(project, actor),
                &context.data_dir,
                &context.data_source,
            );
            return Ok(vec![
                "Review assigned, no verdict yet / 已指派審查，尚無結果".into(),
                format!("next: {command}"),
            ]);
        }
        if matches!(
            situation,
            ReviewWait::InProgress { .. }
                | ReviewWait::NotRunning { .. }
                | ReviewWait::Interrupted { .. }
                | ReviewWait::RunFailed { .. }
        ) {
            let (text, command) =
                review_statement(&situation, task, Some(row), project, actor, &|| None);
            let reason = text
                .split_once(". Next:")
                .map_or(text.as_str(), |(reason, _)| reason);
            let mut lines = vec![wefton_contracts::outside_text::Screen::line(reason)];
            if let Some(command) = command.filter(|cmd| !cmd.is_empty()) {
                let command = crate::next_commands::command_at_data_dir(
                    command,
                    &context.data_dir,
                    &context.data_source,
                );
                lines.push(format!("next: {command}"));
            }
            return Ok(lines);
        }
    }
    Ok(crate::next_commands::verify_next_lines(
        state,
        Some(project),
        row,
        &request.actor,
        label,
        &context.data_dir,
        &context.data_source,
    ))
}

pub(super) fn run(
    flags: &Flags,
    context: &GlobalContext,
    out: &mut dyn Write,
    _git: Option<&dyn GitRunPort>,
) -> Result<ExitCode, WeftonError> {
    let task = flags
        .value("task")
        .filter(|_| flags.words.is_empty())
        .ok_or_else(|| {
            usage("review verify requires --task <id> / review verify 需要 --task <id>")
        })?;
    let actor = if flags.value("actor").is_some() || context.actor.is_some() {
        let actor = flags.actor(context)?;
        if matches!(
            wefton_policy_rules::rbac::parse_principal(&actor),
            wefton_policy_rules::rbac::Principal::Invalid
        ) {
            return Err(usage("Invalid review actor / 審查操作者無效"));
        }
        actor
    } else {
        "system:wefton".into()
    };
    // A1: verify attribution reads the same binding verdict as the
    // review/integrate resolver: an agent-bound process verifies under its
    // own canonical actor (or not at all), never as another actor.
    match crate::context_command::check_bound_actor(
        &actor,
        &crate::context_command::agent_binding(),
    ) {
        crate::context_command::BoundActor::Allowed => {}
        crate::context_command::BoundActor::Forbidden => {
            return Err(WeftonError {
                code: ErrorCode::Forbidden,
                message: "review actor is forbidden for this agent-bound caller / 此代理繫結呼叫者不得使用該審查操作者"
                    .into(),
                details: [(
                    "reason".into(),
                    JsonValue::String("review_actor_forbidden".into()),
                )]
                .into_iter()
                .collect(),
            });
        }
        crate::context_command::BoundActor::InvalidBinding(detail) => {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: format!("review agent binding is refused: {detail} / 審查代理繫結無效"),
                details: [(
                    "reason".into(),
                    JsonValue::String("review_agent_binding_invalid".into()),
                )]
                .into_iter()
                .collect(),
            });
        }
    }
    let request = VerifyRequest {
        task_id: task.into(),
        project_id: flags
            .value("project")
            .map(str::to_owned)
            .or_else(|| context.project.clone()),
        actor,
    };
    #[cfg(target_os = "linux")]
    let (result, next_lines, independence) = with_services(context, None, |set, handles| {
        // One word for one thing: the guide's seat name counts as the actor.
        let mut request = request.clone();
        request.actor = canonical_actor_of(handles, &request.actor, request.project_id.as_deref());
        let request = request;
        let (state, execution) = inputs_of(set)?;
        let display = verify_exact_tip_display(
            state.state.as_ref(),
            _git.unwrap_or(execution.git_run.as_ref()),
            &request,
        )?;
        super::print_unrun_checks(
            state.state.as_ref(),
            request.project_id.as_deref(),
            task,
            Some(&request.actor),
        );
        let (lines, independence) =
            verify_guidance(state.state.as_ref(), &request, &display, context)?;
        Ok::<_, WeftonError>((display, lines, independence))
    })?;
    #[cfg(windows)]
    let (result, next_lines, independence) = {
        use std::sync::Arc;
        use wefton_feature_ports::compose::{
            ServiceGraphProfile, service_graph_with_profile, service_handles,
        };
        if request.actor == "system:wefton" {
            return Err(crate::context_defaults::missing_actor());
        }
        if context.data_dir.as_os_str().is_empty() {
            return Err(crate::context_defaults::missing_data_dir());
        }
        let graph = service_graph_with_profile(1, ServiceGraphProfile::N01)?;
        let handles = Arc::new(service_handles(&graph));
        // One word for one thing: the guide's seat name counts as the actor.
        let mut request = request;
        request.actor = canonical_actor_of(&handles, &request.actor, request.project_id.as_deref());
        let request = request;
        let (state, _) = crate::app_entry::state_inputs::state_inputs(context, &handles)?;
        let candidate_git = wefton_review::review_copy::archive_copy::WindowsReviewGit::new(
            state.state.clone(),
            request.project_id.clone().unwrap_or_default(),
            request.task_id.clone(),
        );
        let display = verify_exact_tip_display(state.state.as_ref(), &candidate_git, &request)?;
        super::print_unrun_checks(
            state.state.as_ref(),
            request.project_id.as_deref(),
            task,
            Some(&request.actor),
        );
        let (lines, independence) =
            verify_guidance(state.state.as_ref(), &request, &display, context)?;
        (display, lines, independence)
    };
    let wefton_review::review_verify_cli::ExactTipDisplay {
        freshness: result,
        failed_tip: fail,
        promotion_hold,
    } = result;
    let state = crate::next_commands::verify_state_label(&fail, &result.tip, result.state());
    let mut fields: std::collections::BTreeMap<String, JsonValue> = [
        ("state".into(), JsonValue::String(state.clone())),
        (
            "reviewed".into(),
            fail.clone()
                .or(result.reviewed)
                .map_or(JsonValue::Null, JsonValue::String),
        ),
        (
            "tip".into(),
            result.tip.map_or(JsonValue::Null, JsonValue::String),
        ),
    ]
    .into();
    if fail.is_some() {
        fields.insert("verdict".into(), JsonValue::String("FAIL".into()));
    }
    // The verdict says whose vendor reviewed: a same-vendor review is
    // not independent of that vendor.
    if let Some(kind) = &independence {
        fields.insert("independence".into(), JsonValue::String(kind.clone()));
        if kind == "same_vendor" {
            wefton_foundation::eprintln_clean!("{}", super::SAME_VENDOR_NOTE);
        }
    }
    if let Some(message) = promotion_hold {
        fields.insert("promotionHold".into(), JsonValue::String(message));
    }
    if let [reason] = next_lines.as_slice()
        && !reason.starts_with("next:")
    {
        fields.insert("reviewWait".into(), JsonValue::String(reason.clone()));
    }
    if let [reason, next] = next_lines.as_slice()
        && !reason.starts_with("next:")
        && let Some(command) = next.strip_prefix("next: ")
    {
        fields.insert("reviewWait".into(), JsonValue::String(reason.clone()));
        fields.insert("next".into(), JsonValue::String(command.into()));
    }
    let json = JsonValue::Object(fields);
    writeln!(
        out,
        "{}",
        wefton_contracts::outside_text::Screen::json(
            &wefton_storage::st_audit_log::canonical_json(&json)
        )
    )
    .map_err(io_failure)?;
    out.flush().map_err(io_failure)?;
    let next_lines: Vec<_> = next_lines
        .into_iter()
        .map(wefton_contracts::outside_text::Screen::line)
        .collect();
    crate::next_commands::emit_gated(context.json_output || flags.has_json(), false, &next_lines);
    Ok(match state.as_str() {
        "fresh" => ExitCode::Success,
        "stale" => ExitCode::NotBuilt,
        _ => ExitCode::RuntimeFailure,
    })
}
