use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex};

use wefton_agents::guidance::{
    GuidanceDecision, GuidanceProposal, GuidanceStatus, active_guidance, decide_guidance,
    guidance_service, list_guidance, max_guidance_bytes, propose_guidance, replay_guidance,
    revoke_guidance, rollback_guidance,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError, error_code_text};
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
}

impl Default for MemStore {
    fn default() -> Self {
        Self {
            records: Mutex::new(BTreeMap::new()),
            fail_head_reads: false,
            fail_durable_updates: Mutex::new(false),
            lock: Arc::new((Mutex::new(false), Condvar::new())),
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
        let (guard, signal) = &*self.lock;
        let mut held = guard.lock().expect("lock");
        while *held {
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
struct MemAudit {
    records: Mutex<Vec<AuditRecord>>,
    fail_append: Mutex<bool>,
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
        Ok(self
            .records
            .lock()
            .expect("lock")
            .iter()
            .filter(|record| record.seq > after_seq)
            .cloned()
            .collect())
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

fn service() -> wefton_agents::guidance::GuidanceService {
    guidance_service(Arc::new(MemState {
        store: MemStore::default(),
        audit: MemAudit::default(),
    }))
}

fn service_with_evidence(evidence_ids: &[&str]) -> wefton_agents::guidance::GuidanceService {
    guidance_service(Arc::new(MemState {
        store: MemStore::default(),
        audit: audit_with_evidence(evidence_ids),
    }))
}

fn tracked_service() -> (Arc<MemState>, wefton_agents::guidance::GuidanceService) {
    let state = Arc::new(MemState {
        store: MemStore::default(),
        audit: audit_with_evidence(&["1"]),
    });
    let service = guidance_service(state.clone());
    (state, service)
}

fn reason(err: &WeftonError) -> Option<&str> {
    match err.details.get("reason") {
        Some(JsonValue::String(text)) => Some(text.as_str()),
        _ => None,
    }
}

fn valid_proposal() -> GuidanceProposal {
    GuidanceProposal {
        project_id: "project-alpha".to_string(),
        actor: "agent:worker".to_string(),
        text: "# Guidance\n\nDo the thing.".to_string(),
        evidence_refs: vec!["1".to_string()],
    }
}

#[test]
fn f3_guidance_limit() {
    assert_eq!(max_guidance_bytes(), 65_536);
}

#[test]
fn f3_guidance_no_evidence() {
    let service = service_with_evidence(&["1"]);
    let mut proposal = valid_proposal();
    proposal.evidence_refs.clear();
    let err = propose_guidance(&service, &proposal).expect_err("missing evidence");
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(reason(&err), Some("evidence_required"));
    assert_eq!(error_code_text(err.code), "INVALID_INPUT");
}

#[test]
fn f3_guidance_missing_evidence() {
    let service = service();
    let proposal = valid_proposal();
    let err = propose_guidance(&service, &proposal).expect_err("unknown evidence");
    assert_eq!(err.code, ErrorCode::NotFound);
    assert_eq!(reason(&err), Some("evidence_missing"));
    assert_eq!(error_code_text(err.code), "NOT_FOUND");
}

#[test]
fn f3_guidance_proposal_pending() {
    let service = service_with_evidence(&["1"]);
    let proposal = valid_proposal();
    let version = propose_guidance(&service, &proposal).expect("propose");
    assert_eq!(version.status, GuidanceStatus::Pending);
    assert_eq!(version.evidence_refs, proposal.evidence_refs);
    let versions = list_guidance(&service, &proposal.project_id).expect("list");
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0].version_id, version.version_id);
    assert_eq!(versions[0].status, GuidanceStatus::Pending);
    assert_eq!(versions[0].evidence_refs, proposal.evidence_refs);
}

#[test]
fn f3_guidance_stale_rollback() {
    let service = service_with_evidence(&["1", "2"]);
    let v1 = propose_guidance(
        &service,
        &GuidanceProposal {
            text: "version one".to_string(),
            ..valid_proposal()
        },
    )
    .expect("first");
    let v2 = propose_guidance(
        &service,
        &GuidanceProposal {
            text: "version two".to_string(),
            evidence_refs: vec!["2".to_string()],
            ..valid_proposal()
        },
    )
    .expect("second");
    assert_ne!(v1.version_id, v2.version_id);
    let err = rollback_guidance(&service, &v1.version_id, &v1.version_id).expect_err("stale");
    assert_eq!(err.code, ErrorCode::InvalidTransition);
    assert_eq!(reason(&err), Some("stale_base"));
}

#[test]
fn f3_guidance_rollback_pending() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
        audit: audit_with_evidence(&["1", "2"]),
    });
    let service = guidance_service(state.clone());
    let v1 = propose_guidance(
        &service,
        &GuidanceProposal {
            text: "rollback-target".to_string(),
            ..valid_proposal()
        },
    )
    .expect("first");
    let v2 = propose_guidance(
        &service,
        &GuidanceProposal {
            text: "rollback-head".to_string(),
            evidence_refs: vec!["2".to_string()],
            ..valid_proposal()
        },
    )
    .expect("second");
    let rolled = rollback_guidance(&service, &v2.version_id, &v1.version_id).expect("rollback");
    assert_eq!(rolled.status, GuidanceStatus::Pending);
    assert_eq!(rolled.content_hash, v1.content_hash);
    let target = state
        .store
        .get("guidance_versions", &v1.version_id)
        .expect("read")
        .expect("target");
    let copy = state
        .store
        .get("guidance_versions", &rolled.version_id)
        .expect("read")
        .expect("rollback");
    assert!(target.fields.get("text") == Some(&json_str("rollback-target")));
    assert!(copy.fields.get("text") == target.fields.get("text"));
    assert_ne!(rolled.version_id, v1.version_id);
    assert_ne!(rolled.version_id, v2.version_id);
}

