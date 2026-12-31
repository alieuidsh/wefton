use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};

use wefton_agents::guidance::{
    GuidanceDecision, GuidanceStatus, active_guidance, decide_guidance, guidance_service,
    replay_guidance, revoke_guidance,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::audit::{
    AuditArchiveRequest, AuditArchiveResult, AuditPort, AuditRecord, AuditVerification,
    AuditVerifyOptions, SanitizedAuditEvent,
};
use wefton_state_ports::credentials::CredentialPort;
use wefton_state_ports::filesystem::FilesystemPort;
use wefton_state_ports::store::{
    DurableCommit, InsertRecord, LockOptions, StatePorts, StorePort, StoredRecord, VersionedPatch,
};

struct MemStore {
    records: Mutex<BTreeMap<(String, String), StoredRecord>>,
    fail_head_reads: bool,
    fail_durable_updates: Mutex<bool>,
    lock: Arc<(Mutex<bool>, Condvar)>,
    fail_lock: Mutex<bool>,
    conflict_clear: Mutex<Option<bool>>,
    waiters: Arc<(Mutex<usize>, Condvar)>,
}

impl Default for MemStore {
    fn default() -> Self {
        Self {
            records: Mutex::new(BTreeMap::new()),
            fail_head_reads: false,
            fail_durable_updates: Mutex::new(false),
            lock: Arc::new((Mutex::new(false), Condvar::new())),
            fail_lock: Mutex::new(false),
            conflict_clear: Mutex::new(None),
            waiters: Arc::new((Mutex::new(0), Condvar::new())),
        }
    }
}

impl MemStore {
    fn key(collection: &str, id: &str) -> (String, String) {
        (collection.to_string(), id.to_string())
    }
}

impl StorePort for MemStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        if self.fail_head_reads && collection == "guidance_heads" {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "store read failed".to_string(),
                details: BTreeMap::new(),
            });
        }
        Ok(self
            .records
            .lock()
            .expect("lock")
            .get(&Self::key(collection, id))
            .cloned())
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(self
            .records
            .lock()
            .expect("lock")
            .iter()
            .filter(|((c, _), _)| c == collection)
            .map(|(_, record)| record.clone())
            .filter(predicate)
            .collect())
    }

    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        self.records
            .lock()
            .expect("lock")
            .insert(Self::key(collection, &record.id), stored.clone());
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let key = Self::key(collection, id);
        let mut guard = self.records.lock().expect("lock");
        let record = guard.get_mut(&key).ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "missing".to_string(),
            details: BTreeMap::new(),
        })?;
        if expected_version.is_some_and(|expected| expected != record.version) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "version conflict".to_string(),
                details: BTreeMap::new(),
            });
        }
        let mut candidate = record.clone();
        if let Some(updated) = mutator(&mut candidate)? {
            if collection == "guidance_versions"
                && updated.fields.get("decision_audit") == Some(&json_str("durable"))
                && let Some(replace) = self.conflict_clear.lock().expect("lock").take()
            {
                record.version += 1;
                if replace
                    && let Some(JsonValue::Object(marker)) = record.fields.get_mut("pending_audit")
                {
                    marker.insert("key".to_string(), json_str("other"));
                }
                return Err(WeftonError {
                    code: ErrorCode::Conflict,
                    message: "conflict".to_string(),
                    details: BTreeMap::new(),
                });
            }
            if collection == "guidance_versions"
                && updated.fields.get("decision_audit") == Some(&json_str("durable"))
                && *self.fail_durable_updates.lock().expect("lock")
            {
                return Err(WeftonError {
                    code: ErrorCode::IoError,
                    message: "store update failed".to_string(),
                    details: BTreeMap::from([(
                        "reason".to_string(),
                        json_str("store_update_failed"),
                    )]),
                });
            }
            *record = updated;
            record.version = record.version.saturating_add(1);
        }
        Ok(DurableCommit {
            value: record.clone(),
        })
    }

    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Ok(DurableCommit { value: Vec::new() })
    }

    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Ok(DurableCommit { value: true })
    }

    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Ok(Vec::new())
    }

    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Ok(DurableCommit { value: Vec::new() })
    }

    fn acquire_file_lock(
        &self,
        _lock_file: &Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        if *self.fail_lock.lock().expect("lock") {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "lock failed".to_string(),
                details: BTreeMap::from([("reason".to_string(), json_str("lock_failed"))]),
            });
        }
        let (guard, signal) = &*self.lock;
        let mut held = guard.lock().expect("lock");
        while *held {
            {
                let (count, changed) = &*self.waiters;
                *count.lock().expect("waiters") += 1;
                changed.notify_all();
            }
            held = signal.wait(held).expect("wait");
        }
        *held = true;
        Ok(Box::new(MemLock(self.lock.clone())))
    }
}

