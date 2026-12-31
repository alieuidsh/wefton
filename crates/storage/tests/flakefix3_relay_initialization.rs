//! Regression for the relay observing a project database during creation.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, DisposableCopy, EntryStat, FilesystemBoundary, FilesystemPort, PinnedEntry,
};
use wefton_state_ports::store::{DurableCommit, InsertRecord, LockOptions, StorePort};
use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};

struct Unused;
fn unused() -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: "unused".into(),
        details: BTreeMap::new(),
    }
}
impl FilesystemPort for Unused {
    fn entry_stat(&self, _: &Path) -> Result<EntryStat, WeftonError> {
        Err(unused())
    }
    fn real_path(&self, _: &Path) -> Result<PathBuf, WeftonError> {
        Err(unused())
    }
    fn readable_dir(&self, _: &Path) -> Result<bool, WeftonError> {
        Err(unused())
    }
    fn checked_path(&self, _: &Path, _: bool) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(unused())
    }
    fn acquire(&self, _: &AcquisitionRequest) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Err(unused())
    }
    fn allocate_disposable_copy(
        &self,
        _: &AcquisitionRequest,
        _: &Path,
        _: &Path,
    ) -> Result<DisposableCopy, WeftonError> {
        Err(unused())
    }
}
impl CredentialPort for Unused {
    fn save(
        &self,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
        _: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(unused())
    }
    fn acquire(
        &self,
        _: &CredentialReference,
        _: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        Err(unused())
    }
}

#[test]
fn flakefix3_relay_waits_for_project_schema_initialization() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let options = FileStoreOptions {
        dir: root.clone(),
        lock_timeout: Duration::from_secs(3),
        max_cache_bytes: 0,
    };
    let global = open_file_store(options.clone());
    let project = "project_0123456789abcdef0123456789abcdef";
    global
        .insert(
            "projects",
            &InsertRecord {
                id: project.into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    std::fs::create_dir_all(root.join("locks")).unwrap();
    let barrier = global
        .acquire_file_lock(
            &root.join("locks/audit-obligations.lock"),
            &LockOptions {
                timeout: Duration::from_secs(3),
                stale_after: Duration::from_secs(30),
            },
        )
        .unwrap();
    let dir = root.join("projects").join(project);
    std::fs::create_dir_all(&dir).unwrap();
    let db = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
    let state = storage_state_ports(
        open_file_store(options),
        open_audit_log(AuditLogOptions {
            file: root.join("audit.jsonl"),
            lock_timeout: Duration::from_secs(3),
            max_segment_bytes: 5_242_880,
        }),
        Box::new(Unused),
        Box::new(Unused),
    );
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        tx.send(wefton_storage::st_obligation_relay::relay_pending_obligations(&state))
            .unwrap();
    });
    let early = rx.recv_timeout(Duration::from_millis(500)).ok();
    db.execute_batch("CREATE TABLE records(collection TEXT NOT NULL, id TEXT NOT NULL, version INTEGER NOT NULL, body TEXT NOT NULL, protected_pending INTEGER NOT NULL DEFAULT 0, PRIMARY KEY(collection,id)); PRAGMA user_version=2;").unwrap();
    barrier.release().unwrap();
    assert!(early.is_none(), "relay bypassed the barrier");
    let result = early
        .unwrap_or_else(|| rx.recv_timeout(Duration::from_secs(60)).unwrap())
        .unwrap();
    worker.join().unwrap();
    assert!(
        result.unreadable.is_empty(),
        "relay saw an uninitialized project schema: {:?}",
        result.unreadable
    );
}
