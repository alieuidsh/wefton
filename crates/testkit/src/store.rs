use crate::locks::FakeAdvisoryLock;
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, StorePort,
    StoredRecord, VersionedPatch,
};

fn unsupported(what: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: format!("fake port does not support {what}"),
        details: BTreeMap::new(),
    }
}

fn conflict(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

fn not_found(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

pub struct FakeStore {
    inner: Mutex<BTreeMap<(String, String), StoredRecord>>,
    obligations: Mutex<Vec<AuditObligation>>,
    seen: Mutex<Vec<String>>,
    injected: Mutex<Option<WeftonError>>,
    writes: AtomicU64,
    fail_at: Mutex<Option<u64>>,
}

impl FakeStore {
    pub fn new() -> Self {
        FakeStore {
            inner: Mutex::new(BTreeMap::new()),
            obligations: Mutex::new(Vec::new()),
            seen: Mutex::new(Vec::new()),
            injected: Mutex::new(None),
            writes: AtomicU64::new(0),
            fail_at: Mutex::new(None),
        }
    }

    pub fn seed(&self, collection: &str, record: StoredRecord) {
        self.inner
            .lock()
            .expect("fake store lock")
            .insert((collection.to_string(), record.id.clone()), record);
    }

    pub fn remove(&self, collection: &str, id: &str) -> bool {
        self.inner
            .lock()
            .expect("fake store lock")
            .remove(&(collection.to_string(), id.to_string()))
            .is_some()
    }

    pub fn snapshot(&self) -> BTreeMap<(String, String), StoredRecord> {
        self.inner.lock().expect("fake store lock").clone()
    }

    pub fn overwrite_collection_fields(
        &self,
        collection: &str,
        fields: BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    ) {
        let mut guard = self.inner.lock().expect("fake store lock");
        for ((coll, _), record) in guard.iter_mut() {
            if coll == collection {
                record.fields.clone_from(&fields);
            }
        }
    }

    pub fn writes(&self) -> u64 {
        self.writes.load(Ordering::SeqCst)
    }

    pub fn reset_writes(&self, fail_at: Option<u64>) {
        self.writes.store(0, Ordering::SeqCst);
        *self.fail_at.lock().expect("fake store lock") = fail_at;
    }

    fn count_write(&self) -> Result<(), WeftonError> {
        let next = self.writes.fetch_add(1, Ordering::SeqCst) + 1;
        if *self.fail_at.lock().expect("fake store lock") == Some(next) {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "fake store injected write failure".to_string(),
                details: BTreeMap::new(),
            });
        }
        Ok(())
    }

    pub fn obligations(&self) -> Vec<AuditObligation> {
        self.obligations.lock().expect("fake store lock").clone()
    }

    pub fn inject_error(&self, error: WeftonError) {
        *self.injected.lock().expect("fake store lock") = Some(error);
    }

    pub fn clear_injected(&self) {
        *self.injected.lock().expect("fake store lock") = None;
    }

    pub fn take_seen(&self) -> Vec<String> {
        std::mem::take(&mut self.seen.lock().expect("fake store lock"))
    }

    fn note(&self, line: &str) {
        self.seen
            .lock()
            .expect("fake store lock")
            .push(line.to_string());
    }

    fn injected_error(&self) -> Option<WeftonError> {
        self.injected.lock().expect("fake store lock").clone()
    }
}

impl Default for FakeStore {
    fn default() -> Self {
        Self::new()
    }
}

impl StorePort for FakeStore {
    fn commit_audited_at_head(
        &self,
        changes: &[AuditedChange],
        obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.note("StorePort::commit_audited_at_head");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        self.count_write()?;
        wefton_state_ports::store::validate_audited_batch(changes, obligations)?;
        let mut rows = self.inner.lock().expect("fake store lock");
        let [AuditedChange::Replace { collection, record }] = changes else {
            return Err(unsupported("batch shape"));
        };
        let key = (collection.clone(), record.id.clone());
        if rows.get(&key).map(|old| old.version) != Some(record.version) {
            return Err(conflict("version conflict"));
        }
        let mut next = record.clone();
        next.version = next
            .version
            .checked_add(1)
            .ok_or_else(|| unsupported("version overflow"))?;
        rows.insert(key, next);
        self.obligations
            .lock()
            .expect("fake audit lock")
            .extend_from_slice(obligations);
        Ok(DurableCommit { value: () })
    }

