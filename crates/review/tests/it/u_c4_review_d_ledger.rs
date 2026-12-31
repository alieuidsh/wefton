use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_review::review::ledger::{
    AcceptanceTests, Diagnosis, Finding, FindingFault, Grader, IdentitySnapshot, ReviewPurpose,
    SignedReview, commit, derive_fault, oversized_diff_lines, root_cause_classes,
};
use wefton_review::review_record::StoredReview;
use wefton_review_rules::review_directives::{CheckLine, Verdict};
use wefton_state_ports::store::{
    AdvisoryLock, DurableCommit, InsertRecord, LockOptions, StorePort, StoredRecord, VersionedPatch,
};

fn frozen_time() -> std::time::SystemTime {
    std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)
}

fn finding(id: &str, fault: FindingFault, class: &str) -> Finding {
    Finding {
        id: id.to_string(),
        text: "finding ".to_string() + id,
        evidence_ref: "ev-".to_string() + id,
        dimension: None,
        severity: "major".to_string(),
        root_cause_class: class.to_string(),
        fault,
        diagnosis: Diagnosis::Reported,
        actor: "reviewer".to_string(),
        quote: "quote".to_string(),
        location: "loc".to_string(),
        rule_id: String::new(),
        acceptance: false,
        provenance: Vec::new(),
    }
}

fn snapshot(identity: &str) -> IdentitySnapshot {
    IdentitySnapshot {
        identity: identity.to_string(),
        runtime: None,
        vendor: None,
        effort: None,
        reason: None,
        admitted_choice_id: None,
    }
}

fn signed_review(review_id: &str, verdict: Verdict, findings: Vec<Finding>) -> SignedReview {
    SignedReview {
        review: StoredReview {
            id: review_id.to_string(),
            reviewer_agent_id: "agent-reviewer".to_string(),
            verdict,
            summary: None,
            artifact: None,
            report_revision: 7,
            at: frozen_time(),
            checks: Vec::new(),
            read_only_review: false,
        },
        project_id: "proj-a".to_string(),
        batch: Some("batch-1".to_string()),
        task_id: Some("task-1".to_string()),
        request_id: Some("req-1".to_string()),
        artifact_id: "art-1".to_string(),
        loop_id: Some("loop-1".to_string()),
        loop_kind: Some("repair".to_string()),
        round: 0,
        purpose: ReviewPurpose::Production,
        author: snapshot("agent-author"),
        reviewer: snapshot("agent-reviewer"),
        findings,
        brief_had_acceptance_tests: AcceptanceTests::Yes,
        diff_lines: Some(10),
        diff_lines_reason: None,
        touched_file_count: Some(2),
        snapshot_file_count: None,
        grader: Grader::Code,
        transcript_refs: Vec::new(),
        evidence_refs: Vec::new(),
        audit_of: None,
        author_alias: None,
    }
}

