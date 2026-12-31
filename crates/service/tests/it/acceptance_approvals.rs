use crate::harness::CaseOnPanic;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::SystemTime;
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_policy_rules::approval_rules::ApprovalStatus;
use wefton_service::approval_store::{
    ApprovalRequest, ApprovalStore, GatedActionRequest, approval_store, consume_approval,
    decide_approval, list_approvals, perform_gated_action, request_approval, restore_approval,
    revoke_approval,
};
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
    Mutex<bool>,
    Mutex<Vec<bool>>,
    Mutex<Vec<PathBuf>>,
    Mutex<Option<WeftonError>>,
    Mutex<Option<PathBuf>>,
);
struct Lock(
    Arc<(Mutex<std::collections::BTreeSet<PathBuf>>, Condvar)>,
    PathBuf,
    bool,
);
impl Drop for Lock {
    fn drop(&mut self) {
        let (m, c) = &*self.0;
        m.lock().unwrap().remove(&self.1);
        c.notify_all();
    }
}
impl AdvisoryLock for Lock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        if self.2 {
            let mut error = error(ErrorCode::IoError);
            error
                .details
                .insert("reason".into(), string("lock_test_release"));
            return Err(error);
        }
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
        if c == "approvals" {
            let held = self
                .3
                .0
                .lock()
                .unwrap()
                .contains(Path::new("locks/effect-authorization.lock"));
            self.5.lock().unwrap().push(held);
        }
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
    fn delete(
        &self,
        c: &str,
        id: &str,
        version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        let mut db = self.0.lock().unwrap();
        let Some(row) = db.get(c).and_then(|m| m.get(id)) else {
            return Err(error(ErrorCode::NotFound));
        };
        if version.is_some_and(|v| v != row.version) {
            return Err(error(ErrorCode::Conflict));
        }
        if let Some(m) = db.get_mut(c) {
            m.remove(id);
        }
        self.1
            .lock()
            .unwrap()
            .retain(|(cc, i)| !(cc == c && i == id));
        Ok(DurableCommit { value: true })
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
        if let Some(error) = self.7.lock().unwrap().clone() {
            return Err(error);
        }
        let (m, c) = &*self.3;
        let mut held = m.lock().unwrap();
        while held.contains(path) {
            held = c.wait(held).unwrap();
        }
        held.insert(path.to_path_buf());
        self.6.lock().unwrap().push(path.to_path_buf());
        Ok(Box::new(Lock(
            self.3.clone(),
            path.to_path_buf(),
            *self.4.lock().unwrap() || self.8.lock().unwrap().as_deref() == Some(path),
        )))
    }
}

