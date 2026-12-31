use crate::harness::CaseOnPanic;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::SystemTime;
use std::time::{Duration, UNIX_EPOCH};
type Pause = Arc<(Mutex<(bool, bool)>, Condvar)>;
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_service::approval_store::{ApprovalStore, approval_store, restore_approval};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent, sanitized_audit_event_value,
};
use wefton_state_ports::credentials::{CredentialLease, CredentialPort, CredentialReference};
use wefton_state_ports::filesystem::{
    AcquisitionRequest, EntryStat, FilesystemBoundary, FilesystemPort, PinnedEntry,
};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord,
    VersionedPatch,
};

fn error(code: ErrorCode) -> WeftonError {
    WeftonError {
        code,
        message: "fake port".to_string(),
        details: BTreeMap::new(),
    }
}

#[derive(Default)]
struct NoStore(
    Mutex<BTreeMap<String, BTreeMap<String, StoredRecord>>>,
    Mutex<Vec<(String, String)>>,
    Mutex<Vec<String>>,
    Arc<(Mutex<std::collections::BTreeSet<PathBuf>>, Condvar)>,
);
struct Lock(
    Arc<(Mutex<std::collections::BTreeSet<PathBuf>>, Condvar)>,
    PathBuf,
);
impl Drop for Lock {
    fn drop(&mut self) {
        let (held, wake) = &*self.0;
        held.lock().unwrap().remove(&self.1);
        wake.notify_all();
    }
}
impl AdvisoryLock for Lock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}
impl StorePort for NoStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, c: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .get(c)
            .and_then(|m| m.get(id))
            .cloned())
    }
    fn list(
        &self,
        c: &str,
        p: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        let db = self.0.lock().unwrap();
        let order = self.1.lock().unwrap();
        Ok(order
            .iter()
            .filter(|(collection, _)| collection == c)
            .filter_map(|(_, id)| db.get(c).and_then(|m| m.get(id)))
            .filter(|r| p(r))
            .cloned()
            .collect())
    }
    fn insert(
        &self,
        c: &str,
        r: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut db = self.0.lock().unwrap();
        let row = StoredRecord {
            id: r.id.clone(),
            version: 1,
            fields: r.fields.clone(),
        };
        let collection = db.entry(c.into()).or_default();
        if !collection.contains_key(&r.id) {
            self.1.lock().unwrap().push((c.into(), r.id.clone()));
        }
        collection.insert(r.id.clone(), row.clone());
        Ok(DurableCommit { value: row })
    }
    fn update(
        &self,
        c: &str,
        id: &str,
        version: Option<u64>,
        f: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut conflicts = self.2.lock().unwrap();
        if let Some(index) = conflicts.iter().position(|candidate| candidate == id) {
            conflicts.remove(index);
            return Err(error(ErrorCode::Conflict));
        }
        drop(conflicts);
        let mut db = self.0.lock().unwrap();
        let row = db
            .get_mut(c)
            .and_then(|m| m.get_mut(id))
            .ok_or_else(|| error(ErrorCode::NotFound))?;
        if version.is_some_and(|v| v != row.version) {
            return Err(error(ErrorCode::Conflict));
        }
        let mut draft = row.clone();
        let mut next = f(&mut draft)?.unwrap_or(draft);
        next.version = row.version + 1;
        *row = next;
        Ok(DurableCommit { value: row.clone() })
    }
    fn update_many(
        &self,
        _: &str,
        _: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn acquire_file_lock(
        &self,
        path: &Path,
        _: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        let (held, wake) = &*self.3;
        let mut paths = held.lock().unwrap();
        while paths.contains(path) {
            paths = wake.wait(paths).unwrap();
        }
        paths.insert(path.to_path_buf());
        Ok(Box::new(Lock(self.3.clone(), path.to_path_buf())))
    }
}

