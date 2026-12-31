use super::*;
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort, StoredRecord};

const MAX_PUT_ATTEMPTS: u32 = 5;
fn retryable(code: ErrorCode) -> bool {
    matches!(code, ErrorCode::Conflict | ErrorCode::NotFound)
}

fn scope(project: Option<&str>) -> Result<&str, WeftonError> {
    let Some(project) = project.filter(|p| !p.trim().is_empty()) else {
        return Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "Authenticated project scope is unavailable".into(),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String("continuity_project_scope_unavailable".into()),
            )]),
        });
    };
    if project.contains(['/', '\\', '\0']) || project.contains("..") {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: "Invalid project scope".into(),
            details: BTreeMap::from([(
                "reason".into(),
                JsonValue::String("continuity_project_scope_invalid".into()),
            )]),
        });
    }
    Ok(project)
}

pub(crate) fn acquire_project_lock(
    store: &dyn StorePort,
    project: Option<&str>,
) -> Result<wefton_state_ports::store::project_lock::ProjectLock, WeftonError> {
    let project = scope(project)?;
    wefton_state_ports::store::project_lock::ProjectLock::acquire(store, project)
}

fn write<T>(
    state: &dyn StatePorts,
    project: Option<&str>,
    operation: impl FnOnce(&dyn StorePort) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    let project = scope(project)?;
    let lock = acquire_project_lock(state.store(), Some(project))?;
    let result = state.project_store(project).and_then(operation);
    let released = lock.release();
    match result {
        Ok(value) => released.map(|()| value),
        Err(error) => Err(error),
    }
}

pub fn put(
    state: &dyn StatePorts,
    project: Option<&str>,
    agent_id: &str,
    record: &RuntimeSessionRecord,
) -> Result<(), WeftonError> {
    write(state, project, |store| put_locked(store, agent_id, record))
}

pub fn clear(
    state: &dyn StatePorts,
    project: Option<&str>,
    agent_id: &str,
) -> Result<bool, WeftonError> {
    clear_version(state, project, agent_id, None)
}

pub(crate) fn clear_version(
    state: &dyn StatePorts,
    project: Option<&str>,
    agent_id: &str,
    version: Option<u64>,
) -> Result<bool, WeftonError> {
    write(state, project, |store| {
        store
            .delete(&runtime_sessions_collection(), agent_id, version)
            .map(|commit| commit.value)
    })
}

pub(crate) fn mark_prompt_sent(
    state: &dyn StatePorts,
    project: &str,
    agent_id: &str,
    runtime_id: &str,
) -> Result<(), WeftonError> {
    write(state, Some(project), |store| {
        let (record, version) = super::get(store, agent_id)?.ok_or_else(|| WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: "Runtime continuity unavailable".into(),
            details: BTreeMap::new(),
        })?;
        if record.runtime_session_id != runtime_id {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "Runtime continuity changed".into(),
                details: BTreeMap::new(),
            });
        }
        if !record.role_prompt_sent {
            store.update(
                &runtime_sessions_collection(),
                agent_id,
                Some(version),
                &mut |row| {
                    row.fields
                        .insert("rolePromptSent".into(), JsonValue::Bool(true));
                    Ok(None)
                },
            )?;
        }
        Ok(())
    })
}

fn put_locked(
    store: &dyn wefton_state_ports::store::StorePort,
    agent_id: &str,
    record: &crate::continuity::RuntimeSessionRecord,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let fields = record_to_fields(record);
    let mut last_err: Option<WeftonError> = None;
    for attempt in 1..=MAX_PUT_ATTEMPTS {
        let current = store.get(&runtime_sessions_collection(), agent_id)?;
        let result = if let Some(current) = current {
            let version = current.version;
            #[rustfmt::skip]
            let mut mutator = |item: &mut StoredRecord| -> Result<Option<StoredRecord>, WeftonError> {
                item.fields = fields.clone();
                Ok(Some(item.clone()))
            };
            store.update(
                &runtime_sessions_collection(),
                agent_id,
                Some(version),
                &mut mutator,
            )
        } else {
            store.insert(
                &runtime_sessions_collection(),
                &InsertRecord {
                    id: agent_id.to_string(),
                    fields: fields.clone(),
                },
            )
        };
        match result {
            Ok(_) => return Ok(()),
            Err(err) if retryable(err.code) && attempt < MAX_PUT_ATTEMPTS => {
                last_err = Some(err);
            }
            Err(err) => return Err(err),
        }
    }
    Err(last_err.unwrap_or(WeftonError {
        code: ErrorCode::Conflict,
        message: "compare-and-set exhausted".into(),
        details: BTreeMap::new(),
    }))
}
