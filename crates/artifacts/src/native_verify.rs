pub fn verification_bound_ms() -> u64 {
    600_000
}

pub trait IntegrityVerifier: Send + Sync {
    fn algorithm(&self) -> String;
    fn max_bytes(&self) -> u64 {
        MAX_NATIVE_ARTIFACT_BYTES
    }
    fn verify_bytes(
        &self,
        _bytes: &[u8],
        _published_digest: &str,
    ) -> Result<
        wefton_contracts::platform_policy_records::PublishedVerificationEvidence,
        wefton_foundation::core_error::WeftonError,
    >;
}

pub const MAX_NATIVE_ARTIFACT_BYTES: u64 = 268_435_456;

pub struct Sha256FileVerifier {
    pub max_bytes: u64,
}

impl Default for Sha256FileVerifier {
    fn default() -> Self {
        Self {
            max_bytes: MAX_NATIVE_ARTIFACT_BYTES,
        }
    }
}

impl Sha256FileVerifier {
    pub fn with_max_bytes(max_bytes: u64) -> Self {
        Self { max_bytes }
    }
}

impl IntegrityVerifier for Sha256FileVerifier {
    fn algorithm(&self) -> String {
        "sha256".to_string()
    }
    fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    fn verify_bytes(
        &self,
        bytes: &[u8],
        published_digest: &str,
    ) -> Result<
        wefton_contracts::platform_policy_records::PublishedVerificationEvidence,
        wefton_foundation::core_error::WeftonError,
    > {
        validate_sha256_digest(published_digest)?;
        if (bytes.len() as u64) > self.max_bytes {
            let _ = checked_integrity_bounds(bytes.len() as u64, 0, verification_bound_ms());
            return Err(native_bound_invalid());
        }
        use sha2::Digest;
        let mut hash = sha2::Sha256::new();
        hash.update(bytes);
        let digest = hash.finalize();
        let mut hex = String::with_capacity(64);
        for byte in digest.iter() {
            use std::fmt::Write;
            let _ = write!(hex, "{byte:02x}");
        }
        if !hex.eq_ignore_ascii_case(published_digest) {
            return Err(integrity_error(
                wefton_foundation::core_error::ErrorCode::IntegrityFailure,
                "integrity_failed",
                "The downloaded artifact failed its integrity check.",
            ));
        }
        Ok(
            wefton_contracts::platform_policy_records::PublishedVerificationEvidence {
                algorithm: "sha256".to_string(),
                result: true,
                evidence_ref: hex,
            },
        )
    }
}

pub fn verify_boundary(
    verifier: &Sha256FileVerifier,
    boundary: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    relative: &std::path::Path,
    published_digest: &str,
) -> Result<
    wefton_contracts::platform_policy_records::PublishedVerificationEvidence,
    wefton_foundation::core_error::WeftonError,
> {
    validate_sha256_digest(published_digest)?;
    verify_staged_bytes(verifier, boundary, relative, published_digest)
}

fn verify_staged_bytes(
    verifier: &dyn IntegrityVerifier,
    boundary: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    relative: &std::path::Path,
    published_digest: &str,
) -> Result<
    wefton_contracts::platform_policy_records::PublishedVerificationEvidence,
    wefton_foundation::core_error::WeftonError,
> {
    let limit = verifier.max_bytes();
    let capped = limit
        .checked_add(1)
        .and_then(|bytes| usize::try_from(bytes).ok())
        .ok_or_else(native_bound_invalid)?;
    let bytes = boundary.read_bounded(relative, capped).map_err(|_| {
        integrity_error(
            wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            "integrity_failed",
            "The downloaded artifact failed its integrity check.",
        )
    })?;
    if (bytes.len() as u64) > limit {
        return Err(native_bound_invalid());
    }
    verifier.verify_bytes(&bytes, published_digest)
}