#[test]
fn f3_guidance_active_approved() {
    let service = service_with_evidence(&["1"]);
    let pending = propose_guidance(&service, &valid_proposal()).expect("propose");
    assert_eq!(pending.status, GuidanceStatus::Pending);
    assert!(
        active_guidance(&service, &pending.project_id)
            .expect("active")
            .is_none()
    );
    let approved = decide_guidance(
        &service,
        &pending.version_id,
        "human:leader",
        GuidanceDecision::Approve,
    )
    .expect("decide");
    assert_eq!(approved.status, GuidanceStatus::Approved);
    assert_eq!(replay_guidance(&service).expect("replay"), 0);
    let active = active_guidance(&service, &pending.project_id)
        .expect("active")
        .expect("approved");
    assert_eq!(active.version_id, pending.version_id);
}

#[test]
fn f3_guidance_approve_audit() {
    let (state, service) = tracked_service();
    let pending = propose_guidance(&service, &valid_proposal()).expect("propose");
    *state.audit.fail_append.lock().expect("lock") = true;
    let error = decide_guidance(
        &service,
        &pending.version_id,
        "human:leader",
        GuidanceDecision::Approve,
    )
    .expect_err("audit failure");
    assert_eq!(error.code, ErrorCode::IoError);
    let error = active_guidance(&service, &pending.project_id).expect_err("pending audit");
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(reason(&error), Some("audit_unavailable"));
    assert_eq!(state.audit.decision_events().len(), 0);
    *state.audit.fail_append.lock().expect("lock") = false;
    assert_eq!(replay_guidance(&service).expect("replay"), 1);
    let active = active_guidance(&service, &pending.project_id)
        .expect("active")
        .expect("approved");
    assert_eq!(active.version_id, pending.version_id);
    assert_eq!(active.status, GuidanceStatus::Approved);
    {
        let events = state.audit.decision_events();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].action, "guidance.decide");
        assert!(matches!(&events[0].data, JsonValue::Object(fields)
            if fields.get("guidanceId") == Some(&json_str(&pending.version_id))
                && matches!(fields.get("decisionEventId"), Some(JsonValue::String(id)) if !id.is_empty())));
    }
    assert_eq!(replay_guidance(&service).expect("replay again"), 0);
    assert_eq!(state.audit.decision_events().len(), 1);
}

