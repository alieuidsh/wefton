//! ACCEPTANCE:

use super::p11_artverify_prod::{claim_staging, real_state, stage_request, temp_root};
use wefton_artifacts::http_transfer::HttpAdapter;
use wefton_artifacts::native_release::{stage_candidate, table_adapter_from_text};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_state_ports::store::StatePorts;

#[test]
fn staging_refuses_before_download_without_archive_sha256() {
    let mut table: serde_json::Value =
        serde_json::from_str(include_str!("../../data/reviewed_releases.json")).unwrap();
    let mut row = table.as_array_mut().unwrap().remove(0);
    row["runtime_id"] = "test.runtime".into();
    // The transfer layer rejects this host before opening a connection.
    for artifact in row["artifacts"].as_array_mut().unwrap() {
        artifact["url"] = "https://%/unpinned.tgz".into();
    }
    let adapter =
        table_adapter_from_text(&serde_json::json!([row]).to_string(), "test.runtime").unwrap();

    let root = temp_root("unpinned");
    let state = real_state(&root);
    let scope = state.filesystem().current_host_scope().unwrap();
    let owned = root.join("owned-root");
    std::fs::create_dir(&owned).unwrap();
    let owned = owned.canonicalize().unwrap();
    let mut staged = claim_staging(state.as_ref(), &owned, "op-unpinned");
    let error = stage_candidate(
        adapter.as_ref(),
        state.as_ref(),
        &HttpAdapter,
        &[],
        &stage_request(scope, "op-unpinned"),
        &mut staged,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("integrity_not_found".into()))
    );
    assert!(
        owned
            .join("runtimes/test.runtime/staging/op-unpinned")
            .read_dir()
            .unwrap()
            .next()
            .is_none()
    );
    drop(staged);
    drop(state);
}
