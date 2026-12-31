use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use wefton_agents::prompt_ab::{
    OptimizationOp, OptimizationStatus, RollbackVerification, apply, reviewer_independent,
    rollback_verification_minutes,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AdvisoryLock, InsertRecord, LockOptions, StorePort, StoredRecord, VersionedPatch,
};

#[derive(Clone)]
struct FakeStore {
    data: Arc<Mutex<BTreeMap<String, BTreeMap<String, StoredRecord>>>>,
    versions: Arc<Mutex<BTreeMap<String, u64>>>,
}

impl FakeStore {
    fn new() -> Self {
        Self {
            data: Arc::new(Mutex::new(BTreeMap::new())),
            versions: Arc::new(Mutex::new(BTreeMap::new())),
        }
    }

    fn next_version(&self, collection: &str, id: &str) -> u64 {
        let key = format!("{}:{}", collection, id);
        let mut versions = self.versions.lock().unwrap();
        let v = versions.get(&key).copied().unwrap_or(0) + 1;
        versions.insert(key, v);
        v
    }
}

impl StorePort for FakeStore {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        let data = self.data.lock().unwrap();
        Ok(data.get(collection).and_then(|c| c.get(id)).cloned())
    }

    fn list(
        &self,
        collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        let data = self.data.lock().unwrap();
        Ok(data
            .get(collection)
            .map(|c| c.values().cloned().collect())
            .unwrap_or_default())
    }

    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<wefton_state_ports::store::DurableCommit<StoredRecord>, WeftonError> {
        let mut data = self.data.lock().unwrap();
        let collection_map = data.entry(collection.to_string()).or_default();
        let version = self.next_version(collection, &record.id);
        let stored = StoredRecord {
            id: record.id.clone(),
            version,
            fields: record.fields.clone(),
        };
        collection_map.insert(record.id.clone(), stored.clone());
        Ok(wefton_state_ports::store::DurableCommit { value: stored })
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<wefton_state_ports::store::DurableCommit<StoredRecord>, WeftonError> {
        let mut data = self.data.lock().unwrap();
        let collection_map = data.get_mut(collection).ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "Collection not found".to_string(),
            details: BTreeMap::new(),
        })?;
        let record = collection_map.get_mut(id).ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "Record not found".to_string(),
            details: BTreeMap::new(),
        })?;

        if let Some(expected) = expected_version
            && record.version != expected
        {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "Version mismatch".to_string(),
                details: BTreeMap::new(),
            });
        }

        let mut updated = record.clone();
        let result = mutator(&mut updated)?;
        if let Some(mut new_record) = result {
            new_record.version = self.next_version(collection, id);
            collection_map.insert(id.to_string(), new_record.clone());
            Ok(wefton_state_ports::store::DurableCommit { value: new_record })
        } else {
            Ok(wefton_state_ports::store::DurableCommit {
                value: record.clone(),
            })
        }
    }

    fn update_many(
        &self,
        _collection: &str,
        _patches: &[VersionedPatch],
    ) -> Result<wefton_state_ports::store::DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "update_many not implemented in fake".to_string(),
            details: BTreeMap::new(),
        })
    }

    fn delete(
        &self,
        collection: &str,
        id: &str,
        _expected_version: Option<u64>,
    ) -> Result<wefton_state_ports::store::DurableCommit<bool>, WeftonError> {
        let mut data = self.data.lock().unwrap();
        let collection_map = data.get_mut(collection).ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "Collection not found".to_string(),
            details: BTreeMap::new(),
        })?;
        let existed = collection_map.remove(id).is_some();
        Ok(wefton_state_ports::store::DurableCommit { value: existed })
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
    ) -> Result<wefton_state_ports::store::DurableCommit<Vec<String>>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "archive_and_prune not implemented in fake".to_string(),
            details: BTreeMap::new(),
        })
    }

    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        Err(WeftonError {
            code: ErrorCode::Unsupported,
            message: "acquire_file_lock not implemented in fake".to_string(),
            details: BTreeMap::new(),
        })
    }
}

fn get_string_field(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    fields.get(key).and_then(|v| match v {
        JsonValue::String(s) => Some(s.clone()),
        _ => None,
    })
}

fn make_propose_op() -> OptimizationOp {
    OptimizationOp::Propose {
        project_id: "proj1".to_string(),
        actor: "actor1".to_string(),
        change_id: "change1".to_string(),
        artifact: "artifact1".to_string(),
        baseline: "baseline1".to_string(),
        candidate: "candidate1".to_string(),
        evidence: vec!["evidence1".to_string(), "evidence2".to_string()],
    }
}

