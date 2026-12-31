#[allow(dead_code, unused_imports)]
use std::collections::BTreeMap;
#[allow(dead_code, unused_imports)]
use std::path::PathBuf;
#[allow(dead_code, unused_imports)]
use std::sync::{Arc, Mutex};

#[allow(dead_code, unused_imports)]
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
#[allow(dead_code, unused_imports)]
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
#[allow(dead_code, unused_imports)]
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
#[allow(dead_code, unused_imports)]
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, EntryStat, FilesystemBoundary, FilesystemPort,
    LeaseOptions, OwnedEntry, PinnedEntry,
};
#[allow(dead_code, unused_imports)]
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch,
};
#[allow(dead_code, unused_imports)]
use wefton_usage::pool_sources::{
    CalibrateRequest, PoolSourcesRequest, calibrate, pool_sources, set_pool_sources,
    unset_pool_sources,
};

#[allow(dead_code, unused_imports)]
#[derive(Clone)]
struct MemLock;

#[allow(dead_code, unused_imports)]
impl AdvisoryLock for MemLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

#[allow(dead_code, unused_imports)]
struct MemStore {
    rows: Mutex<Vec<StoredRecord>>,
}

#[allow(dead_code, unused_imports)]
impl MemStore {
    fn new() -> Self {
        Self {
            rows: Mutex::new(Vec::new()),
        }
    }
}

#[allow(dead_code, unused_imports)]
impl StorePort for MemStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, _: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .find(|r| r.id == id)
            .cloned())
    }

    fn list(
        &self,
        _: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|r| predicate(r))
            .cloned()
            .collect())
    }

    fn insert(
        &self,
        _: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        self.rows.lock().unwrap().push(stored.clone());
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        _: &str,
        id: &str,
        _: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut rows = self.rows.lock().unwrap();
        let idx = rows
            .iter()
            .position(|r| r.id == id)
            .ok_or_else(|| WeftonError {
                code: ErrorCode::NotFound,
                message: "missing".into(),
                details: BTreeMap::new(),
            })?;
        let mut rec = rows[idx].clone();
        if let Some(next) = mutator(&mut rec)? {
            rows[idx] = next.clone();
            Ok(DurableCommit { value: next })
        } else {
            Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "conflict".into(),
                details: BTreeMap::new(),
            })
        }
    }

    fn update_many(
        &self,
        _: &str,
        _: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(err_unsupported())
    }

    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> {
        Err(err_unsupported())
    }

    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Ok(Vec::new())
    }

    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(err_unsupported())
    }

    fn acquire_file_lock(
        &self,
        _: &std::path::Path,
        _: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Ok(Box::new(MemLock))
    }
}

#[allow(dead_code, unused_imports)]
struct MemAudit;

std::thread_local! {
    static AUDIT_EVENTS: std::cell::RefCell<Vec<JsonValue>> = const { std::cell::RefCell::new(Vec::new()) };
}

#[allow(dead_code, unused_imports)]
fn audit_events() -> Vec<JsonValue> {
    AUDIT_EVENTS.with(|events| events.borrow().clone())
}

#[allow(dead_code, unused_imports)]
impl AuditPort for MemAudit {
    fn read_tail(&self, _: usize, _: &mut dyn FnMut(u64)) -> Result<Vec<AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }

    fn read_since(&self, _: u64, _: &mut dyn FnMut(u64)) -> Result<Vec<AuditRecord>, WeftonError> {
        Ok(vec![sample_audit()])
    }

    fn append(
        &self,
        event: &SanitizedAuditEvent,
        _: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        let payload = wefton_state_ports::audit::sanitized_audit_event_value(event).clone();
        AUDIT_EVENTS.with(|events| events.borrow_mut().push(payload));
        Ok(sample_audit())
    }

    fn verify(
        &self,
        _: &AuditVerifyOptions,
        _: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(err_unsupported())
    }

    fn archive(
        &self,
        _: &AuditArchiveRequest,
        _: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(err_unsupported())
    }
}

#[allow(dead_code, unused_imports)]
struct MemFs;

#[allow(dead_code, unused_imports)]
struct MemPin;

