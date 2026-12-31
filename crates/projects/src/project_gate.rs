use std::collections::BTreeMap;
use wefton_foundation::core_error::JsonValue;
use wefton_policy_rules::lead::{LeadProof, may_lead};
use wefton_policy_rules::rbac::{AgentRole, agent_id_of, can};

pub fn leader_or_human(
    store: &crate::project_store::ProjectStore,
    actor: &str,
    project_id: Option<&str>,
    action: Option<&str>,
) -> bool {
    // The person arm is the one leadership question with no live leader
    // named: only a person passes. The command entry refuses a person
    // inside a sandbox or worker mode.
    if may_lead(&LeadProof {
        actor,
        leader_id: None,
    }) {
        return true;
    }
    let Some(agent_id) = agent_id_of(actor) else {
        return false;
    };
    // The agent arm reads the project's registered roster: the agent must
    // be a sitting (not retired) leader of this project, within its grant.
    // A live lease, when one exists, decides instead: only its holder
    // passes, and a former holder whose lease ran out or was taken admits
    // nothing here.
    let agents = store._agents.as_ref();
    // One word for one thing: the guide's seat name counts as the actor.
    // Scoped when the project is named; unresolved falls back to the id
    // lookup it replaced, and the rule below refuses exactly as before.
    let resolved = agents.resolve_agent_id(&agent_id, project_id);
    let agent_id = resolved.unwrap_or(agent_id);
    let Ok(JsonValue::Object(record)) = agents.get_agent(&agent_id) else {
        return false;
    };
    let field = |key: &str| match record.get(key) {
        Some(JsonValue::String(value)) => Some(value.as_str()),
        _ => None,
    };
    if field("role") != Some("leader") || field("status") == Some("RETIRED") {
        return false;
    }
    if action.is_some_and(|action| !can(actor, action, Some(AgentRole::Leader))) {
        return false;
    }
    let Some(project_id) = project_id else {
        return true;
    };
    if field("projectId") != Some(project_id) {
        return false;
    }
    match agents.current_leader(project_id) {
        Ok(Some(leader)) => leader == agent_id,
        Ok(None) => true,
        Err(_) => false,
    }
}

pub fn sandbox_not_weaker(current: &JsonValue, next: &JsonValue) -> bool {
    match (current, next) {
        (_, JsonValue::Null) => matches!(current, JsonValue::Null),
        (JsonValue::Null, JsonValue::Object(_)) => true,
        (JsonValue::Object(before), JsonValue::Object(after)) => {
            let rank = |map: &BTreeMap<String, JsonValue>| match map.get("network") {
                Some(JsonValue::String(mode)) if mode == "none" => Some(0),
                Some(JsonValue::String(mode)) if mode == "allowlist" => Some(1),
                Some(JsonValue::String(mode)) if mode == "full" => Some(2),
                _ => None,
            };
            let same_rest = before
                .keys()
                .chain(after.keys())
                .filter(|key| !matches!(key.as_str(), "image" | "network"))
                .all(|key| before.get(key) == after.get(key));
            match (rank(before), rank(after)) {
                (Some(old), Some(new)) => same_rest && new <= old,
                _ => false,
            }
        }
        _ => false,
    }
}

pub(crate) fn gate_fields(data: &mut BTreeMap<String, JsonValue>, gate: &str, actor: &str) {
    data.insert("gate".to_string(), JsonValue::String(gate.to_string()));
    data.insert("actor".to_string(), JsonValue::String(actor.to_string()));
}

pub(crate) fn changed_sections(before: &JsonValue, after: &JsonValue) -> JsonValue {
    let empty = BTreeMap::new();
    let (before, after) = (object(before, &empty), object(after, &empty));
    let mut changes = BTreeMap::new();
    for key in before.keys().chain(after.keys()) {
        let (old, new) = (before.get(key), after.get(key));
        if old != new && !changes.contains_key(key) {
            let mut pair = BTreeMap::new();
            pair.insert(
                "before".to_string(),
                old.cloned().unwrap_or(JsonValue::Null),
            );
            pair.insert("after".to_string(), new.cloned().unwrap_or(JsonValue::Null));
            changes.insert(key.clone(), JsonValue::Object(pair));
        }
    }
    JsonValue::Object(changes)
}

pub(crate) fn policy_digest(policy: &JsonValue) -> JsonValue {
    wefton_foundation::core_error::canonical_body_digest(policy)
        .map_or(JsonValue::Null, |(_, digest)| JsonValue::String(digest))
}

fn object<'a>(
    value: &'a JsonValue,
    empty: &'a BTreeMap<String, JsonValue>,
) -> &'a BTreeMap<String, JsonValue> {
    match value {
        JsonValue::Object(map) => map,
        _ => empty,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox(network: &str, image: &str, runtime: &str) -> JsonValue {
        let mut map = BTreeMap::new();
        for (key, value) in [
            ("kind", "container"),
            ("runtime", runtime),
            ("network", network),
            ("image", image),
        ] {
            map.insert(key.to_string(), JsonValue::String(value.to_string()));
        }
        JsonValue::Object(map)
    }

    #[test]
    fn gpj_sandbox_order_same_or_stronger_only() {
        let full = sandbox("full", "a:1", "podman");
        assert!(sandbox_not_weaker(&JsonValue::Null, &full));
        assert!(sandbox_not_weaker(&full, &full));
        assert!(sandbox_not_weaker(&full, &sandbox("none", "a:2", "podman")));
        assert!(!sandbox_not_weaker(&full, &JsonValue::Null));
        assert!(sandbox_not_weaker(&JsonValue::Null, &JsonValue::Null));
        let none = sandbox("none", "a:1", "podman");
        assert!(!sandbox_not_weaker(&none, &full));
        assert!(!sandbox_not_weaker(
            &none,
            &sandbox("none", "a:1", "bubblewrap")
        ));
        assert!(!sandbox_not_weaker(
            &none,
            &sandbox("bogus", "a:1", "podman")
        ));
    }

    #[test]
    fn gpj_changed_sections_lists_only_differences() {
        let before = sandbox("full", "a:1", "podman");
        let after = sandbox("none", "a:1", "podman");
        let JsonValue::Object(changes) = changed_sections(&before, &after) else {
            panic!("object")
        };
        assert_eq!(changes.keys().collect::<Vec<_>>(), vec!["network"]);
        assert_eq!(
            changes["network"],
            JsonValue::Object(BTreeMap::from([
                ("before".to_string(), JsonValue::String("full".into())),
                ("after".to_string(), JsonValue::String("none".into())),
            ]))
        );
    }
}
