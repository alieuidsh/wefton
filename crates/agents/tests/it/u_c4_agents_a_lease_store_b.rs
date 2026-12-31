use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wefton_agents::lease_store::{
    LeaseStore, TransferRequest, acquire_lease, assert_epoch, lease_status, lease_store,
    release_lease, renew_lease, transfer_lease,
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
}
impl FakeStore {
    fn new() -> Self {
        Self {
            data: Arc::new(Mutex::new(BTreeMap::new())),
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

fn fixture() -> (LeaseStore, FakeStore, SystemTime) {
    let store = FakeStore::new();
    let state = FakeState {
        store: store.clone(),
        audit: FakeAudit::new(),
        fs: FakeFs,
        creds: FakeCreds,
    };
    let lease = lease_store(Arc::new(state), Duration::from_secs(300)).unwrap();
    (
        lease,
        store,
        UNIX_EPOCH + Duration::from_secs(1_794_542_400),
    )
}

fn iso_pattern(value: &str) -> bool {
    let b = value.as_bytes();
    b.len() == 24
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            10 => *c == b'T',
            13 | 16 => *c == b':',
            19 => *c == b'.',
            23 => *c == b'Z',
            _ => c.is_ascii_digit(),
        })
}

fn golden_fields() -> BTreeMap<String, JsonValue> {
    BTreeMap::from([
        ("leaderId".to_string(), JsonValue::String("a1".to_string())),
        (
            "actor".to_string(),
            JsonValue::String("human:x".to_string()),
        ),
        (
            "epoch".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(3)),
        ),
        (
            "acquiredAt".to_string(),
            JsonValue::String("2026-11-13T04:00:00.000Z".to_string()),
        ),
        (
            "expiresAt".to_string(),
            JsonValue::String("2026-11-13T04:05:00.000Z".to_string()),
        ),
    ])
}

#[test]
fn e36_lease_writes_js_record() {
    let (lease, store, now) = fixture();
    acquire_lease(&lease, "p1", "a1", "human:x", Duration::from_secs(300), now).unwrap();
    let record = store.get("leases", "p1").unwrap().unwrap();
    let keys: Vec<&str> = record.fields.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        vec![
            "acquiredAt",
            "actor",
            "epoch",
            "expiresAt",
            "grantedBy",
            "holderId",
            "leaderId",
            "ttlMs"
        ]
    );
    // The grant stores the asked lifetime, so a renewal keeps it instead of
    // silently shortening the lease to the default.
    assert!(record.fields.get("ttlMs") == Some(&JsonValue::Number(JsonNumber::Unsigned(300_000))));
    assert!(record.fields.get("leaderId") == Some(&JsonValue::String("a1".to_string())));
    assert!(record.fields.get("holderId") == Some(&JsonValue::String("a1".to_string())));
    assert!(record.fields.get("grantedBy") == Some(&JsonValue::String("human:x".to_string())));
    assert!(record.fields.get("actor") == Some(&JsonValue::String("human:x".to_string())));
    assert!(record.fields.get("epoch") == Some(&JsonValue::Number(JsonNumber::Unsigned(1))));
    for (key, expected) in [
        ("acquiredAt", "2026-11-13T04:00:00.000Z"),
        ("expiresAt", "2026-11-13T04:05:00.000Z"),
    ] {
        assert!(
            matches!(record.fields.get(key), Some(JsonValue::String(value)) if value == expected && iso_pattern(value))
        );
    }
}

#[test]
fn e36_lease_reads_golden_js_record() {
    let (lease, store, now) = fixture();
    store
        .insert(
            "leases",
            &InsertRecord {
                id: "p1".to_string(),
                fields: golden_fields(),
            },
        )
        .unwrap();
    let status = lease_status(&lease, "p1", now + Duration::from_secs(60))
        .unwrap()
        .unwrap();
    assert_eq!(status.leader_id, "a1");
    assert_eq!(status.actor, "human:x");
    assert_eq!(status.epoch, 3);
    assert_eq!(
        status.acquired_at,
        Some(UNIX_EPOCH + Duration::from_secs(1_794_542_400))
    );
    assert_eq!(
        status.expires_at,
        UNIX_EPOCH + Duration::from_secs(1_794_542_700)
    );
}

