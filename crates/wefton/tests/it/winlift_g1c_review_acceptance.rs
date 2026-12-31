//! ACCEPTANCE:
#![cfg(target_os = "linux")]

#[test]
fn review_verify_rejects_missing_task() {
    let root = tempfile::tempdir().unwrap();
    let output = crate::harness::ext::run_wefton(
        root.path(),
        &["review", "verify", "--actor", "human:operator"],
    );
    assert!(!output.status.success());
    assert!(
        output
            .stderr_str()
            .contains("review verify requires --task"),
        "{}",
        output.stderr_str()
    );
}
