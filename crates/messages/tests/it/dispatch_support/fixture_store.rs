use super::*;
#[path = "../common/fake_batch.rs"]
mod fake_batch;

impl wefton_state_ports::store::StorePort for FakeStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn commit_audited_at_head(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
        obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        fake_batch::apply(self, changes)?;
        self.operations.lock().unwrap().push((
            format!("audited:{}:{}", changes.len(), obligations.len()),
            self.lock_active.load(std::sync::atomic::Ordering::SeqCst),
        ));
        let mut events = self.events.lock().unwrap();
        for obligation in obligations {
            events.push(
                wefton_state_ports::audit::sanitized_audit_event_value(&obligation.event).clone(),
            );
        }
        Ok(DurableCommit { value: () })
    }
    fn commit_batch(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
    ) -> Result<DurableCommit<()>, WeftonError> {
        fake_batch::apply(self, changes)?;
        self.operations.lock().unwrap().push((
            format!("commit_batch:{}", changes.len()),
            self.lock_active.load(std::sync::atomic::Ordering::SeqCst),
        ));
        Ok(DurableCommit { value: () })
    }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.scope(collection)?;
        let key = (collection.to_string(), id.to_string());
        self.operations.lock().unwrap().push((
            format!("get:{id}"),
            self.lock_active.load(std::sync::atomic::Ordering::SeqCst),
        ));
        Ok(self.records.lock().unwrap().get(&key).cloned())
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.scope(collection)?;
        self.operations.lock().unwrap().push((
            format!("list:{collection}"),
            self.lock_active.load(std::sync::atomic::Ordering::SeqCst),
        ));
        let locked = self.records.lock().unwrap();
        let mut out: Vec<StoredRecord> = Vec::new();
        for ((name, _), record) in locked.iter() {
            if name == collection && predicate(record) {
                out.push(record.clone());
            }
        }
        out.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(out)
    }

    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.scope(collection)?;
        self.operations.lock().unwrap().push((
            format!("insert:{}", record.id),
            self.lock_active.load(std::sync::atomic::Ordering::SeqCst),
        ));
        let mut locked = self.records.lock().unwrap();
        let key = (collection.to_string(), record.id.clone());
        if locked.contains_key(&key) {
            return Err(fake_error(ErrorCode::Conflict, "record already exists"));
        }
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        locked.insert(key, stored.clone());
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.scope(collection)?;
        self.operations.lock().unwrap().push((
            format!("update:{id}"),
            self.lock_active.load(std::sync::atomic::Ordering::SeqCst),
        ));
        let mut locked = self.records.lock().unwrap();
        let key = (collection.to_string(), id.to_string());
        let current = match locked.get(&key) {
            Some(record) => record.clone(),
            None => return Err(fake_error(ErrorCode::NotFound, "record not found")),
        };
        if let Some(version) = expected_version
            && version != current.version
        {
            return Err(fake_error(ErrorCode::Conflict, "version conflict"));
        }
        let mut working = current.clone();
        match mutator(&mut working)? {
            Some(next) => {
                let mut committed = next;
                committed.id.clone_from(&current.id);
                committed.version = current.version + 1;
                locked.insert(key, committed.clone());
                Ok(DurableCommit { value: committed })
            }
            None => Ok(DurableCommit { value: current }),
        }
    }

    fn update_many(
        &self,
        collection: &str,
        patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        self.scope(collection)?;
        let mut locked = self.records.lock().unwrap();
        let mut out = Vec::with_capacity(patches.len());
        for patch in patches {
            let key = (collection.to_string(), patch.id.clone());
            let mut next = match locked.get(&key) {
                Some(record) => record.clone(),
                None => return Err(fake_error(ErrorCode::NotFound, "record not found")),
            };
            if patch.version != next.version {
                return Err(fake_error(ErrorCode::Conflict, "version conflict"));
            }
            for (field, value) in &patch.patch {
                next.fields.insert(field.clone(), value.clone());
            }
            next.version += 1;
            locked.insert(key, next.clone());
            out.push(next);
        }
        Ok(DurableCommit { value: out })
    }

    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.scope(collection)?;
        let key = (collection.to_string(), id.to_string());
        let mut records = self.records.lock().unwrap();
        if let Some(version) = expected_version
            && records
                .get(&key)
                .is_some_and(|record| record.version != version)
        {
            return Err(fake_error(ErrorCode::Conflict, "version conflict"));
        }
        Ok(DurableCommit {
            value: records.remove(&key).is_some(),
        })
    }

    fn prune(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        let mut locked = self.records.lock().unwrap();
        let mut ids = Vec::new();
        for ((name, id), record) in locked.iter() {
            if name == collection && predicate(record) {
                ids.push(id.clone());
            }
        }
        if !dry_run {
            for id in &ids {
                locked.remove(&(collection.to_string(), id.clone()));
            }
        }
        Ok(ids)
    }

    fn archive_and_prune(
        &self,
        collection: &str,
        archive_collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        let ids = self.prune(collection, predicate, true)?;
        for id in &ids {
            let record = self
                .get(collection, id)?
                .ok_or_else(|| fake_error(ErrorCode::NotFound, "record not found"))?;
            let archived = summarize(&record)?;
            self.insert(archive_collection, &archived)?;
            self.delete(collection, id, None)?;
        }
        Ok(DurableCommit { value: ids })
    }

    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        if self.serialize_dispatch_replies
            && _lock_file == std::path::Path::new("locks/dispatch-replies.lock")
        {
            let pair = self.dispatch_lock.clone();
            let mut held = pair.0.lock().unwrap();
            while *held {
                held = pair.1.wait(held).unwrap();
            }
            *held = true;
            drop(held);
            return Ok(Box::new(DispatchLock(pair)));
        }
        self.lock_active
            .store(true, std::sync::atomic::Ordering::SeqCst);
        self.operations
            .lock()
            .unwrap()
            .push(("lock".to_string(), true));
        let lock: Box<dyn wefton_state_ports::store::AdvisoryLock> = Box::new(FakeLock {
            active: self.lock_active.clone(),
        });
        Ok(lock)
    }
}

