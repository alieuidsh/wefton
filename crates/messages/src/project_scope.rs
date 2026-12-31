use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::credentials::CredentialPort;
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StatePorts, StorePort, StoredRecord, VersionedPatch,
};

fn refuse(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))]),
    }
}

/// Only an acknowledged SQL commit with a durable obligation is
/// successful here. In particular, an unconfirmed commit stays an error.
pub(crate) fn acknowledge(result: Result<(), WeftonError>) -> Result<(), WeftonError> {
    match result {
        Err(error)
            if error.details.get("committed") == Some(&JsonValue::Bool(true))
                && matches!(error.details.get("reason"), Some(JsonValue::String(s)) if s == "audit_pending") =>
        {
            wefton_foundation::eprintln_clean!(
                "Change saved, audit pending. Free space for audit.log and run wefton status / 已儲存變更，稽核待寫入。請清出空間後執行 wefton status"
            );
            Ok(())
        }
        result => result,
    }
}

struct FailedStore {
    error: WeftonError,
}

impl StorePort for FailedStore {
    fn get(&self, _: &str, _: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Err(self.error.clone())
    }
    fn list(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Err(self.error.clone())
    }
    fn insert(
        &self,
        _: &str,
        _: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(self.error.clone())
    }
    fn update(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
        _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(self.error.clone())
    }
    fn update_many(
        &self,
        _: &str,
        _: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(self.error.clone())
    }
    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> {
        Err(self.error.clone())
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(self.error.clone())
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(self.error.clone())
    }
    fn commit_batch(&self, _: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
        Err(self.error.clone())
    }
    fn commit_audited(
        &self,
        _: &[AuditedChange],
        _: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        Err(self.error.clone())
    }
    fn commit_audited_at_head(
        &self,
        _: &[AuditedChange],
        _: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        Err(self.error.clone())
    }
    fn acquire_file_lock(
        &self,
        _: &std::path::Path,
        _: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Err(self.error.clone())
    }
    fn visit(
        &self,
        _: &str,
        _: &mut dyn FnMut(&StoredRecord) -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        Err(self.error.clone())
    }
}

struct ProjectScoped {
    inner: Arc<dyn StatePorts>,
    project_id: String,
    failed: OnceLock<FailedStore>,
}

impl StatePorts for ProjectScoped {
    fn store(&self) -> &dyn StorePort {
        match self.inner.project_store(&self.project_id) {
            Ok(store) => store,
            Err(error) => self.failed.get_or_init(|| FailedStore { error }),
        }
    }
    fn root_store(&self) -> &dyn StorePort {
        self.inner.root_store()
    }
    fn machine_store(&self) -> &dyn StorePort {
        self.inner.machine_store()
    }
    fn audit(&self) -> &dyn AuditPort {
        self.inner.audit()
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        self.inner.filesystem()
    }
    fn credentials(&self) -> &dyn CredentialPort {
        self.inner.credentials()
    }
    fn project_store(&self, project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        self.inner.project_store(project_id)
    }
}

pub(crate) fn scoped_state(
    state: &Arc<dyn StatePorts>,
    project_id: &str,
) -> Result<Arc<dyn StatePorts>, WeftonError> {
    if project_id.trim().is_empty() || project_id.contains(['/', '\\']) {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "project id must be a non-empty id without path separators",
            "project_id_invalid",
        ));
    }
    scope_via_project_store(state, project_id)
}

pub fn scope_via_project_store(
    state: &Arc<dyn StatePorts>,
    project_id: &str,
) -> Result<Arc<dyn StatePorts>, WeftonError> {
    state.project_store(project_id)?;
    Ok(Arc::new(ProjectScoped {
        inner: state.clone(),
        project_id: project_id.to_string(),
        failed: OnceLock::new(),
    }))
}

fn find_project(
    state: &dyn StatePorts,
    collection: &str,
    id: &str,
) -> Result<Option<String>, WeftonError> {
    if id.trim().is_empty() {
        return Ok(None);
    }
    let mut found: Option<String> = None;
    for project in state.store().list("projects", &|_| true)? {
        if state
            .project_store(&project.id)?
            .get(collection, id)?
            .is_none()
        {
            continue;
        }
        if found.is_some() {
            let what = match collection {
                "agents" => "agent",
                "messages" => "message",
                _ => "task",
            };
            return Err(refuse(
                ErrorCode::IntegrityFailure,
                &format!("duplicate {what} identity"),
                &format!("duplicate_{what}_identity"),
            ));
        }
        found = Some(project.id);
    }
    Ok(found)
}

pub(crate) fn project_of(
    state: &dyn StatePorts,
    collection: &str,
    id: &str,
) -> Result<String, WeftonError> {
    find_project(state, collection, id)?.ok_or_else(|| match collection {
        "agents" => refuse(ErrorCode::NotFound, "agent not found", "agent_not_found"),
        "messages" => refuse(
            ErrorCode::NotFound,
            "message not found",
            "message_not_found",
        ),
        _ => refuse(ErrorCode::NotFound, "task not found", "task_not_found"),
    })
}
