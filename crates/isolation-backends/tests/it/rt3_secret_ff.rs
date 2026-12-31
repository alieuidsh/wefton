#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use wefton_contracts::activity_event::ProcessActivitySample;
use wefton_contracts::child_env::ChildEnvironment;
use wefton_contracts::platform_policy_records::*;
use wefton_contracts::platform_records::*;
use wefton_contracts::platform_tree_records::*;
use wefton_contracts::usage_records::UsageLaunchContext;
use wefton_execution_ports::isolation_backend::IsolationBackend;
use wefton_execution_ports::linux_launch_inputs::*;
use wefton_execution_ports::process::*;
use wefton_execution_ports::runtime_secret_env::SecretEnvSpec;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_isolation_backends::linux_bubblewrap::{
    BubblewrapBackend, SecretEnvBinding, with_launch_inputs,
};

fn fd_count() -> usize {
    std::fs::read_dir("/proc/self/fd")
        .expect("fd dir is readable")
        .count()
}

fn fd_settled() -> usize {
    let mut count = fd_count();
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        let next = fd_count();
        if next == count {
            return next;
        }
        count = next;
    }
    count
}

fn test_uid() -> String {
    let status =
        std::fs::read_to_string("/proc/self/status").expect("/proc/self/status is readable");
    let uid = status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .expect("Uid line is present")
        .split_whitespace()
        .next()
        .expect("effective uid is present");
    format!("uid:{uid}")
}

fn temp_dir(name: &str) -> crate::test_scratch::Scratch {
    crate::test_scratch::Scratch::new(&format!("rt3-ff-{name}")).expect("scratch dir is creatable")
}

fn launch_context(launch_ref: &str) -> UsageLaunchContext {
    UsageLaunchContext {
        effective_os_identity: test_uid(),
        launch_context_ref: launch_ref.to_string(),
        credential_reference: None,
        access_requirements: Vec::new(),
    }
}

fn credential_store(
    dir: &std::path::Path,
    context: &UsageLaunchContext,
) -> wefton_host_state::signin_store::HostCredentialStore {
    let binding =
        wefton_host_state::signin_store::credential_identity_binding(dir, context, "rt3-ff-test")
            .unwrap_or_else(|error| panic!("identity binding: {error:?}"));
    wefton_host_state::signin_store::host_credential_store(dir, vec![binding])
        .unwrap_or_else(|error| panic!("credential store: {error:?}"))
}

fn save_secret(
    store: &wefton_host_state::signin_store::HostCredentialStore,
    context: &UsageLaunchContext,
    value: &[u8],
) -> String {
    use wefton_state_ports::credentials::CredentialPort;
    let commit = store
        .save(context, value)
        .unwrap_or_else(|error| panic!("save secret: {error:?}"));
    wefton_state_ports::credentials::credential_reference_text(&commit.value).to_string()
}

fn parse_named(name: &str, reference: &str) -> SecretEnvSpec {
    let pair = [(name, reference)];
    SecretEnvSpec::parse(&pair, &ChildEnvironment::new())
        .unwrap_or_else(|error| panic!("parse: {error:?}"))
}

fn rand_alpha(len: usize) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut raw = vec![0u8; len];
    getrandom::fill(&mut raw).expect("random bytes are available");
    raw.iter()
        .map(|byte| ALPHABET[(*byte as usize) % ALPHABET.len()] as char)
        .collect()
}

#[rustfmt::skip]
fn scope() -> PlatformScope { PlatformScope { os: "linux".to_string(), user_identity: "user-fixture".to_string(), data_dir_identity: "data-fixture".to_string(), project_id: Some("project-fixture".to_string()) } }

#[rustfmt::skip]
fn deadline(operation_id: &str) -> PlatformDeadline { PlatformDeadline { operation_id: operation_id.to_string(), phase: "fixture".to_string(), remaining_ms: 30_000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed } }

