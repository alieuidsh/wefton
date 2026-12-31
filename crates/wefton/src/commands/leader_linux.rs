//! `leader` on Linux and Windows: one implementation over the same leadership
//! services; only the service composition differs per platform.
use crate::n01_commands::shared::{
    Flags, agents_of, canonical_actor_of, leadership_of, line, text, usage, with_services,
};
use std::io::Write;
use wefton_cli::cli_output::ExitCode;
use wefton_feature_ports::commands::GlobalContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// Whether the project holds no seat at all. A roster failure answers
/// false (seats may exist): the caller then keeps the old hint instead
/// of claiming there is nothing.
fn no_seat(agents: &dyn wefton_feature_ports::agents::AgentService, project: &str) -> bool {
    agents.roster(project).is_ok_and(|roster| roster.is_empty())
}

/// The acquire refusal when no leader agent exists names the exact bootstrap
/// command with the real project and actor in it.
fn no_agent_message(project: &str, actor: &str) -> String {
    let spawn = wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "spawn"])
        .flag_raw("name", "<name>")
        .flag("role", "leader")
        .arg("--seat")
        .flag("project", project)
        .flag("actor", actor);
    let acquire = wefton_foundation::next_command::PrintedCommand::wefton(&["leader", "acquire"])
        .flag_raw("agent", "<name>")
        .flag("project", project)
        .flag("actor", actor);
    format!(
        "no leader agent; create one (pick a name): {spawn}, then {acquire} / 沒有 leader agent；先建立一個（取個名字）：{spawn}，再執行 {acquire}"
    )
}

fn is_not_holder(error: &WeftonError) -> bool {
    error.details.get("reason") == Some(&JsonValue::String("not_lease_holder".into()))
}

/// No lease record exists, so there is no epoch to transfer from. Mirrors the
/// service refusal for a missing lease.
fn missing_lease() -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message:
            "no leader lease. Check wefton leader status --project <id> (reason: lease_missing)"
                .to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            JsonValue::String("lease_missing".to_string()),
        )]),
    }
}

