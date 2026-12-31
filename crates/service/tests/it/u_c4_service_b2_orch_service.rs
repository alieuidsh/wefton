#[path = "u_c4_service_b2_orch_service/effect_unavailable.rs"]
mod effect_unavailable;
#[path = "u_c4_service_b2_orch_service/fs_stub.rs"]
mod fs_stub;
#[path = "u_c4_service_b2_orch_service_effects/mod.rs"]
mod u_c4_service_b2_orch_service_effects;
#[path = "u_c4_service_b2_orch_service/verifier_fixture.rs"]
pub mod verifier_fixture;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use u_c4_service_b2_orch_service_effects::new_service;

use wefton_foundation::core_error::{
    ErrorCode, JsonValue, WeftonError, error_code_text, wefton_error,
};
use wefton_foundation::redact::held_value_registry;
use wefton_service::orch_service::{
    ServiceOptions, WeftonService, cas, default_lock_heartbeat_ms, default_lock_stale_ms,
    default_lock_timeout_ms, events, max_cas_attempts, open_service, with_lock, with_project_lock,
};
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::credentials::CredentialPort;
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryIdentity, EntryKind, FilesystemBoundary, FilesystemPort,
    LocalFolderGuard, OwnedEntry, PinnedEntry,
};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch,
};

const P: &str = "project_00000000000000000000000000000001";
const P2: &str = "project_00000000000000000000000000000002";
const TASK_ID: &str = "task_00000000000000000000000000000001";

fn registry() -> wefton_foundation::redact::HeldValueRegistry {
    held_value_registry()
}

fn invalid_input(message: &str) -> WeftonError {
    wefton_error(
        ErrorCode::InvalidInput,
        message,
        &BTreeMap::new(),
        &registry(),
    )
}

fn detail_reason(err: &WeftonError) -> Option<&str> {
    match err.details.get("reason") {
        Some(JsonValue::String(s)) => Some(s.as_str()),
        _ => None,
    }
}

fn field_str<'a>(record: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match record.fields.get(key) {
        Some(JsonValue::String(s)) if !s.is_empty() => Some(s.as_str()),
        _ => None,
    }
}

fn default_identity() -> EntryIdentity {
    EntryIdentity {
        device: 1,
        inode: 1,
        birth_time: std::time::UNIX_EPOCH,
        kind: EntryKind::Directory,
    }
}

fn d_options() -> ServiceOptions {
    ServiceOptions {
        data_dir: std::env::temp_dir().join("wefton-orch-u-c4-data"),
        verify_root: None,
        verify_sandbox: None,
        lock_stale_ms: 10_000,
        lock_timeout_ms: 30_000,
        lock_heartbeat_ms: 1_000,
    }
}

fn mk_service(state: Arc<dyn StatePorts>, folders: Arc<dyn LocalFolderGuard>) -> WeftonService {
    new_service(state, folders, d_options()).expect("default D is valid")
}

#[derive(Default)]
struct Shared {
    collections: BTreeMap<String, BTreeMap<String, StoredRecord>>,
    list_calls: Vec<String>,
    get_count: u32,
    update_count: u32,
    update_versions: Vec<Option<u64>>,
    update_outcomes: Vec<Result<(), ErrorCode>>,
    conflict_bump_version: bool,
    body_ran: bool,
    lock_acquire_calls: Vec<(PathBuf, LockOptions)>,
    lock_acquire_error: Option<WeftonError>,
    lock_release_count: u32,
    lock_release_error: Option<WeftonError>,
    get_error: Option<WeftonError>,
    lock_held_paths: BTreeSet<PathBuf>,
    lock_waiters: u32,
    guard_checked: Vec<PathBuf>,
    guard_reject: BTreeMap<PathBuf, WeftonError>,
    fs_checked: Vec<PathBuf>,
    fs_create_dir: Vec<PathBuf>,
    fs_create_private_dir: Vec<PathBuf>,
    locks_dir_exists: bool,
}

type SharedCell = Arc<(Mutex<Shared>, Condvar)>;

fn shared_guard<'a>(shared: &'a SharedCell) -> std::sync::MutexGuard<'a, Shared> {
    let (lock, _) = &**shared;
    lock.lock().expect("shared lock")
}

#[derive(Clone)]
struct FakeStatePorts {
    shared: SharedCell,
}

impl FakeStatePorts {
    fn new() -> Self {
        Self {
            shared: Arc::new((Mutex::new(Shared::default()), Condvar::new())),
        }
    }

    fn from_shared(shared: SharedCell) -> Self {
        Self { shared }
    }
}

impl StatePorts for FakeStatePorts {
    fn store(&self) -> &dyn StorePort {
        self
    }

    fn audit(&self) -> &dyn AuditPort {
        self
    }

    fn filesystem(&self) -> &dyn FilesystemPort {
        self
    }

    fn credentials(&self) -> &dyn CredentialPort {
        self
    }

    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(self)
    }
}

