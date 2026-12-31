//! Linux Bubblewrap space fixture builders for `ci_code_index_space_acceptance`.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use wefton_contracts::platform_policy_records::{
    EffectivePolicy, InstallationLease, IntegrityEvidence, LaunchVersionIdentity, LeasePurpose,
    NetworkMode, NetworkPolicy,
};
use wefton_contracts::platform_records::{
    BackendSpawnRequest, ClockEvidence, PlatformDeadline, PlatformError, PlatformScope,
};
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_execution_ports::linux_launch_inputs::{
    AdmittedLinuxProfile, AuthorizedLinuxValues, LinuxAdmission, LinuxAdmissionBinding,
    LinuxAuthorizationPort, LinuxAuthorizedValues, LinuxBind, LinuxControlAdmissions,
    LinuxCredentialProjection, LinuxExecutablePort, LinuxExecutableValues, LinuxLaunchInputs,
    LinuxLaunchLease, LinuxMountAccess, LinuxNativeControl, LinuxNetworkControl, LinuxProfilePort,
    LinuxProfileValues, LinuxResourceControl, LinuxSignInSpec, VerifiedLinuxExecutable,
};

pub fn make_spawn_request(
    data_dir: &Path,
    work_dir: &Path,
    project_id: &str,
    role: &str,
    agent_id: &str,
    task_ids: Vec<String>,
    cancel_ref: &str,
) -> BackendSpawnRequest {
    let uid = fs::metadata(data_dir).unwrap().uid();
    let scope = PlatformScope {
        os: "linux".into(),
        user_identity: format!("uid:{uid}"),
        data_dir_identity: data_dir.to_string_lossy().into_owned(),
        project_id: Some(project_id.into()),
    };
    BackendSpawnRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: format!("req-{agent_id}"),
        scope: scope.clone(),
        reason_code: "ci06-real-space".into(),
        work: WorkIdentity {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: format!("req-{agent_id}"),
            scope: scope.clone(),
            reason_code: "ci06-real-space".into(),
            project_id: project_id.into(),
            agent_id: agent_id.into(),
            run_id: format!("run-{agent_id}"),
            session_id: format!("sess-{agent_id}"),
            turn_id: None,
            attempt_id: format!("att-{agent_id}"),
            request_message_ids: Vec::new(),
            task_ids,
            runtime_id: "openai.codex".into(),
            mode: "app-server".into(),
            context_identity_ref: "ctx-ci06".into(),
            owner_epoch: 1,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        },
        parent_tree: None,
        version: LaunchVersionIdentity {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: format!("req-{agent_id}"),
            scope: scope.clone(),
            reason_code: "ci06-real-space".into(),
            runtime_id: "openai.codex".into(),
            mode: "app-server".into(),
            install_id: "install-ci06".into(),
            selected_version: "0.0.0-ci06".into(),
            artifact_identity: "art-ci06".into(),
            canonical_executable_identity: "/opt/wefton/test-space/probe.sh".into(),
            asset_identities: Vec::new(),
            verification_record_ref: "ver-ci06".into(),
            capability_record_ref: "cap-ci06".into(),
            active_generation: 1,
            known_good_ref: None,
            provenance_ref: "prov-ci06".into(),
            integrity_evidence: IntegrityEvidence::NotPublished,
        },
        lease: InstallationLease {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: format!("req-{agent_id}"),
            scope: scope.clone(),
            reason_code: "ci06-real-space".into(),
            lease_id: "lease-ci06".into(),
            runtime_id: "openai.codex".into(),
            install_id: "install-ci06".into(),
            version_identity_ref: "ver-ci06".into(),
            purpose: LeasePurpose::RunUse,
            owner_identity: "owner-ci06".into(),
            owner_epoch: 1,
            fencing_revision: 1,
            expires_at_utc: SystemTime::now() + Duration::from_secs(60),
            operation_id: "op-lease-ci06".into(),
        },
        policy: EffectivePolicy {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: format!("req-{agent_id}"),
            scope: scope.clone(),
            reason_code: "ci06-real-space".into(),
            actor_ref: "actor-ci06".into(),
            authorization_revision: 1,
            policy_revision: 1,
            role: role.into(),
            work_access: if role == "reviewer" { "ro" } else { "rw" }.into(),
            approved_root_identities: vec![work_dir.to_string_lossy().into_owned()],
            reference_roots: Vec::new(),
            review_roots: Vec::new(),
            data_mounts: Vec::new(),
            git_metadata_roots: Vec::new(),
            git_metadata_authority: None,
            state_identity: "state-ci06".into(),
            version_evidence: None,
            sign_in_store_access_ref: "sign-in-ci06".into(),
            install_identity: "install-ci06".into(),
            env_name_allowlist: Vec::new(),
            secret_ref_names: Vec::new(),
            network: NetworkPolicy {
                mode: NetworkMode::None,
                domain_policy_ref: None,
                native_cidr_policy_ref: None,
            },
            effective_limits: BTreeMap::new(),
            stop_intent_revision: 0,
        },
        profile_ref: "profile-ci06".into(),
        runtime_id: "openai.codex".into(),
        mode: "app-server".into(),
        argv_template_ref: "argv-ci06".into(),
        transient_input_ref: "input-ci06".into(),
        deadline: PlatformDeadline {
            operation_id: format!("op-{agent_id}"),
            phase: "ci06".into(),
            remaining_ms: 30_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: cancel_ref.into(),
        account_login_ref: None,
        model: None,
        effort: None,
        session_id: None,
        compact: false,
    }
}