#[rustfmt::skip]
fn work() -> WorkIdentity { WorkIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-rt3".to_string(), scope: scope(), reason_code: "reason-rt3".to_string(), project_id: "project-fixture".to_string(), agent_id: "agent-fixture".to_string(), run_id: "run-fixture".to_string(), session_id: "session-fixture".to_string(), turn_id: None, attempt_id: "attempt-rt3".to_string(), request_message_ids: Vec::new(), task_ids: Vec::new(), runtime_id: "runtime-rt3".to_string(), mode: "mode-rt3".to_string(), context_identity_ref: "context-fixture".to_string(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None } }

#[rustfmt::skip]
fn version() -> LaunchVersionIdentity { LaunchVersionIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-rt3".to_string(), scope: scope(), reason_code: "reason-rt3".to_string(), runtime_id: "runtime-rt3".to_string(), mode: "mode-rt3".to_string(), install_id: "install-rt3".to_string(), selected_version: "0.0.0-fixture".to_string(), artifact_identity: "artifact-fixture".to_string(), canonical_executable_identity: "executable-fixture".to_string(), asset_identities: Vec::new(), verification_record_ref: "verification-fixture".to_string(), capability_record_ref: "capability-fixture".to_string(), active_generation: 1, known_good_ref: None, provenance_ref: "provenance-fixture".to_string(), integrity_evidence: IntegrityEvidence::NotPublished } }

#[rustfmt::skip]
fn lease() -> InstallationLease { InstallationLease { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-rt3".to_string(), scope: scope(), reason_code: "reason-rt3".to_string(), lease_id: "lease-fixture".to_string(), runtime_id: "runtime-rt3".to_string(), install_id: "install-rt3".to_string(), version_identity_ref: "version-ref-fixture".to_string(), purpose: LeasePurpose::RunUse, owner_identity: "owner-fixture".to_string(), owner_epoch: 1, fencing_revision: 1, expires_at_utc: std::time::SystemTime::UNIX_EPOCH, operation_id: "op-lease-fixture".to_string() } }

#[rustfmt::skip]
fn policy() -> EffectivePolicy { EffectivePolicy { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-rt3".to_string(), scope: scope(), reason_code: "reason-rt3".to_string(), actor_ref: "actor-fixture".to_string(), authorization_revision: 1, policy_revision: 1, role: "worker".to_string(), work_access: "rw".to_string(), approved_root_identities: vec!["root".to_string()], reference_roots: Vec::new(), review_roots: Vec::new(), data_mounts: Vec::new(), git_metadata_roots: Vec::new(), git_metadata_authority: None, state_identity: "state-fixture".to_string(), version_evidence: None, sign_in_store_access_ref: "sign-in-fixture".to_string(), install_identity: "install-rt3".to_string(), env_name_allowlist: Vec::new(), secret_ref_names: Vec::new(), network: NetworkPolicy { mode: NetworkMode::None, domain_policy_ref: None, native_cidr_policy_ref: None, }, effective_limits: BTreeMap::new(), stop_intent_revision: 0, } }

#[rustfmt::skip]
fn spawn_request() -> BackendSpawnRequest { BackendSpawnRequest { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-rt3".to_string(), scope: scope(), reason_code: "reason-rt3".to_string(), work: work(), parent_tree: None, version: version(), lease: lease(), policy: policy(), profile_ref: "profile-fixture".to_string(), runtime_id: "runtime-rt3".to_string(), mode: "mode-rt3".to_string(), argv_template_ref: "argv-fixture".to_string(), transient_input_ref: "input-fixture".to_string(), deadline: deadline("op-spawn-1"), cancel_ref: "cancel-fixture".to_string(), account_login_ref: None, model: None, effort: None, session_id: None, compact: false, } }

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

fn profile_values() -> LinuxProfileValues {
    LinuxProfileValues {
        profile_revision_ref: "revision".into(),
        executable_ref: "install:rt3".into(),
        argv_template: ["-c", "cli_auth_credentials_store=file", "app-server"]
            .iter()
            .map(|arg| (*arg).to_string())
            .collect(),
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
        guest_path: wefton_isolation_backends::linux_exec::CODEX_GUEST_PATH.into(),
        transport_settings_ref: "settings".into(),
    }
}

fn admitted<T>(request: &BackendSpawnRequest, control: T) -> LinuxAdmission<T> {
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

fn admissions(request: &BackendSpawnRequest) -> LinuxControlAdmissions {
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

#[derive(Clone)]
struct Ports {
    helper: String,
    runtime: String,
}

impl LinuxProfilePort for Ports {
    fn acquire_profile(
        &self,
        _request: &BackendSpawnRequest,
    ) -> Result<Box<dyn AdmittedLinuxProfile>, PlatformError> {
        struct Profile(LinuxProfileValues);
        impl LinuxLaunchLease for Profile {
            fn revalidate(&self, _request: &BackendSpawnRequest) -> Result<(), PlatformError> {
                Ok(())
            }
        }
        impl AdmittedLinuxProfile for Profile {
            fn values(&self) -> &LinuxProfileValues {
                &self.0
            }
        }
        Ok(Box::new(Profile(profile_values())))
    }
}

impl LinuxExecutablePort for Ports {
    fn acquire_executable(
        &self,
        _request: &BackendSpawnRequest,
        _profile: &dyn AdmittedLinuxProfile,
    ) -> Result<Box<dyn VerifiedLinuxExecutable>, PlatformError> {
        struct Executable(LinuxExecutableValues);
        impl LinuxLaunchLease for Executable {
            fn revalidate(&self, _request: &BackendSpawnRequest) -> Result<(), PlatformError> {
                Ok(())
            }
        }
        impl VerifiedLinuxExecutable for Executable {
            fn values(&self) -> &LinuxExecutableValues {
                &self.0
            }
        }
        Ok(Box::new(Executable(LinuxExecutableValues {
            bubblewrap_host_executable: self.helper.clone().into(),
            runtime_guest_executable: self.runtime.clone().into(),
            runtime_executable_identity: "rt3-fixture".into(),
            installation_mounts: vec![],
        })))
    }
}

impl LinuxAuthorizationPort for Ports {
    fn acquire_authorized_values(
        &self,
        _request: &BackendSpawnRequest,
        _profile: &dyn AdmittedLinuxProfile,
        _executable: &dyn VerifiedLinuxExecutable,
    ) -> Result<Box<dyn AuthorizedLinuxValues>, PlatformError> {
        struct Authorized(LinuxAuthorizedValues);
        impl LinuxLaunchLease for Authorized {
            fn revalidate(&self, _request: &BackendSpawnRequest) -> Result<(), PlatformError> {
                Ok(())
            }
        }
        impl AuthorizedLinuxValues for Authorized {
            fn values(&self) -> &LinuxAuthorizedValues {
                &self.0
            }
        }
        Ok(Box::new(Authorized(LinuxAuthorizedValues {
            host_cwd: "/tmp".into(),
            runtime_cwd: "/work".into(),
            state_identity: "state".into(),
            mounts: vec![],
            credential: LinuxCredentialProjection {
                store_access_ref: "store".into(),
                destination: "/auth".into(),
                state_link: "/var/lib/wefton-state/auth.json".into(),
                link_target: "/auth/auth.json".into(),
            },
            launcher_environment: BTreeMap::new(),
            runtime_environment: ChildEnvironment::new(),
        })))
    }
}

struct SimpleStdio;

impl StdioRetentionPort for SimpleStdio {
    fn preflight(&self, _request: &BackendSpawnRequest) -> Result<(), PlatformError> {
        Ok(())
    }
    fn retain(
        &self,
        _request: &BackendSpawnRequest,
        child: ChildHandle,
    ) -> Result<RetainedStdio, StdioRetentionFailure> {
        Ok(RetainedStdio {
            tree: child.tree.clone(),
            stdio_refs: vec!["s0".to_string(), "s1".to_string(), "s2".to_string()],
        })
    }
    fn take(
        &self,
        _request: &BackendSpawnRequest,
        _tree: &ProcessTreeIdentity,
        _stdio_refs: &[String],
    ) -> Result<ChildHandle, PlatformError> {
        unreachable!("take is not part of the launch path")
    }
    fn release(
        &self,
        _request: &BackendSpawnRequest,
        _tree: &ProcessTreeIdentity,
    ) -> Result<(), PlatformError> {
        Ok(())
    }
}

fn refuse_error(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

struct FakeProcess {
    captured: Mutex<Vec<ProcessSpawnRequest>>,
    delivered: Mutex<Vec<u8>>,
    start: bool,
    scope: PlatformScope,
    owner_epoch: u64,
}

impl ProcessPort for FakeProcess {
    fn spawn_owned_scoped(
        &self,
        request: &ProcessSpawnRequest,
        _work: &WorkIdentity,
        _work_ref: &str,
    ) -> SpawnOutcome {
        use std::io::Read;
        for fd in &request.controls.inherited_fds {
            if fd.purpose == ControlFdPurpose::SecretArgs
                && let Ok(mut file) = std::fs::File::open(format!("/proc/self/fd/{}", fd.target))
            {
                let mut bytes = Vec::new();
                if file.read_to_end(&mut bytes).is_ok() {
                    self.delivered
                        .lock()
                        .unwrap_or_else(|error| error.into_inner())
                        .extend_from_slice(&bytes);
                }
            }
        }
        self.captured
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(request.clone());
        if self.start {
            let now = std::time::SystemTime::now();
            SpawnOutcome::Started(ChildHandle {
                tree: ProcessTreeIdentity {
                    interface_revision: "S15-IF-2".to_string(),
                    schema_version: 1,
                    request_id: String::new(),
                    scope: self.scope.clone(),
                    reason_code: String::new(),
                    tree_id: "tree-rt3".to_string(),
                    work_identity_ref: "w".to_string(),
                    owner_epoch: self.owner_epoch,
                    boot_identity: String::new(),
                    root_pid: 4242,
                    root_start_identity: String::new(),
                    supervision_ref: String::new(),
                    supervision_mechanism: SupervisionMechanism::ProcessGroup,
                    assignment_status: AssignmentStatus::NotApplicable,
                    mechanism_evidence_ref: String::new(),
                    lifecycle_claim_ref: String::new(),
                    backend_invocation_id: String::new(),
                    launch_version_ref: String::new(),
                    created_at: now,
                    last_verified_at: now,
                },
                stdin: Box::new(Vec::new()),
                stdout: Box::new(std::io::empty()),
                stderr: Box::new(std::io::empty()),
            })
        } else {
            SpawnOutcome::Refused(refuse_error("injected spawn failure"))
        }
    }
    fn cancellation_requested(&self, _cancel_ref: &str) -> Result<bool, WeftonError> {
        Ok(false)
    }
    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        unreachable!("wait_exit is not part of these tests")
    }
    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        unreachable!("spawn_detached is not part of these tests")
    }
    fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        unreachable!("spawn is not part of these tests")
    }
    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        unreachable!("check_fresh_identity is not part of these tests")
    }
    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<ProcessActivitySample, WeftonError> {
        unreachable!("sample_activity is not part of these tests")
    }
    fn close_tree(&self, _request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        Err(refuse_error("close_tree is not part of these tests"))
    }
}

fn fake_process(start: bool, scope: PlatformScope) -> FakeProcess {
    FakeProcess {
        captured: Mutex::new(Vec::new()),
        delivered: Mutex::new(Vec::new()),
        start,
        scope,
        owner_epoch: 1,
    }
}

fn backend_with_secret(
    process: Arc<FakeProcess>,
    ports: Ports,
    store: wefton_host_state::signin_store::HostCredentialStore,
    spec: SecretEnvSpec,
    context: UsageLaunchContext,
    request: &BackendSpawnRequest,
) -> BubblewrapBackend {
    with_launch_inputs(
        process,
        LinuxLaunchInputs {
            admissions: admissions(request),
            profiles: Arc::new(ports.clone()),
            executables: Arc::new(ports.clone()),
            authorization: Arc::new(ports),
            stdio: Arc::new(SimpleStdio),
        },
        None,
    )
    .with_scope_limits(
        wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
    )
    .with_work_ref("w")
    .with_secret_env(SecretEnvBinding {
        spec,
        credentials: Arc::new(store),
        context,
    })
}

#[test]
fn ff_nul_byte_value_is_refused() {
    if crate::run_in_isolated_process("rt3_secret_ff::ff_nul_byte_value_is_refused") {
        return;
    }
    let dir = temp_dir("nul");
    let context = launch_context("rt3-ff-nul");
    let store = credential_store(&dir, &context);
    let prefix = rand_alpha(16);
    let suffix = rand_alpha(16);
    let mut value = Vec::with_capacity(prefix.len() + suffix.len() + 9);
    value.extend_from_slice(prefix.as_bytes());
    value.extend_from_slice(b"\0--version");
    value.extend_from_slice(suffix.as_bytes());
    let reference = save_secret(&store, &context, &value);
    let spec = parse_named("OPENROUTER_API_KEY", &reference);

    let data = temp_dir("nul-data");
    let mut request = spawn_request();
    bind_data_dir(&mut request, &data);
    let process = Arc::new(fake_process(true, request.scope.clone()));
    let backend = backend_with_secret(
        process.clone(),
        Ports {
            helper: "/bin/bwrap".to_string(),
            runtime: "/guest/rt".to_string(),
        },
        credential_store(&dir, &context),
        spec,
        context.clone(),
        &request,
    );
    let before = fd_settled();
    let error = match backend.spawn(&request) {
        BackendLaunchResult::Refused(error) => error,
        _ => panic!("NUL-bearing value was accepted at spawn"),
    };
    let after = fd_settled();

    assert_eq!(error.class, PlatformErrorClass::InvalidInput);
    assert_eq!(error.reason_code, "secret_ref_unresolved");
    assert_eq!(error.phase, "linux_secret_env");
    assert_eq!(
        error.message_args.get("env_name"),
        Some(&JsonValue::String("OPENROUTER_API_KEY".to_string()))
    );
    assert_eq!(
        process
            .captured
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .len(),
        0,
        "no process spawned"
    );
    let debug = format!("{error:?}");
    assert!(debug.contains("OPENROUTER_API_KEY"));
    assert!(
        !debug.contains(&prefix),
        "error leaks a secret part of length {}",
        prefix.len()
    );
    assert!(
        !debug.contains(&suffix),
        "error leaks a secret part of length {}",
        suffix.len()
    );
    assert!(
        !debug.contains("--version"),
        "error leaks the injected option text"
    );
    assert_eq!(before, after, "refused spawn left a descriptor behind");
}

#[test]
fn ff_oversize_value_refused_within_bound() {
    if crate::run_in_isolated_process("rt3_secret_ff::ff_oversize_value_refused_within_bound") {
        return;
    }
    let dir = temp_dir("cap");
    let before = fd_settled();
    let context = launch_context("rt3-ff-cap");
    let big = rand_alpha(2 * 1024 * 1024);
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let store = credential_store(&dir, &context);
        let reference = save_secret(&store, &context, big.as_bytes());
        let spec = parse_named("OPENROUTER_API_KEY", &reference);
        let data = temp_dir("over-data");
        let mut request = spawn_request();
        bind_data_dir(&mut request, &data);
        let process = Arc::new(fake_process(true, request.scope.clone()));
        let backend = backend_with_secret(
            process.clone(),
            Ports {
                helper: "/bin/bwrap".to_string(),
                runtime: "/guest/rt".to_string(),
            },
            credential_store(&dir, &context),
            spec,
            context.clone(),
            &request,
        );
        let outcome = match backend.spawn(&request) {
            BackendLaunchResult::Refused(error) => (
                error.reason_code,
                error.message_args.get("env_name").cloned(),
                process
                    .captured
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .len(),
            ),
            _ => (
                "accepted".to_string(),
                None,
                process
                    .captured
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .len(),
            ),
        };
        drop(backend);
        let _ = tx.send(outcome);
    });
    let start = std::time::Instant::now();
    match rx.recv_timeout(std::time::Duration::from_secs(60)) {
        Ok((reason, env_name, captured)) => {
            assert_eq!(reason, "secret_ref_unresolved");
            assert_eq!(
                env_name,
                Some(JsonValue::String("OPENROUTER_API_KEY".to_string()))
            );
            assert_eq!(captured, 0, "no process spawned");
        }
        Err(_) => panic!("spawn blocked longer than 60 s"),
    }
    assert!(
        start.elapsed() < std::time::Duration::from_secs(60),
        "refusal took too long"
    );
    handle.join().expect("spawn thread finished");
    let after = fd_settled();
    assert_eq!(before, after, "refused spawn left a descriptor behind");
}

#[test]
fn ff_just_under_cap_delivers() {
    if crate::run_in_isolated_process("rt3_secret_ff::ff_just_under_cap_delivers") {
        return;
    }
    let dir = temp_dir("under-cap");
    let context = launch_context("rt3-ff-under-cap");
    let store = credential_store(&dir, &context);
    let secret = rand_alpha(60_000);
    let reference = save_secret(&store, &context, secret.as_bytes());
    let spec = parse_named("OPENROUTER_API_KEY", &reference);

    let data = temp_dir("under-data");
    let mut request = spawn_request();
    bind_data_dir(&mut request, &data);
    let process = Arc::new(fake_process(true, request.scope.clone()));
    let backend = backend_with_secret(
        process.clone(),
        Ports {
            helper: "/bin/bwrap".to_string(),
            runtime: "/guest/rt".to_string(),
        },
        credential_store(&dir, &context),
        spec,
        context.clone(),
        &request,
    );
    let result = backend.spawn(&request);
    assert!(
        matches!(result, BackendLaunchResult::Started(_)),
        "under-cap launch must start: {result:?}"
    );
    let captured = process
        .captured
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    assert_eq!(captured.len(), 1, "exactly one process spawned");
    let position = captured[0]
        .argv
        .iter()
        .position(|arg| arg == "--args")
        .expect("argv carries --args");
    let args_fd: u32 = captured[0].argv[position + 1]
        .parse()
        .expect("--args names an inherited descriptor");
    assert!(args_fd >= 3, "channel descriptor is not stdio");
    assert!(
        captured[0]
            .controls
            .inherited_fds
            .iter()
            .any(|fd| fd.purpose == ControlFdPurpose::SecretArgs && fd.target == args_fd),
        "spawn controls carry the secret channel descriptor"
    );
    let argv = captured[0].argv.join("\0");
    assert!(
        !argv.contains(&secret),
        "argv leaks a secret of length {}",
        secret.len()
    );
    drop(captured);
    let delivered = process
        .delivered
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    let mut expected = b"--setenv\0OPENROUTER_API_KEY\0".to_vec();
    expected.extend_from_slice(secret.as_bytes());
    expected.push(0);
    assert!(
        delivered == expected,
        "payload mismatch: {} bytes vs {} bytes",
        delivered.len(),
        expected.len()
    );
    drop(backend);
}

#[test]
fn ff_nul_equals_names_rejected_at_parse() {
    let mut hex = [0u8; 16];
    getrandom::fill(&mut hex).expect("random bytes are available");
    let reference = format!(
        "WEFTON_SAVED_API_{}",
        hex.iter()
            .map(|byte| format!("{byte:02X}"))
            .collect::<String>()
    );
    let existing = ChildEnvironment::new();
    assert!(
        SecretEnvSpec::parse(&[("BAD\0NAME", &reference)], &existing).is_err(),
        "NUL-bearing name was admitted"
    );
    assert!(
        SecretEnvSpec::parse(&[("BAD=NAME", &reference)], &existing).is_err(),
        "`=`-bearing name was admitted"
    );
    assert!(
        SecretEnvSpec::parse(&[("OPENROUTER_API_KEY", &reference)], &existing).is_ok(),
        "valid name was refused"
    );
}