impl StorePort for FakeStatePorts {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        let (lock, _) = &*self.shared;
        let mut g = lock.lock().expect("shared lock");
        if let Some(error) = g.get_error.clone() {
            return Err(error);
        }
        g.get_count += 1;
        Ok(g.collections
            .get(collection)
            .and_then(|c| c.get(id))
            .cloned())
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        let (lock, _) = &*self.shared;
        let mut g = lock.lock().expect("shared lock");
        g.list_calls.push(collection.to_string());
        let empty = Vec::new();
        let records: Vec<StoredRecord> = g
            .collections
            .get(collection)
            .map(|c| c.values().cloned().collect())
            .unwrap_or(empty);
        Ok(records.into_iter().filter(|r| predicate(r)).collect())
    }

    fn insert(
        &self,
        _collection: &str,
        _record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(invalid_input("insert not used"))
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let (lock, _) = &*self.shared;
        let mut g = lock.lock().expect("shared lock");
        g.update_count += 1;
        g.update_versions.push(expected_version);

        if let Some(outcome) = g.update_outcomes.first().cloned() {
            if let Err(code) = outcome {
                let _ = g.update_outcomes.remove(0);
                if code == ErrorCode::Conflict
                    && g.conflict_bump_version
                    && let Some(rec) = g
                        .collections
                        .get_mut(collection)
                        .and_then(|c| c.get_mut(id))
                {
                    rec.version += 1;
                }
                let details = BTreeMap::new();
                return Err(wefton_error(code, "update failed", &details, &registry()));
            }
            let _ = g.update_outcomes.remove(0);
        }

        let coll = g
            .collections
            .get_mut(collection)
            .ok_or_else(|| not_found_id(id))?;
        let current = coll.get_mut(id).ok_or_else(|| not_found_id(id))?;
        if let Some(expected) = expected_version
            && current.version != expected
        {
            let details = BTreeMap::new();
            return Err(wefton_error(
                ErrorCode::Conflict,
                "version mismatch",
                &details,
                &registry(),
            ));
        }
        if let Some(updated) = mutator(current)? {
            current.version += 1;
            current.fields = updated.fields.clone();
            return Ok(DurableCommit {
                value: current.clone(),
            });
        }
        Err(invalid_input("mutator returned none"))
    }

    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(invalid_input("update_many not used"))
    }

    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Err(invalid_input("delete not used"))
    }

    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(invalid_input("prune not used"))
    }

    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(invalid_input("archive_and_prune not used"))
    }

    fn acquire_file_lock(
        &self,
        lock_file: &Path,
        options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        let (lock, cv) = &*self.shared;
        let mut g = lock.lock().expect("shared lock");
        if let Some(err) = g.lock_acquire_error.clone() {
            return Err(err);
        }
        g.lock_acquire_calls
            .push((lock_file.to_path_buf(), options.clone()));

        let path = lock_file.to_path_buf();
        while g.lock_held_paths.contains(&path) {
            g.lock_waiters += 1;
            g = cv.wait(g).expect("condvar wait");
            g.lock_waiters -= 1;
        }
        g.lock_held_paths.insert(path.clone());
        drop(g);

        Ok(Box::new(FakeAdvisoryLock {
            shared: self.shared.clone(),
            path,
        }))
    }
}

fn not_found_id(id: &str) -> WeftonError {
    let mut details = BTreeMap::new();
    details.insert("id".to_string(), JsonValue::String(id.to_string()));
    wefton_error(ErrorCode::NotFound, "not found", &details, &registry())
}

struct FakeAdvisoryLock {
    shared: SharedCell,
    path: PathBuf,
}

impl AdvisoryLock for FakeAdvisoryLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        let (lock, cv) = &*self.shared;
        let mut g = lock.lock().expect("shared lock");
        g.lock_held_paths.remove(&self.path);
        g.lock_release_count += 1;
        cv.notify_all();
        if let Some(error) = g.lock_release_error.clone() {
            return Err(error);
        }
        Ok(())
    }
}

#[derive(Clone)]
struct FakeLocalFolderGuard {
    shared: SharedCell,
}

impl FakeLocalFolderGuard {
    fn new(shared: SharedCell) -> Self {
        Self { shared }
    }

    fn reject_path(shared: &SharedCell, path: PathBuf, err: WeftonError) {
        let mut g = shared_guard(shared);
        g.guard_reject.insert(path, err);
    }
}

impl LocalFolderGuard for FakeLocalFolderGuard {
    fn assert_local_folder(&self, folder: &Path) -> Result<(), WeftonError> {
        let (lock, _) = &*self.shared;
        let mut g = lock.lock().expect("shared lock");
        g.guard_checked.push(folder.to_path_buf());
        if let Some(err) = g.guard_reject.get(folder) {
            return Err(err.clone());
        }
        Ok(())
    }
}

struct FakeOwned;

impl wefton_state_ports::filesystem::RenameDestination for FakeOwned {}

impl OwnedEntry for FakeOwned {
    fn identity(&self) -> EntryIdentity {
        default_identity()
    }