struct FakeStore {
    records: Mutex<HashMap<(String, String), StoredRecord>>,
    writes: AtomicU64,
    fail_at: Mutex<Vec<u64>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl FakeStore {
    fn new() -> Self {
        FakeStore {
            records: Mutex::new(HashMap::new()),
            writes: AtomicU64::new(0),
            fail_at: Mutex::new(Vec::new()),
        }
    }

    fn fail_write(&self, n: u64) {
        lock(&self.fail_at).push(n);
    }

    fn clear_failures(&self) {
        lock(&self.fail_at).clear();
    }

    fn count(&self, collection: &str) -> usize {
        lock(&self.records)
            .keys()
            .filter(|key| key.0 == collection)
            .count()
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

fn not_found(id: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::NotFound,
        message: "record not found: ".to_string() + id,
        details: BTreeMap::new(),
    }
}

impl StorePort for FakeStore {
    fn commit_batch(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
    ) -> Result<DurableCommit<()>, WeftonError> {
        use wefton_state_ports::store::AuditedChange;
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    self.insert(collection, record)?;
                }
                AuditedChange::Replace { collection, record } => {
                    self.update(collection, &record.id, Some(record.version), &mut |_| {
                        Ok(Some(record.clone()))
                    })?;
                }
                _ => panic!("unexpected change"),
            }
        }
        Ok(DurableCommit { value: () })
    }
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(lock(&self.records)
            .get(&(collection.to_string(), id.to_string()))
            .cloned())
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        let mut out: Vec<StoredRecord> = lock(&self.records)
            .iter()
            .filter(|entry| entry.0.0 == collection && predicate(entry.1))
            .map(|entry| entry.1.clone())
            .collect();
        out.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(out)
    }

    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let n = self.writes.fetch_add(1, Ordering::SeqCst) + 1;
        if lock(&self.fail_at).contains(&n) {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "injected write failure".to_string(),
                details: BTreeMap::new(),
            });
        }
        let key = (collection.to_string(), record.id.clone());
        if lock(&self.records).contains_key(&key) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "record exists".to_string(),
                details: BTreeMap::new(),
            });
        }
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        lock(&self.records).insert(key, stored.clone());
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let key = (collection.to_string(), id.to_string());
        let current = lock(&self.records)
            .get(&key)
            .cloned()
            .ok_or_else(|| not_found(id))?;
        if let Some(expected) = expected_version
            && current.version != expected
        {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "version mismatch".to_string(),
                details: BTreeMap::new(),
            });
        }
        let mut draft = current.clone();
        match mutator(&mut draft)? {
            Some(next) => {
                let stored = StoredRecord {
                    version: current.version + 1,
                    ..next
                };
                lock(&self.records).insert(key, stored.clone());
                Ok(DurableCommit { value: stored })
            }
            None => Ok(DurableCommit { value: current }),
        }
    }

    fn update_many(
        &self,
        collection: &str,
        patches: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        let mut out = Vec::new();
        for patch in patches {
            let key = (collection.to_string(), patch.id.clone());
            let current = lock(&self.records)
                .get(&key)
                .cloned()
                .ok_or_else(|| not_found(&patch.id))?;
            if current.version != patch.version {
                return Err(WeftonError {
                    code: ErrorCode::Conflict,
                    message: "version mismatch".to_string(),
                    details: BTreeMap::new(),
                });
            }
            let mut fields = current.fields.clone();
            for entry in &patch.patch {
                fields.insert(entry.0.clone(), entry.1.clone());
            }
            let stored = StoredRecord {
                id: current.id.clone(),
                version: current.version + 1,
                fields,
            };
            lock(&self.records).insert(key, stored.clone());
            out.push(stored);
        }
        Ok(DurableCommit { value: out })
    }

    fn delete(
        &self,
        collection: &str,
        id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        Ok(DurableCommit {
            value: lock(&self.records)
                .remove(&(collection.to_string(), id.to_string()))
                .is_some(),
        })
    }

    fn prune(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        let ids: Vec<(String, String)> = lock(&self.records)
            .iter()
            .filter(|entry| entry.0.0 == collection && predicate(entry.1))
            .map(|entry| entry.0.clone())
            .collect();
        for id in &ids {
            lock(&self.records).remove(id);
        }
        Ok(ids.into_iter().map(|id| id.1).collect())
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
        _lock_file: &std::path::Path,
        _options: &LockOptions,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        let lock: Box<dyn AdvisoryLock> = Box::new(FakeLock);
        Ok(lock)
    }
}

#[test]
fn l1_ledger_derive_fault_zero_findings_none() {
    assert_eq!(derive_fault(&[]), FindingFault::None);
}

#[test]
fn l1_ledger_derive_fault_single_both() {
    let findings = vec![finding("f1", FindingFault::Both, "brief_gap")];
    assert_eq!(derive_fault(&findings), FindingFault::Both);
}

#[test]
fn l1_ledger_derive_fault_brief_plus_engineer_both() {
    let findings = vec![
        finding("f1", FindingFault::Brief, "brief_gap"),
        finding("f2", FindingFault::Worker, "code_gap"),
    ];
    assert_eq!(derive_fault(&findings), FindingFault::Both);
}

#[test]
fn l1_ledger_derive_fault_brief_plus_unknown() {
    let findings = vec![
        finding("f1", FindingFault::Brief, "brief_gap"),
        finding("f2", FindingFault::Unknown, "unknown"),
    ];
    assert_eq!(derive_fault(&findings), FindingFault::Unknown);
}

#[test]
fn l1_ledger_derive_fault_both_wins_over_unknown() {
    let findings = vec![
        finding("f1", FindingFault::Brief, "brief_gap"),
        finding("f2", FindingFault::Worker, "code_gap"),
        finding("f3", FindingFault::Unknown, "unknown"),
    ];
    assert_eq!(derive_fault(&findings), FindingFault::Both);
}

