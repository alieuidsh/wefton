use std::path::PathBuf;
use std::sync::Arc;
use wefton_artifacts::native_release::{
    AcquisitionAdapter, NativeStageRequest, ResolvedRelease, StagedArtifact, create_staging,
    register_native_owned_root, stage_candidate,
};
use wefton_artifacts::native_verify::{IntegrityVerifier, Sha256FileVerifier};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_state_ports::store::StatePorts;

pub(super) fn temp_root(prefix: &str) -> wefton_testkit::TempDir {
    wefton_testkit::TempDir::new(&format!("p11-prod-{prefix}"))
}

pub(super) use crate::stage_paths::real_state;

struct PinnedReleaseOrigin {
    digest: Option<String>,
    bytes: Vec<u8>,
    extract_calls: std::sync::Mutex<usize>,
}

impl AcquisitionAdapter for PinnedReleaseOrigin {
    fn runtime_id(&self) -> String {
        "test.runtime".into()
    }
    fn resolve(
        &self,
        request: &NativeStageRequest,
        _http: &dyn wefton_execution_ports::http::HttpPort,
    ) -> Result<ResolvedRelease, wefton_foundation::core_error::WeftonError> {
        Ok(ResolvedRelease {
            release: request.selected_version.clone().unwrap_or("1.0.0".into()),
            source: "https://example.test/p11prod".into(),
            sha256: self.digest.clone(),
        })
    }
    fn download(
        &self,
        _release: &ResolvedRelease,
        stage: &std::path::Path,
        _http: &dyn wefton_execution_ports::http::HttpPort,
    ) -> Result<Vec<PathBuf>, wefton_foundation::core_error::WeftonError> {
        let path = stage.join("artifact.bin");
        std::fs::write(&path, &self.bytes).unwrap();
        Ok(vec![path])
    }
    fn extract(
        &self,
        stage: &std::path::Path,
        downloads: &[PathBuf],
    ) -> Result<StagedArtifact, wefton_foundation::core_error::WeftonError> {
        *self.extract_calls.lock().unwrap() += 1;
        assert_eq!(downloads.len(), 1);
        std::fs::write(stage.join("tool"), &self.bytes).unwrap();
        Ok(StagedArtifact {
            launcher: stage.join("launcher"),
            executable: stage.join("tool"),
            dependencies: Vec::new(),
        })
    }
}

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

pub(super) fn stage_request(
    scope: wefton_contracts::platform_records::PlatformScope,
    operation_id: &str,
) -> NativeStageRequest {
    NativeStageRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-1".into(),
        scope,
        reason_code: "native_stage".into(),
        runtime_id: "test.runtime".into(),
        mode: "native".into(),
        channel: "stable".into(),
        selected_version: None,
        actor: "human:test".into(),
        operation_id: operation_id.into(),
    }
}

pub(super) fn claim_staging(
    state: &dyn wefton_state_ports::store::StatePorts,
    owned: &std::path::Path,
    operation_id: &str,
) -> wefton_artifacts::native_release::StagedCandidate {
    register_native_owned_root(state, owned).unwrap();
    create_staging(state, "test.runtime", operation_id).unwrap()
}

#[test]
fn artverify_file_larger_than_bound_refused() {
    let root = temp_root("bound");
    let state = real_state(&root);
    let http = wefton_artifacts::http_transfer::HttpAdapter;
    let scope = state.filesystem().current_host_scope().unwrap();
    let owned = root.join("owned-root");
    std::fs::create_dir_all(&owned).unwrap();
    let owned = owned.canonicalize().unwrap();
    let mut staged = claim_staging(state.as_ref(), &owned, "op-bound");
    let verifiers: Vec<Arc<dyn IntegrityVerifier>> =
        vec![Arc::new(Sha256FileVerifier::with_max_bytes(4))];
    let origin = PinnedReleaseOrigin {
        digest: Some(sha256_hex(b"1234")),
        bytes: b"12345".to_vec(),
        extract_calls: std::sync::Mutex::new(0),
    };

    let error = stage_candidate(
        &origin,
        state.as_ref(),
        &http,
        &verifiers,
        &stage_request(scope.clone(), "op-bound"),
        &mut staged,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("native_bound_invalid".into()))
    );
    assert_eq!(*origin.extract_calls.lock().unwrap(), 0);
    assert!(
        !owned
            .join("runtimes/test.runtime/staging/op-bound/artifact.bin")
            .exists()
    );
    drop(staged);

    let origin = PinnedReleaseOrigin {
        bytes: b"1234".to_vec(),
        ..origin
    };
    let mut staged = create_staging(state.as_ref(), "test.runtime", "op-at-bound").unwrap();
    stage_candidate(
        &origin,
        state.as_ref(),
        &http,
        &verifiers,
        &stage_request(scope, "op-at-bound"),
        &mut staged,
    )
    .unwrap();
    assert_eq!(*origin.extract_calls.lock().unwrap(), 1);
}

