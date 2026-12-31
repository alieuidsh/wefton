use crate::harness::CaseOnPanic;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
type Pause = Arc<(Mutex<(bool, bool)>, Condvar)>;
use std::time::SystemTime;
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_policy_rules::approval_rules::ApprovalStatus as Decision;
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

type LockSet = Arc<(Mutex<(std::collections::BTreeSet<PathBuf>, usize)>, Condvar)>;

#[derive(Default)]
struct NoStore(
    Mutex<BTreeMap<String, BTreeMap<String, StoredRecord>>>,
    Mutex<Vec<(String, String)>>,
    Mutex<Vec<String>>,
    LockSet,
);
struct Lock(LockSet, PathBuf);
impl Drop for Lock {
    fn drop(&mut self) {
        let (held, wake) = &*self.0;
        held.lock().unwrap().0.remove(&self.1);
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
    fn commit_audited_at_head(
        &self,
        _changes: &[wefton_state_ports::store::AuditedChange],
        _obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        if self
            .2
            .lock()
            .unwrap()
            .iter()
            .any(|v| v == "chain-contention")
        {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "ledger-chain/ contention".into(),
                details: BTreeMap::new(),
            });
        }
        Err(error(ErrorCode::Unsupported))
    }
    fn get(&self, c: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        let mut gone = self.2.lock().unwrap();
        if let Some(index) = gone.iter().position(|x| *x == format!("?{id}")) {
            gone.remove(index);
            return Ok(None);
        }
        drop(gone);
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
        if let Some(index) = conflicts.iter().position(|x| *x == format!("!{id}")) {
            conflicts.remove(index);
            return Err(error(ErrorCode::NotFound));
        }
        if let Some(index) = conflicts.iter().position(|x| *x == format!("#{id}")) {
            conflicts.remove(index);
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "fake port private-example-value".to_string(),
                details: BTreeMap::from([(
                    "inner".to_string(),
                    JsonValue::Object(BTreeMap::from([(
                        "value".to_string(),
                        string("private-example-value"),
                    )])),
                )]),
            });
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
        while paths.0.contains(path) {
            paths.1 += 1;
            paths = wake.wait(paths).unwrap();
            paths.1 -= 1;
        }
        paths.0.insert(path.to_path_buf());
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
fn t0() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_700_000_000)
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

#[test]
fn restore_actor_cases() {
    struct Case {
        name: &'static str,
        actor: &'static str,
    }
    let cases: &[Case] = &[
        Case {
            name: "restore_actor_valid",
            actor: "human:A",
        },
        Case {
            name: "restore_actor_whitespace",
            actor: " ",
        },
        Case {
            name: "restore_actor_unknown",
            actor: "unknown",
        },
        Case {
            name: "restore_actor_punctuation",
            actor: "!@#",
        },
        Case {
            name: "restore_actor_unicode",
            actor: "é項",
        },
    ];
    for case in cases {
        let _case_on_panic = CaseOnPanic(case.name);
        let (s, p, a) = fixture();
        seed(&p, "a1", "P", 0, true, "file_delete");
        let actor = case.actor;
        let result = restore_approval(&s, "P", "a1", actor, t0())
            .unwrap()
            .unwrap();
        assert_eq!(
            (result.id.as_str(), result.consumed_at),
            ("a1", None),
            "case {}",
            case.name
        );
        let stored = p.store.get("approvals", "a1").unwrap().unwrap();
        assert_eq!(stored.fields.get("consumedAt"), None, "case {}", case.name);
        let audit = a.lock().unwrap();
        assert_eq!(audit.events.len(), 1, "case {}", case.name);
        let JsonValue::Object(event) = &audit.events[0] else {
            panic!("event object")
        };
        assert_eq!(
            event.get("actor"),
            Some(&string(actor)),
            "case {}",
            case.name
        );
    }
}

