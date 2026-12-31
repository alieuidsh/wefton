//! ACCEPTANCE:
use wefton_foundation::core_error::{ErrorCode, JsonValue};

fn work_dir() -> (tempfile::TempDir, std::path::PathBuf) {
    let base = tempfile::tempdir().expect("tempdir");
    let dir = base.path().join("sp ace 資料");
    std::fs::create_dir(&dir).expect("cjk dir");
    println!("temp dir: {}", dir.display());
    (base, dir)
}

fn entries_sorted(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .expect("read dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

fn assert_deferred_refusal(error: &wefton_foundation::core_error::WeftonError) {
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "storage_not_in_first_release".to_string()
        ))
    );
}

#[test]
fn collection_file_deferred_refusal() {
    let (_guard, dir) = work_dir();
    let before = entries_sorted(&dir);
    let error = wefton_storage::st_store::collection_file(&dir, "tasks").unwrap_err();
    assert_deferred_refusal(&error);
    assert_eq!(entries_sorted(&dir), before);
}

#[test]
fn rename_with_retry_deferred_refusal() {
    let (_guard, dir) = work_dir();
    let from = dir.join("from.bin");
    let to = dir.join("to.bin");
    std::fs::write(&from, b"source-bytes").expect("seed source");
    std::fs::write(&to, b"dest-bytes").expect("seed dest");
    let before = entries_sorted(&dir);
    let error = wefton_storage::st_store::rename_with_retry(&from, &to).unwrap_err();
    assert_deferred_refusal(&error);
    assert_eq!(std::fs::read(&from).expect("source bytes"), b"source-bytes");
    assert_eq!(std::fs::read(&to).expect("dest bytes"), b"dest-bytes");
    assert_eq!(entries_sorted(&dir), before);
}

#[test]
fn persist_atomically_deferred_refusal() {
    let (_guard, dir) = work_dir();
    let target = dir.join("target.json");
    let sibling = dir.join("other.stage");
    std::fs::write(&target, b"old-target-bytes").expect("seed target");
    std::fs::write(&sibling, b"sibling-bytes").expect("seed sibling");
    let before = entries_sorted(&dir);
    let error =
        wefton_storage::st_store::persist_atomically(&target, b"replacement-bytes").unwrap_err();
    assert_deferred_refusal(&error);
    assert_eq!(
        std::fs::read(&target).expect("target bytes"),
        b"old-target-bytes"
    );
    assert_eq!(
        std::fs::read(&sibling).expect("sibling bytes"),
        b"sibling-bytes"
    );
    assert_eq!(entries_sorted(&dir), before);
}

#[test]
fn archive_deferred_refusal() {
    use wefton_state_ports::audit::{AuditArchiveRequest, AuditPort};
    use wefton_storage::st_audit_log::{AuditLogOptions, open_audit_log};
    let (_guard, dir) = work_dir();
    let active = dir.join("audit.log");
    let manifest = dir.join("audit-segments.json");
    std::fs::write(&active, b"active-sentinel").expect("seed active");
    std::fs::write(&manifest, b"manifest-sentinel").expect("seed manifest");
    let log = open_audit_log(AuditLogOptions {
        file: active.clone(),
        lock_timeout: std::time::Duration::from_secs(1),
        max_segment_bytes: 4096,
    });
    let request = AuditArchiveRequest {
        older_than_days: 0.0,
        actor: "human:test".to_string(),
        now: std::time::SystemTime::UNIX_EPOCH,
    };
    let before = entries_sorted(&dir);
    let mut calls: u64 = 0;
    let error = log
        .archive(&request, &mut |_seq: u64| {
            calls += 1;
        })
        .unwrap_err();
    assert_deferred_refusal(&error);
    assert_eq!(calls, 0);
    assert_eq!(
        std::fs::read(&active).expect("active bytes"),
        b"active-sentinel"
    );
    assert_eq!(
        std::fs::read(&manifest).expect("manifest bytes"),
        b"manifest-sentinel"
    );
    assert_eq!(entries_sorted(&dir), before);
}

#[test]
fn checked_segment_path_deferred_refusal() {
    let (_guard, dir) = work_dir();
    let before = entries_sorted(&dir);
    let error =
        wefton_storage::st_audit_log::checked_segment_path(&dir, "audit-1-2.jsonl").unwrap_err();
    assert_deferred_refusal(&error);
    assert_eq!(entries_sorted(&dir), before);
}
