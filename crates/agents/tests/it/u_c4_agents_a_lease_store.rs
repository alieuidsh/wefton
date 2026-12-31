use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_agents::lease_store::{
    LeaseStore, TransferRequest, acquire_lease, assert_epoch, current_lease, default_lease_ttl_ms,
    lease_status, lease_store, live_leader, release_lease, renew_lease, transfer_lease,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::audit::sanitized_audit_event_value;
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, StatePorts, StorePort, StoredRecord,
};

#[derive(Clone)]
struct FakeStore {
    data: Arc<Mutex<BTreeMap<String, BTreeMap<String, StoredRecord>>>>,
    lock_paths: Arc<Mutex<Vec<std::path::PathBuf>>>,
}
impl FakeStore {
    fn new() -> Self {
        Self {
            data: Arc::new(Mutex::new(BTreeMap::new())),
            lock_paths: Arc::new(Mutex::new(Vec::new())),
        }
    }
}
impl StorePort for FakeStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        let guard = self.data.lock().unwrap();
        Ok(guard.get(collection).and_then(|c| c.get(id).cloned()))
    }
    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(vec![])
    }
    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut guard = self.data.lock().unwrap();
        let coll = guard.entry(collection.to_string()).or_default();
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        coll.insert(record.id.clone(), stored.clone());
        Ok(DurableCommit { value: stored })
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut guard = self.data.lock().unwrap();
        let coll = guard.entry(collection.to_string()).or_default();
        let current = coll.get(id).cloned().ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "not found".to_string(),
            details: BTreeMap::new(),
        })?;
        if let Some(ev) = expected_version
            && ev != current.version
        {
            let mut details = BTreeMap::new();
            details.insert(
                "expected".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(ev)),
            );
            details.insert(
                "actual".to_string(),
                JsonValue::Number(JsonNumber::Unsigned(current.version)),
            );
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "version mismatch".to_string(),
                details,
            });
        }
        let mut draft = current.clone();
        let result = mutator(&mut draft)?;
        let mut next = result.unwrap_or(draft);
        next.id = id.to_string();
        next.version = current.version + 1;
        coll.insert(id.to_string(), next.clone());
        Ok(DurableCommit { value: next })
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Ok(DurableCommit { value: vec![] })
    }
    fn commit_batch(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
    ) -> Result<DurableCommit<()>, WeftonError> {
        use wefton_state_ports::store::AuditedChange;
        let conflict = |message: &str| WeftonError {
            code: ErrorCode::Conflict,
            message: message.to_string(),
            details: BTreeMap::new(),
        };
        let mut guard = self.data.lock().unwrap();
        // Validate all first so the batch is atomic, like the real store.
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    if guard
                        .get(collection)
                        .is_some_and(|coll| coll.contains_key(&record.id))
                    {
                        return Err(conflict("already exists"));
                    }
                }
                AuditedChange::Replace { collection, record } => {
                    let current = guard.get(collection).and_then(|coll| coll.get(&record.id));
                    if current.is_none_or(|row| row.version != record.version) {
                        return Err(conflict("version mismatch"));
                    }
                }
                AuditedChange::Delete {
                    collection,
                    id,
                    version,
                } => {
                    let current = guard.get(collection).and_then(|coll| coll.get(id));
                    if current.is_none_or(|row| row.version != *version) {
                        return Err(conflict("version mismatch"));
                    }
                }
                AuditedChange::Fence { .. } => {}
            }
        }
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    let stored = StoredRecord {
                        id: record.id.clone(),
                        version: 1,
                        fields: record.fields.clone(),
                    };
                    guard
                        .entry(collection.clone())
                        .or_default()
                        .insert(record.id.clone(), stored);
                }
                AuditedChange::Replace { collection, record } => {
                    let mut next = record.clone();
                    next.version += 1;
                    guard
                        .entry(collection.clone())
                        .or_default()
                        .insert(record.id.clone(), next);
                }
                AuditedChange::Delete { collection, id, .. } => {
                    if let Some(coll) = guard.get_mut(collection) {
                        coll.remove(id);
                    }
                }
                AuditedChange::Fence { .. } => {}
            }
        }
        Ok(DurableCommit { value: () })
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Ok(DurableCommit { value: false })
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Ok(vec![])
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Ok(DurableCommit { value: vec![] })
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        self.lock_paths
            .lock()
            .unwrap()
            .push(_lock_file.to_path_buf());
        Ok(Box::new(FakeLock))
    }
}
struct FakeLock;
impl AdvisoryLock for FakeLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