#[test]
fn restore_actor_long() {
    let (s, p, a) = fixture();
    seed(&p, "a1", "P", 0, true, "file_delete");
    let actor = &"x".repeat(4096);
    let result = restore_approval(&s, "P", "a1", actor, t0())
        .unwrap()
        .unwrap();
    assert_eq!((result.id.as_str(), result.consumed_at), ("a1", None));
    let stored = p.store.get("approvals", "a1").unwrap().unwrap();
    assert_eq!(stored.fields.get("consumedAt"), None);
    let audit = a.lock().unwrap();
    assert_eq!(audit.events.len(), 1);
    let JsonValue::Object(event) = &audit.events[0] else {
        panic!("event object")
    };
    assert_eq!(event.get("actor"), Some(&string(actor)));
}

#[test]
fn restore_actor_empty() {
    let (s, p, a) = fixture();
    seed(&p, "a1", "P", 0, true, "file_delete");
    let before = p.store.get("approvals", "a1").unwrap().unwrap();
    let error = restore_approval(&s, "P", "a1", "", t0()).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "actor must be a non-empty string");
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap(), before);
    assert_eq!(a.lock().unwrap().events.len(), 0);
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

fn assert_outbox_event(event: &JsonValue) {
    let JsonValue::Object(fields) = event else {
        panic!("expected object");
    };
    assert_eq!(fields.get("actor"), Some(&string("human:A")));
    assert_eq!(fields.get("action"), Some(&string("approval.consume")));
    assert_eq!(fields.get("scope"), Some(&string("project:p1")));
    assert!(matches!(fields.get("correlationId"), Some(JsonValue::Null)));
    let JsonValue::Object(data) = fields.get("data").expect("data field") else {
        panic!("expected data object");
    };
    assert_eq!(data.get("projectId"), Some(&string("p1")));
    assert_eq!(data.get("approvalId"), Some(&string("a1")));
    assert_eq!(data.get("action"), Some(&string("write")));
    assert!(matches!(data.get("scope"), Some(JsonValue::Null)));

    assert_eq!(
        data.get("outboxKey"),
        Some(&string("approval.consume/6131/8"))
    );
    let keys: std::collections::BTreeSet<_> = fields.keys().cloned().collect();
    let expected_keys: std::collections::BTreeSet<_> = [
        "actor".to_string(),
        "action".to_string(),
        "scope".to_string(),
        "correlationId".to_string(),
        "data".to_string(),
    ]
    .into_iter()
    .collect();
    assert_eq!(keys, expected_keys, "object has extra keys");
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

#[test]
fn consume_reports_chain_contention_and_succeeds_on_retry() {
    let (s, ports, audit) = outbox_fixture(false);
    let before = ports.store.get("approvals", "a1").unwrap().unwrap();
    ports
        .store
        .2
        .lock()
        .unwrap()
        .push("chain-contention".into());
    let refusal = outbox_consume(&s).unwrap_err();
    assert_eq!(refusal.code, ErrorCode::Conflict);
    assert_eq!(
        refusal.details.get("reason"),
        Some(&string("ledger_chain_contended"))
    );
    assert_eq!(ports.store.get("approvals", "a1").unwrap().unwrap(), before);
    assert_eq!(audit.lock().unwrap().events.len(), 5);
    ports
        .store
        .2
        .lock()
        .unwrap()
        .retain(|v| v != "chain-contention");
    assert_eq!(outbox_consume(&s).unwrap().id, "a1");
    assert_eq!(audit.lock().unwrap().events.len(), 6);
    assert!(
        outbox_consume(&s).is_err(),
        "approval is consumed only once"
    );
}

#[test]
fn outbox_case1_fail_before_update() {
    let (s, p, a) = outbox_fixture(false);
    let before = p.store.get("approvals", "a1").unwrap().unwrap();
    a.lock().unwrap().fail_tail = true;
    let mut calls = 0;
    let first = outbox_consume(&s);
    if first.is_ok() {
        calls += 1;
    }
    assert_eq!(first.unwrap_err().code, ErrorCode::IoError);
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap(), before);
    assert_eq!(a.lock().unwrap().events.len(), 5);
    assert_eq!(calls, 0);
    assert_eq!(outbox_consume(&s).unwrap().id, "a1");
    calls += 1;
    let row = p.store.get("approvals", "a1").unwrap().unwrap();
    assert_eq!(row.version, 9);
    assert_eq!(
        row.fields.get("consumedAt"),
        Some(&string("2026-01-02T03:04:05.000Z"))
    );
    assert!(matches!(
        row.fields.get("pending_audit"),
        Some(JsonValue::Null)
    ));
    let audit = a.lock().unwrap();
    assert_eq!(audit.events.len(), 6);
    assert_outbox_event(&audit.events[5]);
    assert_eq!(audit_record(5, &audit.events[5]).seq, 6);
    assert_eq!(calls, 1);
}

