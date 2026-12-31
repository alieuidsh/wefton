use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::store::{
    self, AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StorePort, StoredRecord, VersionedPatch,
};

#[derive(Default)]
struct Fake(AtomicUsize);
impl Fake {
    fn called(&self) -> ! {
        self.0.fetch_add(1, Ordering::SeqCst);
        panic!("unexpected store call")
    }
}
impl StorePort for Fake {
    fn get(&self, _: &str, _: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.called()
    }
    fn list(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.called()
    }
    fn insert(
        &self,
        _: &str,
        _: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.called()
    }
    fn update(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
        _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.called()
    }
    fn update_many(
        &self,
        _: &str,
        _: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        self.called()
    }
    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> {
        self.called()
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.called()
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        self.called()
    }
    fn commit_audited(
        &self,
        _: &[AuditedChange],
        _: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.called()
    }
    fn acquire_file_lock(
        &self,
        _: &Path,
        _: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        self.called()
    }
}
fn change() -> AuditedChange {
    AuditedChange::Insert {
        collection: "items".into(),
        record: InsertRecord {
            id: "one".into(),
            fields: Default::default(),
        },
    }
}
#[test]
fn scb_default_unsupported() {
    let fake = Fake::default();
    let port: &dyn StorePort = &fake;
    let changes = [change()];
    for input in [&changes[..], &[][..]] {
        let error = port.commit_batch(input).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(error.message, "batch commit is not supported");
        assert!(error.details.is_empty());
    }
    assert_eq!(fake.0.load(Ordering::SeqCst), 0);
}
#[test]
fn scb_audited_empty_obligations_still_refused() {
    let error = store::validate_audited_batch(&[change()], &[]).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "invalid audited batch");
    assert!(error.details.is_empty());
}