#[derive(Clone)]
struct FakeAudit {
    records: Arc<Mutex<Vec<AuditRecord>>>,
}
impl FakeAudit {
    fn new() -> Self {
        Self {
            records: Arc::new(Mutex::new(vec![])),
        }
    }
}
impl AuditPort for FakeAudit {
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Ok(vec![])
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        Ok(vec![])
    }
    fn append(
        &self,
        event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        let val = sanitized_audit_event_value(event);
        let obj = match val {
            JsonValue::Object(m) => m.clone(),
            _ => BTreeMap::new(),
        };
        let actor = match obj.get("actor") {
            Some(JsonValue::String(s)) => s.clone(),
            _ => String::new(),
        };
        let action = match obj.get("action") {
            Some(JsonValue::String(s)) => s.clone(),
            _ => String::new(),
        };
        let scope = obj.get("scope").cloned().unwrap_or(JsonValue::Null);
        let correlation_id = obj
            .get("correlation_id")
            .or_else(|| obj.get("correlationId"))
            .cloned()
            .unwrap_or(JsonValue::Null);
        let data = obj
            .get("data")
            .cloned()
            .unwrap_or(JsonValue::Object(BTreeMap::new()));
        let mut guard = self.records.lock().unwrap();
        let seq = guard.len() as u64 + 1;
        let rec = AuditRecord {
            seq,
            ts: UNIX_EPOCH,
            actor,
            action,
            scope,
            correlation_id,
            data,
            prev_hash: String::new(),
            hash: String::new(),
            raw: wefton_foundation::core_error::JsonValue::Null,
        };
        guard.push(rec.clone());
        Ok(rec)
    }
    fn verify(
        &self,
        _options: &AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Ok(AuditVerification {
            ok: true,
            count: 0,
            broken_at: None,
            file: None,
            seq: None,
            reason: None,
        })
    }
    fn archive(
        &self,
        _request: &AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Ok(AuditArchiveResult { moved: vec![] })
    }
}

#[allow(dead_code)]
#[path = "common/fs_fakes.rs"]
mod fs_fakes;
use fs_fakes::{FakeCreds, FakeFs};

struct FakeState {
    store: FakeStore,
    audit: FakeAudit,
    fs: FakeFs,
    creds: FakeCreds,
}
impl StatePorts for FakeState {
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(&self.store)
    }
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        &self.fs
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        &self.creds
    }
}

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_millis(1_000_000)
}

fn setup() -> (LeaseStore, FakeStore, FakeAudit, SystemTime) {
    let store = FakeStore::new();
    let audit = FakeAudit::new();
    let state = FakeState {
        store: store.clone(),
        audit: audit.clone(),
        fs: FakeFs,
        creds: FakeCreds,
    };
    let arc: Arc<dyn StatePorts> = Arc::new(state);
    let ls = lease_store(arc, Duration::from_millis(1000)).unwrap();
    (ls, store, audit, now())
}

fn str_detail(err: &WeftonError, key: &str) -> Option<String> {
    match err.details.get(key) {
        Some(JsonValue::String(s)) => Some(s.clone()),
        _ => None,
    }
}