fn pending_version() -> (wefton_agents::guidance::GuidanceService, String, String) {
    let service = service_with_evidence(&["1"]);
    let version = propose_guidance(&service, &valid_proposal()).expect("propose");
    (
        service,
        version.project_id.clone(),
        version.version_id.clone(),
    )
}

fn approved_durable() -> (wefton_agents::guidance::GuidanceService, String, String) {
    let (service, project_id, version_id) = pending_version();
    decide_guidance(
        &service,
        &version_id,
        "human:leader",
        GuidanceDecision::Approve,
    )
    .expect("decide");
    assert_eq!(replay_guidance(&service).expect("replay"), 0);
    (service, project_id, version_id)
}

#[test]
fn edge_guidance_service_bind() {
    let svc = service_with_evidence(&["1"]);
    let version = propose_guidance(&svc, &valid_proposal()).expect("bound");
    assert_eq!(version.status, GuidanceStatus::Pending);
    assert_eq!(version.evidence_refs, vec!["1".to_string()]);
}

#[test]
fn edge_guidance_service_store_error() {
    let svc = guidance_service(Arc::new(MemState {
        store: MemStore {
            fail_head_reads: true,
            ..MemStore::default()
        },
        audit: audit_with_evidence(&["1"]),
    }));
    let mut proposal = valid_proposal();
    proposal.evidence_refs = vec!["1".to_string()];
    let err = propose_guidance(&svc, &proposal).expect_err("io");
    assert_eq!(err.code, ErrorCode::IoError);
}

#[test]
fn edge_propose_service_ok() {
    let service = service_with_evidence(&["1"]);
    let version = propose_guidance(&service, &valid_proposal()).expect("ok");
    assert_eq!(version.status, GuidanceStatus::Pending);
}

#[test]
fn edge_propose_store_get_error() {
    let svc = guidance_service(Arc::new(MemState {
        store: MemStore {
            fail_head_reads: true,
            ..MemStore::default()
        },
        audit: audit_with_evidence(&["1"]),
    }));
    let mut proposal = valid_proposal();
    proposal.evidence_refs = vec!["1".to_string()];
    let err = propose_guidance(&svc, &proposal).expect_err("io");
    assert_eq!(err.code, ErrorCode::IoError);
}

#[test]
fn edge_propose_text_under_limit() {
    let service = service_with_evidence(&["1"]);
    let proposal = valid_proposal();
    let version = propose_guidance(&service, &proposal).expect("under limit");
    assert_eq!(version.status, GuidanceStatus::Pending);
}

#[test]
fn edge_propose_text_at_limit() {
    let service = service_with_evidence(&["1"]);
    let mut proposal = valid_proposal();
    proposal.text = "x".repeat(max_guidance_bytes());
    let version = propose_guidance(&service, &proposal).expect("at limit");
    assert_eq!(version.status, GuidanceStatus::Pending);
}

#[test]
fn edge_propose_text_over_limit() {
    let service = service_with_evidence(&["1"]);
    let mut proposal = valid_proposal();
    proposal.text = "x".repeat(max_guidance_bytes() + 1);
    let err = propose_guidance(&service, &proposal).expect_err("limit");
    assert_eq!(err.code, ErrorCode::InvalidInput);
}

#[test]
fn edge_propose_text_empty() {
    let service = service_with_evidence(&["1"]);
    let proposal = GuidanceProposal {
        text: String::new(),
        ..valid_proposal()
    };
    assert_eq!(
        propose_guidance(&service, &proposal).expect("empty").status,
        GuidanceStatus::Pending
    );
}

