use std::collections::BTreeMap;
use wefton_feature_ports::review_freshness::{compare, reconcile};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, DurableCommit, InsertRecord, LockOptions, StorePort,
    StoredRecord, VersionedPatch,
};

/// Read one linked review, but fail any attempt to update the task.
struct FailingStore(Option<StoredRecord>);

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
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        assert_eq!(collection, "review-records");
        Ok(self.0.as_ref().filter(|row| row.id == id).cloned())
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
    let store = FailingStore(None);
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

type ApprovalFields = BTreeMap<String, JsonValue>;

fn split_repair_approval_task() -> (ApprovalFields, String) {
    let text = |value: &str| JsonValue::String(value.into());
    let revision = JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(1));
    let tip = "a".repeat(40);
    let parts = ["p1", "p2"]
        .map(|p| {
            (
                p.into(),
                JsonValue::Object(
                    [("reviewer".into(), text(p)), ("request".into(), text(p))].into(),
                ),
            )
        })
        .into();
    let evidence: BTreeMap<String, JsonValue> = ["p1", "p2"]
        .map(|p| {
            (
                p.into(),
                JsonValue::Object(
                    [
                        ("verdict".into(), text("PASS")),
                        ("reviewer".into(), text(p)),
                        ("request".into(), text(p)),
                        ("reviewedOid".into(), text(&tip)),
                    ]
                    .into(),
                ),
            )
        })
        .into();
    let review = BTreeMap::from([
        ("id".into(), text("joined")),
        ("verdict".into(), text("PASS")),
        ("reportRevision".into(), revision.clone()),
        ("reviewedOid".into(), text(&tip)),
        ("partEvidence".into(), JsonValue::Object(evidence.clone())),
    ]);
    let task = BTreeMap::from([
        ("reportRevision".into(), revision.clone()),
        ("reviewPartsRevision".into(), revision),
        ("reviewPartsOid".into(), text(&tip)),
        ("tip".into(), text(&tip)),
        ("reviewParts".into(), JsonValue::Object(parts)),
        (
            "reviewPartVerdicts".into(),
            JsonValue::Object(evidence.clone()),
        ),
        (
            "reviews".into(),
            JsonValue::Array(vec![JsonValue::Object(review.clone())]),
        ),
    ]);
    (task, tip)
}

fn joined_review(task: &mut ApprovalFields) -> &mut ApprovalFields {
    let JsonValue::Array(reviews) = task.get_mut("reviews").unwrap() else {
        panic!("reviews")
    };
    let JsonValue::Object(review) = &mut reviews[0] else {
        panic!("review")
    };
    review
}

fn set_part_repair(task: &mut ApprovalFields, part: &str, repair: JsonValue) {
    let JsonValue::Object(parts) = task.get_mut("reviewPartVerdicts").unwrap() else {
        panic!("parts")
    };
    let JsonValue::Object(part) = parts.get_mut(part).unwrap() else {
        panic!("part")
    };
    part.insert("repairEvidence".into(), repair);
    let evidence = task["reviewPartVerdicts"].clone();
    joined_review(task).insert("partEvidence".into(), evidence);
}

#[test]
fn refused_whole_review_repair_keeps_the_submitted_tip_pass() {
    let (mut task, tip) = split_repair_approval_task();
    for field in [
        "reviewPartsRevision",
        "reviewPartsOid",
        "reviewParts",
        "reviewPartVerdicts",
    ] {
        task.remove(field);
    }
    let review = joined_review(&mut task);
    review.remove("partEvidence");
    review.insert(
        "outcome".into(),
        JsonValue::String("pass_repair_refused".into()),
    );
    review.insert(
        "repairRefused".into(),
        JsonValue::String("incomplete".into()),
    );
    assert!(wefton_feature_ports::review_freshness::selected_pass(&task).is_some());
    assert_eq!(compare(&task, Some(&tip)).state(), "fresh");
}

