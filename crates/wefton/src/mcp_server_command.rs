//! `mcp-server`: propose a third-party tool server, approve or deny it, and
//! see the state. Nothing here starts a server.

use crate::n01_commands::shared::{io_failure, not_found_refusal, with_services};
use std::io::Write;
use wefton_cli::cli_output::{ExitCode, Language};
use wefton_cli::mcp_intake_cli::{McpCommand, emit_mcp_output, parse_mcp_command};
use wefton_feature_ports::commands::GlobalContext;
use wefton_feature_ports::compose::ServiceHandles;
use wefton_feature_ports::intake::{
    IntakeKind, IntakeProposal, IntakeService as _, IntakeState, McpServerProposal,
};
use wefton_feature_ports::projects::ProjectService as _;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn forbidden(reason: &str, en: &str, zh: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message: format!("{en} / {zh}"),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}

/// The agent this process works for, when it is not a person's own shell.
fn agent_of_this_process() -> Option<String> {
    let env = crate::context_command::captured_env();
    ["WEFTON_AGENT_ID", "WEFTON_AGENT"]
        .iter()
        .find_map(|key| env.get(*key).cloned())
        .or_else(|| {
            env.get("WEFTON_PRINCIPAL")
                .and_then(|id| id.strip_prefix("agent:"))
                .map(str::to_owned)
        })
}

/// An agent's process acts only as that agent, never as a person or another.
fn check_identity(principal: &str) -> Result<(), WeftonError> {
    match agent_of_this_process() {
        Some(agent)
            if principal != format!("agent:{}", agent.trim_start_matches("agent:")).as_str() =>
        {
            Err(forbidden(
                "actor_not_own",
                "an agent can act only as itself",
                "代理只能以自己的身分操作",
            ))
        }
        _ => Ok(()),
    }
}

/// `--project` takes the id or the name.
fn project_id(handles: &ServiceHandles, reference: &str) -> Result<String, WeftonError> {
    let projects = handles.projects()?;
    Ok(
        crate::session_mcp::select_mcp_project(&projects, Some(reference))?
            .unwrap_or(reference)
            .to_owned(),
    )
}

/// Seeing the list needs no name, but a launched agent that does not lead the
/// project gets nothing, as for proposing.
fn check_list_reader(handles: &ServiceHandles, project: &str) -> Result<(), WeftonError> {
    let Some(agent) = agent_of_this_process() else {
        return Ok(());
    };
    let leader =
        crate::n01_commands::review_support::agents_of(handles)?.current_leader(project)?;
    if leader.as_deref() == Some(agent.trim_start_matches("agent:")) {
        return Ok(());
    }
    Err(forbidden(
        "not_leader",
        "only a person or the leader sees proposed servers",
        "只有本人或負責人可以查看提案的伺服器",
    ))
}

pub(crate) fn mcp_server(
    argv: &[String],
    context: &GlobalContext,
    out: &mut dyn Write,
) -> Result<ExitCode, WeftonError> {
    let command = parse_mcp_command(argv.get(1..).unwrap_or_default())?;
    // Deciding or revoking a tool server as a person needs the one
    // person question at the entry: the service below judges the
    // actor's shape, so a made-up `human:<name>` over MCP would
    // otherwise approve a server. The leader arm is unchanged.
    let principal = match &command {
        McpCommand::Decide(args) => Some(args.principal.as_str()),
        McpCommand::Revoke(args) => Some(args.principal.as_str()),
        _ => None,
    };
    if let Some(principal) = principal
        && wefton_policy_rules::rbac::is_human_principal(principal)
        && wefton_cli::person::admit_person(Some(principal), context.data_source == "worker-cli")
            .is_err()
    {
        return Err(forbidden(
            "mcp_server_person_only",
            "only a person on the host decides a tool server as human:<name>",
            "只有主機上的人員能以 human:<名稱> 決定工具伺服器",
        ));
    }
    let json = argv.iter().any(|arg| arg == "--json");
    let (confirmation, record) = with_services(context, None, |_, handles| run(handles, command))
        .map_err(not_found_refusal)?;
    emit_mcp_output(
        confirmation.filter(|_| !json),
        &record,
        &wefton_foundation::redact::held_value_registry(),
        out,
    )?;
    out.flush().map_err(io_failure)?;
    Ok(ExitCode::Success)
}

fn say(lang: Language, en: &'static str, zh: &'static str) -> Option<&'static str> {
    Some(match lang {
        Language::ZhTw => zh,
        _ => en,
    })
}

fn run(
    handles: &ServiceHandles,
    command: McpCommand,
) -> Result<(Option<&'static str>, JsonValue), WeftonError> {
    let kind = IntakeKind::McpServer;
    match command {
        McpCommand::Propose(args) => {
            check_identity(&args.actor)?;
            let project = project_id(handles, &args.project)?;
            let record = handles.propose(
                &project,
                &args.actor,
                &IntakeProposal::McpServer(McpServerProposal {
                    name: args.name,
                    purpose: args.purpose,
                    transport: args.transport,
                    command: args.command,
                    args: args.args,
                    url: args.url,
                    env_names: args.env_names,
                    tools: args.tools,
                    network: args.network,
                    project: args.project_access,
                }),
            )?;
            Ok((
                say(
                    args.lang,
                    "Proposed; not approved yet.",
                    "已提案，尚未核准。",
                ),
                record,
            ))
        }
        McpCommand::Decide(args) => {
            check_identity(&args.principal)?;
            let approved = args.decision == IntakeState::Approved;
            let record = handles.decide(
                kind,
                &args.id,
                &args.principal,
                args.decision,
                args.rationale.as_deref(),
            )?;
            let line = if approved {
                say(args.lang, "Approved.", "已核准。")
            } else {
                say(args.lang, "Denied.", "已拒絕。")
            };
            Ok((line, record))
        }
        McpCommand::Revoke(args) => {
            check_identity(&args.principal)?;
            let record =
                handles.revoke(kind, &args.id, &args.principal, args.rationale.as_deref())?;
            Ok((say(args.lang, "Revoked.", "已撤銷。"), record))
        }
        McpCommand::Replay(args) => {
            check_identity(&args.actor)?;
            let project = project_id(handles, &args.project)?;
            let record = handles.replay(kind, &project, &args.actor)?;
            Ok((None, record))
        }
        McpCommand::List(args) => {
            let project = project_id(handles, &args.project)?;
            check_list_reader(handles, &project)?;
            Ok((None, handles.list(kind, &project)?))
        }
    }
}