    fn write(&mut self, _bytes: &[u8], _permissions: u32) -> Result<(), WeftonError> {
        Ok(())
    }

    fn rename(
        &mut self,
        _destination: &mut dyn wefton_state_ports::filesystem::RenameDestination,
    ) -> Result<(), WeftonError> {
        Ok(())
    }

    fn remove(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

struct FakePinned {
    identity: EntryIdentity,
}

impl PinnedEntry for FakePinned {
    fn identity(&self) -> Option<EntryIdentity> {
        Some(self.identity.clone())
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

struct FakeBoundary {
    shared: SharedCell,
}

impl FilesystemBoundary for FakeBoundary {
    fn new_child_destination(
        &self,
        _relative: &std::path::Path,
    ) -> Result<
        Box<dyn wefton_state_ports::filesystem::RenameDestination>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "new_child_destination is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn identity(&self) -> EntryIdentity {
        default_identity()
    }

    fn validate_for_launch(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn lease(
        &self,
        _relative: &Path,
        _options: &wefton_state_ports::filesystem::LeaseOptions,
    ) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(invalid_input("lease not used"))
    }

    fn stat(&self, relative: &Path) -> Result<Option<EntryIdentity>, WeftonError> {
        let (lock, _) = &*self.shared;
        let g = lock.lock().expect("shared lock");
        if relative == Path::new("locks") && g.locks_dir_exists {
            Ok(Some(default_identity()))
        } else {
            Ok(None)
        }
    }

    fn list(&self, _relative: &Path) -> Result<Vec<PathBuf>, WeftonError> {
        Ok(Vec::new())
    }

    fn read(&self, _relative: &Path) -> Result<Vec<u8>, WeftonError> {
        Err(invalid_input("read not used"))
    }

    fn create_file(
        &self,
        _relative: &Path,
        _bytes: &[u8],
        _permissions: u32,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Err(invalid_input("create_file not used"))
    }

    fn create_directory(&self, relative: &Path) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let (lock, _) = &*self.shared;
        let mut g = lock.lock().expect("shared lock");
        g.fs_create_dir.push(relative.to_path_buf());
        if relative == Path::new("locks") {
            g.locks_dir_exists = true;
        }
        Ok(Box::new(FakeOwned))
    }

    fn create_private_directory(
        &self,
        relative: &Path,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        let (lock, _) = &*self.shared;
        let mut g = lock.lock().expect("shared lock");
        g.fs_create_private_dir.push(relative.to_path_buf());
        if relative == Path::new("locks") {
            g.locks_dir_exists = true;
        }
        Ok(Box::new(FakeOwned))
    }

    fn read_link(&self, _relative: &Path) -> Result<Option<PathBuf>, WeftonError> {
        Ok(None)
    }

    fn create_symlink(
        &self,
        _relative: &Path,
        _target: &Path,
        _directory: bool,
    ) -> Result<(), WeftonError> {
        Err(invalid_input("create_symlink not used"))
    }

    fn remove_link(&self, _relative: &Path) -> Result<(), WeftonError> {
        Err(invalid_input("remove_link not used"))
    }

    fn remove_tree(&self, _relative: &Path) -> Result<(), WeftonError> {
        Err(invalid_input("remove_tree not used"))
    }

    fn acquire_owned(
        &self,
        _relative: &Path,
        _expected: &EntryIdentity,
        _ownership_ref: &str,
    ) -> Result<Box<dyn OwnedEntry>, WeftonError> {
        Err(invalid_input("acquire_owned not used"))
    }

    fn close(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

impl AuditPort for FakeStatePorts {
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
        _event: &wefton_state_ports::audit::SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
        Err(invalid_input("audit not used"))
    }

    fn verify(
        &self,
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        Err(invalid_input("audit not used"))
    }

    fn archive(
        &self,
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        Err(invalid_input("audit not used"))
    }
}

impl CredentialPort for FakeStatePorts {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<DurableCommit<wefton_state_ports::credentials::CredentialReference>, WeftonError>
    {
        Err(wefton_error(
            ErrorCode::Unsupported,
            "unsupported",
            &BTreeMap::new(),
            &registry(),
        ))
    }

    fn acquire(
        &self,
        _reference: &wefton_state_ports::credentials::CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn wefton_state_ports::credentials::CredentialLease>, WeftonError> {
        Err(wefton_error(
            ErrorCode::Unsupported,
            "unsupported",
            &BTreeMap::new(),
            &registry(),
        ))
    }
}

fn insert_record(
    shared: &SharedCell,
    collection: &str,
    id: &str,
    version: u64,
    fields: BTreeMap<String, JsonValue>,
) {
    let mut g = shared_guard(shared);
    g.collections
        .entry(collection.to_string())
        .or_default()
        .insert(
            id.to_string(),
            StoredRecord {
                id: id.to_string(),
                version,
                fields,
            },
        );
}

fn setup_open_success(shared: &SharedCell, data_dir: &Path, repo: &Path, worktree: &Path) {
    insert_record(
        shared,
        "projects",
        P,
        1,
        BTreeMap::from([(
            "repo".to_string(),
            JsonValue::String(repo.display().to_string()),
        )]),
    );
    insert_record(shared, "projects", P2, 1, BTreeMap::new());
    let agent_with_wt = "agent_00000000000000000000000000000001";
    let agent_no_wt = "agent_00000000000000000000000000000002";
    insert_record(
        shared,
        "agents",
        agent_with_wt,
        1,
        BTreeMap::from([
            (
                "worktree".to_string(),
                JsonValue::String(worktree.display().to_string()),
            ),
            ("projectId".to_string(), JsonValue::String(P.to_string())),
        ]),
    );
    insert_record(
        shared,
        "agents",
        agent_no_wt,
        1,
        BTreeMap::from([("projectId".to_string(), JsonValue::String(P2.to_string()))]),
    );
    let _ = data_dir;
}

const LOAD_COLLECTIONS: [&str; 10] = [
    "projects",
    "agents",
    "messages",
    "tasks",
    "leases",
    "approvals",
    "model-policy",
    "runtime-sessions",
    "skills",
    "mcp-servers",
];

#[test]
fn f14_orch_service_default_heartbeat_1000() {
    assert_eq!(default_lock_heartbeat_ms(), 1_000);
}

#[test]
fn f14_orch_service_default_stale_10000() {
    assert_eq!(default_lock_stale_ms(), 10_000);
}

#[test]
fn f14_orch_service_default_timeout_30000() {
    assert_eq!(default_lock_timeout_ms(), 30_000);
}

#[test]
fn f14_orch_service_max_cas_attempts_is_5() {
    assert_eq!(max_cas_attempts(), 5);
}

#[test]
fn f13_orch_service_new_accepts_defaults() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let opts = d_options();
    let service = new_service(state, guard, opts).expect("default D is valid");
    let _ = with_lock(&service, "project", P, &mut || Ok(()));
    let (lock, _) = &*shared;
    let g = lock.lock().expect("shared lock");
    assert_eq!(g.lock_acquire_calls.len(), 1);
    let (_, lock_opts) = &g.lock_acquire_calls[0];
    assert_eq!(lock_opts.timeout, Duration::from_millis(30_000));
    assert_eq!(lock_opts.stale_after, Duration::from_millis(10_000));
}

#[test]
fn f13_orch_service_new_rejects_zero_timeout() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let mut opts = d_options();
    opts.lock_timeout_ms = 0;
    let err = match new_service(state, guard, opts) {
        Err(e) => e,
        Ok(_) => panic!("expected error"),
    };
    assert_eq!(error_code_text(err.code), "INVALID_INPUT");
}

#[test]
fn f13_orch_service_new_rejects_zero_stale() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let mut opts = d_options();
    opts.lock_stale_ms = 0;
    let err = match new_service(state, guard, opts) {
        Err(e) => e,
        Ok(_) => panic!("expected error"),
    };
    assert_eq!(error_code_text(err.code), "INVALID_INPUT");
}

#[test]
fn f13_orch_service_new_rejects_zero_heartbeat() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let mut opts = d_options();
    opts.lock_heartbeat_ms = 0;
    let err = match new_service(state, guard, opts) {
        Err(e) => e,
        Ok(_) => panic!("expected error"),
    };
    assert_eq!(error_code_text(err.code), "INVALID_INPUT");
}

