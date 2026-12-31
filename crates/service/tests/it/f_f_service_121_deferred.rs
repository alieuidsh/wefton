//! ACCEPTANCE:

use std::path::{Path, PathBuf};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_session_rules::context::{ContextRequest, PriorContext};
use wefton_state_ports::{audit, credentials, filesystem, store};

type Result<T> = std::result::Result<T, WeftonError>;

fn refused<T>() -> Result<T> {
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: String::new(),
        details: std::collections::BTreeMap::new(),
    })
}

#[derive(Default)]
struct UnreachedPorts;

impl store::StatePorts for UnreachedPorts {
    fn store(&self) -> &dyn store::StorePort {
        self
    }
    fn audit(&self) -> &dyn audit::AuditPort {
        self
    }
    fn filesystem(&self) -> &dyn filesystem::FilesystemPort {
        self
    }
    fn credentials(&self) -> &dyn credentials::CredentialPort {
        self
    }
    fn project_store(&self, _: &str) -> Result<&dyn store::StorePort> {
        refused()
    }
}

impl audit::AuditPort for UnreachedPorts {
    fn read_tail(&self, _: usize, _: &mut dyn FnMut(u64)) -> Result<Vec<audit::AuditRecord>> {
        refused()
    }
    fn read_since(&self, _: u64, _: &mut dyn FnMut(u64)) -> Result<Vec<audit::AuditRecord>> {
        refused()
    }
    fn append(
        &self,
        _: &audit::SanitizedAuditEvent,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditRecord> {
        refused()
    }
    fn verify(
        &self,
        _: &audit::AuditVerifyOptions,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditVerification> {
        refused()
    }
    fn archive(
        &self,
        _: &audit::AuditArchiveRequest,
        _: &mut dyn FnMut(u64),
    ) -> Result<audit::AuditArchiveResult> {
        refused()
    }
}

impl store::StorePort for UnreachedPorts {
    fn commit_audited(
        &self,
        _: &[store::AuditedChange],
        _: &[store::AuditObligation],
    ) -> Result<store::DurableCommit<()>> {
        refused()
    }
    fn get(&self, _: &str, _: &str) -> Result<Option<store::StoredRecord>> {
        refused()
    }
    fn list(
        &self,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
    ) -> Result<Vec<store::StoredRecord>> {
        refused()
    }
    fn insert(
        &self,
        _: &str,
        _: &store::InsertRecord,
    ) -> Result<store::DurableCommit<store::StoredRecord>> {
        refused()
    }
    fn update(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
        _: &mut dyn FnMut(&mut store::StoredRecord) -> Result<Option<store::StoredRecord>>,
    ) -> Result<store::DurableCommit<store::StoredRecord>> {
        refused()
    }
    fn update_many(
        &self,
        _: &str,
        _: &[store::VersionedPatch],
    ) -> Result<store::DurableCommit<Vec<store::StoredRecord>>> {
        refused()
    }
    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<store::DurableCommit<bool>> {
        refused()
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>> {
        refused()
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
        _: &mut dyn FnMut(&store::StoredRecord) -> Result<store::InsertRecord>,
    ) -> Result<store::DurableCommit<Vec<String>>> {
        refused()
    }
    fn acquire_file_lock(
        &self,
        _: &Path,
        _: &store::LockOptions,
    ) -> Result<Box<dyn store::AdvisoryLock>> {
        refused()
    }
}

impl filesystem::FilesystemPort for UnreachedPorts {
    fn allocate_disposable_copy(
        &self,
        _: &filesystem::AcquisitionRequest,
        _: &Path,
        _: &Path,
    ) -> Result<filesystem::DisposableCopy> {
        refused()
    }
    fn entry_stat(&self, _: &Path) -> Result<filesystem::EntryStat> {
        refused()
    }
    fn real_path(&self, _: &Path) -> Result<PathBuf> {
        refused()
    }
    fn readable_dir(&self, _: &Path) -> Result<bool> {
        refused()
    }
    fn checked_path(&self, _: &Path, _: bool) -> Result<Box<dyn filesystem::PinnedEntry>> {
        refused()
    }
    fn acquire(
        &self,
        _: &filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn filesystem::FilesystemBoundary>> {
        refused()
    }
}

impl credentials::CredentialPort for UnreachedPorts {
    fn save(
        &self,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
        _: &[u8],
    ) -> Result<store::DurableCommit<credentials::CredentialReference>> {
        refused()
    }
    fn acquire(
        &self,
        _: &credentials::CredentialReference,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn credentials::CredentialLease>> {
        refused()
    }
}

fn example_request() -> ContextRequest {
    ContextRequest {
        explicit: None,
        task_id: None,
        prior: PriorContext {
            task_id: None,
            turn_count: 0,
            topic_closed: false,
        },
        reviewer: false,
        dispatched: None,
    }
}

#[derive(Default)]
struct HashStore {
    records: std::sync::Mutex<std::collections::BTreeMap<(String, String), store::StoredRecord>>,
}

fn conflict(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: message.to_owned(),
        details: std::collections::BTreeMap::new(),
    }
}

impl store::StorePort for HashStore {
    fn get(&self, collection: &str, id: &str) -> Result<Option<store::StoredRecord>> {
        Ok(self
            .records
            .lock()
            .unwrap()
            .get(&(collection.to_owned(), id.to_owned()))
            .cloned())
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&store::StoredRecord) -> bool,
    ) -> Result<Vec<store::StoredRecord>> {
        Ok(self
            .records
            .lock()
            .unwrap()
            .iter()
            .filter(|((name, _), _)| name == collection)
            .map(|(_, record)| record.clone())
            .filter(|record| predicate(record))
            .collect())
    }
    fn insert(
        &self,
        collection: &str,
        record: &store::InsertRecord,
    ) -> Result<store::DurableCommit<store::StoredRecord>> {
        let mut records = self.records.lock().unwrap();
        let key = (collection.to_owned(), record.id.clone());
        if records.contains_key(&key) {
            return Err(conflict("duplicate record id"));
        }
        let row = store::StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        records.insert(key, row.clone());
        Ok(store::DurableCommit { value: row })
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut store::StoredRecord) -> Result<Option<store::StoredRecord>>,
    ) -> Result<store::DurableCommit<store::StoredRecord>> {
        let mut records = self.records.lock().unwrap();
        let key = (collection.to_owned(), id.to_owned());
        let Some(current) = records.get(&key).cloned() else {
            return Err(WeftonError {
                code: ErrorCode::NotFound,
                message: "record not found".to_owned(),
                details: std::collections::BTreeMap::new(),
            });
        };
        if expected_version.is_some_and(|version| version != current.version) {
            return Err(conflict("record version conflict"));
        }
        let mut draft = current;
        let next = mutator(&mut draft)?.unwrap_or(draft);
        let row = store::StoredRecord {
            version: next.version + 1,
            ..next
        };
        records.insert(key, row.clone());
        Ok(store::DurableCommit { value: row })
    }
    fn update_many(
        &self,
        _: &str,
        _: &[store::VersionedPatch],
    ) -> Result<store::DurableCommit<Vec<store::StoredRecord>>> {
        refused()
    }
    fn delete(
        &self,
        collection: &str,
        id: &str,
        _: Option<u64>,
    ) -> Result<store::DurableCommit<bool>> {
        Ok(store::DurableCommit {
            value: self
                .records
                .lock()
                .unwrap()
                .remove(&(collection.to_owned(), id.to_owned()))
                .is_some(),
        })
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>> {
        Ok(Vec::new())
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&store::StoredRecord) -> bool,
        _: &mut dyn FnMut(&store::StoredRecord) -> Result<store::InsertRecord>,
    ) -> Result<store::DurableCommit<Vec<String>>> {
        refused()
    }
    fn commit_audited(
        &self,
        _: &[store::AuditedChange],
        _: &[store::AuditObligation],
    ) -> Result<store::DurableCommit<()>> {
        refused()
    }
    fn acquire_file_lock(
        &self,
        _: &std::path::Path,
        _: &store::LockOptions,
    ) -> Result<Box<dyn store::AdvisoryLock>> {
        refused()
    }
}

#[derive(Default)]
struct HashState {
    store: HashStore,
    unreached: UnreachedPorts,
}

impl store::StatePorts for HashState {
    fn store(&self) -> &dyn store::StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn audit::AuditPort {
        &self.unreached
    }
    fn filesystem(&self) -> &dyn filesystem::FilesystemPort {
        &self.unreached
    }
    fn credentials(&self) -> &dyn credentials::CredentialPort {
        &self.unreached
    }
    fn project_store(&self, _: &str) -> Result<&dyn store::StorePort> {
        refused()
    }
}

#[test]
fn f121_context_decision_delegates() {
    let mut request = example_request();
    request.reviewer = true;
    let decision = wefton_service::core_context_policy::context_decision(&request)
        .expect("reviewer decision is served");
    assert_eq!(
        decision.policy,
        wefton_contracts::proto_vocab::ContextPolicy::Fresh
    );
    assert!(matches!(
        decision.reason,
        wefton_session_rules::context::ContextDecisionReason::ReviewerFresh
    ));
}

#[test]
fn f121_context_state_collection_named() {
    let collection = wefton_service::core_context_policy::context_state_collection()
        .expect("collection name is served");
    assert_eq!(collection.as_str(), "context-state");
}

#[test]
fn f121_read_context_state_defaults_empty() {
    let ports = HashState::default();
    let prior =
        wefton_service::core_context_policy::read_context_state(&ports, "agent-1", &|_| None)
            .expect("empty state reads the default prior");
    assert_eq!(
        prior,
        PriorContext {
            task_id: None,
            turn_count: 0,
            topic_closed: false,
        }
    );
}

#[test]
fn f121_write_context_state_round_trips() {
    let ports = HashState::default();
    let prior = PriorContext {
        task_id: Some("task-1".to_owned()),
        turn_count: 3,
        topic_closed: false,
    };
    wefton_service::core_context_policy::write_context_state(&ports, "agent-1", &prior, &|_| None)
        .expect("prior state is stored");
    assert_eq!(
        wefton_service::core_context_policy::read_context_state(&ports, "agent-1", &|_| None)
            .expect("stored prior is served"),
        prior
    );
    assert_eq!(
        wefton_service::core_context_policy::read_context_state(&ports, "agent-2", &|_| None)
            .expect("another agent reads the default prior")
            .turn_count,
        0
    );
}