#[derive(Default)]
struct AuditState {
    appends: usize,
    events: Vec<JsonValue>,
    fail_next: bool,
}
fn audit_record(i: usize, event: &JsonValue) -> AuditRecord {
    let JsonValue::Object(fields) = event else {
        panic!("invalid fake event")
    };
    let string = |key: &str| match fields.get(key) {
        Some(JsonValue::String(v)) => v.clone(),
        _ => String::new(),
    };
    AuditRecord {
        seq: i as u64 + 1,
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
    }
}
struct FakeAudit(Arc<Mutex<AuditState>>);
impl AuditPort for FakeAudit {
    fn read_tail(
        &self,
        limit: usize,
        _: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        let state = self.0.lock().unwrap();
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
        let state = self.0.lock().unwrap();
        Ok(state
            .events
            .iter()
            .enumerate()
            .filter(|(i, _)| *i as u64 + 1 > after)
            .map(|(i, e)| audit_record(i, e))
            .collect())
    }
    fn append(
        &self,
        event: &SanitizedAuditEvent,
        _: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        let mut state = self.0.lock().unwrap();
        state.appends += 1;
        if std::mem::take(&mut state.fail_next) {
            return Err(error(ErrorCode::IoError));
        }
        let event = sanitized_audit_event_value(event).clone();
        state.events.push(event.clone());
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
fn ids(store: &ApprovalStore, project: &str) -> Vec<String> {
    list_approvals(store, project)
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect()
}
fn restore(
    store: &ApprovalStore,
    project: &str,
    id: &str,
) -> Option<wefton_policy_rules::approval_rules::ApprovalRecord> {
    restore_approval(
        store,
        project,
        id,
        "human:A",
        t0() + Duration::from_secs(3600),
    )
    .unwrap()
}
#[test]
fn s_request_default_expiry_is_86400000_ms() {
    assert_eq!(
        wefton_service::approval_store::default_approval_expiry_ms(),
        86_400_000
    );
}
#[test]
fn s_list_sorted_by_created_at() {
    let (s, p, _) = fixture();
    seed(&p, "a3", "P", 2, false, "file_delete");
    seed(&p, "a1", "P", 0, false, "file_delete");
    seed(&p, "a2", "P", 1, false, "file_delete");
    assert_eq!(ids(&s, "P"), vec!["a1", "a2", "a3"]);
}
#[test]
fn s_list_only_requested_project() {
    let (s, p, _) = fixture();
    seed(&p, "a1", "P", 0, false, "file_delete");
    seed(&p, "a2", "P", 1, false, "file_delete");
    seed(&p, "b1", "Q", 0, false, "file_delete");
    assert_eq!(
        ids(&s, "P")
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>(),
        ["a1".to_string(), "a2".to_string()].into_iter().collect()
    );
    assert_eq!(ids(&s, "Q"), vec!["b1"]);
}
#[test]
fn s_restore_consumed_clears_consumed_at() {
    let (s, p, _) = fixture();
    seed(&p, "a1", "P", 0, true, "file_delete");
    let r = restore(&s, "P", "a1").unwrap();
    assert_eq!(
        (r.id.as_str(), r.decision, r.consumed_at),
        ("a1", ApprovalStatus::Approved, None)
    );
    assert_eq!(list_approvals(&s, "P").unwrap()[0].consumed_at, None);
}
#[test]
fn s_restore_unconsumed_returns_none() {
    let (s, p, a) = fixture();
    seed(&p, "a2", "P", 0, false, "file_delete");
    let before = p.store.get("approvals", "a2").unwrap().unwrap().version;
    assert_eq!(restore(&s, "P", "a2"), None);
    assert_eq!(
        p.store.get("approvals", "a2").unwrap().unwrap().version,
        before
    );
    assert_eq!(a.lock().unwrap().appends, 0);
}
#[test]
fn s_restore_twice_second_returns_none() {
    let (s, p, a) = fixture();
    seed(&p, "a1", "P", 0, true, "file_delete");
    assert_eq!(restore(&s, "P", "a1").unwrap().id, "a1");
    assert_eq!(restore(&s, "P", "a1"), None);
    assert_eq!(list_approvals(&s, "P").unwrap()[0].consumed_at, None);
    let a = a.lock().unwrap();
    assert_eq!(a.events.len(), 1);
    let JsonValue::Object(event) = &a.events[0] else {
        panic!("event object")
    };
    assert_eq!(event.get("action"), Some(&string("approval.restore")));
}
#[test]
fn s_restore_other_project_returns_none() {
    let (s, p, _) = fixture();
    seed(&p, "a1", "P", 0, true, "file_delete");
    assert_eq!(restore(&s, "Q", "a1"), None);
    assert_eq!(
        list_approvals(&s, "P").unwrap()[0].consumed_at,
        Some(t0() + Duration::from_secs(5))
    );
}
#[test]
fn s_restore_expired_returns_none() {
    let (s, p, _) = fixture();
    seed(&p, "a1", "P", 0, true, "file_delete");
    let expiry = t0() + Duration::from_secs(86400);
    assert_eq!(
        restore_approval(&s, "P", "a1", "human:A", expiry + Duration::from_millis(1)).unwrap(),
        None
    );
    assert_eq!(
        restore_approval(&s, "P", "a1", "human:A", expiry).unwrap(),
        None
    );
    assert_eq!(
        list_approvals(&s, "P").unwrap()[0].consumed_at,
        Some(t0() + Duration::from_secs(5))
    );
}
#[test]
fn s_restore_leaves_unrelated_approvals_unchanged() {
    let (s, p, _) = fixture();
    seed(&p, "a1", "P", 0, true, "file_delete");
    seed(&p, "a2", "P", 1, false, "secrets_access");
    let before = p.store.get("approvals", "a2").unwrap().unwrap().version;
    assert_eq!(restore(&s, "P", "a1").unwrap().id, "a1");
    let rows = list_approvals(&s, "P").unwrap();
    assert_eq!(
        (&rows[1].decision, rows[1].consumed_at),
        (&ApprovalStatus::Approved, None)
    );
    assert_eq!(
        p.store.get("approvals", "a2").unwrap().unwrap().version,
        before
    );
}
#[test]
fn s_restore_only_consumed_unexpired_project() {
    let (s, p, a) = fixture();
    seed(&p, "a1", "P", 0, true, "file_delete");
    seed(&p, "a2", "P", 1, false, "file_delete");
    assert_eq!(restore(&s, "P", "a2"), None);
    let r = restore(&s, "P", "a1").unwrap();
    assert_eq!((r.id.as_str(), r.consumed_at), ("a1", None));
    assert_eq!(
        restore_approval(
            &s,
            "proj_other",
            "a1",
            "human:A",
            t0() + Duration::from_secs(3600)
        )
        .unwrap_err()
        .code,
        ErrorCode::NotFound
    );
    let a = a.lock().unwrap();
    let JsonValue::Object(event) = &a.events[0] else {
        panic!("event object")
    };
    assert_eq!(event.get("action"), Some(&string("approval.restore")));
    let JsonValue::Object(data) = &event["data"] else {
        panic!("data object")
    };
    assert_eq!(data.get("approvalId"), Some(&string("a1")));
}

#[test]
fn edge_list_unknown_project_ids() {
    let (s, _, _) = fixture();
    assert_eq!(ids(&s, "P"), Vec::<String>::new());
    for id in [" ", "0", "missing", "\u{9805}\u{76ee}"] {
        assert_eq!(
            list_approvals(&s, id).err().unwrap().code,
            ErrorCode::NotFound
        );
    }
    assert_eq!(
        list_approvals(&s, "").err().unwrap().code,
        ErrorCode::InvalidInput
    );
}

#[test]
fn edge_restore_unknown_project_ids() {
    let (s, p, _) = fixture();
    seed(&p, "a1", "P", 0, true, "file_delete");
    for id in [" ", "0", "missing", "\u{9805}\u{76ee}"] {
        assert_eq!(
            restore_approval(&s, id, "a1", "human:A", t0())
                .err()
                .unwrap()
                .code,
            ErrorCode::NotFound
        );
    }
    assert_eq!(
        restore_approval(&s, "", "a1", "human:A", t0())
            .err()
            .unwrap()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        restore_approval(&s, "", "a1", "human:A", t0())
            .err()
            .unwrap()
            .message,
        "projectId must be a non-empty string"
    );
    assert_eq!(restore(&s, "P", "a1").unwrap().id, "a1");
}

#[test]
fn edge_restore_unknown_approval_ids() {
    let (s, p, _) = fixture();
    seed(&p, "a1", "P", 0, true, "file_delete");
    for id in [" ", "0", "missing", "\u{9805}\u{76ee}"] {
        assert_eq!(
            restore_approval(&s, "P", id, "human:A", t0()).unwrap(),
            None
        );
    }
    assert_eq!(
        restore_approval(&s, "P", "", "human:A", t0())
            .err()
            .unwrap()
            .code,
        ErrorCode::InvalidInput
    );
    assert_eq!(
        restore_approval(&s, "P", "", "human:A", t0())
            .err()
            .unwrap()
            .message,
        "approvalId must be a non-empty string"
    );
    assert_eq!(restore(&s, "P", "a1").unwrap().id, "a1");
}

#[test]
fn edge_restore_time_before_expiry() {
    for now in [
        UNIX_EPOCH - Duration::from_secs(1),
        UNIX_EPOCH,
        t0() + Duration::from_secs(86400) - Duration::from_millis(1),
    ] {
        let (s, p, _) = fixture();
        seed(&p, "a1", "P", 0, true, "file_delete");
        let restored = restore_approval(&s, "P", "a1", "human:A", now)
            .unwrap()
            .unwrap();
        assert_eq!(restored, seeded_record("a1"));
        let stored = p.store.get("approvals", "a1").unwrap().unwrap();
        assert_eq!(stored.version, 2);
        assert_eq!(stored.fields.get("consumedAt"), None);
        assert_eq!(stored.fields.get("decision"), Some(&string("APPROVED")));
        assert_eq!(list_approvals(&s, "P").unwrap(), vec![seeded_record("a1")]);
    }
}

#[test]
fn edge_restore_time_after_expiry() {
    let (s, p, _) = fixture();
    seed(&p, "a1", "P", 0, true, "file_delete");
    let now = t0() + Duration::from_secs(86400) + Duration::from_millis(1);
    assert_eq!(
        restore_approval(&s, "P", "a1", "human:A", now).unwrap(),
        None
    );
}

fn seeded_record(id: &str) -> wefton_policy_rules::approval_rules::ApprovalRecord {
    wefton_policy_rules::approval_rules::ApprovalRecord {
        id: id.into(),
        project_id: "P".into(),
        requested_by: "human:A".into(),
        action: "file_delete".into(),
        scope: Some("build/out".into()),
        rationale: "reason".into(),
        requires_human: true,
        decision: ApprovalStatus::Approved,
        decided_by: None,
        decided_at: None,
        created_at: t0(),
        expires_at: t0() + Duration::from_secs(86400),
        consumed_at: None,
        revoked_by: None,
        revoked_at: None,
    }
}

#[test]
fn success_request_pins_record_storage_and_audit() {
    let (s, p, a) = fixture();
    let request = ApprovalRequest {
        project_id: "P".into(),
        actor: "human:A".into(),
        action: "file_delete".into(),
        scope: Some("build/out".into()),
        rationale: "reason".into(),
        now: t0(),
        expires_in_ms: 86_400_000,
    };
    let result = request_approval(&s, &request).unwrap();
    assert!(!result.id.is_empty());
    let mut expected = seeded_record(&result.id);
    expected.decision = ApprovalStatus::Pending;
    assert_eq!(result, expected);
    let stored = p.store.get("approvals", &result.id).unwrap().unwrap();
    assert_eq!(stored.version, 1);
    assert_eq!(stored.fields.get("decision"), Some(&string("PENDING")));
    assert_eq!(
        stored.fields.get("expiresAt"),
        Some(&string("2023-11-15T22:13:20.000Z"))
    );
    assert_eq!(list_approvals(&s, "P").unwrap(), vec![expected]);
    let audit = a.lock().unwrap();
    assert_eq!(audit.events.len(), 1);
    let JsonValue::Object(event) = &audit.events[0] else {
        panic!("event object")
    };
    assert_eq!(event.get("action"), Some(&string("approval.request")));
    assert_eq!(event.get("actor"), Some(&string("human:A")));
    let JsonValue::Object(data) = &event["data"] else {
        panic!("data object")
    };
    assert_eq!(data.get("approvalId"), Some(&string(&result.id)));
    assert_eq!(data.get("requiresHuman"), Some(&JsonValue::Bool(true)));
}

#[test]
fn success_decide_pins_record_storage_and_audit() {
    let (s, p, a) = fixture();
    seed(&p, "a1", "P", 0, false, "file_delete");
    p.store
        .update("approvals", "a1", None, &mut |row| {
            row.fields.insert("decision".into(), string("PENDING"));
            Ok(None)
        })
        .unwrap();
    let now = t0() + Duration::from_secs(10);
    let result = decide_approval(&s, "a1", "human:B", ApprovalStatus::Approved, now).unwrap();
    let mut expected = seeded_record("a1");
    expected.decided_by = Some("human:B".into());
    expected.decided_at = Some(now);
    assert_eq!(result, expected);
    let stored = p.store.get("approvals", "a1").unwrap().unwrap();
    assert_eq!(stored.fields.get("decision"), Some(&string("APPROVED")));
    assert_eq!(stored.fields.get("decidedBy"), Some(&string("human:B")));
    assert_eq!(
        stored.fields.get("decidedAt"),
        Some(&string("2023-11-14T22:13:30.000Z"))
    );
    assert_eq!(list_approvals(&s, "P").unwrap(), vec![expected]);
    let audit = a.lock().unwrap();
    assert_eq!(audit.events.len(), 1);
    let JsonValue::Object(event) = &audit.events[0] else {
        panic!("event object")
    };
    assert_eq!(event.get("action"), Some(&string("approval.decide")));
    assert_eq!(event.get("actor"), Some(&string("human:B")));
    let JsonValue::Object(data) = &event["data"] else {
        panic!("data object")
    };
    assert_eq!(data.get("approvalId"), Some(&string("a1")));
    assert_eq!(data.get("decision"), Some(&string("APPROVED")));
}

#[test]
fn success_revoke_pins_record_storage_and_audit() {
    let (s, p, a) = fixture();
    seed(&p, "a1", "P", 0, false, "file_delete");
    let now = t0() + Duration::from_secs(10);
    let result = revoke_approval(&s, "a1", "human:B", now).unwrap();
    let mut expected = seeded_record("a1");
    expected.decision = ApprovalStatus::Revoked;
    expected.revoked_by = Some("human:B".into());
    expected.revoked_at = Some(now);
    assert_eq!(result, expected);
    let stored = p.store.get("approvals", "a1").unwrap().unwrap();
    assert_eq!(stored.fields.get("decision"), Some(&string("REVOKED")));
    assert_eq!(stored.fields.get("revokedBy"), Some(&string("human:B")));
    assert_eq!(
        stored.fields.get("revokedAt"),
        Some(&string("2023-11-14T22:13:30.000Z"))
    );
    assert_eq!(list_approvals(&s, "P").unwrap(), vec![expected]);
    let audit = a.lock().unwrap();
    assert_eq!(audit.events.len(), 1);
    let JsonValue::Object(event) = &audit.events[0] else {
        panic!("event object")
    };
    assert_eq!(event.get("action"), Some(&string("approval.revoke")));
    assert_eq!(event.get("actor"), Some(&string("human:B")));
    let JsonValue::Object(data) = &event["data"] else {
        panic!("data object")
    };
    assert_eq!(data.get("approvalId"), Some(&string("a1")));
}

#[test]
fn success_gated_action_pins_result_storage_and_audit() {
    let (s, p, a) = fixture();
    seed(&p, "a1", "P", 0, false, "file_delete");
    let now = t0() + Duration::from_secs(10);
    let request = GatedActionRequest {
        binding: None,
        project_id: "P".into(),
        actor: "human:A".into(),
        action: "file_delete".into(),
        scope: Some("build/out".into()),
        now,
    };
    assert_eq!(
        perform_gated_action(&s, &request, &mut || Ok(42)).unwrap(),
        42
    );
    let mut expected = seeded_record("a1");
    expected.consumed_at = Some(now);
    assert_eq!(list_approvals(&s, "P").unwrap(), vec![expected]);
    let stored = p.store.get("approvals", "a1").unwrap().unwrap();
    assert_eq!(
        stored.fields.get("consumedAt"),
        Some(&string("2023-11-14T22:13:30.000Z"))
    );
    let audit = a.lock().unwrap();
    assert_eq!(audit.events.len(), 2);
    let JsonValue::Object(consumed) = &audit.events[0] else {
        panic!("event object")
    };
    assert_eq!(consumed.get("action"), Some(&string("approval.consume")));
    let JsonValue::Object(event) = &audit.events[1] else {
        panic!("event object")
    };
    assert_eq!(event.get("action"), Some(&string("action.execute")));
    assert_eq!(event.get("actor"), Some(&string("human:A")));
    let JsonValue::Object(data) = &event["data"] else {
        panic!("data object")
    };
    assert_eq!(data.get("approvalId"), Some(&string("a1")));
    assert_eq!(data.get("approvalConsumed"), Some(&JsonValue::Bool(true)));
    assert_eq!(data.get("outcome"), Some(&string("OK")));
}

#[test]
fn agent_gated_refusal_is_audited() {
    let (s, p, a) = fixture();
    seed(&p, "a1", "P", 0, false, "file_delete");
    let request = GatedActionRequest {
        binding: None,
        project_id: "P".into(),
        actor: "agent:A".into(),
        action: "file_delete".into(),
        scope: Some("build/out".into()),
        now: t0(),
    };
    let mut calls = 0;
    let result = perform_gated_action(&s, &request, &mut || {
        calls += 1;
        Ok(())
    });
    assert_eq!(result.unwrap_err().code, ErrorCode::Forbidden);
    assert_eq!(calls, 0);
    assert_eq!(list_approvals(&s, "P").unwrap(), vec![seeded_record("a1")]);
    let audit = a.lock().unwrap();
    assert_eq!(audit.events.len(), 1);
    let JsonValue::Object(event) = &audit.events[0] else {
        panic!("event object")
    };
    assert_eq!(event.get("action"), Some(&string("action.execute")));
    let JsonValue::Object(data) = &event["data"] else {
        panic!("data object")
    };
    assert_eq!(data.get("outcome"), Some(&string("REFUSED")));
}

#[test]
fn consume_skips_conflicted_candidate() {
    let (s, p, _) = fixture();
    seed(&p, "a1", "P", 0, false, "file_delete");
    seed(&p, "a2", "P", 1, false, "file_delete");
    let request = wefton_policy_rules::approval_rules::ApprovalGateRequest {
        project_id: "P".into(),
        action: "file_delete".into(),
        scope: Some("build/out".into()),
        actor: "human:A".into(),
        session_id: None,
        session_generation: None,
        now: t0(),
    };
    p.store.2.lock().unwrap().push("a1".into());
    assert_eq!(consume_approval(&s, &request, None, None).unwrap().id, "a2");
    p.store.2.lock().unwrap().push("a1".into());
    let error = consume_approval(&s, &request, None, None).unwrap_err();
    assert_eq!(error.code, ErrorCode::ApprovalRequired);
    assert_eq!(error.details.get("action"), Some(&string("file_delete")));
    assert_eq!(error.details.get("scope"), Some(&string("build/out")));
}

#[test]
fn outbox_pending_refuses_callback_until_recovery() {
    let (s, p, a) = fixture();
    seed(&p, "a1", "P", 0, false, "file_delete");
    let request = GatedActionRequest {
        binding: None,
        project_id: "P".into(),
        actor: "human:A".into(),
        action: "file_delete".into(),
        scope: Some("build/out".into()),
        now: t0() + Duration::from_secs(10),
    };
    a.lock().unwrap().fail_next = true;
    let mut calls = 0;
    let result = perform_gated_action(&s, &request, &mut || {
        calls += 1;
        Ok(())
    });
    assert_eq!(
        result.unwrap_err().details.get("reason"),
        Some(&string("approval_audit_pending"))
    );
    let row = p.store.get("approvals", "a1").unwrap().unwrap();
    assert_eq!(row.version, 2);
    assert!(matches!(
        row.fields.get("pending_audit"),
        Some(JsonValue::Object(_))
    ));
    a.lock().unwrap().fail_next = true;
    let result = perform_gated_action(&s, &request, &mut || {
        calls += 1;
        Ok(())
    });
    assert_eq!(
        result.unwrap_err().details.get("reason"),
        Some(&string("approval_audit_pending"))
    );
    assert_eq!(calls, 0);
    wefton_service::approval_store::relay_approval_audit(&s, "a1").unwrap();
    let row = p.store.get("approvals", "a1").unwrap().unwrap();
    assert_eq!(row.version, 3);
    assert!(matches!(
        row.fields.get("pending_audit"),
        Some(JsonValue::Null)
    ));
    assert_eq!(
        perform_gated_action(&s, &request, &mut || {
            calls += 1;
            Ok(())
        })
        .unwrap_err()
        .code,
        ErrorCode::ApprovalRequired
    );
    assert_eq!(calls, 0);
}

#[test]
fn outbox_relay_deduplicates_after_append() {
    let (s, p, a) = fixture();
    seed(&p, "a1", "P", 0, false, "file_delete");
    let request = GatedActionRequest {
        binding: None,
        project_id: "P".into(),
        actor: "human:A".into(),
        action: "file_delete".into(),
        scope: Some("build/out".into()),
        now: t0() + Duration::from_secs(10),
    };
    a.lock().unwrap().fail_next = true;
    assert_eq!(
        perform_gated_action(&s, &request, &mut || Ok(()))
            .unwrap_err()
            .code,
        ErrorCode::ApprovalRequired
    );
    let row = p.store.get("approvals", "a1").unwrap().unwrap();
    let Some(JsonValue::Object(marker)) = row.fields.get("pending_audit") else {
        panic!("pending marker")
    };
    let event = marker.get("event").unwrap().clone();
    a.lock().unwrap().events.push(event);
    let before = a.lock().unwrap().events.len();
    wefton_service::approval_store::relay_approval_audit(&s, "a1").unwrap();
    wefton_service::approval_store::relay_approval_audit(&s, "a1").unwrap();
    assert_eq!(a.lock().unwrap().events.len(), before);
    let row = p.store.get("approvals", "a1").unwrap().unwrap();
    assert_eq!(row.version, 3);
    assert!(matches!(
        row.fields.get("pending_audit"),
        Some(JsonValue::Null)
    ));
}

#[test]
fn relay_cases() {
    struct Case {
        name: &'static str,
        id: &'static str,
    }
    let cases: &[Case] = &[
        Case {
            name: "relay_empty_id_is_not_found",
            id: "",
        },
        Case {
            name: "relay_whitespace_id_is_not_found",
            id: " ",
        },
        Case {
            name: "relay_unknown_id_is_not_found",
            id: "unknown",
        },
        Case {
            name: "relay_unicode_id_is_not_found",
            id: "未知",
        },
    ];
    for case in cases {
        let _case_on_panic = CaseOnPanic(case.name);
        let (s, _, _) = fixture();
        assert_eq!(
            wefton_service::approval_store::relay_approval_audit(&s, case.id)
                .unwrap_err()
                .code,
            ErrorCode::NotFound,
            "case {}",
            case.name
        );
    }
}

#[test]
fn relay_append_failure_keeps_pending_marker() {
    let (s, p, a) = fixture();
    seed(&p, "a1", "P", 0, false, "file_delete");
    let request = GatedActionRequest {
        binding: None,
        project_id: "P".into(),
        actor: "human:A".into(),
        action: "file_delete".into(),
        scope: Some("build/out".into()),
        now: t0() + Duration::from_secs(10),
    };
    a.lock().unwrap().fail_next = true;
    assert_eq!(
        perform_gated_action(&s, &request, &mut || Ok(()))
            .unwrap_err()
            .code,
        ErrorCode::ApprovalRequired
    );
    a.lock().unwrap().fail_next = true;
    assert_eq!(
        wefton_service::approval_store::relay_approval_audit(&s, "a1")
            .unwrap_err()
            .code,
        ErrorCode::IoError
    );
    let row = p.store.get("approvals", "a1").unwrap().unwrap();
    assert!(matches!(
        row.fields.get("pending_audit"),
        Some(JsonValue::Object(_))
    ));
}

#[path = "acceptance_approvals/lock.rs"]
mod lock;

#[path = "acceptance_approvals/egress.rs"]
mod egress;