#[test]
fn f13_orch_service_new_rejects_stale_eq_heartbeat() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let mut opts = d_options();
    opts.lock_stale_ms = 1_000;
    opts.lock_heartbeat_ms = 1_000;
    let err = match new_service(state, guard, opts) {
        Err(e) => e,
        Ok(_) => panic!("expected error"),
    };
    assert_eq!(error_code_text(err.code), "INVALID_INPUT");
}

#[test]
fn e_new_service_stale_below_heartbeat_is_rejected() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let mut opts = d_options();
    opts.lock_stale_ms = 999;
    opts.lock_heartbeat_ms = 1_000;
    let err = match new_service(state, guard, opts) {
        Err(e) => e,
        Ok(_) => panic!("expected error"),
    };
    assert_eq!(error_code_text(err.code), "INVALID_INPUT");
}

#[test]
fn f13_orch_service_new_accepts_stale_above_heartbeat() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let mut opts = d_options();
    opts.lock_stale_ms = 1_001;
    opts.lock_heartbeat_ms = 1_000;
    let service = new_service(state, guard, opts).expect("stale above heartbeat");
    let _ = with_lock(&service, "project", P, &mut || Ok(()));
    let (lock, _) = &*shared;
    let g = lock.lock().expect("shared lock");
    assert_eq!(
        g.lock_acquire_calls[0].1.stale_after,
        Duration::from_millis(1_001)
    );
}

#[test]
fn f13_orch_service_new_rejects_relative_verify_root() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let mut opts = d_options();
    opts.verify_root = Some(PathBuf::from("relative/dir"));
    let err = match new_service(state, guard, opts) {
        Err(e) => e,
        Ok(_) => panic!("expected error"),
    };
    assert_eq!(error_code_text(err.code), "INVALID_INPUT");
}