#[test]
fn l1_ledger_derive_fault_sole_brief() {
    let findings = vec![
        finding("f1", FindingFault::Brief, "brief_gap"),
        finding("f2", FindingFault::Brief, "brief_gap"),
    ];
    assert_eq!(derive_fault(&findings), FindingFault::Brief);
}

#[test]
fn l1_ledger_derive_fault_sole_engineer() {
    let findings = vec![finding("f1", FindingFault::Worker, "code_gap")];
    assert_eq!(derive_fault(&findings), FindingFault::Worker);
}

#[test]
fn l1_ledger_derive_fault_brief_with_none() {
    let findings = vec![
        finding("f1", FindingFault::Brief, "brief_gap"),
        finding("f2", FindingFault::None, "unknown"),
    ];
    assert_eq!(derive_fault(&findings), FindingFault::Brief);
}

#[test]
fn l1_ledger_derive_fault_all_none() {
    let findings = vec![
        finding("f1", FindingFault::None, "unknown"),
        finding("f2", FindingFault::None, "unknown"),
    ];
    assert_eq!(derive_fault(&findings), FindingFault::None);
}

#[test]
fn l1_ledger_root_cause_classes_empty() {
    let classes: Vec<String> = root_cause_classes(&[]);
    assert_eq!(classes, Vec::<String>::new());
}

#[test]
fn l1_ledger_root_cause_classes_sorted_unique() {
    let findings = vec![
        finding("f1", FindingFault::Brief, "beta"),
        finding("f2", FindingFault::Worker, "alpha"),
        finding("f3", FindingFault::Brief, "beta"),
    ];
    assert_eq!(
        root_cause_classes(&findings),
        vec!["alpha".to_string(), "beta".to_string()]
    );
}

#[test]
fn l1_ledger_root_cause_classes_keeps_unknown() {
    let findings = vec![
        finding("f1", FindingFault::Unknown, "unknown"),
        finding("f2", FindingFault::Brief, "brief_gap"),
    ];
    assert_eq!(
        root_cause_classes(&findings),
        vec!["brief_gap".to_string(), "unknown".to_string()]
    );
}

#[test]
fn l1_ledger_oversized_threshold_is_1000() {
    assert_eq!(oversized_diff_lines(), 1000);
}

#[test]
fn l1_ledger_commit_event_type_verdict() {
    let store = FakeStore::new();
    let input = signed_review("rev-verdict", Verdict::Pass, Vec::new());
    let event = commit(&input, &store).expect("commit succeeds");
    assert_eq!(event.event_type, "verdict".to_string());
    assert_eq!(event.review_id, "rev-verdict".to_string());
    assert_eq!(event.verdict, Verdict::Pass);
    assert_eq!(event.project_id, "proj-a".to_string());
    assert_eq!(event.round, 0);
    assert_eq!(event.date, frozen_time());
    assert!(!event.event_id.is_empty());
}

#[test]
fn l1_ledger_commit_zero_findings_row() {
    let store = FakeStore::new();
    let input = signed_review("rev-zero", Verdict::Pass, Vec::new());
    let event = commit(&input, &store).expect("commit succeeds");
    assert_eq!(event.finding_count, 0);
    assert_eq!(event.fault, FindingFault::None);
    assert_eq!(event.root_cause_classes, Vec::<String>::new());
}

#[test]
fn l1_ledger_commit_counts_findings() {
    let store = FakeStore::new();
    let input = signed_review(
        "rev-count",
        Verdict::Fail,
        vec![
            finding("f1", FindingFault::Brief, "brief_gap"),
            finding("f2", FindingFault::Worker, "code_gap"),
            finding("f3", FindingFault::Unknown, "unknown"),
        ],
    );
    let event = commit(&input, &store).expect("commit succeeds");
    assert_eq!(event.finding_count, 3);
}

#[test]
fn l1_ledger_commit_derives_fault_and_classes() {
    let store = FakeStore::new();
    let input = signed_review(
        "rev-derive",
        Verdict::Fail,
        vec![
            finding("f1", FindingFault::Brief, "beta"),
            finding("f2", FindingFault::Worker, "alpha"),
            finding("f3", FindingFault::Brief, "beta"),
        ],
    );
    let event = commit(&input, &store).expect("commit succeeds");
    assert_eq!(event.fault, FindingFault::Both);
    assert_eq!(
        event.root_cause_classes,
        vec!["alpha".to_string(), "beta".to_string()]
    );
}