struct MemLock(Arc<(Mutex<bool>, Condvar)>);

impl Drop for MemLock {
    fn drop(&mut self) {
        let (guard, signal) = &*self.0;
        *guard.lock().expect("lock") = false;
        signal.notify_one();
    }
}

impl wefton_state_ports::store::AdvisoryLock for MemLock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}

#[derive(Default)]
struct ScanPause {
    enabled: bool,
    paused: bool,
    release: bool,
    scans: usize,
}

#[derive(Default)]
struct MemAudit {
    records: Mutex<Vec<AuditRecord>>,
    fail_append: Mutex<bool>,
    fail_tail: Mutex<bool>,
    fail_after_append: Mutex<bool>,
    fail_read: Mutex<bool>,
    pause: (Mutex<ScanPause>, Condvar),
}

impl MemAudit {
    fn decision_events(&self) -> Vec<AuditRecord> {
        self.records
            .lock()
            .expect("lock")
            .iter()
            .filter(|event| event.action.starts_with("guidance."))
            .cloned()
            .collect()
    }
}

fn audit_with_evidence(evidence_ids: &[&str]) -> MemAudit {
    let audit = MemAudit::default();
    for id in evidence_ids {
        let seq = id.parse::<u64>().expect("sequence");
        audit.records.lock().expect("lock").push(AuditRecord {
            seq,
            ts: std::time::UNIX_EPOCH,
            actor: "human:reviewer".to_string(),
            action: "review.complete".to_string(),
            scope: JsonValue::Null,
            correlation_id: JsonValue::Null,
            data: JsonValue::Null,
            prev_hash: String::new(),
            hash: String::new(),
            raw: wefton_foundation::core_error::JsonValue::Null,
        });
    }
    audit
}

impl AuditPort for MemAudit {
    fn read_tail(
        &self,
        limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        if *self.fail_tail.lock().expect("lock") {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "audit tail unavailable".to_string(),
                details: BTreeMap::from([("reason".to_string(), json_str("tail_unavailable"))]),
            });
        }
        let records = self.records.lock().expect("lock");
        Ok(records
            .iter()
            .skip(records.len().saturating_sub(limit))
            .cloned()
            .collect())
    }

    fn read_since(
        &self,
        after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<AuditRecord>, WeftonError> {
        if *self.fail_read.lock().expect("lock") {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "history unavailable".to_string(),
                details: BTreeMap::from([("reason".to_string(), json_str("history_unavailable"))]),
            });
        }
        let result: Vec<_> = self
            .records
            .lock()
            .expect("lock")
            .iter()
            .filter(|record| record.seq > after_seq)
            .cloned()
            .collect();
        let (mutex, changed) = &self.pause;
        let mut pause = mutex.lock().expect("pause");
        pause.scans += 1;
        if pause.enabled && result.is_empty() {
            pause.paused = true;
            changed.notify_all();
            while !pause.release {
                pause = changed.wait(pause).expect("pause wait");
            }
        }
        Ok(result)
    }

    fn append(
        &self,
        event: &SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<AuditRecord, WeftonError> {
        if *self.fail_append.lock().expect("lock") {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "audit unavailable".to_string(),
                details: BTreeMap::from([("reason".to_string(), json_str("audit_unavailable"))]),
            });
        }
        let fields = match wefton_state_ports::audit::sanitized_audit_event_value(event) {
            JsonValue::Object(fields) => fields,
            _ => {
                return Err(WeftonError {
                    code: ErrorCode::InvalidInput,
                    message: "invalid event".to_string(),
                    details: BTreeMap::new(),
                });
            }
        };
        let text = |key: &str| match fields.get(key) {
            Some(JsonValue::String(value)) => value.clone(),
            _ => String::new(),
        };
        let mut records = self.records.lock().expect("lock");
        let record = AuditRecord {
            seq: records.last().map_or(1, |record| record.seq + 1),
            ts: std::time::UNIX_EPOCH,
            actor: text("actor"),
            action: text("action"),
            scope: fields.get("scope").cloned().unwrap_or(JsonValue::Null),
            correlation_id: fields
                .get("correlationId")
                .cloned()
                .unwrap_or(JsonValue::Null),
            data: fields.get("data").cloned().unwrap_or(JsonValue::Null),
            prev_hash: String::new(),
            hash: String::new(),
            raw: wefton_foundation::core_error::JsonValue::Null,
        };
        records.push(record.clone());
        if *self.fail_after_append.lock().expect("lock") {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "append result unavailable".to_string(),
                details: BTreeMap::from([("reason".to_string(), json_str("append_ambiguous"))]),
            });
        }
        Ok(record)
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
        Ok(AuditArchiveResult { moved: Vec::new() })
    }
}