#[test]
fn edge_propose_field_table() {
    struct Case {
        name: &'static str,
        project: bool,
        value: &'static str,
        expect: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "edge_propose_empty_project_id",
            project: true,
            value: "",
            expect: "project",
        },
        Case {
            name: "edge_propose_whitespace_project_id",
            project: true,
            value: "   ",
            expect: "ws project",
        },
        Case {
            name: "edge_propose_new_project",
            project: true,
            value: "brand-new",
            expect: "new project",
        },
        Case {
            name: "edge_propose_empty_actor",
            project: false,
            value: "",
            expect: "empty actor",
        },
        Case {
            name: "edge_propose_whitespace_actor",
            project: false,
            value: "  ",
            expect: "ws actor",
        },
    ];
    for case in CASES {
        let _case_name = crate::CaseName(case.name);
        let service = service_with_evidence(&["1"]);
        let proposal = if case.project {
            GuidanceProposal {
                project_id: case.value.to_string(),
                ..valid_proposal()
            }
        } else {
            GuidanceProposal {
                actor: case.value.to_string(),
                ..valid_proposal()
            }
        };
        let version = propose_guidance(&service, &proposal).expect(case.expect);
        assert_eq!(
            version.status,
            GuidanceStatus::Pending,
            "case {}",
            case.name
        );
    }
}

#[test]
fn edge_decide_service_ok() {
    let (state, service) = tracked_service();
    let pending = propose_guidance(&service, &valid_proposal()).expect("propose");
    let decided = decide_guidance(
        &service,
        &pending.version_id,
        "human:leader",
        GuidanceDecision::Approve,
    )
    .expect("decide");
    assert_eq!(decided.status, GuidanceStatus::Approved);
    let events = state.audit.decision_events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].action, "guidance.decide");
    assert!(matches!(&events[0].data, JsonValue::Object(fields)
        if fields.get("guidanceId") == Some(&json_str(&pending.version_id))));
    assert_eq!(replay_guidance(&service).expect("replay"), 0);
    assert_eq!(state.audit.decision_events().len(), 1);
}

#[test]
fn edge_decide_model_principal_is_refused() {
    let (state, service) = tracked_service();
    let pending = propose_guidance(&service, &valid_proposal()).expect("propose");
    assert!(
        decide_guidance(
            &service,
            &pending.version_id,
            "model:atlas",
            GuidanceDecision::Approve,
        )
        .is_err()
    );
    assert_eq!(state.audit.decision_events().len(), 0);
    assert!(revoke_guidance(&service, &pending.version_id, "model:atlas").is_err());
}

#[test]
fn edge_decide_empty_version() {
    let (service, _, _) = pending_version();
    let err = decide_guidance(&service, "", "human:leader", GuidanceDecision::Approve)
        .expect_err("missing");
    assert_eq!(err.code, ErrorCode::NotFound);
}

#[test]
fn edge_decide_whitespace_version() {
    let (service, _, _) = pending_version();
    let err = decide_guidance(&service, "  ", "human:leader", GuidanceDecision::Approve)
        .expect_err("missing");
    assert_eq!(err.code, ErrorCode::NotFound);
}

#[test]
fn edge_decide_unknown_version() {
    let (service, _, _) = pending_version();
    let err = decide_guidance(
        &service,
        "guidance_missing",
        "human:leader",
        GuidanceDecision::Approve,
    )
    .expect_err("missing");
    assert_eq!(err.code, ErrorCode::NotFound);
}

#[test]
fn edge_decide_principal_table() {
    const CASES: &[(&str, &str)] = &[
        ("edge_decide_forbidden_principal", "robot:1"),
        ("edge_decide_agent_principal_forbidden", "agent:other"),
        ("edge_decide_empty_principal", ""),
        ("edge_decide_whitespace_principal", "   "),
    ];
    for (name, principal) in CASES {
        let _case_name = crate::CaseName(name);
        let (service, _, version_id) = pending_version();
        let err = decide_guidance(&service, &version_id, principal, GuidanceDecision::Approve)
            .expect_err("forbidden");
        assert_eq!(err.code, ErrorCode::Forbidden, "case {name}");
        assert_eq!(reason(&err), Some("not_decider"), "case {name}");
    }
}

