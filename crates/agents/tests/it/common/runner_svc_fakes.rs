use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use wefton_execution_ports::isolation_backend::IsolationBackend;
use wefton_feature_ports::sessions::SessionService;
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::store::{
    DurableCommit, InsertRecord, StatePorts, StorePort, StoredRecord, VersionedPatch,
};

#[derive(Default)]
pub struct MemStore {
    writer: Mutex<()>,
    data: Mutex<BTreeMap<String, BTreeMap<String, StoredRecord>>>,
    audit_events: Mutex<Vec<wefton_state_ports::audit::AuditRecord>>,
    fail_list: Mutex<Vec<String>>,
    fail_get: Mutex<Vec<String>>,
    /// Batch commits touching one of these collections fail; empty: no limit.
    fail_batch_touching: Mutex<Vec<String>>,
    /// Writes left before every further one fails; `None`: no limit.
    writes_left: Mutex<Option<usize>>,
    locks: Arc<(Mutex<BTreeSet<PathBuf>>, Condvar)>,
}

struct MemLock {
    locks: Arc<(Mutex<BTreeSet<PathBuf>>, Condvar)>,
    path: PathBuf,
}

impl Drop for MemLock {
    fn drop(&mut self) {
        self.locks.0.lock().unwrap().remove(&self.path);
        self.locks.1.notify_all();
    }
}

impl wefton_state_ports::store::AdvisoryLock for MemLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        drop(self);
        Ok(())
    }
}

impl MemStore {
    /// The process dies after `count` more writes; `None` brings it back.
    #[allow(dead_code)]
    pub fn die_after(&self, count: Option<usize>) {
        *self.writes_left.lock().unwrap() = count;
    }

    fn alive(&self) -> Result<(), WeftonError> {
        match self.writes_left.lock().unwrap().as_mut() {
            Some(0) => Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::IoError,
                message: "the process died".into(),
                details: BTreeMap::new(),
            }),
            Some(left) => {
                *left -= 1;
                Ok(())
            }
            None => Ok(()),
        }
    }

    #[allow(dead_code)]
    pub fn push_audit(&self, event: wefton_state_ports::audit::AuditRecord) {
        self.audit_events.lock().unwrap().push(event);
    }

    pub fn coll(&self, name: &str) -> BTreeMap<String, StoredRecord> {
        self.data
            .lock()
            .unwrap()
            .get(name)
            .cloned()
            .unwrap_or_default()
    }

    pub fn put(&self, collection: &str, record: StoredRecord) {
        let _writer = self.writer.lock().unwrap();
        self.data
            .lock()
            .unwrap()
            .entry(collection.to_string())
            .or_default()
            .insert(record.id.clone(), record);
    }

    pub fn get_rec(&self, collection: &str, id: &str) -> Option<StoredRecord> {
        self.data
            .lock()
            .unwrap()
            .get(collection)
            .and_then(|c| c.get(id))
            .cloned()
    }

    /// Makes the next `list` calls on `collection` fail, so tests can induce a
    /// real store read failure through the production path.
    #[allow(dead_code)]
    pub fn restore_list(&self, collection: &str) {
        self.fail_list
            .lock()
            .unwrap()
            .retain(|name| name != collection);
    }
    #[allow(dead_code)]
    pub fn fail_list_for(&self, collection: &str) {
        self.fail_list.lock().unwrap().push(collection.to_string());
    }
    /// Makes the next `get` calls on `collection` fail, so tests can induce
    /// a real store read failure through the production path.
    #[allow(dead_code)]
    pub fn restore_get(&self, collection: &str) {
        self.fail_get
            .lock()
            .unwrap()
            .retain(|name| name != collection);
    }
    #[allow(dead_code)]
    pub fn fail_get_for(&self, collection: &str) {
        self.fail_get.lock().unwrap().push(collection.to_string());
    }
    /// Makes batch commits that touch `collection` fail, so tests can fail
    /// a settlement commit while other batches (like the leader notice)
    /// still land. Single-row writes are unaffected.
    #[allow(dead_code)]
    pub fn fail_batches_touching(&self, collection: &str) {
        self.fail_batch_touching
            .lock()
            .unwrap()
            .push(collection.to_string());
    }
    #[allow(dead_code)]
    pub fn heal_batches(&self) {
        self.fail_batch_touching.lock().unwrap().clear();
    }
}