#[allow(dead_code)]
#[path = "common/fs_fakes.rs"]
mod fs_fakes;
use fs_fakes::{MemCreds, MemFs};

struct MemState {
    store: MemStore,
    audit: MemAudit,
}

impl StatePorts for MemState {
    fn project_store(&self, _project_id: &str) -> Result<&dyn StorePort, WeftonError> {
        Ok(&self.store)
    }

    fn store(&self) -> &dyn StorePort {
        &self.store
    }

    fn audit(&self) -> &dyn AuditPort {
        &self.audit
    }

    fn filesystem(&self) -> &dyn FilesystemPort {
        &MemFs
    }

    fn credentials(&self) -> &dyn CredentialPort {
        &MemCreds
    }
}

fn json_str(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn fixture() -> (Arc<MemState>, wefton_agents::guidance::GuidanceService) {
    let state = Arc::new(MemState {
        store: MemStore::default(),
        audit: audit_with_evidence(&["5"]),
    });
    let fields = BTreeMap::from([
        ("project_id".to_string(), json_str("p1")),
        ("document_id".to_string(), json_str("p1")),
        ("version_id".to_string(), json_str("g1")),
        ("status".to_string(), json_str("pending")),
        ("decision_audit".to_string(), json_str("none")),
        ("pending_audit".to_string(), JsonValue::Null),
    ]);
    state.store.records.lock().expect("lock").insert(
        MemStore::key("guidance_versions", "g1"),
        StoredRecord {
            id: "g1".to_string(),
            version: 3,
            fields,
        },
    );
    state.store.records.lock().expect("lock").insert(
        MemStore::key("guidance_heads", "p1"),
        StoredRecord {
            id: "p1".to_string(),
            version: 1,
            fields: BTreeMap::from([("head_version_id".to_string(), json_str("g1"))]),
        },
    );
    let service = guidance_service(state.clone());
    (state, service)
}

fn record(state: &MemState) -> StoredRecord {
    state
        .store
        .get("guidance_versions", "g1")
        .expect("get")
        .expect("record")
}

fn stage(state: &MemState, service: &wefton_agents::guidance::GuidanceService) -> WeftonError {
    *state.audit.fail_append.lock().expect("lock") = true;
    decide_guidance(service, "g1", "human:leader", GuidanceDecision::Approve)
        .expect_err("append failed")
}

fn assert_error(error: &WeftonError, code: ErrorCode, reason: &str) {
    assert_eq!(error.code, code);
    assert_eq!(error.details.get("reason"), Some(&json_str(reason)));
}

fn assert_pending(
    record: &StoredRecord,
    version: u64,
    key: &str,
    after: u64,
    action: &str,
    status: &str,
) {
    assert_eq!(record.id, "g1");
    assert_eq!(record.version, version);
    assert_eq!(record.fields.get("status"), Some(&json_str(status)));
    assert_eq!(
        record.fields.get("decision_audit"),
        Some(&json_str("pending"))
    );
    let Some(JsonValue::String(event_id)) = record.fields.get("decision_event_id") else {
        panic!("missing event id")
    };
    assert!(!event_id.is_empty());
    assert!(record.fields.get("audit_ids") == Some(&JsonValue::Array(Vec::new())));
    let expected = JsonValue::Object(BTreeMap::from([
        ("key".to_string(), json_str(key)),
        (
            "after_seq".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(after)),
        ),
        (
            "event".to_string(),
            JsonValue::Object(BTreeMap::from([
                ("actor".to_string(), json_str("human:leader")),
                ("action".to_string(), json_str(action)),
                ("scope".to_string(), json_str("project:p1")),
                ("correlationId".to_string(), json_str("p1")),
                (
                    "data".to_string(),
                    JsonValue::Object(BTreeMap::from([
                        ("guidanceId".to_string(), json_str("g1")),
                        ("decisionEventId".to_string(), json_str(event_id)),
                        ("decision".to_string(), json_str(status)),
                        ("outboxKey".to_string(), json_str(key)),
                    ])),
                ),
            ])),
        ),
    ]));
    assert!(record.fields.get("pending_audit") == Some(&expected));
}