pub(crate) fn staged_integrity_evidence(
    verifiers: &[std::sync::Arc<dyn IntegrityVerifier>],
    boundary: &dyn wefton_state_ports::filesystem::FilesystemBoundary,
    relative: &std::path::Path,
    published_digest: Option<&str>,
) -> Result<
    wefton_contracts::platform_policy_records::IntegrityEvidence,
    wefton_foundation::core_error::WeftonError,
> {
    evidence_with(verifiers, "sha256", published_digest, |verifier, digest| {
        validate_sha256_digest(digest)?;
        verify_staged_bytes(verifier, boundary, relative, digest)
    })
}

pub fn integrity_evidence(
    verifiers: &[std::sync::Arc<dyn crate::native_verify::IntegrityVerifier>],
    artifact_bytes: &[u8],
    algorithm: &str,
    published_digest: Option<&str>,
) -> Result<
    wefton_contracts::platform_policy_records::IntegrityEvidence,
    wefton_foundation::core_error::WeftonError,
> {
    evidence_with(
        verifiers,
        algorithm,
        published_digest,
        |verifier, digest| verifier.verify_bytes(artifact_bytes, digest),
    )
}

fn evidence_with(
    verifiers: &[std::sync::Arc<dyn IntegrityVerifier>],
    algorithm: &str,
    published_digest: Option<&str>,
    verify: impl FnOnce(
        &dyn IntegrityVerifier,
        &str,
    ) -> Result<
        wefton_contracts::platform_policy_records::PublishedVerificationEvidence,
        wefton_foundation::core_error::WeftonError,
    >,
) -> Result<
    wefton_contracts::platform_policy_records::IntegrityEvidence,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_contracts::platform_policy_records::IntegrityEvidence;
    use wefton_foundation::core_error::ErrorCode;

    let Some(digest) = published_digest else {
        return Ok(IntegrityEvidence::NotFound);
    };
    let verifier = verifiers
        .iter()
        .find(|v| v.algorithm() == algorithm)
        .ok_or_else(|| {
            integrity_error(
                ErrorCode::Unsupported,
                "unconfirmed",
                "native integrity algorithm is unconfirmed",
            )
        })?;
    let evidence = verify(verifier.as_ref(), digest)?;
    if !evidence.result || evidence.algorithm != algorithm {
        return Err(integrity_error(
            ErrorCode::IntegrityFailure,
            "integrity_failed",
            "The downloaded artifact failed its integrity check.",
        ));
    }
    Ok(IntegrityEvidence::PublishedVerified(evidence))
}

fn integrity_error(
    code: wefton_foundation::core_error::ErrorCode,
    reason: &str,
    message: &str,
) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{JsonValue, WeftonError};
    WeftonError {
        code,
        message: message.to_owned(),
        details: [("reason".to_owned(), JsonValue::String(reason.to_owned()))].into(),
    }
}

fn validate_sha256_digest(digest: &str) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(integrity_error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "native_digest_invalid",
            "native SHA-256 digest is invalid",
        ))
    }
}

fn native_bound_invalid() -> wefton_foundation::core_error::WeftonError {
    integrity_error(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "native_bound_invalid",
        "native integrity bound is invalid",
    )
}

