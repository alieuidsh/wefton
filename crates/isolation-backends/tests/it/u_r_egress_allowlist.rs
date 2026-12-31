#![allow(clippy::result_large_err)]
#![cfg(target_os = "linux")]
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use wefton_contracts::platform_policy_records::*;
use wefton_contracts::platform_records::*;
use wefton_contracts::platform_tree_records::*;
use wefton_execution_ports::isolation_backend::IsolationBackend;
use wefton_execution_ports::linux_launch_inputs::*;
use wefton_execution_ports::process::*;
use wefton_isolation_backends::linux_bubblewrap::{BubblewrapBackend, with_launch_inputs};

const ALLOWLIST_REASON: &str = "network_allowlist_unsupported";

#[rustfmt::skip]
fn scope() -> PlatformScope { PlatformScope { os: "linux".to_string(), user_identity: "user-fixture".to_string(), data_dir_identity: "data-fixture".to_string(), project_id: Some("project-fixture".to_string()), } }
#[rustfmt::skip]
fn deadline(operation_id: &str) -> PlatformDeadline { PlatformDeadline { operation_id: operation_id.to_string(), phase: "fixture".to_string(), remaining_ms: 10_000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed, } }
#[rustfmt::skip]
fn work() -> WorkIdentity { WorkIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), project_id: "project-fixture".to_string(), agent_id: "agent-fixture".to_string(), run_id: "run-fixture".to_string(), session_id: "session-fixture".to_string(), turn_id: None, attempt_id: "attempt-spawn-1".to_string(), request_message_ids: Vec::new(), task_ids: Vec::new(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), context_identity_ref: "context-fixture".to_string(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None, } }
#[rustfmt::skip]
fn version() -> LaunchVersionIdentity { LaunchVersionIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), install_id: "install-fixture".to_string(), selected_version: "0.0.0-fixture".to_string(), artifact_identity: "artifact-fixture".to_string(), canonical_executable_identity: "executable-fixture".to_string(), asset_identities: Vec::new(), verification_record_ref: "verification-fixture".to_string(), capability_record_ref: "capability-fixture".to_string(), active_generation: 1, known_good_ref: None, provenance_ref: "provenance-fixture".to_string(), integrity_evidence: IntegrityEvidence::NotPublished, } }
#[rustfmt::skip]
fn lease() -> InstallationLease { InstallationLease { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), lease_id: "lease-fixture".to_string(), runtime_id: "openai.codex".to_string(), install_id: "install-fixture".to_string(), version_identity_ref: "version-ref-fixture".to_string(), purpose: LeasePurpose::RunUse, owner_identity: "owner-fixture".to_string(), owner_epoch: 1, fencing_revision: 1, expires_at_utc: std::time::SystemTime::UNIX_EPOCH, operation_id: "op-lease-fixture".to_string(), } }
#[rustfmt::skip]
fn policy(mode: NetworkMode) -> EffectivePolicy { EffectivePolicy { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), actor_ref: "actor-fixture".to_string(), authorization_revision: 1, policy_revision: 1, role: "worker".to_string(), work_access: "rw".to_string(), approved_root_identities: vec!["/repo".into()], reference_roots: Vec::new(), review_roots: Vec::new(), data_mounts: Vec::new(), git_metadata_roots: Vec::new(), git_metadata_authority: None, state_identity: "state-fixture".to_string(), version_evidence: None, sign_in_store_access_ref: "sign-in-fixture".to_string(), install_identity: "install-fixture".to_string(), env_name_allowlist: Vec::new(), secret_ref_names: Vec::new(), network: NetworkPolicy { mode, domain_policy_ref: None, native_cidr_policy_ref: None, }, effective_limits: std::collections::BTreeMap::new(), stop_intent_revision: 0, } }
#[rustfmt::skip]
fn spawn_request(mode: NetworkMode) -> BackendSpawnRequest { BackendSpawnRequest { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), work: work(), parent_tree: None, version: version(), lease: lease(), policy: policy(mode), profile_ref: "profile-fixture".to_string(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), argv_template_ref: "argv-fixture".to_string(), transient_input_ref: "input-fixture".to_string(), deadline: deadline("op-spawn-1"), cancel_ref: "cancel-fixture".to_string(), account_login_ref: None, model: None, effort: None, session_id: None, compact: false, } }

