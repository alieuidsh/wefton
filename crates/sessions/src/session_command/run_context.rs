use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use wefton_feature_ports::projects::ProjectRecord;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort, StoredRecord};

pub(super) const COLLECTION: &str = "session-run-contexts";

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RunContext {
    pub project_id: String,
    pub agent_id: String,
    pub runtime_plugin_id: String,
    pub actor: String,
    pub model: Option<String>,
    pub ignore_quota: bool,
}

fn error(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: "session run context is unavailable".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}
pub(super) fn key(session_id: &str) -> Result<String, WeftonError> {
    if session_id.is_empty() {
        return Err(error(ErrorCode::InvalidInput, "session_identity_missing"));
    }
    let digest = Sha256::digest(session_id.as_bytes());
    let encoded: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("s-{encoded}"))
}
pub(super) fn fields(context: &RunContext) -> Result<BTreeMap<String, JsonValue>, WeftonError> {
    if [
        &context.project_id,
        &context.agent_id,
        &context.runtime_plugin_id,
        &context.actor,
    ]
    .iter()
    .any(|s| s.is_empty())
        || context.model.as_deref() == Some("")
    {
        return Err(error(ErrorCode::InvalidInput, "session_context_invalid"));
    }
    Ok([
        (
            "projectId".into(),
            JsonValue::String(context.project_id.clone()),
        ),
        (
            "agentId".into(),
            JsonValue::String(context.agent_id.clone()),
        ),
        (
            "runtimePluginId".into(),
            JsonValue::String(context.runtime_plugin_id.clone()),
        ),
        ("actor".into(), JsonValue::String(context.actor.clone())),
        (
            "model".into(),
            context
                .model
                .clone()
                .map(JsonValue::String)
                .unwrap_or(JsonValue::Null),
        ),
        ("ignoreQuota".into(), JsonValue::Bool(context.ignore_quota)),
    ]
    .into_iter()
    .collect())
}
pub(super) fn decode(
    record: &StoredRecord,
    project: &str,
    id: &str,
) -> Result<RunContext, WeftonError> {
    let bad = || error(ErrorCode::IntegrityFailure, "session_context_invalid");
    if record.id != id {
        return Err(bad());
    }
    let text = |name: &str| match record.fields.get(name) {
        Some(JsonValue::String(s)) if !s.is_empty() => Ok(s.clone()),
        _ => Err(bad()),
    };
    let model = match record.fields.get("model") {
        Some(JsonValue::Null) => None,
        Some(JsonValue::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => return Err(bad()),
    };
    let ignore_quota = match record.fields.get("ignoreQuota") {
        Some(JsonValue::Bool(value)) => *value,
        _ => return Err(bad()),
    };
    let context = RunContext {
        project_id: text("projectId")?,
        agent_id: text("agentId")?,
        runtime_plugin_id: text("runtimePluginId")?,
        actor: text("actor")?,
        model,
        ignore_quota,
    };
    if context.project_id != project || fields(&context)? != record.fields {
        return Err(bad());
    }
    Ok(context)
}

pub(super) fn load_project(
    store: &dyn StorePort,
    project_id: &str,
    session_id: &str,
) -> Result<RunContext, WeftonError> {
    let id = key(session_id)?;
    let row = store.get(COLLECTION, &id)?.ok_or_else(|| WeftonError {
        code: ErrorCode::Unsupported,
        message: "Turn context is unavailable".into(),
        details: [(
            "reason".into(),
            JsonValue::String("turn_context_actor_unavailable".into()),
        )]
        .into_iter()
        .collect(),
    })?;
    decode(&row, project_id, &id).map_err(|_| WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "Turn context is unavailable".into(),
        details: [(
            "reason".into(),
            JsonValue::String("turn_context_actor_unavailable".into()),
        )]
        .into_iter()
        .collect(),
    })
}

#[allow(dead_code)]
pub(super) fn persist(
    store: &dyn StorePort,
    session_id: &str,
    context: &RunContext,
) -> Result<(), WeftonError> {
    let id = key(session_id)?;
    let expected = fields(context)?;
    if let Some(existing) = store.get(COLLECTION, &id)? {
        return if decode(&existing, &context.project_id, &id)? == *context {
            Ok(())
        } else {
            Err(error(ErrorCode::Conflict, "session_context_conflict"))
        };
    }
    match store.insert(
        COLLECTION,
        &InsertRecord {
            id: id.clone(),
            fields: expected,
        },
    ) {
        Ok(_) => Ok(()),
        Err(err) if err.code == ErrorCode::Conflict => match store.get(COLLECTION, &id)? {
            Some(existing) if decode(&existing, &context.project_id, &id)? == *context => Ok(()),
            _ => Err(err),
        },
        Err(err) => Err(err),
    }
}

