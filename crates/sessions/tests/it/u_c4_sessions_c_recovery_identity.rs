use crate::continuity_scope;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use wefton_contracts::platform_records::{PlatformScope, interface_revision};
use wefton_contracts::platform_tree_records::{WorkClaimStatus, WorkIdentity};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_sessions::sessions::recovery_identity::{
    claim_work, fence_owner_epoch, take_over_ended_attempt,
};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StorePort, StoredRecord, VersionedPatch,
};

fn scope() -> PlatformScope {
    PlatformScope {
        os: "linux".into(),
        user_identity: "alice".into(),
        data_dir_identity: "data-1".into(),
        project_id: Some("proj".into()),
    }
}

fn work_identity(owner_epoch: u64, attempt: &str) -> WorkIdentity {
    WorkIdentity {
        interface_revision: interface_revision(),
        schema_version: 1,
        request_id: "req-1".into(),
        scope: scope(),
        reason_code: "recovery".into(),
        project_id: "proj".into(),
        agent_id: "agent-a".into(),
        run_id: "run-1".into(),
        session_id: "sess-1".into(),
        turn_id: Some("turn-1".into()),
        attempt_id: attempt.into(),
        request_message_ids: vec!["msg-1".into()],
        task_ids: vec!["task-1".into()],
        runtime_id: "cursor.cursor".into(),
        mode: "agent".into(),
        context_identity_ref: "ctx-1".into(),
        owner_epoch,
        checkpoint_ref: None,
        stop_intent_revision: 1,
        predecessor_attempt_id: None,
    }
}

#[derive(Default)]
struct FakeStore {
    collections: Mutex<BTreeMap<String, Vec<StoredRecord>>>,
    insert_calls: AtomicUsize,
    fail_insert: bool,
    fail_claim_once: AtomicBool,
    claim_lock: Arc<(Mutex<bool>, Condvar)>,
}

struct ClaimLock(Arc<(Mutex<bool>, Condvar)>);

impl Drop for ClaimLock {
    fn drop(&mut self) {
        let (held, ready) = self.0.as_ref();
        *held.lock().unwrap() = false;
        ready.notify_one();
    }
}

impl AdvisoryLock for ClaimLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }

    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

impl FakeStore {
    fn seed_scope_epoch(&self, epoch: u64, revision: u64, active: Option<&str>) {
        let mut fields = BTreeMap::new();
        fields.insert(
            "ownerEpoch".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(epoch)),
        );
        fields.insert(
            "durableRevision".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(revision)),
        );
        if let Some(attempt) = active {
            fields.insert(
                "activeAttemptId".to_string(),
                JsonValue::String(attempt.to_string()),
            );
        }
        let record = StoredRecord {
            id: "proj/agent-a/run-1".to_string(),
            version: 1,
            fields,
        };
        self.collections
            .lock()
            .expect("fake store lock")
            .entry("recovery_work_scope".to_string())
            .or_default()
            .push(record);
    }

    fn seed_record(&self, collection: &str, id: &str, fields: BTreeMap<String, JsonValue>) {
        let record = StoredRecord {
            id: id.to_string(),
            version: 1,
            fields,
        };
        self.collections
            .lock()
            .expect("fake store lock")
            .entry(collection.to_string())
            .or_default()
            .push(record);
    }

    fn writes(&self) -> usize {
        self.insert_calls.load(Ordering::SeqCst)
    }
}

fn copy_record(record: &StoredRecord) -> StoredRecord {
    StoredRecord {
        id: record.id.clone(),
        version: record.version,
        fields: record.fields.clone(),
    }
}

fn store_err() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "fake store failure".to_string(),
        details: BTreeMap::new(),
    }
}

impl StorePort for FakeStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(self
            .collections
            .lock()
            .expect("fake store lock")
            .get(collection)
            .and_then(|rows| rows.iter().find(|r| r.id == id))
            .map(copy_record))
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(self
            .collections
            .lock()
            .expect("fake store lock")
            .get(collection)
            .map(|rows| {
                rows.iter()
                    .filter(|r| predicate(r))
                    .map(copy_record)
                    .collect()
            })
            .unwrap_or_default())
    }

    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if self.fail_insert
            || (collection == "recovery_dispatch_claims"
                && self.fail_claim_once.swap(false, Ordering::SeqCst))
        {
            return Err(store_err());
        }
        let mut collections = self.collections.lock().expect("fake store lock");
        if collections
            .get(collection)
            .is_some_and(|rows| rows.iter().any(|row| row.id == record.id))
        {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "duplicate record".to_string(),
                details: BTreeMap::new(),
            });
        }
        self.insert_calls.fetch_add(1, Ordering::SeqCst);
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        collections
            .entry(collection.to_string())
            .or_default()
            .push(stored.clone());
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut collections = self.collections.lock().expect("fake store lock");
        let row = collections
            .get_mut(collection)
            .and_then(|rows| rows.iter_mut().find(|r| r.id == id))
            .ok_or_else(|| WeftonError {
                code: ErrorCode::NotFound,
                message: "missing record".to_string(),
                details: BTreeMap::new(),
            })?;
        if let Some(expected) = expected_version
            && row.version != expected
        {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "version mismatch".to_string(),
                details: BTreeMap::new(),
            });
        }
        row.version = row.version.saturating_add(1);
        if let Some(replacement) = mutator(row)? {
            *row = replacement;
        }
        self.insert_calls.fetch_add(1, Ordering::SeqCst);
        Ok(DurableCommit {
            value: copy_record(row),
        })
    }

    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(store_err())
    }

    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        let mut collections = self.collections.lock().expect("fake store lock");
        let rows = collections.entry(collection.to_string()).or_default();
        let Some(at) = rows.iter().position(|row| row.id == id) else {
            return Ok(DurableCommit { value: false });
        };
        if expected_version.is_some_and(|expected| rows[at].version != expected) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "version mismatch".to_string(),
                details: BTreeMap::new(),
            });
        }
        rows.remove(at);
        Ok(DurableCommit { value: true })
    }

    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(store_err())
    }

    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(store_err())
    }

    fn acquire_file_lock(
        &self,
        lock_file: &std::path::Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        if lock_file == std::path::Path::new("locks/recovery-claim.lock") {
            let (held, ready) = self.claim_lock.as_ref();
            *ready
                .wait_while(held.lock().unwrap(), |held| *held)
                .unwrap() = true;
            Ok(Box::new(ClaimLock(self.claim_lock.clone())))
        } else {
            Ok(Box::new(continuity_scope::TestLock))
        }
    }
}

