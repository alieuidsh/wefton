use super::run_context;
use std::collections::BTreeSet;
use wefton_feature_ports::projects::ProjectRecord;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};

const COLLECTION: &str = "runtime-session-bindings";

fn error(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: "Runtime session binding is unavailable".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}
fn text(value: &str) -> JsonValue {
    JsonValue::String(value.into())
}

pub(super) fn read(
    store: &dyn StorePort,
    project: &str,
    work_session: &str,
) -> Result<String, WeftonError> {
    let row = store
        .get(COLLECTION, &run_context::key(work_session)?)?
        .ok_or_else(|| error(ErrorCode::Unsupported, "runtime_session_unbound"))?;
    if row.version == 0
        || row.fields.get("project_id") != Some(&text(project))
        || row.fields.get("work_session_id") != Some(&text(work_session))
    {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "session_binding_invalid",
        ));
    }
    match row.fields.get("runtime_session_id") {
        Some(JsonValue::String(value)) if !value.is_empty() => Ok(value.clone()),
        _ => Err(error(
            ErrorCode::IntegrityFailure,
            "session_binding_invalid",
        )),
    }
}

#[cfg(test)]
pub(super) fn bind(
    state: &dyn StatePorts,
    project: &str,
    work_session: &str,
    runtime: &str,
) -> Result<(), WeftonError> {
    let store = state.project_store(project)?;
    if let Some(change) = prepare(store, project, work_session, runtime)? {
        store.commit_audited(&[change], &[])?;
    }
    Ok(())
}

/// Prepare the binding while the caller holds the project lock so it can
/// commit in the same transaction as the continuity record.
pub(super) fn prepare(
    store: &dyn StorePort,
    project: &str,
    work_session: &str,
    runtime: &str,
) -> Result<Option<wefton_state_ports::store::AuditedChange>, WeftonError> {
    use wefton_state_ports::store::AuditedChange;
    if project.is_empty() || work_session.is_empty() || runtime.is_empty() {
        return Err(error(ErrorCode::InvalidInput, "session_binding_invalid"));
    }
    run_context::load_project(store, project, work_session)?;
    let id = run_context::key(work_session)?;
    if store.get(COLLECTION, &id)?.is_some() {
        return if read(store, project, work_session)? == runtime {
            Ok(None)
        } else {
            Err(error(ErrorCode::Conflict, "session_binding_mismatch"))
        };
    }
    if work_session_for_runtime(store, project, runtime)?.is_some() {
        return Err(error(ErrorCode::Conflict, "session_binding_mismatch"));
    }
    Ok(Some(AuditedChange::Insert {
        collection: COLLECTION.into(),
        record: InsertRecord {
            id,
            fields: [
                ("project_id".into(), text(project)),
                ("work_session_id".into(), text(work_session)),
                ("runtime_session_id".into(), text(runtime)),
            ]
            .into(),
        },
    }))
}

pub(super) fn work_session_for_runtime(
    store: &dyn StorePort,
    project: &str,
    runtime: &str,
) -> Result<Option<String>, WeftonError> {
    let rows = store.list(COLLECTION, &|row| {
        row.fields.get("runtime_session_id") == Some(&text(runtime))
    })?;
    if rows.len() > 1 {
        return Err(error(ErrorCode::Conflict, "session_binding_mismatch"));
    }
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let work = match row.fields.get("work_session_id") {
        Some(JsonValue::String(work)) if !work.is_empty() => work.clone(),
        _ => {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "session_binding_invalid",
            ));
        }
    };
    if read(store, project, &work)? != runtime || row.id != run_context::key(&work)? {
        return Err(error(
            ErrorCode::IntegrityFailure,
            "session_binding_invalid",
        ));
    }
    Ok(Some(work))
}

pub(super) fn reverse(
    state: &dyn StatePorts,
    projects: &[ProjectRecord],
    runtime: &str,
) -> Result<(String, run_context::RunContext), WeftonError> {
    if runtime.is_empty() {
        return Err(error(ErrorCode::InvalidInput, "session_binding_invalid"));
    }
    let mut result = None;
    let mut seen = BTreeSet::new();
    for project in projects {
        if !seen.insert(&project.id) {
            return Err(error(
                ErrorCode::IntegrityFailure,
                "session_binding_invalid",
            ));
        }
        let store = state.project_store(&project.id)?;
        for row in store.list(COLLECTION, &|row| {
            row.fields.get("runtime_session_id") == Some(&text(runtime))
        })? {
            let work = match row.fields.get("work_session_id") {
                Some(JsonValue::String(work)) if !work.is_empty() => work.clone(),
                _ => {
                    return Err(error(
                        ErrorCode::IntegrityFailure,
                        "session_binding_invalid",
                    ));
                }
            };
            if read(store, &project.id, &work)? != runtime || row.id != run_context::key(&work)? {
                return Err(error(
                    ErrorCode::IntegrityFailure,
                    "session_binding_invalid",
                ));
            }
            let context = run_context::load_project(store, &project.id, &work)?;
            if result.replace((work, context)).is_some() {
                return Err(error(ErrorCode::Conflict, "session_binding_mismatch"));
            }
        }
    }
    result.ok_or_else(|| error(ErrorCode::Unsupported, "runtime_session_unbound"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_command::turn_context::tests::FakeStore;
    use wefton_state_ports::{
        audit::AuditPort, credentials::CredentialPort, filesystem::FilesystemPort,
    };
    struct State(FakeStore);
    impl StatePorts for State {
        fn store(&self) -> &dyn StorePort {
            &self.0
        }
        fn project_store(&self, project: &str) -> Result<&dyn StorePort, WeftonError> {
            if project == "p1" {
                Ok(&self.0)
            } else {
                Err(error(ErrorCode::NotFound, "project_missing"))
            }
        }
        fn audit(&self) -> &dyn AuditPort {
            panic!("not used")
        }
        fn filesystem(&self) -> &dyn FilesystemPort {
            panic!("not used")
        }
        fn credentials(&self) -> &dyn CredentialPort {
            panic!("not used")
        }
    }
    #[test]
    fn first_binding_is_durable_and_conflicting_rebind_refuses() {
        let state = State(FakeStore::default());
        let context = run_context::RunContext {
            project_id: "p1".into(),
            agent_id: "a1".into(),
            runtime_plugin_id: "runtime".into(),
            actor: "human:a".into(),
            model: None,
            ignore_quota: false,
        };
        run_context::persist(&state.0, "work", &context).unwrap();
        assert_eq!(
            read(&state.0, "p1", "work")
                .unwrap_err()
                .details
                .get("reason"),
            Some(&text("runtime_session_unbound"))
        );
        bind(&state, "p1", "work", "runtime-session").unwrap();
        bind(&state, "p1", "work", "runtime-session").unwrap();
        assert_eq!(read(&state.0, "p1", "work").unwrap(), "runtime-session");
        assert_eq!(
            work_session_for_runtime(&state.0, "p1", "runtime-session")
                .unwrap()
                .as_deref(),
            Some("work")
        );
        assert_eq!(
            bind(&state, "p1", "work", "other")
                .unwrap_err()
                .details
                .get("reason"),
            Some(&text("session_binding_mismatch"))
        );
        assert_eq!(read(&state.0, "p1", "work").unwrap(), "runtime-session");
    }
}