#[derive(Default)]
struct AuditState {
    appends: usize,
    events: Vec<JsonValue>,
    fail_next: bool,
    fail_on_append: Option<usize>,
    fail_tail: bool,
    fail_since: bool,
    incomplete: bool,
    ambiguous: bool,
    scans: usize,
    pause: Option<Pause>,
}
fn audit_record(i: usize, event: &JsonValue) -> AuditRecord {
    let JsonValue::Object(fields) = event else {
        panic!("event object")
    };
    let string_field = |key: &str| match fields.get(key) {
        Some(JsonValue::String(v)) => v.clone(),
        _ => String::new(),
    };
    AuditRecord {
        seq: i as u64 + 1,
        ts: SystemTime::UNIX_EPOCH,
        actor: string_field("actor"),
        action: string_field("action"),
        scope: fields.get("scope").cloned().unwrap_or(JsonValue::Null),
        correlation_id: fields
            .get("correlationId")
            .cloned()
            .unwrap_or(JsonValue::Null),
        data: fields.get("data").cloned().unwrap_or(JsonValue::Null),
        prev_hash: String::new(),
        hash: String::new(),
        raw: wefton_foundation::core_error::JsonValue::Null,
    }
}
struct FakeAudit(Arc<Mutex<AuditState>>);
impl AuditPort for FakeAudit {
    fn read_tail(
        &self,
        limit: usize,
        _: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        let mut state = self.0.lock().unwrap();
        if std::mem::take(&mut state.fail_tail) {
            return Err(error(ErrorCode::IoError));
        }
        let start = state.events.len().saturating_sub(limit);
        Ok(state
            .events
            .iter()
            .enumerate()
            .skip(start)
            .map(|(i, e)| audit_record(i, e))
            .collect())
    }
    fn read_since(
        &self,
        after: u64,
        _: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        let mut state = self.0.lock().unwrap();
        state.scans += 1;
        if state.fail_since {
            return Err(error(ErrorCode::IoError));
        }
        let records = state
            .events
            .iter()
            .enumerate()
            .filter(|(i, _)| *i as u64 + 1 > after)
            .map(|(i, e)| audit_record(i, e))
            .collect::<Vec<_>>();
        let incomplete = state.incomplete;
        let pause = state.pause.take();
        drop(state);
        if let Some(pause) = pause {
            let (mutex, wake) = &*pause;
            let mut gate = mutex.lock().unwrap();
            gate.0 = true;
            wake.notify_all();
            while !gate.1 {
                gate = wake.wait(gate).unwrap();
            }
        }
        if incomplete {
            Ok(Vec::new())
        } else {
            Ok(records)
        }
    }
    fn append(
        &self,
        event: &SanitizedAuditEvent,
        _: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        let mut state = self.0.lock().unwrap();
        state.appends += 1;
        if std::mem::take(&mut state.fail_next) || state.fail_on_append == Some(state.appends) {
            return Err(error(ErrorCode::IoError));
        }
        let event = sanitized_audit_event_value(event).clone();
        state.events.push(event.clone());
        if std::mem::take(&mut state.ambiguous) {
            return Err(error(ErrorCode::IoError));
        }
        let JsonValue::Object(fields) = event else {
            return Err(error(ErrorCode::InvalidInput));
        };
        let string = |key: &str| match fields.get(key) {
            Some(JsonValue::String(value)) => value.clone(),
            _ => String::new(),
        };
        Ok(AuditRecord {
            seq: state.events.len() as u64,
            ts: SystemTime::UNIX_EPOCH,
            actor: string("actor"),
            action: string("action"),
            scope: fields.get("scope").cloned().unwrap_or(JsonValue::Null),
            correlation_id: fields
                .get("correlationId")
                .cloned()
                .unwrap_or(JsonValue::Null),
            data: fields.get("data").cloned().unwrap_or(JsonValue::Null),
            prev_hash: String::new(),
            hash: String::new(),
            raw: wefton_foundation::core_error::JsonValue::Null,
        })
    }
    fn verify(
        &self,
        _: &AuditVerifyOptions,
        _: &mut dyn FnMut(u64),
    ) -> Result<AuditVerification, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn archive(
        &self,
        _: &AuditArchiveRequest,
        _: &mut dyn FnMut(u64),
    ) -> Result<AuditArchiveResult, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
}

struct NoFilesystem;
impl FilesystemPort for NoFilesystem {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::DisposableCopy, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn entry_stat(&self, _: &Path) -> Result<EntryStat, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn real_path(&self, _: &Path) -> Result<PathBuf, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn readable_dir(&self, _: &Path) -> Result<bool, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn checked_path(&self, _: &Path, _: bool) -> Result<Box<dyn PinnedEntry>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn acquire(&self, _: &AcquisitionRequest) -> Result<Box<dyn FilesystemBoundary>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
}
struct NoCredentials;
impl CredentialPort for NoCredentials {
    fn save(
        &self,
        _: &UsageLaunchContext,
        _: &[u8],
    ) -> Result<DurableCommit<CredentialReference>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
    fn acquire(
        &self,
        _: &CredentialReference,
        _: &UsageLaunchContext,
    ) -> Result<Box<dyn CredentialLease>, WeftonError> {
        Err(error(ErrorCode::Unsupported))
    }
}
struct FakeStatePorts {
    audit: FakeAudit,
    store: NoStore,
    filesystem: NoFilesystem,
    credentials: NoCredentials,
}
impl StatePorts for FakeStatePorts {
    fn store(&self) -> &dyn StorePort {
        &self.store
    }
    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }
    fn filesystem(&self) -> &dyn FilesystemPort {
        &self.filesystem
    }
    fn credentials(&self) -> &dyn CredentialPort {
        &self.credentials
    }
    fn project_store(&self, _: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(&self.store)
    }
}
fn fixture() -> (ApprovalStore, Arc<FakeStatePorts>, Arc<Mutex<AuditState>>) {
    let audit = Arc::new(Mutex::new(AuditState::default()));
    let ports = Arc::new(FakeStatePorts {
        audit: FakeAudit(audit.clone()),
        store: NoStore::default(),
        filesystem: NoFilesystem,
        credentials: NoCredentials,
    });
    for id in ["P", "Q"] {
        ports
            .store
            .insert(
                "projects",
                &InsertRecord {
                    id: id.into(),
                    fields: BTreeMap::new(),
                },
            )
            .unwrap();
    }
    let owner = approval_store(
        ports.clone(),
        Arc::new(wefton_foundation::redact::held_value_registry()),
    );
    (owner, ports, audit)
}

