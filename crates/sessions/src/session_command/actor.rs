use wefton_feature_ports::agents::AgentService;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_policy_rules::rbac::{Principal, parse_principal};

fn forbidden() -> WeftonError {
    WeftonError {
        code: ErrorCode::Forbidden,
        message: "actor is not authorized".into(),
        details: Default::default(),
    }
}

/// One word for one thing: an `agent:<name>` actor names the same seat the
/// guide seated under that name, so it resolves to `agent:<id>` before the
/// check judges it. Scoped to the project; unresolved passes through, and
/// the rule below then refuses exactly as before.
pub(super) fn canonical_actor(agents: &dyn AgentService, project: &str, actor: &str) -> String {
    match parse_principal(actor) {
        Principal::Agent(reference) => {
            let Ok(resolved) = agents.resolve_agent_id(&reference, Some(project)) else {
                return actor.to_owned();
            };
            if resolved == reference {
                return actor.to_owned();
            }
            // A different id counts only when that agent's recorded seat
            // name is the reference: a resolve that maps every word to a
            // live seat must not turn an unknown identity into that seat.
            let named = matches!(
                agents.get_agent(&resolved),
                Ok(JsonValue::Object(record))
                    if matches!(record.get("name"), Some(JsonValue::String(name)) if name.eq_ignore_ascii_case(&reference))
            );
            if named {
                format!("agent:{resolved}")
            } else {
                actor.to_owned()
            }
        }
        _ => actor.to_owned(),
    }
}

// A seat can change between name resolution and admission. Check the name
// against the same row that proves project membership and live status.
fn actor_row(agents: &dyn AgentService, actor: &str, id: &str) -> Result<JsonValue, WeftonError> {
    let Principal::Agent(reference) = parse_principal(actor) else {
        return Err(forbidden());
    };
    let row = agents.get_agent(id)?;
    if reference != id {
        let JsonValue::Object(record) = &row else {
            return Err(forbidden());
        };
        if !matches!(record.get("name"), Some(JsonValue::String(name)) if name.to_lowercase() == reference.to_lowercase())
        {
            return Err(forbidden());
        }
    }
    Ok(row)
}

pub(super) fn validated_actor(
    agents: &dyn AgentService,
    project: &str,
    actor: &str,
) -> Result<String, WeftonError> {
    let resolved = canonical_actor(agents, project, actor);
    validate_with(project, &resolved, |id| actor_row(agents, actor, id))?;
    Ok(resolved)
}

pub(super) fn validate(
    agents: &dyn AgentService,
    project: &str,
    actor: &str,
) -> Result<(), WeftonError> {
    validated_actor(agents, project, actor).map(drop)
}

pub(super) fn validate_cancel(
    agents: &dyn AgentService,
    project: &str,
    admission_actor: &str,
    caller: Option<&str>,
) -> Result<(), WeftonError> {
    let holder = agents.current_leader(project).ok().flatten();
    let admission_actor = canonical_actor(agents, project, admission_actor);
    let resolved = caller.map(|caller| canonical_actor(agents, project, caller));
    validate_cancel_with(
        project,
        &admission_actor,
        resolved.as_deref(),
        holder.as_deref(),
        |id| actor_row(agents, caller.ok_or_else(forbidden)?, id),
    )
}

fn validate_cancel_with(
    project: &str,
    admission_actor: &str,
    caller: Option<&str>,
    holder: Option<&str>,
    get: impl FnOnce(&str) -> Result<JsonValue, WeftonError>,
) -> Result<(), WeftonError> {
    let refuse = || WeftonError {
        code: ErrorCode::Forbidden,
        message: "cancellation caller is not authorized".into(),
        details: [(
            "reason".into(),
            JsonValue::String("turn_cancel_caller_forbidden".into()),
        )]
        .into_iter()
        .collect(),
    };
    let caller = caller.ok_or_else(refuse)?;
    // The admitted actor cancels its own turn; anybody else needs the top
    // authority: a person, or the agent that holds this project's live lease.
    // Judge before the membership lookup, so a refused caller learns nothing
    // from the agent rows.
    let top = wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
        actor: caller,
        leader_id: holder,
    });
    if caller != admission_actor && !top {
        return Err(refuse());
    }
    validate_with(project, caller, get).map_err(|_| refuse())?;
    Ok(())
}

