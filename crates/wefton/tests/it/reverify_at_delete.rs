//! ACCEPTANCE:

#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use wefton_foundation::core_error::JsonValue;
use wefton_maintenance::ops_reverify_delete::{
    DeleteOutcome, Eligibility, OwnerExpectation, PlanSpec, SkipReason, capture_plan,
    verify_then_delete,
};
use wefton_state_ports::store::{InsertRecord, StatePorts};
use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
use wefton_storage::st_store::{
    FileStoreOptions, StorageStatePorts, open_file_store, storage_state_ports,
};

fn temp_data_dir(tag: &str) -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix(&format!("wefton reverify 数据 {tag}-"))
        .tempdir()
        .unwrap();
    println!("reverify temp data dir: {}", dir.path().display());
    dir
}

fn state_for(data: &Path) -> StorageStatePorts {
    let store_dir = data.join("projects/p1");
    std::fs::create_dir_all(&store_dir).unwrap();
    let store = open_file_store(FileStoreOptions {
        dir: store_dir,
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 1024 * 1024,
    });
    let audit = open_audit_log(AuditLogOptions {
        file: data.join("audit.log"),
        lock_timeout: Duration::from_secs(5),
        max_segment_bytes: 1024 * 1024,
    });
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(data).unwrap();
    let creds = wefton_host_state::signin_store::host_credential_store(data, vec![]).unwrap();
    storage_state_ports(store, audit, Box::new(fs), Box::new(creds))
}

fn spec(
    data: &Path,
    target_id: &str,
    relative: &str,
    owner: OwnerExpectation,
    eligibility: Eligibility,
) -> PlanSpec {
    PlanSpec {
        target_id: target_id.to_string(),
        actor: "human:alice".to_string(),
        root: data.to_path_buf(),
        relative: PathBuf::from(relative),
        owner,
        eligibility,
    }
}

fn insert(state: &dyn StatePorts, collection: &str, id: &str, fields: &[(&str, &str)]) {
    state
        .store()
        .insert(
            collection,
            &InsertRecord {
                id: id.to_string(),
                fields: fields
                    .iter()
                    .map(|(key, value)| (key.to_string(), JsonValue::String(value.to_string())))
                    .collect::<BTreeMap<_, _>>(),
            },
        )
        .unwrap();
}

fn audit_actions(state: &dyn StatePorts) -> Vec<String> {
    state
        .audit()
        .read_tail(20, &mut |_| {})
        .unwrap()
        .iter()
        .map(|record| record.action.clone())
        .collect()
}

#[test]
fn reverify_r1_replaced_target_skipped_changed_identity() {
    let temp = temp_data_dir("r1");
    let data = temp.path();
    let state = state_for(data);
    let target = data.join("old/report.txt");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, b"original").unwrap();
    let plan = capture_plan(
        &state,
        spec(
            data,
            "report-1",
            "old/report.txt",
            OwnerExpectation::Absent {
                collection: "reports".into(),
                id: "report-1".into(),
            },
            Eligibility::Any,
        ),
    )
    .unwrap();

    let recorded_modified = plan.modified.expect("snapshot records mtime");
    std::fs::remove_file(&target).unwrap();
    std::fs::write(&target, b"replacem").unwrap();
    let file = std::fs::File::options().write(true).open(&target).unwrap();
    file.set_times(std::fs::FileTimes::new().set_modified(recorded_modified))
        .unwrap();
    drop(file);
    let outcome = verify_then_delete(&state, &plan);
    assert!(
        matches!(outcome, DeleteOutcome::Skipped(SkipReason::ChangedIdentity)),
        "expected Skipped(ChangedIdentity), got {outcome:?}"
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"replacem");
    assert!(
        audit_actions(&state)
            .iter()
            .any(|a| a == "reverify_delete.skipped")
    );
}