fn string(s: &str) -> JsonValue {
    JsonValue::String(s.into())
}
fn seed(
    ports: &FakeStatePorts,
    id: &str,
    project: &str,
    seconds: u64,
    consumed: bool,
    action: &str,
) {
    let mut fields = BTreeMap::from([
        ("projectId".into(), string(project)),
        ("requestedBy".into(), string("human:A")),
        ("action".into(), string(action)),
        ("scope".into(), string("build/out")),
        ("rationale".into(), string("reason")),
        ("requiresHuman".into(), JsonValue::Bool(true)),
        ("decision".into(), string("APPROVED")),
        ("decidedBy".into(), JsonValue::Null),
        ("decidedAt".into(), JsonValue::Null),
        (
            "createdAt".into(),
            string(&format!("2023-11-14T22:13:{:02}.000Z", 20 + seconds)),
        ),
        ("expiresAt".into(), string("2023-11-15T22:13:20.000Z")),
    ]);
    if consumed {
        fields.insert("consumedAt".into(), string("2023-11-14T22:13:25.000Z"));
    }
    ports
        .store
        .insert(
            "approvals",
            &InsertRecord {
                id: id.into(),
                fields,
            },
        )
        .unwrap();
}

fn outbox_event() -> JsonValue {
    JsonValue::Object(BTreeMap::from([
        ("actor".into(), string("human:A")),
        ("action".into(), string("approval.consume")),
        ("scope".into(), string("project:p1")),
        ("correlationId".into(), JsonValue::Null),
        (
            "data".into(),
            JsonValue::Object(BTreeMap::from([
                ("projectId".into(), string("p1")),
                ("approvalId".into(), string("a1")),
                ("action".into(), string("write")),
                ("scope".into(), JsonValue::Null),
                ("outboxKey".into(), string("approval.consume/6131/8")),
            ])),
        ),
    ]))
}
fn assert_outbox_fields(event: &JsonValue, actor: &str, outbox_key: &str) {
    let JsonValue::Object(fields) = event else {
        panic!("expected object");
    };
    assert_eq!(fields.get("actor"), Some(&string(actor)));
    assert_eq!(fields.get("action"), Some(&string("approval.consume")));
    assert_eq!(fields.get("scope"), Some(&string("project:p1")));
    assert!(matches!(fields.get("correlationId"), Some(JsonValue::Null)));
    let Some(JsonValue::Object(data)) = fields.get("data") else {
        panic!("expected data object");
    };
    assert_eq!(data.get("projectId"), Some(&string("p1")));
    assert_eq!(data.get("approvalId"), Some(&string("a1")));
    assert_eq!(data.get("action"), Some(&string("write")));
    assert!(matches!(data.get("scope"), Some(JsonValue::Null)));
    assert_eq!(data.get("outboxKey"), Some(&string(outbox_key)));
    let keys: Vec<&str> = fields.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        vec!["action", "actor", "correlationId", "data", "scope"]
    );
    let data_keys: Vec<&str> = data.keys().map(String::as_str).collect();
    assert_eq!(
        data_keys,
        vec!["action", "approvalId", "outboxKey", "projectId", "scope"]
    );
}
fn outbox_fixture(pending: bool) -> (ApprovalStore, Arc<FakeStatePorts>, Arc<Mutex<AuditState>>) {
    let (s, p, a) = fixture();
    p.store
        .insert(
            "projects",
            &InsertRecord {
                id: "p1".into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    seed(&p, "a1", "p1", 0, false, "write");
    {
        let mut db = p.store.0.lock().unwrap();
        let row = db.get_mut("approvals").unwrap().get_mut("a1").unwrap();
        row.version = if pending { 8 } else { 7 };
        row.fields.insert("scope".into(), JsonValue::Null);
        row.fields
            .insert("createdAt".into(), string("2026-01-01T00:00:00.000Z"));
        row.fields
            .insert("expiresAt".into(), string("2026-01-03T00:00:00.000Z"));
        row.fields.insert(
            "consumedAt".into(),
            if pending {
                string("2026-01-02T03:04:05.000Z")
            } else {
                JsonValue::Null
            },
        );
        row.fields.insert(
            "pending_audit".into(),
            if pending {
                JsonValue::Object(BTreeMap::from([
                    ("key".into(), string("approval.consume/6131/8")),
                    (
                        "after_seq".into(),
                        JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(5)),
                    ),
                    ("event".into(), outbox_event()),
                ]))
            } else {
                JsonValue::Null
            },
        );
    }
    let mut baseline = outbox_event();
    if let JsonValue::Object(ref mut event) = baseline {
        event.insert("data".into(), JsonValue::Object(BTreeMap::new()));
    }
    a.lock().unwrap().events = vec![baseline; 5];
    (s, p, a)
}
fn outbox_request() -> wefton_policy_rules::approval_rules::ApprovalGateRequest {
    wefton_policy_rules::approval_rules::ApprovalGateRequest {
        project_id: "p1".into(),
        action: "write".into(),
        scope: None,
        actor: "human:A".into(),
        session_id: None,
        session_generation: None,
        now: UNIX_EPOCH + Duration::from_secs(1_767_323_045),
    }
}
fn outbox_consume(
    s: &ApprovalStore,
) -> Result<wefton_policy_rules::approval_rules::ApprovalRecord, WeftonError> {
    wefton_service::approval_store::consume_approval(s, &outbox_request(), None, Some(&|_| true))
}
fn outbox_relay(s: &ApprovalStore) -> Result<(), WeftonError> {
    wefton_service::approval_store::relay_approval_audit(s, "a1")
}

fn marker(row: &StoredRecord) -> JsonValue {
    row.fields.get("pending_audit").unwrap().clone()
}

#[test]
fn outbox_case2_crash_after_update_before_append() {
    let (s, p, a) = outbox_fixture(true);
    let before = p.store.get("approvals", "a1").unwrap().unwrap();
    let mut calls = 0;
    a.lock().unwrap().fail_since = true;
    let result = outbox_consume(&s);
    if result.is_ok() {
        calls += 1;
    }
    let err = result.unwrap_err();
    assert_eq!(err.code, ErrorCode::ApprovalRequired);
    assert_eq!(
        err.details.get("reason"),
        Some(&string("approval_audit_pending"))
    );
    assert_eq!(err.details.get("action"), Some(&string("write")));
    assert!(matches!(err.details.get("scope"), Some(JsonValue::Null)));
    assert_eq!(before.version, 8);
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap(), before);
    assert_eq!(a.lock().unwrap().events.len(), 5);
    assert_eq!(calls, 0);
    a.lock().unwrap().fail_since = false;
    assert_eq!(
        outbox_consume(&s).unwrap_err().code,
        ErrorCode::ApprovalRequired
    );
    let row = p.store.get("approvals", "a1").unwrap().unwrap();
    assert_eq!(row.version, 9);
    assert!(matches!(
        row.fields.get("pending_audit"),
        Some(JsonValue::Null)
    ));
    assert_eq!(
        row.fields.get("consumedAt"),
        Some(&string("2026-01-02T03:04:05.000Z"))
    );
    let audit = a.lock().unwrap();
    assert_eq!(audit.events.len(), 6);
    assert_outbox_fields(&audit.events[5], "human:A", "approval.consume/6131/8");
    assert_eq!(audit_record(5, &audit.events[5]).seq, 6);
    assert_eq!(calls, 0);
}