#[rustfmt::skip]
pub(crate) fn leader(argv: &[String], context: &GlobalContext, out: &mut dyn Write) -> Result<ExitCode, WeftonError> {
    use wefton_agents::leadership::{self, LeaderState};
    use wefton_foundation::core_error::JsonNumber;
    let action = argv.get(1).map(String::as_str).ok_or_else(|| usage("leader requires status, acquire, renew, release or transfer"))?;
    if !matches!(action, "status" | "acquire" | "renew" | "release" | "transfer") { return Err(usage("unknown leader subcommand")); }
    let declared = if action == "release" { wefton_feature_ports::commands::flags::LEADER_RELEASE } else if action == "transfer" { wefton_feature_ports::commands::flags::LEADER_TRANSFER } else if action == "status" { wefton_feature_ports::commands::flags::LEADER_STATUS } else { wefton_feature_ports::commands::flags::LEADER_ACQUIRE };
    let flags = Flags::parse_declared(argv.get(2..).unwrap_or_default(), declared)?;
    if !flags.words.is_empty() { return Err(usage("unexpected leader argument")); }
    let project = flags.project_required(context)?;
    let ttl = match flags.value("ttl") {
        Some(value) => std::time::Duration::from_secs(value.parse::<u64>().ok().filter(|value| *value > 0).ok_or_else(|| usage("ttl must be positive"))?),
        None => std::time::Duration::from_millis(wefton_agents::lease_store::default_lease_ttl_ms()),
    };
    if action == "status" {
        crate::app_entry::keep_acting_leader(argv, context);
    }
    let output = with_services(context, Some(&project), |set, handles| {
        let (service, clock) = leadership_of(set)?;
        let now = clock.now();
        if action == "status" {
            let status = leadership::leader_status(&service, &project, now)?;
            let optional = |value: Option<String>| value.map_or(JsonValue::Null, JsonValue::String);
            let time = |value: Option<std::time::SystemTime>| optional(value.map(wefton_agents::lease_store::lease_time_text));
            return Ok(vec![("projectId", text(&project)), ("holderAgentId", optional(status.holder_agent_id)), ("holderActor", optional(status.holder_actor)),
                ("epoch", status.epoch.map_or(JsonValue::Null, |value| JsonValue::Number(JsonNumber::Unsigned(value)))),
                ("acquiredAt", time(status.acquired_at)), ("expiresAt", time(status.expires_at)),
                ("remainingSeconds", JsonValue::Number(JsonNumber::Unsigned(status.remaining_seconds))),
                ("state", text(match status.state { LeaderState::Live => "live", LeaderState::Expired => "expired", LeaderState::None => "none" }))]);
        }
        let actor = flags.actor(context)?;
        // One word for one thing: the guide's seat name counts as the actor.
        let actor = canonical_actor_of(handles, &actor, Some(&project));
        let operator = action == "release" && flags.has("force");
        let person = wefton_policy_rules::rbac::is_human_principal(&actor);
        let view = match action {
            "acquire" => {
                let reference = flags.value("agent").map(str::to_owned).or_else(|| wefton_policy_rules::rbac::agent_id_of(&actor));
                let id = match reference {
                    Some(reference) => agents_of(handles)?.resolve_agent_id(&reference, Some(&project))?,
                    None => {
                        let current =
                            leadership::current_leader_of(&service, &project, true, false, now)?;
                        match current {
                            Some(leader) => leader.leader_id,
                            // LIVE-GROK 12-25 G-3: without a seat there
                            // is no leader to acquire; name the bootstrap,
                            // not just --agent. Seats that exist keep
                            // the old hint (pass one with --agent).
                            None => {
                                let agents = agents_of(handles)?;
                                if no_seat(agents.as_ref(), &project) {
                                    return Err(usage(&no_agent_message(&project, &actor)));
                                }
                                return Err(usage("no leader agent; pass --agent"));
                            }
                        }
                    }
                };
                leadership::acquire_leadership(&service, &project, &id, &actor, ttl, now)?
            }
            "renew" => {
                let seat = match flags.value("agent") {
                    Some(reference) => Some(agents_of(handles)?.resolve_agent_id(reference, Some(&project))?),
                    None => None,
                };
                leadership::renew_leadership_for(&service, &project, seat.as_deref(), &actor, ttl, now).map_err(|mut error| {
                    if error.details.get("reason") == Some(&JsonValue::String("not_lease_holder".into()))
                        && let Some(JsonValue::String(holder)) = error.details.get("holderAgentId")
                    {
                        let mut words = vec!["leader".to_string(), "renew".to_string(), "--project".to_string(), project.clone(), "--agent".to_string(), holder.clone(), "--actor".to_string(), format!("agent:{holder}")];
                        if let Some(ttl) = flags.value("ttl") {
                            words.push("--ttl".to_string());
                            words.push(ttl.to_string());
                        }
                        words.extend(wefton_foundation::next_command::data_dir_args(&context.data_dir, &context.data_source));
                        let command = wefton_foundation::next_command::command(&words);
                        error.message.push_str(&format!("; renew as the holder: `{command}` / 請以持有者身分續約：`{command}`"));
                    }
                    error
                })?
            }
            "release" if operator => leadership::release_leadership_as_operator(&service, &project, &actor, now)?,
            "release" => leadership::release_leadership(&service, &project, &actor, now).map_err(
                |mut error| {
                    if person && is_not_holder(&error) {
                        error.message.push_str(" (pass --force to release as an operator / 以操作員身分釋放請加 --force)");
                    }
                    error
                },
            )?,
            "transfer" => {
                let reference = flags.value("to").map(str::to_owned).ok_or_else(|| usage("no target agent; pass --to"))?;
                let target = agents_of(handles)?.resolve_agent_id(&reference, Some(&project))?;
                let current = leadership::current_leader_of(&service, &project, false, true, now)?
                    .filter(|leader| leader.source == leadership::LeaderSource::Lease && leader.epoch.is_some())
                    .ok_or_else(missing_lease)?;
                if flags.has("force") {
                    let view = leadership::transfer_leadership_as_operator(&service, &project, &actor, &target, current.epoch.unwrap_or(0), now)?;
                    wefton_foundation::eprintln_clean!("{}", wefton_agents::lease_store::operator_transfer_note(&actor, &current.leader_id, &target));
                    view
                } else {
                    let request = wefton_agents::lease_store::TransferRequest { actor: actor.clone(), target_agent_id: target, expected_epoch: current.epoch.unwrap_or(0) };
                    leadership::transfer_leadership(&service, &project, &request, now).map_err(|mut error| {
                        if error.details.get("reason") == Some(&JsonValue::String("operator_required".into())) {
                            error.message.push_str(" (pass --force to transfer as an operator / 以操作員身分移交請加 --force)");
                        }
                        error
                    })?
                }
            }
            _ => unreachable!(),
        };
        if operator {
            wefton_foundation::eprintln_clean!("{}", wefton_agents::lease_store::operator_release_note(&actor, &view.leader_id));
        }
        if matches!(action, "acquire" | "renew" | "transfer") {
            let _ = wefton_feature_ports::compose::compose_dispatch::compose_auto_review::deliver_report_results(
                handles,
                &project,
            );
        }
        Ok(vec![("epoch", JsonValue::Number(JsonNumber::Unsigned(view.epoch))), ("leaderId", text(&view.leader_id)),
            ("expiresAt", text(&wefton_agents::lease_store::lease_time_text(view.expires_at)))])
    })?;
    line(out, output)?;
    Ok(ExitCode::Success)
}

#[cfg(test)]
mod tests {
    use super::no_agent_message;

    #[test]
    fn acquire_without_an_agent_names_the_bootstrap() {
        let message = no_agent_message("project_demo", "human:op");
        assert!(
            message.contains(
                "wefton agent spawn --name <name> --role leader --seat --project project_demo --actor human:op"
            ),
            "{message}"
        );
        assert!(
            message.contains(
                "wefton leader acquire --agent <name> --project project_demo --actor human:op"
            ),
            "{message}"
        );
        assert!(!message.is_ascii(), "the usage stays bilingual: {message}");
    }
}