#[test]
fn reverify_r1_reused_identity_same_size_forged_mtime_is_still_skipped() {
    // A replacement that reuses the inode with the same size and a forged
    // mtime passes the identity/size/mtime checks on filesystems without
    // birth time (birth_time falls back to UNIX_EPOCH, e.g. overlayfs).
    // Stealing the replacement's live identity simulates exactly that
    // observation; only the captured content hash still refuses.
    let temp = temp_data_dir("r1-reuse");
    let data = temp.path();
    let state = state_for(data);
    let target = data.join("old/report.txt");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, b"original").unwrap();
    let owner = || OwnerExpectation::Absent {
        collection: "reports".into(),
        id: "report-1".into(),
    };
    let mut plan = capture_plan(
        &state,
        spec(
            data,
            "report-1",
            "old/report.txt",
            owner(),
            Eligibility::Any,
        ),
    )
    .unwrap();
    assert!(
        plan.content_sha256.is_some(),
        "small files must carry a content hash"
    );

    let recorded_modified = plan.modified.expect("snapshot records mtime");
    std::fs::remove_file(&target).unwrap();
    std::fs::write(&target, b"replacem").unwrap();
    let file = std::fs::File::options().write(true).open(&target).unwrap();
    file.set_times(std::fs::FileTimes::new().set_modified(recorded_modified))
        .unwrap();
    drop(file);
    let live = capture_plan(
        &state,
        spec(
            data,
            "report-1",
            "old/report.txt",
            owner(),
            Eligibility::Any,
        ),
    )
    .unwrap();
    plan.identity = live.identity;
    let outcome = verify_then_delete(&state, &plan);
    assert!(
        matches!(outcome, DeleteOutcome::Skipped(SkipReason::ChangedIdentity)),
        "expected Skipped(ChangedIdentity), got {outcome:?}"
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"replacem");
    assert!(
        audit_actions(&state)
            .iter()
            .any(|a| a == "reverify_delete.skipped")
    );
}

#[test]
fn reverify_r2_orphan_gains_owner_skipped_owned() {
    let temp = temp_data_dir("r2");
    let data = temp.path();
    let state = state_for(data);
    let target = data.join("orphans/agent-1/keep.txt");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, b"keep").unwrap();
    let plan = capture_plan(
        &state,
        spec(
            data,
            "agent-1",
            "orphans/agent-1",
            OwnerExpectation::Absent {
                collection: "agents".into(),
                id: "agent-1".into(),
            },
            Eligibility::Any,
        ),
    )
    .unwrap();
    insert(&state, "agents", "agent-1", &[("status", "IDLE")]);
    let outcome = verify_then_delete(&state, &plan);
    assert!(
        matches!(outcome, DeleteOutcome::Skipped(SkipReason::Owned)),
        "expected Skipped(Owned), got {outcome:?}"
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"keep");
}

#[test]
fn reverify_r3_symlink_component_skipped_escape() {
    let temp = temp_data_dir("r3");
    let data = temp.path();
    let external = temp_data_dir("outside");
    let outside = external.path();
    std::fs::write(outside.join("item.txt"), b"outside-bytes").unwrap();
    let state = state_for(data);
    let target = data.join("work/item.txt");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, b"inside").unwrap();
    let plan = capture_plan(
        &state,
        spec(
            data,
            "item-1",
            "work/item.txt",
            OwnerExpectation::Absent {
                collection: "items".into(),
                id: "item-1".into(),
            },
            Eligibility::Any,
        ),
    )
    .unwrap();
    std::fs::remove_dir_all(data.join("work")).unwrap();
    std::os::unix::fs::symlink(outside, data.join("work")).unwrap();
    let outcome = verify_then_delete(&state, &plan);
    assert!(
        matches!(outcome, DeleteOutcome::Skipped(SkipReason::Escape)),
        "expected Skipped(Escape), got {outcome:?}"
    );
    assert_eq!(
        std::fs::read(outside.join("item.txt")).unwrap(),
        b"outside-bytes"
    );
}

#[test]
fn reverify_r4_unchanged_eligible_deleted_with_audit() {
    let temp = temp_data_dir("r4");
    let data = temp.path();
    let state = state_for(data);
    let target = data.join("old/report.txt");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, b"stale").unwrap();
    let file = std::fs::File::options().write(true).open(&target).unwrap();
    file.set_times(
        std::fs::FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(3 * 86_400)),
    )
    .unwrap();
    drop(file);
    insert(&state, "reports", "report-4", &[("status", "STALE")]);
    let owner_version = state
        .store()
        .get("reports", "report-4")
        .unwrap()
        .unwrap()
        .version;
    let plan = capture_plan(
        &state,
        spec(
            data,
            "report-4",
            "old/report.txt",
            OwnerExpectation::Present {
                collection: "reports".into(),
                id: "report-4".into(),
                version: owner_version,
            },
            Eligibility::AgePastCutoff {
                cutoff: SystemTime::now() - Duration::from_secs(86_400),
            },
        ),
    )
    .unwrap();
    let outcome = verify_then_delete(&state, &plan);
    assert!(
        matches!(outcome, DeleteOutcome::Deleted),
        "expected Deleted, got {outcome:?}"
    );
    assert!(!target.exists());
    let records = state.audit().read_tail(20, &mut |_| {}).unwrap();
    assert!(
        records
            .iter()
            .any(|r| r.action == "reverify_delete.deleted"),
        "expected a reverify_delete.deleted audit line, got {:?}",
        records.iter().map(|r| &r.action).collect::<Vec<_>>()
    );
}