#[test]
fn outbox_case3_crash_after_append_before_clear() {
    let (s, p, a) = outbox_fixture(true);
    a.lock().unwrap().events.push(outbox_event());
    let row = p.store.get("approvals", "a1").unwrap().unwrap();
    assert_eq!(row.version, 8);
    assert_eq!(audit_record(5, &a.lock().unwrap().events[5]).seq, 6);
    assert_eq!(outbox_relay(&s), Ok(()));
    assert_eq!(outbox_relay(&s), Ok(()));
    let row = p.store.get("approvals", "a1").unwrap().unwrap();
    assert_eq!(row.version, 9);
    assert!(matches!(
        row.fields.get("pending_audit"),
        Some(JsonValue::Null)
    ));
    assert_eq!(
        row.fields.get("consumedAt"),
        Some(&string("2026-01-02T03:04:05.000Z"))
    );
    let audit = a.lock().unwrap();
    assert_eq!(audit.events.len(), 6);
    assert_outbox_fields(&audit.events[5], "human:A", "approval.consume/6131/8");
    assert_eq!(audit.appends, 0);
}

#[test]
fn outbox_case6_sanitized_event() {
    let (_, p, a) = outbox_fixture(false);
    let mut held = wefton_foundation::redact::held_value_registry();
    wefton_foundation::redact::register_held_value(&mut held, "private-example-value");
    let s = approval_store(p.clone(), Arc::new(held));
    let mut req = outbox_request();
    req.actor = "human:private-example-value".into();
    a.lock().unwrap().fail_next = true;
    let err = wefton_service::approval_store::consume_approval(&s, &req, None, Some(&|_| true))
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::ApprovalRequired);
    assert_eq!(
        err.details.get("reason"),
        Some(&string("approval_audit_pending"))
    );
    let row = p.store.get("approvals", "a1").unwrap().unwrap();
    assert_eq!(row.version, 8);
    let JsonValue::Object(pending) = marker(&row) else {
        panic!("expected pending_audit object");
    };
    assert_eq!(pending.get("key"), Some(&string("approval.consume/6131/8")));
    assert!(matches!(
        pending.get("after_seq"),
        Some(JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(5)
        ))
    ));
    assert_outbox_fields(
        pending.get("event").unwrap(),
        "human:***",
        "approval.consume/6131/8",
    );
    assert_eq!(a.lock().unwrap().events.len(), 5);
    assert_eq!(outbox_relay(&s), Ok(()));
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap().version, 9);
    let audit = a.lock().unwrap();
    assert_eq!(audit.events.len(), 6);
    assert_outbox_fields(&audit.events[5], "human:***", "approval.consume/6131/8");
    assert_eq!(audit_record(5, &audit.events[5]).seq, 6);
}

