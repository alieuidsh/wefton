//! ACCEPTANCE:
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_storage::{st_audit_log, st_store};

#[test]
fn default_cache_refused() {
    let error = st_store::default_read_cache_bytes().unwrap_err();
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
fn retry_attempts_refused() {
    let error = st_store::transient_retry_max_attempts().unwrap_err();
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
fn retry_backoff_refused() {
    let error = st_store::transient_retry_backoff_step().unwrap_err();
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
fn retry_refused() {
    let error = st_store::retry_transient(&mut || Ok(())).unwrap_err();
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
fn manifest_name_refused() {
    let error = st_audit_log::manifest_file_name().unwrap_err();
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
fn archive_name_refused() {
    let error = st_audit_log::archive_dir_name().unwrap_err();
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
fn segment_name_refused() {
    let error = st_audit_log::segment_file_name(1, 2).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "storage_not_in_first_release".to_string()
        ))
    );
}