fn checked_integrity_bounds(
    byte_len: u64,
    now_ms: u64,
    bound_ms: u64,
) -> Result<(u64, u64), wefton_foundation::core_error::WeftonError> {
    Ok((
        byte_len.checked_mul(8).ok_or_else(native_bound_invalid)?,
        now_ms
            .checked_add(bound_ms)
            .ok_or_else(native_bound_invalid)?,
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedIdentityRecord {
    pub executable_identity: String,
    pub asset_identities: Vec<String>,
}

#[derive(Clone)]
pub struct NativeVerifyDeps {
    pub plugins: std::sync::Arc<dyn wefton_feature_ports::plugins::PluginService>,
    pub usage: std::sync::Arc<dyn wefton_feature_ports::usage::UsageService>,
    pub probe: std::sync::Arc<dyn wefton_execution_ports::process::LocalProbePort>,
}

pub fn recheck_staged_identity(
    _state: &dyn wefton_state_ports::store::StatePorts,
    recorded: &wefton_contracts::platform_policy_records::LaunchVersionIdentity,
    observed: &crate::native_verify::StagedIdentityRecord,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    if recorded.canonical_executable_identity == observed.executable_identity
        && recorded.asset_identities == observed.asset_identities
    {
        Ok(())
    } else {
        Err(integrity_error(
            wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            "integrity_failed",
            "The downloaded artifact failed its integrity check.",
        ))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NativeVerifyRequest {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: wefton_contracts::platform_records::PlatformScope,
    pub reason_code: String,
    pub candidate: wefton_contracts::platform_policy_records::LaunchVersionIdentity,
    pub route: String,
    pub policy: wefton_contracts::platform_policy_records::EffectivePolicy,
}

pub fn run_isolated_probe(
    _backend: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    _probe: &wefton_contracts::platform_records::BackendProbeRequest,
    _spawn: &wefton_contracts::platform_records::BackendSpawnRequest,
) -> Result<
    wefton_contracts::platform_records::BackendLaunchResult,
    wefton_foundation::core_error::WeftonError,
> {
    Err(integrity_error(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "unconfirmed",
        "native verification owner is unconfirmed",
    ))
}

pub fn verify_native_candidate(
    _backend: &dyn wefton_execution_ports::isolation_backend::IsolationBackend,
    _isolation: &dyn wefton_feature_ports::isolation::IsolationService,
    _signin: &dyn wefton_feature_ports::signin::SigninService,
    _state: &dyn wefton_state_ports::store::StatePorts,
    _request: &crate::native_verify::NativeVerifyRequest,
    _deps: &crate::native_verify::NativeVerifyDeps,
) -> Result<
    wefton_environment_rules::img_channel::ImageVerification,
    wefton_foundation::core_error::WeftonError,
> {
    Err(integrity_error(
        wefton_foundation::core_error::ErrorCode::Unsupported,
        "unconfirmed",
        "native verification owner is unconfirmed",
    ))
}

#[cfg(test)]
mod hash_tests;

#[cfg(test)]
mod integrity_tests {
    use super::*;
    use std::sync::Arc;
    use wefton_contracts::platform_policy_records::{
        IntegrityEvidence, PublishedVerificationEvidence,
    };
    use wefton_foundation::core_error::{ErrorCode, JsonValue};

    struct FakeVerifier(bool);
    impl IntegrityVerifier for FakeVerifier {
        fn algorithm(&self) -> String {
            "sha256".into()
        }
        fn verify_bytes(
            &self,
            _: &[u8],
            _: &str,
        ) -> Result<PublishedVerificationEvidence, wefton_foundation::core_error::WeftonError>
        {
            Ok(PublishedVerificationEvidence {
                algorithm: "sha256".into(),
                result: self.0,
                evidence_ref: "fixture".into(),
            })
        }
    }

    #[test]
    fn integrity_syntax_controls() {
        assert_eq!(validate_sha256_digest(&"a".repeat(64)), Ok(()));
        assert_eq!(validate_sha256_digest(&"A".repeat(64)), Ok(()));
        for digest in [
            String::new(),
            "g".repeat(64),
            "0".repeat(63),
            "0".repeat(65),
        ] {
            let err = validate_sha256_digest(&digest).unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidInput);
            assert_eq!(err.message, "native SHA-256 digest is invalid");
            assert_eq!(
                err.details.get("reason"),
                Some(&JsonValue::String("native_digest_invalid".into()))
            );
        }
    }

    #[test]
    fn integrity_bounds_controls() {
        assert_eq!(
            checked_integrity_bounds(3, u64::MAX - 600_000, 600_000),
            Ok((24, u64::MAX))
        );
        for (length, now) in [(u64::MAX, 1_000_000), (3, u64::MAX - 600_000 + 1)] {
            let err = checked_integrity_bounds(length, now, 600_000).unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidInput);
            assert_eq!(err.message, "native integrity bound is invalid");
            assert_eq!(
                err.details.get("reason"),
                Some(&JsonValue::String("native_bound_invalid".into()))
            );
        }
        assert_eq!(verification_bound_ms(), 600_000);
    }

    #[test]
    fn integrity_wrapper_controls() {
        assert_eq!(
            integrity_evidence(&[], b"bytes", "sha256", None),
            Ok(IntegrityEvidence::NotFound)
        );
        let missing = integrity_evidence(&[], b"bytes", "sha256", Some("digest")).unwrap_err();
        assert_eq!(missing.code, ErrorCode::Unsupported);
        assert_eq!(missing.message, "native integrity algorithm is unconfirmed");
        assert_eq!(
            missing.details.get("reason"),
            Some(&JsonValue::String("unconfirmed".into()))
        );
        let passing: Vec<Arc<dyn IntegrityVerifier>> = vec![Arc::new(FakeVerifier(true))];
        let expected = PublishedVerificationEvidence {
            algorithm: "sha256".into(),
            result: true,
            evidence_ref: "fixture".into(),
        };
        assert_eq!(
            integrity_evidence(&passing, b"bytes", "sha256", Some("digest")),
            Ok(IntegrityEvidence::PublishedVerified(expected))
        );
        let failing: Vec<Arc<dyn IntegrityVerifier>> = vec![Arc::new(FakeVerifier(false))];
        let err = integrity_evidence(&failing, b"bytes", "sha256", Some("digest")).unwrap_err();
        assert_eq!(err.code, ErrorCode::IntegrityFailure);
        assert_eq!(
            err.message,
            "The downloaded artifact failed its integrity check."
        );
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String("integrity_failed".into()))
        );
    }

    #[test]
    fn integrity_byte_length_multiplication_boundary() {
        let maximum = u64::MAX / 8;
        assert_eq!(maximum, 2_305_843_009_213_693_951);
        assert_eq!(
            checked_integrity_bounds(maximum, 1, 2),
            Ok((u64::MAX - 7, 3))
        );
        let err = checked_integrity_bounds(maximum + 1, 1, 2).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert_eq!(err.message, "native integrity bound is invalid");
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String("native_bound_invalid".into()))
        );
    }

    struct EvidenceVerifier(
        Result<PublishedVerificationEvidence, wefton_foundation::core_error::WeftonError>,
    );

    impl IntegrityVerifier for EvidenceVerifier {
        fn algorithm(&self) -> String {
            "sha256".into()
        }

        fn verify_bytes(
            &self,
            _: &[u8],
            _: &str,
        ) -> Result<PublishedVerificationEvidence, wefton_foundation::core_error::WeftonError>
        {
            self.0.clone()
        }
    }

    #[test]
    fn integrity_wrapper_propagates_verifier_error() {
        let expected = integrity_error(ErrorCode::InvalidInput, "fixture_error", "verifier failed");
        let verifiers: Vec<Arc<dyn IntegrityVerifier>> =
            vec![Arc::new(EvidenceVerifier(Err(expected.clone())))];
        assert_eq!(
            integrity_evidence(&verifiers, b"bytes", "sha256", Some("digest")),
            Err(expected)
        );
    }

    #[test]
    fn integrity_wrapper_rejects_mismatched_algorithm_even_when_result_is_true() {
        let verifiers: Vec<Arc<dyn IntegrityVerifier>> = vec![Arc::new(EvidenceVerifier(Ok(
            PublishedVerificationEvidence {
                algorithm: "sha512".into(),
                result: true,
                evidence_ref: "fixture".into(),
            },
        )))];
        let err = integrity_evidence(&verifiers, b"bytes", "sha256", Some("digest")).unwrap_err();
        assert_eq!(err.code, ErrorCode::IntegrityFailure);
        assert_eq!(
            err.message,
            "The downloaded artifact failed its integrity check."
        );
        assert_eq!(
            err.details.get("reason"),
            Some(&JsonValue::String("integrity_failed".into()))
        );
    }
}

