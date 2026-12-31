use super::*;
use wefton_foundation::core_error::JsonNumber;
use wefton_maintenance::ops_retention_data::{DataRetentionRequest, prune_data_dir};

fn policy(
    run_log_days: u64,
    temp_days: u64,
    reports_days: u64,
    reports_max_mb: u64,
    retained_days: u64,
    retained_max_mb: u64,
) -> JsonValue {
    let number = |value| JsonValue::Number(JsonNumber::Unsigned(value));
    let retention = BTreeMap::from([
        ("run_log_days".to_string(), number(run_log_days)),
        ("temp_days".to_string(), number(temp_days)),
        ("reports_days".to_string(), number(reports_days)),
        ("reports_max_mb".to_string(), number(reports_max_mb)),
        (
            "review_copies_retained_days".to_string(),
            number(retained_days),
        ),
        (
            "review_copies_retained_max_mb".to_string(),
            number(retained_max_mb),
        ),
    ]);
    let limits = BTreeMap::from([("retention".to_string(), JsonValue::Object(retention))]);
    JsonValue::Object(BTreeMap::from([(
        "limits".to_string(),
        JsonValue::Object(limits),
    )]))
}

fn defaults() -> JsonValue {
    policy(14, 7, 90, 200, 14, 2048)
}

fn seed_file(rig: &Rig, relative: &str, bytes: usize) {
    let path = PathBuf::from("data").join(relative);
    let mut m = rig.0.lock().unwrap();
    for parent in path.ancestors().skip(1) {
        m.directories.insert(parent.to_path_buf());
    }
    m.files.insert(path, vec![b'x'; bytes]);
    m.retention_owned = true;
}

fn seed_run_with_sidecar(rig: &Rig, relative: &str, agent: char) {
    seed_file(rig, relative, 3);
    let path = PathBuf::from("data").join(relative);
    rig.0.lock().unwrap().files.insert(
        path.with_extension("json"),
        format!(
            r#"{{"projectId":"p","agentId":"{}","state":"done"}}"#,
            id(agent)
        )
        .into_bytes(),
    );
}

pub(super) fn running_run(agent: &str) -> StoredRecord {
    StoredRecord {
        id: format!("{agent}-run"),
        version: 1,
        fields: [
            ("projectId".into(), string("p")),
            ("agentId".into(), string(agent)),
            ("status".into(), string("running")),
        ]
        .into(),
    }
}

fn mark_busy(rig: &Rig, agent: char) {
    rig.0
        .lock()
        .unwrap()
        .records
        .insert("runs".into(), vec![running_run(&id(agent))]);
}

fn request(policy: JsonValue, dry_run: bool, age_days: u64) -> DataRetentionRequest {
    DataRetentionRequest {
        data_dir: PathBuf::from("data"),
        project: wefton_feature_ports::projects::ProjectRecord {
            id: "p".into(),
            name: "project".into(),
            repo: None,
            policy,
            created_at: UNIX_EPOCH,
        },
        actor: "human:owner".into(),
        dry_run,
        now: UNIX_EPOCH + Duration::from_secs(age_days * 86_400),
    }
}

fn exists(rig: &Rig, relative: &str) -> bool {
    rig.0
        .lock()
        .unwrap()
        .files
        .contains_key(&PathBuf::from("data").join(relative))
}