#[test]
fn e36_lease_renew_round_trip_keeps_acquired_at() {
    let (lease, store, now) = fixture();
    let ttl = Duration::from_secs(300);
    acquire_lease(&lease, "p1", "a1", "human:x", ttl, now).unwrap();
    renew_lease(
        &lease,
        "p1",
        "a1",
        "human:x",
        ttl,
        now + Duration::from_secs(60),
    )
    .unwrap();
    let record = store.get("leases", "p1").unwrap().unwrap();
    let keys: Vec<&str> = record.fields.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        vec![
            "acquiredAt",
            "actor",
            "epoch",
            "expiresAt",
            "grantedBy",
            "holderId",
            "leaderId",
            "ttlMs"
        ]
    );
    assert!(record.fields.get("ttlMs") == Some(&JsonValue::Number(JsonNumber::Unsigned(300_000))));
    assert!(record.fields.get("epoch") == Some(&JsonValue::Number(JsonNumber::Unsigned(1))));
    for (key, expected) in [
        ("acquiredAt", "2026-11-13T04:00:00.000Z"),
        ("expiresAt", "2026-11-13T04:06:00.000Z"),
    ] {
        assert!(
            matches!(record.fields.get(key), Some(JsonValue::String(value)) if value == expected && iso_pattern(value))
        );
    }
}

#[test]
fn e36_lease_invalid_acquired_at_reads_none() {
    let (lease, store, now) = fixture();
    let mut fields = golden_fields();
    fields.insert(
        "acquiredAt".to_string(),
        JsonValue::String("garbage".to_string()),
    );
    store
        .insert(
            "leases",
            &InsertRecord {
                id: "p1".to_string(),
                fields,
            },
        )
        .unwrap();
    let status = lease_status(&lease, "p1", now).unwrap().unwrap();
    assert_eq!(status.acquired_at, None);
    assert!(status.live);
    assert_eq!(status.leader_id, "a1");
    assert_eq!(status.actor, "human:x");
    assert_eq!(status.epoch, 3);
    assert_eq!(status.expires_at, now + Duration::from_secs(300));
    assert_eq!(status.remaining_seconds, 300);
    let renewed =
        acquire_lease(&lease, "p1", "a1", "human:x", Duration::from_secs(300), now).unwrap();
    assert_eq!(renewed.epoch, 3);
    let record = store.get("leases", "p1").unwrap().unwrap();
    assert!(record.fields.get("acquiredAt") == Some(&JsonValue::String("garbage".to_string())));
    let released = release_lease(&lease, "p1", "a1", "human:x", now).unwrap();
    assert_eq!(released.epoch, 3);
    let record = store.get("leases", "p1").unwrap().unwrap();
    assert!(record.fields.get("acquiredAt") == Some(&JsonValue::String("garbage".to_string())));
}

#[test]
fn e36_lease_unparsable_expiry_is_not_live() {
    let (lease, store, now) = fixture();
    let mut fields = golden_fields();
    fields.insert(
        "expiresAt".to_string(),
        JsonValue::String("garbage".to_string()),
    );
    store
        .insert(
            "leases",
            &InsertRecord {
                id: "p1".to_string(),
                fields,
            },
        )
        .unwrap();
    let status = lease_status(&lease, "p1", now).unwrap().unwrap();
    assert!(!status.live);
    assert_eq!(status.expires_at, UNIX_EPOCH);
    assert_eq!(status.remaining_seconds, 0);
    let acquired =
        acquire_lease(&lease, "p1", "a2", "human:y", Duration::from_secs(300), now).unwrap();
    assert_eq!(acquired.epoch, 4);
    assert_eq!(acquired.leader_id, "a2");
    let record = store.get("leases", "p1").unwrap().unwrap();
    assert!(
        matches!(record.fields.get("acquiredAt"), Some(JsonValue::String(value)) if value == "2026-11-13T04:00:00.000Z" && iso_pattern(value))
    );
}