#[test]
fn artverify_digest_matches_staged() {
    let root = temp_root("match");
    let state = real_state(&root);
    let http = wefton_artifacts::http_transfer::HttpAdapter;
    let scope = state.filesystem().current_host_scope().unwrap();
    let owned = root.join("owned-root");
    std::fs::create_dir_all(&owned).unwrap();
    let owned = owned.canonicalize().unwrap();
    let mut staged = claim_staging(state.as_ref(), &owned, "op-1");
    let stage_path = owned.join("runtimes/test.runtime/staging/op-1/artifact.bin");
    let bytes = b"artverify-match".to_vec();
    let digest = sha256_hex(&bytes);
    let origin = PinnedReleaseOrigin {
        digest: Some(digest.clone()),
        bytes,
        extract_calls: std::sync::Mutex::new(0),
    };
    let identity = stage_candidate(
        &origin,
        state.as_ref(),
        &http,
        &verifiers(),
        &stage_request(scope, "op-1"),
        &mut staged,
    )
    .unwrap();
    assert_eq!(*origin.extract_calls.lock().unwrap(), 1);
    match identity.integrity_evidence {
        wefton_contracts::platform_policy_records::IntegrityEvidence::PublishedVerified(
            evidence,
        ) => {
            assert_eq!(evidence.algorithm, "sha256");
            assert!(evidence.result);
            assert_eq!(evidence.evidence_ref, digest);
        }
        other => panic!("expected published_verified, got {other:?}"),
    }
    assert!(stage_path.is_file());
    drop(staged);
}

#[test]
fn artverify_one_byte_changed_fails_and_removes_file() {
    let root = temp_root("mismatch");
    let state = real_state(&root);
    let http = wefton_artifacts::http_transfer::HttpAdapter;
    let scope = state.filesystem().current_host_scope().unwrap();
    let owned = root.join("owned-root");
    std::fs::create_dir_all(&owned).unwrap();
    let owned = owned.canonicalize().unwrap();
    let mut staged = claim_staging(state.as_ref(), &owned, "op-1");
    let stage_path = owned.join("runtimes/test.runtime/staging/op-1/artifact.bin");
    let bytes = b"artverify-original".to_vec();
    let digest = sha256_hex(b"artverify-tampered");
    let origin = PinnedReleaseOrigin {
        digest: Some(digest),
        bytes,
        extract_calls: std::sync::Mutex::new(0),
    };
    let error = stage_candidate(
        &origin,
        state.as_ref(),
        &http,
        &verifiers(),
        &stage_request(scope, "op-1"),
        &mut staged,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("integrity_failed".into()))
    );
    assert_eq!(*origin.extract_calls.lock().unwrap(), 0);
    assert!(!stage_path.exists());
    drop(staged);
}