fn make_evaluate_op(key: &str) -> OptimizationOp {
    OptimizationOp::Evaluate {
        project_id: "proj1".to_string(),
        actor: "actor1".to_string(),
        change_id: "change1".to_string(),
        dataset: "dataset1".to_string(),
        key: key.to_string(),
    }
}

fn make_adopt_op(key: &str) -> OptimizationOp {
    OptimizationOp::Adopt {
        project_id: "proj1".to_string(),
        actor: "actor1".to_string(),
        change_id: "change1".to_string(),
        key: key.to_string(),
    }
}

fn make_status_op() -> OptimizationOp {
    OptimizationOp::Status {
        project_id: "proj1".to_string(),
        actor: "actor1".to_string(),
        change_id: "change1".to_string(),
    }
}

fn fixed_time() -> std::time::SystemTime {
    std::time::UNIX_EPOCH + std::time::Duration::new(42, 0)
}

fn setup_proposal_and_evaluate(store: &FakeStore) {
    let propose = make_propose_op();
    apply(&propose, store, fixed_time()).expect("propose should succeed");
    let evaluate = make_evaluate_op("key1");
    apply(&evaluate, store, fixed_time()).expect("evaluate should succeed");
}

#[test]
fn a4_prompt_ab_rollback_bound() {
    assert_eq!(rollback_verification_minutes(), 30);
}

#[test]
fn t04_prompt_ab_vendors() {
    assert!(reviewer_independent(
        "reviewer1",
        "proposer1",
        &["author1".to_string()],
        Some("v2"),
        &[Some("v1".to_string())]
    ));
    assert!(reviewer_independent(
        "reviewer2",
        "proposer2",
        &["author2".to_string()],
        Some("v1"),
        &[Some("v2".to_string())]
    ));
}

#[test]
fn reviewer_dependent_table() {
    struct Case {
        name: &'static str,
        reviewer: &'static str,
        proposer: &'static str,
        authors: &'static [&'static str],
        vendor: Option<&'static str>,
    }
    const CASES: &[Case] = &[
        Case {
            name: "t04_prompt_ab_same_vendor",
            reviewer: "reviewer1",
            proposer: "proposer1",
            authors: &["author1"],
            vendor: Some("v1"),
        },
        Case {
            name: "t04_prompt_ab_unknown_vendor",
            reviewer: "reviewer1",
            proposer: "proposer1",
            authors: &["author1"],
            vendor: None,
        },
        Case {
            name: "a3_prompt_ab_same_author",
            reviewer: "reviewer1",
            proposer: "proposer1",
            authors: &["reviewer1"],
            vendor: Some("v2"),
        },
        Case {
            name: "a3_prompt_ab_proposer",
            reviewer: "proposer1",
            proposer: "proposer1",
            authors: &["author1"],
            vendor: Some("v2"),
        },
        Case {
            name: "a3_prompt_ab_unknown_reviewer",
            reviewer: "reviewer1",
            proposer: "proposer1",
            authors: &["author1"],
            vendor: None,
        },
    ];
    for case in CASES {
        let _case_name = crate::CaseName(case.name);
        let authors: Vec<String> = case.authors.iter().map(|s| s.to_string()).collect();
        let versions = vec![Some("v1".to_string())];
        assert!(
            !reviewer_independent(
                case.reviewer,
                case.proposer,
                &authors,
                case.vendor,
                &versions
            ),
            "case {}",
            case.name
        );
    }
}

#[test]
fn a2_prompt_ab_multiple_vendors() {
    assert!(reviewer_independent(
        "reviewer1",
        "proposer1",
        &["author1".to_string(), "author2".to_string()],
        Some("v3"),
        &[Some("v1".to_string()), Some("v2".to_string())]
    ));
}

#[test]
fn adoption_refuses_non_ready_without_writes() {
    for state in ["EVALUATING", "REFUSED", "NO-GAIN"] {
        let store = FakeStore::new();
        setup_proposal_and_evaluate(&store);
        let record = store
            .get("optimizations", "change1-proposal")
            .unwrap()
            .unwrap();
        store
            .update(
                "optimizations",
                "change1-proposal",
                Some(record.version),
                &mut |record| {
                    record
                        .fields
                        .insert("status".to_string(), JsonValue::String(state.to_string()));
                    Ok(Some(record.clone()))
                },
            )
            .unwrap();
        let error = apply(&make_adopt_op("key1"), &store, fixed_time()).unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert!(
            store
                .get("active_artifact", "proj1-active")
                .unwrap()
                .is_none()
        );
        assert!(store.get("adoptions", "key1-adoption").unwrap().is_none());
    }
}