struct NoopProfilePort;
struct FixedProfile(LinuxProfileValues);
struct FixedExe(LinuxExecutableValues);
struct FixedAuth(LinuxAuthorizedValues);

impl LinuxLaunchLease for FixedProfile {
    fn revalidate(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
        Ok(())
    }
}
impl AdmittedLinuxProfile for FixedProfile {
    fn values(&self) -> &LinuxProfileValues {
        &self.0
    }
}
impl LinuxLaunchLease for FixedExe {
    fn revalidate(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
        Ok(())
    }
}
impl VerifiedLinuxExecutable for FixedExe {
    fn values(&self) -> &LinuxExecutableValues {
        &self.0
    }
    fn nested_sandbox_off_allowed(&self) -> bool {
        true
    }
}
impl LinuxLaunchLease for FixedAuth {
    fn revalidate(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
        Ok(())
    }
}
impl AuthorizedLinuxValues for FixedAuth {
    fn values(&self) -> &LinuxAuthorizedValues {
        &self.0
    }
}
impl LinuxProfilePort for NoopProfilePort {
    fn acquire_profile(
        &self,
        _: &BackendSpawnRequest,
    ) -> Result<Box<dyn AdmittedLinuxProfile>, PlatformError> {
        Ok(Box::new(FixedProfile(LinuxProfileValues {
            profile_revision_ref: "rev-ci06".into(),
            executable_ref: "install:codex".into(),
            argv_template: vec![
                "-c".into(),
                "cli_auth_credentials_store=file".into(),
                "app-server".into(),
            ],
            cwd_alias: PathBuf::from("/work"),
            state_ref: "policy:stateIdentity".into(),
            state_destination: PathBuf::from("/var/lib/wefton-state"),
            state_home_env: "CODEX_HOME".into(),
            sign_in: LinuxSignInSpec {
                destination: PathBuf::from("/auth"),
                state_link: PathBuf::from("/var/lib/wefton-state/auth.json"),
                link_target: PathBuf::from("/auth/auth.json"),
                refresh_access: LinuxMountAccess::ReadOnly,
            },
            extra_read_refs: Vec::new(),
            extra_write_refs: Vec::new(),
            extra_enumeration_refs: Vec::new(),
            env_fixes: BTreeMap::new(),
            additional_env_fixes: BTreeMap::new(),
            guest_path: wefton_isolation_backends::linux_exec::CODEX_GUEST_PATH.into(),
            transport_settings_ref: "settings".into(),
        })))
    }
}