#[cfg(test)]
mod owner_handoff_tests {
    use super::*;
    use wefton_contracts::platform_policy_records::{IntegrityEvidence, LaunchVersionIdentity};
    use wefton_contracts::platform_records::PlatformScope;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

    struct Inert;
    impl wefton_state_ports::store::StatePorts for Inert {
        fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
            unreachable!("recheck never calls StatePorts")
        }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
            unreachable!("recheck never calls StatePorts")
        }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
            unreachable!("recheck never calls StatePorts")
        }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
            unreachable!("recheck never calls StatePorts")
        }
        fn project_store(
            &self,
            _: &str,
        ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
            unreachable!("recheck never calls StatePorts")
        }
    }
    use wefton_contracts::platform_policy_records::{EffectivePolicy, NetworkMode, NetworkPolicy};
    #[rustfmt::skip]
    fn scope() -> PlatformScope { PlatformScope { os: "linux".to_string(), user_identity: "user-fixture".to_string(), data_dir_identity: "data-fixture".to_string(), project_id: Some("project-fixture".to_string()), } }
    #[rustfmt::skip]
    fn version(runtime_id: &str, mode: &str) -> LaunchVersionIdentity { LaunchVersionIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), runtime_id: runtime_id.to_string(), mode: mode.to_string(), install_id: "install-fixture".to_string(), selected_version: "0.0.0-fixture".to_string(), artifact_identity: "artifact-fixture".to_string(), canonical_executable_identity: "executable-fixture".to_string(), asset_identities: Vec::new(), verification_record_ref: "verification-fixture".to_string(), capability_record_ref: "capability-fixture".to_string(), active_generation: 1, known_good_ref: None, provenance_ref: "provenance-fixture".to_string(), integrity_evidence: IntegrityEvidence::NotPublished, } }
    #[rustfmt::skip]
    fn policy(roots: Vec<String>) -> EffectivePolicy { EffectivePolicy { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), actor_ref: "actor-fixture".to_string(), authorization_revision: 1, policy_revision: 1, role: "worker".to_string(), work_access: "rw".to_string(), approved_root_identities: roots, reference_roots: Vec::new(), review_roots: Vec::new(), data_mounts: Vec::new(), git_metadata_roots: Vec::new(), git_metadata_authority: None, state_identity: "state-fixture".to_string(), version_evidence: None, sign_in_store_access_ref: "sign-in-fixture".to_string(), install_identity: "install-fixture".to_string(), env_name_allowlist: Vec::new(), secret_ref_names: Vec::new(), network: NetworkPolicy { mode: NetworkMode::None, domain_policy_ref: None, native_cidr_policy_ref: None, }, effective_limits: std::collections::BTreeMap::new(), stop_intent_revision: 0, } }
    #[test]
    fn native_candidate_refuses_without_request_owners() {
        let graph = wefton_feature_ports::compose::service_graph(1).unwrap();
        let handles = wefton_feature_ports::compose::service_handles(&graph);
        let deps = NativeVerifyDeps {
            plugins: std::sync::Arc::new(handles.clone()),
            usage: std::sync::Arc::new(handles.clone()),
            probe: std::sync::Arc::new(wefton_process::runtime_probe::LocalExecutableProbe),
        };
        let request = NativeVerifyRequest {
            interface_revision: String::new(),
            schema_version: 1,
            request_id: String::new(),
            scope: scope(),
            reason_code: String::new(),
            candidate: version("runtime", "native"),
            route: String::new(),
            policy: policy(vec![]),
        };
        let error = verify_native_candidate(
            &wefton_isolation_backends::win_launch::WindowsMxcBackend,
            &handles,
            &handles,
            &Inert,
            &request,
            &deps,
        )
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("unconfirmed".into()))
        );
    }
}