struct DispatchLock(Arc<(Mutex<bool>, std::sync::Condvar)>);
impl Drop for DispatchLock {
    fn drop(&mut self) {
        *self.0.0.lock().unwrap() = false;
        self.0.1.notify_one();
    }
}
impl wefton_state_ports::store::AdvisoryLock for DispatchLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

impl wefton_state_ports::audit::AuditPort for FakeAudit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn append(
        &self,
        event: &wefton_state_ports::audit::SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
        self.events
            .lock()
            .unwrap()
            .push(wefton_state_ports::audit::sanitized_audit_event_value(event).clone());
        Ok(wefton_state_ports::audit::AuditRecord {
            seq: 0,
            ts: std::time::SystemTime::UNIX_EPOCH,
            actor: String::new(),
            action: String::new(),
            scope: JsonValue::Null,
            correlation_id: JsonValue::Null,
            data: JsonValue::Null,
            prev_hash: String::new(),
            hash: String::new(),
            raw: wefton_foundation::core_error::JsonValue::Null,
        })
    }
    fn verify(
        &self,
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        Ok(wefton_state_ports::audit::AuditVerification {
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
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        Ok(wefton_state_ports::audit::AuditArchiveResult { moved: Vec::new() })
    }
}

impl wefton_state_ports::filesystem::FilesystemPort for FakeFs {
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
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake filesystem unavailable",
        ))
    }
    fn real_path(&self, _path: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake filesystem unavailable",
        ))
    }
    fn readable_dir(&self, _path: &std::path::Path) -> Result<bool, WeftonError> {
        Ok(false)
    }
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake filesystem unavailable",
        ))
    }
    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake filesystem unavailable",
        ))
    }
}

impl wefton_state_ports::credentials::CredentialPort for FakeCreds {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<
            wefton_state_ports::credentials::CredentialReference,
        >,
        WeftonError,
    > {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake credentials unavailable",
        ))
    }
    fn acquire(
        &self,
        _reference: &wefton_state_ports::credentials::CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn wefton_state_ports::credentials::CredentialLease>, WeftonError> {
        Err(fake_error(
            ErrorCode::Unsupported,
            "fake credentials unavailable",
        ))
    }
}