#[test]
fn ready_adoption_fails_closed_without_atomic_channel() {
    let store = FakeStore::new();
    setup_proposal_and_evaluate(&store);
    let record = store
        .get("optimizations", "change1-proposal")
        .unwrap()
        .unwrap();
    store
        .update(
            "optimizations",
            "change1-proposal",
            Some(record.version),
            &mut |record| {
                record
                    .fields
                    .insert("status".to_string(), JsonValue::String("READY".to_string()));
                Ok(Some(record.clone()))
            },
        )
        .unwrap();
    let mut fields = BTreeMap::new();
    fields.insert(
        "artifact_id".to_string(),
        JsonValue::String("baseline1".to_string()),
    );
    store
        .insert(
            "active_artifact",
            &InsertRecord {
                id: "proj1-active".to_string(),
                fields,
            },
        )
        .unwrap();
    let before_active = store
        .get("active_artifact", "proj1-active")
        .unwrap()
        .unwrap();
    let before_proposal = store
        .get("optimizations", "change1-proposal")
        .unwrap()
        .unwrap();
    let error = apply(&make_adopt_op("key1"), &store, fixed_time()).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(store.get("adoptions", "key1-adoption").unwrap().is_none());
    let active = store
        .get("active_artifact", "proj1-active")
        .unwrap()
        .unwrap();
    assert_eq!(
        get_string_field(&active.fields, "artifact_id").as_deref(),
        Some("baseline1")
    );
    assert!(active == before_active);
    let after_proposal = store
        .get("optimizations", "change1-proposal")
        .unwrap()
        .unwrap();
    assert!(after_proposal == before_proposal);
}

#[test]
fn status_unknown_change_is_not_found() {
    let store = FakeStore::new();
    let error = apply(&make_status_op(), &store, fixed_time()).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
}

#[test]
fn status_reads_rollback_pending() {
    let store = FakeStore::new();
    setup_proposal_and_evaluate(&store);
    let proposal = store
        .get("optimizations", "change1-proposal")
        .unwrap()
        .unwrap();
    store
        .update(
            "optimizations",
            "change1-proposal",
            Some(proposal.version),
            &mut |record| {
                record
                    .fields
                    .insert("status".into(), JsonValue::String("ROLLED-BACK".into()));
                record
                    .fields
                    .insert("verification".into(), JsonValue::String("PENDING".into()));
                Ok(Some(record.clone()))
            },
        )
        .unwrap();
    let status = apply(&make_status_op(), &store, fixed_time()).unwrap();
    assert_eq!(status.status, OptimizationStatus::RolledBack);
    assert_eq!(status.verification, Some(RollbackVerification::Pending));
}

#[test]
fn evaluate_refuses_completed_proposal() {
    let store = FakeStore::new();
    setup_proposal_and_evaluate(&store);
    let proposal = store
        .get("optimizations", "change1-proposal")
        .unwrap()
        .unwrap();
    store
        .update(
            "optimizations",
            "change1-proposal",
            Some(proposal.version),
            &mut |record| {
                record
                    .fields
                    .insert("status".into(), JsonValue::String("ADOPTED".into()));
                Ok(Some(record.clone()))
            },
        )
        .unwrap();
    let error = apply(&make_evaluate_op("key1"), &store, fixed_time()).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
}

#[test]
fn propose_and_evaluate_lifecycle() {
    let store = FakeStore::new();
    let proposed = apply(&make_propose_op(), &store, fixed_time()).unwrap();
    assert_eq!(proposed.status, OptimizationStatus::Proposed);
    let evaluating = apply(&make_evaluate_op("key1"), &store, fixed_time()).unwrap();
    assert_eq!(evaluating.status, OptimizationStatus::Evaluating);
}

#[test]
fn proposal_empty_change_id_is_invalid() {
    let store = FakeStore::new();
    let mut op = make_propose_op();
    if let OptimizationOp::Propose { change_id, .. } = &mut op {
        change_id.clear();
    }
    let error = apply(&op, &store, fixed_time()).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "Project, actor and change are required");
}

#[test]
fn proposal_whitespace_change_id_is_invalid() {
    let store = FakeStore::new();
    let mut op = make_propose_op();
    if let OptimizationOp::Propose { change_id, .. } = &mut op {
        *change_id = "  ".to_string();
    }
    let error = apply(&op, &store, fixed_time()).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(error.message, "Project, actor and change are required");
}

#[test]
fn proposal_empty_evidence_is_invalid() {
    let store = FakeStore::new();
    let mut op = make_propose_op();
    if let OptimizationOp::Propose { evidence, .. } = &mut op {
        evidence.clear();
    }
    let error = apply(&op, &store, fixed_time()).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.message,
        "Proposal requires artifact, baseline, candidate and evidence"
    );
}