#[test]
fn f6_stale_epoch() {
    let store = FakeStore::default();
    store.seed_scope_epoch(7, 2, None);
    let identity = work_identity(6, "attempt-1");
    let fence = fence_owner_epoch(&identity, &store).expect("fence");
    assert_eq!(fence.status, WorkClaimStatus::Conflict);
    assert_eq!(fence.owner_epoch, 7);
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Conflict);
    assert_eq!(store.writes(), 0);
}

#[test]
fn f6_stale_epoch_no_write() {
    let store = FakeStore::default();
    store.seed_scope_epoch(7, 1, Some("attempt-old"));
    seed_claim(&store, &work_identity(7, "attempt-old"));
    let identity = work_identity(6, "attempt-old");
    let fence = fence_owner_epoch(&identity, &store).expect("fence");
    assert_eq!(fence.status, WorkClaimStatus::Conflict);
    assert_eq!(fence.owner_epoch, 7);
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Conflict);
    assert_eq!(store.writes(), 0);
}

#[test]
fn f10_before_dispatch() {
    let store = FakeStore::default();
    store.seed_scope_epoch(3, 1, None);
    let identity = work_identity(3, "attempt-1");
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Claimed);
    assert_eq!(claim.identity.request_id, "req-1");
    assert_eq!(claim.identity.run_id, "run-1");
    assert_eq!(claim.identity.attempt_id, "attempt-1");
    assert_eq!(claim.durable_revision, 2);
    assert!(store.writes() >= 2);
}

#[test]
fn f11_interrupted_write() {
    let store = FakeStore::default();
    store.fail_claim_once.store(true, Ordering::SeqCst);
    let identity = work_identity(2, "attempt-1");
    let error = claim_work(&identity, &store).expect_err("interrupted claim");
    assert_eq!(error.code, ErrorCode::IoError);
    assert!(
        store
            .get("recovery_dispatch_claims", "attempt-1")
            .expect("read")
            .is_none()
    );
    let scope = store
        .get("recovery_work_scope", "proj/agent-a/run-1")
        .expect("read")
        .expect("scope record");
    assert!(matches!(
        scope.fields.get("claimIntent"),
        Some(JsonValue::Object(_))
    ));
    let second = claim_work(&identity, &store).expect("recover claim");
    assert_eq!(second.status, WorkClaimStatus::Existing);
    assert_eq!(second.identity.request_id, "req-1");
    let record = store
        .get("recovery_dispatch_claims", "attempt-1")
        .expect("read")
        .expect("claim record");
    assert_eq!(record.version, 1);
    assert_eq!(
        record.fields.get("requestId"),
        Some(&JsonValue::String("req-1".into()))
    );
    let writes = store.writes();
    assert_eq!(
        claim_work(&identity, &store).expect("repeat").status,
        WorkClaimStatus::Existing
    );
    assert_eq!(store.writes(), writes);
}

#[test]
fn a_new_attempt_replaces_an_interrupted_claim_intent() {
    use wefton_sessions::sessions::recovery_identity::verify_claimed_work;

    let store = FakeStore::default();
    store.fail_claim_once.store(true, Ordering::SeqCst);
    let first = work_identity(2, "attempt-first");
    let second = work_identity(2, "attempt-second");
    assert_eq!(
        claim_work(&first, &store).unwrap_err().code,
        ErrorCode::IoError
    );
    assert!(!verify_claimed_work(&first, &store).unwrap());
    assert_eq!(
        claim_work(&second, &store).unwrap().status,
        WorkClaimStatus::Claimed
    );
    assert!(verify_claimed_work(&second, &store).unwrap());
    assert_eq!(
        claim_work(&first, &store).unwrap().status,
        WorkClaimStatus::Conflict
    );
}

#[test]
fn edge_fence_valid() {
    let store = FakeStore::default();
    store.seed_scope_epoch(2, 1, None);
    let identity = work_identity(2, "attempt-1");
    let fence = fence_owner_epoch(&identity, &store).expect("fence");
    assert_eq!(fence.status, WorkClaimStatus::Claimed);
}

