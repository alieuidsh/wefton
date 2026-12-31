//! ACCEPTANCE:
use wefton_foundation::core_error::{ErrorCode, JsonValue};

#[test]
fn batch_result_json_refuses_empty() {
    let err = wefton_cli::cli_batch::batch_result_json(
        &[],
        &wefton_foundation::redact::held_value_registry(),
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("batch_file_empty".into()))
    );
}

#[test]
fn batch_exit_refuses_empty() {
    let err = wefton_cli::cli_batch::batch_exit(&[]).unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("batch_file_empty".into()))
    );
}

#[test]
fn parse_batch_file_refuses_missing() {
    let root = std::env::temp_dir().join(format!("wefton-f-cli-182-{}", std::process::id()));
    let created = wefton_host_state::fs_boundary::create_filesystem_boundary(&root).unwrap();
    let err = wefton_cli::cli_batch::parse_batch_file(
        std::path::Path::new("missing.json"),
        false,
        created.boundary.as_ref(),
    )
    .unwrap_err();
    assert_eq!(err.code, ErrorCode::InvalidInput);
    assert_eq!(
        err.details.get("reason"),
        Some(&JsonValue::String("batch_file_not_regular".into()))
    );
    wefton_host_state::fs_boundary::cleanup_created_boundary(created).unwrap();
}
