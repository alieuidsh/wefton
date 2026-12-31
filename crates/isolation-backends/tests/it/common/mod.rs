#![allow(clippy::result_large_err)]

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use wefton_contracts::platform_policy_records::*;
use wefton_contracts::platform_records::*;
use wefton_contracts::platform_tree_records::*;
use wefton_execution_ports::linux_launch_inputs::*;
use wefton_execution_ports::process::*;

pub mod win_probe;

#[rustfmt::skip]
pub fn scope() -> PlatformScope { PlatformScope { os: "linux".to_string(), user_identity: "user-fixture".to_string(), data_dir_identity: "data-fixture".to_string(), project_id: Some("project-fixture".to_string()), } }

#[rustfmt::skip]
pub fn deadline(operation_id: &str) -> PlatformDeadline { PlatformDeadline { operation_id: operation_id.to_string(), phase: "fixture".to_string(), remaining_ms: 10_000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed, } }

#[rustfmt::skip]
pub fn work() -> WorkIdentity { WorkIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), project_id: "project-fixture".to_string(), agent_id: "agent-fixture".to_string(), run_id: "run-fixture".to_string(), session_id: "session-fixture".to_string(), turn_id: None, attempt_id: "attempt-spawn-1".to_string(), request_message_ids: Vec::new(), task_ids: Vec::new(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), context_identity_ref: "context-fixture".to_string(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None, } }

#[rustfmt::skip]
pub fn version() -> LaunchVersionIdentity { LaunchVersionIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), install_id: "install-fixture".to_string(), selected_version: "0.0.0-fixture".to_string(), artifact_identity: "artifact-fixture".to_string(), canonical_executable_identity: "executable-fixture".to_string(), asset_identities: Vec::new(), verification_record_ref: "verification-fixture".to_string(), capability_record_ref: "capability-fixture".to_string(), active_generation: 1, known_good_ref: None, provenance_ref: "provenance-fixture".to_string(), integrity_evidence: IntegrityEvidence::NotPublished, } }

#[rustfmt::skip]
pub fn lease() -> InstallationLease { InstallationLease { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), lease_id: "lease-fixture".to_string(), runtime_id: "openai.codex".to_string(), install_id: "install-fixture".to_string(), version_identity_ref: "version-ref-fixture".to_string(), purpose: LeasePurpose::RunUse, owner_identity: "owner-fixture".to_string(), owner_epoch: 1, fencing_revision: 1, expires_at_utc: std::time::SystemTime::UNIX_EPOCH, operation_id: "op-lease-fixture".to_string(), } }

#[rustfmt::skip]
pub fn policy(approved_root_identities: Vec<String>) -> EffectivePolicy { EffectivePolicy { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), actor_ref: "actor-fixture".to_string(), authorization_revision: 1, policy_revision: 1, role: "worker".to_string(), work_access: "rw".to_string(), approved_root_identities, reference_roots: Vec::new(), review_roots: Vec::new(), data_mounts: Vec::new(), git_metadata_roots: Vec::new(), git_metadata_authority: None, state_identity: "state-fixture".to_string(), version_evidence: None, sign_in_store_access_ref: "sign-in-fixture".to_string(), install_identity: "install-fixture".to_string(), env_name_allowlist: Vec::new(), secret_ref_names: Vec::new(), network: NetworkPolicy { mode: NetworkMode::None, domain_policy_ref: None, native_cidr_policy_ref: None, }, effective_limits: std::collections::BTreeMap::new(), stop_intent_revision: 0, } }

#[rustfmt::skip]
pub fn spawn_request(approved_root_identities: Vec<String>) -> BackendSpawnRequest { BackendSpawnRequest { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), work: work(), parent_tree: None, version: version(), lease: lease(), policy: policy(approved_root_identities), profile_ref: "profile-fixture".to_string(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), argv_template_ref: "argv-fixture".to_string(), transient_input_ref: "input-fixture".to_string(), deadline: deadline("op-spawn-1"), cancel_ref: "cancel-fixture".to_string(), account_login_ref: None, model: None, effort: None, session_id: None, compact: false, } }