#[test]
fn edge_epoch_one_control() {
    let (lease, _store, now) = fixture();
    acquire_lease(&lease, "p1", "a1", "human:x", Duration::from_secs(300), now).unwrap();
    assert!(assert_epoch(&lease, "p1", 1, now).is_ok());
}

#[test]
fn edge_epoch_zero_stale() {
    let (lease, _store, now) = fixture();
    acquire_lease(&lease, "p1", "a1", "human:x", Duration::from_secs(300), now).unwrap();
    let err = assert_epoch(&lease, "p1", 0, now).unwrap_err();
    assert_eq!(err.code, ErrorCode::StaleEpoch);
    assert_eq!(err.message, "leader epoch is stale");
    assert!(err.details.get("expected") == Some(&JsonValue::Number(JsonNumber::Unsigned(1))));
    assert!(err.details.get("actual") == Some(&JsonValue::Number(JsonNumber::Unsigned(0))));
}

fn fixture_audit() -> (LeaseStore, FakeStore, FakeAudit, SystemTime) {
    let store = FakeStore::new();
    let audit = FakeAudit::new();
    let state = FakeState {
        store: store.clone(),
        audit: audit.clone(),
        fs: FakeFs,
        creds: FakeCreds,
    };
    let lease = lease_store(Arc::new(state), Duration::from_secs(300)).unwrap();
    (
        lease,
        store,
        audit,
        UNIX_EPOCH + Duration::from_secs(1_794_542_400),
    )
}

#[test]
fn edge_epoch_overflow_no_write() {
    let (lease, store, audit, now) = fixture_audit();
    let mut fields = BTreeMap::new();
    fields.insert("leaderId".to_string(), JsonValue::String("a1".to_string()));
    fields.insert(
        "actor".to_string(),
        JsonValue::String("human:x".to_string()),
    );
    fields.insert(
        "epoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
    );
    fields.insert(
        "acquiredAt".to_string(),
        JsonValue::String("2026-11-13T03:55:00.000Z".to_string()),
    );
    fields.insert(
        "expiresAt".to_string(),
        JsonValue::String("2026-11-13T03:56:00.000Z".to_string()),
    );
    store
        .insert(
            "leases",
            &InsertRecord {
                id: "p1".to_string(),
                fields: fields.clone(),
            },
        )
        .unwrap();
    let before = store.get("leases", "p1").unwrap().unwrap();
    let count_before = audit.records.lock().unwrap().len();
    let err =
        acquire_lease(&lease, "p1", "a2", "human:y", Duration::from_secs(300), now).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message == "lease epoch overflow", "msg");
    assert!(err.details.get("epoch") == Some(&JsonValue::Number(JsonNumber::Unsigned(u64::MAX))));
    let after = store.get("leases", "p1").unwrap().unwrap();
    assert_eq!(before, after, "record unchanged");
    assert_eq!(audit.records.lock().unwrap().len(), count_before);

    let (lease2, store2, audit2, now2) = fixture_audit();
    let mut fields2 = BTreeMap::new();
    fields2.insert("leaderId".to_string(), JsonValue::String("a1".to_string()));
    fields2.insert(
        "actor".to_string(),
        JsonValue::String("human:x".to_string()),
    );
    fields2.insert(
        "epoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(u64::MAX)),
    );
    fields2.insert(
        "acquiredAt".to_string(),
        JsonValue::String("2026-11-13T04:00:00.000Z".to_string()),
    );
    fields2.insert(
        "expiresAt".to_string(),
        JsonValue::String("2026-11-13T04:05:00.000Z".to_string()),
    );
    store2
        .insert(
            "leases",
            &InsertRecord {
                id: "p2".to_string(),
                fields: fields2.clone(),
            },
        )
        .unwrap();
    let before2 = store2.get("leases", "p2").unwrap().unwrap();
    let count_before2 = audit2.records.lock().unwrap().len();
    let err = transfer_lease(
        &lease2,
        "p2",
        &TransferRequest {
            actor: "human:tester".to_string(),
            target_agent_id: "a2".to_string(),
            expected_epoch: u64::MAX,
        },
        now2,
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message == "lease epoch overflow", "msg");
    assert!(err.details.get("epoch") == Some(&JsonValue::Number(JsonNumber::Unsigned(u64::MAX))));
    let after2 = store2.get("leases", "p2").unwrap().unwrap();
    assert_eq!(before2, after2, "record unchanged");
    assert_eq!(audit2.records.lock().unwrap().len(), count_before2);
}