    fn commit_audited(
        &self,
        changes: &[AuditedChange],
        obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.note("StorePort::commit_audited");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        self.count_write()?;
        wefton_state_ports::store::validate_audited_batch(changes, obligations)?;
        let mut rows = self.inner.lock().expect("fake store lock");
        let mut next_rows = rows.clone();
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    let key = (collection.clone(), record.id.clone());
                    if next_rows.contains_key(&key) {
                        return Err(conflict("record already exists"));
                    }
                    next_rows.insert(
                        key,
                        StoredRecord {
                            id: record.id.clone(),
                            version: 1,
                            fields: record.fields.clone(),
                        },
                    );
                }
                AuditedChange::Replace { collection, record } => {
                    let key = (collection.clone(), record.id.clone());
                    if next_rows.get(&key).map(|old| old.version) != Some(record.version) {
                        return Err(conflict("version conflict"));
                    }
                    let mut next = record.clone();
                    next.version += 1;
                    next_rows.insert(key, next);
                }
                AuditedChange::Delete {
                    collection,
                    id,
                    version,
                } => {
                    let key = (collection.clone(), id.clone());
                    if next_rows.get(&key).map(|old| old.version) != Some(*version) {
                        return Err(conflict("version conflict"));
                    }
                    next_rows.remove(&key);
                }
                AuditedChange::Fence { .. } => return Err(unsupported("fence")),
            }
        }
        *rows = next_rows;
        self.obligations
            .lock()
            .expect("fake audit lock")
            .extend_from_slice(obligations);
        Ok(DurableCommit { value: () })
    }

    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.note("StorePort::get");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Ok(self
            .inner
            .lock()
            .expect("fake store lock")
            .get(&(collection.to_string(), id.to_string()))
            .cloned())
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.note("StorePort::list");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Ok(self
            .inner
            .lock()
            .expect("fake store lock")
            .iter()
            .filter(|((coll, _), _)| coll == collection)
            .map(|(_, record)| record.clone())
            .filter(|record| predicate(record))
            .collect())
    }

    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.note("StorePort::insert");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        self.count_write()?;
        let mut guard = self.inner.lock().expect("fake store lock");
        let key = (collection.to_string(), record.id.clone());
        if guard.contains_key(&key) {
            return Err(conflict("record already exists"));
        }
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        guard.insert(key, stored.clone());
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.note("StorePort::update");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        self.count_write()?;
        let mut guard = self.inner.lock().expect("fake store lock");
        let key = (collection.to_string(), id.to_string());
        let current = guard
            .get(&key)
            .cloned()
            .ok_or_else(|| not_found("record not found"))?;
        if let Some(expected) = expected_version
            && current.version != expected
        {
            return Err(conflict("version conflict"));
        }
        let mut draft = current.clone();
        let next = match mutator(&mut draft)? {
            Some(replacement) => replacement,
            None => draft,
        };
        let committed = StoredRecord {
            version: current.version + 1,
            ..next
        };
        guard.insert(key, committed.clone());
        Ok(DurableCommit { value: committed })
    }

    fn update_many(
        &self,
        collection: &str,
        patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        self.note("StorePort::update_many");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        self.count_write()?;
        let mut guard = self.inner.lock().expect("fake store lock");
        let mut out = Vec::new();
        for patch in patches {
            let key = (collection.to_string(), patch.id.clone());
            let current = guard
                .get(&key)
                .cloned()
                .ok_or_else(|| not_found("record not found"))?;
            if current.version != patch.version {
                return Err(conflict("version conflict"));
            }
            let mut next = current.clone();
            for (key, value) in &patch.patch {
                next.fields.insert(key.clone(), value.clone());
            }
            next.version += 1;
            guard.insert(key, next.clone());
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
        self.note("StorePort::delete");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        self.count_write()?;
        let mut guard = self.inner.lock().expect("fake store lock");
        let key = (collection.to_string(), id.to_string());
        if let Some(record) = guard.get(&key)
            && expected_version.is_some_and(|version| version != record.version)
        {
            return Err(conflict("version conflict"));
        }
        Ok(DurableCommit {
            value: guard.remove(&key).is_some(),
        })
    }

    fn prune(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.note("StorePort::prune");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        if !dry_run {
            self.count_write()?;
        }
        let mut guard = self.inner.lock().expect("fake store lock");
        let ids: Vec<String> = guard
            .iter()
            .filter(|((coll, _), record)| coll == collection && predicate(record))
            .map(|((_, id), _)| id.clone())
            .collect();
        if !dry_run {
            for id in &ids {
                guard.remove(&(collection.to_string(), id.clone()));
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
        self.note("StorePort::archive_and_prune");
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        self.count_write()?;
        let mut guard = self.inner.lock().expect("fake store lock");
        let victims: Vec<StoredRecord> = guard
            .iter()
            .filter(|((coll, _), record)| coll == collection && predicate(record))
            .map(|(_, record)| record.clone())
            .collect();
        let mut ids = Vec::new();
        for victim in &victims {
            let summary = summarize(victim)?;
            guard.insert(
                (archive_collection.to_string(), summary.id.clone()),
                StoredRecord {
                    id: summary.id.clone(),
                    version: 1,
                    fields: summary.fields.clone(),
                },
            );
            guard.remove(&(collection.to_string(), victim.id.clone()));
            ids.push(victim.id.clone());
        }
        Ok(DurableCommit { value: ids })
    }

    fn acquire_file_lock(
        &self,
        lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        self.note(&format!(
            "StorePort::acquire_file_lock:{}",
            lock_file.display()
        ));
        if let Some(error) = self.injected_error() {
            return Err(error);
        }
        Ok(Box::new(FakeAdvisoryLock::new()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wefton_state_ports::store::LockOptions;

    fn record(id: &str) -> StoredRecord {
        StoredRecord {
            id: id.to_string(),
            version: 1,
            fields: BTreeMap::new(),
        }
    }

    fn insert_record(id: &str) -> InsertRecord {
        InsertRecord {
            id: id.to_string(),
            fields: BTreeMap::new(),
        }
    }

    #[test]
    fn seed_get_and_insert_round_trip() {
        let store = FakeStore::new();
        store.seed("agents", record("a1"));
        let got = store.get("agents", "a1").unwrap().expect("seeded");
        assert_eq!(got.version, 1);
        assert!(store.get("agents", "missing").unwrap().is_none());
        let committed = store.insert("agents", &insert_record("a2")).unwrap().value;
        assert_eq!(committed.version, 1);
        assert_eq!(
            store.take_seen(),
            vec!["StorePort::get", "StorePort::get", "StorePort::insert"]
        );
    }

    #[test]
    fn update_conflicts_on_version_mismatch() {
        let store = FakeStore::new();
        store.seed("agents", record("a1"));
        let error = store
            .update("agents", "a1", Some(9), &mut |_| Ok(None))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        let missing = store
            .update("agents", "gone", None, &mut |_| Ok(None))
            .unwrap_err();
        assert_eq!(missing.code, ErrorCode::NotFound);
    }

    #[test]
    fn commit_audited_validates_and_applies() {
        let store = FakeStore::new();
        let changes = vec![AuditedChange::Insert {
            collection: "agents".to_string(),
            record: insert_record("a1"),
        }];
        let mut data = BTreeMap::new();
        data.insert(
            "outboxKey".to_string(),
            wefton_foundation::core_error::JsonValue::String("audit.obligation/6b".to_string()),
        );
        let obligations = vec![AuditObligation {
            key: "audit.obligation/6b".to_string(),
            after_seq: 1,
            event: wefton_state_ports::audit::sanitize_audit_event(
                "actor",
                "action",
                &wefton_foundation::core_error::JsonValue::Null,
                &wefton_foundation::core_error::JsonValue::Null,
                &wefton_foundation::core_error::JsonValue::Object(data),
                &wefton_foundation::redact::held_value_registry(),
            )
            .unwrap(),
        }];
        store.commit_audited(&changes, &obligations).unwrap();
        assert_eq!(store.obligations().len(), 1);
        let dup = store.commit_audited(&changes, &obligations).unwrap_err();
        assert_eq!(dup.code, ErrorCode::Conflict);
        let empty = store.commit_audited(&changes, &[]).unwrap_err();
        assert_eq!(empty.code, ErrorCode::InvalidInput);
    }

    #[test]
    fn injected_error_short_circuits() {
        let store = FakeStore::new();
        store.inject_error(unsupported("boom"));
        assert_eq!(
            store.get("agents", "a1").unwrap_err().message,
            "fake port does not support boom"
        );
        store.clear_injected();
        assert!(store.get("agents", "a1").unwrap().is_none());
    }

    #[test]
    fn acquire_file_lock_returns_working_lock() {
        let options = LockOptions {
            timeout: std::time::Duration::from_secs(1),
            stale_after: std::time::Duration::from_secs(1),
        };
        let store = FakeStore::new();
        let file = store
            .acquire_file_lock(std::path::Path::new("locks/x.lock"), &options)
            .unwrap();
        file.touch().unwrap();
        file.release().unwrap();
        assert_eq!(
            store.take_seen(),
            vec!["StorePort::acquire_file_lock:locks/x.lock"]
        );
    }
}