#[test]
fn edge_claim_valid() {
    let store = FakeStore::default();
    let identity = work_identity(1, "attempt-1");
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Claimed);
}

#[test]
fn edge_claim_empty_project() {
    let store = FakeStore::default();
    let mut identity = work_identity(1, "attempt-1");
    identity.project_id.clear();
    let err = claim_work(&identity, &store).expect_err("invalid");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn edge_fence_empty_attempt() {
    let store = FakeStore::default();
    let mut identity = work_identity(1, "attempt-1");
    identity.attempt_id.clear();
    let err = fence_owner_epoch(&identity, &store).expect_err("invalid");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn edge_stale_epoch_control() {
    let store = FakeStore::default();
    store.seed_scope_epoch(5, 1, None);
    let identity = work_identity(5, "attempt-1");
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Claimed);
}

#[test]
fn edge_stale_epoch_conflict() {
    let store = FakeStore::default();
    store.seed_scope_epoch(5, 1, None);
    let identity = work_identity(4, "attempt-1");
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Conflict);
    assert_eq!(store.writes(), 0);
}

#[test]
fn edge_duplicate_attempt_existing() {
    let store = FakeStore::default();
    store.seed_scope_epoch(2, 3, Some("attempt-1"));
    let identity = work_identity(2, "attempt-1");
    seed_claim(&store, &identity);
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Existing);
    assert_eq!(store.writes(), 0);
}

#[test]
fn ended_attempt_hands_the_run_to_the_next_attempt_of_its_epoch_only() {
    let store = FakeStore::default();
    store.seed_scope_epoch(2, 3, Some("attempt-1"));
    let ended = work_identity(2, "attempt-1");
    seed_claim(&store, &ended);
    let next = work_identity(2, "attempt-2");
    assert_eq!(
        claim_work(&next, &store).expect("claim").status,
        WorkClaimStatus::Conflict
    );
    for (epoch, attempt) in [(1, "attempt-2"), (3, "attempt-2"), (2, "attempt-1")] {
        let other = work_identity(epoch, attempt);
        assert!(!take_over_ended_attempt(&other, &store).expect("take over"));
    }
    assert!(take_over_ended_attempt(&next, &store).expect("take over"));
    assert!(!take_over_ended_attempt(&next, &store).expect("nothing active"));
    assert_eq!(
        claim_work(&next, &store).expect("claim").status,
        WorkClaimStatus::Claimed
    );
    assert_eq!(
        fence_owner_epoch(&ended, &store).expect("fence").status,
        WorkClaimStatus::Conflict
    );
}

#[test]
fn edge_store_io_failure() {
    let store = FakeStore {
        fail_insert: true,
        ..FakeStore::default()
    };
    let identity = work_identity(1, "attempt-1");
    let err = claim_work(&identity, &store).expect_err("io");
    assert_eq!(err.code, ErrorCode::IoError);
}

fn seed_claim(store: &FakeStore, identity: &WorkIdentity) {
    let fixture = FakeStore::default();
    let result = claim_work(identity, &fixture).expect("fixture claim");
    assert_eq!(result.status, WorkClaimStatus::Claimed);
    let record = fixture
        .get("recovery_dispatch_claims", &identity.attempt_id)
        .expect("read")
        .expect("claim record");
    store.seed_record(
        "recovery_dispatch_claims",
        &identity.attempt_id,
        record.fields,
    );
}