#[test]
fn l1_ledger_commit_not_oversized_at_1000() {
    let store = FakeStore::new();
    let mut input = signed_review("rev-bound", Verdict::Pass, Vec::new());
    input.diff_lines = Some(1000);
    let event = commit(&input, &store).expect("commit succeeds");
    assert!(!event.oversized);
}

#[test]
fn l1_ledger_commit_oversized_at_1001() {
    let store = FakeStore::new();
    let mut input = signed_review("rev-over", Verdict::Pass, Vec::new());
    input.diff_lines = Some(1001);
    let event = commit(&input, &store).expect("commit succeeds");
    assert!(event.oversized);
}

#[test]
fn l1_ledger_commit_base_less_keeps_null_diff_lines() {
    let store = FakeStore::new();
    let mut input = signed_review("rev-baseless", Verdict::Pass, Vec::new());
    input.diff_lines = None;
    input.diff_lines_reason = Some("no_dispatch_base".to_string());
    input.touched_file_count = None;
    input.snapshot_file_count = Some(7);
    let event = commit(&input, &store).expect("commit succeeds");
    assert_eq!(event.diff_lines, None);
    assert_eq!(
        event.diff_lines_reason,
        Some("no_dispatch_base".to_string())
    );
    assert_eq!(event.touched_file_count, None);
    assert_eq!(event.snapshot_file_count, Some(7));
}

#[test]
fn e1_10_ledger_commit_keeps_touched_file_count() {
    let store = FakeStore::new();
    let mut input = signed_review("rev-touched", Verdict::Pass, Vec::new());
    input.diff_lines = Some(120);
    input.diff_lines_reason = None;
    input.touched_file_count = Some(3);
    input.snapshot_file_count = None;
    let event = commit(&input, &store).expect("commit succeeds");
    assert_eq!(event.diff_lines, Some(120));
    assert_eq!(event.diff_lines_reason, None);
    assert_eq!(event.touched_file_count, Some(3));
    assert_eq!(event.snapshot_file_count, None);
}

#[test]
fn e2_3_ledger_commit_copies_audit_of() {
    let store = FakeStore::new();
    let mut input = signed_review("rev-audit", Verdict::Pass, Vec::new());
    input.audit_of = Some("evt_p".to_string());
    let event = commit(&input, &store).expect("commit succeeds");
    assert_eq!(event.audit_of, Some("evt_p".to_string()));
}

#[test]
fn e2_3_ledger_commit_audit_of_none() {
    let store = FakeStore::new();
    let input = signed_review("rev-noaudit", Verdict::Pass, Vec::new());
    let event = commit(&input, &store).expect("commit succeeds");
    assert_eq!(event.audit_of, None);
}

#[test]
fn e2_1_ledger_commit_keeps_admitted_choice_ids() {
    let store = FakeStore::new();
    let mut input = signed_review("rev-choices", Verdict::Pass, Vec::new());
    input.author.admitted_choice_id = Some("ac_a".to_string());
    input.reviewer.admitted_choice_id = Some("ac_r".to_string());
    let event = commit(&input, &store).expect("commit succeeds");
    assert_eq!(event.author.admitted_choice_id, Some("ac_a".to_string()));
    assert_eq!(event.reviewer.admitted_choice_id, Some("ac_r".to_string()));
}

#[test]
fn l1_ledger_commit_unknown_runtime_stays_null() {
    let store = FakeStore::new();
    let mut input = signed_review("rev-runtime", Verdict::Pass, Vec::new());
    input.reviewer.runtime = None;
    input.reviewer.vendor = None;
    input.reviewer.reason = Some("runtime_unknown".to_string());
    let event = commit(&input, &store).expect("commit succeeds");
    assert_eq!(event.reviewer.runtime, None);
    assert_eq!(event.reviewer.vendor, None);
    assert_eq!(event.reviewer.reason, Some("runtime_unknown".to_string()));
}

#[test]
fn l1_ledger_commit_retry_returns_original_event() {
    let store = FakeStore::new();
    let input = signed_review("rev-retry", Verdict::Pass, Vec::new());
    let first = commit(&input, &store).expect("first commit succeeds");
    let second = commit(&input, &store).expect("retry succeeds");
    assert_eq!(first, second);
    assert_eq!(store.count("quality_events"), 1);
}