impl StorePort for MemStore {
    fn commit_audited_at_head(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
        _obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.commit_batch(changes)
    }
    fn run_project_command(
        &self,
        _project: &str,
        _review: bool,
        _decides: Option<&[&str]>,
        op: &mut dyn FnMut() -> Result<(), WeftonError>,
    ) -> Result<(), WeftonError> {
        let before = self.data.lock().unwrap().clone();
        let result = op();
        if result.is_err() {
            *self.data.lock().unwrap() = before;
        }
        result
    }

    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    /// The audit line of an audited change is not kept; the changes apply
    /// like a batch, with the same version checks.
    fn commit_batch(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
    ) -> Result<DurableCommit<()>, WeftonError> {
        use wefton_foundation::core_error::ErrorCode;
        use wefton_state_ports::store::AuditedChange;

        // Death strikes one batch like one write, every batch: stages
        // and settles commit in batches, so a death that spared them
        // could never land mid-settle, and a death that spared the
        // leader notice would let a dead store still tell it. Tests
        // that fail the settle while the leader hears it refuse only
        // the settle batches (fail_batches_touching), never the death.
        // Before the writer lock, like the single writes: the death
        // check first, then the locks, everywhere.
        self.alive()?;
        let _writer = self.writer.lock().unwrap();
        let conflict = || WeftonError {
            code: ErrorCode::Conflict,
            message: "batch conflict".into(),
            details: BTreeMap::new(),
        };
        // Journal CRUD uses the logical name. Audited batches carry its SQLite name.
        let logical = |name: &str| match name {
            "tasks-messages-recovery" => "tasks_messages_recovery".to_owned(),
            _ => name.to_owned(),
        };
        let failing = self.fail_batch_touching.lock().unwrap().clone();
        if !failing.is_empty()
            && changes.iter().any(|change| {
                let name = match change {
                    AuditedChange::Insert { collection, .. }
                    | AuditedChange::Replace { collection, .. }
                    | AuditedChange::Delete { collection, .. } => logical(collection),
                    _ => String::new(),
                };
                failing.iter().any(|wanted| name == logical(wanted))
            })
        {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "injected batch failure".into(),
                details: BTreeMap::new(),
            });
        }
        let mut data = self.data.lock().unwrap();
        let mut staged = data.clone();
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    let rows = staged.entry(logical(collection)).or_default();
                    if rows.contains_key(&record.id) {
                        return Err(conflict());
                    }
                    rows.insert(
                        record.id.clone(),
                        StoredRecord {
                            id: record.id.clone(),
                            version: 1,
                            fields: record.fields.clone(),
                        },
                    );
                }
                AuditedChange::Replace { collection, record } => {
                    let row = staged
                        .get_mut(&logical(collection))
                        .and_then(|rows| rows.get_mut(&record.id))
                        .filter(|row| row.version == record.version)
                        .ok_or_else(conflict)?;
                    row.fields.clone_from(&record.fields);
                    row.version += 1;
                }
                AuditedChange::Delete {
                    collection,
                    id,
                    version,
                } => {
                    let rows = staged.get_mut(&logical(collection)).ok_or_else(conflict)?;
                    if rows.get(id).is_none_or(|row| row.version != *version) {
                        return Err(conflict());
                    }
                    rows.remove(id);
                }
                _ => panic!("unexpected change in runner test batch"),
            }
        }
        *data = staged;
        Ok(DurableCommit { value: () })
    }

    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        if self
            .fail_get
            .lock()
            .unwrap()
            .iter()
            .any(|name| name == collection)
        {
            return Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::IoError,
                message: "injected get failure".into(),
                details: BTreeMap::from([(
                    "reason".to_string(),
                    wefton_foundation::core_error::JsonValue::String("injected_get_failure".into()),
                )]),
            });
        }
        Ok(self.get_rec(collection, id))
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        if self
            .fail_list
            .lock()
            .unwrap()
            .iter()
            .any(|name| name == collection)
        {
            return Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::IoError,
                message: "injected list failure".into(),
                details: BTreeMap::from([(
                    "reason".to_string(),
                    wefton_foundation::core_error::JsonValue::String(
                        "injected_list_failure".into(),
                    ),
                )]),
            });
        }
        let mut out: Vec<StoredRecord> = self
            .coll(collection)
            .into_values()
            .filter(|r| predicate(r))
            .collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(out)
    }

    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.alive()?;
        let _writer = self.writer.lock().unwrap();
        let mut failures = self.fail_list.lock().unwrap();
        if let Some(index) = failures
            .iter()
            .position(|name| name == &format!("insert:{collection}"))
        {
            failures.remove(index);
            return Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::IoError,
                message: "injected insert failure".into(),
                details: BTreeMap::new(),
            });
        }
        drop(failures);
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        let mut data = self.data.lock().unwrap();
        let coll = data.entry(collection.to_string()).or_default();
        if coll.contains_key(&record.id) {
            return Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Conflict,
                message: "exists".into(),
                details: BTreeMap::new(),
            });
        }
        coll.insert(record.id.clone(), stored.clone());
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        expected: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.alive()?;
        let _writer = self.writer.lock().unwrap();
        let mut current = self.get_rec(collection, id).ok_or_else(|| WeftonError {
            code: wefton_foundation::core_error::ErrorCode::NotFound,
            message: "missing".into(),
            details: BTreeMap::new(),
        })?;
        if expected.is_some_and(|version| version != current.version) {
            return Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Conflict,
                message: "version".into(),
                details: BTreeMap::new(),
            });
        }
        let next = mutator(&mut current)?;
        let mut stored = next.unwrap_or(current);
        stored.version += 1;
        self.data
            .lock()
            .unwrap()
            .entry(collection.into())
            .or_default()
            .insert(id.into(), stored.clone());
        Ok(DurableCommit { value: stored })
    }

    fn update_with_snapshot(
        &self,
        collection: &str,
        id: &str,
        expected: u64,
        mutator: &mut wefton_state_ports::store::SnapshotMutator<'_>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.update(collection, id, Some(expected), &mut |record| {
            mutator(record, wefton_state_ports::store::RecordReader::Store(self))
        })
    }

    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Ok(DurableCommit { value: vec![] })
    }

    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.alive()?;
        let _writer = self.writer.lock().unwrap();
        let mut data = self.data.lock().unwrap();
        let Some(coll) = data.get_mut(collection) else {
            return Ok(DurableCommit { value: false });
        };
        if let (Some(expected), Some(record)) = (expected_version, coll.get(id))
            && expected != record.version
        {
            return Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Conflict,
                message: "version".into(),
                details: BTreeMap::new(),
            });
        }
        Ok(DurableCommit {
            value: coll.remove(id).is_some(),
        })
    }

    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Ok(vec![])
    }

    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Ok(DurableCommit { value: vec![] })
    }

    fn acquire_file_lock(
        &self,
        lock_file: &Path,
        options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        let started = std::time::Instant::now();
        let mut held = self.locks.0.lock().unwrap();
        while held.contains(lock_file) {
            let remaining = options.timeout.saturating_sub(started.elapsed());
            if remaining.is_zero() {
                // The shape the file store gives on a lock timeout.
                return Err(WeftonError {
                    code: wefton_foundation::core_error::ErrorCode::IoError,
                    message: "advisory lock failed".into(),
                    details: BTreeMap::from([
                        (
                            "reason".into(),
                            wefton_foundation::core_error::JsonValue::String("lock_timeout".into()),
                        ),
                        (
                            "retryable".into(),
                            wefton_foundation::core_error::JsonValue::Bool(true),
                        ),
                    ]),
                });
            }
            held = self.locks.1.wait_timeout(held, remaining).unwrap().0;
        }
        held.insert(lock_file.to_path_buf());
        Ok(Box::new(MemLock {
            locks: self.locks.clone(),
            path: lock_file.to_path_buf(),
        }))
    }
}

