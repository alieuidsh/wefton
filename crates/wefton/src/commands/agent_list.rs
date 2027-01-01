use crate::n01_commands::shared::{Flags, failure, inputs_of, io_failure, usage};
use std::io::Write;
use wefton_cli::cli_output::{ExitCode, Language};
use wefton_cli::ui_text::lang;
use wefton_feature_ports::{agents::AgentService, commands::GlobalContext};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_policy_rules::lead::{LeadProof, may_lead};
use wefton_policy_rules::rbac::agent_id_of;
use wefton_state_ports::store::StatePorts;

pub(super) fn run(
    args: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let flags = Flags::parse_declared(args, wefton_feature_ports::commands::flags::AGENT_LIST)?;
    if !flags.words.is_empty() {
        return Err(usage(
            "usage: wefton agent list [--project <id>] [--json] / 用法：wefton agent list",
        ));
    }
    let project = flags.project_required(context)?;
    let actor = flags.value("actor").or(context.actor.as_deref());
    let read =
        |set: &wefton_cli::compose::ServiceSet,
         handles: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>| {
            let (state, execution) = inputs_of(set)?;
            let _global_reads = state.state.store().hold_read_connection();
            if let Some(actor) = actor
                && !permitted(state.state.as_ref(), handles.as_ref(), &project, actor)?
            {
                return Err(failure(
                    ErrorCode::Forbidden,
                    "Only people, the current project leader and the project's dispatcher can list seats / 僅人員、現任專案領導者與該專案派工員可以列出席位",
                    "agent_list_forbidden",
                ));
            }
            let seats = wefton_sessions::session_command::seat_roster::read(
                state.state.as_ref(),
                handles,
                &project,
                &execution.platform_scope.os,
            )?;
            let questions = idle_questions(state.state.as_ref(), &project, actor, context)?;
            Ok((seats, questions))
        };
    #[cfg(target_os = "linux")]
    let (seats, questions) =
        crate::n01_session_command::with_services_no_bootstrap(context, Some(&project), read)?;
    #[cfg(windows)]
    let (seats, questions) = crate::win_check::win_with_services_inner(
        context,
        Some(&project),
        false,
        || Ok(crate::app_entry::n01_compose::windows_factories()),
        read,
    )?;
    let question = |seat: &wefton_sessions::session_command::seat_roster::Seat| {
        // `busy` now covers owned open work too, which is exactly when a
        // question waits; only a running turn means the worker is active.
        if seat.status == "IDLE" && seat.turn.is_none() {
            questions.as_ref()?.get(&seat.id)
        } else {
            None
        }
    };
    if context.json_output || flags.has("json") {
        let agents: Vec<_> = seats
            .iter()
            .map(|seat| {
                let mut row = seat.json();
                if let Some((task, command)) = question(seat) {
                    row["task"] = task.as_str().into();
                    row["question"] = command.as_str().into();
                }
                row
            })
            .collect();
        let mut answer = serde_json::json!({"project": project, "agents": agents});
        if questions.is_none() {
            answer["warning"] = QUESTION_LIMIT.into();
        }
        writeln!(out, "{answer}").map_err(io_failure)?;
    } else if seats.is_empty() {
        writeln!(out, "No seats in this project / 此專案沒有席位").map_err(io_failure)?;
    } else {
        let chinese = lang() == Language::ZhTw;
        let local = |value: &str| {
            let (en, zh) = value.split_once(" / ").unwrap_or((value, value));
            (if chinese { zh } else { en }).replace(char::is_control, " ")
        };
        if questions.is_none() {
            writeln!(out, "{}", local(QUESTION_LIMIT)).map_err(io_failure)?;
        }
        for mut seat in seats {
            let reply = question(&seat);
            if let Some((task, _)) = reply {
                seat.task = Some(task.clone());
            }
            write!(out, "{}", seat.line()).map_err(io_failure)?;
            for detail in seat
                .refusal
                .iter()
                .flat_map(|r| {
                    [Some(r.message.as_str()), r.repair.as_deref()]
                        .into_iter()
                        .flatten()
                })
                .chain(seat.not_checked.as_deref())
            {
                write!(out, " | {}", local(detail)).map_err(io_failure)?;
            }
            if let Some((_, command)) = reply {
                let label = if chinese {
                    "待領導者回答"
                } else {
                    "leader question"
                };
                write!(out, " | {label}\n{command}").map_err(io_failure)?;
            }
            writeln!(out).map_err(io_failure)?;
        }
    }
    Ok(ExitCode::Success)
}

const QUESTION_LIMIT: &str = "Too many tasks to check for questions / 任務過多，無法檢查提問";
type Questions = std::collections::BTreeMap<String, (String, String)>;

// The runner frees a seat when its turn ends. Its question stays on the
// owning task until answered. Show one actionable question per idle seat.
fn idle_questions(
    state: &dyn StatePorts,
    project: &str,
    actor: Option<&str>,
    context: &GlobalContext,
) -> Result<Option<Questions>, WeftonError> {
    use wefton_feature_ports::task_wait::{answer_command, stored_blocker_text};
    use wefton_state_ports::reminders::text;
    use wefton_state_ports::store::Bounded;
    let store = state.project_store(project)?;
    let blocked = |row: &wefton_state_ports::store::StoredRecord| {
        text(&row.fields, "projectId") == Some(project)
            && matches!(text(&row.fields, "state"), Some("ASSIGNED" | "IN_PROGRESS"))
            && row.fields.get("blocked") == Some(&JsonValue::Bool(true))
    };
    let Bounded::Complete(mut rows) = store.list_bounded("tasks", &blocked, 1024, 100_000)? else {
        return Ok(None);
    };
    rows.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    let mut questions = std::collections::BTreeMap::new();
    for row in rows {
        if let Some(worker) = text(&row.fields, "assignee").filter(|id| !id.is_empty())
            && !questions.contains_key(worker)
            && stored_blocker_text(&row).is_some_and(|text| !text.trim().is_empty())
        {
            let command = answer_command(project, &row.id, worker, actor);
            let command = crate::next_commands::command_at_data_dir(
                command,
                &context.data_dir,
                &context.data_source,
            );
            questions.insert(worker.to_owned(), (row.id, command));
        }
    }
    Ok(Some(questions))
}

fn permitted(
    state: &dyn StatePorts,
    agents: &dyn AgentService,
    project: &str,
    actor: &str,
) -> Result<bool, WeftonError> {
    if may_lead(&LeadProof {
        actor,
        leader_id: None,
    }) {
        return Ok(true);
    }
    let Some(id) = agent_id_of(actor) else {
        return Ok(false);
    };
    let Some(agent) = state
        .project_store(project)?
        .snapshot_record("agents", &id)?
    else {
        return Ok(false);
    };
    let text = |key| match agent.fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    };
    if text("projectId") != Some(project) || text("status") == Some("RETIRED") {
        return Ok(false);
    }
    match text("role") {
        Some("leader") => {
            let leader = agents.current_leader(project)?;
            Ok(may_lead(&LeadProof {
                actor,
                leader_id: leader.as_deref(),
            }))
        }
        Some("dispatcher") => Ok(true),
        _ => Ok(false),
    }
}