fn assert_cleared(record: &StoredRecord, version: u64, status: &str, sequences: &[&str]) {
    assert_eq!(record.id, "g1");
    assert_eq!(record.version, version);
    assert_eq!(record.fields.get("status"), Some(&json_str(status)));
    assert_eq!(
        record.fields.get("decision_audit"),
        Some(&json_str("durable"))
    );
    assert!(record.fields.get("pending_audit") == Some(&JsonValue::Null));
    let ids = JsonValue::Array(sequences.iter().map(|id| json_str(id)).collect());
    assert!(record.fields.get("audit_ids") == Some(&ids));
}

fn assert_event(
    event: &AuditRecord,
    record: &StoredRecord,
    seq: u64,
    action: &str,
    status: &str,
    key: &str,
) {
    let Some(JsonValue::String(event_id)) = record.fields.get("decision_event_id") else {
        panic!("missing event id")
    };
    assert_eq!(event.seq, seq);
    assert_eq!(event.actor, "human:leader");
    assert_eq!(event.action, action);
    assert!(event.scope == json_str("project:p1"));
    assert!(event.correlation_id == json_str("p1"));
    let data = JsonValue::Object(BTreeMap::from([
        ("guidanceId".to_string(), json_str("g1")),
        ("decisionEventId".to_string(), json_str(event_id)),
        ("decision".to_string(), json_str(status)),
        ("outboxKey".to_string(), json_str(key)),
    ]));
    assert!(event.data == data);
}

#[test]
fn g31_decide_commits_pending_outbox() {
    let (state, service) = fixture();
    assert_error(
        &stage(&state, &service),
        ErrorCode::IoError,
        "audit_unavailable",
    );
    let pending = record(&state);
    assert_pending(
        &pending,
        4,
        "guidance.decision/6731/4",
        5,
        "guidance.decide",
        "approved",
    );
    assert!(pending.fields.get("audit_ids") == Some(&JsonValue::Array(Vec::new())));
    assert_error(
        &active_guidance(&service, "p1").expect_err("pending"),
        ErrorCode::IoError,
        "audit_unavailable",
    );
    assert!(record(&state).fields == pending.fields);
    assert_eq!(state.audit.decision_events().len(), 0);
}

#[test]
fn g31_relay_finds_key_no_second_append() {
    let (state, service) = fixture();
    *state.store.fail_durable_updates.lock().expect("lock") = true;
    let error = decide_guidance(&service, "g1", "human:leader", GuidanceDecision::Approve)
        .expect_err("clear");
    assert_error(&error, ErrorCode::IoError, "store_update_failed");
    let pending = record(&state);
    assert_pending(
        &pending,
        4,
        "guidance.decision/6731/4",
        5,
        "guidance.decide",
        "approved",
    );
    let events = state.audit.decision_events();
    assert_eq!(events.len(), 1);
    assert_event(
        &events[0],
        &pending,
        6,
        "guidance.decide",
        "approved",
        "guidance.decision/6731/4",
    );
    *state.store.fail_durable_updates.lock().expect("lock") = false;
    assert_eq!(replay_guidance(&service).expect("replay"), 1);
    assert_cleared(&record(&state), 5, "approved", &["6"]);
    assert_eq!(
        active_guidance(&service, "p1")
            .expect("active")
            .expect("version")
            .status,
        GuidanceStatus::Approved
    );
    assert_eq!(replay_guidance(&service).expect("again"), 0);
    assert_eq!(state.audit.decision_events().len(), 1);
}

#[test]
fn g31_relay_read_failure_fails_closed() {
    let (state, service) = fixture();
    assert_error(
        &stage(&state, &service),
        ErrorCode::IoError,
        "audit_unavailable",
    );
    let pending = record(&state);
    assert_pending(
        &pending,
        4,
        "guidance.decision/6731/4",
        5,
        "guidance.decide",
        "approved",
    );
    *state.audit.fail_append.lock().expect("lock") = false;
    *state.audit.fail_read.lock().expect("lock") = true;
    assert_error(
        &replay_guidance(&service).expect_err("read"),
        ErrorCode::IoError,
        "history_unavailable",
    );
    assert!(record(&state).fields == pending.fields);
    assert_eq!(state.audit.decision_events().len(), 0);
    *state.audit.fail_read.lock().expect("lock") = false;
    let mut records = state.audit.records.lock().expect("lock");
    let mut later = records[0].clone();
    later.seq = 7;
    records.push(later);
    drop(records);
    assert_error(
        &replay_guidance(&service).expect_err("incomplete"),
        ErrorCode::IntegrityFailure,
        "audit_history_incomplete",
    );
    assert!(record(&state).fields == pending.fields);
    assert_eq!(state.audit.decision_events().len(), 0);
}

