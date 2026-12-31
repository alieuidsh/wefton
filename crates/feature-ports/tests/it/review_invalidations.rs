use std::collections::BTreeMap;
use wefton_feature_ports::review_freshness::{compare, reconcile};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions, StorePort,
    StoredRecord, VersionedPatch,
};

/// A store whose writes fail: `update` reports a disk error, everything else
/// is unimplemented (the test only reaches `update`).
struct FailingStore;

fn failing_write() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "disk full".into(),
        details: BTreeMap::new(),
    }
}

fn unsupported() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "not needed".into(),
        details: BTreeMap::new(),
    }
}

impl StorePort for FailingStore {
    fn get(&self, _: &str, _: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Err(unsupported())
    }
    fn list(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Err(unsupported())
    }
    fn insert(
        &self,
        _: &str,
        _: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(unsupported())
    }
    fn update(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
        _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(failing_write())
    }
    fn update_many(
        &self,
        _: &str,
        _: &[VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(unsupported())
    }
    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> {
        Err(unsupported())
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(unsupported())
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(unsupported())
    }
    fn commit_audited(
        &self,
        _: &[AuditedChange],
        _: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        Err(unsupported())
    }
    fn acquire_file_lock(
        &self,
        _: &std::path::Path,
        _: &LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        Err(unsupported())
    }
}

#[test]
fn invalidations_that_cannot_be_read_do_not_count_as_none() {
    let text = |value: &str| JsonValue::String(value.into());
    let reviewed = "a".repeat(40);
    let pass = JsonValue::Object(BTreeMap::from([
        ("id".into(), text("r1")),
        ("verdict".into(), text("PASS")),
        ("reviewedOid".into(), text(&reviewed)),
        (
            "reportRevision".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
        ),
    ]));
    let fields = BTreeMap::from([
        (
            "reportRevision".into(),
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1)),
        ),
        ("reviews".into(), JsonValue::Array(vec![pass])),
        ("reviewInvalidations".into(), text("damaged")),
    ]);
    let freshness = compare(&fields, Some(&reviewed));
    assert_eq!(freshness.reviewed.as_deref(), Some(reviewed.as_str()));
    assert!(freshness.invalidated_by.is_some());
}

#[test]
fn a_failed_reconcile_write_leaves_the_callers_task_unchanged() {
    // Residual safety: reconcile observes on a copy, so a write failure must
    // not leak partial changes into the caller's task (a retry then sees the
    // same work to do). The damaged-invalidations path changes fields with
    // no audits, so it takes the plain `update` branch, which fails here.
    let text = |value: &str| JsonValue::String(value.into());
    let tip = "b".repeat(40);
    let mut task = StoredRecord {
        id: "task_1".into(),
        version: 1,
        fields: BTreeMap::from([("reviewInvalidations".into(), text("damaged"))]),
    };
    let before = task.clone();
    let store = FailingStore;
    let Err(error) = reconcile(&store, &mut task, "actor", Some(&tip)) else {
        panic!("the write must fail");
    };
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(task, before, "the caller's task was mutated");
}

#[test]
fn unapplied_repair_is_not_a_fresh_pass() {
    let text = |value: &str| JsonValue::String(value.into());
    let reviewed = "a".repeat(40);
    let number = JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1));
    let pass = JsonValue::Object(BTreeMap::from([
        ("id".into(), text("r1")),
        ("verdict".into(), text("PASS")),
        ("reviewedOid".into(), text(&reviewed)),
        ("reportRevision".into(), number.clone()),
        ("outcome".into(), text("pass_with_repair")),
        ("repairNotApplied".into(), text("protected path")),
    ]));
    let mut fields = BTreeMap::from([
        ("reportRevision".into(), number),
        ("reviews".into(), JsonValue::Array(vec![pass])),
    ]);
    assert_ne!(compare(&fields, Some(&reviewed)).state(), "fresh");
    let JsonValue::Array(reviews) = fields.get_mut("reviews").unwrap() else {
        unreachable!()
    };
    let JsonValue::Object(row) = &mut reviews[0] else {
        unreachable!()
    };
    row.remove("repairNotApplied");
    row.insert("repairCommit".into(), text(&reviewed));
    assert_eq!(compare(&fields, Some(&reviewed)).state(), "fresh");
}
