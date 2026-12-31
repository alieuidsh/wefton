#[path = "fake_batch.rs"]
mod fake_batch;
use super::*;
impl wefton_state_ports::store::StorePort for FakeStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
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
    fn commit_audited_at_head(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
        obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        fake_batch::apply(self, changes)?;
        // An audited Replace is still a locked read-then-write of the
        // row: record it as one, so lock-sequence pins hold for audited
        // commits the way they do for plain updates.
        for change in changes {
            if let wefton_state_ports::store::AuditedChange::Replace { record, .. } = change {
                self.operations.lock().unwrap().push((
                    format!("update:{}", record.id),
                    self.lock_active.load(std::sync::atomic::Ordering::SeqCst),
                ));
            }
        }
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
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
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

struct FakeLock {
    active: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for FakeLock {
    fn drop(&mut self) {
        self.active
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

impl wefton_state_ports::store::AdvisoryLock for FakeLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}