#[test]
fn outbox_case4_concurrent_relays_exclusive() {
    let (s, p, a) = outbox_fixture(true);
    let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
    a.lock().unwrap().pause = Some(gate.clone());
    let first_store = s.clone();
    let first = std::thread::spawn(move || outbox_relay(&first_store));
    let (mutex, wake) = &*gate;
    let mut state = mutex.lock().unwrap();
    while !state.0 {
        state = wake.wait(state).unwrap();
    }
    drop(state);
    let (started, ready) = std::sync::mpsc::channel();
    let second_store = s.clone();
    let second = std::thread::spawn(move || {
        started.send(()).unwrap();
        outbox_relay(&second_store)
    });
    ready.recv().unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let (held, _) = &*p.store.3;
        if held.lock().unwrap().1 >= 1 {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "second relay never blocked on the audit lock"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(a.lock().unwrap().scans, 1);
    assert_eq!(a.lock().unwrap().events.len(), 5);
    let mut state = mutex.lock().unwrap();
    state.1 = true;
    wake.notify_all();
    drop(state);
    assert_eq!(first.join().unwrap(), Ok(()));
    assert_eq!(second.join().unwrap(), Ok(()));
    let row = p.store.get("approvals", "a1").unwrap().unwrap();
    assert_eq!(row.version, 9);
    assert!(matches!(
        row.fields.get("pending_audit"),
        Some(JsonValue::Null)
    ));
    assert_outbox_event(&a.lock().unwrap().events[5]);
    assert_eq!(a.lock().unwrap().events.len(), 6);
    let (s, p, a) = outbox_fixture(true);
    let lock = p
        .store
        .acquire_file_lock(
            Path::new("locks/approval-audit-6131.lock"),
            &LockOptions {
                timeout: Duration::from_secs(30),
                stale_after: Duration::from_secs(10),
            },
        )
        .unwrap();
    drop(lock);
    assert_eq!(outbox_relay(&s), Ok(()));
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap().version, 9);
    assert_eq!(a.lock().unwrap().events.len(), 6);
}

#[test]
fn outbox_case5_ambiguous_append() {
    let (s, p, a) = outbox_fixture(true);
    a.lock().unwrap().ambiguous = true;
    assert_eq!(outbox_relay(&s).unwrap_err().code, ErrorCode::IoError);
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap().version, 8);
    assert_eq!(a.lock().unwrap().events.len(), 6);
    assert_outbox_event(&a.lock().unwrap().events[5]);
    assert_eq!(outbox_relay(&s), Ok(()));
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap().version, 9);
    assert_eq!(a.lock().unwrap().events.len(), 6);
    assert_eq!(a.lock().unwrap().appends, 1);
    assert_eq!(
        outbox_consume(&s).unwrap_err().code,
        ErrorCode::ApprovalRequired
    );
}