#[test]
fn g31_corrupt_marker_fails_closed() {
    let (state, service) = fixture();
    assert_error(
        &stage(&state, &service),
        ErrorCode::IoError,
        "audit_unavailable",
    );
    assert_pending(
        &record(&state),
        4,
        "guidance.decision/6731/4",
        5,
        "guidance.decide",
        "approved",
    );
    *state.audit.fail_append.lock().expect("lock") = false;
    let mut records = state.store.records.lock().expect("lock");
    let current = records
        .get_mut(&MemStore::key("guidance_versions", "g1"))
        .expect("record");
    if let Some(JsonValue::Object(marker)) = current.fields.get_mut("pending_audit") {
        marker.insert("key".to_string(), json_str("corrupt"));
    }
    drop(records);
    let corrupt = record(&state);
    assert_error(
        &replay_guidance(&service).expect_err("corrupt"),
        ErrorCode::IntegrityFailure,
        "invalid_audit_marker",
    );
    assert!(record(&state).fields == corrupt.fields);
    assert_eq!(state.audit.decision_events().len(), 0);
    let (state, service) = fixture();
    assert_error(
        &stage(&state, &service),
        ErrorCode::IoError,
        "audit_unavailable",
    );
    *state.audit.fail_append.lock().expect("lock") = false;
    let mut records = state.store.records.lock().expect("lock");
    let current = records
        .get_mut(&MemStore::key("guidance_versions", "g1"))
        .expect("record");
    if let Some(JsonValue::Object(marker)) = current.fields.get_mut("pending_audit")
        && let Some(JsonValue::Object(event)) = marker.get_mut("event")
        && let Some(JsonValue::Object(data)) = event.get_mut("data")
    {
        data.insert("outboxKey".to_string(), json_str("wrong-key"));
    }
    drop(records);
    let corrupt = record(&state);
    assert_error(
        &replay_guidance(&service).expect_err("event identity"),
        ErrorCode::IntegrityFailure,
        "invalid_audit_marker",
    );
    assert_eq!(record(&state).version, corrupt.version);
    assert!(record(&state).fields == corrupt.fields);
    assert_eq!(state.audit.decision_events().len(), 0);
    let (state, service) = fixture();
    assert_error(
        &stage(&state, &service),
        ErrorCode::IoError,
        "audit_unavailable",
    );
    *state.audit.fail_append.lock().expect("lock") = false;
    let mut records = state.store.records.lock().expect("lock");
    let current = records
        .get_mut(&MemStore::key("guidance_versions", "g1"))
        .expect("record");
    if let Some(JsonValue::Object(marker)) = current.fields.get_mut("pending_audit")
        && let Some(JsonValue::Object(event)) = marker.get_mut("event")
        && let Some(JsonValue::Object(data)) = event.get_mut("data")
    {
        data.insert("api_key".to_string(), json_str("secret-material"));
    }
    drop(records);
    let corrupt = record(&state);
    assert_error(
        &replay_guidance(&service).expect_err("unsanitized"),
        ErrorCode::IntegrityFailure,
        "invalid_audit_marker",
    );
    assert!(record(&state).fields == corrupt.fields);
    assert_eq!(state.audit.decision_events().len(), 0);
}

