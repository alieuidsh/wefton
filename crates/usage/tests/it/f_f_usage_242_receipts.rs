//! ACCEPTANCE:
#![cfg(target_os = "linux")]
use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, UNIX_EPOCH},
};
use wefton_state_ports::store::{InsertRecord, StatePorts, StorePort};
use wefton_storage::{
    st_audit_log::{AuditLogOptions, open_audit_log},
    st_store::{FileStoreOptions, open_file_store, storage_state_ports},
};
use wefton_usage::accounting::{
    ReceiptOpenRequest, ReceiptPurpose, open_receipt, prune_receipts, read_receipts, receipt_store,
};

#[test]
fn receipt_reader_retains_open_and_monotonic_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("projects/project_00000000000000000000000000000001/locks"))
        .unwrap();
    let global = open_file_store(FileStoreOptions {
        dir: root.into(),
        lock_timeout: Duration::from_secs(1),
        max_cache_bytes: 0,
    });
    global
        .insert(
            "projects",
            &InsertRecord {
                id: "project_00000000000000000000000000000001".into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    let audit = open_audit_log(AuditLogOptions {
        file: root.join("audit.jsonl"),
        lock_timeout: Duration::from_secs(1),
        max_segment_bytes: 100000,
    });
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(root).unwrap();
    let credentials = wefton_host_state::signin_store::host_credential_store(root, vec![]).unwrap();
    let ports = Arc::new(storage_state_ports(
        global,
        audit,
        Box::new(fs),
        Box::new(credentials),
    ));
    let store = receipt_store(ports.clone());
    let empty = read_receipts(&store, "project_00000000000000000000000000000001").unwrap();
    assert!(empty.receipts.is_empty());
    assert!(
        empty
            .diagnostics
            .iter()
            .any(|v| v == "collection_metadata_invalid")
    );
    assert!(
        empty
            .diagnostics
            .iter()
            .any(|v| v == "retention_metadata_invalid")
    );
    let start = UNIX_EPOCH + Duration::from_secs(100);
    let request = ReceiptOpenRequest {
        project_id: "project_00000000000000000000000000000001".into(),
        agent_id: "a1".into(),
        attempt_id: Some("attempt1".into()),
        collector_instance_id: Some("collector1".into()),
        purpose: ReceiptPurpose::Task,
        started_at: Some(start),
        task_id: None,
        run_id: None,
        request_id: None,
        runtime: None,
        host_id: None,
        session_id: None,
        turn_id: None,
    };
    let writer = open_receipt(&store, &request, &wefton_process::clock::NativeClock).unwrap();
    writer.mark_degraded("partial").unwrap();
    let mut second = request.clone();
    second.attempt_id = Some("attempt2".into());
    second.started_at = Some(start - Duration::from_secs(50));
    let _second = open_receipt(&store, &second, &wefton_process::clock::NativeClock).unwrap();
    let now = start + Duration::from_secs(100 * 86400);
    prune_receipts(&store, "project_00000000000000000000000000000001", now).unwrap();
    ports
        .project_store("project_00000000000000000000000000000001")
        .unwrap()
        .insert(
            "accounting-receipts",
            &InsertRecord {
                id: "corrupt".into(),
                fields: BTreeMap::new(),
            },
        )
        .unwrap();
    let result = read_receipts(&store, "project_00000000000000000000000000000001").unwrap();
    assert!(
        result
            .diagnostics
            .iter()
            .any(|v| v.contains("receipt_read_error"))
    );
    assert_eq!(result.collection_started_at, Some(start));
    assert_eq!(
        result.retention_cutoff,
        Some(now - Duration::from_secs(90 * 86400))
    );
    use wefton_feature_ports::usage_reading::TokenSource;
    let snapshot = store
        .snapshot("project_00000000000000000000000000000001")
        .unwrap();
    assert_eq!(snapshot.contributions.len(), 2);
    assert_eq!(
        snapshot.coverage,
        wefton_contracts::usage_records::TokenIntervalCoverage::Partial
    );
    assert!(
        snapshot
            .reasons
            .iter()
            .any(|reason| reason == "accounting_history_expired")
    );
    assert!(
        snapshot
            .reasons
            .iter()
            .any(|reason| reason == "receipt_read_error")
    );
    assert_eq!(result.receipts.len(), 2);
    assert_eq!(result.receipts[0].revision, 1);
    assert_eq!(result.receipts[0].reasons, vec!["partial"]);
    prune_receipts(
        &store,
        "project_00000000000000000000000000000001",
        now - Duration::from_secs(86400),
    )
    .unwrap();
    assert_eq!(
        read_receipts(&store, "project_00000000000000000000000000000001")
            .unwrap()
            .retention_cutoff,
        result.retention_cutoff
    );
    let scoped = ports
        .project_store("project_00000000000000000000000000000001")
        .unwrap();
    let before = scoped.list("accounting-receipts", &|_| true).unwrap().len();
    scoped
        .update("accounting-retention", "day-watermark", None, &mut |row| {
            row.fields.remove("cutoff_seconds");
            Ok(Some(row.clone()))
        })
        .unwrap();
    assert!(
        prune_receipts(
            &store,
            "project_00000000000000000000000000000001",
            now + Duration::from_secs(86400)
        )
        .is_err()
    );
    assert_eq!(
        scoped.list("accounting-receipts", &|_| true).unwrap().len(),
        before
    );
}