pub struct MemState {
    pub store: MemStore,
}

impl StatePorts for MemState {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }

    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(&self.store)
    }

    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        &self.store
    }

    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        &NO_PORTS
    }

    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        &NO_PORTS
    }
}

fn unavailable() -> WeftonError {
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "unavailable".into(),
        details: BTreeMap::new(),
    }
}

struct NoPorts;
static NO_PORTS: NoPorts = NoPorts;

impl wefton_state_ports::audit::AuditPort for NoPorts {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        Vec<wefton_state_ports::audit::AuditRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unavailable())
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        Vec<wefton_state_ports::audit::AuditRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unavailable())
    }
    fn append(
        &self,
        _event: &wefton_state_ports::audit::SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, wefton_foundation::core_error::WeftonError>
    {
        Err(unavailable())
    }
    fn verify(
        &self,
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        wefton_state_ports::audit::AuditVerification,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unavailable())
    }
    fn archive(
        &self,
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        wefton_state_ports::audit::AuditArchiveResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unavailable())
    }
}

impl wefton_state_ports::audit::AuditPort for MemStore {
    fn read_tail(
        &self,
        limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        let events = self.audit_events.lock().unwrap();
        Ok(events[events.len().saturating_sub(limit)..].to_vec())
    }

    fn read_since(
        &self,
        after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        Ok(self
            .audit_events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| event.seq > after_seq)
            .cloned()
            .collect())
    }

    fn append(
        &self,
        event: &wefton_state_ports::audit::SanitizedAuditEvent,
        on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
        wefton_state_ports::audit::AuditPort::append(&NO_PORTS, event, on_read)
    }

    fn verify(
        &self,
        options: &wefton_state_ports::audit::AuditVerifyOptions,
        on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        wefton_state_ports::audit::AuditPort::verify(&NO_PORTS, options, on_read)
    }

    fn archive(
        &self,
        request: &wefton_state_ports::audit::AuditArchiveRequest,
        on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        wefton_state_ports::audit::AuditPort::archive(&NO_PORTS, request, on_read)
    }
}