#[test]
fn g31_relay_lock_serializes() {
    let (state, service) = fixture();
    assert_error(
        &stage(&state, &service),
        ErrorCode::IoError,
        "audit_unavailable",
    );
    let pending = record(&state);
    assert_pending(
        &pending,
        4,
        "guidance.decision/6731/4",
        5,
        "guidance.decide",
        "approved",
    );
    *state.audit.fail_append.lock().expect("lock") = false;
    let (mutex, changed) = &state.audit.pause;
    {
        let mut pause = mutex.lock().expect("pause");
        pause.enabled = true;
        pause.scans = 0;
    }
    let first_service = service.clone();
    let first = std::thread::spawn(move || replay_guidance(&first_service));
    let mut pause = mutex.lock().expect("pause");
    while !pause.paused {
        pause = changed.wait(pause).expect("wait");
    }
    assert_eq!(pause.scans, 1);
    drop(pause);
    let second_service = service.clone();
    let second = std::thread::spawn(move || replay_guidance(&second_service));
    let (waiters, notified) = &*state.store.waiters;
    let mut waiting = waiters.lock().expect("waiters");
    while *waiting == 0 {
        waiting = notified.wait(waiting).expect("wait");
    }
    assert_eq!(*waiting, 1);
    drop(waiting);
    assert_eq!(mutex.lock().expect("pause").scans, 1);
    assert_eq!(state.audit.decision_events().len(), 0);
    {
        let mut pause = mutex.lock().expect("pause");
        pause.release = true;
        changed.notify_all();
    }
    let a = first.join().expect("join").expect("first");
    let b = second.join().expect("join").expect("second");
    assert!(a <= 1 && b <= 1 && a + b >= 1);
    let events = state.audit.decision_events();
    assert_eq!(events.len(), 1);
    assert_event(
        &events[0],
        &pending,
        6,
        "guidance.decide",
        "approved",
        "guidance.decision/6731/4",
    );
    assert_cleared(&record(&state), 5, "approved", &["6"]);
    let (state, service) = fixture();
    *state.store.fail_durable_updates.lock().expect("lock") = true;
    assert_error(
        &decide_guidance(&service, "g1", "human:leader", GuidanceDecision::Approve)
            .expect_err("clear"),
        ErrorCode::IoError,
        "store_update_failed",
    );
    let pending = record(&state);
    assert_pending(
        &pending,
        4,
        "guidance.decision/6731/4",
        5,
        "guidance.decide",
        "approved",
    );
    let events = state.audit.decision_events();
    assert_eq!(events.len(), 1);
    assert_event(
        &events[0],
        &pending,
        6,
        "guidance.decide",
        "approved",
        "guidance.decision/6731/4",
    );
    let guard = state
        .store
        .acquire_file_lock(
            Path::new("locks/guidance-audit-6731.lock"),
            &wefton_state_ports::store::default_lock_options(),
        )
        .expect("holder");
    drop(guard);
    let scans_before = state.audit.pause.0.lock().expect("pause").scans;
    *state.store.fail_durable_updates.lock().expect("lock") = false;
    assert_eq!(replay_guidance(&service).expect("after death"), 1);
    assert_eq!(
        state.audit.pause.0.lock().expect("pause").scans,
        scans_before + 1
    );
    assert_eq!(state.audit.decision_events().len(), 1);
    assert_cleared(&record(&state), 5, "approved", &["6"]);
    let (state, service) = fixture();
    let original = record(&state);
    *state.store.fail_lock.lock().expect("lock") = true;
    assert_error(
        &decide_guidance(&service, "g1", "human:leader", GuidanceDecision::Approve)
            .expect_err("lock"),
        ErrorCode::IoError,
        "lock_failed",
    );
    assert_eq!(record(&state).version, 3);
    assert!(record(&state).fields == original.fields);
    assert_eq!(state.audit.decision_events().len(), 0);
}

#[test]
fn g31_clear_conflict_rereads() {
    let (state, service) = fixture();
    *state.store.conflict_clear.lock().expect("lock") = Some(false);
    let result =
        decide_guidance(&service, "g1", "human:leader", GuidanceDecision::Approve).expect("decide");
    assert_eq!(result.status, GuidanceStatus::Approved);
    assert_cleared(&record(&state), 6, "approved", &["6"]);
    let events = state.audit.decision_events();
    assert_eq!(events.len(), 1);
    assert_event(
        &events[0],
        &record(&state),
        6,
        "guidance.decide",
        "approved",
        "guidance.decision/6731/4",
    );
    let (state, service) = fixture();
    *state.store.conflict_clear.lock().expect("lock") = Some(true);
    let error = decide_guidance(&service, "g1", "human:leader", GuidanceDecision::Approve)
        .expect_err("changed marker");
    assert_error(&error, ErrorCode::IntegrityFailure, "invalid_audit_marker");
    let changed = record(&state);
    assert_eq!(changed.version, 5);
    assert_eq!(
        changed.fields.get("decision_audit"),
        Some(&json_str("pending"))
    );
    assert!(
        matches!(changed.fields.get("pending_audit"), Some(JsonValue::Object(marker)) if marker.get("key") == Some(&json_str("other")))
    );
    let events = state.audit.decision_events();
    assert_eq!(events.len(), 1);
    assert_event(
        &events[0],
        &changed,
        6,
        "guidance.decide",
        "approved",
        "guidance.decision/6731/4",
    );
}