#[test]
fn edge_active_service_ok() {
    let (service, project_id, _) = approved_durable();
    assert!(
        active_guidance(&service, &project_id)
            .expect("active")
            .is_some()
    );
}

#[test]
fn edge_active_empty_project() {
    let service = service();
    assert!(active_guidance(&service, "").expect("empty").is_none());
}

#[test]
fn edge_active_whitespace_project() {
    let service = service();
    assert!(active_guidance(&service, "  ").expect("ws").is_none());
}

#[test]
fn edge_active_unknown_project() {
    let service = service();
    assert!(
        active_guidance(&service, "nope")
            .expect("unknown")
            .is_none()
    );
}

#[test]
fn edge_rollback_service_ok() {
    let service = service_with_evidence(&["1", "2"]);
    let v1 = propose_guidance(&service, &valid_proposal()).expect("v1");
    let v2 = propose_guidance(
        &service,
        &GuidanceProposal {
            text: "next".to_string(),
            evidence_refs: vec!["2".to_string()],
            ..valid_proposal()
        },
    )
    .expect("v2");
    let rolled = rollback_guidance(&service, &v2.version_id, &v1.version_id).expect("rb");
    assert_eq!(rolled.status, GuidanceStatus::Pending);
}

#[test]
fn edge_rollback_target_ok() {
    let service = service_with_evidence(&["1", "2"]);
    let v1 = propose_guidance(&service, &valid_proposal()).expect("v1");
    let v2 = propose_guidance(
        &service,
        &GuidanceProposal {
            text: "next".to_string(),
            evidence_refs: vec!["2".to_string()],
            ..valid_proposal()
        },
    )
    .expect("v2");
    let rolled = rollback_guidance(&service, &v2.version_id, &v1.version_id).expect("rb");
    assert_eq!(rolled.content_hash, v1.content_hash);
}

#[test]
fn edge_rollback_id_table() {
    struct Case {
        name: &'static str,
        target: bool,
        id: &'static str,
    }
    const CASES: &[Case] = &[
        Case {
            name: "edge_rollback_empty_version",
            target: false,
            id: "",
        },
        Case {
            name: "edge_rollback_whitespace_version",
            target: false,
            id: "  ",
        },
        Case {
            name: "edge_rollback_unknown_version",
            target: false,
            id: "missing",
        },
        Case {
            name: "edge_rollback_empty_target",
            target: true,
            id: "",
        },
        Case {
            name: "edge_rollback_whitespace_target",
            target: true,
            id: "  ",
        },
        Case {
            name: "edge_rollback_unknown_target",
            target: true,
            id: "missing",
        },
    ];
    for case in CASES {
        let _case_name = crate::CaseName(case.name);
        let service = service_with_evidence(&["1"]);
        let err = if case.target {
            let v1 = propose_guidance(&service, &valid_proposal()).expect("v1");
            rollback_guidance(&service, &v1.version_id, case.id).expect_err("target")
        } else {
            rollback_guidance(&service, case.id, "x").expect_err("missing")
        };
        assert_eq!(err.code, ErrorCode::NotFound, "case {}", case.name);
    }
}

#[test]
fn edge_list_guidance_project() {
    let (service, project_id, _) = pending_version();
    let list = list_guidance(&service, &project_id).expect("list");
    assert_eq!(list.len(), 1);
}

#[test]
fn edge_list_guidance_unknown() {
    let service = service();
    assert!(list_guidance(&service, "unknown").expect("list").is_empty());
}

#[test]
fn edge_list_empty_project() {
    let service = service();
    assert!(list_guidance(&service, "").expect("list").is_empty());
}

#[test]
fn edge_list_whitespace_project() {
    let service = service();
    assert!(list_guidance(&service, "  ").expect("list").is_empty());
}