#[allow(dead_code, unused_imports)]
impl PinnedEntry for MemPin {
    fn identity(&self) -> Option<EntryIdentity> {
        None
    }
    fn check(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn check_parents(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

#[allow(dead_code, unused_imports)]
struct MemCreds;

#[allow(dead_code, unused_imports)]
impl CredentialPort for MemCreds {
    fn save(
        &self,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
        _: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(err_unsupported())
    }

    fn acquire(
        &self,
        _: &CredentialReference,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease + 'static>, WeftonError> {
        Err(err_unsupported())
    }
}

#[allow(dead_code, unused_imports)]
struct MemPorts {
    store: Arc<MemStore>,
}

#[allow(dead_code, unused_imports)]
impl StatePorts for MemPorts {
    fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
        Err(err_unsupported())
    }

    fn store(&self) -> &dyn StorePort {
        self.store.as_ref()
    }
    fn audit(&self) -> &dyn AuditPort {
        &MemAudit
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        &MemFs
    }
    fn credentials(&self) -> &dyn CredentialPort {
        &MemCreds
    }
}

#[allow(dead_code, unused_imports)]
#[derive(Clone)]
struct AuditFixture {
    active: Vec<u8>,
    archived: BTreeMap<PathBuf, Vec<u8>>,
}

#[allow(dead_code, unused_imports)]
#[derive(Clone)]
struct AuditFixtureFs(Arc<AuditFixture>);

#[allow(dead_code, unused_imports)]
struct AuditFixtureBoundary(Arc<AuditFixture>, Mutex<usize>);

#[allow(dead_code, unused_imports)]
struct AuditFixturePin(EntryIdentity);

#[allow(dead_code, unused_imports)]
fn audit_identity(kind: EntryKind) -> EntryIdentity {
    EntryIdentity {
        device: 1,
        inode: 1,
        birth_time: std::time::SystemTime::UNIX_EPOCH,
        kind,
    }
}

#[allow(dead_code, unused_imports)]
impl PinnedEntry for AuditFixturePin {
    fn identity(&self) -> Option<EntryIdentity> {
        Some(self.0.clone())
    }
    fn check(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn check_parents(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

#[allow(dead_code, unused_imports)]
impl FilesystemPort for AuditFixtureFs {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn entry_stat(&self, _: &std::path::Path) -> Result<EntryStat, WeftonError> {
        Err(err_unsupported())
    }

    fn real_path(&self, path: &std::path::Path) -> Result<PathBuf, WeftonError> {
        if path.file_name().is_some_and(|name| name == "alias") {
            Ok(path.with_file_name("source"))
        } else {
            Ok(path.to_path_buf())
        }
    }

    fn readable_dir(&self, _: &std::path::Path) -> Result<bool, WeftonError> {
        Ok(false)
    }

    fn checked_path(
        &self,
        path: &std::path::Path,
        _: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        let name = path.file_name().and_then(|name| name.to_str());
        if (path.starts_with("/legacy 空") && name == Some("audit.log"))
            || (path.starts_with("/neither 空")
                && matches!(name, Some("audit.log" | "audit.jsonl")))
        {
            return Ok(Box::new(MemPin));
        }
        let kind = if matches!(name, Some("audit.log" | "audit.jsonl"))
            && !path.starts_with("/directory-log")
        {
            EntryKind::File
        } else {
            EntryKind::Directory
        };
        Ok(Box::new(AuditFixturePin(audit_identity(kind))))
    }

    fn acquire(&self, _: &AcquisitionRequest) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Ok(Box::new(AuditFixtureBoundary(
            self.0.clone(),
            Mutex::new(0),
        )))
    }
}

#[allow(dead_code, unused_imports)]
impl FilesystemBoundary for AuditFixtureBoundary {
    fn new_child_destination(
        &self,
        _relative: &std::path::Path,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::RenameDestination>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "new_child_destination is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn read_link(&self, _: &std::path::Path) -> Result<Option<PathBuf>, WeftonError> {
        Err(err_unsupported())
    }

    fn create_symlink(
        &self,
        _: &std::path::Path,
        _: &std::path::Path,
        _: bool,
    ) -> Result<(), WeftonError> {
        Err(err_unsupported())
    }

    fn remove_link(&self, _: &std::path::Path) -> Result<(), WeftonError> {
        Err(err_unsupported())
    }

    fn remove_tree(&self, _: &std::path::Path) -> Result<(), WeftonError> {
        Err(err_unsupported())
    }

    fn identity(&self) -> EntryIdentity {
        audit_identity(EntryKind::Directory)
    }
    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn lease(
        &self,
        _: &std::path::Path,
        _: &LeaseOptions,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(err_unsupported())
    }
    fn stat(&self, path: &std::path::Path) -> Result<Option<EntryIdentity>, WeftonError> {
        Ok(
            (path == std::path::Path::new("audit-archive") && !self.0.archived.is_empty())
                .then(|| audit_identity(EntryKind::Directory)),
        )
    }
    fn list(&self, path: &std::path::Path) -> Result<Vec<PathBuf>, WeftonError> {
        if path == std::path::Path::new("") {
            let mut calls = self.1.lock().unwrap();
            *calls += 1;
            let mut names: Vec<PathBuf> = self
                .0
                .archived
                .keys()
                .filter_map(|key| key.strip_prefix("root").ok().map(PathBuf::from))
                .collect();
            if *calls > 1
                && self
                    .0
                    .archived
                    .contains_key(std::path::Path::new("__change__"))
            {
                names.push(PathBuf::from("audit-4-4.jsonl"));
            }
            Ok(names)
        } else if path == std::path::Path::new("audit-archive") {
            Ok(self
                .0
                .archived
                .keys()
                .filter(|key| !key.starts_with("root"))
                .cloned()
                .collect())
        } else {
            Err(err_unsupported())
        }
    }
    fn read(&self, path: &std::path::Path) -> Result<Vec<u8>, WeftonError> {
        if path == std::path::Path::new("audit.log") || path == std::path::Path::new("audit.jsonl")
        {
            if self.0.active == b"unreadable" {
                return Err(err_unsupported());
            }
            return Ok(self.0.active.clone());
        }
        let name = path
            .file_name()
            .map(PathBuf::from)
            .ok_or_else(err_unsupported)?;
        let key = if path.parent() == Some(std::path::Path::new("audit-archive")) {
            name
        } else {
            PathBuf::from("root").join(name)
        };
        self.0
            .archived
            .get(&key)
            .cloned()
            .ok_or_else(err_unsupported)
    }
    fn create_file(
        &self,
        _: &std::path::Path,
        _: &[u8],
        _: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Err(err_unsupported())
    }
    fn create_directory(&self, _: &std::path::Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Err(err_unsupported())
    }
    fn acquire_owned(
        &self,
        _: &std::path::Path,
        _: &EntryIdentity,
        _: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Err(err_unsupported())
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

#[allow(dead_code, unused_imports)]
fn err_unsupported() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "unsupported".into(),
        details: BTreeMap::new(),
    }
}

#[allow(dead_code, unused_imports)]
fn sample_audit() -> AuditRecord {
    AuditRecord {
        seq: 1,
        ts: std::time::SystemTime::UNIX_EPOCH,
        actor: "human:t".into(),
        action: "session.turn".into(),
        scope: JsonValue::Null,
        correlation_id: JsonValue::Null,
        data: JsonValue::Null,
        prev_hash: "h".into(),
        hash: "h".into(),
        raw: wefton_foundation::core_error::JsonValue::Null,
    }
}

#[allow(dead_code, unused_imports)]
fn fixture() -> wefton_usage::pool_sources::PoolSources {
    let store = Arc::new(MemStore::new());
    let ports = Arc::new(MemPorts { store });
    let fs = AuditFixtureFs(Arc::new(AuditFixture {
        active: Vec::new(),
        archived: BTreeMap::new(),
    }));
    pool_sources(ports, Arc::new(fs))
}

#[allow(dead_code, unused_imports)]
fn reason(err: &WeftonError) -> Option<&str> {
    err.details.get("reason").and_then(|v| match v {
        JsonValue::String(s) => Some(s.as_str()),
        _ => None,
    })
}