#[test]
fn outbox_case6_corrupt_key() {
    let (s, p, a) = outbox_fixture(true);
    {
        let mut db = p.store.0.lock().unwrap();
        let row = db.get_mut("approvals").unwrap().get_mut("a1").unwrap();
        let Some(JsonValue::Object(m)) = row.fields.get_mut("pending_audit") else {
            panic!("marker")
        };
        let Some(JsonValue::Object(event)) = m.get_mut("event") else {
            panic!("event")
        };
        let Some(JsonValue::Object(data)) = event.get_mut("data") else {
            panic!("data")
        };
        data.insert("outboxKey".into(), string("approval.consume/6131/9"));
    }
    let before = p.store.get("approvals", "a1").unwrap().unwrap();
    assert_eq!(
        outbox_relay(&s).unwrap_err().code,
        ErrorCode::IntegrityFailure
    );
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap(), before);
    assert_eq!(before.version, 8);
    assert_eq!(a.lock().unwrap().events.len(), 5);
    assert_eq!(a.lock().unwrap().appends, 0);
}

#[test]
fn outbox_case6_unsanitized_marker() {
    let (_, p, a) = outbox_fixture(true);
    let mut held = wefton_foundation::redact::held_value_registry();
    wefton_foundation::redact::register_held_value(&mut held, "private-example-value");
    let s = approval_store(p.clone(), Arc::new(held));
    {
        let mut db = p.store.0.lock().unwrap();
        let row = db.get_mut("approvals").unwrap().get_mut("a1").unwrap();
        let Some(JsonValue::Object(m)) = row.fields.get_mut("pending_audit") else {
            panic!("marker")
        };
        let Some(JsonValue::Object(event)) = m.get_mut("event") else {
            panic!("event")
        };
        event.insert("actor".into(), string("human:private-example-value"));
    }
    let before = p.store.get("approvals", "a1").unwrap().unwrap();
    assert_eq!(
        outbox_relay(&s).unwrap_err().code,
        ErrorCode::IntegrityFailure
    );
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap(), before);
    assert_eq!(before.version, 8);
    assert_eq!(a.lock().unwrap().events.len(), 5);
    assert_eq!(a.lock().unwrap().appends, 0);
}

#[test]
fn outbox_case6_restore_reconsume_distinct_key() {
    let (s, p, a) = outbox_fixture(true);
    assert_eq!(outbox_relay(&s), Ok(()));
    assert_eq!(
        restore_approval(&s, "p1", "a1", "human:A", outbox_request().now)
            .unwrap()
            .unwrap()
            .id,
        "a1"
    );
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap().version, 10);
    assert_eq!(outbox_consume(&s).unwrap().id, "a1");
    let row = p.store.get("approvals", "a1").unwrap().unwrap();
    assert_eq!(row.version, 12);
    assert!(matches!(
        row.fields.get("pending_audit"),
        Some(JsonValue::Null)
    ));
    let audit = a.lock().unwrap();
    assert_eq!(audit.events.len(), 8);
    assert_outbox_fields(&audit.events[5], "human:A", "approval.consume/6131/8");
    assert_outbox_fields(&audit.events[7], "human:A", "approval.consume/6131/11");
    assert_eq!(audit_record(7, &audit.events[7]).seq, 8);
}

#[test]
fn outbox_case7_crash_after_clear_before_callback() {
    let (s, p, a) = outbox_fixture(false);
    let calls = std::cell::Cell::new(0);
    assert_eq!(outbox_consume(&s).unwrap().id, "a1");
    let restarted = approval_store(
        p.clone(),
        Arc::new(wefton_foundation::redact::held_value_registry()),
    );
    let row = p.store.get("approvals", "a1").unwrap().unwrap();
    assert_eq!(row.version, 9);
    assert!(matches!(
        row.fields.get("pending_audit"),
        Some(JsonValue::Null)
    ));
    assert_eq!(
        row.fields.get("consumedAt"),
        Some(&string("2026-01-02T03:04:05.000Z"))
    );
    assert_eq!(outbox_relay(&restarted), Ok(()));
    let result = outbox_consume(&restarted);
    if result.is_ok() {
        calls.set(calls.get() + 1);
    }
    assert_eq!(result.unwrap_err().code, ErrorCode::ApprovalRequired);
    assert_eq!(calls.get(), 0);
    let audit = a.lock().unwrap();
    assert_eq!(audit.events.len(), 6);
    assert_outbox_fields(&audit.events[5], "human:A", "approval.consume/6131/8");
    assert_eq!(audit_record(5, &audit.events[5]).seq, 6);
    assert_eq!(audit.appends, 1);
}