#[test]
fn edge_replay_once() {
    let (state, service) = tracked_service();
    let pending = propose_guidance(&service, &valid_proposal()).expect("propose");
    *state.audit.fail_append.lock().expect("lock") = true;
    assert_eq!(
        decide_guidance(
            &service,
            &pending.version_id,
            "human:leader",
            GuidanceDecision::Approve
        )
        .expect_err("audit")
        .code,
        ErrorCode::IoError
    );
    *state.audit.fail_append.lock().expect("lock") = false;
    assert_eq!(replay_guidance(&service).expect("replay"), 1);
}

#[test]
fn edge_replay_none() {
    let service = service();
    assert_eq!(replay_guidance(&service).expect("replay"), 0);
}

#[test]
fn edge_revoke_guidance_ok() {
    let (service, _, version_id) = approved_durable();
    let revoked = revoke_guidance(&service, &version_id, "human:leader").expect("revoke");
    assert_eq!(revoked.status, GuidanceStatus::Revoked);
}

#[test]
fn edge_revoke_version_table() {
    const CASES: &[(&str, &str)] = &[
        ("edge_revoke_empty_version", ""),
        ("edge_revoke_whitespace_version", "  "),
        ("edge_revoke_unknown_version", "nope"),
    ];
    for (name, version) in CASES {
        let _case_name = crate::CaseName(name);
        let (service, _, _) = approved_durable();
        let err = revoke_guidance(&service, version, "human:leader").expect_err("missing");
        assert_eq!(err.code, ErrorCode::NotFound, "case {name}");
    }
}

#[test]
fn edge_revoke_principal_table() {
    const CASES: &[(&str, &str)] = &[
        ("edge_revoke_forbidden_principal", "bot:1"),
        ("edge_revoke_empty_principal", ""),
        ("edge_revoke_whitespace_principal", "  "),
    ];
    for (name, principal) in CASES {
        let _case_name = crate::CaseName(name);
        let (service, _, version_id) = approved_durable();
        let err = revoke_guidance(&service, &version_id, principal).expect_err("forbidden");
        assert_eq!(err.code, ErrorCode::Forbidden, "case {name}");
        assert_eq!(reason(&err), Some("not_decider"), "case {name}");
    }
}

#[test]
fn edge_fake_port_extensions() {
    let state = MemState {
        store: MemStore::default(),
        audit: MemAudit::default(),
    };
    assert!(
        state
            .project_store("project-alpha")
            .expect("project store")
            .get("missing", "missing")
            .expect("get")
            .is_none()
    );
    let audit = MemAudit::default();
    assert!(audit.read_tail(1, &mut |_| {}).expect("tail").is_empty());
    assert!(audit.read_since(0, &mut |_| {}).expect("since").is_empty());
    assert!(!MemFs.readable_dir(Path::new("missing")).expect("readable"));
    assert!(matches!(
        MemFs.entry_stat(Path::new("missing")),
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            ..
        })
    ));
    assert_eq!(
        MemFs
            .real_path(Path::new("missing"))
            .expect_err("real path")
            .code,
        ErrorCode::Unsupported
    );
}

#[test]
fn edge_active_newest_in_both_approval_orders() {
    for reverse in [false, true] {
        let service = service_with_evidence(&["1"]);
        let first = propose_guidance(&service, &valid_proposal()).expect("first");
        let second = propose_guidance(&service, &valid_proposal()).expect("second");
        let order = if reverse {
            [&second, &first]
        } else {
            [&first, &second]
        };
        for version in order {
            decide_guidance(
                &service,
                &version.version_id,
                "human:leader",
                GuidanceDecision::Approve,
            )
            .expect("approve");
        }
        assert_eq!(replay_guidance(&service).expect("replay"), 0);
        let active = active_guidance(&service, &first.project_id)
            .expect("active")
            .expect("version");
        assert_eq!(active.version_id, second.version_id);
    }
}

