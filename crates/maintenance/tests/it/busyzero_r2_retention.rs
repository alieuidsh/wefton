//! The retention resume-mark save runs under
//! `without_lock_wait` like the review recovery scan, and like that scan
//! (and like every sibling in the same function) it must defer the pass
//! on a busy store instead of failing it with
//! `database is busy (waited 0 seconds)`. Both `save_position` call
//! sites are covered below, plus the non-busy error still failing.
//!
//! Through the public `prune_data_dir`: the unit under test is reached
//! with a real directory (the inventory reads real files) and a store
//! that answers busy on resume-mark writes only.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_feature_ports::agents::AgentService;
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_host_state::fs_boundary::HostFilesystemAdapter;
use wefton_maintenance::ops_retention_data::{DataRetentionRequest, prune_data_dir};
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::credentials::CredentialPort;
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::reservation::Timer;
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions,
    StatePorts, StorePort, StoredRecord, VersionedPatch,
};
use wefton_testkit::agents::FakeAgentService;
use wefton_testkit::state::FakeStatePorts;
use wefton_testkit::store::FakeStore;

/// Mirrors the reply-evidence mark collection in
/// `ops_retention_reply` (private there): a stale or fresh resume mark.
const STATE: &str = "reply-retention";

/// The contracted shape of a busy store answer: what
/// `st_sqlite_engine::busy_error` builds after a zero wait, and what
/// `reservation::timed_out` (used by every sibling below) recognizes.
fn busy_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "database is busy (waited 0 seconds)".into(),
        details: BTreeMap::from([
            ("reason".into(), JsonValue::String("lock_timeout".into())),
            ("retryable".into(), JsonValue::Bool(true)),
            (
                "waited_secs".into(),
                JsonValue::Number(JsonNumber::Unsigned(0)),
            ),
        ]),
    }
}

fn corrupt_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "storage I/O failed".into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String("schema_corrupt".into()))]),
    }
}

struct ZeroTimer;
impl Timer for ZeroTimer {
    fn elapsed(&self) -> Duration {
        Duration::ZERO
    }
    fn sleep(&self, _duration: Duration) {}
}

/// Pass-through store that answers with a planted error on resume-mark
/// writes only, the way a momentary SQLite lock lands on the one write
/// of this pass while its reads (sweep lock, mark read, protection
/// snapshot) succeed.
struct BusyMarkStore<'a> {
    inner: &'a FakeStore,
    timer: Arc<ZeroTimer>,
    mark_error: WeftonError,
}

impl StorePort for BusyMarkStore<'_> {
    fn reservation_timer(&self) -> Option<Arc<dyn Timer>> {
        Some(self.timer.clone())
    }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.inner.get(collection, id)
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.inner.list(collection, predicate)
    }
    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if collection == STATE {
            return Err(self.mark_error.clone());
        }
        self.inner.insert(collection, record)
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if collection == STATE {
            return Err(self.mark_error.clone());
        }
        self.inner.update(collection, id, expected_version, mutator)
    }
    fn update_many(
        &self,
        collection: &str,
        patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        self.inner.update_many(collection, patches)
    }
    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.inner.delete(collection, id, expected_version)
    }
    fn prune(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.inner.prune(collection, predicate, dry_run)
    }
    fn archive_and_prune(
        &self,
        collection: &str,
        archive_collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        self.inner
            .archive_and_prune(collection, archive_collection, predicate, summarize)
    }
    fn commit_audited(
        &self,
        changes: &[AuditedChange],
        obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.inner.commit_audited(changes, obligations)
    }
    fn acquire_file_lock(
        &self,
        lock_file: &Path,
        options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        self.inner.acquire_file_lock(lock_file, options)
    }
}

struct BusyState {
    inner: &'static FakeStatePorts,
    marks: BusyMarkStore<'static>,
    fs: HostFilesystemAdapter,
}

impl BusyState {
    fn new(data: &Path, inner: &'static FakeStatePorts, mark_error: WeftonError) -> Self {
        Self {
            inner,
            marks: BusyMarkStore {
                inner: &inner.store,
                timer: Arc::new(ZeroTimer),
                mark_error,
            },
            fs: wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap(),
        }
    }
}

impl StatePorts for BusyState {
    fn store(&self) -> &dyn StorePort {
        &self.marks
    }
    fn audit(&self) -> &dyn AuditPort {
        &self.inner.audit
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        &self.fs
    }
    fn credentials(&self) -> &dyn CredentialPort {
        &self.inner.credentials
    }
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(&self.marks)
    }
}

fn policy() -> JsonValue {
    let number = |value| JsonValue::Number(JsonNumber::Unsigned(value));
    JsonValue::Object(BTreeMap::from([(
        "limits".into(),
        JsonValue::Object(BTreeMap::from([(
            "retention".into(),
            JsonValue::Object(BTreeMap::from([
                ("run_log_days".into(), number(14)),
                ("temp_days".into(), number(7)),
                ("reports_days".into(), number(90)),
                ("reports_max_mb".into(), number(1)),
                ("review_copies_retained_days".into(), number(14)),
                ("review_copies_retained_max_mb".into(), number(2048)),
            ])),
        )])),
    )]))
}

