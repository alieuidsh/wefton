use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use wefton_contracts::platform_policy_records::{ClockReconcileResult, OperationClock};
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_execution_ports::clock::ClockPort;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, wefton_error};
use wefton_foundation::redact::held_value_registry;
use wefton_messages::msg_failures::{
    clear_message_failures, message_failures_store, record_message_failure,
    sweep_message_failure_locks,
};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, EntryStat, FilesystemBoundary, FilesystemPort,
    LeaseOptions, OwnedEntry, PinnedEntry,
};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch, default_lock_options,
};

struct FixedClock(std::time::SystemTime);

impl ClockPort for FixedClock {
    fn now(&self) -> std::time::SystemTime {
        self.0
    }
    fn sleep(&self, _ms: u64) {}
    fn reconcile_clock(
        &self,
        _clock: &OperationClock,
    ) -> Result<ClockReconcileResult, WeftonError> {
        Err(port_err())
    }
}

fn fixed_clock() -> Arc<dyn ClockPort> {
    Arc::new(FixedClock(
        std::time::UNIX_EPOCH + Duration::new(1_700_000_000, 123_000_000),
    ))
}

fn port_err() -> WeftonError {
    wefton_error(
        ErrorCode::Unsupported,
        "dg-locks harness stub",
        &BTreeMap::new(),
        &held_value_registry(),
    )
}

fn lock_timeout_err() -> WeftonError {
    wefton_error(
        ErrorCode::IoError,
        "advisory lock failed",
        &BTreeMap::from([
            (
                "reason".to_string(),
                JsonValue::String("lock_timeout".to_string()),
            ),
            ("retryable".to_string(), JsonValue::Bool(true)),
        ]),
        &held_value_registry(),
    )
}

struct TempRoot {
    path: PathBuf,
}

impl TempRoot {
    fn named(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "wefton dg-locks-{}-{name} 訊息鎖",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create dg-locks temp dir");
        Self { path }
    }

    fn failures_dir(&self) -> PathBuf {
        self.path.join("message-failures")
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn is_contained(rel: &Path) -> bool {
    !rel.is_absolute() && rel.components().all(|c| matches!(c, Component::Normal(_)))
}

fn identity_of(rel: &Path, is_dir: bool) -> EntryIdentity {
    let mut hash = DefaultHasher::new();
    rel.to_string_lossy().hash(&mut hash);
    EntryIdentity {
        device: 7,
        inode: hash.finish().max(2),
        birth_time: std::time::UNIX_EPOCH,
        kind: if is_dir {
            EntryKind::Directory
        } else {
            EntryKind::File
        },
    }
}

fn stat_abs(abs: &Path, rel: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
    match std::fs::symlink_metadata(abs) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(port_err()),
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(port_err());
            }
            Ok(Some(identity_of(rel, meta.is_dir())))
        }
    }
}

struct DirPin;