fn unsigned(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

#[test]
fn edge_fence_all_text_empty() {
    let store = FakeStore::default();
    let mut identity = work_identity(1, "attempt-1");
    identity.project_id.clear();
    identity.agent_id.clear();
    identity.run_id.clear();
    identity.session_id.clear();
    identity.request_id.clear();
    identity.attempt_id.clear();
    let err = fence_owner_epoch(&identity, &store).expect_err("invalid");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn edge_fence_empty_lists() {
    let store = FakeStore::default();
    let mut identity = work_identity(2, "attempt-1");
    identity.request_message_ids.clear();
    identity.task_ids.clear();
    let fence = fence_owner_epoch(&identity, &store).expect("fence");
    assert_eq!(fence.status, WorkClaimStatus::Claimed);
    assert!(fence.identity.request_message_ids.is_empty());
    assert!(fence.identity.task_ids.is_empty());
}

struct FenceClaimProjectCase {
    name: &'static str,
    scope: u64,
    project: &'static str,
    fence: bool,
}

const FENCE_CLAIM_PROJECT_CASES: &[FenceClaimProjectCase] = &[
    FenceClaimProjectCase {
        name: "edge_fence_whitespace_project",
        scope: 2,
        project: "  ",
        fence: true,
    },
    FenceClaimProjectCase {
        name: "edge_fence_non_ascii_project",
        scope: 2,
        project: "プロジェクト",
        fence: true,
    },
    FenceClaimProjectCase {
        name: "edge_claim_whitespace_project",
        scope: 1,
        project: "  ",
        fence: false,
    },
    FenceClaimProjectCase {
        name: "edge_claim_non_ascii_project",
        scope: 1,
        project: "プロジェクト",
        fence: false,
    },
];

#[test]
fn edge_fence_claim_project_variants() {
    for case in FENCE_CLAIM_PROJECT_CASES {
        let store = FakeStore::default();
        let mut identity = work_identity(case.scope, "attempt-1");
        identity.project_id = case.project.into();
        if case.fence {
            let fence = fence_owner_epoch(&identity, &store)
                .unwrap_or_else(|error| panic!("case {}: fence: {error:?}", case.name));
            assert_eq!(fence.status, WorkClaimStatus::Claimed, "case {}", case.name);
            assert_eq!(
                fence.identity.project_id, case.project,
                "case {}",
                case.name
            );
        } else {
            let claim = claim_work(&identity, &store)
                .unwrap_or_else(|error| panic!("case {}: claim: {error:?}", case.name));
            assert_eq!(claim.status, WorkClaimStatus::Claimed, "case {}", case.name);
            assert_eq!(
                claim.identity.project_id, case.project,
                "case {}",
                case.name
            );
        }
    }
}

#[test]
fn edge_fence_whitespace_attempt() {
    let store = FakeStore::default();
    let identity = work_identity(2, "  ");
    let fence = fence_owner_epoch(&identity, &store).expect("fence");
    assert_eq!(fence.status, WorkClaimStatus::Claimed);
    assert_eq!(fence.identity.attempt_id, "  ");
}

#[test]
fn edge_fence_zero_stop_revision() {
    let store = FakeStore::default();
    let mut identity = work_identity(2, "attempt-1");
    identity.stop_intent_revision = 0;
    let fence = fence_owner_epoch(&identity, &store).expect("fence");
    assert_eq!(fence.status, WorkClaimStatus::Claimed);
    assert_eq!(fence.identity.stop_intent_revision, 0);
}

#[test]
fn edge_fence_absent_optional() {
    let store = FakeStore::default();
    let mut identity = work_identity(2, "attempt-1");
    identity.turn_id = None;
    identity.checkpoint_ref = None;
    identity.predecessor_attempt_id = None;
    let fence = fence_owner_epoch(&identity, &store).expect("fence");
    assert_eq!(fence.status, WorkClaimStatus::Claimed);
    assert_eq!(fence.identity.checkpoint_ref, None);
}

#[test]
fn edge_fence_duplicate_message_ids() {
    let store = FakeStore::default();
    let mut identity = work_identity(2, "attempt-1");
    identity.request_message_ids = vec!["msg-1".into(), "msg-1".into()];
    let fence = fence_owner_epoch(&identity, &store).expect("fence");
    assert_eq!(fence.status, WorkClaimStatus::Claimed);
    assert_eq!(fence.identity.request_message_ids.len(), 2);
}

#[test]
fn edge_fence_other_run_record() {
    let store = FakeStore::default();
    store.seed_scope_epoch(7, 1, None);
    let mut identity = work_identity(6, "attempt-1");
    identity.run_id = "run-2".into();
    let fence = fence_owner_epoch(&identity, &store).expect("fence");
    assert_eq!(fence.status, WorkClaimStatus::Claimed);
    assert_eq!(fence.owner_epoch, 6);
}

#[test]
fn edge_fence_epoch_zero() {
    let store = FakeStore::default();
    let identity = work_identity(0, "attempt-1");
    let fence = fence_owner_epoch(&identity, &store).expect("fence");
    assert_eq!(fence.status, WorkClaimStatus::Claimed);
    assert_eq!(fence.owner_epoch, 0);
}

#[test]
fn edge_fence_epoch_at_bound() {
    let store = FakeStore::default();
    store.seed_scope_epoch(7, 2, None);
    let identity = work_identity(7, "attempt-1");
    let fence = fence_owner_epoch(&identity, &store).expect("fence");
    assert_eq!(fence.status, WorkClaimStatus::Claimed);
    assert_eq!(fence.owner_epoch, 7);
}

#[test]
fn edge_fence_epoch_above_bound() {
    let store = FakeStore::default();
    store.seed_scope_epoch(7, 1, None);
    let identity = work_identity(8, "attempt-1");
    let fence = fence_owner_epoch(&identity, &store).expect("fence");
    assert_eq!(fence.status, WorkClaimStatus::Claimed);
    assert_eq!(fence.owner_epoch, 8);
}

#[test]
fn edge_fence_no_scope_record() {
    let store = FakeStore::default();
    let identity = work_identity(2, "attempt-1");
    let fence = fence_owner_epoch(&identity, &store).expect("fence");
    assert_eq!(fence.status, WorkClaimStatus::Claimed);
    assert_eq!(fence.owner_epoch, 2);
    assert_eq!(fence.durable_revision, 0);
}

#[test]
fn edge_fence_other_active_attempt() {
    let store = FakeStore::default();
    store.seed_scope_epoch(2, 1, Some("attempt-old"));
    let identity = work_identity(2, "attempt-1");
    let fence = fence_owner_epoch(&identity, &store).expect("fence");
    assert_eq!(fence.status, WorkClaimStatus::Conflict);
    assert_eq!(fence.owner_epoch, 2);
}

#[test]
fn edge_fence_non_ascii_attempt() {
    let store = FakeStore::default();
    let identity = work_identity(2, "試行-1");
    let fence = fence_owner_epoch(&identity, &store).expect("fence");
    assert_eq!(fence.status, WorkClaimStatus::Claimed);
    assert_eq!(fence.identity.attempt_id, "試行-1");
}

#[test]
fn edge_fence_duplicate_attempt() {
    let store = FakeStore::default();
    store.seed_scope_epoch(2, 3, Some("attempt-1"));
    let identity = work_identity(2, "attempt-1");
    let fence = fence_owner_epoch(&identity, &store).expect("fence");
    assert_eq!(fence.status, WorkClaimStatus::Existing);
    assert_eq!(fence.durable_revision, 3);
}

#[test]
fn edge_fence_extra_store_field() {
    let store = FakeStore::default();
    let mut fields = BTreeMap::new();
    fields.insert("ownerEpoch".to_string(), unsigned(2));
    fields.insert("durableRevision".to_string(), unsigned(1));
    let note = JsonValue::String("kept".to_string());
    fields.insert("legacyNote".to_string(), note);
    store.seed_record("recovery_work_scope", "proj/agent-a/run-1", fields);
    let identity = work_identity(2, "attempt-1");
    let fence = fence_owner_epoch(&identity, &store).expect("fence");
    assert_eq!(fence.status, WorkClaimStatus::Claimed);
    assert_eq!(store.writes(), 0);
}

#[test]
fn edge_fence_store_epoch_negative() {
    let store = FakeStore::default();
    let mut fields = BTreeMap::new();
    let negative = JsonValue::Number(JsonNumber::Signed(-1));
    fields.insert("ownerEpoch".to_string(), negative);
    store.seed_record("recovery_work_scope", "proj/agent-a/run-1", fields);
    let identity = work_identity(2, "attempt-1");
    let err = fence_owner_epoch(&identity, &store).expect_err("invalid");
    assert_eq!(err.code, ErrorCode::IntegrityFailure);
}

#[test]
fn edge_fence_store_epoch_text() {
    let store = FakeStore::default();
    let mut fields = BTreeMap::new();
    let text = JsonValue::String("7".to_string());
    fields.insert("ownerEpoch".to_string(), text);
    store.seed_record("recovery_work_scope", "proj/agent-a/run-1", fields);
    let identity = work_identity(2, "attempt-1");
    let err = fence_owner_epoch(&identity, &store).expect_err("invalid");
    assert_eq!(err.code, ErrorCode::IntegrityFailure);
}

#[test]
fn edge_claim_all_text_empty() {
    let store = FakeStore::default();
    let mut identity = work_identity(1, "attempt-1");
    identity.project_id.clear();
    identity.agent_id.clear();
    identity.run_id.clear();
    identity.session_id.clear();
    identity.request_id.clear();
    identity.attempt_id.clear();
    let err = claim_work(&identity, &store).expect_err("invalid");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn edge_claim_empty_lists() {
    let store = FakeStore::default();
    let mut identity = work_identity(1, "attempt-1");
    identity.request_message_ids.clear();
    identity.task_ids.clear();
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Claimed);
    assert!(claim.identity.request_message_ids.is_empty());
    assert!(claim.identity.task_ids.is_empty());
}

#[test]
fn edge_claim_zero_stop_revision() {
    let store = FakeStore::default();
    let mut identity = work_identity(1, "attempt-1");
    identity.stop_intent_revision = 0;
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Claimed);
    assert_eq!(claim.identity.stop_intent_revision, 0);
}

#[test]
fn edge_claim_first_attempt_no_predecessor() {
    let store = FakeStore::default();
    let identity = work_identity(1, "attempt-1");
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Claimed);
    assert_eq!(claim.identity.predecessor_attempt_id, None);
}