#[test]
fn outbox_case5_read_since() {
    let (s, p, a) = outbox_fixture(true);
    a.lock().unwrap().fail_since = true;
    let err = outbox_consume(&s).unwrap_err();
    assert_eq!(err.code, ErrorCode::ApprovalRequired);
    assert_eq!(
        err.details.get("reason"),
        Some(&string("approval_audit_pending"))
    );
    assert_eq!(err.details.get("action"), Some(&string("write")));
    assert!(matches!(err.details.get("scope"), Some(JsonValue::Null)));
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap().version, 8);
    assert_eq!(a.lock().unwrap().events.len(), 5);
    a.lock().unwrap().fail_since = false;
    assert_eq!(outbox_relay(&s), Ok(()));
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap().version, 9);
    assert_outbox_event(&a.lock().unwrap().events[5]);
    assert_eq!(
        outbox_consume(&s).unwrap_err().code,
        ErrorCode::ApprovalRequired
    );
}

#[test]
fn outbox_case5_clear_conflict() {
    let (s, p, a) = outbox_fixture(true);
    p.store.2.lock().unwrap().push("a1".into());
    assert_eq!(outbox_relay(&s), Ok(()));
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap().version, 9);
    assert_eq!(a.lock().unwrap().scans, 2);
    assert_eq!(a.lock().unwrap().appends, 1);
    assert_outbox_event(&a.lock().unwrap().events[5]);
    assert_eq!(
        outbox_consume(&s).unwrap_err().code,
        ErrorCode::ApprovalRequired
    );
}

#[test]
fn outbox_case5_unavailable_history_and_unconsumed() {
    let (s, p, a) = outbox_fixture(true);
    a.lock().unwrap().events.push(outbox_event());
    a.lock().unwrap().incomplete = true;
    assert_eq!(
        outbox_relay(&s).unwrap_err().code,
        ErrorCode::IntegrityFailure
    );
    assert_eq!(a.lock().unwrap().appends, 0);
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap().version, 8);
    {
        let mut db = p.store.0.lock().unwrap();
        db.get_mut("approvals")
            .unwrap()
            .get_mut("a1")
            .unwrap()
            .fields
            .insert("consumedAt".into(), JsonValue::Null);
    }
    let err = outbox_consume(&s).unwrap_err();
    assert_eq!(err.code, ErrorCode::ApprovalRequired);
    assert_eq!(
        err.details.get("reason"),
        Some(&string("approval_audit_pending"))
    );
    assert_eq!(a.lock().unwrap().events.len(), 6);
    a.lock().unwrap().incomplete = false;
    assert_eq!(outbox_relay(&s), Ok(()));
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap().version, 9);
    assert_eq!(a.lock().unwrap().appends, 0);
}

fn pending_fixture() -> (ApprovalStore, Arc<FakeStatePorts>, Arc<Mutex<AuditState>>) {
    let (s, p, a) = fixture();
    seed(&p, "a1", "P", 0, false, "file_delete");
    p.store
        .update("approvals", "a1", None, &mut |r| {
            r.fields.insert("decision".into(), string("PENDING"));
            Ok(None)
        })
        .unwrap();
    (s, p, a)
}

fn decide(
    s: &ApprovalStore,
) -> Result<wefton_policy_rules::approval_rules::ApprovalRecord, WeftonError> {
    wefton_service::approval_store::decide_approval(
        s,
        "a1",
        "human:A",
        wefton_policy_rules::approval_rules::ApprovalStatus::Approved,
        t0(),
    )
}

fn usable(s: &ApprovalStore) -> usize {
    let records = wefton_service::approval_store::list_approvals(s, "P").unwrap();
    let request = wefton_policy_rules::approval_rules::ApprovalGateRequest {
        project_id: "P".into(),
        action: "file_delete".into(),
        scope: Some("build/out".into()),
        actor: "human:A".into(),
        session_id: None,
        session_generation: None,
        now: t0(),
    };
    wefton_policy_rules::approval_rules::usable_approvals(&records, &request).len()
}

