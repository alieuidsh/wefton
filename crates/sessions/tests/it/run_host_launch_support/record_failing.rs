use std::sync::Arc;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_sessions::session_command::host_run_record::COLLECTION as RECORDS;
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StatePorts, StorePort, StoredRecord, VersionedPatch,
};

use super::State;

#[allow(dead_code)]
fn refused_write() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "fixture: record_write_refused".into(),
        details: [(
            "reason".into(),
            JsonValue::String("record_write_refused".into()),
        )]
        .into(),
    }
}

#[allow(dead_code)]
fn touches_records(change: &AuditedChange) -> bool {
    match change {
        AuditedChange::Insert { collection, .. } => collection == RECORDS,
        AuditedChange::Replace { collection, .. } => collection == RECORDS,
        AuditedChange::Delete { collection, .. } => collection == RECORDS,
        AuditedChange::Fence { .. } => false,
    }
}

#[allow(dead_code)]
pub struct RecordFailingStore(pub Arc<State>);

#[rustfmt::skip]
impl StorePort for RecordFailingStore {
    fn get(&self, c: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> { self.0.project.get(c, id) }
    fn list(&self, c: &str, p: &dyn Fn(&StoredRecord) -> bool) -> Result<Vec<StoredRecord>, WeftonError> { self.0.project.list(c, p) }
    fn insert(&self, c: &str, r: &InsertRecord) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if c == RECORDS { return Err(refused_write()); }
        self.0.project.insert(c, r)
    }
    fn update(&self, c: &str, id: &str, v: Option<u64>, f: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if c == RECORDS { return Err(refused_write()); }
        self.0.project.update(c, id, v, f)
    }
    fn update_many(&self, c: &str, p: &[VersionedPatch]) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> { self.0.project.update_many(c, p) }
    fn delete(&self, c: &str, id: &str, v: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> { self.0.project.delete(c, id, v) }
    fn prune(&self, c: &str, p: &dyn Fn(&StoredRecord) -> bool, l: bool) -> Result<Vec<String>, WeftonError> { self.0.project.prune(c, p, l) }
    fn archive_and_prune(&self, c: &str, a: &str, p: &dyn Fn(&StoredRecord) -> bool, f: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>) -> Result<DurableCommit<Vec<String>>, WeftonError> { self.0.project.archive_and_prune(c, a, p, f) }
    fn commit_batch(&self, changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
        // A batch that writes the run-record collection is the same write
        // this fixture refuses through insert/update.
        if changes.iter().any(touches_records) { return Err(refused_write()); }
        self.0.project.commit_batch(changes)
    }
    fn commit_audited(&self, changes: &[AuditedChange], o: &[AuditObligation]) -> Result<DurableCommit<()>, WeftonError> {
        if changes.iter().any(touches_records) { return Err(refused_write()); }
        self.0.project.commit_audited(changes, o)
    }
    fn acquire_file_lock(&self, p: &std::path::Path, o: &LockOptions) -> Result<Box<dyn AdvisoryLock>, WeftonError> { self.0.project.acquire_file_lock(p, o) }
}

#[allow(dead_code)]
pub struct RecordFailingState {
    pub inner: Arc<State>,
    pub project: RecordFailingStore,
}

impl StatePorts for RecordFailingState {
    fn store(&self) -> &dyn StorePort {
        self.inner.store()
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self.inner.audit()
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self.inner.filesystem()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self.inner.credentials()
    }
    fn project_store(&self, project: &str) -> Result<&dyn StorePort, WeftonError> {
        self.inner.project_store(project)?;
        Ok(&self.project)
    }
}