#[test]
fn reports_retention_age_and_size() {
    let old = Rig::fixture();
    seed_file(&old, "reports/p/t1.md", 20);
    seed_file(&old, "reports/p/t1.r2.md", 20);
    seed_file(&old, "reports/other/x.md", 20);
    seed_file(&old, "reports/p/notes.txt", 20);
    seed_run_with_sidecar(&old, "runs/a.log", 'd');
    mark_busy(&old, 'd');
    let result = prune_data_dir(&old, &old, &request(defaults(), false, 100)).unwrap();
    assert_eq!(result.skipped, None);
    assert_eq!(result.counts["reports.pruned"].records, 2);
    assert_eq!(result.counts["reports.kept"].records, 1);
    assert_eq!(result.counts["reports.unknown_owner"].records, 1);
    assert_eq!(result.counts["pruned"].records, 2);
    assert!(!exists(&old, "reports/p/t1.md"));
    assert!(!exists(&old, "reports/p/t1.r2.md"));

    assert!(exists(&old, "reports/other/x.md"));
    assert!(exists(&old, "reports/p/notes.txt"));
    assert!(exists(&old, "runs/a.log"));

    let young = Rig::fixture();
    seed_file(&young, "reports/p/t1.md", 20);
    let result = prune_data_dir(&young, &young, &request(defaults(), false, 10)).unwrap();
    assert_eq!(result.counts["reports.pruned"].records, 0);
    assert_eq!(result.counts["reports.kept"].records, 1);
    assert!(exists(&young, "reports/p/t1.md"));

    let sized = Rig::fixture();
    seed_file(&sized, "reports/p/a.md", 600_000);
    seed_file(&sized, "reports/p/b.md", 600_000);
    seed_file(&sized, "reports/p/c.md", 600_000);
    seed_file(&sized, "reports/other/x.md", 20);
    let capped = policy(14, 7, 90, 1, 14, 2048);
    let result = prune_data_dir(&sized, &sized, &request(capped, false, 10)).unwrap();
    assert_eq!(result.counts["reports.pruned"].records, 3);
    assert_eq!(result.counts["reports.kept"].records, 1);
    assert!(!exists(&sized, "reports/p/a.md"));
    assert!(!exists(&sized, "reports/p/b.md"));
    assert!(exists(&sized, "reports/p/c.md"));
    assert!(!exists(&sized, "reports/other/x.md"));

    let dry = Rig::fixture();
    seed_file(&dry, "reports/p/t1.md", 20);
    seed_file(&dry, "reports/p/t1.r2.md", 20);
    let before = dry.0.lock().unwrap().files.len();
    let result = prune_data_dir(&dry, &dry, &request(defaults(), true, 100)).unwrap();
    assert!(result.dry_run);
    assert_eq!(result.counts["reports.pruned"].records, 2);
    assert_eq!(dry.0.lock().unwrap().files.len(), before);
    assert!(exists(&dry, "reports/p/t1.md"));
    assert!(exists(&dry, "reports/p/t1.r2.md"));
    assert_eq!(dry.0.lock().unwrap().writes, 0);
}

#[test]
fn retained_review_copies_pruned() {
    let old = Rig::fixture();
    seed_file(&old, "review-copies-retained/c1/f.bin", 50);
    seed_file(&old, "review-copies-retained/old.bin", 50);
    seed_file(&old, "reports/p/t1.md", 20);
    seed_file(&old, "top.txt", 20);
    let result = prune_data_dir(&old, &old, &request(defaults(), false, 30)).unwrap();
    assert_eq!(result.skipped, None);
    assert_eq!(result.counts["review_copies_retained.pruned"].records, 2);
    assert_eq!(result.counts["review_copies_retained.kept"].records, 0);
    assert_eq!(result.counts["reports.pruned"].records, 0);
    assert_eq!(result.counts["reports.kept"].records, 1);
    assert!(!exists(&old, "review-copies-retained/c1/f.bin"));
    assert!(!exists(&old, "review-copies-retained/old.bin"));
    assert!(
        !old.0
            .lock()
            .unwrap()
            .directories
            .contains(&PathBuf::from("data/review-copies-retained/c1"))
    );
    assert!(exists(&old, "reports/p/t1.md"));
    assert!(exists(&old, "top.txt"));

    let young = Rig::fixture();
    seed_file(&young, "review-copies-retained/c1/f.bin", 50);
    seed_file(&young, "review-copies-retained/old.bin", 50);
    let result = prune_data_dir(&young, &young, &request(defaults(), false, 2)).unwrap();
    assert_eq!(result.counts["review_copies_retained.pruned"].records, 0);
    assert_eq!(result.counts["review_copies_retained.kept"].records, 2);
    assert!(exists(&young, "review-copies-retained/c1/f.bin"));
    assert!(exists(&young, "review-copies-retained/old.bin"));
}

#[test]
fn crmaint03_fresh() {
    let rig = Rig::fixture();
    seed_file(&rig, "reports/p/victim.md", 5);
    seed_file(&rig, "reports/p/sibling.md", 3);
    seed_file(&rig, "review-copies-retained/c1/old", 3);
    rig.0.lock().unwrap().after_barrier = Some(|m| {
        m.fresh_report = true;
        m.files
            .insert("data/reports/p/victim.md".into(), b"fresh".to_vec());
        m.files
            .insert("data/review-copies-retained/c1/new".into(), b"new".to_vec());
    });
    let result = prune_data_dir(&rig, &rig, &request(defaults(), false, 100)).unwrap();
    assert!(exists(&rig, "reports/p/victim.md"));
    assert!(exists(&rig, "review-copies-retained/c1/new"));
    assert!(!exists(&rig, "reports/p/sibling.md"));
    assert_eq!(result.counts["reports.kept"].records, 1);
    assert_eq!(result.counts["review_copies_retained.kept"].records, 1);
}

