use std::collections::BTreeMap;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RunningHost {
    pub(super) session: String,
    pub(super) turn: String,
    pub(super) project: String,
    pub(super) actor: String,
    pub(super) attempt: String,
}

#[derive(Default)]
pub(super) struct Registry {
    hosts: BTreeMap<String, (u64, RunningHost)>,
    next_generation: u64,
}

fn error(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: "running host is unavailable".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}
impl Registry {
    pub(super) fn initial_cancel_revision(&self) -> u64 {
        0
    }

    pub(super) fn register(&mut self, host: RunningHost) -> Result<u64, WeftonError> {
        if [
            &host.session,
            &host.turn,
            &host.project,
            &host.actor,
            &host.attempt,
        ]
        .into_iter()
        .any(|v| v.is_empty())
        {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "turn_host_identity_invalid",
            ));
        }
        if self.hosts.contains_key(&host.session)
            || self.hosts.values().any(|(_, old)| old.turn == host.turn)
        {
            return Err(error(ErrorCode::Conflict, "turn_host_already_registered"));
        }
        let generation = self.next_generation.checked_add(1).ok_or_else(|| {
            error(
                ErrorCode::IntegrityFailure,
                "turn_host_generation_exhausted",
            )
        })?;
        self.next_generation = generation;
        self.hosts.insert(host.session.clone(), (generation, host));
        Ok(generation)
    }
    pub(super) fn find_turn(&self, turn: &str) -> Result<RunningHost, WeftonError> {
        self.hosts
            .values()
            .find(|(_, host)| host.turn == turn)
            .map(|(_, host)| host.clone())
            .ok_or_else(|| error(ErrorCode::Unsupported, "turn_cancel_host_unavailable"))
    }
    pub(super) fn remove(&mut self, host: &RunningHost, generation: u64) -> bool {
        if self.hosts.get(&host.session) == Some(&(generation, host.clone())) {
            self.hosts.remove(&host.session);
            true
        } else {
            false
        }
    }
}

pub(super) type Assignment = Box<dyn wefton_state_ports::store::AdvisoryLock>;
pub(super) fn grant(
    state: &dyn wefton_state_ports::store::StatePorts,
    turn: &mut wefton_contracts::turn_contract::TurnRequest,
    generation: u64,
) -> Result<Assignment, WeftonError> {
    let (id, file) = issue_assignment(
        state.project_store(&turn.project_id)?,
        &turn.project_id,
        &turn.agent_id,
        &turn.turn_id,
        generation,
    )?;
    turn.text.push_str(&format!("\nInclude assignmentId \"{id}\", turnId \"{}\", generation {generation} in each review integrate JSON write for this turn.",turn.turn_id));
    Ok(file)
}
pub fn issue_assignment(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    agent: &str,
    turn: &str,
    generation: u64,
) -> Result<(String, Box<dyn wefton_state_ports::store::AdvisoryLock>), WeftonError> {
    let id = wefton_foundation::core_ids::new_id("assignment")?;
    let id = wefton_foundation::core_ids::opaque_id_text(&id);
    let digest = wefton_foundation::sha256_hex(
        format!("{}:{}:{id}:{}:{generation}", project, agent, turn).as_bytes(),
    );
    let path = std::path::PathBuf::from(format!("locks/integration-{digest}.lock"));
    let file =
        store.acquire_file_lock(&path, &wefton_state_ports::store::default_lock_options())?;
    let _guard = wefton_state_ports::store::project_lock::ProjectLock::acquire(store, project)?;
    let collection = "integration-assignments";
    let fields = std::collections::BTreeMap::from([(
        "grant".into(),
        wefton_foundation::core_error::JsonValue::String(digest),
    )]);
    if let Some(old) = store.get(collection, agent)? {
        store.update(collection, agent, Some(old.version), &mut |row| {
            row.fields.clone_from(&fields);
            Ok(Some(row.clone()))
        })?;
    } else {
        store.insert(
            collection,
            &wefton_state_ports::store::InsertRecord {
                id: agent.to_string(),
                fields,
            },
        )?;
    }
    Ok((id.to_owned(), file))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn host(session: &str, turn: &str) -> RunningHost {
        RunningHost {
            session: session.into(),
            turn: turn.into(),
            project: "p".into(),
            actor: "human:a".into(),
            attempt: "w1".into(),
        }
    }
    #[test]
    fn routes_unique_live_turns_and_protects_replacement_from_stale_cleanup() {
        let mut registry = Registry::default();
        let first = host("s1", "t1");
        assert_eq!(
            registry.find_turn("t1").unwrap_err().details.get("reason"),
            Some(&JsonValue::String("turn_cancel_host_unavailable".into()))
        );
        let first_generation = registry.register(first.clone()).unwrap();
        assert_eq!(registry.find_turn("t1").unwrap(), first);
        assert_eq!(
            registry.register(host("s2", "t1")).unwrap_err().code,
            ErrorCode::Conflict
        );
        assert!(registry.remove(&first, first_generation));
        let replacement = first.clone();
        let second_generation = registry.register(replacement.clone()).unwrap();
        assert_ne!(first_generation, second_generation);
        assert!(!registry.remove(&first, first_generation));
        assert_eq!(registry.find_turn("t1").unwrap(), replacement);
        assert!(registry.remove(&replacement, second_generation));
    }
}