#[test]
fn a_acquire_lease_store_first_grant() {
    let (ls, _store, _audit, now) = setup();
    let lease = acquire_lease(
        &ls,
        "P",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    assert_eq!(lease.epoch, 1);
    assert_eq!(lease.leader_id, "agent_a");
    assert_eq!(lease.expires_at, now + Duration::from_millis(1000));
}

#[test]
fn a_acquire_lease_store_live_conflict() {
    let (ls, _store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "P",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let err = acquire_lease(
        &ls,
        "P",
        "agent_b",
        "agent:agent_b",
        Duration::from_millis(1000),
        now,
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(str_detail(&err, "reason").as_deref(), Some("lease_held"));
    assert_eq!(str_detail(&err, "leaderId").as_deref(), Some("agent_a"));
    let status = lease_status(&ls, "P", now).unwrap().unwrap();
    assert_eq!(status.epoch, 1);
    assert_eq!(status.leader_id, "agent_a");
}

#[test]
fn a_acquire_lease_store_expired_takeover() {
    let (ls, _store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "P",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let later = now + Duration::from_millis(1001);
    let lease = acquire_lease(
        &ls,
        "P",
        "agent_b",
        "agent:agent_b",
        Duration::from_millis(1000),
        later,
    )
    .unwrap();
    assert_eq!(lease.epoch, 2);
    assert_eq!(lease.leader_id, "agent_b");
}

#[test]
fn a_renew_lease_store_nonholder() {
    let (ls, _store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "P",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let err = renew_lease(
        &ls,
        "P",
        "agent_b",
        "agent:agent_b",
        Duration::from_millis(1000),
        now,
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(
        str_detail(&err, "reason").as_deref(),
        Some("not_lease_holder")
    );
}

#[test]
fn a_renew_lease_store_expired() {
    let (ls, _store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "P",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    // The holder's renew revives an expired unreleased lease at the same
    // epoch instead of failing it.
    let later = now + Duration::from_millis(1000);
    let revived = renew_lease(
        &ls,
        "P",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        later,
    )
    .unwrap();
    assert_eq!(revived.epoch, 1);
    assert_eq!(revived.expires_at, later + Duration::from_millis(1000));
}

#[test]
fn a_release_lease_store_preserves_epoch() {
    let (ls, _store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "P",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let v = release_lease(&ls, "P", "agent_a", "agent:agent_a", now).unwrap();
    assert_eq!(v.epoch, 1);
    assert_eq!(v.expires_at, now);
    let st = lease_status(&ls, "P", now).unwrap().unwrap();
    assert!(!st.live);
    assert_eq!(st.epoch, 1);
    let later = now + Duration::from_millis(0);
    let lease2 = acquire_lease(
        &ls,
        "P",
        "agent_b",
        "agent:agent_b",
        Duration::from_millis(1000),
        later,
    )
    .unwrap();
    assert_eq!(lease2.epoch, 2);
}

#[test]
fn a_lease_store_first_grant() {
    let (ls, _store, _audit, now) = setup();
    let lease = acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    assert_eq!(lease.epoch, 1);
    assert_eq!(lease.leader_id, "agent_a");
    assert_eq!(lease.expires_at, now + Duration::from_millis(1000));
}

#[test]
fn a_lease_store_same_holder_reacquire() {
    let (ls, _store, audit, now) = setup();
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let later = now + Duration::from_millis(500);
    let lease = acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        later,
    )
    .unwrap();
    assert_eq!(lease.epoch, 1);
    assert_eq!(lease.expires_at, later + Duration::from_millis(1000));
    let records = audit.records.lock().unwrap();
    let actions: Vec<&str> = records
        .iter()
        .map(|record| record.action.as_str())
        .collect();
    assert_eq!(actions, vec!["leader.acquired", "leader.renewed"]);
}

#[test]
fn a_lease_store_other_holder_conflict() {
    let (ls, _store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let err = acquire_lease(
        &ls,
        "proj_a",
        "agent_b",
        "agent:agent_b",
        Duration::from_millis(1000),
        now,
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert!(err.message.contains("agent_a"));
    assert!(err.message.contains("1"));
    assert_eq!(str_detail(&err, "leaderId").as_deref(), Some("agent_a"));
    match err.details.get("remainingSeconds") {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => assert_eq!(*n, 1),
        _ => panic!("missing remainingSeconds"),
    }
}

#[test]
fn a_lease_store_expired_other_takeover() {
    let (ls, _store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let later = now + Duration::from_millis(1001);
    let lease = acquire_lease(
        &ls,
        "proj_a",
        "agent_b",
        "agent:agent_b",
        Duration::from_millis(1000),
        later,
    )
    .unwrap();
    assert_eq!(lease.epoch, 2);
    assert_eq!(lease.leader_id, "agent_b");
    let err = acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        later,
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
}

#[test]
fn a_lease_store_expiry_equal_takeover() {
    let (ls, _store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let later = now + Duration::from_millis(1000);
    let lease = acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        later,
    )
    .unwrap();
    assert_eq!(lease.epoch, 2);
}

#[test]
fn a_lease_store_epoch_comparison() {
    let (ls, _store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let later = now + Duration::from_millis(1000);
    acquire_lease(
        &ls,
        "proj_a",
        "agent_b",
        "agent:agent_b",
        Duration::from_millis(1000),
        later,
    )
    .unwrap();
    assert!(assert_epoch(&ls, "proj_a", 2, later).is_ok());
    let err = assert_epoch(&ls, "proj_a", 1, later).unwrap_err();
    assert_eq!(err.code, ErrorCode::StaleEpoch);
    match err.details.get("expected") {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => assert_eq!(*n, 2),
        _ => panic!(),
    }
    match err.details.get("actual") {
        Some(JsonValue::Number(JsonNumber::Unsigned(n))) => assert_eq!(*n, 1),
        _ => panic!(),
    }
}

#[test]
fn a_lease_store_epoch_expiry_boundary() {
    let (ls, _store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let t1 = now + Duration::from_millis(999);
    assert!(assert_epoch(&ls, "proj_a", 1, t1).is_ok());
    let t2 = now + Duration::from_millis(1000);
    let err = assert_epoch(&ls, "proj_a", 1, t2).unwrap_err();
    assert_eq!(err.code, ErrorCode::StaleEpoch);
    let ll = live_leader(&ls, "proj_a", t2).unwrap();
    assert!(ll.is_none());
}

#[test]
fn a_lease_store_live_leader_boundary() {
    let (ls, _store, _audit, now) = setup();
    let ll = live_leader(&ls, "proj_a", now).unwrap();
    assert!(ll.is_none());
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let ll = live_leader(&ls, "proj_a", now).unwrap().unwrap();
    assert_eq!(ll.leader_id, "agent_a");
    let t2 = now + Duration::from_millis(1000);
    let ll = live_leader(&ls, "proj_a", t2).unwrap();
    assert!(ll.is_none());
}

#[test]
fn a_lease_store_epoch_missing() {
    let (ls, _store, _audit, now) = setup();
    let err = assert_epoch(&ls, "proj_missing", 1, now).unwrap_err();
    assert_eq!(err.code, ErrorCode::NotFound);
}

#[test]
fn a_lease_store_transfer_epoch() {
    let (ls, _store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let err = transfer_lease(
        &ls,
        "proj_a",
        &TransferRequest {
            actor: "human:tester".to_string(),
            target_agent_id: "agent_c".to_string(),
            expected_epoch: 7,
        },
        now,
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::StaleEpoch);
    let moved = transfer_lease(
        &ls,
        "proj_a",
        &TransferRequest {
            actor: "human:tester".to_string(),
            target_agent_id: "agent_c".to_string(),
            expected_epoch: 1,
        },
        now,
    )
    .unwrap();
    assert_eq!(moved.epoch, 2);
    assert_eq!(moved.leader_id, "agent_c");
    let err = assert_epoch(&ls, "proj_a", 1, now).unwrap_err();
    assert_eq!(err.code, ErrorCode::StaleEpoch);
    assert!(assert_epoch(&ls, "proj_a", 2, now).is_ok());
}

#[test]
fn a_lease_store_transfer_audit() {
    let (ls, _store, audit, now) = setup();
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    transfer_lease(
        &ls,
        "proj_a",
        &TransferRequest {
            actor: "human:tester".to_string(),
            target_agent_id: "agent_b".to_string(),
            expected_epoch: 1,
        },
        now,
    )
    .unwrap();
    let recs = audit.records.lock().unwrap().clone();
    let tr = recs
        .iter()
        .find(|r| r.action == "leadership.transfer")
        .unwrap();
    assert_eq!(tr.actor, "human:tester");
    match &tr.data {
        JsonValue::Object(data) => match data.get("projectId") {
            Some(JsonValue::String(s)) => assert_eq!(s, "proj_a"),
            _ => panic!(),
        },
        _ => panic!(),
    }
}

#[test]
fn a_lease_store_constructor_zero_ttl() {
    let store = FakeStore::new();
    let audit = FakeAudit::new();
    let state = FakeState {
        store: store.clone(),
        audit: audit.clone(),
        fs: FakeFs,
        creds: FakeCreds,
    };
    let arc: Arc<dyn StatePorts> = Arc::new(state);
    let res = lease_store(arc, Duration::ZERO);
    assert!(res.is_err());
    assert_eq!(res.err().unwrap().code, ErrorCode::InvalidInput);
}

#[test]
fn a_lease_store_current_expired() {
    let (ls, _store, _audit, now) = setup();
    let cur = current_lease(&ls, "proj_a", now).unwrap();
    assert!(cur.is_none());
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let cur = current_lease(&ls, "proj_a", now).unwrap().unwrap();
    assert_eq!(cur.epoch, 1);
    assert_eq!(cur.leader_id, "agent_a");
    assert!(cur.live);
    let later = now + Duration::from_millis(1000);
    let cur = current_lease(&ls, "proj_a", later).unwrap().unwrap();
    assert!(!cur.live);
    assert_eq!(cur.leader_id, "agent_a");
    assert_eq!(cur.epoch, 1);
}

#[test]
fn a_lease_store_acquire_audit_actor() {
    let (ls, _store, audit, now) = setup();
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "human:bob",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let recs = audit.records.lock().unwrap().clone();
    let ac = recs.iter().find(|r| r.action == "leader.acquired").unwrap();
    assert_eq!(ac.actor, "human:bob");
    match &ac.data {
        JsonValue::Object(data) => match data.get("agentId") {
            Some(JsonValue::String(s)) => assert_eq!(s, "agent_a"),
            _ => panic!(),
        },
        _ => panic!(),
    }
}

#[test]
fn a_lease_store_renew_release_audit() {
    let (ls, _store, audit, now) = setup();
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let renewed = renew_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(3000),
        now,
    )
    .unwrap();
    assert_eq!(renewed.epoch, 1);
    release_lease(&ls, "proj_a", "agent_a", "agent:agent_a", now).unwrap();
    let st = lease_status(&ls, "proj_a", now).unwrap().unwrap();
    assert!(!st.live);
    let recs = audit.records.lock().unwrap().clone();
    let actions: Vec<&str> = recs.iter().map(|r| r.action.as_str()).collect();
    assert_eq!(
        actions,
        vec!["leader.acquired", "leader.renewed", "leader.released"]
    );
}

#[test]
fn a_lease_store_expired_renew() {
    let (ls, _store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    // An expired but unreleased lease revives at the same epoch when the
    // holder renews, like acting does; only a released seat needs a fresh
    // acquire. While nobody took over, the holder is still the leader.
    let later = now + Duration::from_millis(1000);
    let revived = renew_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        later,
    )
    .unwrap();
    assert_eq!(revived.epoch, 1);
    assert_eq!(
        revived.expires_at,
        later + Duration::from_millis(1000),
        "the revival extends the expiry from the renewal time"
    );
    let err = acquire_lease(
        &ls,
        "proj_a",
        "agent_b",
        "agent:agent_b",
        Duration::from_millis(1000),
        later,
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(str_detail(&err, "reason").as_deref(), Some("lease_held"));
    release_lease(&ls, "proj_a", "agent_a", "agent:agent_a", later).unwrap();
    // A released seat needs a fresh acquire even before its old expiry.
    let err = renew_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        later,
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::StaleEpoch);
    assert_eq!(
        err.message, "leader lease was released; acquire it again",
        "the released seat names the way back"
    );
    let lease = acquire_lease(
        &ls,
        "proj_a",
        "agent_b",
        "agent:agent_b",
        Duration::from_millis(1000),
        later,
    )
    .unwrap();
    assert_eq!(lease.epoch, 2);
}

#[test]
fn a_lease_store_default_actor() {
    let (ls, _store, audit, now) = setup();
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let recs = audit.records.lock().unwrap().clone();
    let ac = recs.iter().find(|r| r.action == "leader.acquired").unwrap();
    assert_eq!(ac.actor, "agent:agent_a");
}

#[test]
fn edge_lease_store_valid() {
    assert_eq!(default_lease_ttl_ms(), 900_000);
    let store = FakeStore::new();
    let audit = FakeAudit::new();
    let state = FakeState {
        store: store.clone(),
        audit: audit.clone(),
        fs: FakeFs,
        creds: FakeCreds,
    };
    let arc: Arc<dyn StatePorts> = Arc::new(state);
    let ls = lease_store(arc, Duration::from_millis(1000)).unwrap();
    let lease = acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now(),
    )
    .unwrap();
    assert_eq!(lease.epoch, 1);
}

#[test]
fn edge_empty_input_invalid() {
    let (ls, _store, _audit, now) = setup();
    let err = acquire_lease(
        &ls,
        "",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let err = renew_lease(
        &ls,
        "P",
        "",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let err = release_lease(&ls, "P", "", "agent:agent_a", now).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    let ttl = Duration::from_millis(1000);
    assert_eq!(
        acquire_lease(&ls, "P", "", "agent:agent_a", ttl, now)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        acquire_lease(&ls, "P", "agent_a", "", ttl, now)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        renew_lease(&ls, "", "agent_a", "agent:agent_a", ttl, now)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        renew_lease(&ls, "P", "agent_a", "", ttl, now)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        release_lease(&ls, "", "agent_a", "agent:agent_a", now)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        release_lease(&ls, "P", "agent_a", "", now)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    let request = TransferRequest {
        actor: "human:tester".to_string(),
        target_agent_id: "agent_b".to_string(),
        expected_epoch: 1,
    };
    assert_eq!(
        transfer_lease(&ls, "", &request, now).unwrap_err().code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn edge_acquire_valid() {
    let (ls, _store, _audit, now) = setup();
    let lease = acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    assert_eq!(lease.epoch, 1);
}

#[test]
fn edge_renew_valid() {
    let (ls, _store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let lease = renew_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    assert_eq!(lease.epoch, 1);
}

#[test]
fn edge_release_valid() {
    let (ls, _store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let lease = release_lease(&ls, "proj_a", "agent_a", "agent:agent_a", now).unwrap();
    assert_eq!(lease.epoch, 1);
}

#[test]
fn edge_current_valid() {
    let (ls, _store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let cur = current_lease(&ls, "proj_a", now).unwrap().unwrap();
    assert_eq!(cur.epoch, 1);
}

#[test]
fn edge_status_valid() {
    let (ls, _store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let st = lease_status(&ls, "proj_a", now).unwrap().unwrap();
    assert_eq!(st.epoch, 1);
}

#[test]
fn edge_live_leader_valid() {
    let (ls, _store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let ll = live_leader(&ls, "proj_a", now).unwrap().unwrap();
    assert_eq!(ll.leader_id, "agent_a");
}

#[test]
fn edge_assert_epoch_valid() {
    let (ls, _store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    assert!(assert_epoch(&ls, "proj_a", 1, now).is_ok());
}

#[test]
fn edge_transfer_valid() {
    let (ls, _store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let mv = transfer_lease(
        &ls,
        "proj_a",
        &TransferRequest {
            actor: "human:tester".to_string(),
            target_agent_id: "agent_c".to_string(),
            expected_epoch: 1,
        },
        now,
    )
    .unwrap();
    assert_eq!(mv.epoch, 2);
}

#[test]
fn fake_store_rejects_stale_version() {
    let store = FakeStore::new();
    let record = InsertRecord {
        id: "p".to_string(),
        fields: BTreeMap::new(),
    };
    store.insert("leases", &record).unwrap();
    let err = store
        .update("leases", "p", Some(2), &mut |_| Ok(None))
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(err.message, "version mismatch");
}

#[test]
fn fake_store_delete_accepts_version_argument() {
    let store = FakeStore::new();
    assert!(!store.delete("leases", "missing", None).unwrap().value);
    assert!(!store.delete("leases", "missing", Some(1)).unwrap().value);
}

#[test]
fn edge_renew_before_expiry() {
    let (ls, _store, _audit, now) = setup();
    let ttl = Duration::from_millis(1000);
    acquire_lease(&ls, "proj_a", "agent_a", "agent:agent_a", ttl, now).unwrap();
    let renewal_time = now + Duration::from_millis(999);
    let lease = renew_lease(&ls, "proj_a", "agent_a", "agent:agent_a", ttl, renewal_time).unwrap();
    assert_eq!(lease.epoch, 1);
    assert_eq!(lease.expires_at, renewal_time + ttl);
}

#[test]
fn edge_renew_after_expiry() {
    let (ls, _store, _audit, now) = setup();
    let ttl = Duration::from_millis(1000);
    acquire_lease(&ls, "proj_a", "agent_a", "agent:agent_a", ttl, now).unwrap();
    let renewal_time = now + Duration::from_millis(1001);
    let lease = renew_lease(&ls, "proj_a", "agent_a", "agent:agent_a", ttl, renewal_time).unwrap();
    assert_eq!(lease.epoch, 1);
    assert_eq!(lease.expires_at, renewal_time + ttl);
}

#[test]
fn edge_acquire_zero_ttl() {
    let (ls, _store, audit, now) = setup();
    let err = acquire_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::ZERO,
        now,
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(err.message, "ttlMs must be a positive integer");
    assert!(current_lease(&ls, "proj_a", now).unwrap().is_none());
    assert!(audit.records.lock().unwrap().is_empty());
}

#[test]
fn edge_renew_zero_ttl() {
    let (ls, _store, audit, now) = setup();
    let ttl = Duration::from_millis(1000);
    let original = acquire_lease(&ls, "proj_a", "agent_a", "agent:agent_a", ttl, now).unwrap();
    let err = renew_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::ZERO,
        now,
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(err.message, "ttlMs must be a positive integer");
    let status = lease_status(&ls, "proj_a", now).unwrap().unwrap();
    assert_eq!(status.epoch, original.epoch);
    assert_eq!(status.expires_at, original.expires_at);
    assert_eq!(audit.records.lock().unwrap().len(), 1);
}

#[test]
fn edge_renew_missing_lease() {
    let (ls, _store, _audit, now) = setup();
    let err = renew_lease(
        &ls,
        "proj_a",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(err.message, "not lease holder");
    assert_eq!(
        str_detail(&err, "reason").as_deref(),
        Some("not_lease_holder")
    );
}

#[test]
fn edge_release_missing_lease() {
    let (ls, _store, _audit, now) = setup();
    let err = release_lease(&ls, "proj_a", "agent_a", "agent:agent_a", now).unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(err.message, "not lease holder");
    assert_eq!(
        str_detail(&err, "reason").as_deref(),
        Some("not_lease_holder")
    );
}

#[test]
fn lease_changes_take_the_effect_authorization_lock() {
    let (leases, store, _, now) = setup();
    acquire_lease(
        &leases,
        "P",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    release_lease(&leases, "P", "agent_a", "agent:agent_a", now).unwrap();
    let paths = store.lock_paths.lock().unwrap();
    assert_eq!(paths.len(), 2);
    assert!(
        paths
            .iter()
            .all(|path| path == std::path::Path::new("locks/effect-authorization.lock"))
    );
}

#[test]
fn lease_write_refuses_shared_owner_reentry_without_changing_the_store() {
    let (leases, store, _, now) = setup();
    let held = wefton_state_ports::store::authority_reentry::enter().unwrap();
    let error = acquire_lease(
        &leases,
        "P",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap_err();
    assert_eq!(
        str_detail(&error, "reason").as_deref(),
        Some("lock_reentrant")
    );
    assert!(store.lock_paths.lock().unwrap().is_empty());
    assert!(store.data.lock().unwrap().is_empty());
    drop(held);
}

#[test]
fn project_lock_refuses_lease_write_until_release() {
    let (leases, store, _, now) = setup();
    let lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(&store, "P").unwrap();
    let grant = || {
        acquire_lease(
            &leases,
            "P",
            "agent_a",
            "agent:agent_a",
            Duration::from_secs(1),
            now,
        )
    };
    assert_eq!(
        str_detail(&grant().unwrap_err(), "reason").as_deref(),
        Some("lock_order_violation")
    );
    assert!(store.data.lock().unwrap().is_empty());
    lock.release().unwrap();
    grant().unwrap();
}

fn check_leadership_order(run: impl FnOnce(&wefton_agents::leadership::Leadership, SystemTime)) {
    let store = FakeStore::new();
    let state = Arc::new(FakeState {
        store: store.clone(),
        audit: FakeAudit::new(),
        fs: FakeFs,
        creds: FakeCreds,
    });
    let leases = lease_store(state.clone(), Duration::from_secs(1)).unwrap();
    acquire_lease(
        &leases,
        "P",
        "agent_a",
        "agent:agent_a",
        Duration::from_secs(1),
        now(),
    )
    .unwrap();
    store.lock_paths.lock().unwrap().clear();
    run(&wefton_agents::leadership::leadership(state, leases), now());
    let paths = store.lock_paths.lock().unwrap();
    assert_eq!(
        paths[0],
        std::path::Path::new("locks/effect-authorization.lock")
    );
    assert!(
        paths.len() >= 2
            && paths[1..]
                .iter()
                .all(|path| path == std::path::Path::new("locks/project-P.lock"))
    );
    wefton_state_ports::store::authority_reentry::ensure_authority_order().unwrap();
}

#[test]
fn leadership_order_renew() {
    check_leadership_order(|leader, now| {
        wefton_agents::leadership::renew_leadership(
            leader,
            "P",
            "agent:agent_a",
            Duration::from_secs(1),
            now,
        )
        .unwrap();
    });
}

#[test]
fn leadership_order_release() {
    check_leadership_order(|leader, now| {
        wefton_agents::leadership::release_leadership(leader, "P", "agent:agent_a", now).unwrap();
    });
}

#[test]
fn leadership_order_transfer() {
    check_leadership_order(|leader, now| {
        let request = TransferRequest {
            actor: "agent:agent_a".into(),
            target_agent_id: "missing".into(),
            expected_epoch: 1,
        };
        let err =
            wefton_agents::leadership::transfer_leadership(leader, "P", &request, now).unwrap_err();
        assert_eq!(
            str_detail(&err, "reason").as_deref(),
            Some("agent_not_found")
        );
    });
}

fn retire_row(agent_id: &str) -> InsertRecord {
    InsertRecord {
        id: agent_id.to_string(),
        fields: BTreeMap::from([(
            "status".to_string(),
            JsonValue::String("RETIRED".to_string()),
        )]),
    }
}

#[test]
fn retired_holder_explicit_renew_is_refused() {
    let (ls, store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "P",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    store.insert("agents", &retire_row("agent_a")).unwrap();
    // Even with an expired unreleased lease: a retired holder is nobody's
    // leader, so the renew is refused instead of reviving the seat.
    let later = now + Duration::from_millis(1000);
    let err = renew_lease(
        &ls,
        "P",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        later,
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::Forbidden);
    assert_eq!(
        str_detail(&err, "reason").as_deref(),
        Some("not_lease_holder")
    );
}

#[test]
fn retired_holder_acting_renew_keeps_nothing_alive() {
    let (ls, store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "P",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    store.insert("agents", &retire_row("agent_a")).unwrap();
    let later = now + Duration::from_millis(1000);
    assert!(
        !wefton_agents::lease_store::renew_for_holder(&ls, "P", "agent_a", || later).unwrap(),
        "acting as a retired holder renews nothing"
    );
}

#[test]
fn forceclose_r4_implicit_renew_crossing_expiry_cannot_commit() {
    let (ls, store, _audit, now) = setup();
    let ttl = Duration::from_millis(1000);
    acquire_lease(&ls, "P", "agent_a", "agent:agent_a", ttl, now).unwrap();
    let before = store.get("leases", "P").unwrap().unwrap();
    let first = std::cell::Cell::new(true);
    // Live while holding the project lock, expired at the versioned update.
    let clock = || {
        if first.replace(false) {
            now + Duration::from_millis(999)
        } else {
            now + ttl
        }
    };
    let error =
        wefton_agents::lease_store::renew_for_holder(&ls, "P", "agent_a", clock).unwrap_err();
    assert_eq!(
        str_detail(&error, "reason").as_deref(),
        Some("leader_lease_expired")
    );
    let after = store.get("leases", "P").unwrap().unwrap();
    assert_eq!(before.version, after.version);
    assert_eq!(before.fields["expiresAt"], after.fields["expiresAt"]);
}

#[test]
fn leaselife_acting_renew_keeps_the_asked_ttl() {
    let (ls, store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "P",
        "agent_a",
        "agent:agent_a",
        Duration::from_secs(3600),
        now,
    )
    .unwrap();
    // Each command of the holder gives the full time again, with the
    // asked hour kept instead of the default.
    let later = now + Duration::from_secs(2000);
    assert!(
        wefton_agents::lease_store::renew_for_holder(&ls, "P", "agent_a", || later).unwrap(),
        "the holder's acting renews"
    );
    let row = store.get("leases", "P").unwrap().unwrap();
    let expires = wefton_agents::lease_store::expiry_time(&row.fields).unwrap();
    assert_eq!(expires, later + Duration::from_secs(3600));
}

#[test]
fn leaselife_acting_renew_never_revives_an_ended_lease() {
    let (ls, store, _audit, now) = setup();
    acquire_lease(
        &ls,
        "P",
        "agent_a",
        "agent:agent_a",
        Duration::from_millis(1000),
        now,
    )
    .unwrap();
    let live = wefton_agents::lease_store::renew_for_holder_outcome(&ls, "P", "agent_a", || {
        now + Duration::from_millis(100)
    })
    .unwrap();
    assert!(live.live, "a live lease renews");
    let row = store.get("leases", "P").unwrap().unwrap();
    let expires = wefton_agents::lease_store::expiry_time(&row.fields).unwrap();
    assert_eq!(
        expires,
        now + Duration::from_millis(100) + Duration::from_millis(1000),
        "each command of the holder gives the full time again"
    );
    let ended = wefton_agents::lease_store::renew_for_holder_outcome(&ls, "P", "agent_a", || {
        now + Duration::from_millis(2500)
    })
    .unwrap();
    assert!(
        !ended.live,
        "an ended lease of the same holder is never taken up again"
    );
    let row = store.get("leases", "P").unwrap().unwrap();
    let expires = wefton_agents::lease_store::expiry_time(&row.fields).unwrap();
    assert_eq!(
        expires,
        now + Duration::from_millis(100) + Duration::from_millis(1000),
        "the ended lease is left alone"
    );
    let other = wefton_agents::lease_store::renew_for_holder_outcome(&ls, "P", "agent_b", || {
        now + Duration::from_millis(1500)
    })
    .unwrap();
    assert!(!other.live, "another holder's row is left alone");
}