#[test]
fn g31_revoke_finishes_pending_decision_first() {
    let (state, service) = fixture();
    assert_error(
        &stage(&state, &service),
        ErrorCode::IoError,
        "audit_unavailable",
    );
    let pending = record(&state);
    assert_pending(
        &pending,
        4,
        "guidance.decision/6731/4",
        5,
        "guidance.decide",
        "approved",
    );
    *state.audit.fail_append.lock().expect("lock") = false;
    let revoked = revoke_guidance(&service, "g1", "human:leader").expect("revoke");
    assert_eq!(revoked.status, GuidanceStatus::Revoked);
    let current = record(&state);
    assert_cleared(&current, 7, "revoked", &["6", "7"]);
    let events = state.audit.decision_events();
    assert_eq!(events.len(), 2);
    assert_event(
        &events[0],
        &pending,
        6,
        "guidance.decide",
        "approved",
        "guidance.decision/6731/4",
    );
    assert_event(
        &events[1],
        &current,
        7,
        "guidance.revoke",
        "revoked",
        "guidance.decision/6731/6",
    );
}

#[test]
fn g31_pending_never_effective_next_access() {
    let (state, service) = fixture();
    assert_error(
        &stage(&state, &service),
        ErrorCode::IoError,
        "audit_unavailable",
    );
    let pending = record(&state);
    assert_pending(
        &pending,
        4,
        "guidance.decision/6731/4",
        5,
        "guidance.decide",
        "approved",
    );
    assert_error(
        &active_guidance(&service, "p1").expect_err("pending"),
        ErrorCode::IoError,
        "audit_unavailable",
    );
    assert!(record(&state).fields == pending.fields);
    *state.audit.fail_append.lock().expect("lock") = false;
    assert_eq!(
        active_guidance(&service, "p1")
            .expect("active")
            .expect("version")
            .status,
        GuidanceStatus::Approved
    );
    let events = state.audit.decision_events();
    assert_eq!(events.len(), 1);
    assert_event(
        &events[0],
        &pending,
        6,
        "guidance.decide",
        "approved",
        "guidance.decision/6731/4",
    );
    assert_cleared(&record(&state), 5, "approved", &["6"]);
}

#[test]
fn g31_regressed_history_fails_closed() {
    for case in 0..3 {
        let (state, service) = fixture();
        assert_error(
            &stage(&state, &service),
            ErrorCode::IoError,
            "audit_unavailable",
        );
        let pending = record(&state);
        assert_pending(
            &pending,
            4,
            "guidance.decision/6731/4",
            5,
            "guidance.decide",
            "approved",
        );
        *state.audit.fail_append.lock().expect("lock") = false;
        let mut records = state.audit.records.lock().expect("lock");
        let first = records[0].clone();
        match case {
            0 => records.clear(),
            1 => records[0].seq = 4,
            _ => {
                let mut six = first.clone();
                six.seq = 6;
                let mut eight = first;
                eight.seq = 8;
                records.extend([six, eight]);
            }
        }
        drop(records);
        assert_error(
            &replay_guidance(&service).expect_err("history"),
            ErrorCode::IntegrityFailure,
            "audit_history_incomplete",
        );
        let after = record(&state);
        assert_eq!(after.version, pending.version);
        assert!(after.fields == pending.fields);
        assert_eq!(state.audit.decision_events().len(), 0);
    }
}

#[test]
fn g31_cursor_read_failure_aborts_before_write() {
    let (state, service) = fixture();
    let before = record(&state);
    *state.audit.fail_tail.lock().expect("lock") = true;
    let error = decide_guidance(&service, "g1", "human:leader", GuidanceDecision::Approve)
        .expect_err("tail");
    assert_error(&error, ErrorCode::IoError, "tail_unavailable");
    let after = record(&state);
    assert_eq!(after.version, 3);
    assert!(after.fields == before.fields);
    assert!(after.fields.get("pending_audit") == Some(&JsonValue::Null));
    let records = state.audit.records.lock().expect("lock");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].seq, 5);
}