#[rustfmt::skip]
pub fn tree() -> ProcessTreeIdentity { ProcessTreeIdentity { interface_revision: "r".into(), schema_version: 1, request_id: "q".into(), scope: scope(), reason_code: "test".into(), tree_id: "tree".into(), work_identity_ref: "w".into(), owner_epoch: 1, boot_identity: "boot".into(), root_pid: 42, root_start_identity: "start".into(), supervision_ref: "scope".into(), supervision_mechanism: SupervisionMechanism::ProcessGroup, assignment_status: AssignmentStatus::Verified, mechanism_evidence_ref: "proof".into(), lifecycle_claim_ref: "claim".into(), backend_invocation_id: "invocation".into(), launch_version_ref: "v".into(), created_at: std::time::UNIX_EPOCH, last_verified_at: std::time::UNIX_EPOCH } }

pub struct Profile(pub Script, pub LinuxProfileValues);

pub struct Executable(pub Script, pub LinuxExecutableValues);

pub struct Authorized(pub Script, pub LinuxAuthorizedValues);

impl LinuxLaunchLease for Profile {
    fn revalidate(&self, r: &BackendSpawnRequest) -> Result<(), PlatformError> {
        self.0.call(r, 4)
    }
}

impl LinuxLaunchLease for Executable {
    fn revalidate(&self, r: &BackendSpawnRequest) -> Result<(), PlatformError> {
        self.0.call(r, 5)
    }
}

impl LinuxLaunchLease for Authorized {
    fn revalidate(&self, r: &BackendSpawnRequest) -> Result<(), PlatformError> {
        self.0.call(r, 6)
    }
}

impl AdmittedLinuxProfile for Profile {
    fn values(&self) -> &LinuxProfileValues {
        &self.1
    }
}

impl VerifiedLinuxExecutable for Executable {
    fn values(&self) -> &LinuxExecutableValues {
        &self.1
    }
}

impl AuthorizedLinuxValues for Authorized {
    fn values(&self) -> &LinuxAuthorizedValues {
        &self.1
    }
}

#[rustfmt::skip]
impl Drop for Profile { fn drop(&mut self) { self.0.drops.fetch_add(1, Ordering::SeqCst); } }

#[rustfmt::skip]
impl Drop for Executable { fn drop(&mut self) { self.0.drops.fetch_add(1, Ordering::SeqCst); } }

#[rustfmt::skip]
impl Drop for Authorized { fn drop(&mut self) { self.0.drops.fetch_add(1, Ordering::SeqCst); } }

#[rustfmt::skip]
impl LinuxProfilePort for Script {
    fn acquire_profile(&self, r: &BackendSpawnRequest) -> Result<Box<dyn AdmittedLinuxProfile>, PlatformError> {
        self.call(r, 1)?;
        Ok(Box::new(Profile(self.clone(), LinuxProfileValues {
            profile_revision_ref: "revision".into(), executable_ref: "install:codex".into(), argv_template: vec!["-c".into(), "cli_auth_credentials_store=file".into(), "app-server".into()], cwd_alias: "/work".into(), state_ref: "policy:stateIdentity".into(), state_destination: "/var/lib/wefton-state".into(), state_home_env: "CODEX_HOME".into(), sign_in: LinuxSignInSpec { destination: "/auth".into(), state_link: "/var/lib/wefton-state/auth.json".into(), link_target: "/auth/auth.json".into(), refresh_access: LinuxMountAccess::ReadWrite }, extra_read_refs: vec![], extra_write_refs: vec![], extra_enumeration_refs: vec![], env_fixes: Default::default(), additional_env_fixes: Default::default(), transport_settings_ref: "settings".into(), guest_path: wefton_isolation_backends::linux_exec::CODEX_GUEST_PATH.into() })))
    }
}