#[test]
fn edge_epoch_overflow_control() {
    let (lease, store, _audit, now) = fixture_audit();
    let mut fields = BTreeMap::new();
    fields.insert("leaderId".to_string(), JsonValue::String("a1".to_string()));
    fields.insert(
        "actor".to_string(),
        JsonValue::String("human:x".to_string()),
    );
    fields.insert(
        "epoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(5)),
    );
    fields.insert(
        "acquiredAt".to_string(),
        JsonValue::String("2026-11-13T03:55:00.000Z".to_string()),
    );
    fields.insert(
        "expiresAt".to_string(),
        JsonValue::String("2026-11-13T03:56:00.000Z".to_string()),
    );
    store
        .insert(
            "leases",
            &InsertRecord {
                id: "p1".to_string(),
                fields,
            },
        )
        .unwrap();
    let r = acquire_lease(&lease, "p1", "a2", "human:y", Duration::from_secs(300), now).unwrap();
    assert_eq!(r.epoch, 6);

    let (lease2, store2, _audit2, now2) = fixture_audit();
    let mut fields2 = BTreeMap::new();
    fields2.insert("leaderId".to_string(), JsonValue::String("a1".to_string()));
    fields2.insert(
        "actor".to_string(),
        JsonValue::String("human:x".to_string()),
    );
    fields2.insert(
        "epoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(5)),
    );
    fields2.insert(
        "acquiredAt".to_string(),
        JsonValue::String("2026-11-13T04:00:00.000Z".to_string()),
    );
    fields2.insert(
        "expiresAt".to_string(),
        JsonValue::String("2026-11-13T04:05:00.000Z".to_string()),
    );
    store2
        .insert(
            "leases",
            &InsertRecord {
                id: "p2".to_string(),
                fields: fields2,
            },
        )
        .unwrap();
    let moved = transfer_lease(
        &lease2,
        "p2",
        &TransferRequest {
            actor: "human:tester".to_string(),
            target_agent_id: "a2".to_string(),
            expected_epoch: 5,
        },
        now2,
    )
    .unwrap();
    assert_eq!(moved.epoch, 6);

    let (lease3, store3, audit3, now3) = fixture_audit();
    let mut fields3 = BTreeMap::new();
    fields3.insert("leaderId".to_string(), JsonValue::String("a1".to_string()));
    fields3.insert(
        "actor".to_string(),
        JsonValue::String("human:x".to_string()),
    );
    fields3.insert(
        "epoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(u64::MAX - 1)),
    );
    fields3.insert(
        "acquiredAt".to_string(),
        JsonValue::String("2026-11-13T03:55:00.000Z".to_string()),
    );
    fields3.insert(
        "expiresAt".to_string(),
        JsonValue::String("2026-11-13T03:56:00.000Z".to_string()),
    );
    store3
        .insert(
            "leases",
            &InsertRecord {
                id: "p3".to_string(),
                fields: fields3,
            },
        )
        .unwrap();
    let r3 = acquire_lease(
        &lease3,
        "p3",
        "a2",
        "human:y",
        Duration::from_secs(300),
        now3,
    )
    .unwrap();
    assert_eq!(r3.epoch, u64::MAX);
    let count_after3 = audit3.records.lock().unwrap().len();
    assert_eq!(count_after3, 1);

    let (lease4, store4, audit4, now4) = fixture_audit();
    let mut fields4 = BTreeMap::new();
    fields4.insert("leaderId".to_string(), JsonValue::String("a1".to_string()));
    fields4.insert(
        "actor".to_string(),
        JsonValue::String("human:x".to_string()),
    );
    fields4.insert(
        "epoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(u64::MAX - 1)),
    );
    fields4.insert(
        "acquiredAt".to_string(),
        JsonValue::String("2026-11-13T04:00:00.000Z".to_string()),
    );
    fields4.insert(
        "expiresAt".to_string(),
        JsonValue::String("2026-11-13T04:05:00.000Z".to_string()),
    );
    store4
        .insert(
            "leases",
            &InsertRecord {
                id: "p4".to_string(),
                fields: fields4,
            },
        )
        .unwrap();
    let moved4 = transfer_lease(
        &lease4,
        "p4",
        &TransferRequest {
            actor: "human:tester".to_string(),
            target_agent_id: "a2".to_string(),
            expected_epoch: u64::MAX - 1,
        },
        now4,
    )
    .unwrap();
    assert_eq!(moved4.epoch, u64::MAX);
    let count_after4 = audit4.records.lock().unwrap().len();
    assert_eq!(count_after4, 1);
}

