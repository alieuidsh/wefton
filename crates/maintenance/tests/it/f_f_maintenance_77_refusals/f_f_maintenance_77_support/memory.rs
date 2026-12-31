use super::*;
pub struct MemStore {
    pub listing: std::sync::Mutex<Option<std::sync::Arc<std::sync::Barrier>>>,
    pub fail_rollback: std::sync::atomic::AtomicBool,
    pub fail_maintenance_lock: std::sync::atomic::AtomicBool,
    /// When set, the next `get` fails once with `IoError`, so the claim path
    /// reports `host_retention_claim_unreadable`.
    pub fail_get: std::sync::atomic::AtomicBool,
    records: std::sync::Mutex<
        std::collections::HashMap<(String, String), wefton_state_ports::store::StoredRecord>,
    >,
}

impl MemStore {
    pub fn new() -> Self {
        Self {
            records: Default::default(),
            listing: Default::default(),
            fail_rollback: Default::default(),
            fail_maintenance_lock: Default::default(),
            fail_get: Default::default(),
        }
    }
}

impl Default for MemStore {
    fn default() -> Self {
        Self::new()
    }
}

fn mem_error(
    code: wefton_foundation::core_error::ErrorCode,
    message: &str,
) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code,
        message: message.to_string(),
        details: std::collections::BTreeMap::new(),
    }
}

impl wefton_state_ports::store::StorePort for MemStore {
    fn get(
        &self,
        collection: &str,
        id: &str,
    ) -> Result<
        Option<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        if self.fail_get.swap(false, Ordering::SeqCst) {
            return Err(mem_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                "injected get failure",
            ));
        }
        Ok(self
            .records
            .lock()
            .unwrap()
            .get(&(collection.to_string(), id.to_string()))
            .cloned())
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
    ) -> Result<
        Vec<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        if collection == "projects" {
            let hook = self.listing.lock().unwrap().take();
            if let Some(barrier) = hook {
                barrier.wait();
                barrier.wait();
            }
        }
        Ok(self
            .records
            .lock()
            .unwrap()
            .iter()
            .filter(|((coll, _), _)| coll == collection)
            .map(|(_, record)| record.clone())
            .filter(|record| predicate(record))
            .collect())
    }
    fn insert(
        &self,
        collection: &str,
        record: &wefton_state_ports::store::InsertRecord,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        let mut records = self.records.lock().unwrap();
        let key = (collection.to_string(), record.id.clone());
        if records.contains_key(&key) {
            return Err(mem_error(
                wefton_foundation::core_error::ErrorCode::Conflict,
                "record already exists",
            ));
        }
        let stored = wefton_state_ports::store::StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        records.insert(key, stored.clone());
        Ok(wefton_state_ports::store::DurableCommit { value: stored })
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(
            &mut wefton_state_ports::store::StoredRecord,
        ) -> Result<
            Option<wefton_state_ports::store::StoredRecord>,
            wefton_foundation::core_error::WeftonError,
        >,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        if expected_version == Some(2) && self.fail_rollback.swap(false, Ordering::SeqCst) {
            return Err(mem_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                "rollback",
            ));
        }
        let mut records = self.records.lock().unwrap();
        let key = (collection.to_string(), id.to_string());
        let current = records.get(&key).cloned().ok_or_else(|| {
            mem_error(
                wefton_foundation::core_error::ErrorCode::NotFound,
                "record not found",
            )
        })?;
        if let Some(expected) = expected_version
            && current.version != expected
        {
            return Err(mem_error(
                wefton_foundation::core_error::ErrorCode::Conflict,
                "version mismatch",
            ));
        }
        let mut draft = current.clone();
        let next = mutator(&mut draft)?.unwrap_or(draft);
        let committed = wefton_state_ports::store::StoredRecord {
            id: id.to_string(),
            version: current.version + 1,
            fields: next.fields,
        };
        records.insert(key, committed.clone());
        Ok(wefton_state_ports::store::DurableCommit { value: committed })
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(mem_error(
            wefton_foundation::core_error::ErrorCode::Unsupported,
            "mem store has no update_many",
        ))
    }
    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<bool>,
        wefton_foundation::core_error::WeftonError,
    > {
        let mut records = self.records.lock().unwrap();
        let key = (collection.to_string(), id.to_string());
        let Some(record) = records.get(&key) else {
            return Ok(wefton_state_ports::store::DurableCommit { value: false });
        };
        if let Some(expected) = expected_version
            && record.version != expected
        {
            return Err(mem_error(
                wefton_foundation::core_error::ErrorCode::Conflict,
                "version mismatch",
            ));
        }
        records.remove(&key);
        Ok(wefton_state_ports::store::DurableCommit { value: true })
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
        Err(mem_error(
            wefton_foundation::core_error::ErrorCode::Unsupported,
            "mem store has no prune",
        ))
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(
            &wefton_state_ports::store::StoredRecord,
        ) -> Result<
            wefton_state_ports::store::InsertRecord,
            wefton_foundation::core_error::WeftonError,
        >,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<Vec<String>>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(mem_error(
            wefton_foundation::core_error::ErrorCode::Unsupported,
            "mem store has no archive_and_prune",
        ))
    }
    fn commit_audited(
        &self,
        _changes: &[wefton_state_ports::store::AuditedChange],
        _obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<()>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(mem_error(
            wefton_foundation::core_error::ErrorCode::Unsupported,
            "mem store has no commit_audited",
        ))
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<
        Box<dyn wefton_state_ports::store::AdvisoryLock>,
        wefton_foundation::core_error::WeftonError,
    > {
        // A live per-project pass holds data_dir/maintenance.lock. The host
        // worker tries that lock with a zero timeout, so a held lock must
        // surface as a lock_timeout, mirroring the file-store behaviour.
        if self.fail_maintenance_lock.load(Ordering::SeqCst)
            && _lock_file.file_name().and_then(|name| name.to_str())
                == Some(&wefton_maintenance::ops_maintenance::maintenance_lock_name())
        {
            return Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::IoError,
                message: "maintenance lock held".to_string(),
                details: std::collections::BTreeMap::from([
                    (
                        "reason".to_string(),
                        wefton_foundation::core_error::JsonValue::String(
                            "lock_timeout".to_string(),
                        ),
                    ),
                    (
                        "retryable".to_string(),
                        wefton_foundation::core_error::JsonValue::Bool(true),
                    ),
                ]),
            });
        }
        struct Held;
        impl wefton_state_ports::store::AdvisoryLock for Held {
            fn touch(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
                Ok(())
            }
            fn release(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError> {
                Ok(())
            }
        }
        Ok(Box::new(Held))
    }
}

