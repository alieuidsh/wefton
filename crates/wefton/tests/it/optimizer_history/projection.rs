//! Stage synthetic histories with the production projector before persisting
//! them. Seed zero also exercises the SQLite projector and its transaction.
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StorePort, StoredRecord, VersionedPatch,
};
use wefton_testkit::store::FakeStore;

pub(super) struct Projection(pub(super) FakeStore);

impl StorePort for Projection {
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.0.get(collection, id)
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.0.list(collection, predicate)
    }

    fn commit_batch(&self, changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    self.0.insert(collection, record)?;
                }
                AuditedChange::Replace { collection, record } => {
                    self.0
                        .update(collection, &record.id, Some(record.version), &mut |row| {
                            row.fields.clone_from(&record.fields);
                            Ok(Some(row.clone()))
                        })?;
                }
                AuditedChange::Delete {
                    collection,
                    id,
                    version,
                } => {
                    self.0.delete(collection, id, Some(*version))?;
                }
                AuditedChange::Fence { .. } => unreachable!("projection has no fences"),
            }
        }
        Ok(DurableCommit { value: () })
    }

    fn insert(
        &self,
        _: &str,
        _: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        unreachable!("projection writes a batch")
    }

    fn update(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
        _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        unreachable!("projection writes a batch")
    }

    fn update_many(
        &self,
        _: &str,
        _: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        unreachable!("projection writes a batch")
    }

    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> {
        unreachable!("projection writes a batch")
    }

    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>, WeftonError> {
        unreachable!("projection does not prune")
    }

    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        unreachable!("projection does not archive")
    }

    fn commit_audited(
        &self,
        _: &[AuditedChange],
        _: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        unreachable!("projection publishes no audits")
    }

    fn acquire_file_lock(
        &self,
        _: &std::path::Path,
        _: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        unreachable!("the fixture projection is private to the seed")
    }
}
