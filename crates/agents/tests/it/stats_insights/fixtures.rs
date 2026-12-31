#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::Arc;
use wefton_agents::orch_insights::{InsightsGroupBy, InsightsRequest};
use wefton_agents::stats_insights::stats_insights;
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    SanitizedAuditEvent,
};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, FilesystemBoundary, FilesystemPort, PinnedEntry,
};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch,
};

pub(super) fn s(text: &str) -> JsonValue {
    JsonValue::String(text.to_string())
}

pub(super) fn io_error(line: u64) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert(
        "line".to_string(),
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(line)),
    );
    WeftonError {
        code: ErrorCode::IoError,
        message: format!("audit line {line} is invalid"),
        details,
    }
}

pub(super) fn forbidden() -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("reason".to_string(), s("insights_actor_refused"));
    WeftonError {
        code: ErrorCode::Forbidden,
        message: "insights_actor_refused".to_string(),
        details,
    }
}

pub(super) fn error(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

pub(super) fn record(id: &str, fields: Vec<(&str, JsonValue)>) -> StoredRecord {
    StoredRecord {
        id: id.to_string(),
        version: 1,
        fields: fields
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    }
}

struct FakeLock;

impl AdvisoryLock for FakeLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

struct FakeStore {
    collections: BTreeMap<String, Vec<StoredRecord>>,
    io_line: Option<u64>,
    writes: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl FakeStore {
    fn new(collections: BTreeMap<String, Vec<StoredRecord>>, io_line: Option<u64>) -> Self {
        Self {
            collections,
            io_line,
            writes: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }
}

impl StorePort for FakeStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(self
            .collections
            .get(collection)
            .and_then(|records| records.iter().find(|record| record.id == id))
            .cloned())
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        if self.io_line.is_some() {
            return Err(io_error(self.io_line.unwrap_or(1)));
        }
        Ok(self
            .collections
            .get(collection)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|record| predicate(record))
            .collect())
    }
    fn insert(
        &self,
        _collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.writes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(DurableCommit {
            value: StoredRecord {
                id: record.id.clone(),
                version: 1,
                fields: record.fields.clone(),
            },
        })
    }
    fn update(
        &self,
        _collection: &str,
        id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.writes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(error(ErrorCode::NotFound, id))
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Ok(DurableCommit { value: Vec::new() })
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.writes
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(DurableCommit { value: false })
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Ok(Vec::new())
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Ok(DurableCommit { value: Vec::new() })
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Ok(Box::new(FakeLock))
    }
}

struct FakeAudit {
    records: Vec<AuditRecord>,
    io_line: Option<u64>,
}

impl AuditPort for FakeAudit {
    fn read_tail(
        &self,
        limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        if let Some(line) = self.io_line {
            return Err(io_error(line));
        }
        Ok(self.records[self.records.len().saturating_sub(limit)..].to_vec())
    }
    fn read_since(
        &self,
        after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        if let Some(line) = self.io_line {
            return Err(io_error(line));
        }
        Ok(self
            .records
            .iter()
            .filter(|record| record.seq > after_seq)
            .cloned()
            .collect())
    }

    fn append(
        &self,
        _event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        Err(error(ErrorCode::Unsupported, "fake audit"))
    }
    fn verify(
        &self,
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Ok(AuditVerification {
            ok: true,
            count: 0,
            broken_at: None,
            file: None,
            seq: None,
            reason: None,
        })
    }
    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Ok(AuditArchiveResult { moved: Vec::new() })
    }
}

struct FakeFilesystem;

impl FilesystemPort for FakeFilesystem {
    fn allocate_disposable_copy(
        &self,
        _source: &AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
        Err(error(ErrorCode::Unsupported, "fake filesystem"))
    }

    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        Err(error(ErrorCode::Unsupported, "fake filesystem"))
    }
    fn real_path(&self, _path: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
        Err(error(ErrorCode::Unsupported, "fake filesystem"))
    }
    fn readable_dir(&self, _path: &std::path::Path) -> Result<bool, WeftonError> {
        Ok(false)
    }

    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(error(ErrorCode::Unsupported, "fake filesystem"))
    }
    fn acquire(
        &self,
        _request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Err(error(ErrorCode::Unsupported, "fake filesystem"))
    }
}

struct FakeCredentials;

impl CredentialPort for FakeCredentials {
    fn save(
        &self,
        _context: &UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(error(ErrorCode::Unsupported, "fake credentials"))
    }
    fn acquire(
        &self,
        _reference: &CredentialReference,
        _context: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        Err(error(ErrorCode::Unsupported, "fake credentials"))
    }
}

struct FakeState {
    store: FakeStore,
    projects: BTreeMap<String, FakeStore>,
    opened: Arc<std::sync::Mutex<Vec<String>>>,
    audit: FakeAudit,
    filesystem: FakeFilesystem,
    credentials: FakeCredentials,
}