fn assert_decide_events(events: &[JsonValue], outcomes: &[Option<&str>]) {
    assert_eq!(events.len(), outcomes.len());
    for (event, outcome) in events.iter().zip(outcomes) {
        let JsonValue::Object(fields) = event else {
            panic!("expected object");
        };
        assert_eq!(fields.get("actor"), Some(&string("human:A")));
        assert_eq!(fields.get("action"), Some(&string("approval.decide")));
        assert_eq!(fields.get("scope"), Some(&string("project:P")));
        let Some(JsonValue::Object(data)) = fields.get("data") else {
            panic!("expected data object");
        };
        assert_eq!(data.get("approvalId"), Some(&string("a1")));
        assert_eq!(data.get("action"), Some(&string("file_delete")));
        assert_eq!(data.get("decision"), Some(&string("APPROVED")));
        match outcome {
            None => assert!(!data.contains_key("outcome")),
            Some(o) => {
                assert_eq!(data.get("outcome"), Some(&string(o)));
                assert_eq!(data.get("reason"), Some(&string("CONFLICT")));
            }
        }
    }
}

fn decision_of(p: &FakeStatePorts) -> Option<JsonValue> {
    p.store
        .get("approvals", "a1")
        .unwrap()
        .unwrap()
        .fields
        .get("decision")
        .cloned()
}

#[test]
fn decide_audit_control() {
    let (s, p, a) = pending_fixture();
    assert_eq!(decide(&s).unwrap().id, "a1");
    assert_eq!(usable(&s), 1);
    assert_eq!(decision_of(&p), Some(string("APPROVED")));
    assert_decide_events(&a.lock().unwrap().events, &[None]);
}

#[test]
fn decide_audit_failure_never_authorizes() {
    let (s, p, a) = pending_fixture();
    let before = p.store.get("approvals", "a1").unwrap().unwrap();
    a.lock().unwrap().fail_next = true;
    assert_eq!(decide(&s).unwrap_err().code, ErrorCode::IoError);
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap(), before);
    assert_eq!(usable(&s), 0);
    assert_eq!(a.lock().unwrap().events.len(), 0);
}

#[test]
fn decide_state_failure_audits_grant_failed() {
    let (s, p, a) = pending_fixture();
    let before = p.store.get("approvals", "a1").unwrap().unwrap();
    p.store.2.lock().unwrap().push("a1".into());
    assert_eq!(decide(&s).unwrap_err().code, ErrorCode::Conflict);
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap(), before);
    assert_eq!(usable(&s), 0);
    assert_decide_events(&a.lock().unwrap().events, &[None, Some("grant_failed")]);
}

#[test]
fn decide_compensation_failure_control() {
    let (s, p, a) = pending_fixture();
    a.lock().unwrap().fail_on_append = Some(2);
    assert_eq!(decide(&s).unwrap().id, "a1");
    assert_eq!(usable(&s), 1);
    assert_eq!(decision_of(&p), Some(string("APPROVED")));
    assert_decide_events(&a.lock().unwrap().events, &[None]);
}

#[test]
fn decide_state_and_compensation_failure_stays_unusable() {
    let (s, p, a) = pending_fixture();
    let before = p.store.get("approvals", "a1").unwrap().unwrap();
    p.store.2.lock().unwrap().push("a1".into());
    a.lock().unwrap().fail_on_append = Some(2);
    assert_eq!(decide(&s).unwrap_err().code, ErrorCode::Conflict);
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap(), before);
    assert_eq!(usable(&s), 0);
    assert_decide_events(&a.lock().unwrap().events, &[None]);
}

fn decide_as(
    s: &ApprovalStore,
    id: &str,
    principal: &str,
    decision: Decision,
    now: std::time::SystemTime,
) -> Result<wefton_policy_rules::approval_rules::ApprovalRecord, WeftonError> {
    wefton_service::approval_store::decide_approval(s, id, principal, decision, now)
}