#[test]
fn edge_claim_unknown_predecessor() {
    let store = FakeStore::default();
    let mut identity = work_identity(1, "attempt-1");
    identity.predecessor_attempt_id = Some("attempt-0".to_string());
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Claimed);
    assert_eq!(
        claim.identity.predecessor_attempt_id,
        Some("attempt-0".to_string())
    );
}

#[test]
fn edge_claim_duplicate_message_ids() {
    let store = FakeStore::default();
    let mut identity = work_identity(1, "attempt-1");
    identity.request_message_ids = vec!["msg-1".into(), "msg-1".into()];
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Claimed);
    assert_eq!(claim.identity.request_message_ids.len(), 2);
}

#[test]
fn edge_claim_creates_scope() {
    let store = FakeStore::default();
    let identity = work_identity(1, "attempt-1");
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Claimed);
    let record = store
        .get("recovery_work_scope", "proj/agent-a/run-1")
        .expect("read");
    assert!(record.is_some());
    assert_eq!(store.writes(), 2);
}

#[test]
fn edge_claim_other_project_scope() {
    let store = FakeStore::default();
    store.seed_scope_epoch(7, 1, None);
    let mut identity = work_identity(6, "attempt-1");
    identity.project_id = "proj-x".into();
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Claimed);
    assert_eq!(claim.owner_epoch, 6);
    assert_eq!(claim.durable_revision, 1);
}

#[test]
fn edge_claim_epoch_zero() {
    let store = FakeStore::default();
    let identity = work_identity(0, "attempt-1");
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Claimed);
    assert_eq!(claim.owner_epoch, 0);
    assert_eq!(claim.durable_revision, 1);
}

#[test]
fn edge_claim_epoch_at_bound() {
    let store = FakeStore::default();
    store.seed_scope_epoch(7, 1, None);
    let identity = work_identity(7, "attempt-1");
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Claimed);
    assert_eq!(claim.owner_epoch, 7);
    assert_eq!(claim.durable_revision, 2);
}