#[test]
fn reverify_r4_age_becomes_ineligible_after_capture_skipped() {
    let temp = temp_data_dir("r4age");
    let data = temp.path();
    let state = state_for(data);
    let target = data.join("old/report.txt");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, b"stale").unwrap();
    let file = std::fs::File::options().write(true).open(&target).unwrap();
    file.set_times(
        std::fs::FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(3 * 86_400)),
    )
    .unwrap();
    drop(file);
    let mut plan = capture_plan(
        &state,
        spec(
            data,
            "report-age-1",
            "old/report.txt",
            OwnerExpectation::Absent {
                collection: "reports".into(),
                id: "report-age-1".into(),
            },
            Eligibility::AgePastCutoff {
                cutoff: SystemTime::now() - Duration::from_secs(86_400),
            },
        ),
    )
    .unwrap();
    plan.size = None;
    plan.modified = None;
    let file = std::fs::File::options().write(true).open(&target).unwrap();
    file.set_times(std::fs::FileTimes::new().set_modified(SystemTime::now()))
        .unwrap();
    drop(file);
    let outcome = verify_then_delete(&state, &plan);
    assert!(
        matches!(outcome, DeleteOutcome::Skipped(SkipReason::Ineligible)),
        "expected Skipped(Ineligible), got {outcome:?}"
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"stale");
    assert!(
        audit_actions(&state)
            .iter()
            .any(|a| a == "reverify_delete.skipped")
    );
}

#[test]
fn reverify_r5_reopened_task_skipped_ineligible() {
    let temp = temp_data_dir("r5");
    let data = temp.path();
    let state = state_for(data);
    insert(&state, "tasks", "task-1", &[("status", "DONE")]);
    let target = data.join("tasks/task-1/out.txt");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, b"output").unwrap();
    let plan = capture_plan(
        &state,
        spec(
            data,
            "task-1",
            "tasks/task-1",
            OwnerExpectation::Absent {
                collection: "agents".into(),
                id: "task-1".into(),
            },
            Eligibility::TaskTerminal {
                collection: "tasks".into(),
                id: "task-1".into(),
                status_field: "status".into(),
                terminal: vec!["DONE".into(), "CANCELLED".into()],
            },
        ),
    )
    .unwrap();
    state
        .store()
        .update("tasks", "task-1", None, &mut |row| {
            row.fields
                .insert("status".to_string(), JsonValue::String("OPEN".to_string()));
            Ok(Some(row.clone()))
        })
        .unwrap();
    let outcome = verify_then_delete(&state, &plan);
    assert!(
        matches!(outcome, DeleteOutcome::Skipped(SkipReason::Ineligible)),
        "expected Skipped(Ineligible), got {outcome:?}"
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"output");
}

#[test]
fn plan_without_owner_proof_cannot_be_built() {
    let temp = temp_data_dir("noproof");
    let data = temp.path();
    let state = state_for(data);
    let target = data.join("old/report.txt");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, b"stale").unwrap();
    insert(&state, "reports", "report-9", &[("status", "STALE")]);
    let live_version = state
        .store()
        .get("reports", "report-9")
        .unwrap()
        .unwrap()
        .version;
    let plan = capture_plan(
        &state,
        spec(
            data,
            "report-9",
            "old/report.txt",
            OwnerExpectation::Present {
                collection: "reports".into(),
                id: "report-9".into(),
                version: live_version.wrapping_add(1),
            },
            Eligibility::Any,
        ),
    )
    .unwrap();
    let outcome = verify_then_delete(&state, &plan);
    assert!(
        matches!(outcome, DeleteOutcome::Skipped(SkipReason::OwnerChanged)),
        "expected Skipped(OwnerChanged), got {outcome:?}"
    );
    assert_eq!(std::fs::read(&target).unwrap(), b"stale");
}