#[test]
fn f13_orch_service_new_accepts_absolute_verify_root() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let mut opts = d_options();
    let root = std::env::temp_dir().join("wefton-verify-root-abs");
    assert!(root.is_absolute());
    opts.verify_root = Some(root);
    assert!(opts.verify_sandbox.is_none());
    let data_dir = opts.data_dir.clone();
    let service = new_service(state, guard, opts).expect("absolute verify_root");
    let repo = std::env::temp_dir().join("wefton-open-repo-abs");
    let worktree = std::env::temp_dir().join("wefton-open-worktree-abs");
    setup_open_success(&shared, &data_dir, &repo, &worktree);
    assert_eq!(open_service(&service), Ok(()));
}

#[test]
fn f13_orch_service_new_rejects_sandbox_without_root() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let mut opts = d_options();
    opts.verify_sandbox = Some(JsonValue::Object(BTreeMap::new()));
    let err = match new_service(state, guard, opts) {
        Err(e) => e,
        Ok(_) => panic!("expected error"),
    };
    assert_eq!(error_code_text(err.code), "INVALID_INPUT");
}

#[test]
fn f13_orch_service_new_accepts_sandbox_with_root() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let mut opts = d_options();
    opts.verify_root = Some(std::env::temp_dir().join("wefton-sandbox-root"));
    opts.verify_sandbox = Some(JsonValue::Object(BTreeMap::new()));
    let data_dir = opts.data_dir.clone();
    assert!(matches!(opts.verify_sandbox, Some(JsonValue::Object(_))));
    let service = new_service(state, guard, opts).expect("sandbox with root");
    let repo = std::env::temp_dir().join("wefton-open-repo-sandbox");
    let worktree = std::env::temp_dir().join("wefton-open-worktree-sandbox");
    setup_open_success(&shared, &data_dir, &repo, &worktree);
    assert_eq!(open_service(&service), Ok(()));
}

#[test]
fn f13_orch_service_open_refuses_synced_data_dir() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    insert_record(&shared, "projects", P, 1, BTreeMap::new());
    insert_record(
        &shared,
        "agents",
        "agent_00000000000000000000000000000001",
        1,
        BTreeMap::new(),
    );
    let opts = d_options();
    FakeLocalFolderGuard::reject_path(
        &shared,
        opts.data_dir.clone(),
        invalid_input("synced data dir"),
    );
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    let err = open_service(&service).unwrap_err();
    assert_eq!(error_code_text(err.code), "INVALID_INPUT");
    let (lock, _) = &*shared;
    let g = lock.lock().expect("shared lock");
    assert!(g.list_calls.is_empty());
    assert!(g.fs_create_dir.is_empty());
}

#[test]
fn f13_orch_service_open_refuses_synced_repo() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let repo = std::env::temp_dir().join("wefton-synced-repo");
    insert_record(
        &shared,
        "projects",
        P,
        1,
        BTreeMap::from([(
            "repo".to_string(),
            JsonValue::String(repo.display().to_string()),
        )]),
    );
    FakeLocalFolderGuard::reject_path(&shared, repo.clone(), invalid_input("synced repo"));
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    let err = open_service(&service).unwrap_err();
    assert_eq!(error_code_text(err.code), "INVALID_INPUT");
    let (lock, _) = &*shared;
    let g = lock.lock().expect("shared lock");
    assert!(g.fs_create_dir.is_empty());
}

#[test]
fn f13_orch_service_open_refuses_synced_worktree() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let worktree = std::env::temp_dir().join("wefton-synced-worktree");
    insert_record(
        &shared,
        "agents",
        "agent_00000000000000000000000000000001",
        1,
        BTreeMap::from([(
            "worktree".to_string(),
            JsonValue::String(worktree.display().to_string()),
        )]),
    );
    FakeLocalFolderGuard::reject_path(&shared, worktree.clone(), invalid_input("synced worktree"));
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    let err = open_service(&service).unwrap_err();
    assert_eq!(error_code_text(err.code), "INVALID_INPUT");
    let (lock, _) = &*shared;
    let g = lock.lock().expect("shared lock");
    assert!(g.fs_create_dir.is_empty());
}

#[test]
fn f13_orch_service_open_creates_locks_and_loads() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let opts = d_options();
    let repo = std::env::temp_dir().join("wefton-open-repo");
    let worktree = std::env::temp_dir().join("wefton-open-worktree");
    setup_open_success(&shared, &opts.data_dir, &repo, &worktree);
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    assert!(open_service(&service).is_ok());
    let (lock, _) = &*shared;
    let g = lock.lock().expect("shared lock");
    assert!(g.guard_checked.contains(&opts.data_dir));
    assert!(g.guard_checked.contains(&repo));
    assert!(g.guard_checked.contains(&worktree));
    assert!(g.fs_create_dir.is_empty());
    assert_eq!(g.fs_create_private_dir, vec![PathBuf::from("locks")]);
    for name in LOAD_COLLECTIONS {
        let count = g.list_calls.iter().filter(|c| c.as_str() == name).count();
        assert_eq!(count, 1, "collection {name}");
    }
}