#[test]
fn b13_ledger_alternate_pass_cannot_overwrite_fail() {
    let store = FakeStore::new();
    let fail = signed_review(
        "rev-final",
        Verdict::Fail,
        vec![finding("f1", FindingFault::Brief, "brief_gap")],
    );
    let first = commit(&fail, &store).expect("fail commit succeeds");
    let pass = signed_review("rev-final", Verdict::Pass, Vec::new());
    let err = commit(&pass, &store).expect_err("alternate pass is refused");
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(
        err.message,
        "review already committed with a different payload".to_string()
    );
    assert_eq!(store.count("quality_events"), 1);
    let again = commit(&fail, &store).expect("fail retry succeeds");
    assert_eq!(again, first);
}

#[test]
fn l1_ledger_commit_conflict_on_payload_change() {
    let store = FakeStore::new();
    let base = signed_review(
        "rev-change",
        Verdict::Fail,
        vec![finding("f1", FindingFault::Brief, "brief_gap")],
    );
    let first = commit(&base, &store).expect("base commit succeeds");
    let changed = signed_review(
        "rev-change",
        Verdict::Fail,
        vec![finding("f1", FindingFault::Worker, "code_gap")],
    );
    let err = commit(&changed, &store).expect_err("changed payload is refused");
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(
        err.message,
        "review already committed with a different payload".to_string()
    );
    let again = commit(&base, &store).expect("base retry succeeds");
    assert_eq!(again, first);
}

#[test]
fn l1_ledger_commit_failed_first_write_leaves_nothing() {
    let store = FakeStore::new();
    store.fail_write(1);
    let input = signed_review("rev-fail1", Verdict::Pass, Vec::new());
    let err = commit(&input, &store).expect_err("first write fails");
    assert_eq!(err.code, ErrorCode::IoError);
    assert_eq!(err.message, "injected write failure".to_string());
    assert_eq!(store.count("quality_events"), 0);
    assert_eq!(store.count("review-records"), 0);
}

#[test]
fn l1_ledger_commit_retry_after_partial_no_duplicate() {
    let store = FakeStore::new();
    store.fail_write(2);
    let input = signed_review("rev-partial", Verdict::Pass, Vec::new());
    let err = commit(&input, &store).expect_err("second write fails");
    assert_eq!(err.code, ErrorCode::IoError);
    store.clear_failures();
    let event = commit(&input, &store).expect("retry succeeds");
    assert_eq!(event.review_id, "rev-partial".to_string());
    assert_eq!(store.count("quality_events"), 1);
}

fn retry_after_partial(
    original: &SignedReview,
    changed: &SignedReview,
) -> (FakeStore, WeftonError) {
    let store = FakeStore::new();
    store.fail_write(2);
    let first = commit(original, &store).expect_err("second write fails");
    assert_eq!(first.code, ErrorCode::IoError);
    assert_eq!(store.count("review-records"), 1);
    assert_eq!(store.count("quality_events"), 0);
    store.clear_failures();
    let err = commit(changed, &store).expect_err("changed retry is refused");
    (store, err)
}

#[test]
fn l1_ledger_commit_retry_after_partial_conflicts_on_changed_verdict() {
    let original = signed_review("rev-pconf", Verdict::Pass, Vec::new());
    let changed = signed_review("rev-pconf", Verdict::Fail, Vec::new());
    let (store, err) = retry_after_partial(&original, &changed);
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(
        err.message,
        "review already committed with a different payload".to_string()
    );
    assert_eq!(store.count("quality_events"), 0);
    let event = commit(&original, &store).expect("original retry succeeds");
    assert_eq!(event.verdict, Verdict::Pass);
    assert_eq!(store.count("quality_events"), 1);
}

#[test]
fn l1_ledger_commit_retry_after_partial_conflicts_on_each_review_field() {
    let original = signed_review("rev-pfield", Verdict::Pass, Vec::new());
    let mut summary = original.clone();
    summary.review.summary = Some("different summary".to_string());
    let mut artifact = original.clone();
    artifact.review.artifact = Some(JsonValue::String("art-other".to_string()));
    let mut checks = original.clone();
    checks.review.checks = vec![CheckLine {
        name: "fmt".to_string(),
        exit_code: 0,
    }];
    let mut read_only = original.clone();
    read_only.review.read_only_review = true;
    let mut reviewer = original.clone();
    reviewer.review.reviewer_agent_id = "agent-other".to_string();
    let mut revision = original.clone();
    revision.review.report_revision = 8;
    for (field, changed) in [
        ("summary", summary),
        ("artifact", artifact),
        ("checks", checks),
        ("read_only_review", read_only),
        ("reviewer_agent_id", reviewer),
        ("report_revision", revision),
    ] {
        let (store, err) = retry_after_partial(&original, &changed);
        assert_eq!(err.code, ErrorCode::Conflict, "field {field}");
        assert_eq!(
            err.message,
            "review already committed with a different payload".to_string(),
            "field {field}"
        );
        assert_eq!(store.count("quality_events"), 0, "field {field}");
    }
}