impl wefton_state_ports::filesystem::FilesystemPort for NoPorts {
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
    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, wefton_foundation::core_error::WeftonError>
    {
        Err(unavailable())
    }
    fn real_path(
        &self,
        _path: &std::path::Path,
    ) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
        Err(unavailable())
    }
    fn readable_dir(
        &self,
        _path: &std::path::Path,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        Err(unavailable())
    }
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::PinnedEntry>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unavailable())
    }
    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unavailable())
    }
}

impl wefton_state_ports::credentials::CredentialPort for NoPorts {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<
            wefton_state_ports::credentials::CredentialReference,
        >,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unavailable())
    }
    fn acquire(
        &self,
        _reference: &wefton_state_ports::credentials::CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<
        Box<dyn wefton_state_ports::credentials::CredentialLease>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unavailable())
    }
}

pub struct NoBackend;
impl IsolationBackend for NoBackend {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        Err(unavailable())
    }
    fn probe(
        &self,
        _request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<wefton_contracts::platform_records::BackendProbeResult, WeftonError> {
        Err(unavailable())
    }

    fn spawn(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        use wefton_contracts::platform_records::{
            BackendLaunchResult, PlatformError, PlatformErrorClass,
        };
        BackendLaunchResult::Refused(Box::new(PlatformError {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            class: PlatformErrorClass::Unsupported,
            reason_code: "unsupported".into(),
            retryable: false,
            phase: "spawn".into(),
            deadline_exceeded: false,
            owned_identity: None,
            message_key: "unsupported".into(),
            message_args: BTreeMap::new(),
            remedy_key: "unsupported".into(),
        }))
    }

    fn network_apply(
        &self,
        _request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult, WeftonError> {
        Err(unavailable())
    }

    fn exec_bounded(
        &self,
        _request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::BoundedExecResult, WeftonError> {
        Err(unavailable())
    }
}

pub struct NoSessions;
impl SessionService for NoSessions {
    fn session_command(
        &self,
        _command: &wefton_feature_ports::sessions::SessionCommand,
    ) -> Result<(), WeftonError> {
        Ok(())
    }

    fn start_turn(
        &self,
        _request: &wefton_contracts::turn_contract::TurnRequest,
        _on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
        Err(unavailable())
    }

    fn cancel_turn(
        &self,
        _request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<wefton_contracts::turn_contract::CloseResult, WeftonError> {
        Err(unavailable())
    }

    fn close_session(
        &self,
        _request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> Result<wefton_contracts::turn_contract::CloseResult, WeftonError> {
        Err(unavailable())
    }

    fn assemble_prompt(
        &self,
        _session_id: &str,
    ) -> Result<wefton_feature_ports::sessions::PromptAssembly, WeftonError> {
        Err(unavailable())
    }

    fn claim_work(
        &self,
        _identity: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Result<wefton_contracts::platform_tree_records::WorkClaimResult, WeftonError> {
        Err(unavailable())
    }

    fn latest_event(
        &self,
        _project_id: &str,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageLifecycleEvent, WeftonError> {
        Err(unavailable())
    }

    fn run_durations(
        &self,
        _project_id: &str,
        _run_ids: &[String],
    ) -> Result<Vec<wefton_feature_ports::sessions::RunDuration>, WeftonError> {
        Err(unavailable())
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, wefton_foundation::core_error::WeftonError>
    {
        Err(unavailable())
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, wefton_foundation::core_error::WeftonError>
    {
        Err(unavailable())
    }
    fn run_status(
        &self,
        _run_id: &str,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, wefton_foundation::core_error::WeftonError>
    {
        Err(unavailable())
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, wefton_foundation::core_error::WeftonError>
    {
        Err(unavailable())
    }
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<
        Vec<wefton_feature_ports::sessions::RunListRow>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unavailable())
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(unavailable())
    }
    fn stop_session(
        &self,
        _agent: &str,
        _actor: &str,
        _project: Option<&str>,
        _grace: Option<std::time::Duration>,
        _force_unconfirmed: bool,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(unavailable())
    }
    fn runner_status(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(unavailable())
    }
}

pub struct TestClock {
    pub state: std::sync::Arc<MemState>,
    pub sleeps: Mutex<Vec<u64>>,
}

impl wefton_execution_ports::clock::ClockPort for TestClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + Duration::from_millis(200_000)
    }

    fn sleep(&self, ms: u64) {
        let _ = &self.state;
        self.sleeps.lock().unwrap().push(ms);
    }

    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(unavailable())
    }
}

pub struct TestProbe {
    pub state: std::sync::Arc<MemState>,
    pub always_dead: bool,
}

impl wefton_execution_ports::process::LocalProbePort for TestProbe {
    fn probe_local_executable(
        &self,
        _request: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<wefton_execution_ports::process::LocalProbeResult, WeftonError> {
        Err(unavailable())
    }

    fn is_pid_alive(&self, _pid: u32) -> Result<bool, WeftonError> {
        let _ = (&self.state, self.always_dead);
        Ok(false)
    }
}

pub struct TestHost {
    pub available: bool,
}

impl wefton_execution_ports::runner_host::RunnerHostPort for TestHost {
    fn daemon_spawn_request(
        &self,
        _project_id: &str,
    ) -> Result<wefton_execution_ports::process::ProcessSpawnRequest, WeftonError> {
        Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "runner spawn is unavailable".into(),
            details: BTreeMap::new(),
        })
    }
    fn self_pid(&self) -> Result<u32, WeftonError> {
        if self.available {
            Ok(1000)
        } else {
            Err(WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Unsupported,
                message: "runner own process identity is unavailable".into(),
                details: BTreeMap::new(),
            })
        }
    }
    fn process_start_identity(
        &self,
        _pid: u32,
        _timeout: Duration,
    ) -> Result<Option<std::time::SystemTime>, WeftonError> {
        Ok(Some(std::time::UNIX_EPOCH + Duration::from_millis(10_000)))
    }
    fn terminate_tree(
        &self,
        _pid: u32,
        _expected_start: Option<std::time::SystemTime>,
        _policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _timeout: Duration,
    ) -> Result<wefton_execution_ports::runner_host::RunnerTerminationOutcome, WeftonError> {
        Err(unavailable())
    }
}

pub struct NoProcess;

impl wefton_execution_ports::process::ProcessPort for NoProcess {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        Err(unavailable())
    }
    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        Err(unavailable())
    }
    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        Err(unavailable())
    }
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        Err(unavailable())
    }
    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(unavailable())
    }
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        Err(unavailable())
    }
}