#[rustfmt::skip]
impl LinuxExecutablePort for Script {
    fn acquire_executable(&self, r: &BackendSpawnRequest, _: &dyn AdmittedLinuxProfile) -> Result<Box<dyn VerifiedLinuxExecutable>, PlatformError> {
        self.call(r, 2)?;
        Ok(Box::new(Executable(self.clone(), LinuxExecutableValues { bubblewrap_host_executable: "/bin/bwrap".into(), runtime_guest_executable: "/opt/中文/codex".into(), runtime_executable_identity: "exe".into(), installation_mounts: vec![] })))
    }
}

#[rustfmt::skip]
impl LinuxAuthorizationPort for Script {
    fn acquire_authorized_values(&self, r: &BackendSpawnRequest, _: &dyn AdmittedLinuxProfile, _: &dyn VerifiedLinuxExecutable) -> Result<Box<dyn AuthorizedLinuxValues>, PlatformError> {
        self.authorize_at(r, "/host".into())
    }
}

#[derive(Clone)]
pub struct Script {
    pub calls: Arc<AtomicUsize>,
    pub drops: Arc<AtomicUsize>,
    pub budget: Arc<AtomicU64>,
    pub fail: usize,
    pub class: PlatformErrorClass,
    pub reason: &'static str,
    pub retained: Option<Arc<Mutex<Vec<ChildHandle>>>>,
    pub strict_sign_in: bool,
}

impl Script {
    #[rustfmt::skip]
    pub fn authorize_at(&self, r: &BackendSpawnRequest, host_cwd: std::path::PathBuf) -> Result<Box<dyn AuthorizedLinuxValues>, PlatformError> {
        self.call(r, 3)?;
        Ok(Box::new(Authorized(self.clone(), LinuxAuthorizedValues { host_cwd, runtime_cwd: "/work".into(), state_identity: "state".into(), mounts: vec![], credential: LinuxCredentialProjection { store_access_ref: "store".into(), destination: "/auth".into(), state_link: "/var/lib/wefton-state/auth.json".into(), link_target: "/auth/auth.json".into() }, launcher_environment: Default::default(), runtime_environment: Default::default() })))
    }

    #[rustfmt::skip]
    pub fn call(&self, request: &BackendSpawnRequest, stage: usize) -> Result<(), PlatformError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let previous = self
            .budget
            .fetch_min(request.deadline.remaining_ms, Ordering::SeqCst);
        assert!(request.deadline.remaining_ms <= previous);
        if self.fail == stage || (stage == 1 && (request.profile_ref != "profile-fixture" || request.argv_template_ref != "argv-fixture" || request.scope.os != "linux")) || (self.strict_sign_in && stage == 3 && request.policy.sign_in_store_access_ref != "sign-in-fixture") {
            Err(PlatformError {
                interface_revision: request.interface_revision.clone(),
                schema_version: 1,
                request_id: request.request_id.clone(),
                scope: request.scope.clone(),
                class: self.class.clone(),
                reason_code: self.reason.into(),
                retryable: false,
                phase: "fixture".into(),
                deadline_exceeded: false,
                owned_identity: None,
                message_key: String::new(),
                message_args: Default::default(),
                remedy_key: String::new(),
            })
        } else {
            Ok(())
        }
    }
}

#[rustfmt::skip]
impl StdioRetentionPort for Script {
    fn preflight(&self, r: &BackendSpawnRequest) -> Result<(), PlatformError> { self.call(r, 7) }
    fn retain(&self, _: &BackendSpawnRequest, child: ChildHandle) -> Result<RetainedStdio, StdioRetentionFailure> { let retained = self.retained.as_ref().expect("retain called"); let tree = child.tree.clone(); retained.lock().unwrap().push(child); Ok(RetainedStdio { tree, stdio_refs: vec!["stdin".into(), "stdout".into(), "stderr".into()] }) }
    fn take(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity, _: &[String]) -> Result<ChildHandle, PlatformError> { panic!("take called") }
    fn release(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity) -> Result<(), PlatformError> { panic!("release called") }
}