#[test]
fn l1_ledger_commit_retry_after_success_conflicts_on_changed_summary() {
    let store = FakeStore::new();
    let original = signed_review("rev-sconf", Verdict::Pass, Vec::new());
    let first = commit(&original, &store).expect("first commit succeeds");
    let mut changed = original.clone();
    changed.review.summary = Some("different summary".to_string());
    let err = commit(&changed, &store).expect_err("changed summary is refused");
    assert_eq!(err.code, ErrorCode::Conflict);
    assert_eq!(store.count("quality_events"), 1);
    let again = commit(&original, &store).expect("original retry succeeds");
    assert_eq!(again, first);
}

#[test]
fn l1_ledger_commit_stores_every_review_field() {
    let store = FakeStore::new();
    let mut input = signed_review("rev-stored", Verdict::Fail, Vec::new());
    input.review.summary = Some("sum".to_string());
    input.review.artifact = Some(JsonValue::String("art-1".to_string()));
    input.review.checks = vec![
        CheckLine {
            name: "fmt".to_string(),
            exit_code: 0,
        },
        CheckLine {
            name: "test".to_string(),
            exit_code: 2,
        },
    ];
    input.review.read_only_review = true;
    commit(&input, &store).expect("commit succeeds");
    let stored = store
        .get("review-records", "rev-stored")
        .expect("store read succeeds")
        .expect("review record is stored");
    let keys: Vec<String> = stored.fields.keys().cloned().collect();
    assert_eq!(
        keys,
        vec![
            "artifact".to_string(),
            "at".to_string(),
            "checks".to_string(),
            "payloadHash".to_string(),
            "read_only_review".to_string(),
            "report_revision".to_string(),
            "reviewer_agent_id".to_string(),
            "summary".to_string(),
            "verdict".to_string(),
        ]
    );
    assert!(stored.fields.get("summary") == Some(&JsonValue::String("sum".to_string())));
    assert!(stored.fields.get("artifact") == Some(&JsonValue::String("art-1".to_string())));
    assert!(stored.fields.get("read_only_review") == Some(&JsonValue::Bool(true)));
    assert!(!stored.fields.contains_key("id"));
    assert_eq!(stored.id, "rev-stored");
    let check = |name: &str, code: u64| {
        let mut fields = BTreeMap::new();
        fields.insert("name".to_string(), JsonValue::String(name.to_string()));
        fields.insert(
            "exitCode".to_string(),
            JsonValue::Number(JsonNumber::Unsigned(code)),
        );
        JsonValue::Object(fields)
    };
    let expected = JsonValue::Array(vec![check("fmt", 0), check("test", 2)]);
    assert!(stored.fields.get("checks") == Some(&expected));
}

#[test]
fn edge_derive_fault_non_ascii_text_ignored() {
    let mut brief = finding("f1", FindingFault::Brief, "brief_gap");
    brief.text = "缺少案例; 再試".to_string();
    assert_eq!(derive_fault(&[brief]), FindingFault::Brief);
    let mut engineer = finding("f2", FindingFault::Worker, "code_gap");
    engineer.text = "日本語テスト".to_string();
    assert_eq!(derive_fault(&[engineer]), FindingFault::Worker);
}

#[test]
fn edge_root_cause_classes_non_ascii_sorted() {
    let findings = vec![
        finding("f1", FindingFault::Brief, "β"),
        finding("f2", FindingFault::Worker, "a"),
    ];
    assert_eq!(
        root_cause_classes(&findings),
        vec!["a".to_string(), "β".to_string()]
    );
}