#[test]
fn f14_orch_service_lock_file_and_options() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    let out = with_lock(&service, "project", P, &mut || Ok(42)).expect("lock ok");
    assert_eq!(out, 42);
    let (lock, _) = &*shared;
    let g = lock.lock().expect("shared lock");
    assert_eq!(g.lock_acquire_calls.len(), 1);
    let (path, opts) = &g.lock_acquire_calls[0];
    assert_eq!(path, &PathBuf::from(format!("locks/project-{P}.lock")));
    assert_eq!(opts.timeout, Duration::from_millis(30_000));
    assert_eq!(opts.stale_after, Duration::from_millis(10_000));
}

#[test]
fn f14_orch_service_lock_kind_names_the_file() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    let _ = with_lock(&service, "msg", P, &mut || Ok(()));
    let (lock, _) = &*shared;
    let g = lock.lock().expect("shared lock");
    assert_eq!(
        g.lock_acquire_calls[0].0,
        PathBuf::from(format!("locks/msg-{P}.lock"))
    );
}

#[test]
fn f14_orch_service_project_lock_is_project_kind() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    let _ = with_project_lock(&service, P, &mut || Ok(()));
    let (lock, _) = &*shared;
    let g = lock.lock().expect("shared lock");
    assert_eq!(
        g.lock_acquire_calls[0].0,
        PathBuf::from(format!("locks/project-{P}.lock"))
    );
}

#[test]
fn f14_orch_service_nested_same_key_fails_at_once() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    let outer = with_lock(&service, "project", P, &mut || {
        let inner = with_lock(&service, "project", P, &mut || Ok(99));
        let err = inner.unwrap_err();
        assert_eq!(error_code_text(err.code), "IO_ERROR");
        assert_eq!(detail_reason(&err), Some("lock_reentrant"));
        Ok(7)
    })
    .expect("outer ok");
    assert_eq!(outer, 7);
    let (lock, _) = &*shared;
    let g = lock.lock().expect("shared lock");
    assert_eq!(g.lock_acquire_calls.len(), 1);
}

#[test]
fn f14_orch_service_nested_other_project_is_allowed() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    let _ = with_lock(&service, "project", P, &mut || {
        with_lock(&service, "project", P2, &mut || Ok(1))
    });
    let (lock, _) = &*shared;
    let g = lock.lock().expect("shared lock");
    assert_eq!(g.lock_acquire_calls.len(), 2);
    assert_eq!(
        g.lock_acquire_calls[0].0,
        PathBuf::from(format!("locks/project-{P}.lock"))
    );
    assert_eq!(
        g.lock_acquire_calls[1].0,
        PathBuf::from(format!("locks/project-{P2}.lock"))
    );
}

#[test]
fn f14_orch_service_two_threads_do_not_overlap() {
    let shared = FakeStatePorts::new().shared;
    let concurrent = Arc::new(AtomicUsize::new(0));
    let max_seen = Arc::new(AtomicUsize::new(0));
    thread::scope(|scope| {
        let c1 = concurrent.clone();
        let m1 = max_seen.clone();
        let cell = shared.clone();
        scope.spawn(move || {
            let state: Arc<dyn StatePorts> = Arc::new(FakeStatePorts::from_shared(cell.clone()));
            let guard: Arc<dyn LocalFolderGuard> = Arc::new(FakeLocalFolderGuard::new(cell));
            let service = mk_service(state, guard);
            assert!(
                with_lock(&service, "project", P, &mut || {
                    let now = c1.fetch_add(1, Ordering::SeqCst) + 1;
                    m1.fetch_max(now, Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(50));
                    c1.fetch_sub(1, Ordering::SeqCst);
                    Ok(())
                })
                .is_ok()
            );
        });
        let c2 = concurrent;
        let m2 = max_seen.clone();
        let cell = shared.clone();
        scope.spawn(move || {
            let state: Arc<dyn StatePorts> = Arc::new(FakeStatePorts::from_shared(cell.clone()));
            let guard: Arc<dyn LocalFolderGuard> = Arc::new(FakeLocalFolderGuard::new(cell));
            let service = mk_service(state, guard);
            assert!(
                with_lock(&service, "project", P, &mut || {
                    let now = c2.fetch_add(1, Ordering::SeqCst) + 1;
                    m2.fetch_max(now, Ordering::SeqCst);
                    thread::sleep(Duration::from_millis(50));
                    c2.fetch_sub(1, Ordering::SeqCst);
                    Ok(())
                })
                .is_ok()
            );
        });
    });
    assert_eq!(max_seen.load(Ordering::SeqCst), 1);
    let g = shared_guard(&shared);
    assert_eq!(g.lock_release_count, 2);
}

#[test]
fn f14_orch_service_lock_released_after_success() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    assert!(with_lock(&service, "project", P, &mut || Ok(())).is_ok());
    let (lock, _) = &*shared;
    let g = lock.lock().expect("shared lock");
    assert_eq!(g.lock_release_count, 1);
}