#[test]
fn edge_repeated_decision_completes_once() {
    let (state, service) = tracked_service();
    let pending = propose_guidance(&service, &valid_proposal()).expect("propose");
    let decide = || {
        decide_guidance(
            &service,
            &pending.version_id,
            "human:leader",
            GuidanceDecision::Approve,
        )
    };
    *state.audit.fail_append.lock().expect("lock") = true;
    assert_eq!(
        decide().expect_err("audit failure").code,
        ErrorCode::IoError
    );
    let error = active_guidance(&service, &pending.project_id).expect_err("pending audit");
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(reason(&error), Some("audit_unavailable"));
    *state.audit.fail_append.lock().expect("lock") = false;
    let completed = decide().expect("repeat");
    assert_eq!(completed.status, GuidanceStatus::Approved);
    assert_eq!(
        active_guidance(&service, &pending.project_id)
            .expect("active")
            .expect("version")
            .version_id,
        pending.version_id
    );
    assert_eq!(decide().expect("again"), completed);
    assert_eq!(state.audit.decision_events().len(), 1);
    assert_eq!(replay_guidance(&service).expect("no remaining evidence"), 0);
    let err = decide_guidance(
        &service,
        &pending.version_id,
        "human:leader",
        GuidanceDecision::Deny,
    )
    .expect_err("different decision");
    assert_eq!(err.code, ErrorCode::InvalidTransition);
}

#[test]
fn edge_revoke_audit_replay() {
    let (state, service) = tracked_service();
    let pending = propose_guidance(&service, &valid_proposal()).expect("propose");
    decide_guidance(
        &service,
        &pending.version_id,
        "human:leader",
        GuidanceDecision::Approve,
    )
    .expect("approve");
    *state.audit.fail_append.lock().expect("lock") = true;
    assert_eq!(
        revoke_guidance(&service, &pending.version_id, "human:leader")
            .expect_err("audit failure")
            .code,
        ErrorCode::IoError
    );
    let error = active_guidance(&service, &pending.project_id).expect_err("pending audit");
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(reason(&error), Some("audit_unavailable"));
    *state.audit.fail_append.lock().expect("lock") = false;
    assert_eq!(replay_guidance(&service).expect("replay"), 1);
    let events = state.audit.decision_events();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].action, "guidance.decide");
    assert_eq!(events[1].action, "guidance.revoke");
    drop(events);
    assert_eq!(replay_guidance(&service).expect("replay again"), 0);
    assert_eq!(state.audit.decision_events().len(), 2);
}

#[test]
fn edge_replay_existing_decision_event() {
    let (state, service) = tracked_service();
    let pending = propose_guidance(&service, &valid_proposal()).expect("propose");
    *state.store.fail_durable_updates.lock().expect("lock") = true;
    assert_eq!(
        decide_guidance(
            &service,
            &pending.version_id,
            "human:leader",
            GuidanceDecision::Approve
        )
        .expect_err("marker failure")
        .code,
        ErrorCode::IoError
    );
    let error = active_guidance(&service, &pending.project_id).expect_err("pending audit");
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(reason(&error), Some("store_update_failed"));
    assert_eq!(state.audit.decision_events().len(), 1);
    *state.store.fail_durable_updates.lock().expect("lock") = false;
    assert_eq!(replay_guidance(&service).expect("replay"), 1);
    assert_eq!(state.audit.decision_events().len(), 1);
    assert_eq!(replay_guidance(&service).expect("again"), 0);
    assert_eq!(
        active_guidance(&service, &pending.project_id)
            .expect("active")
            .expect("approved")
            .version_id,
        pending.version_id
    );
}

#[test]
fn edge_evidence_requires_audit_record() {
    let state = Arc::new(MemState {
        store: MemStore::default(),
        audit: MemAudit::default(),
    });
    state
        .store
        .insert(
            "guidance_evidence",
            &InsertRecord {
                id: "1".to_string(),
                fields: BTreeMap::new(),
            },
        )
        .expect("fixture");
    let service = guidance_service(state);
    let error = propose_guidance(&service, &valid_proposal()).expect_err("missing audit event");
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(reason(&error), Some("evidence_missing"));
}
