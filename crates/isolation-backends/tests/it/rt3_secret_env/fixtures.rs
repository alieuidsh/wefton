use std::collections::BTreeMap;
use std::path::PathBuf;
use wefton_contracts::platform_policy_records::*;
use wefton_contracts::platform_records::*;
use wefton_contracts::platform_tree_records::*;
use wefton_execution_ports::linux_launch_inputs::*;

const CODEX_ARGV: [&str; 3] = ["-c", "cli_auth_credentials_store=file", "app-server"];
#[rustfmt::skip]
pub(crate) fn scope() -> PlatformScope { PlatformScope { os: "linux".to_string(), user_identity: "user-fixture".to_string(), data_dir_identity: "data-fixture".to_string(), project_id: Some("project-fixture".to_string()), } }
#[rustfmt::skip]
pub(crate) fn deadline(operation_id: &str) -> PlatformDeadline { PlatformDeadline { operation_id: operation_id.to_string(), phase: "fixture".to_string(), remaining_ms: 30_000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed, } }
#[rustfmt::skip]
pub(crate) fn work() -> WorkIdentity { WorkIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-rt3".to_string(), scope: scope(), reason_code: "reason-rt3".to_string(), project_id: "project-fixture".to_string(), agent_id: "agent-fixture".to_string(), run_id: "run-fixture".to_string(), session_id: "session-fixture".to_string(), turn_id: None, attempt_id: "attempt-rt3".to_string(), request_message_ids: Vec::new(), task_ids: Vec::new(), runtime_id: "runtime-rt3".to_string(), mode: "mode-rt3".to_string(), context_identity_ref: "context-fixture".to_string(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None, } }
#[rustfmt::skip]
pub(crate) fn version() -> LaunchVersionIdentity { LaunchVersionIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-rt3".to_string(), scope: scope(), reason_code: "reason-rt3".to_string(), runtime_id: "runtime-rt3".to_string(), mode: "mode-rt3".to_string(), install_id: "install-rt3".to_string(), selected_version: "0.0.0-fixture".to_string(), artifact_identity: "artifact-fixture".to_string(), canonical_executable_identity: "executable-fixture".to_string(), asset_identities: Vec::new(), verification_record_ref: "verification-fixture".to_string(), capability_record_ref: "capability-fixture".to_string(), active_generation: 1, known_good_ref: None, provenance_ref: "provenance-fixture".to_string(), integrity_evidence: IntegrityEvidence::NotPublished, } }
#[rustfmt::skip]
pub(crate) fn lease() -> InstallationLease { InstallationLease { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-rt3".to_string(), scope: scope(), reason_code: "reason-rt3".to_string(), lease_id: "lease-fixture".to_string(), runtime_id: "runtime-rt3".to_string(), install_id: "install-rt3".to_string(), version_identity_ref: "version-ref-fixture".to_string(), purpose: LeasePurpose::RunUse, owner_identity: "owner-fixture".to_string(), owner_epoch: 1, fencing_revision: 1, expires_at_utc: std::time::SystemTime::UNIX_EPOCH, operation_id: "op-lease-fixture".to_string(), } }
#[rustfmt::skip]
pub(crate) fn policy() -> EffectivePolicy { EffectivePolicy { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-rt3".to_string(), scope: scope(), reason_code: "reason-rt3".to_string(), actor_ref: "actor-fixture".to_string(), authorization_revision: 1, policy_revision: 1, role: "worker".to_string(), work_access: "rw".to_string(), approved_root_identities: vec!["root".to_string()], reference_roots: Vec::new(), review_roots: Vec::new(), data_mounts: Vec::new(), git_metadata_roots: Vec::new(), git_metadata_authority: None, state_identity: "state-fixture".to_string(), version_evidence: None, sign_in_store_access_ref: "sign-in-fixture".to_string(), install_identity: "install-rt3".to_string(), env_name_allowlist: Vec::new(), secret_ref_names: Vec::new(), network: NetworkPolicy { mode: NetworkMode::None, domain_policy_ref: None, native_cidr_policy_ref: None, }, effective_limits: BTreeMap::new(), stop_intent_revision: 0, } }
#[rustfmt::skip]
pub(crate) fn spawn_request() -> BackendSpawnRequest { BackendSpawnRequest { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-rt3".to_string(), scope: scope(), reason_code: "reason-rt3".to_string(), work: work(), parent_tree: None, version: version(), lease: lease(), policy: policy(), profile_ref: "profile-fixture".to_string(), runtime_id: "runtime-rt3".to_string(), mode: "mode-rt3".to_string(), argv_template_ref: "argv-fixture".to_string(), transient_input_ref: "input-fixture".to_string(), deadline: deadline("op-spawn-1"), cancel_ref: "cancel-fixture".to_string(), account_login_ref: None, model: None, effort: None, session_id: None, compact: false, } }

pub(crate) fn admitted<T>(request: &BackendSpawnRequest, control: T) -> LinuxAdmission<T> {
    LinuxAdmission {
        binding: LinuxAdmissionBinding {
            scope: request.scope.clone(),
            request_id: request.request_id.clone(),
            attempt_id: request.work.attempt_id.clone(),
            policy_revision: request.policy.policy_revision,
            runtime_id: request.runtime_id.clone(),
            mode: request.mode.clone(),
            install_id: request.version.install_id.clone(),
        },
        admitted: true,
        control,
    }
}

pub(crate) fn admissions(request: &BackendSpawnRequest) -> LinuxControlAdmissions {
    LinuxControlAdmissions {
        mount: Some(admitted(request, Vec::new())),
        network: Some(admitted(request, LinuxNetworkControl::Isolated)),
        resource: Some(admitted(
            request,
            LinuxResourceControl {
                cgroup: PathBuf::new(),
            },
        )),
        native_control: Some(admitted(
            request,
            LinuxNativeControl {
                inherited_fds: Vec::new(),
            },
        )),
    }
}
pub(crate) fn profile_values() -> LinuxProfileValues {
    LinuxProfileValues {
        profile_revision_ref: "revision".into(),
        executable_ref: "install:rt3".into(),
        argv_template: CODEX_ARGV.iter().map(|arg| (*arg).to_string()).collect(),
        cwd_alias: "/work".into(),
        state_ref: "policy:stateIdentity".into(),
        state_destination: "/var/lib/wefton-state".into(),
        state_home_env: "STATE_HOME".into(),
        sign_in: LinuxSignInSpec {
            destination: "/auth".into(),
            state_link: "/var/lib/wefton-state/auth.json".into(),
            link_target: "/auth/auth.json".into(),
            refresh_access: LinuxMountAccess::ReadWrite,
        },
        extra_read_refs: vec![],
        extra_write_refs: vec![],
        extra_enumeration_refs: vec![],
        env_fixes: BTreeMap::new(),
        additional_env_fixes: BTreeMap::new(),
        transport_settings_ref: "settings".into(),
        guest_path: wefton_isolation_backends::linux_exec::CODEX_GUEST_PATH.into(),
    }
}

/// A launch needs a data folder that exists: point every scope of the
/// request at this test's own dir (the request self-binds).
pub(crate) fn bind_data_dir(request: &mut BackendSpawnRequest, dir: &std::path::Path) {
    let bound = dir.to_string_lossy().into_owned();
    request.scope.data_dir_identity = bound.clone();
    request.work.scope.data_dir_identity = bound.clone();
    request.version.scope.data_dir_identity = bound.clone();
    request.lease.scope.data_dir_identity = bound.clone();
    request.policy.scope.data_dir_identity = bound;
}