#[test]
fn crmaint03_barrier() {
    let rig = Rig::fixture();
    seed_file(&rig, "reports/p/victim.md", 3);
    rig.0.lock().unwrap().after_barrier = Some(|m| {
        m.records.insert(
            "audit-obligations".into(),
            vec![StoredRecord {
                id: "late".into(),
                version: 1,
                fields: Default::default(),
            }],
        );
    });
    let request = request(defaults(), false, 100);
    let result = prune_data_dir(&rig, &rig, &request).unwrap();
    assert!(exists(&rig, "reports/p/victim.md"));
    assert_eq!(result.reason.as_deref(), Some("audit_pending"));
    rig.0.lock().unwrap().records.remove("audit-obligations");
    assert_eq!(
        prune_data_dir(&rig, &rig, &request).unwrap().counts["reports.pruned"].records,
        1
    );
}

#[test]
fn crmaint05_metadata() {
    use wefton_maintenance::ops_reverify_delete::*;
    let rig = Rig::fixture();
    seed_file(&rig, "file", 3);
    let spec = PlanSpec {
        target_id: "file".into(),
        actor: "human:test".into(),
        root: "data".into(),
        relative: "file".into(),
        owner: OwnerExpectation::Present {
            collection: "projects".into(),
            id: "p".into(),
            version: 1,
        },
        eligibility: Eligibility::Any,
    };
    rig.0.lock().unwrap().metadata_error = true;
    let captured = capture_plan(&rig, spec.clone());
    seed_file(&rig, "file", 9);
    rig.0.lock().unwrap().metadata_error = false;
    if let Ok(plan) = captured {
        let _ = verify_then_delete(&rig, &plan);
    }
    assert!(exists(&rig, "file"));
    assert!(rig.0.lock().unwrap().events.is_empty());
    let plan = capture_plan(&rig, spec).unwrap();
    assert!(matches!(
        verify_then_delete(&rig, &plan),
        DeleteOutcome::Deleted
    ));
}

#[test]
fn crmaint03_history() {
    let rig = Rig::fixture();
    let req = request(defaults(), false, 100);
    let mut baseline = None;
    seed_run_with_sidecar(&rig, "runs/old.log", 'd');
    prune_data_dir(&rig, &rig, &req).unwrap();
    assert!(!exists(&rig, "runs/old.log"));
    for n in [1, 1000] {
        {
            let mut m = rig.0.lock().unwrap();
            // Reuse the completed pair to vary historical cardinality without
            // running another thousand passes in the suite.
            for collection in ["retention-intents", "retention-outcomes"] {
                let rows = m.records.get_mut(collection).unwrap();
                for i in 1..n {
                    let mut row = rows[0].clone();
                    row.id = format!("completed-{i}");
                    rows.push(row);
                }
            }
            m.reads = 0;
        }
        prune_data_dir(&rig, &rig, &req).unwrap();
        let m = rig.0.lock().unwrap();
        assert_eq!(m.records["retention-outcomes"].len(), n);
        assert_eq!(m.reads, *baseline.get_or_insert(m.reads));
    }
}

#[test]
fn crmaint03_scaling() {
    for n in [16, 32] {
        let rig = Rig::fixture();
        for i in 0..n {
            seed_run_with_sidecar(&rig, &format!("runs/old{i}.log"), 'd');
        }
        seed_run_with_sidecar(&rig, "runs/huge.log", 'd');
        rig.0
            .lock()
            .unwrap()
            .files
            .get_mut(Path::new("data/runs/huge.json"))
            .unwrap()
            .resize(16385, b' ');
        let req = request(defaults(), false, 100);
        prune_data_dir(&rig, &rig, &req).unwrap();
        assert!(!exists(&rig, "runs/old15.log"));
        let m = rig.0.lock().unwrap();
        assert!(
            m.listings < 12 && m.unbounded_reads == 0,
            "{} listings, {} unbounded reads",
            m.listings,
            m.unbounded_reads
        );
        assert!(m.sidecar_budget <= (2 * n + 1) * 16385);
        drop(m);
        assert!(exists(&rig, "runs/huge.log"));
        seed_run_with_sidecar(&rig, "runs/late.log", 'd');
        rig.0.lock().unwrap().reactivate = true;
        prune_data_dir(&rig, &rig, &req).unwrap();
        assert!(exists(&rig, "runs/late.log"));
    }
}