impl PinnedEntry for DirPin {
    fn identity(&self) -> Option<EntryIdentity> {
        Some(EntryIdentity {
            device: 7,
            inode: 1,
            birth_time: std::time::UNIX_EPOCH,
            kind: EntryKind::Directory,
        })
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

struct Boundary {
    root: PathBuf,
}

impl FilesystemBoundary for Boundary {
    fn identity(&self) -> EntryIdentity {
        EntryIdentity {
            device: 7,
            inode: 1,
            birth_time: std::time::UNIX_EPOCH,
            kind: EntryKind::Directory,
        }
    }
    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn lease(
        &self,
        _relative: &Path,
        _options: &LeaseOptions,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Ok(Box::new(DirPin))
    }
    fn stat(&self, relative: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
        if !is_contained(relative) {
            return Err(port_err());
        }
        stat_abs(&self.root.join(relative), relative)
    }
    fn list(&self, relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        if !is_contained(relative) {
            return Err(port_err());
        }
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(self.root.join(relative)).map_err(|_| port_err())? {
            let entry = entry.map_err(|_| port_err())?;
            entries.push(PathBuf::from(entry.file_name()));
        }
        entries.sort();
        Ok(entries)
    }
    fn read(&self, relative: &Path) -> Result<Vec<u8>, WeftonError> {
        if !is_contained(relative) {
            return Err(port_err());
        }
        std::fs::read(self.root.join(relative)).map_err(|_| port_err())
    }
    fn create_file(
        &self,
        relative: &Path,
        bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        if !is_contained(relative) {
            return Err(port_err());
        }
        let abs = self.root.join(relative);
        std::fs::write(&abs, bytes).map_err(|_| port_err())?;
        Ok(Box::new(OwnedHandle {
            root: self.root.clone(),
            rel: relative.to_path_buf(),
            is_dir: false,
        }))
    }
    fn create_private_directory(
        &self,
        relative: &Path,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        self.create_directory(relative)
    }
    fn create_directory(&self, relative: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        if !is_contained(relative) {
            return Err(port_err());
        }
        let abs = self.root.join(relative);
        match std::fs::create_dir(&abs) {
            Ok(()) => (),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(_) => return Err(port_err()),
        }
        Ok(Box::new(OwnedHandle {
            root: self.root.clone(),
            rel: relative.to_path_buf(),
            is_dir: true,
        }))
    }
    fn read_link(&self, _relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        Err(port_err())
    }
    fn create_symlink(
        &self,
        _relative: &Path,
        _target: &Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        Err(port_err())
    }
    fn remove_link(&self, _relative: &Path) -> Result<(), WeftonError> {
        Err(port_err())
    }
    fn remove_tree(&self, _relative: &Path) -> Result<(), WeftonError> {
        Err(port_err())
    }
    fn acquire_owned(
        &self,
        relative: &Path,
        expected: &EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        if !is_contained(relative) {
            return Err(port_err());
        }
        let abs = self.root.join(relative);
        let Some(actual) = stat_abs(&abs, relative)? else {
            return Err(port_err());
        };
        if actual.inode != expected.inode {
            return Err(port_err());
        }
        Ok(Box::new(OwnedHandle {
            root: self.root.clone(),
            rel: relative.to_path_buf(),
            is_dir: actual.kind == EntryKind::Directory,
        }))
    }
    fn new_child_destination(
        &self,
        _relative: &Path,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::RenameDestination>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(port_err())
    }
    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

struct OwnedHandle {
    root: PathBuf,
    rel: PathBuf,
    is_dir: bool,
}

impl wefton_state_ports::filesystem::RenameDestination for OwnedHandle {}

impl OwnedEntry for OwnedHandle {
    fn identity(&self) -> EntryIdentity {
        identity_of(&self.rel, self.is_dir)
    }
    fn write(&mut self, bytes: &[u8], _permissions: u32) -> Result<(), WeftonError> {
        std::fs::write(self.root.join(&self.rel), bytes).map_err(|_| port_err())
    }
    fn rename(
        &mut self,
        _destination: &mut dyn wefton_state_ports::filesystem::RenameDestination,
    ) -> Result<(), WeftonError> {
        Err(port_err())
    }
    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        let abs = self.root.join(&self.rel);
        if self.is_dir {
            std::fs::remove_dir(abs).map_err(|_| port_err())
        } else {
            std::fs::remove_file(abs).map_err(|_| port_err())
        }
    }
}

struct RealFs {
    root: PathBuf,
}

impl FilesystemPort for RealFs {
    fn bound_data_root(&self) -> Result<PathBuf, WeftonError> {
        Ok(self.root.clone())
    }
    fn allocate_disposable_copy(
        &self,
        _source: &AcquisitionRequest,
        _cwd: &Path,
        _parent: &Path,
    ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
        Err(port_err())
    }
    fn entry_stat(&self, _path: &Path) -> Result<EntryStat, WeftonError> {
        Err(port_err())
    }
    fn real_path(&self, _path: &Path) -> Result<PathBuf, WeftonError> {
        Err(port_err())
    }
    fn readable_dir(&self, _path: &Path) -> Result<bool, WeftonError> {
        Err(port_err())
    }
    fn checked_path(
        &self,
        path: &Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        if *path == self.root {
            Ok(Box::new(DirPin))
        } else {
            Err(port_err())
        }
    }
    fn acquire(
        &self,
        request: &AcquisitionRequest,
    ) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        if request.registered_source == self.root {
            Ok(Box::new(Boundary {
                root: self.root.clone(),
            }))
        } else {
            Err(port_err())
        }
    }
}

struct RealLock {
    file: Option<std::fs::File>,
}

impl AdvisoryLock for RealLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(mut self: Box<Self>) -> Result<(), WeftonError> {
        let Some(file) = self.file.take() else {
            return Ok(());
        };
        file.unlock().map_err(|_| port_err())
    }
}