struct SpaceExePort {
    probe_dir: PathBuf,
    wefton_bin: PathBuf,
}
impl LinuxExecutablePort for SpaceExePort {
    fn acquire_executable(
        &self,
        _: &BackendSpawnRequest,
        _: &dyn AdmittedLinuxProfile,
    ) -> Result<Box<dyn VerifiedLinuxExecutable>, PlatformError> {
        Ok(Box::new(FixedExe(LinuxExecutableValues {
            bubblewrap_host_executable: PathBuf::from("/usr/bin/bwrap"),
            runtime_guest_executable: PathBuf::from("/opt/wefton/test-space/probe.sh"),
            runtime_executable_identity: "ci06-space-probe".into(),
            installation_mounts: vec![
                LinuxBind {
                    source_identity: "probe-dir".into(),
                    source: self.probe_dir.clone(),
                    destination: PathBuf::from("/opt/wefton/test-space"),
                    access: LinuxMountAccess::ReadOnly,
                },
                LinuxBind {
                    source_identity: "wefton-bin".into(),
                    source: self.wefton_bin.clone(),
                    destination: PathBuf::from("/opt/wefton/bin/wefton"),
                    access: LinuxMountAccess::ReadOnly,
                },
            ],
        })))
    }
}

struct SpaceAuthPort {
    work_dir: PathBuf,
    state_dir: PathBuf,
}
impl LinuxAuthorizationPort for SpaceAuthPort {
    fn acquire_authorized_values(
        &self,
        _: &BackendSpawnRequest,
        _: &dyn AdmittedLinuxProfile,
        _: &dyn VerifiedLinuxExecutable,
    ) -> Result<Box<dyn AuthorizedLinuxValues>, PlatformError> {
        Ok(Box::new(FixedAuth(LinuxAuthorizedValues {
            host_cwd: self.work_dir.clone(),
            runtime_cwd: PathBuf::from("/work"),
            state_identity: self.state_dir.to_string_lossy().into_owned(),
            mounts: vec![LinuxBind {
                source_identity: "state".into(),
                source: self.state_dir.clone(),
                destination: PathBuf::from("/var/lib/wefton-state"),
                access: LinuxMountAccess::ReadWrite,
            }],
            credential: LinuxCredentialProjection {
                store_access_ref: "sign-in-ci06".into(),
                destination: PathBuf::from("/auth"),
                state_link: PathBuf::from("/var/lib/wefton-state/auth.json"),
                link_target: PathBuf::from("/auth/auth.json"),
            },
            launcher_environment: BTreeMap::new(),
            runtime_environment: BTreeMap::from([("HOME".into(), "/tmp".into())]),
        })))
    }
}

pub fn build_launch_inputs(
    request: &BackendSpawnRequest,
    probe_dir: &Path,
    wefton_bin: &Path,
    work_dir: &Path,
    state_dir: &Path,
) -> LinuxLaunchInputs {
    let binding = || LinuxAdmissionBinding {
        scope: request.scope.clone(),
        request_id: request.request_id.clone(),
        attempt_id: request.work.attempt_id.clone(),
        policy_revision: request.policy.policy_revision,
        runtime_id: request.runtime_id.clone(),
        mode: request.mode.clone(),
        install_id: request.version.install_id.clone(),
    };
    LinuxLaunchInputs {
        admissions: LinuxControlAdmissions {
            mount: Some(LinuxAdmission {
                binding: binding(),
                admitted: true,
                control: Vec::new(),
            }),
            network: Some(LinuxAdmission {
                binding: binding(),
                admitted: true,
                control: LinuxNetworkControl::Isolated,
            }),
            resource: Some(LinuxAdmission {
                binding: binding(),
                admitted: true,
                control: LinuxResourceControl {
                    cgroup: PathBuf::new(),
                },
            }),
            native_control: Some(LinuxAdmission {
                binding: binding(),
                admitted: true,
                control: LinuxNativeControl {
                    inherited_fds: Vec::new(),
                },
            }),
        },
        profiles: Arc::new(NoopProfilePort),
        executables: Arc::new(SpaceExePort {
            probe_dir: probe_dir.to_path_buf(),
            wefton_bin: wefton_bin.to_path_buf(),
        }),
        authorization: Arc::new(SpaceAuthPort {
            work_dir: work_dir.to_path_buf(),
            state_dir: state_dir.to_path_buf(),
        }),
        stdio: Arc::new(wefton_process::linux_stdio::NativeStdioRetention::default()),
    }
}
