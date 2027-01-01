//! Who sends a new agent's first turn, settled before the agent is created.
use super::n01_agent::text_of;
use wefton_feature_ports::agents::AgentService;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

pub(super) struct Wanted<'a> {
    pub(super) from: Option<&'a str>,
    pub(super) request_id: Option<&'a str>,
    pub(super) actor: &'a str,
    pub(super) project: &'a str,
    /// The new agent is a leader and takes the lead before its first turn.
    pub(super) takes_lead: bool,
}

/// `Some` is a sender the ask must be given, so that it does not look again
/// after the leader lease has ended; `None` leaves the choice to the ask.
pub(super) fn settle(
    agents: &dyn AgentService,
    wanted: &Wanted<'_>,
) -> Result<Option<String>, WeftonError> {
    let project = wanted.project;
    if let Some(from) = wanted.from.map(str::trim).filter(|value| !value.is_empty()) {
        // An unknown reference resolves to itself, so look the agent up too.
        let id = agents.resolve_agent_id(from, Some(project))?;
        let record = agents.get_agent(&id).ok();
        if record
            .as_ref()
            .and_then(|value| text_of(value, "projectId"))
            .as_deref()
            != Some(project)
        {
            return Err(refusal(format!(
                "agent spawn sender {from} is not an agent of this project: pass --from <agentId> of one, or leave --from out; no agent was created / agent spawn 的寄件者 {from} 不是此專案的 agent：請以 --from 指定專案內的 agentId，或不要加 --from；尚未建立任何 agent"
            )));
        }
        if record
            .as_ref()
            .and_then(|value| text_of(value, "status"))
            .as_deref()
            == Some("RETIRED")
        {
            // An already queued first turn can still be replayed after
            // its sender retired. Spawn and ask verify the original claim.
            if let Some(request) = wanted.request_id
                && agents
                    .claimed_spawn(project, request, wanted.actor)?
                    .is_some()
            {
                return Ok(Some(id));
            }
            return Err(refusal(format!(
                "agent spawn sender {from} is retired. Choose a live --from seat or omit --from / 寄件者 {from} 已退役。請用 --from 指定在席代理或省略 --from"
            )));
        }
        return Ok(Some(id));
    }
    if let Some(actor_id) = wefton_policy_rules::rbac::agent_id_of(wanted.actor) {
        // One word for one thing: the guide's seat name counts as the actor.
        // Scoped to the project, like `canonical_actor`; unresolved falls back.
        let resolved = agents.resolve_agent_id(&actor_id, Some(project));
        let actor_id = resolved.unwrap_or(actor_id);
        let record = agents.get_agent(&actor_id).ok();
        let read = |key| record.as_ref().and_then(|value| text_of(value, key));
        if matches!(read("role").as_deref(), Some("leader" | "dispatcher"))
            && read("projectId").as_deref() == Some(project)
            && read("status").as_deref() != Some("RETIRED")
        {
            return Ok(None);
        }
        return Err(no_sender(project, wanted.actor));
    }
    if let Some(leader) = agents.current_leader(project)? {
        return Ok(Some(leader));
    }
    if wanted.takes_lead {
        return Ok(None);
    }
    // A person stays able to spawn after the lease ends: the project's leader
    // seat still sends.
    agents
        .list_agent_rows(project, None, Some("leader"), false)?
        .iter()
        .find(|row| text_of(row, "status").as_deref() != Some("RETIRED"))
        .and_then(|row| text_of(row, "id"))
        .map(Some)
        .ok_or_else(|| no_sender(project, wanted.actor))
}

/// The no-sender refusal names the exact bootstrap command with the real
/// project and actor in it.
pub(super) fn no_sender_message(project: &str, actor: &str) -> String {
    let seat = wefton_foundation::next_command::PrintedCommand::wefton(&["agent", "spawn"])
        .flag("role", "leader")
        .flag("project", project)
        .flag("actor", actor)
        .to_string();
    format!(
        "agent spawn has no sender: pass --from <agentId>, or seat a leader first: {seat} (spawning the first leader itself takes the lead; add --seat for no first turn), or elect a leader first (leader acquire, or project open takes the lead once a leader seat exists); no agent was created / agent spawn 沒有寄件者：請指定 --from <agentId>，或先讓一位 leader 就座：{seat}（自行建立首位 leader 會接手領導，不排首回合就加 --seat），或先選出 leader；尚未建立任何 agent"
    )
}

fn no_sender(project: &str, actor: &str) -> WeftonError {
    refusal(no_sender_message(project, actor))
}

fn refusal(message: String) -> WeftonError {
    WeftonError {
        code: ErrorCode::InvalidInput,
        message,
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String("ask_sender_unresolved".into()),
        )]
        .into(),
    }
}

#[cfg(test)]
mod tests {
    use super::no_sender_message;

    #[test]
    fn no_sender_names_the_exact_bootstrap_command() {
        let message = no_sender_message("project_demo", "human:op");
        assert!(
            message.contains(
                "wefton agent spawn --role leader --project project_demo --actor human:op"
            ),
            "{message}"
        );
        assert!(
            !message.is_ascii(),
            "the refusal stays bilingual: {message}"
        );
    }
}
