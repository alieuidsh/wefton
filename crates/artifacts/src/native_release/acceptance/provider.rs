use super::*;
#[test]
fn crartifacts_25_list_entry() {
    let mut provider = CompositionFixture::new().assembled();
    super::super::acquire::tests::listed_archive(std::sync::Arc::get_mut(&mut provider).unwrap());
}

#[test]
fn na_selected_only() {
    use super::super::AcquisitionAdapter;
    let f = CompositionFixture::new();
    let adapter = f.assembled();
    assert_eq!(adapter.runtime_id(), "openai.codex");
    let registered: std::sync::Arc<dyn super::super::AcquisitionAdapter> = adapter.clone();
    let selected =
        super::super::adapter_for(std::slice::from_ref(&registered), "openai.codex").unwrap();
    assert!(std::sync::Arc::ptr_eq(&registered, &selected));
    let request = super::super::NativeStageRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "synthetic".into(),
        scope: f.execution.platform_scope.clone(),
        reason_code: "fixture".into(),
        runtime_id: "openai.codex".into(),
        mode: "native-rpc".into(),
        channel: "stable".into(),
        selected_version: None,
        actor: "human:test".into(),
        operation_id: "op-1".into(),
    };
    let result = adapter.resolve(&request, f.execution.http.as_ref());
    // Windows resolves only with a native-catalog SHA-256 pin; the
    // catalog has none for the Windows Codex row, so a Windows host gets Unsupported
    // here, as na_windows_provider_refuses_unpinned asserts for a Windows scope.
    if cfg!(target_os = "linux") && cfg!(target_arch = "x86_64") {
        let release = result.unwrap();
        assert_eq!(release.release, "0.180.0");
        assert!(
            release
                .source
                .starts_with("https://registry.npmjs.org/@openai/codex/-/")
        );
    } else {
        assert_eq!(result.unwrap_err().code, ErrorCode::Unsupported);
    }
    f.assert_no_effects();
}

#[test]
fn na_windows_provider_refuses_unpinned() {
    // Production-entry regression for the Windows acquisition fix: drive the
    // assembled AcquisitionProvider (assemble_acquisition -> adapter_for ->
    // resolve) with a Windows request scope, on any host OS. The embedded
    // catalog has no archive SHA-256 for the Windows Codex row, so resolve
    // must refuse (Unsupported/unconfirmed) instead of returning an
    // unpinned ResolvedRelease. Reverting only the provider refusal in
    // acquire.rs makes this fail with an Ok value on every platform.
    let f = CompositionFixture::new();
    let adapter = f.assembled();
    let registered: std::sync::Arc<dyn super::super::AcquisitionAdapter> = adapter.clone();
    let selected =
        super::super::adapter_for(std::slice::from_ref(&registered), "openai.codex").unwrap();
    assert!(std::sync::Arc::ptr_eq(&registered, &selected));
    let mut scope = f.execution.platform_scope.clone();
    scope.os = "windows".into();
    let request = super::super::NativeStageRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "synthetic".into(),
        scope,
        reason_code: "fixture".into(),
        runtime_id: "openai.codex".into(),
        mode: "native-rpc".into(),
        channel: "stable".into(),
        selected_version: None,
        actor: "human:test".into(),
        operation_id: "op-1".into(),
    };
    let error = selected
        .resolve(&request, f.execution.http.as_ref())
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("unconfirmed".into()))
    );
    f.assert_no_effects();
}

#[test]
fn na_missing_adapter() {
    let f = CompositionFixture::new();
    let adapter: std::sync::Arc<dyn super::super::AcquisitionAdapter> = f.assembled();
    let err = match super::super::adapter_for(&[adapter], "pi.pi") {
        Err(err) => err,
        Ok(_) => panic!("unexpected adapter"),
    };
    assert_eq!(err.code, ErrorCode::Unsupported);
    assert_eq!(err.message, "native acquisition adapter is unconfirmed");
    assert_eq!(
        err.details,
        BTreeMap::from([(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String("unconfirmed".into())
        )])
    );
    f.assert_no_effects();
}