#[test]
fn artverify_missing_digest_is_not_found() {
    let root = temp_root("nodigest");
    let state = real_state(&root);
    let http = wefton_artifacts::http_transfer::HttpAdapter;
    let scope = state.filesystem().current_host_scope().unwrap();
    let owned = root.join("owned-root");
    std::fs::create_dir_all(&owned).unwrap();
    let owned = owned.canonicalize().unwrap();
    let mut staged = claim_staging(state.as_ref(), &owned, "op-1");
    let stage_path = owned.join("runtimes/test.runtime/staging/op-1/artifact.bin");
    let origin = PinnedReleaseOrigin {
        digest: None,
        bytes: b"artverify-bytes".to_vec(),
        extract_calls: std::sync::Mutex::new(0),
    };
    let error = stage_candidate(
        &origin,
        state.as_ref(),
        &http,
        &verifiers(),
        &stage_request(scope, "op-1"),
        &mut staged,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(*origin.extract_calls.lock().unwrap(), 0);
    assert!(!stage_path.exists());
    drop(staged);
}

#[test]
fn artverify_uppercase_digest_accepted() {
    let root = temp_root("upper");
    let state = real_state(&root);
    let http = wefton_artifacts::http_transfer::HttpAdapter;
    let scope = state.filesystem().current_host_scope().unwrap();
    let owned = root.join("owned-root");
    std::fs::create_dir_all(&owned).unwrap();
    let owned = owned.canonicalize().unwrap();
    let mut staged = claim_staging(state.as_ref(), &owned, "op-1");
    let stage_path = owned.join("runtimes/test.runtime/staging/op-1/artifact.bin");
    let bytes = b"artverify-upper".to_vec();
    let digest = sha256_hex(&bytes).to_uppercase();
    let origin = PinnedReleaseOrigin {
        digest: Some(digest),
        bytes,
        extract_calls: std::sync::Mutex::new(0),
    };
    let identity = stage_candidate(
        &origin,
        state.as_ref(),
        &http,
        &verifiers(),
        &stage_request(scope, "op-1"),
        &mut staged,
    )
    .unwrap();
    match identity.integrity_evidence {
        wefton_contracts::platform_policy_records::IntegrityEvidence::PublishedVerified(
            evidence,
        ) => {
            assert_eq!(evidence.algorithm, "sha256");
            assert!(evidence.result);
        }
        other => panic!("expected published_verified, got {other:?}"),
    }
    assert!(stage_path.is_file());
    drop(staged);
}

fn recorded_identity(
    scope: wefton_contracts::platform_records::PlatformScope,
) -> wefton_contracts::platform_policy_records::LaunchVersionIdentity {
    wefton_contracts::platform_policy_records::LaunchVersionIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-1".into(),
        scope,
        reason_code: "native".into(),
        runtime_id: "test.runtime".into(),
        mode: "native".into(),
        install_id: "1.0.0".into(),
        selected_version: "1.0.0".into(),
        artifact_identity: "exe".into(),
        canonical_executable_identity: "exe".into(),
        asset_identities: vec!["asset".into()],
        verification_record_ref: String::new(),
        capability_record_ref: String::new(),
        active_generation: 0,
        known_good_ref: None,
        provenance_ref: String::new(),
        integrity_evidence: wefton_contracts::platform_policy_records::IntegrityEvidence::NotFound,
    }
}

#[test]
fn artverify_recheck_identity_changed_fails() {
    let root = temp_root("recheck");
    let state = real_state(&root);
    let scope = state.filesystem().current_host_scope().unwrap();
    let recorded = recorded_identity(scope);
    let observed = wefton_artifacts::native_verify::StagedIdentityRecord {
        executable_identity: "changed".into(),
        asset_identities: vec!["asset".into()],
    };
    let error = wefton_artifacts::native_verify::recheck_staged_identity(
        state.as_ref(),
        &recorded,
        &observed,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("integrity_failed".into()))
    );
}

#[test]
fn recheck_accepts_matching_identity() {
    let root = temp_root("recheck-ok");
    let state = real_state(&root);
    let scope = state.filesystem().current_host_scope().unwrap();
    let mut identity = recorded_identity(scope);
    identity.canonical_executable_identity = "exe".into();
    identity.asset_identities = vec!["asset".into()];
    let observed = wefton_artifacts::native_verify::StagedIdentityRecord {
        executable_identity: "exe".into(),
        asset_identities: vec!["asset".into()],
    };
    assert_eq!(
        wefton_artifacts::native_verify::recheck_staged_identity(
            state.as_ref(),
            &identity,
            &observed
        ),
        Ok(())
    );
}

#[test]
fn recheck_refuses_changed_identity() {
    let root = temp_root("recheck-no");
    let state = real_state(&root);
    let scope = state.filesystem().current_host_scope().unwrap();
    let mut identity = recorded_identity(scope);
    identity.canonical_executable_identity = "exe".into();
    identity.asset_identities = vec!["asset".into()];
    for observed in [
        wefton_artifacts::native_verify::StagedIdentityRecord {
            executable_identity: "changed".into(),
            asset_identities: vec!["asset".into()],
        },
        wefton_artifacts::native_verify::StagedIdentityRecord {
            executable_identity: "exe".into(),
            asset_identities: vec!["changed".into()],
        },
        wefton_artifacts::native_verify::StagedIdentityRecord {
            executable_identity: "exe".into(),
            asset_identities: vec![],
        },
    ] {
        let error = wefton_artifacts::native_verify::recheck_staged_identity(
            state.as_ref(),
            &identity,
            &observed,
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::IntegrityFailure);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("integrity_failed".into()))
        );
    }
}