#[test]
fn g31_append_error_after_durable_append_recovers() {
    let (state, service) = fixture();
    *state.audit.fail_after_append.lock().expect("lock") = true;
    let error = decide_guidance(&service, "g1", "human:leader", GuidanceDecision::Approve)
        .expect_err("ambiguous append");
    assert_error(&error, ErrorCode::IoError, "append_ambiguous");
    let pending = record(&state);
    assert_pending(
        &pending,
        4,
        "guidance.decision/6731/4",
        5,
        "guidance.decide",
        "approved",
    );
    let events = state.audit.decision_events();
    assert_eq!(events.len(), 1);
    assert_event(
        &events[0],
        &pending,
        6,
        "guidance.decide",
        "approved",
        "guidance.decision/6731/4",
    );
    *state.audit.fail_after_append.lock().expect("lock") = false;
    let active = active_guidance(&service, "p1")
        .expect("recover")
        .expect("active");
    assert_eq!(active.status, GuidanceStatus::Approved);
    assert_cleared(&record(&state), 5, "approved", &["6"]);
    assert_eq!(state.audit.decision_events().len(), 1);
    assert_eq!(replay_guidance(&service).expect("again"), 0);
}

fn json_text(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "null".to_string(),
        JsonValue::Bool(value) => value.to_string(),
        JsonValue::Number(number) => match number {
            wefton_foundation::core_error::JsonNumber::Signed(value) => value.to_string(),
            wefton_foundation::core_error::JsonNumber::Unsigned(value) => value.to_string(),
            wefton_foundation::core_error::JsonNumber::Float(value) if value.is_finite() => {
                value.to_string()
            }
            wefton_foundation::core_error::JsonNumber::Float(_) => "null".to_string(),
        },
        JsonValue::String(text) => {
            let mut result = String::from("\"");
            for ch in text.chars() {
                match ch {
                    '"' => result.push_str("\\\""),
                    '\\' => result.push_str("\\\\"),
                    ch if ch <= '\u{1f}' => result.push_str(&format!("\\u{:04x}", ch as u32)),
                    ch => result.push(ch),
                }
            }
            result.push('"');
            result
        }
        JsonValue::Array(values) => format!(
            "[{}]",
            values.iter().map(json_text).collect::<Vec<_>>().join(",")
        ),
        JsonValue::Object(fields) => format!(
            "{{{}}}",
            fields
                .iter()
                .map(|(key, value)| {
                    format!("{}:{}", json_text(&json_str(key)), json_text(value))
                })
                .collect::<Vec<_>>()
                .join(",")
        ),
    }
}

#[test]
fn g31_held_secret_round_trip() {
    let synthetic = "sk\x2dABCDEFGHIJKLMNOPQRSTUVWX";
    let principal = format!("human:{synthetic}");
    let expected = wefton_foundation::redact::scrub_secrets(
        &principal,
        &wefton_foundation::redact::held_value_registry(),
    );
    assert!(expected != principal);
    let (state, service) = fixture();
    *state.audit.fail_append.lock().expect("lock") = true;
    let error =
        decide_guidance(&service, "g1", &principal, GuidanceDecision::Approve).expect_err("append");
    assert_error(&error, ErrorCode::IoError, "audit_unavailable");
    let pending = record(&state);
    let marker = pending.fields.get("pending_audit").expect("marker");
    let event = match marker {
        JsonValue::Object(fields) => fields.get("event").expect("event"),
        _ => panic!("invalid marker"),
    };
    assert!(matches!(event, JsonValue::Object(fields)
        if fields.get("actor") == Some(&json_str(&expected))));
    assert!(!json_text(event).contains(synthetic));
    *state.audit.fail_append.lock().expect("lock") = false;
    assert_eq!(replay_guidance(&service).expect("replay"), 1);
    let events = state.audit.decision_events();
    assert_eq!(events.len(), 1);
    assert!(events[0].actor == expected);
    let timestamp = events[0]
        .ts
        .duration_since(std::time::UNIX_EPOCH)
        .expect("timestamp");
    let appended = JsonValue::Object(BTreeMap::from([
        (
            "seq".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                events[0].seq,
            )),
        ),
        (
            "ts_seconds".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                timestamp.as_secs(),
            )),
        ),
        (
            "ts_nanos".to_string(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                u64::from(timestamp.subsec_nanos()),
            )),
        ),
        ("actor".to_string(), json_str(&events[0].actor)),
        ("action".to_string(), json_str(&events[0].action)),
        ("scope".to_string(), events[0].scope.clone()),
        (
            "correlationId".to_string(),
            events[0].correlation_id.clone(),
        ),
        ("data".to_string(), events[0].data.clone()),
        ("prev_hash".to_string(), json_str(&events[0].prev_hash)),
        ("hash".to_string(), json_str(&events[0].hash)),
    ]));
    assert!(!json_text(&appended).contains(synthetic));
}