#[test]
fn na_constructor_effect_free() {
    use std::sync::Arc;
    let f = CompositionFixture::new();
    let provider = f.assembled();
    assert!(Arc::ptr_eq(&provider.state.state, &f.state.state));
    assert!(Arc::ptr_eq(&provider.state.filesystem, &f.state.filesystem));
    assert!(Arc::ptr_eq(
        &provider.state.folder_guard,
        &f.state.folder_guard
    ));
    assert!(Arc::ptr_eq(
        &provider.state.token_issuer,
        &f.state.token_issuer
    ));
    assert!(Arc::ptr_eq(
        &provider.state.token_verifier,
        &f.state.token_verifier
    ));
    assert!(Arc::ptr_eq(&provider.state.held, &f.state.held));
    assert_eq!(provider.state.data_dir, f.state.data_dir);
    assert!(Arc::ptr_eq(
        &provider.execution.process,
        &f.execution.process
    ));
    assert!(Arc::ptr_eq(&provider.execution.probe, &f.execution.probe));
    assert!(Arc::ptr_eq(
        &provider.execution.backend,
        &f.execution.backend
    ));
    assert!(Arc::ptr_eq(
        &provider.execution.registration,
        &f.execution.registration
    ));
    assert!(Arc::ptr_eq(&provider.execution.http, &f.execution.http));
    assert!(Arc::ptr_eq(&provider.execution.clock, &f.execution.clock));
    assert!(Arc::ptr_eq(
        &provider.execution.transports[0],
        &f.execution.transports[0]
    ));
    assert!(Arc::ptr_eq(
        &provider.execution.status_exclusion,
        &f.execution.status_exclusion
    ));
    assert!(Arc::ptr_eq(
        &provider.execution.git_run,
        &f.execution.git_run
    ));
    assert!(Arc::ptr_eq(
        &provider.execution.runner_host,
        &f.execution.runner_host
    ));
    assert!(Arc::ptr_eq(
        &provider.execution.os_events,
        &f.execution.os_events
    ));
    assert!(Arc::ptr_eq(
        &provider.execution.runtime_probe_inputs,
        &f.execution.runtime_probe_inputs
    ));
    assert!(Arc::ptr_eq(&provider.services, &f.services));
    assert_eq!(provider.canonical_root, "/synthetic/root");
    assert_eq!(
        provider.execution.platform_scope,
        f.execution.platform_scope
    );
    assert_eq!(
        provider.execution.child_environment,
        f.execution.child_environment
    );
    assert_eq!(
        provider.execution.verification_probe,
        f.execution.verification_probe
    );
    f.assert_no_effects();
}

pub(super) fn current_root_refusal() -> ErrorCode {
    let f = CompositionFixture::new();
    let err = super::super::create_staging(f.state.state.as_ref(), "openai.codex", "op-1")
        .expect_err("native root collection refusal");
    assert_eq!(err.message, "owned runtimes root is not configured");
    assert_eq!(
        err.details,
        BTreeMap::from([(
            "reason".into(),
            JsonValue::String("native_stage_root_missing".into())
        )])
    );
    assert_eq!(f.state_peer.store.reads.load(Ordering::SeqCst), 1);
    assert_eq!(f.state_peer.store.writes.load(Ordering::SeqCst), 0);
    assert_eq!(f.state_peer.filesystem_requests.load(Ordering::SeqCst), 0);
    assert_eq!(f.fs_peer.calls.load(Ordering::SeqCst), 0);
    err.code
}

#[test]
fn na_request_runtime_mismatch() {
    stage_paths::exercise("runtime", None);
}
#[test]
fn na_request_operation_mismatch() {
    stage_paths::exercise("operation", None);
}
#[test]
fn na_fresh_stable() {
    stage_paths::exercise("success", None);
}
#[test]
fn na_explicit_version() {
    stage_paths::exercise("success", Some("98.0.0"));
}
#[test]
fn na_explicit_channel() {
    stage_paths::exercise("channel", None);
}
#[test]
fn na_order_integrity_before_extract() {
    stage_paths::exercise("success", None);
}
#[test]
fn na_published_mismatch() {
    stage_paths::exercise("mismatch", None);
}
#[test]
fn na_missing_evidence() {
    stage_paths::exercise("missing", None);
}

#[test]
fn na_no_publication() {
    stage_paths::exercise("mismatch", None);
}
#[test]
fn na_truncated_download() {
    assert!(super::super::acquire::tests::transfer_refused("truncated"));
}
#[test]
fn na_oversized_download() {
    assert!(super::super::acquire::tests::transfer_refused("oversized"));
}
#[test]
fn na_transfer_count_lies() {
    assert!(super::super::acquire::tests::transfer_refused("count"));
}
#[test]
fn na_empty_download() {
    stage_paths::exercise("empty", None);
}
#[test]
fn na_http_refusals() {
    stage_paths::exercise("download", None);
}
#[test]
fn na_unapproved_url() {
    stage_paths::exercise("denied", None);
}
#[test]
fn na_stage_contained() {
    stage_paths::exercise("success", None);
}