fn validate_with(
    project: &str,
    actor: &str,
    get: impl FnOnce(&str) -> Result<JsonValue, WeftonError>,
) -> Result<(), WeftonError> {
    // The sandbox refusal for a person lives at the command entry (which
    // can read the process environment): by the time the actor reaches
    // this service check, only shape is judged. A malformed principal
    // never passes.
    match parse_principal(actor) {
        Principal::Human(_) => Ok(()),
        Principal::Agent(id) => {
            let JsonValue::Object(record) = get(&id).map_err(|_| forbidden())? else {
                return Err(forbidden());
            };
            let matches = |field: &str, value: &str| {
                record.get(field) == Some(&JsonValue::String(value.into()))
            };
            if matches("id", &id)
                && matches("projectId", project)
                && matches!(record.get("status"), Some(JsonValue::String(status)) if matches!(status.as_str(), "IDLE" | "BUSY"))
            {
                Ok(())
            } else {
                Err(forbidden())
            }
        }
        Principal::Invalid => Err(forbidden()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    fn record(project: &str, status: &str) -> JsonValue {
        JsonValue::Object(BTreeMap::from([
            ("id".into(), JsonValue::String("a1".into())),
            ("projectId".into(), JsonValue::String(project.into())),
            ("status".into(), JsonValue::String(status.into())),
        ]))
    }
    #[test]
    fn cancellation_requires_the_admitted_actor_or_a_human() {
        let live = |_: &str| Ok(record("p1", "IDLE"));
        assert!(validate_cancel_with("p1", "agent:a1", Some("agent:a1"), None, live).is_ok());
        assert!(
            validate_cancel_with("p1", "agent:a1", Some("human:alice"), None, |_| panic!(
                "human needs no agent lookup"
            ))
            .is_ok()
        );
        let foreign = |_: &str| {
            Ok(JsonValue::Object(BTreeMap::from([
                ("id".into(), JsonValue::String("a2".into())),
                ("projectId".into(), JsonValue::String("p1".into())),
                ("status".into(), JsonValue::String("IDLE".into())),
            ])))
        };
        for result in [
            validate_cancel_with("p1", "agent:a1", Some("agent:a2"), None, foreign),
            validate_cancel_with("p1", "agent:a1", None, None, |_| panic!("missing caller")),
        ] {
            assert_eq!(
                result.unwrap_err().details.get("reason"),
                Some(&JsonValue::String("turn_cancel_caller_forbidden".into()))
            );
        }
    }
    #[test]
    fn cancellation_by_the_live_leader_passes() {
        let lead = |_: &str| {
            Ok(JsonValue::Object(BTreeMap::from([
                ("id".into(), JsonValue::String("lead1".into())),
                ("projectId".into(), JsonValue::String("p1".into())),
                ("status".into(), JsonValue::String("IDLE".into())),
            ])))
        };
        assert!(
            validate_cancel_with("p1", "agent:a1", Some("agent:lead1"), Some("lead1"), lead)
                .is_ok()
        );
        let former = |_: &str| {
            Ok(JsonValue::Object(BTreeMap::from([
                ("id".into(), JsonValue::String("old".into())),
                ("projectId".into(), JsonValue::String("p1".into())),
                ("status".into(), JsonValue::String("IDLE".into())),
            ])))
        };
        assert_eq!(
            validate_cancel_with("p1", "agent:a1", Some("agent:old"), Some("lead1"), former)
                .unwrap_err()
                .details
                .get("reason"),
            Some(&JsonValue::String("turn_cancel_caller_forbidden".into()))
        );
    }
    fn service_agents() -> wefton_testkit::agents::FakeAgentService {
        let fake = wefton_testkit::agents::FakeAgentService::new();
        fake.on_current_leader(|project| {
            assert_eq!(project, "p1");
            Ok(Some("lead1".to_string()))
        });
        fake.on_get_agent(|id| {
            Ok(JsonValue::Object(BTreeMap::from([
                ("id".into(), JsonValue::String(id.to_owned())),
                ("projectId".into(), JsonValue::String("p1".into())),
                ("status".into(), JsonValue::String("IDLE".into())),
            ])))
        });
        fake
    }

    #[test]
    fn service_cancel_wall_refuses_every_non_top_caller() {
        // The wall `cancel_turn` calls first (session_host_service.rs):
        // worker, reviewer, dispatcher, former leader and another project's
        // leader are refused before any agent row is read; the live leader
        // and a person go through. Nothing past this gate is touched.
        for caller in ["agent:rev1", "agent:disp1", "agent:old1", "agent:lead2"] {
            let fake = service_agents();
            let error = validate_cancel(&fake, "p1", "agent:work1", Some(caller)).unwrap_err();
            assert_eq!(
                error.details.get("reason"),
                Some(&JsonValue::String("turn_cancel_caller_forbidden".into())),
                "{caller} was not refused"
            );
            assert!(
                fake.take_seen()
                    .iter()
                    .all(|line| !line.contains("get_agent")),
                "{caller}: the wall read an agent row before refusing"
            );
        }
        assert!(validate_cancel(&service_agents(), "p1", "agent:work1", None).is_err());
        assert!(
            validate_cancel(&service_agents(), "p1", "agent:work1", Some("agent:lead1")).is_ok()
        );
        assert!(validate_cancel(&service_agents(), "p1", "agent:work1", Some("human:op")).is_ok());
        // The admitted actor still cancels its own turn.
        assert!(
            validate_cancel(&service_agents(), "p1", "agent:work1", Some("agent:work1")).is_ok()
        );
    }
    #[test]
    fn accepts_humans_and_same_project_live_agents_only() {
        assert!(validate_with("p1", "human:alice", |_| panic!("human has no agent row")).is_ok());
        assert!(validate_with("p1", "agent:a1", |_| Ok(record("p1", "IDLE"))).is_ok());
        for row in [record("p2", "BUSY"), record("p1", "RETIRED")] {
            assert_eq!(
                validate_with("p1", "agent:a1", |_| Ok(row))
                    .unwrap_err()
                    .code,
                ErrorCode::Forbidden
            );
        }
        assert_eq!(
            validate_with("p1", "agent:missing", |_| Err(forbidden()))
                .unwrap_err()
                .code,
            ErrorCode::Forbidden
        );
        assert_eq!(
            validate_with("p1", "invalid", |_| panic!("invalid principal"))
                .unwrap_err()
                .code,
            ErrorCode::Forbidden
        );
    }
}