impl Drop for RealLock {
    fn drop(&mut self) {
        if let Some(file) = self.file.take() {
            let _ = file.unlock();
        }
    }
}

struct RealStore {
    root: PathBuf,
}

impl StorePort for RealStore {
    fn get(&self, _collection: &str, _id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(None)
    }
    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn insert(
        &self,
        _collection: &str,
        _record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(port_err())
    }
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(port_err())
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(port_err())
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Err(port_err())
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(port_err())
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(port_err())
    }
    fn commit_audited(
        &self,
        _changes: &[wefton_state_ports::store::AuditedChange],
        _obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        Err(port_err())
    }
    fn acquire_file_lock(
        &self,
        lock_file: &Path,
        options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        if !is_contained(lock_file) {
            return Err(port_err());
        }
        let abs = self.root.join(lock_file);
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&abs)
            .map_err(|_| port_err())?;
        let deadline = Instant::now() + options.timeout;
        loop {
            match file.try_lock() {
                Ok(()) => {
                    return Ok(Box::new(RealLock { file: Some(file) }));
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    if options.timeout.is_zero() || Instant::now() >= deadline {
                        return Err(lock_timeout_err());
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(std::fs::TryLockError::Error(_)) => return Err(port_err()),
            }
        }
    }
}

struct NoAudit;

impl AuditPort for NoAudit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn append(
        &self,
        _event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        Err(port_err())
    }
    fn verify(
        &self,
        _options: &AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(port_err())
    }
    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(port_err())
    }
}

struct NoCreds;

impl CredentialPort for NoCreds {
    fn save(
        &self,
        _context: &UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(port_err())
    }
    fn acquire(
        &self,
        _reference: &CredentialReference,
        _context: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        Err(port_err())
    }
}

struct RealState {
    store: RealStore,
    audit: NoAudit,
    fs: RealFs,
    creds: NoCreds,
}

impl StatePorts for RealState {
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Err(port_err())
    }
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        &self.fs
    }
    fn credentials(&self) -> &dyn CredentialPort {
        &self.creds
    }
}

fn setup(name: &str) -> (TempRoot, Arc<dyn StatePorts>) {
    let tmp = TempRoot::named(name);
    let root = tmp.path.clone();
    let state: Arc<dyn StatePorts> = Arc::new(RealState {
        store: RealStore { root: root.clone() },
        audit: NoAudit,
        fs: RealFs { root },
        creds: NoCreds,
    });
    (tmp, state)
}

fn lock_path(id: &str) -> PathBuf {
    PathBuf::from(format!("message-failures/{id}.json.lock"))
}

#[test]
fn clearing_a_record_removes_its_lock() {
    let (tmp, state) = setup("clear-removes-lock");
    let failures = message_failures_store(Arc::clone(&state), fixed_clock());
    assert_eq!(
        record_message_failure(&failures, "msg-a", "boom").expect("record a"),
        1
    );
    assert_eq!(
        record_message_failure(&failures, "msg-b", "boom").expect("record b"),
        1
    );
    assert!(tmp.failures_dir().join("msg-a.json").is_file());
    assert!(tmp.failures_dir().join("msg-a.json.lock").is_file());
    clear_message_failures(&failures, "msg-a").expect("clear");
    assert!(!tmp.failures_dir().join("msg-a.json").exists());
    assert!(!tmp.failures_dir().join("msg-a.json.lock").exists());
    assert!(tmp.failures_dir().join("msg-b.json").is_file());
    assert!(tmp.failures_dir().join("msg-b.json.lock").is_file());
}

