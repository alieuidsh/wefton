//! The one leadership question.
//!
//! `may_lead` is the only place that decides whether an actor speaks with a
//! project's top authority: the person who runs the program (`human:<name>`,
//! outside every sandbox) or the project's current leader agent. Every
//! human-or-leader gate in the workspace calls it; the only other beliefs of
//! a person are the short human-only list, allowlisted in the `lead_guard`
//! test: typing a password or second factor, pasting a secret, and trusting
//! a program neither wefton nor a vendor has checked (setup admission,
//! runtime community add, and the plugins inners that record it — the
//! project goes on with its other runtimes, so nothing waits for the leader
//! there). Release-list signing itself happens offline, outside this tree.
//!
//! Proof strength: `leader_id` must be the scope's LIVE lease holder
//! (`AgentService::current_leader`, which reads the live lease), resolved by
//! the caller in the same call. The process binding (a bound agent process
//! names only itself) is enforced where the actor string enters the program
//! (the CLI dispatch gate, covered by `identity_acceptance`), so comparing
//! the claimed actor with the live holder is as strong as before: a worker,
//! reviewer, dispatcher, former leader, or another project's leader never
//! matches, because the caller passes THIS scope's live holder.
//!
//! A bare `human:<name>` claim is shaped like the person; whether the
//! process may borrow the person's authority is decided where the process
//! environment can be read (the command entry, via
//! `wefton_cli::cli_context::outside_sandbox`): inside a sandbox or worker
//! mode, only a bound agent identity counts. This crate judges supplied
//! evidence and never reads the process environment itself (S2).

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

/// Verified facts for the one leadership question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeadProof<'a> {
    /// The claimed actor (`human:<name>` or `agent:<id>`).
    pub actor: &'a str,
    /// The scope's live leader agent id (live lease holder), if it has one now.
    /// `None` means no live leader is known: only a person passes.
    pub leader_id: Option<&'a str>,
}

/// Whether `actor` may act as the top authority of the scope: true for a
/// person-shaped actor and for the current leader agent (the live lease
/// holder); false for everybody else, for a former leader, and for the
/// leader of another project (the caller passes this scope's holder, so a
/// foreign id never matches). Person-shaped is shape only: the command entry
/// refuses a person inside a sandbox or worker mode before this is asked
/// (`wefton_cli::cli_context::outside_sandbox`), so a sandboxed process can
/// never borrow the person's authority through this question.
pub fn may_lead(proof: &LeadProof) -> bool {
    if crate::rbac::is_human_principal(proof.actor) {
        return true;
    }
    match crate::rbac::agent_id_of(proof.actor) {
        Some(id) => proof.leader_id == Some(id.as_str()),
        None => false,
    }
}

/// Whether `actor` may act as the top authority of a machine-global scope
/// (no single project): true for a person-shaped actor and for an agent
/// that holds a live leader lease in ANY of the given projects.
/// `leader_ids` must be live holders, resolved by the caller in the same
/// call. Person-shaped is shape only; the sandbox refusal lives at the
/// command entry, as for `may_lead`.
pub fn may_lead_any(actor: &str, leader_ids: &[String]) -> bool {
    if crate::rbac::is_human_principal(actor) {
        return true;
    }
    match crate::rbac::agent_id_of(actor) {
        Some(id) => leader_ids.iter().any(|leader| leader == &id),
        None => false,
    }
}

/// Recovery for the unreleased holder only. Authority itself always
/// comes from the live lease, never from this diagnostic.
pub fn expired_holder(
    fields: &std::collections::BTreeMap<String, JsonValue>,
    now: &str,
    actor: &str,
    project: &str,
    action: &str,
) -> Option<WeftonError> {
    let agent = crate::rbac::agent_id_of(actor)?;
    let text = |key: &str| match fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.as_str()),
        _ => None,
    };
    (fields.get("released") != Some(&JsonValue::Bool(true))
        && text("holderId").or_else(|| text("leaderId")) == Some(agent.as_str())
        && text("expiresAt")? <= now)
        .then(|| lease_expired(action, Some(project), actor))
}