#[test]
fn edge_expiry_overflow_no_write() {
    let (lease, store, audit, now) = fixture_audit();
    let count_before = audit.records.lock().unwrap().len();
    let err = acquire_lease(&lease, "p3", "a1", "human:x", Duration::MAX, now).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message == "lease expiry is out of range", "msg");
    assert!(err.details.get("ttlMs") == Some(&JsonValue::Number(JsonNumber::Unsigned(u64::MAX))));
    assert!(store.get("leases", "p3").unwrap().is_none());
    assert_eq!(audit.records.lock().unwrap().len(), count_before);

    let (lease, store, audit, now) = fixture_audit();
    acquire_lease(&lease, "p4", "a1", "human:x", Duration::from_secs(300), now).unwrap();
    let before = store.get("leases", "p4").unwrap().unwrap();
    let count_before = audit.records.lock().unwrap().len();
    let err = renew_lease(&lease, "p4", "a1", "human:x", Duration::MAX, now).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message == "lease expiry is out of range", "msg");
    assert!(err.details.get("ttlMs") == Some(&JsonValue::Number(JsonNumber::Unsigned(u64::MAX))));
    let after = store.get("leases", "p4").unwrap().unwrap();
    assert_eq!(before, after, "record unchanged");
    assert_eq!(audit.records.lock().unwrap().len(), count_before);

    let store = FakeStore::new();
    let audit = FakeAudit::new();
    let state = FakeState {
        store: store.clone(),
        audit: audit.clone(),
        fs: FakeFs,
        creds: FakeCreds,
    };
    let lease = lease_store(Arc::new(state), Duration::MAX).unwrap();
    let mut fields = BTreeMap::new();
    fields.insert("leaderId".to_string(), JsonValue::String("a1".to_string()));
    fields.insert(
        "actor".to_string(),
        JsonValue::String("human:x".to_string()),
    );
    fields.insert(
        "epoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(1)),
    );
    fields.insert(
        "acquiredAt".to_string(),
        JsonValue::String("2026-11-13T04:00:00.000Z".to_string()),
    );
    fields.insert(
        "expiresAt".to_string(),
        JsonValue::String("2026-11-13T04:05:00.000Z".to_string()),
    );
    store
        .insert(
            "leases",
            &InsertRecord {
                id: "p5".to_string(),
                fields: fields.clone(),
            },
        )
        .unwrap();
    let before = store.get("leases", "p5").unwrap().unwrap();
    let now = UNIX_EPOCH + Duration::from_secs(1_794_542_400);
    let count_before = audit.records.lock().unwrap().len();
    let err = transfer_lease(
        &lease,
        "p5",
        &TransferRequest {
            actor: "human:tester".to_string(),
            target_agent_id: "a2".to_string(),
            expected_epoch: 1,
        },
        now,
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message == "lease expiry is out of range", "msg");
    assert!(err.details.get("ttlMs") == Some(&JsonValue::Number(JsonNumber::Unsigned(u64::MAX))));
    let after = store.get("leases", "p5").unwrap().unwrap();
    assert_eq!(before, after, "record unchanged");
    assert_eq!(audit.records.lock().unwrap().len(), count_before);

    let ttl = Duration::MAX - Duration::from_nanos(1);
    let (lease6, store6, audit6, now6) = fixture_audit();
    let count_before6 = audit6.records.lock().unwrap().len();
    let err = acquire_lease(&lease6, "p6", "a1", "human:x", ttl, now6).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message == "lease expiry is out of range", "msg");
    assert!(err.details.get("ttlMs") == Some(&JsonValue::Number(JsonNumber::Unsigned(u64::MAX))));
    assert!(store6.get("leases", "p6").unwrap().is_none());
    assert_eq!(audit6.records.lock().unwrap().len(), count_before6);

    let ttl = Duration::MAX - Duration::from_nanos(1);
    let (lease7, store7, audit7, now7) = fixture_audit();
    acquire_lease(
        &lease7,
        "p7",
        "a1",
        "human:x",
        Duration::from_secs(300),
        now7,
    )
    .unwrap();
    let before7 = store7.get("leases", "p7").unwrap().unwrap();
    let count_before7 = audit7.records.lock().unwrap().len();
    let err = renew_lease(&lease7, "p7", "a1", "human:x", ttl, now7).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert!(err.message == "lease expiry is out of range", "msg");
    assert!(err.details.get("ttlMs") == Some(&JsonValue::Number(JsonNumber::Unsigned(u64::MAX))));
    let after7 = store7.get("leases", "p7").unwrap().unwrap();
    assert_eq!(before7, after7, "record unchanged");
    assert_eq!(audit7.records.lock().unwrap().len(), count_before7);
}