#[test]
fn outbox_case7_relay_after_restart_is_noop() {
    let (s, p, a) = outbox_fixture(true);
    assert_eq!(outbox_relay(&s), Ok(()));
    let before = p.store.get("approvals", "a1").unwrap().unwrap();
    let restarted = approval_store(
        p.clone(),
        Arc::new(wefton_foundation::redact::held_value_registry()),
    );
    assert_eq!(outbox_relay(&restarted), Ok(()));
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap(), before);
    assert_eq!(before.version, 9);
    assert_eq!(a.lock().unwrap().events.len(), 6);
    assert_eq!(a.lock().unwrap().appends, 1);
    assert_eq!(
        outbox_consume(&restarted).unwrap_err().code,
        ErrorCode::ApprovalRequired
    );
}

fn e2_now() -> std::time::SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_700_000_000)
}

fn e2_approved() -> (ApprovalStore, Arc<FakeStatePorts>, Arc<Mutex<AuditState>>) {
    let (s, p, a) = fixture();
    seed(&p, "a1", "P", 0, false, "file_delete");
    (s, p, a)
}

fn e2_revoke(
    s: &ApprovalStore,
    id: &str,
    principal: &str,
    now: std::time::SystemTime,
) -> Result<wefton_policy_rules::approval_rules::ApprovalRecord, WeftonError> {
    wefton_service::approval_store::revoke_approval(s, id, principal, now)
}

fn e2_refused(id: &str, principal: &str, code: ErrorCode, message: &str) -> WeftonError {
    let (s, p, a) = e2_approved();
    let before = p.store.get("approvals", "a1").unwrap().unwrap();
    let error = e2_revoke(&s, id, principal, e2_now()).unwrap_err();
    assert_eq!(error.code, code);
    assert!(error.message == message, "refusal message");
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap(), before);
    assert_eq!(a.lock().unwrap().events.len(), 0);
    error
}

fn e2_field(p: &FakeStatePorts, key: &str) -> Option<JsonValue> {
    p.store
        .get("approvals", "a1")
        .unwrap()
        .unwrap()
        .fields
        .get(key)
        .cloned()
}

fn e2_ok(principal: &str, now: std::time::SystemTime) -> Arc<FakeStatePorts> {
    let (s, p, a) = e2_approved();
    let record = e2_revoke(&s, "a1", principal, now).unwrap();
    assert_eq!(record.id, "a1");
    assert_eq!(record.revoked_by.as_deref(), Some(principal));
    assert_eq!(record.revoked_at, Some(now));
    assert_eq!(e2_field(&p, "decision"), Some(string("REVOKED")));
    assert_eq!(a.lock().unwrap().events.len(), 1);
    p
}

#[test]
fn e2_revoke_id_empty() {
    let error = e2_refused("", "human:A", ErrorCode::NotFound, "approval not found");
    assert_eq!(error.code, ErrorCode::NotFound);
}

#[test]
fn e2_revoke_id_whitespace() {
    let error = e2_refused("  ", "human:A", ErrorCode::NotFound, "approval not found");
    assert_eq!(error.code, ErrorCode::NotFound);
}

#[test]
fn e2_revoke_id_unknown() {
    let error = e2_refused("zz", "human:A", ErrorCode::NotFound, "approval not found");
    assert_eq!(error.code, ErrorCode::NotFound);
}

#[test]
fn e2_revoke_id_punctuation() {
    let error = e2_refused(
        "a1/../x",
        "human:A",
        ErrorCode::NotFound,
        "approval not found",
    );
    assert_eq!(error.code, ErrorCode::NotFound);
}

#[test]
fn e2_revoke_id_unicode() {
    let error = e2_refused("été", "human:A", ErrorCode::NotFound, "approval not found");
    assert_eq!(error.code, ErrorCode::NotFound);
}

#[test]
fn e2_revoke_twice() {
    let (s, p, a) = e2_approved();
    e2_revoke(&s, "a1", "human:A", e2_now()).unwrap();
    let before = p.store.get("approvals", "a1").unwrap().unwrap();
    let error = e2_revoke(&s, "a1", "human:A", e2_now()).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidTransition);
    assert_eq!(
        error.message,
        "only an approved, unconsumed approval can be revoked; this one is REVOKED"
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&string("approval_not_revocable"))
    );
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap(), before);
    assert_eq!(a.lock().unwrap().events.len(), 1);
}

#[test]
fn e2_revoke_consumed() {
    let (s, p, a) = fixture();
    seed(&p, "a1", "P", 0, true, "file_delete");
    let before = p.store.get("approvals", "a1").unwrap().unwrap();
    let error = e2_revoke(&s, "a1", "human:A", e2_now()).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidTransition);
    assert_eq!(
        error.message,
        "only an approved, unconsumed approval can be revoked; this one is APPROVED"
    );
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap(), before);
    assert_eq!(a.lock().unwrap().events.len(), 0);
}