/// A launch needs a data folder that exists: point every scope of the
/// request at this test's own dir (the request self-binds).
fn bind_data_dir(request: &mut BackendSpawnRequest, dir: &std::path::Path) {
    let bound = dir.to_string_lossy().into_owned();
    request.scope.data_dir_identity = bound.clone();
    request.work.scope.data_dir_identity = bound.clone();
    request.version.scope.data_dir_identity = bound.clone();
    request.lease.scope.data_dir_identity = bound.clone();
    request.policy.scope.data_dir_identity = bound;
}
#[rustfmt::skip]
fn tree() -> ProcessTreeIdentity { ProcessTreeIdentity { interface_revision: "r".into(), schema_version: 1, request_id: "q".into(), scope: scope(), reason_code: "test".into(), tree_id: "tree".into(), work_identity_ref: "w".into(), owner_epoch: 1, boot_identity: "boot".into(), root_pid: 42, root_start_identity: "start".into(), supervision_ref: "scope".into(), supervision_mechanism: SupervisionMechanism::ProcessGroup, assignment_status: AssignmentStatus::NotApplicable, mechanism_evidence_ref: "proof".into(), lifecycle_claim_ref: "claim".into(), backend_invocation_id: "invocation".into(), launch_version_ref: "v".into(), created_at: std::time::UNIX_EPOCH, last_verified_at: std::time::UNIX_EPOCH, } }

fn refused(result: BackendLaunchResult) -> Box<PlatformError> {
    match result {
        BackendLaunchResult::Refused(error) => error,
        _ => panic!("launch must be refused"),
    }
}
fn allowlist_error(error: &PlatformError) {
    let message = &error.message_key;
    assert_eq!(error.class, PlatformErrorClass::Unsupported);
    assert_eq!(error.reason_code, ALLOWLIST_REASON);
    assert!(message.contains("sandbox.network"), "{message}");
    assert!(message.contains("none"), "{message}");
    assert!(message.contains("full"), "{message}");
    assert!(message.contains("is not enforced"), "{message}");
    assert!(message.contains("不支援"), "{message}");
}

