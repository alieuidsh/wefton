use wefton_artifacts::native_verify::run_isolated_probe;
use wefton_contracts::platform_policy_records::{
    EffectivePolicy, InstallationLease, IntegrityEvidence, LaunchVersionIdentity, LeasePurpose,
    NetworkMode, NetworkPolicy,
};
use wefton_contracts::platform_records::{
    BackendIntegrationIdentity, BackendProbeRequest, BackendSpawnRequest, ClockEvidence,
    PlatformDeadline, PlatformScope,
};
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_isolation_backends::win_launch::WindowsMxcBackend;
#[rustfmt::skip]
fn scope() -> PlatformScope { PlatformScope { os: "linux".to_string(), user_identity: "user-fixture".to_string(), data_dir_identity: "data-fixture".to_string(), project_id: Some("project-fixture".to_string()), } }
#[rustfmt::skip]
fn deadline() -> PlatformDeadline { PlatformDeadline { operation_id: "op-spawn-1".to_string(), phase: "fixture".to_string(), remaining_ms: 10_000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed, } }
#[rustfmt::skip]
fn work(runtime_id: &str, mode: &str) -> WorkIdentity { WorkIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), project_id: "project-fixture".to_string(), agent_id: "agent-fixture".to_string(), run_id: "run-fixture".to_string(), session_id: "session-fixture".to_string(), turn_id: None, attempt_id: "attempt-spawn-1".to_string(), request_message_ids: Vec::new(), task_ids: Vec::new(), runtime_id: runtime_id.to_string(), mode: mode.to_string(), context_identity_ref: "context-fixture".to_string(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None, } }
#[rustfmt::skip]
fn version(runtime_id: &str, mode: &str) -> LaunchVersionIdentity { LaunchVersionIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), runtime_id: runtime_id.to_string(), mode: mode.to_string(), install_id: "install-fixture".to_string(), selected_version: "0.0.0-fixture".to_string(), artifact_identity: "artifact-fixture".to_string(), canonical_executable_identity: "executable-fixture".to_string(), asset_identities: Vec::new(), verification_record_ref: "verification-fixture".to_string(), capability_record_ref: "capability-fixture".to_string(), active_generation: 1, known_good_ref: None, provenance_ref: "provenance-fixture".to_string(), integrity_evidence: IntegrityEvidence::NotPublished, } }
#[rustfmt::skip]
fn lease(runtime_id: &str) -> InstallationLease { InstallationLease { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), lease_id: "lease-fixture".to_string(), runtime_id: runtime_id.to_string(), install_id: "install-fixture".to_string(), version_identity_ref: "version-ref-fixture".to_string(), purpose: LeasePurpose::RunUse, owner_identity: "owner-fixture".to_string(), owner_epoch: 1, fencing_revision: 1, expires_at_utc: std::time::SystemTime::UNIX_EPOCH, operation_id: "op-lease-fixture".to_string(), } }
#[rustfmt::skip]
fn policy(roots: Vec<String>) -> EffectivePolicy { EffectivePolicy { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), actor_ref: "actor-fixture".to_string(), authorization_revision: 1, policy_revision: 1, role: "worker".to_string(), work_access: "rw".to_string(), approved_root_identities: roots, reference_roots: Vec::new(), review_roots: Vec::new(), data_mounts: Vec::new(), git_metadata_roots: Vec::new(), git_metadata_authority: None, state_identity: "state-fixture".to_string(), version_evidence: None, sign_in_store_access_ref: "sign-in-fixture".to_string(), install_identity: "install-fixture".to_string(), env_name_allowlist: Vec::new(), secret_ref_names: Vec::new(), network: NetworkPolicy { mode: NetworkMode::None, domain_policy_ref: None, native_cidr_policy_ref: None, }, effective_limits: std::collections::BTreeMap::new(), stop_intent_revision: 0, } }
#[rustfmt::skip]
fn spawn_request(roots: Vec<String>, runtime_id: &str, mode: &str) -> BackendSpawnRequest { BackendSpawnRequest { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), work: work(runtime_id, mode), parent_tree: None, version: version(runtime_id, mode), lease: lease(runtime_id), policy: policy(roots), profile_ref: "profile-fixture".to_string(), runtime_id: runtime_id.to_string(), mode: mode.to_string(), argv_template_ref: "argv-fixture".to_string(), transient_input_ref: "input-fixture".to_string(), deadline: deadline(), cancel_ref: "cancel-fixture".to_string(), account_login_ref: None, model: None, effort: None, session_id: None, compact: false, } }
#[test]
fn isolated_probe_refuses_without_request_owners() {
    let probe = BackendProbeRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "request".into(),
        scope: scope(),
        reason_code: String::new(),
        required_capabilities: vec![],
        integration_identity: BackendIntegrationIdentity {
            backend_id: "windows-mxc".into(),
            sdk_or_helper_version: String::new(),
            policy_contract_version: String::new(),
        },
        deadline: deadline(),
        cancel_ref: String::new(),
    };
    let spawn = spawn_request(vec![], "runtime", "native");
    let error = run_isolated_probe(&WindowsMxcBackend, &probe, &spawn).unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("unconfirmed".into()))
    );
}
