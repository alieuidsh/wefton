use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, StorePort, StoredRecord,
};

use super::fake_error;

pub(crate) struct FakeStore {
    pub(super) records: Mutex<BTreeMap<(String, String), StoredRecord>>,
    pub(super) replacement: Mutex<Option<(String, StoredRecord, usize)>>,
    pub(super) update_replacement: Mutex<Option<(String, StoredRecord)>>,
    pub(super) fail_binding_update: AtomicBool,
}

impl FakeStore {
    pub(crate) fn new() -> FakeStore {
        FakeStore {
            records: Mutex::new(BTreeMap::new()),
            replacement: Mutex::new(None),
            update_replacement: Mutex::new(None),
            fail_binding_update: AtomicBool::new(false),
        }
    }
}

impl StorePort for FakeStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, _collection: &str, _id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        let mut records = self.records.lock().expect("fake store lock");
        let mut replacement = self.replacement.lock().expect("fake replacement lock");
        if let Some((task, record, reads)) = replacement.as_mut()
            && _collection == "tasks"
            && _id == task.as_str()
        {
            *reads += 1;
            if *reads == 2 {
                records.insert(
                    (_collection.to_string(), _id.to_string()),
                    StoredRecord {
                        id: _id.to_string(),
                        version: record.version,
                        fields: record.fields.clone(),
                    },
                );
                *replacement = None;
            }
        }
        Ok(records
            .get(&(_collection.to_string(), _id.to_string()))
            .map(|record| StoredRecord {
                id: record.id.clone(),
                version: record.version,
                fields: record.fields.clone(),
            }))
    }

    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        let records = self.records.lock().expect("fake store lock");
        let mut out = Vec::new();
        for ((collection, _), record) in records.iter() {
            if collection == _collection
                && _predicate(&StoredRecord {
                    id: record.id.clone(),
                    version: record.version,
                    fields: record.fields.clone(),
                })
            {
                out.push(StoredRecord {
                    id: record.id.clone(),
                    version: record.version,
                    fields: record.fields.clone(),
                });
            }
        }
        Ok(out)
    }

    fn insert(
        &self,
        _collection: &str,
        _record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut records = self.records.lock().expect("fake store lock");
        if matches!(
            _collection,
            "review_copy_bindings" | "review_copy_sequences"
        ) && records.contains_key(&(_collection.to_string(), _record.id.clone()))
        {
            return Err(fake_error(ErrorCode::Conflict, "fake binding exists"));
        }
        let stored = StoredRecord {
            id: _record.id.clone(),
            version: 1,
            fields: _record.fields.clone(),
        };
        records.insert((_collection.to_string(), _record.id.clone()), stored);
        let saved = records
            .get(&(_collection.to_string(), _record.id.clone()))
            .expect("fake store insert");
        Ok(DurableCommit {
            value: StoredRecord {
                id: saved.id.clone(),
                version: saved.version,
                fields: saved.fields.clone(),
            },
        })
    }

    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if _collection == "review_copy_bindings"
            && self.fail_binding_update.swap(false, Ordering::SeqCst)
        {
            return Err(fake_error(ErrorCode::Conflict, "fake binding conflict"));
        }
        let mut records = self.records.lock().expect("fake store lock");
        let key = (_collection.to_string(), _id.to_string());
        let mut replacement = self
            .update_replacement
            .lock()
            .expect("fake replacement lock");
        if let Some((task, record)) = replacement.as_ref()
            && _collection == "tasks"
            && _id == task
        {
            let version = records.get(&key).map_or(1, |existing| existing.version + 1);
            records.insert(
                key.clone(),
                StoredRecord {
                    id: _id.to_string(),
                    version,
                    fields: record.fields.clone(),
                },
            );
            *replacement = None;
        }
        let mut current = match records.get(&key) {
            Some(record) => StoredRecord {
                id: record.id.clone(),
                version: record.version,
                fields: record.fields.clone(),
            },
            None => {
                return Err(fake_error(
                    ErrorCode::NotFound,
                    "fake store record not found",
                ));
            }
        };
        if let Some(expected) = _expected_version
            && current.version != expected
        {
            return Err(fake_error(ErrorCode::Conflict, "fake store conflict"));
        }
        if _collection == "tasks" {
            let original = current.clone();
            let Some(updated) = _mutator(&mut current)? else {
                return Ok(DurableCommit { value: original });
            };
            current = updated;
        } else {
            _mutator(&mut current)?;
        }
        current.version += 1;
        records.insert(
            key,
            StoredRecord {
                id: current.id.clone(),
                version: current.version,
                fields: current.fields.clone(),
            },
        );
        Ok(DurableCommit { value: current })
    }

    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        let mut records = self.records.lock().expect("fake store lock");
        Ok(DurableCommit {
            value: records
                .remove(&(_collection.to_string(), _id.to_string()))
                .is_some(),
        })
    }

    fn update_many(
        &self,
        _collection: &str,
        _patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Ok(DurableCommit { value: Vec::new() })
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
        _lock_file: &Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        struct FakeLock;
        impl AdvisoryLock for FakeLock {
            fn touch(&self) -> Result<(), WeftonError> {
                Ok(())
            }
            fn release(self: Box<Self>) -> Result<(), WeftonError> {
                Ok(())
            }
        }
        Ok(Box::new(FakeLock))
    }
}