pub struct MemAudit {
    pub fail_append: std::sync::atomic::AtomicBool,
    records: std::sync::Mutex<Vec<wefton_state_ports::audit::AuditRecord>>,
}

impl MemAudit {
    pub fn new() -> Self {
        Self {
            records: Default::default(),
            fail_append: Default::default(),
        }
    }
    pub fn count_action(&self, action: &str) -> usize {
        self.records
            .lock()
            .unwrap()
            .iter()
            .filter(|record| record.action == action)
            .count()
    }
}

impl Default for MemAudit {
    fn default() -> Self {
        Self::new()
    }
}

impl wefton_state_ports::audit::AuditPort for MemAudit {
    fn read_tail(
        &self,
        limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        Vec<wefton_state_ports::audit::AuditRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        let records = self.records.lock().unwrap();
        Ok(records
            .iter()
            .skip(records.len().saturating_sub(limit))
            .cloned()
            .collect())
    }
    fn read_since(
        &self,
        after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        Vec<wefton_state_ports::audit::AuditRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(self
            .records
            .lock()
            .unwrap()
            .iter()
            .filter(|record| record.seq > after_seq)
            .cloned()
            .collect())
    }
    fn append(
        &self,
        event: &wefton_state_ports::audit::SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, wefton_foundation::core_error::WeftonError>
    {
        use wefton_foundation::core_error::JsonValue;
        if self.fail_append.swap(false, Ordering::SeqCst) {
            return Err(mem_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                "append",
            ));
        }
        let value = wefton_state_ports::audit::sanitized_audit_event_value(event);
        let (actor, action, scope, data) = match value {
            JsonValue::Object(fields) => (
                match fields.get("actor") {
                    Some(JsonValue::String(actor)) => actor.clone(),
                    _ => String::new(),
                },
                match fields.get("action") {
                    Some(JsonValue::String(action)) => action.clone(),
                    _ => String::new(),
                },
                fields.get("scope").cloned().unwrap_or(JsonValue::Null),
                fields.get("data").cloned().unwrap_or(JsonValue::Null),
            ),
            _ => (
                String::new(),
                String::new(),
                JsonValue::Null,
                JsonValue::Null,
            ),
        };
        let mut records = self.records.lock().unwrap();
        let record = wefton_state_ports::audit::AuditRecord {
            seq: records.len() as u64 + 1,
            ts: std::time::SystemTime::now(),
            actor,
            action,
            scope,
            correlation_id: JsonValue::Null,
            data,
            prev_hash: String::new(),
            hash: String::new(),
            raw: value.clone(),
        };
        records.push(record.clone());
        Ok(record)
    }
    fn verify(
        &self,
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        wefton_state_ports::audit::AuditVerification,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(mem_error(
            wefton_foundation::core_error::ErrorCode::Unsupported,
            "mem audit has no verify",
        ))
    }
    fn archive(
        &self,
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<
        wefton_state_ports::audit::AuditArchiveResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(mem_error(
            wefton_foundation::core_error::ErrorCode::Unsupported,
            "mem audit has no archive",
        ))
    }
}