#[test]
fn edge_claim_epoch_above_bound() {
    let store = FakeStore::default();
    store.seed_scope_epoch(7, 1, None);
    let identity = work_identity(8, "attempt-1");
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Claimed);
    assert_eq!(claim.owner_epoch, 8);
    assert_eq!(claim.durable_revision, 2);
}

#[test]
fn edge_claim_empty_attempt() {
    let store = FakeStore::default();
    let mut identity = work_identity(1, "attempt-1");
    identity.attempt_id.clear();
    let err = claim_work(&identity, &store).expect_err("invalid");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(store.writes(), 0);
}

#[test]
fn edge_claim_whitespace_attempt() {
    let store = FakeStore::default();
    let identity = work_identity(1, "  ");
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Claimed);
    assert_eq!(claim.identity.attempt_id, "  ");
}

#[test]
fn edge_claim_non_ascii_attempt() {
    let store = FakeStore::default();
    let identity = work_identity(1, "試行-1");
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Claimed);
    assert_eq!(claim.identity.attempt_id, "試行-1");
}

#[test]
fn edge_claim_creates_claim_record() {
    let store = FakeStore::default();
    let identity = work_identity(1, "attempt-1");
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Claimed);
    let record = store
        .get("recovery_dispatch_claims", "attempt-1")
        .expect("read");
    assert!(record.is_some());
}

#[test]
fn edge_claim_other_active_attempt() {
    let store = FakeStore::default();
    store.seed_scope_epoch(2, 3, Some("attempt-old"));
    let identity = work_identity(2, "attempt-1");
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Conflict);
    assert_eq!(store.writes(), 0);
}

#[test]
fn edge_claim_other_attempt_record() {
    let store = FakeStore::default();
    store.seed_record("recovery_dispatch_claims", "attempt-0", BTreeMap::new());
    let identity = work_identity(1, "attempt-1");
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Claimed);
    assert_eq!(store.writes(), 2);
    let record = store
        .get("recovery_dispatch_claims", "attempt-1")
        .expect("read");
    assert!(record.is_some());
}

#[test]
fn edge_claim_extra_store_field() {
    let store = FakeStore::default();
    let mut fields = BTreeMap::new();
    fields.insert("ownerEpoch".to_string(), unsigned(1));
    fields.insert("durableRevision".to_string(), unsigned(1));
    let note = JsonValue::String("kept".to_string());
    fields.insert("legacyNote".to_string(), note);
    store.seed_record("recovery_work_scope", "proj/agent-a/run-1", fields);
    let identity = work_identity(1, "attempt-1");
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Claimed);
    let record = store
        .get("recovery_work_scope", "proj/agent-a/run-1")
        .expect("read")
        .expect("scope record");
    assert_eq!(record.fields.get("durableRevision"), Some(&unsigned(2)));
    assert!(!record.fields.contains_key("legacyNote"));
}

#[test]
fn edge_claim_store_epoch_negative() {
    let store = FakeStore::default();
    let mut fields = BTreeMap::new();
    let negative = JsonValue::Number(JsonNumber::Signed(-1));
    fields.insert("ownerEpoch".to_string(), negative);
    store.seed_record("recovery_work_scope", "proj/agent-a/run-1", fields);
    let identity = work_identity(1, "attempt-1");
    let err = claim_work(&identity, &store).expect_err("invalid");
    assert_eq!(err.code, ErrorCode::IntegrityFailure);
    assert_eq!(store.writes(), 0);
}

#[test]
fn edge_claim_store_epoch_text() {
    let store = FakeStore::default();
    let mut fields = BTreeMap::new();
    let text = JsonValue::String("7".to_string());
    fields.insert("ownerEpoch".to_string(), text);
    store.seed_record("recovery_work_scope", "proj/agent-a/run-1", fields);
    let identity = work_identity(1, "attempt-1");
    let err = claim_work(&identity, &store).expect_err("invalid");
    assert_eq!(err.code, ErrorCode::IntegrityFailure);
    assert_eq!(store.writes(), 0);
}

#[test]
fn edge_concurrent_claims_one_owner() {
    let store = FakeStore::default();
    store.seed_scope_epoch(3, 1, None);
    let barrier = std::sync::Barrier::new(2);
    let claims = std::thread::scope(|scope| {
        let first = scope.spawn(|| {
            barrier.wait();
            claim_work(&work_identity(3, "attempt-1"), &store)
        });
        let second = scope.spawn(|| {
            barrier.wait();
            claim_work(&work_identity(3, "attempt-2"), &store)
        });
        [
            first.join().expect("first thread"),
            second.join().expect("second thread"),
        ]
    });
    assert_eq!(
        claims
            .iter()
            .filter(
                |claim| matches!(claim, Ok(result) if result.status == WorkClaimStatus::Claimed)
            )
            .count(),
        1
    );
}

#[test]
fn edge_stale_active_control() {
    let store = FakeStore::default();
    store.seed_scope_epoch(7, 1, Some("attempt-old"));
    let identity = work_identity(7, "attempt-old");
    seed_claim(&store, &identity);
    let fence = fence_owner_epoch(&identity, &store).expect("fence");
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(fence.status, WorkClaimStatus::Existing);
    assert_eq!(claim.status, WorkClaimStatus::Existing);
    assert_eq!(store.writes(), 0);
}

