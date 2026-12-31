use crate::harness::CaseOnPanic;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::SystemTime;
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_service::approval_store::{
    ApprovalStore, CallerBinding, GatedActionRequest, approval_store, consume_approval,
    issue_leader_binding, list_approvals, perform_gated_action,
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
    Mutex<Transactional>,
);
/// Optional transactional mode of the fake store: audited commits apply
/// every change or none, and any write to `fail_on` is refused.
#[derive(Default)]
struct Transactional {
    enabled: bool,
    fail_on: Option<String>,
    commits: usize,
}
impl NoStore {
    fn transactional(&self, fail_on: Option<&str>) {
        let mut mode = self.4.lock().unwrap();
        mode.enabled = true;
        mode.fail_on = fail_on.map(str::to_string);
    }
    fn refused(&self, collection: &str) -> bool {
        self.4.lock().unwrap().fail_on.as_deref() == Some(collection)
    }
}
struct Lock(
    Arc<(Mutex<std::collections::BTreeSet<PathBuf>>, Condvar)>,
    PathBuf,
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
    fn commit_audited_at_head(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
        _obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        use wefton_state_ports::store::AuditedChange;
        if !self.4.lock().unwrap().enabled {
            return Err(error(ErrorCode::Unsupported));
        }
        // Validate everything first, then apply: all changes or none.
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    if self.refused(collection) {
                        return Err(error(ErrorCode::IoError));
                    }
                    if self.get(collection, &record.id)?.is_some() {
                        return Err(error(ErrorCode::Conflict));
                    }
                }
                AuditedChange::Replace { collection, record } => {
                    if self.refused(collection) {
                        return Err(error(ErrorCode::IoError));
                    }
                    match self.get(collection, &record.id)? {
                        Some(row) if row.version == record.version => {}
                        Some(_) => return Err(error(ErrorCode::Conflict)),
                        None => return Err(error(ErrorCode::NotFound)),
                    }
                }
                _ => return Err(error(ErrorCode::Unsupported)),
            }
        }
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    self.insert(collection, record)?;
                }
                AuditedChange::Replace { collection, record } => {
                    self.update(collection, &record.id, Some(record.version), &mut |row| {
                        row.fields = record.fields.clone();
                        Ok(None)
                    })?;
                }
                _ => {}
            }
        }
        self.4.lock().unwrap().commits += 1;
        Ok(DurableCommit { value: () })
    }
    fn insert(
        &self,
        c: &str,
        r: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        if self.refused(c) {
            return Err(error(ErrorCode::IoError));
        }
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
        let (m, c) = &*self.3;
        let mut held = m.lock().unwrap();
        while held.contains(path) {
            held = c.wait(held).unwrap();
        }
        held.insert(path.to_path_buf());
        Ok(Box::new(Lock(self.3.clone(), path.to_path_buf())))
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

fn d_req(
    project: &str,
    actor: &str,
    action: &str,
    scope: Option<&str>,
    now: SystemTime,
) -> GatedActionRequest {
    GatedActionRequest {
        project_id: project.into(),
        actor: actor.into(),
        action: action.into(),
        scope: scope.map(str::to_string),
        binding: None,
        now,
    }
}

fn d_count(a: &Arc<Mutex<AuditState>>) -> usize {
    a.lock().unwrap().events.len()
}

fn d_call(
    s: &ApprovalStore,
    request: &GatedActionRequest,
    fail: bool,
) -> (Result<u32, WeftonError>, u32) {
    let mut calls = 0;
    let result = perform_gated_action(s, request, &mut || {
        calls += 1;
        if fail {
            Err(error(ErrorCode::IoError))
        } else {
            Ok(7)
        }
    });
    (result, calls)
}

fn d_last_outcome(a: &Arc<Mutex<AuditState>>) -> (String, Option<JsonValue>) {
    let audit = a.lock().unwrap();
    let JsonValue::Object(event) = audit.events.last().unwrap() else {
        panic!("event object")
    };
    let Some(JsonValue::String(action)) = event.get("action") else {
        panic!("action text")
    };
    let JsonValue::Object(data) = &event["data"] else {
        panic!("data object")
    };
    (action.clone(), data.get("outcome").cloned())
}

fn d_consumed(s: &ApprovalStore) -> bool {
    list_approvals(s, "P").unwrap()[0].consumed_at.is_some()
}

fn d_seeded() -> (ApprovalStore, Arc<FakeStatePorts>, Arc<Mutex<AuditState>>) {
    let (s, p, a) = fixture();
    seed(&p, "a1", "P", 0, false, "file_delete");
    (s, p, a)
}

fn g_req(
    project: &str,
    actor: &str,
    action: &str,
    scope: Option<&str>,
    now: SystemTime,
) -> wefton_policy_rules::approval_rules::ApprovalGateRequest {
    wefton_policy_rules::approval_rules::ApprovalGateRequest {
        project_id: project.into(),
        action: action.into(),
        scope: scope.map(str::to_string),
        actor: actor.into(),
        session_id: None,
        session_generation: None,
        now,
    }
}

mod binding_and_consumption;
mod consume;
mod gated;