#[test]
fn edge_expiry_overflow_control() {
    let (lease, _store, _audit, now) = fixture_audit();
    let r = acquire_lease(&lease, "p3", "a1", "human:x", Duration::from_secs(300), now).unwrap();
    assert_eq!(r.expires_at, now + Duration::from_secs(300));
    let (lease, _store, _audit, now) = fixture_audit();
    acquire_lease(&lease, "p4", "a1", "human:x", Duration::from_secs(300), now).unwrap();
    let r = renew_lease(&lease, "p4", "a1", "human:x", Duration::from_secs(300), now).unwrap();
    assert_eq!(r.expires_at, now + Duration::from_secs(300));
    let store = FakeStore::new();
    let audit = FakeAudit::new();
    let state = FakeState {
        store: store.clone(),
        audit: audit.clone(),
        fs: FakeFs,
        creds: FakeCreds,
    };
    let lease = lease_store(Arc::new(state), Duration::from_secs(300)).unwrap();
    let mut fields = BTreeMap::new();
    fields.insert("leaderId".to_string(), JsonValue::String("a1".to_string()));
    fields.insert(
        "actor".to_string(),
        JsonValue::String("human:x".to_string()),
    );
    fields.insert(
        "epoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(1)),
    );
    fields.insert(
        "acquiredAt".to_string(),
        JsonValue::String("2026-11-13T04:00:00.000Z".to_string()),
    );
    fields.insert(
        "expiresAt".to_string(),
        JsonValue::String("2026-11-13T04:05:00.000Z".to_string()),
    );
    store
        .insert(
            "leases",
            &InsertRecord {
                id: "p5".to_string(),
                fields,
            },
        )
        .unwrap();
    let now = UNIX_EPOCH + Duration::from_secs(1_794_542_400);
    let moved = transfer_lease(
        &lease,
        "p5",
        &TransferRequest {
            actor: "human:tester".to_string(),
            target_agent_id: "a2".to_string(),
            expected_epoch: 1,
        },
        now,
    )
    .unwrap();
    assert_eq!(moved.expires_at, now + Duration::from_secs(300));
}