pub struct RecordingHost {
    pub policies: Mutex<Vec<wefton_execution_ports::runner_host::RunnerTerminationPolicy>>,
}
impl wefton_execution_ports::runner_host::RunnerHostPort for RecordingHost {
    fn daemon_spawn_request(
        &self,
        _project_id: &str,
    ) -> Result<wefton_execution_ports::process::ProcessSpawnRequest, WeftonError> {
        Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "runner spawn is unavailable".into(),
            details: BTreeMap::new(),
        })
    }
    fn self_pid(&self) -> Result<u32, WeftonError> {
        Ok(1000)
    }
    fn process_start_identity(
        &self,
        _pid: u32,
        _timeout: Duration,
    ) -> Result<Option<std::time::SystemTime>, WeftonError> {
        Ok(Some(std::time::UNIX_EPOCH + Duration::from_millis(10_000)))
    }
    fn terminate_tree(
        &self,
        _pid: u32,
        _expected_start: Option<std::time::SystemTime>,
        policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _timeout: Duration,
    ) -> Result<wefton_execution_ports::runner_host::RunnerTerminationOutcome, WeftonError> {
        self.policies.lock().unwrap().push(policy);
        Ok(wefton_execution_ports::runner_host::RunnerTerminationOutcome::IdentityUnconfirmed)
    }
}