#[test]
fn edge_commit_diff_lines_bound_cases() {
    let store = FakeStore::new();
    let mut below = signed_review("rev-999", Verdict::Pass, Vec::new());
    below.diff_lines = Some(999);
    let event = commit(&below, &store).expect("below-bound commit succeeds");
    assert!(!event.oversized);
    let mut zero = signed_review("rev-0", Verdict::Pass, Vec::new());
    zero.diff_lines = Some(0);
    let event = commit(&zero, &store).expect("zero commit succeeds");
    assert!(!event.oversized);
    let mut absent = signed_review("rev-absent", Verdict::Pass, Vec::new());
    absent.diff_lines = None;
    absent.snapshot_file_count = None;
    let event = commit(&absent, &store).expect("absent commit succeeds");
    assert!(!event.oversized);
    let mut twin = signed_review("rev-twin", Verdict::Pass, Vec::new());
    twin.diff_lines = Some(999);
    let event = commit(&twin, &store).expect("twin commit succeeds");
    assert_eq!(event.diff_lines, Some(999));
}

#[test]
fn edge_commit_project_non_ascii_passthrough() {
    let store = FakeStore::new();
    let mut input = signed_review("rev-nonascii", Verdict::Pass, Vec::new());
    input.project_id = "專案-日本語".to_string();
    let event = commit(&input, &store).expect("commit succeeds");
    assert_eq!(event.project_id, "專案-日本語".to_string());
}

#[test]
fn edge_commit_empty_findings_count_zero() {
    let store = FakeStore::new();
    let input = signed_review("rev-empty", Verdict::Pass, Vec::new());
    let event = commit(&input, &store).expect("commit succeeds");
    assert_eq!(event.finding_count, 0);
}

#[test]
fn edge_commit_finding_text_non_ascii_passthrough() {
    let store = FakeStore::new();
    let mut text = finding("f1", FindingFault::Brief, "brief_gap");
    text.text = "缺少案例".to_string();
    let input = signed_review("rev-ftext", Verdict::Fail, vec![text]);
    let event = commit(&input, &store).expect("commit succeeds");
    assert_eq!(event.findings.len(), 1);
    assert_eq!(event.findings[0].text, "缺少案例".to_string());
}

#[test]
fn edge_commit_audit_of_verbatim() {
    let store = FakeStore::new();
    let mut empty = signed_review("rev-ae", Verdict::Pass, Vec::new());
    empty.audit_of = Some(String::new());
    let event = commit(&empty, &store).expect("empty audit commit succeeds");
    assert_eq!(event.audit_of, Some(String::new()));
    let mut blank = signed_review("rev-ab", Verdict::Pass, Vec::new());
    blank.audit_of = Some("   ".to_string());
    let event = commit(&blank, &store).expect("blank audit commit succeeds");
    assert_eq!(event.audit_of, Some("   ".to_string()));
    let mut wide = signed_review("rev-aw", Verdict::Pass, Vec::new());
    wide.audit_of = Some("審查".to_string());
    let event = commit(&wide, &store).expect("wide audit commit succeeds");
    assert_eq!(event.audit_of, Some("審查".to_string()));
    let mut other = signed_review("rev-ao", Verdict::Pass, Vec::new());
    other.audit_of = Some("evt_p".to_string());
    let event = commit(&other, &store).expect("other audit commit succeeds");
    assert_eq!(event.audit_of, Some("evt_p".to_string()));
    let again = commit(&other, &store).expect("audit retry succeeds");
    assert_eq!(again, event);
}

#[test]
fn edge_commit_identity_verbatim() {
    let store = FakeStore::new();
    let mut input = signed_review("rev-ident", Verdict::Pass, Vec::new());
    input.author.identity = String::new();
    input.reviewer.identity = "   ".to_string();
    let event = commit(&input, &store).expect("commit succeeds");
    assert_eq!(event.author.identity, String::new());
    assert_eq!(event.reviewer.identity, "   ".to_string());
}

#[test]
fn feedback_links_each_finding_once_to_same_rule() {
    use wefton_review::review::feedback::link_finding_rule;
    let store = FakeStore::new();
    let first = finding("first", FindingFault::Worker, "cause");
    let mut second = first.clone();
    second.id = "second".into();
    let first_rule = link_finding_rule(&first, "proj-a", &["scope".into()], &store).unwrap();
    let second_rule = link_finding_rule(&second, "proj-a", &["scope".into()], &store).unwrap();
    assert_eq!(first_rule, second_rule);
    link_finding_rule(&first, "proj-a", &["scope".into()], &store).unwrap();
    let stored = store
        .get("review-feedback-rules", &first_rule.rule_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        stored.fields.get("finding_ids"),
        Some(&JsonValue::Array(vec![
            JsonValue::String("first".into()),
            JsonValue::String("second".into())
        ]))
    );
    assert_eq!(stored.fields.get("active"), Some(&JsonValue::Bool(true)));
}