#[test]
fn f14_orch_service_lock_released_after_error() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    let conflict = wefton_error(
        ErrorCode::Conflict,
        "body conflict",
        &BTreeMap::new(),
        &registry(),
    );
    let err = match with_lock::<()>(&service, "project", P, &mut || Err(conflict.clone())) {
        Err(e) => e,
        Ok(_) => panic!("expected error"),
    };
    assert_eq!(error_code_text(err.code), "CONFLICT");
    let (lock, _) = &*shared;
    let g = lock.lock().expect("shared lock");
    assert_eq!(g.lock_release_count, 1);
}

#[test]
fn f14_orch_service_acquire_timeout_passes_through() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let mut details = BTreeMap::new();
    details.insert(
        "reason".to_string(),
        JsonValue::String("lock_timeout".to_string()),
    );
    let timeout_err = wefton_error(
        ErrorCode::IoError,
        "lock wait timed out",
        &details,
        &registry(),
    );
    {
        let (lock, _) = &*shared;
        let mut g = lock.lock().expect("shared lock");
        g.lock_acquire_error = Some(timeout_err.clone());
    }
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    let err = with_lock(&service, "project", P, &mut || {
        let (lock, _) = &*shared;
        let mut g = lock.lock().expect("shared lock");
        g.body_ran = true;
        Ok(())
    })
    .unwrap_err();
    assert_eq!(error_code_text(err.code), "IO_ERROR");
    assert_eq!(detail_reason(&err), Some("lock_timeout"));
    let (lock, _) = &*shared;
    let g = lock.lock().expect("shared lock");
    assert!(!g.body_ran);
    assert_eq!(g.lock_release_count, 0);
}

#[test]
fn f14_orch_service_lock_rejects_unsafe_project_id() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    let mut ran = false;
    let err = with_lock(&service, "project", "../evil", &mut || {
        ran = true;
        Ok(())
    })
    .unwrap_err();
    assert_eq!(error_code_text(err.code), "NOT_FOUND");
    assert!(!ran);
    let (lock, _) = &*shared;
    let g = lock.lock().expect("shared lock");
    assert!(g.lock_acquire_calls.is_empty());
}

#[test]
fn f14_orch_service_cas_applies_patch() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    insert_record(
        &shared,
        "tasks",
        TASK_ID,
        3,
        BTreeMap::from([(
            "state".to_string(),
            JsonValue::String("PENDING".to_string()),
        )]),
    );
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    let out = cas(&service, "tasks", TASK_ID, &mut |current| {
        assert_eq!(current.version, 3);
        Ok(Some(JsonValue::Object(BTreeMap::from([(
            "state".to_string(),
            JsonValue::String("DONE".to_string()),
        )]))))
    })
    .expect("cas ok")
    .expect("some record");
    assert_eq!(field_str(&out, "state"), Some("DONE"));
    let (lock, _) = &*shared;
    let g = lock.lock().expect("shared lock");
    assert_eq!(g.update_count, 1);
    assert_eq!(g.update_versions, vec![Some(3)]);
}

#[test]
fn f14_orch_service_cas_none_skips_write() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    insert_record(
        &shared,
        "tasks",
        TASK_ID,
        1,
        BTreeMap::from([(
            "state".to_string(),
            JsonValue::String("PENDING".to_string()),
        )]),
    );
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    assert!(
        cas(&service, "tasks", TASK_ID, &mut |_| Ok(None))
            .unwrap()
            .is_none()
    );
    let (lock, _) = &*shared;
    let g = lock.lock().expect("shared lock");
    assert_eq!(g.update_count, 0);
}

#[test]
fn f14_orch_service_cas_conflict_reruns_plan() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    insert_record(
        &shared,
        "tasks",
        TASK_ID,
        3,
        BTreeMap::from([(
            "state".to_string(),
            JsonValue::String("PENDING".to_string()),
        )]),
    );
    {
        let (lock, _) = &*shared;
        let mut g = lock.lock().expect("shared lock");
        g.update_outcomes = vec![Err(ErrorCode::Conflict)];
        g.conflict_bump_version = true;
    }
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    let mut versions = Vec::new();
    let out = cas(&service, "tasks", TASK_ID, &mut |current| {
        versions.push(current.version);
        Ok(Some(JsonValue::Object(BTreeMap::from([(
            "state".to_string(),
            JsonValue::String("DONE".to_string()),
        )]))))
    })
    .expect("cas ok")
    .expect("record");
    assert_eq!(versions, vec![3, 4]);
    assert_eq!(field_str(&out, "state"), Some("DONE"));
}