#[test]
fn proposal_accepts_non_ascii_actor() {
    let store = FakeStore::new();
    let mut op = make_propose_op();
    if let OptimizationOp::Propose { actor, .. } = &mut op {
        *actor = "演員".to_string();
    }
    let status = apply(&op, &store, fixed_time()).unwrap();
    assert_eq!(status.status, OptimizationStatus::Proposed);
}

#[test]
fn status_existing_change_is_found() {
    let store = FakeStore::new();
    apply(&make_propose_op(), &store, fixed_time()).unwrap();
    let status = apply(&make_status_op(), &store, fixed_time()).unwrap();
    assert_eq!(status.status, OptimizationStatus::Proposed);
}

#[test]
fn status_different_unknown_change_is_not_found() {
    let store = FakeStore::new();
    apply(&make_propose_op(), &store, fixed_time()).unwrap();
    let mut op = make_status_op();
    if let OptimizationOp::Status { change_id, .. } = &mut op {
        *change_id = "unknown".to_string();
    }
    let error = apply(&op, &store, fixed_time()).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.message, "Proposal not found");
}

#[test]
fn evaluate_existing_proposal_succeeds() {
    let store = FakeStore::new();
    apply(&make_propose_op(), &store, fixed_time()).unwrap();
    let status = apply(&make_evaluate_op("key1"), &store, fixed_time()).unwrap();
    assert_eq!(status.status, OptimizationStatus::Evaluating);
}

#[test]
fn evaluate_missing_proposal_is_not_found() {
    let store = FakeStore::new();
    let error = apply(&make_evaluate_op("key1"), &store, fixed_time()).unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.message, "Proposal not found");
}

#[test]
fn duplicate_recorded_adoption_returns_adopted() {
    let store = FakeStore::new();
    apply(&make_propose_op(), &store, fixed_time()).unwrap();
    let mut fields = BTreeMap::new();
    for (name, value) in [
        ("project_id", "proj1"),
        ("change_id", "change1"),
        ("actor", "actor1"),
        ("baseline", "baseline1"),
        ("candidate", "candidate1"),
    ] {
        fields.insert(name.to_string(), JsonValue::String(value.to_string()));
    }
    store
        .insert(
            "adoptions",
            &InsertRecord {
                id: "key1-adoption".to_string(),
                fields,
            },
        )
        .unwrap();
    let mut active_fields = BTreeMap::new();
    active_fields.insert(
        "artifact_id".to_string(),
        JsonValue::String("candidate1".to_string()),
    );
    store
        .insert(
            "active_artifact",
            &InsertRecord {
                id: "proj1-active".to_string(),
                fields: active_fields,
            },
        )
        .unwrap();
    let status = apply(&make_adopt_op("key1"), &store, fixed_time()).unwrap();
    assert_eq!(status.status, OptimizationStatus::Adopted);
}

#[test]
fn valid_proposal_is_proposed() {
    let store = FakeStore::new();
    let status = apply(&make_propose_op(), &store, fixed_time()).unwrap();
    assert_eq!(status.status, OptimizationStatus::Proposed);
}

fn seed_completed_rollback(store: &FakeStore, verification: Option<&str>) {
    apply(&make_propose_op(), store, fixed_time()).unwrap();
    let proposal = store
        .get("optimizations", "change1-proposal")
        .unwrap()
        .unwrap();
    store
        .update(
            "optimizations",
            "change1-proposal",
            Some(proposal.version),
            &mut |record| {
                record
                    .fields
                    .insert("status".into(), JsonValue::String("ROLLED-BACK".into()));
                if let Some(value) = verification {
                    record
                        .fields
                        .insert("verification".into(), JsonValue::String(value.into()));
                }
                record.fields.insert(
                    "reason".into(),
                    JsonValue::String("rollback_verification_failed".into()),
                );
                Ok(Some(record.clone()))
            },
        )
        .unwrap();
    let mut adoption = BTreeMap::new();
    for (name, value) in [
        ("project_id", "proj1"),
        ("change_id", "change1"),
        ("candidate", "candidate1"),
        ("baseline", "baseline1"),
    ] {
        adoption.insert(name.to_string(), JsonValue::String(value.to_string()));
    }
    store
        .insert(
            "adoptions",
            &InsertRecord {
                id: "adoption1".into(),
                fields: adoption,
            },
        )
        .unwrap();
    let mut rollback = BTreeMap::new();
    for (name, value) in [
        ("project_id", "proj1"),
        ("change_id", "change1"),
        ("actor", "actor1"),
    ] {
        rollback.insert(name.to_string(), JsonValue::String(value.to_string()));
    }
    store
        .insert(
            "rollbacks",
            &InsertRecord {
                id: "rollback1-rollback".into(),
                fields: rollback,
            },
        )
        .unwrap();
    let mut active = BTreeMap::new();
    active.insert("artifact_id".into(), JsonValue::String("baseline1".into()));
    store
        .insert(
            "active_artifact",
            &InsertRecord {
                id: "proj1-active".into(),
                fields: active,
            },
        )
        .unwrap();
}

