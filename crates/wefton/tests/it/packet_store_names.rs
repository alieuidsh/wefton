//! ACCEPTANCE:

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_review::review::packet::{PacketInput, publish};
use wefton_state_ports::store::object_lease::{ObjectLeasePort, ObjectLiveness};
use wefton_state_ports::store::{InsertRecord, StatePorts};
use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
use wefton_storage::st_store::{FileStoreOptions, open_file_store, storage_state_ports};

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

struct Rig {
    _root: tempfile::TempDir,
    project_dir: PathBuf,
    state: Arc<dyn StatePorts>,
    lease: wefton_storage::st_store::object_lease::ObjectLeaseService,
}

fn rig() -> Rig {
    let root = tempfile::tempdir().expect("temp root");
    let base = root.path().to_path_buf();
    let project_dir = base.join("projects").join("p1");
    let work = project_dir.join("work");
    std::fs::create_dir_all(work.join("snap")).expect("work dirs");
    std::fs::write(work.join("subject.txt"), b"brief text\n").expect("subject file");
    std::fs::write(work.join("snap").join("a.txt"), b"A\n").expect("snapshot file");
    let store = open_file_store(FileStoreOptions {
        dir: project_dir.clone(),
        lock_timeout: Duration::from_secs(2),
        max_cache_bytes: 1024 * 1024,
    });
    let audit = open_audit_log(AuditLogOptions {
        file: base.join("audit.log"),
        lock_timeout: Duration::from_secs(2),
        max_segment_bytes: 1024 * 1024,
    });
    let filesystem =
        wefton_host_state::fs_boundary::host_filesystem_adapter(&base).expect("filesystem adapter");
    let credentials =
        wefton_host_state::signin_store::host_credential_store(&base, vec![]).expect("credentials");
    let state: Arc<dyn StatePorts> = Arc::new(storage_state_ports(
        store,
        audit,
        Box::new(filesystem),
        Box::new(credentials),
    ));

    let lease = wefton::store_lease::open_store_lease_service(&base);
    Rig {
        _root: root,
        project_dir,
        state,
        lease,
    }
}

fn seed(rig: &Rig) {
    let work = rig.project_dir.join("work");
    let subject = work.join("subject.txt");

    rig.state
        .store()
        .insert(
            "review-sources",
            &InsertRecord {
                id: "subject-a".to_string(),
                fields: BTreeMap::from([("path".to_string(), text(&subject.to_string_lossy()))]),
            },
        )
        .expect("seed review-sources");
    let entry = JsonValue::Object(BTreeMap::from([
        ("path".to_string(), text("a.txt")),
        ("mode".to_string(), text("100644")),
    ]));
    rig.state
        .store()
        .insert(
            "review-snapshots",
            &InsertRecord {
                id: "rev-a".to_string(),
                fields: BTreeMap::from([
                    (
                        "root".to_string(),
                        text(&work.join("snap").to_string_lossy()),
                    ),
                    ("entries".to_string(), JsonValue::Array(vec![entry])),
                ]),
            },
        )
        .expect("seed review-snapshots");
}

fn publish_adhoc(rig: &Rig) -> Result<wefton_review::review::packet::PacketRef, WeftonError> {
    let input = PacketInput::AdhocReview {
        invocation_id: "inv-1".to_string(),
        review_id: "rev-a".to_string(),
        round: 1,
        subject_ref: "subject-a".to_string(),
        constraints_ref: String::new(),
    };
    let deadline = PlatformDeadline {
        operation_id: "op".to_string(),
        phase: "packet".to_string(),
        remaining_ms: 60_000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Verified,
    };
    publish(&input, &deadline, rig.state.as_ref(), &rig.lease)
}

#[test]
fn packet_publish_real_store_project_scope() {
    let rig = rig();

    seed(&rig);
    let published = publish_adhoc(&rig).expect("publish against real store");
    assert_eq!(published.reference_ids, vec!["rev-a-1".to_string()]);

    assert!(
        matches!(rig.lease.liveness("rev-a-1"), ObjectLiveness::Dead),
        "production lease for rev-a-1 must read Dead after publish released it"
    );
    let stored = rig
        .state
        .store()
        .get("review-packets", "rev-a-1")
        .expect("read back packet")
        .expect("packet row exists");
    assert_eq!(stored.id, "rev-a-1");
    assert_eq!(stored.fields.get("review_id"), Some(&text("rev-a")));
    assert_eq!(stored.fields.get("kind"), Some(&text("adhoc_review")));
    let brief = std::fs::read(published.path.join("brief.md")).expect("published brief");
    assert_eq!(brief, b"brief text\n");
    let report = std::fs::read(published.path.join("worker-report.md")).expect("published report");
    assert_eq!(
        report,
        wefton_review::review::packet::no_worker_report_payload()
    );
}