pub struct UnknownHost;
impl wefton_execution_ports::runner_host::RunnerHostPort for UnknownHost {
    fn daemon_spawn_request(
        &self,
        _project_id: &str,
    ) -> Result<wefton_execution_ports::process::ProcessSpawnRequest, WeftonError> {
        Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "runner spawn is unavailable".into(),
            details: BTreeMap::new(),
        })
    }
    fn self_pid(&self) -> Result<u32, WeftonError> {
        Ok(1000)
    }
    fn process_start_identity(
        &self,
        _pid: u32,
        _timeout: Duration,
    ) -> Result<Option<std::time::SystemTime>, WeftonError> {
        Ok(None)
    }
    fn terminate_tree(
        &self,
        _pid: u32,
        _expected_start: Option<std::time::SystemTime>,
        _policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _timeout: Duration,
    ) -> Result<wefton_execution_ports::runner_host::RunnerTerminationOutcome, WeftonError> {
        Ok(wefton_execution_ports::runner_host::RunnerTerminationOutcome::IdentityUnconfirmed)
    }
}

pub struct ReusedAfterTerminationHost {
    pub terminated: Mutex<bool>,
}
impl wefton_execution_ports::runner_host::RunnerHostPort for ReusedAfterTerminationHost {
    fn daemon_spawn_request(
        &self,
        _project_id: &str,
    ) -> Result<wefton_execution_ports::process::ProcessSpawnRequest, WeftonError> {
        Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "runner spawn is unavailable".into(),
            details: BTreeMap::new(),
        })
    }
    fn self_pid(&self) -> Result<u32, WeftonError> {
        Ok(1000)
    }
    fn process_start_identity(
        &self,
        _pid: u32,
        _timeout: Duration,
    ) -> Result<Option<std::time::SystemTime>, WeftonError> {
        let ms = if *self.terminated.lock().unwrap() {
            20_001
        } else {
            10_000
        };
        Ok(Some(std::time::UNIX_EPOCH + Duration::from_millis(ms)))
    }
    fn terminate_tree(
        &self,
        _pid: u32,
        _expected_start: Option<std::time::SystemTime>,
        _policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _timeout: Duration,
    ) -> Result<wefton_execution_ports::runner_host::RunnerTerminationOutcome, WeftonError> {
        *self.terminated.lock().unwrap() = true;
        Ok(wefton_execution_ports::runner_host::RunnerTerminationOutcome::Terminated)
    }
}

pub struct SharedProbe {
    pub alive: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
impl wefton_execution_ports::process::LocalProbePort for SharedProbe {
    fn probe_local_executable(
        &self,
        _request: &wefton_execution_ports::process::LocalProbeRequest,
    ) -> Result<wefton_execution_ports::process::LocalProbeResult, WeftonError> {
        Err(unavailable())
    }
    fn is_pid_alive(&self, _pid: u32) -> Result<bool, WeftonError> {
        Ok(self.alive.load(std::sync::atomic::Ordering::SeqCst))
    }
}

pub struct ExitClock {
    pub state: std::sync::Arc<MemState>,
    pub alive: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub update_record: bool,
}
impl wefton_execution_ports::clock::ClockPort for ExitClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + Duration::from_millis(200_000)
    }
    fn sleep(&self, _ms: u64) {
        if self.update_record
            && let Some(mut record) = self.state.store.get_rec("runner-control", "p")
        {
            // The daemon's own exit gives its holder up.
            record.version += 1;
            record.fields.insert(
                "holder_pid".into(),
                wefton_foundation::core_error::JsonValue::Null,
            );
            self.state.store.put("runner-control", record);
        }
        self.alive.store(false, std::sync::atomic::Ordering::SeqCst);
    }
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(unavailable())
    }
}