pub struct MemState {
    pub store: MemStore,
    pub audit: MemAudit,
    /// When set, `project_store` answers `NotFound`, so the host Data step
    /// skips permanently with `project_store_unavailable`.
    pub fail_project_store: std::sync::atomic::AtomicBool,
    fs: wefton_host_state::fs_boundary::HostFilesystemAdapter,
    creds: wefton_host_state::signin_store::HostCredentialStore,
}

impl MemState {
    pub fn new(root: &std::path::Path) -> Self {
        let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root)
            .expect("bind filesystem adapter");
        let creds = wefton_host_state::signin_store::host_credential_store(root, vec![])
            .expect("open credential store");
        Self {
            store: MemStore::new(),
            audit: MemAudit::new(),
            fail_project_store: Default::default(),
            fs,
            creds,
        }
    }
    pub fn host_pass_count(&self) -> usize {
        self.audit.count_action("maintenance.host_pass")
    }
    pub fn host_failure_count(&self) -> usize {
        self.audit.count_action("maintenance.host_failure")
    }
}

impl wefton_state_ports::store::StatePorts for MemState {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        &self.fs
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        &self.creds
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, wefton_foundation::core_error::WeftonError>
    {
        if self.fail_project_store.load(Ordering::SeqCst) {
            return Err(mem_error(
                wefton_foundation::core_error::ErrorCode::NotFound,
                "project store unavailable",
            ));
        }
        Ok(&self.store)
    }
}

pub struct MemLease {
    pub fail_take: AtomicUsize,
    held: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
}

impl MemLease {
    pub fn new() -> Self {
        Self {
            fail_take: Default::default(),
            held: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
        }
    }
}

impl Default for MemLease {
    fn default() -> Self {
        Self::new()
    }
}

struct MemGuard {
    held: std::sync::Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    id: String,
}

impl wefton_state_ports::store::object_lease::ObjectLeaseGuard for MemGuard {
    fn heartbeat(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.held.lock().unwrap().remove(&self.id);
        Ok(())
    }
}

impl wefton_state_ports::store::object_lease::ObjectLeasePort for MemLease {
    fn take(
        &self,
        object_id: &str,
    ) -> Result<
        Box<dyn wefton_state_ports::store::object_lease::ObjectLeaseGuard>,
        wefton_foundation::core_error::WeftonError,
    > {
        if self
            .fail_take
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1))
            == Ok(1)
        {
            return Err(mem_error(
                wefton_foundation::core_error::ErrorCode::IoError,
                "take",
            ));
        }
        let mut set = self.held.lock().unwrap();
        if set.contains(object_id) {
            return Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Conflict,
                message: "another writer holds a live lease".to_string(),
                details: std::collections::BTreeMap::from([(
                    "reason".to_string(),
                    wefton_foundation::core_error::JsonValue::String("lease_live".to_string()),
                )]),
            });
        }
        set.insert(object_id.to_string());
        drop(set);
        Ok(Box::new(MemGuard {
            held: self.held.clone(),
            id: object_id.to_string(),
        }))
    }
    fn liveness(&self, object_id: &str) -> wefton_state_ports::store::object_lease::ObjectLiveness {
        if self.held.lock().unwrap().contains(object_id) {
            wefton_state_ports::store::object_lease::ObjectLiveness::Live {
                reason: "lock_held".to_string(),
            }
        } else {
            wefton_state_ports::store::object_lease::ObjectLiveness::Dead
        }
    }
}

pub struct TestProbe {
    pub pid: u32,
    pub started: Option<std::time::SystemTime>,
}

impl TestProbe {
    pub fn new(pid: u32, started: Option<std::time::SystemTime>) -> Self {
        Self { pid, started }
    }
}

impl wefton_state_ports::store::object_lease::OwnerIdentityProbe for TestProbe {
    fn current(&self) -> (u32, Option<std::time::SystemTime>) {
        (self.pid, self.started)
    }
    fn probe(
        &self,
        pid: u32,
        started_at: Option<std::time::SystemTime>,
    ) -> wefton_state_ports::store::object_lease::OwnerLiveness {
        if pid == self.pid && started_at == self.started {
            wefton_state_ports::store::object_lease::OwnerLiveness::Alive
        } else {
            wefton_state_ports::store::object_lease::OwnerLiveness::Dead
        }
    }
}