#[test]
fn f14_orch_service_cas_succeeds_on_fifth_attempt() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    insert_record(
        &shared,
        "tasks",
        TASK_ID,
        1,
        BTreeMap::from([(
            "state".to_string(),
            JsonValue::String("PENDING".to_string()),
        )]),
    );
    {
        let (lock, _) = &*shared;
        let mut g = lock.lock().expect("shared lock");
        g.update_outcomes = vec![
            Err(ErrorCode::Conflict),
            Err(ErrorCode::Conflict),
            Err(ErrorCode::Conflict),
            Err(ErrorCode::Conflict),
        ];
        g.conflict_bump_version = true;
    }
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    let mut plans = 0u32;
    assert!(
        cas(&service, "tasks", TASK_ID, &mut |_| {
            plans += 1;
            Ok(Some(JsonValue::Object(BTreeMap::from([(
                "state".to_string(),
                JsonValue::String("DONE".to_string()),
            )]))))
        },)
        .unwrap()
        .is_some()
    );
    assert_eq!(plans, 5);
}

#[test]
fn f14_orch_service_cas_stops_after_five_conflicts() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    insert_record(
        &shared,
        "tasks",
        TASK_ID,
        1,
        BTreeMap::from([(
            "state".to_string(),
            JsonValue::String("PENDING".to_string()),
        )]),
    );
    {
        let (lock, _) = &*shared;
        let mut g = lock.lock().expect("shared lock");
        g.update_outcomes = vec![
            Err(ErrorCode::Conflict),
            Err(ErrorCode::Conflict),
            Err(ErrorCode::Conflict),
            Err(ErrorCode::Conflict),
            Err(ErrorCode::Conflict),
        ];
        g.conflict_bump_version = true;
    }
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    let mut plans = 0u32;
    let err = cas(&service, "tasks", TASK_ID, &mut |_| {
        plans += 1;
        Ok(Some(JsonValue::Object(BTreeMap::from([(
            "state".to_string(),
            JsonValue::String("DONE".to_string()),
        )]))))
    })
    .unwrap_err();
    assert_eq!(error_code_text(err.code), "CONFLICT");
    assert_eq!(plans, 5);
    let (lock, _) = &*shared;
    let g = lock.lock().expect("shared lock");
    assert_eq!(g.update_count, 5);
}

#[test]
fn f14_orch_service_cas_other_error_not_retried() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    insert_record(
        &shared,
        "tasks",
        TASK_ID,
        1,
        BTreeMap::from([(
            "state".to_string(),
            JsonValue::String("PENDING".to_string()),
        )]),
    );
    {
        let (lock, _) = &*shared;
        let mut g = lock.lock().expect("shared lock");
        g.update_outcomes = vec![Err(ErrorCode::IoError)];
    }
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    let mut plans = 0u32;
    let err = cas(&service, "tasks", TASK_ID, &mut |_| {
        plans += 1;
        Ok(Some(JsonValue::Object(BTreeMap::from([(
            "state".to_string(),
            JsonValue::String("DONE".to_string()),
        )]))))
    })
    .unwrap_err();
    assert_eq!(error_code_text(err.code), "IO_ERROR");
    assert_eq!(plans, 1);
}

#[test]
fn f14_orch_service_cas_missing_record() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    let mut plans = 0u32;
    let err = cas(&service, "tasks", TASK_ID, &mut |_| {
        plans += 1;
        Ok(None)
    })
    .unwrap_err();
    assert_eq!(error_code_text(err.code), "NOT_FOUND");
    assert_eq!(plans, 0);
}

#[test]
fn f13_orch_service_events_rejects_limit_zero() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    let err = events(&service, P, 0, 0).unwrap_err();
    assert_eq!(error_code_text(err.code), "INVALID_INPUT");
}

#[test]
fn f13_orch_service_events_rejects_limit_1001() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    let err = events(&service, P, 0, 1_001).unwrap_err();
    assert_eq!(error_code_text(err.code), "INVALID_INPUT");
}

#[test]
fn e_events_limit_999_is_accepted_by_limit_validation() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let service = mk_service(state, guard);
    let err = events(&service, P, 0, 999).unwrap_err();
    assert_eq!(error_code_text(err.code), "NOT_FOUND");
}

#[test]
fn e_events_limit_1000_is_accepted_by_limit_validation() {
    let state = Arc::new(FakeStatePorts::new());
    let guard = Arc::new(FakeLocalFolderGuard::new(state.shared.clone()));
    let service = mk_service(state, guard);
    let err = events(&service, P, 0, 1000).unwrap_err();
    assert_eq!(error_code_text(err.code), "NOT_FOUND");
}

#[test]
fn f13_orch_service_events_unknown_project() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    let err = events(&service, P, 0, 10).unwrap_err();
    assert_eq!(error_code_text(err.code), "NOT_FOUND");
}

#[test]
fn e_events_known_project_is_supported() {
    let state = Arc::new(FakeStatePorts::new());
    let shared = state.shared.clone();
    let guard = Arc::new(FakeLocalFolderGuard::new(shared.clone()));
    let service = mk_service(state, guard);
    insert_record(&shared, "projects", P2, 1, BTreeMap::new());
    let err = events(&service, P2, 0, 10).unwrap_err();
    assert_eq!(error_code_text(err.code), "UNSUPPORTED");
}