#[test]
fn e2_revoke_control() {
    let p = e2_ok("human:A", e2_now());
    assert_eq!(e2_field(&p, "revokedBy"), Some(string("human:A")));
    assert_eq!(
        e2_field(&p, "revokedAt"),
        Some(string("2023-11-14T22:13:20.000Z"))
    );
}

#[test]
fn e2_revoke_principal_cases() {
    struct Case {
        name: &'static str,
        principal: &'static str,
    }
    let cases: &[Case] = &[
        Case {
            name: "e2_revoke_principal_empty",
            principal: "",
        },
        Case {
            name: "e2_revoke_principal_whitespace_name",
            principal: "human:  ",
        },
        Case {
            name: "e2_revoke_principal_no_prefix",
            principal: "B",
        },
        Case {
            name: "e2_revoke_principal_agent",
            principal: "agent:w1",
        },
    ];
    let expected = wefton_policy_rules::lead::leader_required("approval revoke", Some("P"), None);
    for case in cases {
        let _case_on_panic = CaseOnPanic(case.name);
        let error = e2_refused(
            "a1",
            case.principal,
            ErrorCode::Forbidden,
            &expected.message,
        );
        assert_eq!(error.code, ErrorCode::Forbidden, "case {}", case.name);
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "leader_required".into()
            )),
            "case {}",
            case.name
        );
    }
}

#[test]
fn e2_revoke_principal_unknown_human() {
    let p = e2_ok("human:nobody", e2_now());
    assert_eq!(e2_field(&p, "revokedBy"), Some(string("human:nobody")));
}

#[test]
fn e2_revoke_principal_unicode() {
    let p = e2_ok("human:Zoë", e2_now());
    assert_eq!(e2_field(&p, "revokedBy"), Some(string("human:Zoë")));
}

#[test]
fn e2_revoke_now_epoch() {
    let p = e2_ok("human:A", UNIX_EPOCH);
    assert_eq!(
        e2_field(&p, "revokedAt"),
        Some(string("1970-01-01T00:00:00.000Z"))
    );
}

#[test]
fn e2_revoke_now_before_epoch() {
    let p = e2_ok("human:A", UNIX_EPOCH - Duration::from_secs(1));
    assert_eq!(
        e2_field(&p, "revokedAt"),
        Some(string("1969-12-31T23:59:59.000Z"))
    );
}

fn e3_request(
    project_id: &str,
    actor: &str,
    action: &str,
    scope: Option<&str>,
) -> wefton_service::approval_store::ApprovalRequest {
    wefton_service::approval_store::ApprovalRequest {
        project_id: project_id.into(),
        actor: actor.into(),
        action: action.into(),
        scope: scope.map(str::to_string),
        rationale: "reason".into(),
        now: UNIX_EPOCH + Duration::from_secs(1_700_000_000),
        expires_in_ms: 86_400_000,
    }
}

fn e3_count(p: &FakeStatePorts) -> usize {
    p.store.list("approvals", &|_| true).unwrap().len()
}

fn e3_refused(
    request: &wefton_service::approval_store::ApprovalRequest,
    code: ErrorCode,
    message: &str,
) -> WeftonError {
    let (s, p, a) = fixture();
    let error = wefton_service::approval_store::request_approval(&s, request).unwrap_err();
    assert_eq!(error.code, code);
    assert!(error.message == message, "refusal message");
    assert_eq!(e3_count(&p), 0);
    assert_eq!(a.lock().unwrap().events.len(), 0);
    error
}

fn e3_ok(
    request: &wefton_service::approval_store::ApprovalRequest,
) -> (
    wefton_policy_rules::approval_rules::ApprovalRecord,
    Arc<FakeStatePorts>,
) {
    let (s, p, a) = fixture();
    let record = wefton_service::approval_store::request_approval(&s, request).unwrap();
    assert_eq!(e3_count(&p), 1);
    assert_eq!(a.lock().unwrap().events.len(), 1);
    (record, p)
}

fn e3_stored(p: &FakeStatePorts, id: &str, key: &str) -> Option<JsonValue> {
    p.store
        .get("approvals", id)
        .unwrap()
        .unwrap()
        .fields
        .get(key)
        .cloned()
}