fn request(data_dir: PathBuf, now: SystemTime) -> DataRetentionRequest {
    DataRetentionRequest {
        data_dir,
        project: wefton_feature_ports::projects::ProjectRecord {
            id: "p".into(),
            name: "p".into(),
            repo: None,
            policy: policy(),
            created_at: UNIX_EPOCH,
        },
        actor: "system:runner".into(),
        dry_run: false,
        now,
    }
}

fn busy_shape(error: &WeftonError) -> bool {
    error.details.get("reason") == Some(&JsonValue::String("lock_timeout".into()))
        && error.details.get("retryable") == Some(&JsonValue::Bool(true))
}

fn agents() -> impl AgentService {
    FakeAgentService::new()
}

#[test]
fn busyzero_r2_resume_mark_busy_defers_early_return() {
    // Site 1 (early return): a stale resume mark plus no files. The pass
    // must clear the mark, or — when the store is momentarily busy —
    // defer the pass like the sweep-lock and mark-read siblings do.
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().to_path_buf();
    std::fs::create_dir_all(data.join("evidence").join("p").join("reply-evidence")).unwrap();
    let state: &'static FakeStatePorts = Box::leak(Box::new(FakeStatePorts::new()));
    state.store.seed(
        STATE,
        StoredRecord {
            id: "p".into(),
            version: 1,
            fields: BTreeMap::from([("after".into(), JsonValue::String("reply-old.txt".into()))]),
        },
    );
    let now = SystemTime::now();
    let result = prune_data_dir(
        &BusyState::new(&data, state, busy_error()),
        &agents(),
        &request(data, now),
    );
    match result {
        Err(error) if busy_shape(&error) => panic!(
            "a busy resume-mark save fails the retention pass with {error:?}; it must defer like its siblings"
        ),
        Err(error) => panic!("unexpected retention error: {error:?}"),
        Ok(_) => {}
    }
}

#[test]
fn busyzero_r2_resume_mark_busy_defers_tail_save() {
    // Site 2 (tail save): one fresh protected reply over a 1 MiB cap. The
    // pass keeps it, then must write its resume mark — or defer the pass
    // when the store is momentarily busy, like the candidate-removal
    // sibling (`break` on `timed_out`) does.
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().to_path_buf();
    let replies = data.join("evidence").join("p").join("reply-evidence");
    std::fs::create_dir_all(&replies).unwrap();
    std::fs::write(replies.join("reply-turn1.txt"), vec![0u8; 2 * 1024 * 1024]).unwrap();
    let state: &'static FakeStatePorts = Box::leak(Box::new(FakeStatePorts::new()));
    state.store.seed(
        "tasks",
        StoredRecord {
            id: "t1".into(),
            version: 1,
            fields: BTreeMap::from([
                ("state".into(), JsonValue::String("REPORTED".into())),
                (
                    "workerTurnReplies".into(),
                    JsonValue::Array(vec![JsonValue::Object(BTreeMap::from([(
                        "turnId".into(),
                        JsonValue::String("turn1".into()),
                    )]))]),
                ),
            ]),
        },
    );
    let now = SystemTime::now();
    let result = prune_data_dir(
        &BusyState::new(&data, state, busy_error()),
        &agents(),
        &request(data, now),
    );
    match result {
        Err(error) if busy_shape(&error) => panic!(
            "a busy resume-mark save fails the retention pass with {error:?}; it must defer like its siblings"
        ),
        Err(error) => panic!("unexpected retention error: {error:?}"),
        Ok(_) => {}
    }
}

#[test]
fn busyzero_r2_resume_mark_other_error_still_fails() {
    // Only a busy store defers: any other resume-mark error still fails
    // the pass loudly through the same call.
    let tmp = tempfile::tempdir().unwrap();
    let data = tmp.path().to_path_buf();
    std::fs::create_dir_all(data.join("evidence").join("p").join("reply-evidence")).unwrap();
    let state: &'static FakeStatePorts = Box::leak(Box::new(FakeStatePorts::new()));
    state.store.seed(
        STATE,
        StoredRecord {
            id: "p".into(),
            version: 1,
            fields: BTreeMap::from([("after".into(), JsonValue::String("reply-old.txt".into()))]),
        },
    );
    let now = SystemTime::now();
    let result = prune_data_dir(
        &BusyState::new(&data, state, corrupt_error()),
        &agents(),
        &request(data, now),
    );
    match result {
        Err(error)
            if error.details.get("reason") == Some(&JsonValue::String("schema_corrupt".into())) => {
        }
        Err(error) => panic!("wrong retention error: {error:?}"),
        Ok(_) => panic!("a corrupt resume-mark save must fail the pass"),
    }
}