#[test]
fn edge_claim_other_active_control() {
    let store = FakeStore::default();
    store.seed_scope_epoch(2, 3, None);
    let identity = work_identity(2, "attempt-1");
    let claim = claim_work(&identity, &store).expect("claim");
    assert_eq!(claim.status, WorkClaimStatus::Claimed);
}

#[test]
fn edge_interrupted_claim_recovered() {
    let store = FakeStore::default();
    store.seed_scope_epoch(2, 1, None);
    store.fail_claim_once.store(true, Ordering::SeqCst);
    let identity = work_identity(2, "attempt-1");
    let error = claim_work(&identity, &store).expect_err("claim write interrupted");
    assert_eq!(error.code, ErrorCode::IoError);
    assert!(
        store
            .get("recovery_dispatch_claims", "attempt-1")
            .expect("read")
            .is_none()
    );
    let recovered = claim_work(&identity, &store).expect("recover claim");
    assert_eq!(recovered.status, WorkClaimStatus::Existing);
    let record = store
        .get("recovery_dispatch_claims", "attempt-1")
        .expect("read")
        .expect("recovered record");
    assert_eq!(
        record.fields.get("requestId"),
        Some(&JsonValue::String("req-1".into()))
    );
    let scope = store
        .get("recovery_work_scope", "proj/agent-a/run-1")
        .expect("read")
        .expect("scope");
    assert_eq!(
        scope.fields.get("claimIntent"),
        Some(&JsonValue::Object(record.fields.clone()))
    );
    let writes = store.writes();
    assert_eq!(
        claim_work(&identity, &store).expect("repeat").status,
        WorkClaimStatus::Existing
    );
    assert_eq!(store.writes(), writes);
}

#[test]
fn edge_incomplete_legacy_claim_is_unconfirmed() {
    let store = FakeStore::default();
    store.seed_scope_epoch(2, 1, Some("attempt-1"));
    let result = claim_work(&work_identity(2, "attempt-1"), &store).expect("claim");
    assert_eq!(result.status, WorkClaimStatus::Unconfirmed);
    assert_eq!(store.writes(), 0);
}

#[test]
fn fence_higher_epoch_same_attempt() {
    let store = FakeStore::default();
    store.seed_scope_epoch(2, 3, Some("attempt-1"));
    let result = fence_owner_epoch(&work_identity(8, "attempt-1"), &store).expect("fence");
    assert_eq!(result.status, WorkClaimStatus::Conflict);
    assert_eq!(result.owner_epoch, 2);
    assert_eq!(store.writes(), 0);
}

#[test]
fn claim_stores_i03() {
    let store = FakeStore::default();
    let mut identity = work_identity(2, "attempt-1");
    identity.predecessor_attempt_id = Some("attempt-0".into());
    let result = claim_work(&identity, &store).expect("claim");
    assert_eq!(result.status, WorkClaimStatus::Claimed);
    assert!(result.identity == identity);
    let record = store
        .get("recovery_dispatch_claims", "attempt-1")
        .expect("read")
        .expect("claim record");
    for (name, value) in [
        ("sessionId", "sess-1"),
        ("turnId", "turn-1"),
        ("predecessorAttemptId", "attempt-0"),
    ] {
        assert_eq!(
            record.fields.get(name),
            Some(&JsonValue::String(value.into()))
        );
    }
    assert_eq!(
        record.fields.get("requestMessageIds"),
        Some(&JsonValue::Array(vec![JsonValue::String("msg-1".into())]))
    );
    assert_eq!(
        record.fields.get("taskIds"),
        Some(&JsonValue::Array(vec![JsonValue::String("task-1".into())]))
    );
    let scope = store
        .get("recovery_work_scope", "proj/agent-a/run-1")
        .expect("read")
        .expect("scope");
    assert_eq!(
        scope.fields.get("claimIntent"),
        Some(&JsonValue::Object(record.fields))
    );
}

#[test]
fn claim_different_session_unconfirmed() {
    let store = FakeStore::default();
    let mut identity = work_identity(2, "attempt-1");
    assert_eq!(
        claim_work(&identity, &store).expect("claim").status,
        WorkClaimStatus::Claimed
    );
    identity.session_id = "sess-2".into();
    let result = claim_work(&identity, &store).expect("repeat");
    assert_eq!(result.status, WorkClaimStatus::Unconfirmed);
    assert_eq!(store.writes(), 2);
}

#[test]
fn duplicate_claim_without_scope() {
    let store = FakeStore::default();
    let mut prior = work_identity(2, "attempt-1");
    prior.request_id = "req-old".into();
    seed_claim(&store, &prior);
    let identity = work_identity(2, "attempt-1");
    let result = claim_work(&identity, &store).expect("claim");
    assert_eq!(result.status, WorkClaimStatus::Unconfirmed);
    let record = store
        .get("recovery_dispatch_claims", "attempt-1")
        .expect("read")
        .expect("claim");
    assert_eq!(
        record.fields.get("requestId"),
        Some(&JsonValue::String("req-old".into()))
    );
    assert_eq!(store.writes(), 0);
}

#[test]
fn duplicate_matching_claim_without_scope() {
    let store = FakeStore::default();
    let identity = work_identity(2, "attempt-1");
    seed_claim(&store, &identity);
    let result = claim_work(&identity, &store).expect("claim");
    assert_eq!(result.status, WorkClaimStatus::Existing);
    assert_eq!(store.writes(), 0);
}