#[test]
fn e3_request_control() {
    let (record, p) = e3_ok(&e3_request(
        "P",
        "human:A",
        "file_delete",
        Some("build/out"),
    ));
    assert_eq!(record.project_id, "P");
    assert!(record.action == "file_delete", "action returned");
    assert!(
        record.scope == Some("build/out".to_string()),
        "scope returned"
    );
    assert!(record.rationale == "reason", "rationale returned");
    assert!(
        record.created_at == UNIX_EPOCH + Duration::from_secs(1_700_000_000),
        "createdAt from now"
    );
    assert!(
        e3_stored(&p, &record.id, "createdAt") == Some(string("2023-11-14T22:13:20.000Z")),
        "createdAt stored"
    );
    {
        let ev = &p.audit.0.lock().unwrap().events[0];
        let JsonValue::Object(ef) = ev else {
            panic!("event object")
        };
        assert_eq!(
            ef.get("action"),
            Some(&JsonValue::String("approval.request".to_string())),
            "audit action"
        );
    }
    assert_eq!(
        e3_stored(&p, &record.id, "requestedBy"),
        Some(string("human:A"))
    );
    assert!(
        e3_stored(&p, &record.id, "action") == Some(string("file_delete")),
        "action stored"
    );
    assert!(
        e3_stored(&p, &record.id, "scope") == Some(string("build/out")),
        "scope stored"
    );
    assert!(
        e3_stored(&p, &record.id, "rationale") == Some(string("reason")),
        "rationale stored"
    );
    assert_eq!(
        e3_stored(&p, &record.id, "decision"),
        Some(string("PENDING"))
    );
}

#[test]
fn e3_request_project_empty() {
    let error = e3_refused(
        &e3_request("", "human:A", "file_delete", None),
        ErrorCode::InvalidInput,
        "projectId must be a non-empty string",
    );
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn e3_request_project_cases() {
    struct Case {
        name: &'static str,
        project: &'static str,
    }
    let cases: &[Case] = &[
        Case {
            name: "e3_request_project_whitespace",
            project: "  ",
        },
        Case {
            name: "e3_request_project_unknown",
            project: "Z",
        },
        Case {
            name: "e3_request_project_punctuation",
            project: "P/../Q",
        },
        Case {
            name: "e3_request_project_unicode",
            project: "Pé",
        },
    ];
    for case in cases {
        let _case_on_panic = CaseOnPanic(case.name);
        let error = e3_refused(
            &e3_request(case.project, "human:A", "file_delete", None),
            ErrorCode::NotFound,
            "project not found",
        );
        assert_eq!(error.code, ErrorCode::NotFound, "case {}", case.name);
    }
}

#[test]
fn e3_request_actor_empty() {
    let error = e3_refused(
        &e3_request("P", "", "file_delete", None),
        ErrorCode::InvalidInput,
        "actor must be a non-empty string",
    );
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn e3_request_actor_whitespace() {
    let (record, p) = e3_ok(&e3_request("P", "  ", "file_delete", None));
    assert_eq!(e3_stored(&p, &record.id, "requestedBy"), Some(string("  ")));
}

#[test]
fn e3_request_actor_agent() {
    let (record, p) = e3_ok(&e3_request("P", "agent:w1", "file_delete", None));
    assert_eq!(
        e3_stored(&p, &record.id, "requestedBy"),
        Some(string("agent:w1"))
    );
}

#[test]
fn e3_request_actor_unicode() {
    let (record, p) = e3_ok(&e3_request("P", "human:Zoë", "file_delete", None));
    assert_eq!(
        e3_stored(&p, &record.id, "requestedBy"),
        Some(string("human:Zoë"))
    );
}

#[test]
fn e3_request_action_empty() {
    let error = e3_refused(
        &e3_request("P", "human:A", "", None),
        ErrorCode::InvalidInput,
        "action must be a non-empty string",
    );
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn e3_request_action_whitespace() {
    let error = e3_refused(
        &e3_request("P", "human:A", "   ", None),
        ErrorCode::InvalidInput,
        "action must be a non-empty string",
    );
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn e3_request_action_normalized() {
    let (record, p) = e3_ok(&e3_request("P", "human:A", "  File_Delete ", None));
    assert_eq!(record.action, "file_delete");
    assert_eq!(
        e3_stored(&p, &record.id, "action"),
        Some(string("file_delete"))
    );
}

#[test]
fn e3_request_action_unknown() {
    let (record, p) = e3_ok(&e3_request("P", "human:A", "zzz", None));
    assert_eq!(record.action, "zzz");
    assert!(matches!(
        e3_stored(&p, &record.id, "requiresHuman"),
        Some(JsonValue::Bool(false))
    ));
}

#[test]
fn e3_request_action_unicode() {
    let (record, _p) = e3_ok(&e3_request("P", "human:A", "Écrire", None));
    assert_eq!(record.action, "écrire");
}

#[test]
fn e3_request_scope_absent() {
    let (record, p) = e3_ok(&e3_request("P", "human:A", "file_delete", None));
    assert_eq!(record.scope, None);
    assert!(matches!(
        e3_stored(&p, &record.id, "scope"),
        Some(JsonValue::Null)
    ));
}

#[test]
fn e3_request_scope_empty() {
    let (record, p) = e3_ok(&e3_request("P", "human:A", "file_delete", Some("")));
    assert_eq!(record.scope.as_deref(), Some(""));
    assert_eq!(e3_stored(&p, &record.id, "scope"), Some(string("")));
}

#[test]
fn e3_request_scope_unicode() {
    let (record, _p) = e3_ok(&e3_request(
        "P",
        "human:A",
        "file_delete",
        Some("répertoire/été"),
    ));
    assert_eq!(record.scope.as_deref(), Some("répertoire/été"));
}