#[test]
fn feedback_seal_persists_brief_and_receipt_with_relevant_rule() {
    use sha2::Digest;
    use wefton_review::review::feedback::{BriefDraft, link_finding_rule, seal_brief};
    let store = FakeStore::new();
    let first = finding("first", FindingFault::Worker, "cause");
    let relevant = link_finding_rule(&first, "proj-a", &["scope".into()], &store).unwrap();
    let mut other = first.clone();
    other.id = "other".into();
    other.text = "other finding".into();
    link_finding_rule(&other, "proj-a", &["other".into()], &store).unwrap();
    let input = BriefDraft {
        project_id: "proj-a".into(),
        task_id: "task".into(),
        request_id: "request".into(),
        scope_tags: vec!["scope".into()],
        brief: b"brief\r\n".to_vec(),
        constraints: b"constraints".to_vec(),
    };
    let sealed = seal_brief(&input, std::slice::from_ref(&relevant), &store).unwrap();
    assert_eq!(sealed.included_rules, vec![relevant]);
    assert_eq!(sealed, seal_brief(&input, &[], &store).unwrap());
    let artifact = store
        .get("review-sealed-briefs", &sealed.artifact_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        artifact.fields.get("sha256"),
        Some(&JsonValue::String(sealed.sha256.clone()))
    );
    let Some(JsonValue::String(bytes_hex)) = artifact.fields.get("bytes_hex") else {
        panic!("missing brief bytes")
    };
    let (pairs, remainder) = bytes_hex.as_bytes().as_chunks::<2>();
    assert!(remainder.is_empty());
    let decoded: Vec<u8> = pairs
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect();
    assert!(decoded.starts_with(b"brief\r\n"));
    let digest = sha2::Sha256::digest(&decoded)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    assert_eq!(sealed.sha256, digest);
    assert!(
        String::from_utf8(decoded)
            .unwrap()
            .contains("Check finding first:")
    );
    assert!(
        store
            .get("review-inclusion-receipts", &sealed.receipt_id)
            .unwrap()
            .is_some()
    );
    let mut later = first.clone();
    later.id = "later".into();
    let later_rule = link_finding_rule(&later, "proj-a", &["scope".into()], &store).unwrap();
    let rule_row = store
        .get("review-feedback-rules", &later_rule.rule_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        rule_row.fields.get("included"),
        Some(&JsonValue::Bool(false))
    );
    assert_eq!(sealed, seal_brief(&input, &[], &store).unwrap());
    let rule_row = store
        .get("review-feedback-rules", &later_rule.rule_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        rule_row.fields.get("included"),
        Some(&JsonValue::Bool(false))
    );
    let mut separate = later.clone();
    separate.id = "separate".into();
    separate.text = "a different finding".into();
    let separate_rule = link_finding_rule(&separate, "proj-a", &["scope".into()], &store).unwrap();
    assert_eq!(sealed, seal_brief(&input, &[], &store).unwrap());
    let mut next = input.clone();
    next.request_id = "request-2".into();
    let next = seal_brief(&next, &[], &store).unwrap();
    assert!(next.included_rules.contains(&separate_rule));
    let rule_row = store
        .get("review-feedback-rules", &later_rule.rule_id)
        .unwrap()
        .unwrap();
    assert_eq!(
        rule_row.fields.get("included"),
        Some(&JsonValue::Bool(true))
    );
    let mut changed = input.clone();
    changed.brief.push(b'!');
    assert_eq!(
        seal_brief(&changed, &[], &store).unwrap_err().code,
        ErrorCode::Conflict
    );
}

#[test]
fn a_retry_after_a_partial_write_with_other_findings_conflicts() {
    let store = FakeStore::new();
    let first = vec![finding("f1", FindingFault::Worker, "x")];
    let input = signed_review("rev-partial", Verdict::Fail, first);
    store.fail_write(2);
    commit(&input, &store).expect_err("the second write fails");
    store.clear_failures();
    let other = vec![finding("f2", FindingFault::Worker, "x")];
    let changed = signed_review("rev-partial", Verdict::Fail, other);
    assert_eq!(
        commit(&changed, &store).expect_err("other findings").code,
        ErrorCode::Conflict
    );
    commit(&input, &store).expect("the same findings complete the write");
}