#[test]
fn sweep_removes_an_orphan_lock() {
    let (tmp, state) = setup("sweep-removes-orphan");
    let failures = message_failures_store(Arc::clone(&state), fixed_clock());
    assert_eq!(
        record_message_failure(&failures, "ghost", "boom").expect("record"),
        1
    );
    std::fs::remove_file(tmp.failures_dir().join("ghost.json")).expect("drop record");
    assert!(tmp.failures_dir().join("ghost.json.lock").is_file());
    let report = sweep_message_failure_locks(&failures).expect("sweep");
    assert_eq!(report.removed, 1);
    assert_eq!(report.kept, 0);
    assert!(!report.truncated);
    assert!(!tmp.failures_dir().join("ghost.json.lock").exists());
    assert!(!tmp.failures_dir().join("ghost.json").exists());
}

#[test]
fn sweep_keeps_a_lock_that_is_held() {
    let (tmp, state) = setup("sweep-keeps-held");
    let failures = message_failures_store(Arc::clone(&state), fixed_clock());
    assert_eq!(
        record_message_failure(&failures, "held", "boom").expect("record"),
        1
    );
    std::fs::remove_file(tmp.failures_dir().join("held.json")).expect("drop record");
    let held = state
        .store()
        .acquire_file_lock(&lock_path("held"), &default_lock_options())
        .expect("hold lock from test");
    let report = sweep_message_failure_locks(&failures).expect("sweep while held");
    assert_eq!(report.removed, 0);
    assert_eq!(report.kept, 1);
    assert!(!report.truncated);
    assert!(tmp.failures_dir().join("held.json.lock").is_file());
    drop(held);
    let report = sweep_message_failure_locks(&failures).expect("sweep after release");
    assert_eq!(report.removed, 1);
    assert_eq!(report.kept, 0);
    assert!(!tmp.failures_dir().join("held.json.lock").exists());
}

#[test]
fn sweep_keeps_a_lock_whose_record_exists() {
    let (tmp, state) = setup("sweep-keeps-live");
    let failures = message_failures_store(Arc::clone(&state), fixed_clock());
    assert_eq!(
        record_message_failure(&failures, "live", "boom").expect("record"),
        1
    );
    let report = sweep_message_failure_locks(&failures).expect("sweep");
    assert_eq!(report.removed, 0);
    assert_eq!(report.kept, 1);
    assert!(!report.truncated);
    assert!(tmp.failures_dir().join("live.json").is_file());
    assert!(tmp.failures_dir().join("live.json.lock").is_file());
}

#[test]
fn sweep_ignores_other_file_names() {
    let (tmp, state) = setup("sweep-ignores-names");
    let failures = message_failures_store(Arc::clone(&state), fixed_clock());
    assert_eq!(
        record_message_failure(&failures, "seed", "boom").expect("record"),
        1
    );
    clear_message_failures(&failures, "seed").expect("clear seed");
    let dir = tmp.failures_dir();
    assert!(dir.is_dir());
    std::fs::write(dir.join("notes.txt"), b"notes").expect("notes");
    std::fs::write(dir.join("plain.json"), b"{}").expect("record-like");
    std::fs::write(dir.join("weird.lock"), b"x").expect("lock-like");
    std::fs::write(dir.join("stale.json.lock.bak"), b"x").expect("backup-like");
    std::fs::create_dir(dir.join("sub.json.lock")).expect("lock-like dir");
    std::fs::write(dir.join("ghost.json.lock"), b"").expect("orphan lock");
    let report = sweep_message_failure_locks(&failures).expect("sweep");
    assert_eq!(report.removed, 1);
    assert_eq!(report.kept, 0);
    assert!(!report.truncated);
    assert!(!dir.join("ghost.json.lock").exists());
    assert!(dir.join("notes.txt").is_file());
    assert!(dir.join("plain.json").is_file());
    assert!(dir.join("weird.lock").is_file());
    assert!(dir.join("stale.json.lock.bak").is_file());
    assert!(dir.join("sub.json.lock").is_dir());
}