fn rollback_op(key: &str) -> OptimizationOp {
    OptimizationOp::Rollback {
        project_id: "proj1".into(),
        actor: "actor1".into(),
        change_id: "change1".into(),
        key: key.into(),
    }
}

#[test]
fn repeat_rollback_reads_stored_verification() {
    let store = FakeStore::new();
    seed_completed_rollback(&store, Some("FAILED"));
    let status = apply(&rollback_op("rollback1"), &store, fixed_time()).unwrap();
    assert_eq!(status.status, OptimizationStatus::RolledBack);
    assert_eq!(status.verification, Some(RollbackVerification::Failed));
    assert_eq!(
        status.reason,
        Some(wefton_agents::prompt_ab::OptimizationReason::RollbackVerificationFailed)
    );
}

#[test]
fn repeat_rollback_requires_stored_verification() {
    let store = FakeStore::new();
    seed_completed_rollback(&store, None);
    let error = apply(&rollback_op("rollback1"), &store, fixed_time()).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
}

#[test]
fn status_invalid_or_missing_status_is_refused() {
    for status in [Some("garbage"), None] {
        let store = FakeStore::new();
        apply(&make_propose_op(), &store, fixed_time()).unwrap();
        let proposal = store
            .get("optimizations", "change1-proposal")
            .unwrap()
            .unwrap();
        store
            .update(
                "optimizations",
                "change1-proposal",
                Some(proposal.version),
                &mut |record| {
                    if let Some(value) = status {
                        record
                            .fields
                            .insert("status".into(), JsonValue::String(value.into()));
                    } else {
                        record.fields.remove("status");
                    }
                    Ok(Some(record.clone()))
                },
            )
            .unwrap();
        let error = apply(&make_status_op(), &store, fixed_time()).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
    }
}

#[test]
fn adopt_and_rollback_whitespace_keys_are_invalid() {
    let store = FakeStore::new();
    for (op, message) in [
        (make_adopt_op("  "), "Adopt requires key"),
        (rollback_op("  "), "Rollback requires key"),
    ] {
        let error = apply(&op, &store, fixed_time()).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidInput);
        assert!(error.message == message, "refusal message");
    }
}

#[test]
fn evaluate_refuses_ready_and_terminal_states() {
    for state in [
        "READY",
        "REFUSED",
        "NO-GAIN",
        "UNVERIFIED",
        "WITHDRAWN",
        "ADOPTED",
        "ROLLED-BACK",
    ] {
        let store = FakeStore::new();
        setup_proposal_and_evaluate(&store);
        let proposal = store
            .get("optimizations", "change1-proposal")
            .unwrap()
            .unwrap();
        store
            .update(
                "optimizations",
                "change1-proposal",
                Some(proposal.version),
                &mut |record| {
                    record
                        .fields
                        .insert("status".into(), JsonValue::String(state.into()));
                    Ok(Some(record.clone()))
                },
            )
            .unwrap();
        let before = store
            .get("optimizations", "change1-proposal")
            .unwrap()
            .unwrap();
        let error = apply(&make_evaluate_op("key1"), &store, fixed_time()).unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        let after = store
            .get("optimizations", "change1-proposal")
            .unwrap()
            .unwrap();
        assert!(before == after);
    }
}

#[test]
fn status_preserves_refused_and_unverified() {
    for (text, expected) in [
        ("REFUSED", OptimizationStatus::Refused),
        ("UNVERIFIED", OptimizationStatus::Unverified),
    ] {
        let store = FakeStore::new();
        apply(&make_propose_op(), &store, fixed_time()).unwrap();
        let proposal = store
            .get("optimizations", "change1-proposal")
            .unwrap()
            .unwrap();
        store
            .update(
                "optimizations",
                "change1-proposal",
                Some(proposal.version),
                &mut |record| {
                    record
                        .fields
                        .insert("status".into(), JsonValue::String(text.into()));
                    Ok(Some(record.clone()))
                },
            )
            .unwrap();
        let status = apply(&make_status_op(), &store, fixed_time()).unwrap();
        assert_eq!(status.status, expected);
    }
}
