#![cfg(target_os = "linux")]

use crate::harness;

use std::sync::Arc;
use wefton_artifacts::native_release::{
    NativeStageRequest, create_staging, register_native_owned_root, stage_candidate,
};
use wefton_artifacts::native_verify::{IntegrityVerifier, Sha256FileVerifier};
use wefton_foundation::core_error::{ErrorCode, JsonValue};

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn verifiers() -> Vec<Arc<dyn IntegrityVerifier>> {
    vec![Arc::new(Sha256FileVerifier::default())]
}

fn stage_request(
    scope: wefton_contracts::platform_records::PlatformScope,
    operation_id: &str,
) -> NativeStageRequest {
    NativeStageRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-p11accept".into(),
        scope,
        reason_code: "native_stage".into(),
        runtime_id: "p11accept".into(),
        mode: "native".into(),
        channel: "stable".into(),
        selected_version: None,
        actor: "human:test".into(),
        operation_id: operation_id.into(),
    }
}

#[test]
fn p11_artverify_stage_verifies_before_extract() {
    let h = harness::Prod::new();
    let state: &dyn wefton_state_ports::store::StatePorts = &*h.state_inputs().state;
    let http: &dyn wefton_execution_ports::http::HttpPort = &*h.execution_inputs().http;
    let scope = h.execution_inputs().platform_scope.clone();
    let owned = h.data_dir().join("owned-root");
    std::fs::create_dir_all(&owned).expect("owned root dir exists");
    let owned = owned.canonicalize().expect("canonical owned root");
    register_native_owned_root(state, &owned).expect("owned root registers");

    let bytes = b"p11-acceptance-bytes".to_vec();
    let digest = sha256_hex(&bytes);
    let origin = harness::ext::native_release::PinnedReleaseOrigin::new(digest.clone(), bytes);
    let mut staged = create_staging(state, "p11accept", "op-match").expect("staging claimed");
    let identity = stage_candidate(
        &origin,
        state,
        http,
        &verifiers(),
        &stage_request(scope.clone(), "op-match"),
        &mut staged,
    )
    .expect("matching digest stages");
    assert_eq!(
        origin.extract_calls(),
        1,
        "verified bytes extract exactly once"
    );
    match identity.integrity_evidence {
        wefton_contracts::platform_policy_records::IntegrityEvidence::PublishedVerified(
            evidence,
        ) => {
            assert_eq!(evidence.algorithm, "sha256");
            assert!(evidence.result, "evidence records a pass");
            assert_eq!(evidence.evidence_ref, digest);
        }
        other => panic!("expected published_verified, got {other:?}"),
    }
    drop(staged);

    let bytes = b"p11-acceptance-tampered".to_vec();
    let origin = harness::ext::native_release::PinnedReleaseOrigin::new(
        sha256_hex(b"p11-acceptance-untampered"),
        bytes,
    );
    let mut staged = create_staging(state, "p11accept", "op-tamper").expect("staging claimed");
    let error = stage_candidate(
        &origin,
        state,
        http,
        &verifiers(),
        &stage_request(scope, "op-tamper"),
        &mut staged,
    )
    .expect_err("tampered bytes must not stage");
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("integrity_failed".into())),
        "tamper refuses with integrity_failed"
    );
    assert_eq!(origin.extract_calls(), 0, "unverified bytes never extract");
    assert!(
        !owned
            .join("runtimes/p11accept/staging/op-tamper/artifact.bin")
            .exists(),
        "failed artifact is removed from staging"
    );
}