#[test]
fn refused_part_repair_keeps_the_submitted_tip_pass() {
    let (mut task, tip) = split_repair_approval_task();
    set_part_repair(
        &mut task,
        "p1",
        JsonValue::Object([("repairRefused".into(), JsonValue::String("binary".into()))].into()),
    );
    assert!(wefton_feature_ports::review_freshness::selected_pass(&task).is_some());
    assert_eq!(compare(&task, Some(&tip)).state(), "fresh");
    joined_review(&mut task).insert(
        "outcome".into(),
        JsonValue::String("pass_repair_refused".into()),
    );
    joined_review(&mut task).insert("repairRefused".into(), JsonValue::String("binary".into()));
    assert_eq!(compare(&task, Some(&tip)).state(), "fresh");
}

#[test]
fn taken_part_repair_needs_approval_of_its_result() {
    let (mut task, tip) = split_repair_approval_task();
    set_part_repair(
        &mut task,
        "p1",
        JsonValue::Object([("repair".into(), JsonValue::Object(Default::default()))].into()),
    );
    // A legacy joined PASS that dropped a taken repair cannot approve the base.
    assert!(wefton_feature_ports::review_freshness::selected_pass(&task).is_none());
    let repaired = "b".repeat(40);
    joined_review(&mut task).insert(
        "outcome".into(),
        JsonValue::String("pass_with_repair".into()),
    );
    joined_review(&mut task).insert("repairCommit".into(), JsonValue::String(repaired.clone()));
    task.insert("tip".into(), JsonValue::String(repaired.clone()));
    task.insert(
        wefton_feature_ports::review_freshness::REPAIR_PENDING.into(),
        JsonValue::String("joined".into()),
    );
    assert!(wefton_feature_ports::review_freshness::selected_pass(&task).is_none());
    task.remove(wefton_feature_ports::review_freshness::REPAIR_PENDING);
    assert_ne!(compare(&task, Some(&repaired)).state(), "fresh");
    joined_review(&mut task).insert("reviewedOid".into(), JsonValue::String(repaired.clone()));
    assert_eq!(compare(&task, Some(&repaired)).state(), "fresh");
    assert_ne!(compare(&task, Some(&tip)).state(), "fresh");
}

#[test]
fn two_taken_conflicting_part_repairs_cannot_approve_the_base() {
    let (mut task, tip) = split_repair_approval_task();
    for part in ["p1", "p2"] {
        set_part_repair(
            &mut task,
            part,
            JsonValue::Object([("repair".into(), JsonValue::Object(Default::default()))].into()),
        );
    }
    let review = joined_review(&mut task);
    review.insert(
        "outcome".into(),
        JsonValue::String("pass_repair_refused".into()),
    );
    review.insert(
        "repairRefused".into(),
        JsonValue::String("decision_conflict".into()),
    );
    assert!(wefton_feature_ports::review_freshness::selected_pass(&task).is_none());
    assert_ne!(compare(&task, Some(&tip)).state(), "fresh");
}

#[test]
fn rereported_task_leaves_the_old_fail_and_needs_a_reviewer() {
    use wefton_feature_ports::task_wait::{ReviewWait, review_situation};
    use wefton_foundation::core_error::JsonNumber;
    let text = |value: &str| JsonValue::String(value.into());
    let revision = |n| JsonValue::Number(JsonNumber::Unsigned(n));
    let digest = wefton_foundation::sha256_hex(b"request");
    let store = FailingStore(Some(StoredRecord {
        id: format!("review_{}", &digest[..32]),
        version: 1,
        fields: BTreeMap::from([
            ("verdict".into(), text("FAIL")),
            ("reportRevision".into(), revision(1)),
        ]),
    }));
    let mut task = StoredRecord {
        id: "task_1".into(),
        version: 2,
        fields: BTreeMap::from([
            ("state".into(), text("REPORTED")),
            ("reviewRequestMessageId".into(), text("request")),
            ("reviewerAgentId".into(), JsonValue::Null),
            ("reportRevision".into(), revision(2)),
        ]),
    };
    assert_eq!(
        review_situation(&store, &task).unwrap(),
        ReviewWait::NoReviewer
    );
    // Prove the FAIL really is linked and still counts at its own revision.
    task.fields.insert("reportRevision".into(), revision(1));
    assert!(matches!(review_situation(&store, &task).unwrap(),
        ReviewWait::Verdict {verdict, ..} if verdict == "FAIL"));
}