#[test]
fn claim_different_turn_unconfirmed() {
    let store = FakeStore::default();
    let mut identity = work_identity(2, "attempt-1");
    assert_eq!(
        claim_work(&identity, &store).expect("claim").status,
        WorkClaimStatus::Claimed
    );
    identity.turn_id = Some("turn-2".into());
    assert_eq!(
        claim_work(&identity, &store).expect("repeat").status,
        WorkClaimStatus::Unconfirmed
    );
    assert_eq!(store.writes(), 2);
}

#[test]
fn turn_context_continuity_resolution_fails_closed_and_never_writes() {
    use wefton_execution_ports::transport::RuntimeWriteAccess;
    use wefton_sessions::continuity::{RuntimeSessionRecord, find_session_owner, put};
    let store = FakeStore::default();
    let reason = |err: &WeftonError| err.details.get("reason").cloned();
    assert_eq!(
        reason(&find_session_owner(&store, "").unwrap_err()),
        Some(JsonValue::String("turn_runtime_session_missing".into()))
    );
    assert_eq!(
        reason(&find_session_owner(&store, "session-a").unwrap_err()),
        Some(JsonValue::String("turn_session_owner_unavailable".into()))
    );
    let record = RuntimeSessionRecord {
        role_prompt_sent: true,
        transport: "local".into(),
        runtime_session_id: "session-a".into(),
        plugin_version: Some("v1".into()),
        model: Some("model-a".into()),
        effort: None,
        write_access: RuntimeWriteAccess::Read,
        cwd: "/workspace".into(),
        instructions_digest: "digest".into(),
        updated_at: "2026-11-17T00:00:00.000Z".into(),
    };
    put(
        &continuity_scope::ScopedState(&store),
        Some("p1"),
        "agent-a",
        &record,
    )
    .unwrap();
    let writes = store.writes();
    let (agent, found) = find_session_owner(&store, "session-a").unwrap();
    assert_eq!(agent, "agent-a");
    assert!(found == record);
    assert_eq!(store.writes(), writes);
    put(
        &continuity_scope::ScopedState(&store),
        Some("p1"),
        "agent-b",
        &record,
    )
    .unwrap();
    let writes = store.writes();
    let err = find_session_owner(&store, "session-a").unwrap_err();
    assert_eq!(err.code, ErrorCode::IntegrityFailure);
    assert_eq!(
        reason(&err),
        Some(JsonValue::String("turn_session_owner_ambiguous".into()))
    );
    assert_eq!(store.writes(), writes);
    let invalid = FakeStore::default();
    invalid.seed_record(
        "runtime-sessions",
        "agent-a",
        BTreeMap::from([(
            "runtimeSessionId".into(),
            JsonValue::String("session-a".into()),
        )]),
    );
    let err = find_session_owner(&invalid, "session-a").unwrap_err();
    assert_eq!(
        reason(&err),
        Some(JsonValue::String("turn_continuity_record_invalid".into()))
    );
    assert_eq!(invalid.writes(), 0);
}

#[test]
fn retained_claim_verification_rejects_missing_changed_and_stale_attempts() {
    let store = FakeStore::default();
    let identity = work_identity(1, "attempt-verified");
    assert!(
        !wefton_sessions::sessions::recovery_identity::verify_claimed_work(&identity, &store)
            .unwrap()
    );
    assert_eq!(
        claim_work(&identity, &store).unwrap().status,
        WorkClaimStatus::Claimed
    );
    assert!(
        wefton_sessions::sessions::recovery_identity::verify_claimed_work(&identity, &store)
            .unwrap()
    );
    let mut altered = identity.clone();
    altered.session_id.push_str("-other");
    assert!(
        !wefton_sessions::sessions::recovery_identity::verify_claimed_work(&altered, &store)
            .unwrap()
    );
    altered = identity.clone();
    altered.owner_epoch += 1;
    assert!(
        !wefton_sessions::sessions::recovery_identity::verify_claimed_work(&altered, &store)
            .unwrap()
    );
}

#[test]
fn a_released_claim_lets_the_next_attempt_on_the_same_run_claim() {
    use wefton_sessions::sessions::recovery_identity::{release_claim, verify_claimed_work};
    let store = FakeStore::default();
    let first = work_identity(1, "attempt-first");
    let second = work_identity(1, "attempt-second");
    assert_eq!(
        claim_work(&first, &store).unwrap().status,
        WorkClaimStatus::Claimed
    );
    assert_eq!(
        claim_work(&second, &store).unwrap().status,
        WorkClaimStatus::Conflict,
        "a held claim refuses the next attempt on the run"
    );
    assert!(
        !release_claim(&second, &store).unwrap(),
        "only the attempt that holds the claim can release it"
    );
    assert!(release_claim(&first, &store).unwrap());
    assert!(!verify_claimed_work(&first, &store).unwrap());
    assert!(
        !release_claim(&first, &store).unwrap(),
        "a second release finds nothing to give back"
    );
    assert_eq!(
        claim_work(&second, &store).unwrap().status,
        WorkClaimStatus::Claimed
    );
    assert!(verify_claimed_work(&second, &store).unwrap());
}