pub(super) fn lookup(
    state: &dyn StatePorts,
    projects: &[ProjectRecord],
    session_id: &str,
) -> Result<RunContext, WeftonError> {
    let id = key(session_id)?;
    let mut result = None;
    let mut seen = std::collections::BTreeSet::new();
    for project in projects {
        if !seen.insert(&project.id) {
            return Err(error(ErrorCode::IntegrityFailure, "project_duplicate"));
        }
        let store = state.project_store(&project.id)?;
        if let Some(record) = store.get(COLLECTION, &id)? {
            let context = decode(&record, &project.id, &id)?;
            if result.replace(context).is_some() {
                return Err(error(
                    ErrorCode::IntegrityFailure,
                    "session_context_ambiguous",
                ));
            }
        }
    }
    result.ok_or_else(|| error(ErrorCode::NotFound, "session_context_missing"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::time::UNIX_EPOCH;
    use wefton_state_ports::store::{
        AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, LockOptions, VersionedPatch,
    };

    #[derive(Default)]
    struct Store(Mutex<BTreeMap<String, StoredRecord>>);
    impl StorePort for Store {
        fn get(&self, _: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
            Ok(self.0.lock().unwrap().get(id).cloned())
        }
        fn list(
            &self,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
        ) -> Result<Vec<StoredRecord>, WeftonError> {
            unreachable!()
        }
        fn insert(
            &self,
            _: &str,
            record: &InsertRecord,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            let mut records = self.0.lock().unwrap();
            if records.contains_key(&record.id) {
                return Err(error(ErrorCode::Conflict, "duplicate"));
            }
            let row = StoredRecord {
                id: record.id.clone(),
                version: 1,
                fields: record.fields.clone(),
            };
            records.insert(row.id.clone(), row.clone());
            Ok(DurableCommit { value: row })
        }
        fn update(
            &self,
            _: &str,
            _: &str,
            _: Option<u64>,
            _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
        ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
            unreachable!()
        }
        fn update_many(
            &self,
            _: &str,
            _: &[VersionedPatch],
        ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
            unreachable!()
        }
        fn delete(
            &self,
            _: &str,
            _: &str,
            _: Option<u64>,
        ) -> Result<DurableCommit<bool>, WeftonError> {
            unreachable!()
        }
        fn prune(
            &self,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: bool,
        ) -> Result<Vec<String>, WeftonError> {
            unreachable!()
        }
        fn archive_and_prune(
            &self,
            _: &str,
            _: &str,
            _: &dyn Fn(&StoredRecord) -> bool,
            _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
        ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
            unreachable!()
        }
        fn commit_audited(
            &self,
            _: &[AuditedChange],
            _: &[AuditObligation],
        ) -> Result<DurableCommit<()>, WeftonError> {
            unreachable!()
        }
        fn acquire_file_lock(
            &self,
            _: &std::path::Path,
            _: &LockOptions,
        ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
            unreachable!()
        }
    }
    struct State {
        a: Store,
        b: Store,
    }
    impl StatePorts for State {
        fn store(&self) -> &dyn StorePort {
            panic!("global store")
        }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            unreachable!()
        }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            unreachable!()
        }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            unreachable!()
        }
        fn project_store(&self, id: &str) -> Result<&dyn StorePort, WeftonError> {
            match id {
                "p1" => Ok(&self.a),
                "p2" => Ok(&self.b),
                _ => Err(error(ErrorCode::NotFound, "project_missing")),
            }
        }
    }
    fn project(id: &str) -> ProjectRecord {
        ProjectRecord {
            id: id.into(),
            name: id.into(),
            repo: None,
            policy: JsonValue::Null,
            created_at: UNIX_EPOCH,
        }
    }
    fn context(project: &str) -> RunContext {
        RunContext {
            project_id: project.into(),
            agent_id: "agent".into(),
            runtime_plugin_id: "runtime".into(),
            actor: "human:owner".into(),
            model: Some("model".into()),
            ignore_quota: true,
        }
    }
    #[test]
    fn turn_actor_source_refuses_missing_and_malformed_rows() {
        let store = Store::default();
        let missing = load_project(&store, "p1", "s1").unwrap_err();
        assert_eq!(missing.code, ErrorCode::Unsupported);
        assert_eq!(
            missing.details.get("reason"),
            Some(&JsonValue::String("turn_context_actor_unavailable".into()))
        );
        persist(&store, "s1", &context("p1")).unwrap();
        store
            .0
            .lock()
            .unwrap()
            .get_mut(&key("s1").unwrap())
            .unwrap()
            .fields
            .remove("actor");
        let malformed = load_project(&store, "p1", "s1").unwrap_err();
        assert_eq!(malformed.code, ErrorCode::IntegrityFailure);
        assert_eq!(
            malformed.details.get("reason"),
            Some(&JsonValue::String("turn_context_actor_unavailable".into()))
        );
    }
    #[test]
    fn persists_and_finds_context_only_in_the_bound_project() {
        let state = State {
            a: Store::default(),
            b: Store::default(),
        };
        let projects = [project("p1"), project("p2")];
        assert_eq!(
            lookup(&state, &projects, "session").unwrap_err().code,
            ErrorCode::NotFound
        );
        persist(&state.a, "session", &context("p1")).unwrap();
        persist(&state.a, "session", &context("p1")).unwrap();
        assert_eq!(state.a.0.lock().unwrap().len(), 1);
        assert_eq!(lookup(&state, &projects, "session").unwrap(), context("p1"));
        let mut other = context("p1");
        other.actor = "human:other".into();
        assert_eq!(
            persist(&state.a, "session", &other).unwrap_err().code,
            ErrorCode::Conflict
        );
        persist(&state.b, "session", &context("p2")).unwrap();
        assert_eq!(
            lookup(&state, &projects, "session").unwrap_err().code,
            ErrorCode::IntegrityFailure
        );
    }
    #[test]
    fn malformed_context_fails_closed() {
        let state = State {
            a: Store::default(),
            b: Store::default(),
        };
        persist(&state.a, "session", &context("p1")).unwrap();
        state
            .a
            .0
            .lock()
            .unwrap()
            .get_mut(&key("session").unwrap())
            .unwrap()
            .fields
            .insert("projectId".into(), JsonValue::String("p2".into()));
        assert_eq!(
            lookup(&state, &[project("p1")], "session")
                .unwrap_err()
                .code,
            ErrorCode::IntegrityFailure
        );
    }
}