impl StatePorts for FakeState {
    fn project_store(&self, project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        self.opened
            .lock()
            .map_err(|_| error(ErrorCode::IoError, "fake lock"))?
            .push(project_id.to_string());
        self.projects
            .get(project_id)
            .map(|store| store as &dyn StorePort)
            .ok_or_else(|| error(ErrorCode::NotFound, "project not found"))
    }

    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        &self.filesystem
    }
    fn credentials(&self) -> &dyn CredentialPort {
        &self.credentials
    }
}

pub(super) fn service(
    collections: BTreeMap<String, Vec<StoredRecord>>,
    io_line: Option<u64>,
) -> wefton_agents::stats_insights::StatsInsights {
    service_counted(collections, io_line).0
}

pub(super) fn service_counted(
    collections: BTreeMap<String, Vec<StoredRecord>>,
    io_line: Option<u64>,
) -> (
    wefton_agents::stats_insights::StatsInsights,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
) {
    let (service, writes, _) = service_tracked(collections, io_line);
    (service, writes)
}

pub(super) fn service_tracked(
    mut collections: BTreeMap<String, Vec<StoredRecord>>,
    io_line: Option<u64>,
) -> (
    wefton_agents::stats_insights::StatsInsights,
    Arc<std::sync::atomic::AtomicUsize>,
    Arc<std::sync::Mutex<Vec<String>>>,
) {
    let records = collections
        .remove("audit")
        .unwrap_or_default()
        .into_iter()
        .enumerate()
        .map(|(index, record)| {
            let mut fields = record.fields;
            let action = match fields.remove("action") {
                Some(JsonValue::String(value)) => value,
                _ => String::new(),
            };
            let scope = fields.remove("scope").unwrap_or(JsonValue::Null);
            AuditRecord {
                seq: index as u64 + 1,
                ts: std::time::SystemTime::UNIX_EPOCH,
                actor: String::new(),
                action,
                scope,
                correlation_id: JsonValue::Null,
                data: JsonValue::Object(fields),
                prev_hash: String::new(),
                hash: String::new(),
                raw: wefton_foundation::core_error::JsonValue::Null,
            }
        })
        .collect();
    let store = FakeStore::new(collections.clone(), None);
    let writes = store.writes.clone();
    let projects = BTreeMap::new();
    let opened = Arc::new(std::sync::Mutex::new(Vec::new()));
    let state = Arc::new(FakeState {
        store,
        projects,
        opened: opened.clone(),
        audit: FakeAudit { records, io_line },
        filesystem: FakeFilesystem,
        credentials: FakeCredentials,
    });
    (stats_insights(state), writes, opened)
}

pub(super) fn demo_collections() -> BTreeMap<String, Vec<StoredRecord>> {
    let mut collections = empty_collections();
    push_record(&mut collections, "projects", project("P", "Demo"));
    collections
}

pub(super) fn request_for(project: &str, actor: &str) -> InsightsRequest {
    InsightsRequest {
        project_id: project.to_string(),
        actor: actor.to_string(),
        since: None,
        group_by: vec![InsightsGroupBy::Runtime],
        min_sample: 0,
        now: std::time::UNIX_EPOCH,
    }
}

pub(super) fn review_event(id: &str, task: &str, verdict: &str) -> StoredRecord {
    audit_event(
        id,
        "task.review",
        "P",
        vec![("taskId", s(task)), ("verdict", s(verdict))],
    )
}

pub(super) fn review_task(id: &str) -> StoredRecord {
    record(id, vec![("project_id", s("P"))])
}

pub(super) fn project(pid: &str, name: &str) -> StoredRecord {
    record(pid, vec![("name", s(name)), ("project_id", s(pid))])
}

pub(super) fn agent(id: &str, pid: &str, role: &str) -> StoredRecord {
    record(id, vec![("project_id", s(pid)), ("role", s(role))])
}

pub(super) fn audit_event(
    id: &str,
    action: &str,
    pid: &str,
    fields: Vec<(&str, JsonValue)>,
) -> StoredRecord {
    let mut entries = vec![("action", s(action)), ("projectId", s(pid))];
    entries.extend(fields);
    record(id, entries)
}

pub(super) fn push_record(
    collections: &mut BTreeMap<String, Vec<StoredRecord>>,
    name: &str,
    value: StoredRecord,
) {
    if let Some(records) = collections.get_mut(name) {
        records.push(value);
    }
}

pub(super) fn set_records(
    collections: &mut BTreeMap<String, Vec<StoredRecord>>,
    name: &str,
    value: Vec<StoredRecord>,
) {
    collections.insert(name.to_string(), value);
}

pub(super) fn empty_collections() -> BTreeMap<String, Vec<StoredRecord>> {
    let mut collections = BTreeMap::new();
    collections.insert("projects".to_string(), Vec::new());
    collections.insert("agents".to_string(), Vec::new());
    collections.insert("audit".to_string(), Vec::new());
    collections.insert("tasks".to_string(), Vec::new());
    collections
}