pub struct TerminatingHost {
    pub alive: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub exits: bool,
}
impl wefton_execution_ports::runner_host::RunnerHostPort for TerminatingHost {
    fn daemon_spawn_request(
        &self,
        _project_id: &str,
    ) -> Result<wefton_execution_ports::process::ProcessSpawnRequest, WeftonError> {
        Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "runner spawn is unavailable".into(),
            details: BTreeMap::new(),
        })
    }
    fn self_pid(&self) -> Result<u32, WeftonError> {
        Ok(1000)
    }
    fn process_start_identity(
        &self,
        _pid: u32,
        _timeout: Duration,
    ) -> Result<Option<std::time::SystemTime>, WeftonError> {
        std::time::UNIX_EPOCH
            .checked_add(Duration::from_millis(10_000))
            .map(Some)
            .ok_or_else(|| WeftonError {
                code: wefton_foundation::core_error::ErrorCode::InvalidInput,
                message: "fixture identity time out of range".into(),
                details: BTreeMap::new(),
            })
    }
    fn terminate_tree(
        &self,
        _pid: u32,
        _expected_start: Option<std::time::SystemTime>,
        policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _timeout: Duration,
    ) -> Result<wefton_execution_ports::runner_host::RunnerTerminationOutcome, WeftonError> {
        if policy != wefton_execution_ports::runner_host::RunnerTerminationPolicy::RequireConfirmed
        {
            return Err(unavailable());
        }
        if self.exits {
            self.alive.store(false, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(wefton_execution_ports::runner_host::RunnerTerminationOutcome::Terminated)
    }
}

#[allow(dead_code)]
pub struct LaunchHost;
impl wefton_execution_ports::runner_host::RunnerHostPort for LaunchHost {
    fn daemon_spawn_request(
        &self,
        project_id: &str,
    ) -> Result<wefton_execution_ports::process::ProcessSpawnRequest, WeftonError> {
        Ok(wefton_execution_ports::process::ProcessSpawnRequest {
            controls: wefton_execution_ports::process::SpawnControls::none(),
            command: "wefton".into(),
            argv: vec![
                "runner".into(),
                "start".into(),
                "--no-restart".into(),
                "--project".into(),
                project_id.into(),
                "--actor".into(),
                "human:test".into(),
                "--interval".into(),
                "10".into(),
                "--data-dir".into(),
                "/data".into(),
            ],
            cwd: "/work".into(),
            environment: BTreeMap::new(),
            deadline: wefton_contracts::platform_records::PlatformDeadline {
                operation_id: "launch".into(),
                phase: "spawn".into(),
                remaining_ms: 30_000,
                absolute_not_after_utc: None,
                clock_evidence: wefton_contracts::platform_records::ClockEvidence::Verified,
            },
        })
    }
    fn self_pid(&self) -> Result<u32, WeftonError> {
        Ok(1000)
    }
    fn process_start_identity(
        &self,
        _pid: u32,
        _timeout: Duration,
    ) -> Result<Option<std::time::SystemTime>, WeftonError> {
        Ok(Some(std::time::UNIX_EPOCH))
    }
    fn terminate_tree(
        &self,
        _pid: u32,
        _expected_start: Option<std::time::SystemTime>,
        _policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _timeout: Duration,
    ) -> Result<wefton_execution_ports::runner_host::RunnerTerminationOutcome, WeftonError> {
        Err(unavailable())
    }
}

#[allow(dead_code)]
#[derive(Default)]
pub struct CrashProcess {
    pub calls: Mutex<Vec<(u64, u64)>>,
    pub exit_code: Option<Option<i32>>,
}
impl wefton_execution_ports::process::ProcessPort for CrashProcess {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        self.calls.lock().unwrap().last_mut().unwrap().1 = deadline.remaining_ms;
        Ok(Some(wefton_execution_ports::process::ChildExit {
            exit_code: self.exit_code.unwrap_or(Some(1)),
            signal: None,
        }))
    }
    fn spawn_detached(
        &self,
        request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        use wefton_contracts::platform_tree_records::{
            AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism,
        };
        self.calls
            .lock()
            .unwrap()
            .push((request.deadline.remaining_ms, 0));
        Ok(ProcessTreeIdentity {
            interface_revision: "1".into(),
            schema_version: 1,
            request_id: "request".into(),
            scope: wefton_contracts::platform_records::PlatformScope {
                os: "test".into(),
                user_identity: "test".into(),
                data_dir_identity: "test".into(),
                project_id: Some("p".into()),
            },
            reason_code: "test".into(),
            tree_id: "tree".into(),
            work_identity_ref: "work".into(),
            owner_epoch: 1,
            boot_identity: "boot".into(),
            root_pid: 123,
            root_start_identity: "start".into(),
            supervision_ref: "supervision".into(),
            supervision_mechanism: SupervisionMechanism::Job,
            assignment_status: AssignmentStatus::Verified,
            mechanism_evidence_ref: "evidence".into(),
            lifecycle_claim_ref: "claim".into(),
            backend_invocation_id: "backend".into(),
            launch_version_ref: "launch".into(),
            created_at: std::time::UNIX_EPOCH,
            last_verified_at: std::time::UNIX_EPOCH,
        })
    }
    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        self.calls.lock().unwrap().push((0, 0));
        Err(unavailable())
    }
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        Err(unavailable())
    }
    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        Err(unavailable())
    }
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        Err(unavailable())
    }
}