fn assert_decide_refused(
    id: &str,
    principal: &str,
    decision: Decision,
    code: ErrorCode,
    message: &str,
) -> WeftonError {
    let (s, p, a) = pending_fixture();
    let before = p.store.get("approvals", "a1").unwrap().unwrap();
    let error = decide_as(&s, id, principal, decision, t0()).unwrap_err();
    assert_eq!(error.code, code);
    assert!(error.message == message, "refusal message");
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap(), before);
    assert_eq!(a.lock().unwrap().events.len(), 0);
    error
}

fn stored_field(p: &FakeStatePorts, key: &str) -> Option<JsonValue> {
    p.store
        .get("approvals", "a1")
        .unwrap()
        .unwrap()
        .fields
        .get(key)
        .cloned()
}

fn decided_ok(
    principal: &str,
    decision: Decision,
    now: std::time::SystemTime,
) -> (Arc<FakeStatePorts>, Arc<Mutex<AuditState>>) {
    let (s, p, a) = pending_fixture();
    let record = decide_as(&s, "a1", principal, decision, now).unwrap();
    assert_eq!(record.id, "a1");
    assert_eq!(record.decided_by.as_deref(), Some(principal));
    assert_eq!(record.decided_at, Some(now));
    assert_eq!(a.lock().unwrap().events.len(), 1);
    (p, a)
}

#[test]
fn e1_decide_id_cases() {
    struct Case {
        name: &'static str,
        id: &'static str,
    }
    let cases: &[Case] = &[
        Case {
            name: "e1_decide_id_empty",
            id: "",
        },
        Case {
            name: "e1_decide_id_whitespace",
            id: "  ",
        },
        Case {
            name: "e1_decide_id_unknown",
            id: "zz",
        },
        Case {
            name: "e1_decide_id_punctuation",
            id: "a1/../x",
        },
        Case {
            name: "e1_decide_id_unicode",
            id: "été",
        },
    ];
    for case in cases {
        let _case_on_panic = CaseOnPanic(case.name);
        let error = assert_decide_refused(
            case.id,
            "human:A",
            Decision::Approved,
            ErrorCode::NotFound,
            "approval not found",
        );
        assert_eq!(error.code, ErrorCode::NotFound, "case {}", case.name);
    }
}

#[test]
fn e1_decide_twice() {
    let (s, p, a) = pending_fixture();
    decide_as(&s, "a1", "human:A", Decision::Approved, t0()).unwrap();
    let before = p.store.get("approvals", "a1").unwrap().unwrap();
    let error = decide_as(&s, "a1", "human:A", Decision::Approved, t0()).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidTransition);
    assert_eq!(error.message, "approval already APPROVED");
    assert_eq!(p.store.get("approvals", "a1").unwrap().unwrap(), before);
    assert_eq!(a.lock().unwrap().events.len(), 1);
}