/// Refusal for a former holder whose lease ran out: renew it, or act as the
/// person. The holder itself may renew (`wefton leader renew`, owned by the
/// lease flow); a holder whose lease was released or taken gets
/// `leader_required` instead, never this reason.
pub fn lease_expired(action: &str, project: Option<&str>, actor: &str) -> WeftonError {
    let scope = project.map_or(String::new(), |id| format!(" in project {id}"));
    let mut renew = wefton_foundation::next_command::PrintedCommand::wefton(&["leader", "renew"])
        .flag("agent", actor.strip_prefix("agent:").unwrap_or(actor))
        .flag("actor", actor);
    if let Some(id) = project {
        renew = renew.flag("project", id);
    }
    let message = format!(
        "{action}{scope} needs the project leader with a live lease; the lease for {actor} has expired: renew it with `{renew}` (the holder itself may renew), or act as the person who runs the program / {action}{scope} 需要持有有效租約的專案負責人；{actor} 的租約已到期：請以 `{renew}` 續約（持有者可自行續約），或以執行程式的人員身分操作"
    );
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("leader_lease_expired".to_string()),
    );
    details.insert("action".to_string(), JsonValue::String(action.to_string()));
    details.insert("actor".to_string(), JsonValue::String(actor.to_string()));
    if let Some(id) = project {
        details.insert("projectId".to_string(), JsonValue::String(id.to_string()));
    }
    let held = wefton_foundation::redact::held_value_registry();
    wefton_foundation::core_error::wefton_error(ErrorCode::Forbidden, &message, &details, &held)
}

/// How to ask the leader (`wefton message send`), in English and Traditional
/// Chinese like the neighbouring refusals. Shared by the refusals so the
/// ask path reads the same everywhere it names a leader.
pub fn ask_leader_hint(leader_id: Option<&str>, project: Option<&str>) -> String {
    match leader_id {
        Some(id) => {
            let message = |text: &str, actor: &str| {
                let command = wefton_foundation::next_command::PrintedCommand::wefton(&["message", "send"])
                    .arg(id)
                    .raw(text)
                    .flag_raw("actor", actor);
                match project {
                    Some(project) => command.flag("project", project),
                    None => command,
                }
            };
            let ask = message("<text>", "<your actor>");
            let ask_zh = message("<文字>", "<你的身分>");
            format!(
                "the leader is agent:{id}; ask with `{ask}` / 負責人是 agent:{id}；請用 `{ask_zh}` 提出"
            )
        }
        None => "ask the project leader with `wefton message send <leader-id> <text> --actor <your actor>`; if the project has no leader yet, a person must run `wefton leader acquire --agent <id> --actor human:<name>` first / 請用 `wefton message send <負責人> <文字> --actor <你的身分>` 向專案負責人提出；若專案尚無負責人，請先由本人執行 `wefton leader acquire --agent <id> --actor human:<名稱>`"
            .to_string(),
    }
}

/// Refusal for an actor that is not the top authority of the scope. Names who
/// the leader is and how to ask (`wefton message send`), in English and
/// Traditional Chinese like the neighbouring refusals.
pub fn leader_required(
    action: &str,
    project: Option<&str>,
    leader_id: Option<&str>,
) -> WeftonError {
    let ask = ask_leader_hint(leader_id, project);
    let scope = project.map_or(String::new(), |id| format!(" in project {id}"));
    let message = format!("{action}{scope} needs the project leader; {ask}");
    let mut details = std::collections::BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("leader_required".to_string()),
    );
    details.insert("action".to_string(), JsonValue::String(action.to_string()));
    details.insert(
        "leaderId".to_string(),
        leader_id.map_or(JsonValue::Null, |id| JsonValue::String(id.to_string())),
    );
    if let Some(id) = project {
        details.insert("projectId".to_string(), JsonValue::String(id.to_string()));
    }
    let held = wefton_foundation::redact::held_value_registry();
    wefton_foundation::core_error::wefton_error(ErrorCode::Forbidden, &message, &details, &held)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn may_lead_person_arm_is_shape_only() {
        // The person arm is human-shaped, whatever the holder: the sandbox
        // refusal lives at the command entry
        // (`wefton_cli::cli_context::outside_sandbox`), which a bare unit
        // test never reaches, so the person always passes here.
        assert!(may_lead(&LeadProof {
            actor: "human:op",
            leader_id: None
        }));
        assert!(!may_lead(&LeadProof {
            actor: "agent:w",
            leader_id: None
        }));
        assert!(!may_lead(&LeadProof {
            actor: "agent:w",
            leader_id: Some("l")
        }));
        assert!(may_lead(&LeadProof {
            actor: "agent:l",
            leader_id: Some("l")
        }));
        assert!(!may_lead(&LeadProof {
            actor: "human:",
            leader_id: None
        }));
    }

    #[test]
    fn ask_path_names_the_holder_and_the_send_command() {
        let hint = ask_leader_hint(Some("lead-1"), Some("proj-1"));
        assert!(hint.contains("--project proj-1"), "{hint}");
        assert!(hint.contains("agent:lead-1"), "names the holder: {hint}");
        assert!(
            hint.contains("wefton message send lead-1"),
            "names the ask path: {hint}"
        );
        let lonely = ask_leader_hint(None, None);
        assert!(
            lonely.contains("leader acquire"),
            "without a holder names the person path: {lonely}"
        );
    }
}