#[allow(dead_code)]
#[derive(Default)]
pub struct ExpiringClock {
    pub state: Mutex<(u64, usize)>,
}
impl wefton_execution_ports::clock::ClockPort for ExpiringClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + Duration::from_millis(self.state.lock().unwrap().0)
    }
    fn sleep(&self, ms: u64) {
        let mut state = self.state.lock().unwrap();
        state.0 += if state.1 == 0 { 601_000 } else { ms };
        state.1 += 1;
    }
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(unavailable())
    }
}

#[allow(dead_code)]
pub struct WindowClock {
    pub first_age_ms: u64,
    pub state: Mutex<(u64, usize)>,
}
impl wefton_execution_ports::clock::ClockPort for WindowClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + Duration::from_millis(self.state.lock().unwrap().0)
    }
    fn sleep(&self, _ms: u64) {
        let mut state = self.state.lock().unwrap();
        if state.1 == 0 {
            state.0 += self.first_age_ms;
        }
        state.1 += 1;
    }
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(unavailable())
    }
}

#[allow(dead_code)]
pub struct DeadlineHost {
    pub deadline_ms: u64,
}
impl wefton_execution_ports::runner_host::RunnerHostPort for DeadlineHost {
    fn daemon_spawn_request(
        &self,
        project_id: &str,
    ) -> Result<wefton_execution_ports::process::ProcessSpawnRequest, WeftonError> {
        let mut request =
            wefton_execution_ports::runner_host::RunnerHostPort::daemon_spawn_request(
                &LaunchHost,
                project_id,
            )?;
        request.deadline.remaining_ms = self.deadline_ms;
        Ok(request)
    }
    fn self_pid(&self) -> Result<u32, WeftonError> {
        Ok(1000)
    }
    fn process_start_identity(
        &self,
        _pid: u32,
        _timeout: Duration,
    ) -> Result<Option<std::time::SystemTime>, WeftonError> {
        Ok(Some(std::time::UNIX_EPOCH))
    }
    fn terminate_tree(
        &self,
        _pid: u32,
        _expected_start: Option<std::time::SystemTime>,
        _policy: wefton_execution_ports::runner_host::RunnerTerminationPolicy,
        _timeout: Duration,
    ) -> Result<wefton_execution_ports::runner_host::RunnerTerminationOutcome, WeftonError> {
        Err(unavailable())
    }
}

#[allow(dead_code)]
pub struct FixedClock(pub std::time::SystemTime);
impl wefton_execution_ports::clock::ClockPort for FixedClock {
    fn now(&self) -> std::time::SystemTime {
        self.0
    }
    fn sleep(&self, _ms: u64) {}
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(unavailable())
    }
}