#[derive(Clone)]
struct Script;
#[rustfmt::skip]
impl LinuxProfilePort for Script {
    fn acquire_profile(&self, r: &BackendSpawnRequest) -> Result<Box<dyn AdmittedLinuxProfile>, PlatformError> { let _ = r; Ok(Box::new(Profile(LinuxProfileValues { profile_revision_ref: "revision".into(), executable_ref: "install:codex".into(), argv_template: vec!["-c".into(), "cli_auth_credentials_store=file".into(), "app-server".into()], cwd_alias: "/work".into(), state_ref: "policy:stateIdentity".into(), state_destination: "/var/lib/wefton-state".into(), state_home_env: "CODEX_HOME".into(), sign_in: LinuxSignInSpec { destination: "/auth".into(), state_link: "/var/lib/wefton-state/auth.json".into(), link_target: "/auth/auth.json".into(), refresh_access: LinuxMountAccess::ReadWrite }, extra_read_refs: vec![], extra_write_refs: vec![], extra_enumeration_refs: vec![], env_fixes: Default::default(), additional_env_fixes: Default::default(), transport_settings_ref: "settings".into(), guest_path: wefton_isolation_backends::linux_exec::CODEX_GUEST_PATH.into() }))) }
}
#[rustfmt::skip]
impl LinuxExecutablePort for Script {
    fn acquire_executable(&self, r: &BackendSpawnRequest, _: &dyn AdmittedLinuxProfile) -> Result<Box<dyn VerifiedLinuxExecutable>, PlatformError> { let _ = r; Ok(Box::new(Executable(LinuxExecutableValues { bubblewrap_host_executable: "/bin/bwrap".into(), runtime_guest_executable: "/opt/中文/codex".into(), runtime_executable_identity: "exe".into(), installation_mounts: vec![] }))) }
}
#[rustfmt::skip]
impl LinuxAuthorizationPort for Script {
    fn acquire_authorized_values(&self, r: &BackendSpawnRequest, _: &dyn AdmittedLinuxProfile, _: &dyn VerifiedLinuxExecutable) -> Result<Box<dyn AuthorizedLinuxValues>, PlatformError> { let _ = r; Ok(Box::new(Authorized(LinuxAuthorizedValues { host_cwd: "/host".into(), runtime_cwd: "/work".into(), state_identity: "state".into(), mounts: vec![], credential: LinuxCredentialProjection { store_access_ref: "store".into(), destination: "/auth".into(), state_link: "/var/lib/wefton-state/auth.json".into(), link_target: "/auth/auth.json".into() }, launcher_environment: Default::default(), runtime_environment: Default::default() }))) }
}
#[rustfmt::skip]
impl StdioRetentionPort for Script {
    fn preflight(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> { Ok(()) }
    fn retain(&self, _: &BackendSpawnRequest, child: ChildHandle) -> Result<RetainedStdio, StdioRetentionFailure> { Ok(RetainedStdio { tree: child.tree, stdio_refs: vec!["stdin".into(), "stdout".into(), "stderr".into()] }) }
    fn take(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity, _: &[String]) -> Result<ChildHandle, PlatformError> { panic!("take called") }
    fn release(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity) -> Result<(), PlatformError> { panic!("release called") }
}
struct Profile(LinuxProfileValues);
impl LinuxLaunchLease for Profile {
    fn revalidate(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
        Ok(())
    }
}
impl AdmittedLinuxProfile for Profile {
    fn values(&self) -> &LinuxProfileValues {
        &self.0
    }
}
struct Executable(LinuxExecutableValues);
impl LinuxLaunchLease for Executable {
    fn revalidate(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
        Ok(())
    }
}
impl VerifiedLinuxExecutable for Executable {
    fn values(&self) -> &LinuxExecutableValues {
        &self.0
    }
}
struct Authorized(LinuxAuthorizedValues);
impl LinuxLaunchLease for Authorized {
    fn revalidate(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
        Ok(())
    }
}
impl AuthorizedLinuxValues for Authorized {
    fn values(&self) -> &LinuxAuthorizedValues {
        &self.0
    }
}
struct Recorder {
    spawns: AtomicUsize,
    command: Mutex<Option<ProcessSpawnRequest>>,
}
#[rustfmt::skip]
impl ProcessPort for Recorder {
    fn wait_exit(&self, _: &ProcessTreeIdentity, _: &PlatformDeadline) -> Result<Option<ChildExit>, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn spawn_owned_scoped(&self, command: &ProcessSpawnRequest, work: &WorkIdentity, _: &str) -> SpawnOutcome { self.spawns.fetch_add(1, Ordering::SeqCst); *self.command.lock().unwrap() = Some(command.clone()); let mut spawned = tree(); spawned.scope = work.scope.clone(); SpawnOutcome::Started(ChildHandle { tree: spawned, stdin: Box::new(std::io::sink()), stdout: Box::new(std::io::empty()), stderr: Box::new(std::io::empty()) }) }
    fn check_fresh_identity(&self, _: &TreeLivenessRequest) -> Result<TreeLivenessResult, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn sample_activity(&self, _: &ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn close_tree(&self, _: &TreeCloseRequest) -> Result<TreeCloseResult, wefton_foundation::core_error::WeftonError> { unreachable!() }
    fn cancellation_requested(&self, _: &str) -> Result<bool, wefton_foundation::core_error::WeftonError> { Ok(false) }
}
#[rustfmt::skip]
fn bubblewrap_admissions(r: &BackendSpawnRequest, network: LinuxNetworkControl) -> LinuxControlAdmissions {
    fn record<T>(r: &BackendSpawnRequest, control: T) -> LinuxAdmission<T> {
        LinuxAdmission { binding: LinuxAdmissionBinding { scope: r.scope.clone(), request_id: r.request_id.clone(), attempt_id: r.work.attempt_id.clone(), policy_revision: r.policy.policy_revision, runtime_id: r.runtime_id.clone(), mode: r.mode.clone(), install_id: r.version.install_id.clone() }, admitted: true, control }
    }
    LinuxControlAdmissions {
        mount: Some(record(r, vec![LinuxBind { source_identity: "root".into(), source: "/source".into(), destination: "/dest".into(), access: LinuxMountAccess::ReadOnly }])),
        network: Some(record(r, network)),
        resource: Some(record(r, LinuxResourceControl { cgroup: "/cgroup/test".into() })),
        native_control: Some(record(r, LinuxNativeControl { inherited_fds: vec![LinuxControlFd { source: ControlFdRef(u64::MAX), purpose: ControlFdPurpose::BwrapInfo }] })),
    }
}
fn bwrap_backend(
    network: LinuxNetworkControl,
    process: Arc<Recorder>,
    request: &BackendSpawnRequest,
) -> (BubblewrapBackend, Arc<Recorder>) {
    let script = Arc::new(Script);
    let backend = with_launch_inputs(
        process.clone(),
        LinuxLaunchInputs {
            admissions: bubblewrap_admissions(request, network),
            profiles: script.clone(),
            executables: script.clone(),
            authorization: script.clone(),
            stdio: script,
        },
        None,
    )
    .with_work_ref("w");
    #[cfg(target_os = "linux")]
    let backend = backend.with_scope_limits(
        wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
    );
    (backend, process)
}

#[test]
fn allowlist_bwrap_refused_before_spawn() {
    for network in [LinuxNetworkControl::Isolated, LinuxNetworkControl::Full] {
        let process = Arc::new(Recorder {
            spawns: AtomicUsize::new(0),
            command: Mutex::new(None),
        });
        let data = crate::test_scratch::Scratch::new("egress-allow").expect("scratch dir");
        let mut request = spawn_request(NetworkMode::Allowlist);
        bind_data_dir(&mut request, &data);
        let (backend, process) = bwrap_backend(network, process, &request);
        let error = refused(backend.spawn(&request));
        allowlist_error(&error);
        assert_eq!(
            process.spawns.load(Ordering::SeqCst),
            0,
            "no spawn recorded"
        );
    }
}

#[test]
fn full_bwrap_unchanged() {
    let process = Arc::new(Recorder {
        spawns: AtomicUsize::new(0),
        command: Mutex::new(None),
    });
    let data = crate::test_scratch::Scratch::new("egress-full").expect("scratch dir");
    let mut request = spawn_request(NetworkMode::Full);
    bind_data_dir(&mut request, &data);
    let (backend, process) = bwrap_backend(LinuxNetworkControl::Full, process, &request);
    let error = refused(backend.spawn(&request));
    assert_eq!(error.class, PlatformErrorClass::Unconfirmed);
    assert_eq!(error.reason_code, "network_ca_bundle_unconfirmed");
    assert_ne!(error.reason_code, ALLOWLIST_REASON);
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn none_bwrap_unchanged() {
    use wefton_process::process_group::controls::{fd_number, register, unregister};
    let dir =
        std::env::temp_dir().join(format!("wefton-egress-none-{}-{}", std::process::id(), "1"));
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("cgroup.procs"), b"").unwrap();
    let fd = register(std::fs::File::open("/dev/null").unwrap().into()).unwrap();
    let _ = fd_number(&fd).unwrap();
    let mut request = spawn_request(NetworkMode::None);
    let data = crate::test_scratch::Scratch::new("egress-none").expect("scratch dir");
    bind_data_dir(&mut request, &data);
    let mut admissions = bubblewrap_admissions(&request, LinuxNetworkControl::Isolated);
    admissions.resource.as_mut().unwrap().control.cgroup = dir.clone();
    admissions
        .native_control
        .as_mut()
        .unwrap()
        .control
        .inherited_fds = vec![LinuxControlFd {
        source: fd.clone(),
        purpose: ControlFdPurpose::BwrapInfo,
    }];
    let script = Arc::new(Script);
    let process = Arc::new(Recorder {
        spawns: AtomicUsize::new(0),
        command: Mutex::new(None),
    });
    let backend = with_launch_inputs(
        process.clone(),
        LinuxLaunchInputs {
            admissions,
            profiles: script.clone(),
            executables: script.clone(),
            authorization: script.clone(),
            stdio: script,
        },
        None,
    )
    .with_work_ref("w");
    #[cfg(target_os = "linux")]
    let backend = backend.with_scope_limits(
        wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
    );
    let result = backend.spawn(&request);
    assert!(
        matches!(result, BackendLaunchResult::Started(_)),
        "none still launches isolated"
    );
    assert_eq!(process.spawns.load(Ordering::SeqCst), 1);
    let command = process.command.lock().unwrap();
    let argv = &command.as_ref().unwrap().argv;
    assert!(argv.contains(&"--unshare-net".to_string()), "{argv:?}");
    unregister(&fd);
    std::fs::remove_file(dir.join("cgroup.procs")).unwrap();
    std::fs::remove_dir(dir).unwrap();
}