fn verified_candidate(
    scope: wefton_contracts::platform_records::PlatformScope,
) -> wefton_contracts::platform_policy_records::LaunchVersionIdentity {
    use wefton_contracts::platform_policy_records::IntegrityEvidence;
    wefton_contracts::platform_policy_records::LaunchVersionIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-1".into(),
        scope,
        reason_code: "native".into(),
        runtime_id: "test.runtime".into(),
        mode: "native".into(),
        install_id: "1.0.0".into(),
        selected_version: "1.0.0".into(),
        artifact_identity: "/fake/stage/tool".into(),
        canonical_executable_identity: "/fake/stage/tool".into(),
        asset_identities: vec!["/fake/stage/dep".into()],
        verification_record_ref: "verify-1".into(),
        capability_record_ref: "cap-1".into(),
        active_generation: 0,
        known_good_ref: None,
        provenance_ref: "prov-1".into(),
        integrity_evidence: IntegrityEvidence::PublishedVerified(
            wefton_contracts::platform_policy_records::PublishedVerificationEvidence {
                algorithm: "sha256".into(),
                result: true,
                evidence_ref: "ab".repeat(32),
            },
        ),
    }
}

#[test]
fn artverify_handoff_record_carries_verified_identity() {
    let root = temp_root("handoff-ok");
    use crate::p11_artverify_install::{ONE, projects};
    let state = projects(&root);
    let mut scope = state.filesystem().current_host_scope().unwrap();
    scope.project_id = Some(ONE.into());
    let candidate = verified_candidate(scope);
    let handoff_ref = wefton_artifacts::native_release::acquire::write_registered_handoff(
        state.as_ref(),
        &candidate,
    )
    .unwrap();
    assert!(!handoff_ref.is_empty());
    let stored = state
        .project_store(ONE)
        .unwrap()
        .get("native-handoff", &handoff_ref)
        .unwrap()
        .expect("handoff record persists");
    assert_eq!(stored.id, handoff_ref);
    let text = |key: &str| match stored.fields.get(key) {
        Some(JsonValue::String(text)) => text.clone(),
        other => panic!("field {key} missing, got {other:?}"),
    };
    assert_eq!(text("runtime_id"), "test.runtime");
    assert_eq!(text("install_id"), "1.0.0");
    assert_eq!(text("selected_version"), "1.0.0");
    assert_eq!(text("canonical_executable_identity"), "/fake/stage/tool");
    assert_eq!(text("verification_record_ref"), "verify-1");
    assert_eq!(text("capability_record_ref"), "cap-1");
    assert_eq!(text("provenance_ref"), "prov-1");
}

#[test]
fn artverify_handoff_refuses_unverified_identity() {
    let root = temp_root("handoff-no");
    use crate::p11_artverify_install::{ONE, projects};
    let state = projects(&root);
    let mut scope = state.filesystem().current_host_scope().unwrap();
    scope.project_id = Some(ONE.into());
    let mut candidate = verified_candidate(scope);
    candidate.integrity_evidence =
        wefton_contracts::platform_policy_records::IntegrityEvidence::NotFound;
    let error = wefton_artifacts::native_release::acquire::write_registered_handoff(
        state.as_ref(),
        &candidate,
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::IntegrityFailure);
    let rows = state
        .project_store(ONE)
        .unwrap()
        .list("native-handoff", &|_| true)
        .unwrap();
    assert!(rows.is_empty());
}

#[test]
fn crartifacts_26_project_handoff() {
    use crate::p11_artverify_install::{ONE, TWO, projects};
    use wefton_artifacts::native_release::acquire::write_registered_handoff;
    let root = temp_root("projects");
    let state = projects(&root);
    let mut scope = state.filesystem().current_host_scope().unwrap();
    scope.project_id = Some(ONE.into());
    let mut candidate = verified_candidate(scope);
    let id = write_registered_handoff(state.as_ref(), &candidate).unwrap();
    drop(state);
    let state = real_state(&root);
    assert!(
        state
            .project_store(ONE)
            .unwrap()
            .get("native-handoff", &id)
            .unwrap()
            .is_some()
    );
    assert!(
        state
            .project_store(TWO)
            .unwrap()
            .get("native-handoff", &id)
            .unwrap()
            .is_none()
    );
    candidate.scope.project_id = None;
    assert_eq!(
        write_registered_handoff(state.as_ref(), &candidate)
            .unwrap_err()
            .code,
        ErrorCode::InvalidInput
    );
    drop(state);
}