#[test]
fn e1_decide_principal_cases() {
    struct Case {
        name: &'static str,
        principal: &'static str,
    }
    let cases: &[Case] = &[
        Case {
            name: "e1_decide_principal_empty",
            principal: "",
        },
        Case {
            name: "e1_decide_principal_whitespace_name",
            principal: "human:  ",
        },
        Case {
            name: "e1_decide_principal_no_prefix",
            principal: "B",
        },
        Case {
            name: "e1_decide_principal_agent",
            principal: "agent:w1",
        },
    ];
    let expected = wefton_policy_rules::lead::leader_required("approval decide", Some("P"), None);
    for case in cases {
        let _case_on_panic = CaseOnPanic(case.name);
        let error = assert_decide_refused(
            "a1",
            case.principal,
            Decision::Approved,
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
fn e1_decide_principal_unknown_human() {
    let (p, _a) = decided_ok("human:nobody", Decision::Approved, t0());
    assert_eq!(stored_field(&p, "decidedBy"), Some(string("human:nobody")));
    assert_eq!(stored_field(&p, "decision"), Some(string("APPROVED")));
}

#[test]
fn e1_decide_principal_unicode() {
    let (p, _a) = decided_ok("human:Zoë", Decision::Approved, t0());
    assert_eq!(stored_field(&p, "decidedBy"), Some(string("human:Zoë")));
}

#[test]
fn e1_decide_denied() {
    let (p, _a) = decided_ok("human:A", Decision::Denied, t0());
    assert_eq!(stored_field(&p, "decision"), Some(string("DENIED")));
}

#[test]
fn e1_decide_decision_pending() {
    let error = assert_decide_refused(
        "a1",
        "human:A",
        Decision::Pending,
        ErrorCode::InvalidInput,
        "decision must be APPROVED or DENIED",
    );
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn e1_decide_decision_expired() {
    let error = assert_decide_refused(
        "a1",
        "human:A",
        Decision::Expired,
        ErrorCode::InvalidInput,
        "decision must be APPROVED or DENIED",
    );
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn e1_decide_decision_revoked() {
    let error = assert_decide_refused(
        "a1",
        "human:A",
        Decision::Revoked,
        ErrorCode::InvalidInput,
        "decision must be APPROVED or DENIED",
    );
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn e1_decide_now_epoch() {
    let (p, _a) = decided_ok("human:A", Decision::Approved, UNIX_EPOCH);
    assert_eq!(
        stored_field(&p, "decidedAt"),
        Some(string("1970-01-01T00:00:00.000Z"))
    );
}

#[test]
fn e1_decide_now_before_epoch() {
    let (p, _a) = decided_ok(
        "human:A",
        Decision::Approved,
        UNIX_EPOCH - Duration::from_secs(1),
    );
    assert_eq!(
        stored_field(&p, "decidedAt"),
        Some(string("1969-12-31T23:59:59.000Z"))
    );
}

#[test]
fn e1_decide_now_one_ms_before_expiry() {
    let now = t0() + Duration::from_secs(86_400) - Duration::from_millis(1);
    let (p, _a) = decided_ok("human:A", Decision::Approved, now);
    assert_eq!(stored_field(&p, "decision"), Some(string("APPROVED")));
    assert_eq!(
        stored_field(&p, "decidedAt"),
        Some(string("2023-11-15T22:13:19.999Z"))
    );
}

#[test]
fn e1_decide_now_at_expiry() {
    let now = t0() + Duration::from_secs(86_400);
    let (p, _a) = decided_ok("human:A", Decision::Approved, now);
    assert_eq!(stored_field(&p, "decision"), Some(string("APPROVED")));
    assert_eq!(
        stored_field(&p, "decidedAt"),
        Some(string("2023-11-15T22:13:20.000Z"))
    );
}

#[test]
fn e1_decide_now_one_ms_after_expiry() {
    let (s, p, a) = pending_fixture();
    let now = t0() + Duration::from_secs(86_400) + Duration::from_millis(1);
    let error = decide_as(&s, "a1", "human:A", Decision::Approved, now).unwrap_err();
    assert_eq!(error.code, ErrorCode::ApprovalRequired);
    assert_eq!(error.message, "approval expired; request a new one");
    assert_eq!(stored_field(&p, "decision"), Some(string("EXPIRED")));
    assert_eq!(a.lock().unwrap().events.len(), 1);
}

fn p3_consume(
    s: &ApprovalStore,
) -> Result<wefton_policy_rules::approval_rules::ApprovalRecord, WeftonError> {
    let request = wefton_policy_rules::approval_rules::ApprovalGateRequest {
        project_id: "P".into(),
        action: "file_delete".into(),
        scope: Some("build/out".into()),
        actor: "human:A".into(),
        session_id: None,
        session_generation: None,
        now: t0(),
    };
    wefton_service::approval_store::consume_approval(s, &request, None, Some(&|_| true))
}

#[test]
fn consume_skips_disappeared_candidate() {
    let (s, p, _a) = fixture();
    seed(&p, "a1", "P", 0, false, "file_delete");
    seed(&p, "a2", "P", 1, false, "file_delete");
    p.store.2.lock().unwrap().push("?a1".into());
    assert_eq!(p3_consume(&s).unwrap().id, "a2");
    assert!(p.store.2.lock().unwrap().is_empty(), "a1 was reread");
    assert!(matches!(
        stored_field(&p, "consumedAt"),
        None | Some(JsonValue::Null)
    ));
}

#[test]
fn consume_disappeared_only_candidate_requires_approval() {
    let (s, p, _a) = fixture();
    seed(&p, "a1", "P", 0, false, "file_delete");
    p.store.2.lock().unwrap().push("?a1".into());
    let err = p3_consume(&s).unwrap_err();
    assert_eq!(err.code, ErrorCode::ApprovalRequired);
    assert_eq!(err.details.get("action"), Some(&string("file_delete")));
    assert_eq!(err.details.get("scope"), Some(&string("build/out")));
}

#[test]
fn restore_conflict_returns_none() {
    let (s, p, _a) = fixture();
    seed(&p, "a1", "P", 0, true, "file_delete");
    p.store.2.lock().unwrap().push("a1".into());
    assert!(matches!(
        restore_approval(&s, "P", "a1", "human:A", t0()),
        Ok(None)
    ));
    assert_eq!(
        stored_field(&p, "consumedAt"),
        Some(string("2023-11-14T22:13:25.000Z"))
    );
}

#[test]
fn restore_disappeared_returns_none() {
    let (s, p, _a) = fixture();
    seed(&p, "a1", "P", 0, true, "file_delete");
    p.store.2.lock().unwrap().push("!a1".into());
    assert!(matches!(
        restore_approval(&s, "P", "a1", "human:A", t0()),
        Ok(None)
    ));
    assert_eq!(
        stored_field(&p, "consumedAt"),
        Some(string("2023-11-14T22:13:25.000Z"))
    );
}

#[test]
fn list_pending_approval_recovers_or_refuses() {
    let (s, p, a) = outbox_fixture(true);
    {
        let mut db = p.store.0.lock().unwrap();
        db.get_mut("approvals")
            .unwrap()
            .get_mut("a1")
            .unwrap()
            .fields
            .insert("consumedAt".into(), JsonValue::Null);
    }
    a.lock().unwrap().fail_since = true;
    let err = wefton_service::approval_store::list_approvals(&s, "p1").unwrap_err();
    assert_eq!(err.code, ErrorCode::ApprovalRequired);
    assert_eq!(
        err.details.get("reason"),
        Some(&string("approval_audit_pending"))
    );
    assert!(matches!(
        stored_field(&p, "pending_audit"),
        Some(JsonValue::Object(_))
    ));
    a.lock().unwrap().fail_since = false;
    let records = wefton_service::approval_store::list_approvals(&s, "p1").unwrap();
    assert!(
        records.len() == 1 && records[0].id == "a1",
        "exactly the pending approval a1 is listed"
    );
    assert!(matches!(
        stored_field(&p, "pending_audit"),
        None | Some(JsonValue::Null)
    ));
}

#[test]
fn save_update_error_masks_held_values() {
    let (_, p, _a) = pending_fixture();
    let mut held = wefton_foundation::redact::held_value_registry();
    wefton_foundation::redact::register_held_value(&mut held, "private-example-value");
    let s = approval_store(p.clone(), Arc::new(held));
    p.store.2.lock().unwrap().push("#a1".into());
    let err = decide(&s).unwrap_err();
    assert_eq!(err.code, ErrorCode::Conflict);
    assert!(err.message.starts_with("fake port"), "message kept");
    assert!(
        !err.message.contains("private-example-value"),
        "message masked"
    );
    assert!(
        !format!("{:?}", err.details).contains("private-example-value"),
        "details masked"
    );
    assert!(err.details.contains_key("inner"), "details kept");
}
