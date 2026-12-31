#![cfg(target_os = "linux")]
#![allow(unsafe_code)]
#![allow(clippy::result_large_err)]
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use wefton_contracts::platform_policy_records::*;
use wefton_contracts::platform_records::*;
use wefton_contracts::platform_tree_records::*;
use wefton_execution_ports::isolation_backend::{IsolationBackend, RetainedBackend};
use wefton_execution_ports::linux_launch_inputs::*;
use wefton_execution_ports::process::*;
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_isolation_backends::linux_bubblewrap::{BubblewrapBackend, with_launch_inputs};

fn real_user() -> String {
    use std::os::unix::fs::MetadataExt;
    format!(
        "uid:{}",
        std::fs::metadata("/proc/self").expect("proc").uid()
    )
}
/// wefton's data folder of one test (each runs on its own thread): the
/// backend keeps its run leases below it, and it goes when the test ends.
fn real_data_dir() -> String {
    thread_local! {
        static DATA: wefton_testkit::TempDir = wefton_testkit::TempDir::new("r7-data");
    }
    DATA.with(|data| std::fs::canonicalize(data))
        .expect("data folder")
        .to_string_lossy()
        .into_owned()
}

#[rustfmt::skip]
fn scope() -> PlatformScope { PlatformScope { os: "linux".to_string(), user_identity: real_user(), data_dir_identity: real_data_dir(), project_id: Some("project-fixture".to_string()), } }

#[rustfmt::skip]
fn deadline(operation_id: &str) -> PlatformDeadline { PlatformDeadline { operation_id: operation_id.to_string(), phase: "fixture".to_string(), remaining_ms: 10_000, absolute_not_after_utc: None, clock_evidence: ClockEvidence::Unconfirmed, } }

#[rustfmt::skip]
fn work() -> WorkIdentity { WorkIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), project_id: "project-fixture".to_string(), agent_id: "agent-fixture".to_string(), run_id: "run-fixture".to_string(), session_id: "session-fixture".to_string(), turn_id: None, attempt_id: "attempt-spawn-1".to_string(), request_message_ids: Vec::new(), task_ids: Vec::new(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), context_identity_ref: "context-fixture".to_string(), owner_epoch: 1, checkpoint_ref: None, stop_intent_revision: 0, predecessor_attempt_id: None, } }

#[rustfmt::skip]
fn version() -> LaunchVersionIdentity { LaunchVersionIdentity { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), install_id: "install-fixture".to_string(), selected_version: "0.0.0-fixture".to_string(), artifact_identity: "artifact-fixture".to_string(), canonical_executable_identity: "executable-fixture".to_string(), asset_identities: Vec::new(), verification_record_ref: "verification-fixture".to_string(), capability_record_ref: "capability-fixture".to_string(), active_generation: 1, known_good_ref: None, provenance_ref: "provenance-fixture".to_string(), integrity_evidence: IntegrityEvidence::NotPublished, } }

#[rustfmt::skip]
fn lease() -> InstallationLease { InstallationLease { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), lease_id: "lease-fixture".to_string(), runtime_id: "openai.codex".to_string(), install_id: "install-fixture".to_string(), version_identity_ref: "version-ref-fixture".to_string(), purpose: LeasePurpose::RunUse, owner_identity: "owner-fixture".to_string(), owner_epoch: 1, fencing_revision: 1, expires_at_utc: std::time::SystemTime::UNIX_EPOCH, operation_id: "op-lease-fixture".to_string(), } }

#[rustfmt::skip]
fn policy(approved_root_identities: Vec<String>) -> EffectivePolicy { EffectivePolicy { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), actor_ref: "actor-fixture".to_string(), authorization_revision: 1, policy_revision: 1, role: "worker".to_string(), work_access: "rw".to_string(), approved_root_identities, reference_roots: Vec::new(), review_roots: Vec::new(), data_mounts: Vec::new(), git_metadata_roots: Vec::new(), git_metadata_authority: None, state_identity: "state-fixture".to_string(), version_evidence: None, sign_in_store_access_ref: "sign-in-fixture".to_string(), install_identity: "install-fixture".to_string(), env_name_allowlist: Vec::new(), secret_ref_names: Vec::new(), network: NetworkPolicy { mode: NetworkMode::None, domain_policy_ref: None, native_cidr_policy_ref: None, }, effective_limits: std::collections::BTreeMap::new(), stop_intent_revision: 0, } }

#[rustfmt::skip]
fn spawn_request(approved_root_identities: Vec<String>) -> BackendSpawnRequest { BackendSpawnRequest { interface_revision: "S15-IF-2".to_string(), schema_version: 1, request_id: "req-spawn-1".to_string(), scope: scope(), reason_code: "reason-spawn-1".to_string(), work: work(), parent_tree: None, version: version(), lease: lease(), policy: policy(approved_root_identities), profile_ref: "profile-fixture".to_string(), runtime_id: "openai.codex".to_string(), mode: "app-server".to_string(), argv_template_ref: "argv-fixture".to_string(), transient_input_ref: "input-fixture".to_string(), deadline: deadline("op-spawn-1"), cancel_ref: "cancel-fixture".to_string(), account_login_ref: None, model: None, effort: None, session_id: None, compact: false, } }

#[rustfmt::skip]
fn admissions(r: &BackendSpawnRequest) -> LinuxControlAdmissions {
    fn record<T>(r: &BackendSpawnRequest, control: T) -> LinuxAdmission<T> {
        LinuxAdmission { binding: LinuxAdmissionBinding { scope: r.scope.clone(), request_id: r.request_id.clone(), attempt_id: r.work.attempt_id.clone(), policy_revision: r.policy.policy_revision, runtime_id: r.runtime_id.clone(), mode: r.mode.clone(), install_id: r.version.install_id.clone() }, admitted: true, control }
    }
    LinuxControlAdmissions {
        mount: Some(record(r, vec![LinuxBind { source_identity: "root".into(), source: "/source".into(), destination: "/dest".into(), access: LinuxMountAccess::ReadOnly }])),
        network: Some(record(r, LinuxNetworkControl::Isolated)),
        resource: Some(record(r, LinuxResourceControl { cgroup: Default::default() })),
        native_control: Some(record(r, LinuxNativeControl { inherited_fds: vec![] })),
    }
}

#[rustfmt::skip]
fn owned_tree(work_ref: &str, epoch: u64) -> ProcessTreeIdentity { ProcessTreeIdentity { interface_revision: "r".into(), schema_version: 1, request_id: "q".into(), scope: scope(), reason_code: "test".into(), tree_id: "tree".into(), work_identity_ref: work_ref.into(), owner_epoch: epoch, boot_identity: "boot".into(), root_pid: 42, root_start_identity: "start".into(), supervision_ref: "scope".into(), supervision_mechanism: SupervisionMechanism::ProcessGroup, assignment_status: AssignmentStatus::NotApplicable, mechanism_evidence_ref: "proof".into(), lifecycle_claim_ref: "claim".into(), backend_invocation_id: "invocation".into(), launch_version_ref: "v".into(), created_at: std::time::UNIX_EPOCH, last_verified_at: std::time::UNIX_EPOCH } }
fn tree() -> ProcessTreeIdentity {
    owned_tree("w", 1)
}

struct Values {
    bwrap: String,
    host_cwd: String,
    ca_bundle_exists: bool,
    ca_bundle_probes: Arc<AtomicUsize>,
}
impl Values {
    fn fake() -> Self {
        Self {
            bwrap: "/bin/bwrap".into(),
            host_cwd: "/host".into(),
            ca_bundle_exists: true,
            ca_bundle_probes: Default::default(),
        }
    }
}
struct Profile(LinuxProfileValues);
struct Executable(LinuxExecutableValues, bool, Arc<AtomicUsize>);
struct Authorized(LinuxAuthorizedValues);
impl LinuxLaunchLease for Profile {
    fn revalidate(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
        Ok(())
    }
}
impl LinuxLaunchLease for Executable {
    fn revalidate(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
        Ok(())
    }
}
impl LinuxLaunchLease for Authorized {
    fn revalidate(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> {
        Ok(())
    }
}
impl AdmittedLinuxProfile for Profile {
    fn values(&self) -> &LinuxProfileValues {
        &self.0
    }
}
impl VerifiedLinuxExecutable for Executable {
    fn values(&self) -> &LinuxExecutableValues {
        &self.0
    }
    fn host_file_exists(&self, path: &std::path::Path) -> Result<bool, WeftonError> {
        assert_eq!(
            path,
            std::path::Path::new("/etc/ssl/certs/ca-certificates.crt")
        );
        self.2.fetch_add(1, Ordering::SeqCst);
        Ok(self.1)
    }
}
impl AuthorizedLinuxValues for Authorized {
    fn values(&self) -> &LinuxAuthorizedValues {
        &self.0
    }
}
#[rustfmt::skip]
impl LinuxProfilePort for Values {
    fn acquire_profile(&self, _: &BackendSpawnRequest) -> Result<Box<dyn AdmittedLinuxProfile>, PlatformError> {
        Ok(Box::new(Profile(LinuxProfileValues {
            profile_revision_ref: "revision".into(), executable_ref: "install:codex".into(), argv_template: vec!["-c".into(), "cli_auth_credentials_store=file".into(), "app-server".into()], cwd_alias: "/work".into(), state_ref: "policy:stateIdentity".into(), state_destination: "/var/lib/wefton-state".into(), state_home_env: "CODEX_HOME".into(), sign_in: LinuxSignInSpec { destination: "/auth".into(), state_link: "/var/lib/wefton-state/auth.json".into(), link_target: "/auth/auth.json".into(), refresh_access: LinuxMountAccess::ReadWrite }, extra_read_refs: vec![], extra_write_refs: vec![], extra_enumeration_refs: vec![], env_fixes: Default::default(), additional_env_fixes: Default::default(), transport_settings_ref: "settings".into(), guest_path: wefton_isolation_backends::linux_exec::CODEX_GUEST_PATH.into() })))
    }
}
#[rustfmt::skip]
impl LinuxExecutablePort for Values {
    fn acquire_executable(&self, _: &BackendSpawnRequest, _: &dyn AdmittedLinuxProfile) -> Result<Box<dyn VerifiedLinuxExecutable>, PlatformError> {
        Ok(Box::new(Executable(LinuxExecutableValues { bubblewrap_host_executable: self.bwrap.clone().into(), runtime_guest_executable: "/opt/codex".into(), runtime_executable_identity: "exe".into(), installation_mounts: vec![] }, self.ca_bundle_exists, self.ca_bundle_probes.clone())))
    }
}
#[rustfmt::skip]
impl LinuxAuthorizationPort for Values {
    fn acquire_authorized_values(&self, _: &BackendSpawnRequest, _: &dyn AdmittedLinuxProfile, _: &dyn VerifiedLinuxExecutable) -> Result<Box<dyn AuthorizedLinuxValues>, PlatformError> {
        Ok(Box::new(Authorized(LinuxAuthorizedValues { host_cwd: self.host_cwd.clone().into(), runtime_cwd: "/work".into(), state_identity: "state".into(), mounts: vec![], credential: LinuxCredentialProjection { store_access_ref: "store".into(), destination: "/auth".into(), state_link: "/var/lib/wefton-state/auth.json".into(), link_target: "/auth/auth.json".into() }, launcher_environment: Default::default(), runtime_environment: Default::default() })))
    }
}
#[derive(Default)]
struct Stdio {
    short_refs: bool,
    process: Option<Arc<Process>>,
    held: Mutex<Vec<ChildHandle>>,
    released: AtomicUsize,
}
#[rustfmt::skip]
impl StdioRetentionPort for Stdio {
    fn preflight(&self, _: &BackendSpawnRequest) -> Result<(), PlatformError> { Ok(()) }
    fn retain(&self, _: &BackendSpawnRequest, child: ChildHandle) -> Result<RetainedStdio, StdioRetentionFailure> { if let Some(process) = &self.process { process.note("retain"); } let tree = child.tree.clone(); self.held.lock().unwrap().push(child); Ok(RetainedStdio { tree, stdio_refs: if self.short_refs { vec!["stdin".into()] } else { vec!["stdin".into(), "stdout".into(), "stderr".into()] } }) }
    fn take(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity, _: &[String]) -> Result<ChildHandle, PlatformError> { Ok(self.held.lock().unwrap().remove(0)) }
    fn release(&self, _: &BackendSpawnRequest, _: &ProcessTreeIdentity) -> Result<(), PlatformError> { self.released.fetch_add(1, Ordering::SeqCst); Ok(()) }
}
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Start,
    GateFailure,
    Refuse,
    Pending,
    ClosedAbsent,
    Adopt,
    WrongRef,
    WrongEpoch,
}

struct Process {
    mode: Mutex<Mode>,
    spawns: AtomicUsize,
    closes: AtomicUsize,
    command: Mutex<Option<ProcessSpawnRequest>>,
    events: Mutex<Vec<String>>,
    /// Override for the started child's tree scope; `None` keeps the
    /// shared fixture scope. Only the lock table sets it.
    scope: Mutex<Option<PlatformScope>>,
}
impl Default for Process {
    fn default() -> Self {
        Self {
            mode: Mutex::new(Mode::Start),
            spawns: AtomicUsize::new(0),
            closes: AtomicUsize::new(0),
            command: Mutex::new(None),
            events: Mutex::new(Vec::new()),
            scope: Mutex::new(None),
        }
    }
}
impl Process {
    fn with_mode(mode: Mode) -> Self {
        let process = Self::default();
        *process.mode.lock().unwrap() = mode;
        process
    }
    fn note(&self, what: &str) {
        let gate = self
            .command
            .lock()
            .unwrap()
            .as_ref()
            .map(gate_state)
            .unwrap_or("none");
        self.events
            .lock()
            .unwrap()
            .push(format!("{what}:gate={gate}"));
    }
    fn events(&self) -> Vec<String> {
        self.events.lock().unwrap().clone()
    }
    fn child(work_ref: &str, epoch: u64) -> ChildHandle {
        ChildHandle {
            tree: owned_tree(work_ref, epoch),
            stdin: Box::new(std::io::sink()),
            stdout: Box::new(std::io::empty()),
            stderr: Box::new(std::io::empty()),
        }
    }
}
fn gate_state(command: &ProcessSpawnRequest) -> &'static str {
    let fd = command
        .controls
        .inherited_fds
        .iter()
        .find(|fd| fd.purpose == ControlFdPurpose::BwrapBlockFd)
        .expect("a block fd is inherited");
    let Some(number) = wefton_process::process_group::controls::fd_number(&fd.source) else {
        return "gone";
    };
    let mut byte = 0u8;
    let n = unsafe {
        libc::recv(
            number as i32,
            (&mut byte as *mut u8).cast(),
            1,
            libc::MSG_PEEK | libc::MSG_DONTWAIT,
        )
    };
    match n {
        1 => "open",
        0 => "released",
        _ => "closed",
    }
}
#[rustfmt::skip]
impl ProcessPort for Process {
    fn wait_exit(&self, _: &ProcessTreeIdentity, _: &PlatformDeadline) -> Result<Option<ChildExit>, WeftonError> { unreachable!() }
    fn spawn_detached(&self, _: &ProcessSpawnRequest) -> Result<ProcessTreeIdentity, WeftonError> { unreachable!() }
    fn spawn(&self, _: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> { unreachable!("the launcher must use the scoped spawn") }
    fn spawn_owned_scoped(&self, command: &ProcessSpawnRequest, work: &WorkIdentity, work_ref: &str) -> SpawnOutcome {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        *self.command.lock().unwrap() = Some(command.clone());
        self.note("spawn");
        let fail = |message: &str| WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: message.into(), details: Default::default() };
        let mut outcome = match *self.mode.lock().unwrap() {
            Mode::Start => SpawnOutcome::Started(Self::child(work_ref, work.owner_epoch)),
            Mode::GateFailure => {
                let gate = command.controls.inherited_fds.iter().find(|fd| fd.purpose == ControlFdPurpose::BwrapBlockFd).expect("gate fd");
                wefton_process::process_group::controls::unregister(&gate.source);
                SpawnOutcome::Started(Self::child(work_ref, work.owner_epoch))
            }
            Mode::Refuse => SpawnOutcome::Refused(fail("refused")),
            Mode::Pending | Mode::ClosedAbsent | Mode::Adopt => SpawnOutcome::Uncertain { token: SpawnReconcileToken("token".into()), root_pid: None },
            Mode::WrongRef => SpawnOutcome::Started(Self::child("other", work.owner_epoch)),
            Mode::WrongEpoch => SpawnOutcome::Started(Self::child(work_ref, work.owner_epoch + 1)),
        };
        if let (SpawnOutcome::Started(child), Some(scope)) =
            (&mut outcome, self.scope.lock().unwrap().clone())
        {
            child.tree.scope = scope;
        }
        outcome
    }
    fn reconcile_uncertain(&self, _: &SpawnReconcileToken) -> Result<Reconciled, WeftonError> {
        Ok(match *self.mode.lock().unwrap() {
            Mode::ClosedAbsent => Reconciled::ClosedAbsent("gone".into()),
            Mode::Adopt => Reconciled::Adopted(Self::child("w", 1)),
            _ => Reconciled::StillPending,
        })
    }
    fn sample_activity(&self, _: &ProcessTreeIdentity) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> { unreachable!() }
    fn check_fresh_identity(&self, _: &TreeLivenessRequest) -> Result<TreeLivenessResult, WeftonError> { unreachable!() }
    fn close_tree(&self, r: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> { self.closes.fetch_add(1, Ordering::SeqCst); self.note("close"); Ok(TreeCloseResult { interface_revision: r.interface_revision.clone(), schema_version: 1, request_id: r.request_id.clone(), scope: r.scope.clone(), reason_code: r.reason_code.clone(), status: TreeCloseStatus::VerifiedDead, tree_id: r.tree.tree_id.clone(), verified_scopes: vec![r.tree.tree_id.clone()], unconfirmed_scopes: vec![], exit_code: None, signal: None, pending_operation_id: None }) }
    fn cancellation_requested(&self, _: &str) -> Result<bool, WeftonError> { Ok(false) }
}
#[rustfmt::skip]
fn granted(r: &BackendSpawnRequest) -> LeaseResult {
    LeaseResult { interface_revision: r.interface_revision.clone(), schema_version: 1, request_id: r.request_id.clone(), scope: r.scope.clone(), reason_code: r.reason_code.clone(), status: LeaseStatus::Granted, lease: Some(r.lease.clone()), owner_ref: None, operation_ref: None }
}
fn backend(
    request: &BackendSpawnRequest,
    admitted: bool,
    evidence: bool,
) -> (BubblewrapBackend, Arc<Process>, Arc<Stdio>) {
    backend_in(request, admitted, evidence, Mode::Start)
}
fn backend_in(
    request: &BackendSpawnRequest,
    admitted: bool,
    evidence: bool,
    mode: Mode,
) -> (BubblewrapBackend, Arc<Process>, Arc<Stdio>) {
    let process = Arc::new(Process::with_mode(mode));
    let stdio = Arc::new(Stdio {
        process: Some(process.clone()),
        ..Stdio::default()
    });
    let values = Arc::new(Values::fake());
    let admissions = if admitted {
        admissions(request)
    } else {
        Default::default()
    };
    let backend = with_launch_inputs(
        process.clone(),
        LinuxLaunchInputs {
            admissions,
            profiles: values.clone(),
            executables: values.clone(),
            authorization: values,
            stdio: stdio.clone(),
        },
        evidence.then(|| granted(request)),
    );
    // Every launch names its limits: the harness carries the same fixed
    // scope budget the individually-fixed call sites pin.
    let backend = backend.with_scope_limits(
        wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
    );
    (backend.with_work_ref("w"), process, stdio)
}

/// The host-socket covers (`--ro-bind /dev/null <target>`) removed from
/// both sides of the spawn-vs-direct comparison: sockets come and go
/// between the launch and the second look. The owned socket of
/// `stable_listener` is compared separately, so a side that leaks it
/// into the sandbox still fails.
fn without_socket_covers(args: &[String]) -> Vec<String> {
    let mut kept = Vec::new();
    let mut at = 0;
    while at < args.len() {
        if args[at] == "--ro-bind" && args.get(at + 1).is_some_and(|from| from == "/dev/null") {
            at += 3;
        } else {
            kept.push(args[at].clone());
            at += 1;
        }
    }
    kept
}

/// A listening socket this test owns and holds open, outside every
/// sealed root and outside the test temp dir: both planning calls run
/// while it exists. Sealed roots are skipped by the cover scan, and
/// anything below the temp dir hides behind the data mask.
struct StableSocket {
    dir: std::path::PathBuf,
    _listener: std::os::unix::net::UnixListener,
    /// The guest path the plan would use for the socket: `/host` plus
    /// the canonical socket path without its leading slash. Under the
    /// shown-only view it must appear in neither plan.
    cover_target: String,
}

impl Drop for StableSocket {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn stable_listener() -> StableSocket {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let sealed = ["/dev", "/proc", "/run", "/sys", "/tmp"];
    let temp = std::env::temp_dir()
        .canonicalize()
        .unwrap_or_else(|_| std::env::temp_dir());
    let mut parents = vec![
        std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")),
        std::path::PathBuf::from("/var/tmp"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        parents.push(std::path::PathBuf::from(home).join(".cache"));
    }
    let mut tried = Vec::new();
    for parent in parents {
        let real = parent.canonicalize().unwrap_or(parent.clone());
        if sealed.iter().any(|root| real.starts_with(root))
            || real == temp
            || real.starts_with(&temp)
        {
            tried.push(format!(
                "{} (sealed or below the temp dir)",
                parent.display()
            ));
            continue;
        }
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = real.join(format!("r7-stable-{}-{id}", std::process::id()));
        if std::fs::create_dir_all(&dir).is_err() {
            tried.push(format!("{} (not writable)", dir.display()));
            continue;
        }
        let socket = dir.join("s.sock");
        if socket.as_os_str().len() > 100 {
            tried.push(format!("{} (socket path too long)", socket.display()));
            let _ = std::fs::remove_dir_all(&dir);
            continue;
        }
        match std::os::unix::net::UnixListener::bind(&socket) {
            Ok(listener) => {
                let canonical = socket.canonicalize().unwrap_or(socket.clone());
                let cover_target = format!(
                    "/host/{}",
                    canonical.to_string_lossy().trim_start_matches('/')
                );
                return StableSocket {
                    dir,
                    _listener: listener,
                    cover_target,
                };
            }
            Err(error) => {
                tried.push(format!("{} ({error})", socket.display()));
                let _ = std::fs::remove_dir_all(&dir);
            }
        }
    }
    panic!(
        "no writable dir outside the sealed roots and the temp dir for the owned socket: {}",
        tried.join("; ")
    );
}

#[test]
fn r7_spawn_with_all_inputs_calls_launch() {
    use wefton_isolation_backends::bwrap_launch::{Scope, ScopeLimits};

    let limits = ScopeLimits::from_policy("768m", 91, 1.25).unwrap();
    let scope_ready = Scope::detect(limits.clone(), std::time::Duration::from_secs(2));
    let request = spawn_request(vec!["root".into()]);
    let (backend, process, stdio) = backend(&request, true, true);
    let backend = backend
        .with_scope_limits(limits)
        .with_host_masks(Arc::new(|_| {
            Ok(vec![
                wefton_isolation_backends::linux_bubblewrap::HostMask {
                    path: "/etc".into(),
                    directory: true,
                    from: None,
                },
            ])
        }));
    if let Err(error) = &scope_ready
        && error.to_string().contains("sandbox_user_scope_unavailable")
    {
        let BackendLaunchResult::Refused(refused) = backend.spawn(&request) else {
            panic!("a launch without a scope must refuse");
        };
        assert_eq!(refused.reason_code, "sandbox_user_scope_unavailable");
        assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
        return;
    }
    scope_ready.expect("scope detection works on this host");
    // Held open across both planning calls below: unlike the host's own
    // sockets it cannot come or go between them.
    let stable = stable_listener();
    let BackendLaunchResult::Started(started) = backend.spawn(&request) else {
        panic!("expected a started tree");
    };
    assert_eq!(process.spawns.load(Ordering::SeqCst), 1);
    assert_eq!(started.tree, tree());
    assert_eq!(started.stdio_refs, ["stdin", "stdout", "stderr"]);
    assert_eq!(stdio.held.lock().unwrap().len(), 1);
    let command = process.command.lock().unwrap().clone().unwrap();
    assert_eq!(
        command.command, "/usr/bin/systemd-run",
        "detected scope must wrap the installed launch"
    );
    let start = command
        .argv
        .iter()
        .position(|arg| arg == "/bin/bwrap")
        .unwrap();
    let prefix = &command.argv[..start];
    assert!(prefix.starts_with(&["--user".into(), "--scope".into()]));
    for property in [
        "--property=MemoryMax=805306368",
        "--property=TasksMax=91",
        "--property=CPUQuota=125.00%",
    ] {
        assert!(prefix.iter().any(|arg| arg == property), "{prefix:?}");
    }
    let bwrap_argv = &command.argv[start + 1..];
    // The policy is `none`: the mounts of an isolated-network sandbox.
    let red_list = [wefton_contracts::isolation_plan::MountPlanEntry {
        source: String::new(),
        target: "/host/etc".into(),
        access: wefton_contracts::isolation_plan::MountAccess::MaskDirectory,
        alias: None,
    }];
    let reviewed = wefton_isolation_backends::bwrap_launch::scoped_mounts_with_network(
        Path::new("/host"),
        Some(wefton_isolation_backends::bwrap_launch::HostView::new(
            &red_list,
            None,
            &std::env::temp_dir(),
        )),
        &std::env::current_exe().unwrap(),
        true,
        &[],
        Path::new("/work"),
        None,
        true,
    )
    .unwrap();
    // The seal runs first: the new session and the lent filter lead the
    // bubblewrap arguments, and the reviewed mounts follow them.
    let seal = bwrap_argv
        .iter()
        .position(|arg| arg == "--seccomp")
        .expect("the seal lends the filter");
    assert!(seal >= 1 && bwrap_argv[seal - 1] == "--new-session");
    // The recorded launch leads with the seal (see above), so the
    // reviewed mounts follow it. Host-socket covers are removed from
    // both sides first: sockets come and go between the launch and
    // this second look.
    assert!(
        without_socket_covers(&bwrap_argv[seal + 2..])
            .starts_with(&without_socket_covers(&reviewed))
    );
    // The view shows only the project and what was opened: a host socket
    // outside the view is absent from both plans, never covered. The
    // pinned stable socket exists on the host across both planning
    // calls, so a side that leaked it into the sandbox fails here.
    let control_target = stable.cover_target.clone();
    for (side, argv) in [("spawn", bwrap_argv), ("direct", reviewed.as_slice())] {
        assert!(
            !argv.iter().any(|word| word == &control_target),
            "{side} planning leaks the pinned stable socket into the sandbox: {argv:?}"
        );
    }
    assert!(command.controls.cgroup.is_none());
    let child = backend
        .take_stdio(&request, &started.tree, &started.stdio_refs)
        .unwrap();
    assert_eq!(child.tree, started.tree);
    RetainedBackend::stop(&backend, &request, &started.tree).unwrap();
    assert_eq!(process.closes.load(Ordering::SeqCst), 1);
}

#[test]
fn r7_install_busy_refuses_spawn_and_starts_after() {
    use std::time::{Duration, Instant};
    use wefton_isolation_backends::bwrap_launch::{Scope, ScopeLimits};

    // A lock byte no other test touches: the data folder is the shared
    // temp dir (the fake tree's scope pins it), the install is unique.
    let data = std::path::PathBuf::from(real_data_dir());
    let mut request = spawn_request(vec!["root".into()]);
    let install = format!("install-r7-busy-{}", std::process::id());
    request.version.install_id = install.clone();
    request.lease.install_id = install.clone();
    request.policy.install_identity = install.clone();
    let key = wefton_host_state::run_locks::run_key(&request.runtime_id, &install);

    let limits = ScopeLimits::from_policy("768m", 91, 1.25).unwrap();
    let scope_ready = Scope::detect(limits.clone(), Duration::from_secs(2));
    let (backend, process, _stdio) = backend(&request, true, true);
    let backend = backend
        .with_scope_limits(limits)
        .with_host_masks(Arc::new(|_| {
            Ok(vec![
                wefton_isolation_backends::linux_bubblewrap::HostMask {
                    path: "/etc".into(),
                    directory: true,
                    from: None,
                },
            ])
        }));

    // A switch in flight holds the install exclusive: the start waits out
    // the lock, then is busy, without ever spawning.
    let held = wefton_host_state::run_locks::take_exclusive(&data, &key).unwrap();
    let start = Instant::now();
    let BackendLaunchResult::Refused(refused) = backend.spawn(&request) else {
        panic!("a start during a switch is busy");
    };
    assert_eq!(refused.reason_code, "install_busy");
    assert!(
        start.elapsed() >= Duration::from_secs(2),
        "the start waits out the lock"
    );
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
    drop(held);

    // The switch ends: the start goes through.
    if let Err(error) = &scope_ready
        && error.to_string().contains("sandbox_user_scope_unavailable")
    {
        let BackendLaunchResult::Refused(refused) = backend.spawn(&request) else {
            panic!("a launch without a scope must refuse");
        };
        assert_eq!(refused.reason_code, "sandbox_user_scope_unavailable");
        return;
    }
    scope_ready.expect("scope detection works on this host");
    match backend.spawn(&request) {
        BackendLaunchResult::Started(_) => {}
        other => panic!("the start goes through after the switch: {other:?}"),
    }
    let command = process.command.lock().unwrap().clone().unwrap();
    assert!(
        !command.argv.iter().any(|arg| arg == "--sync-fd"),
        "no lock descriptor goes to the sandbox: {:?}",
        command.argv
    );
    assert!(
        !command
            .controls
            .inherited_fds
            .iter()
            .any(|fd| fd.purpose == ControlFdPurpose::MountSource),
        "no lock descriptor is inherited: {:?}",
        command.controls.inherited_fds
    );
    // The host holds the shared lock while the tree lives: exclusive is
    // busy until the tree ends.
    assert!(matches!(
        wefton_host_state::run_locks::take_exclusive(&data, &key),
        Err(wefton_host_state::run_locks::TakeError::Busy)
    ));
    drop(backend);
    // The tree ends: free at once, without a wait or a sweep.
    let start = Instant::now();
    while wefton_host_state::run_locks::take_exclusive(&data, &key).is_err() {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "the tree ends: free at once"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn r7_spawn_missing_inputs_refused() {
    let request = spawn_request(vec!["root".into()]);
    let (unadmitted, process, _) = backend(&request, false, true);
    let BackendLaunchResult::Refused(err) = unadmitted.spawn(&request) else {
        panic!("expected refusal");
    };
    assert_eq!(err.reason_code, "linux_launch_input_unavailable");
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
    assert!(RetainedBackend::stop(&unadmitted, &request, &tree()).is_err());
    let bare = BubblewrapBackend::new(Arc::new(Process::default()));
    let BackendLaunchResult::Refused(err) = bare.spawn(&request) else {
        panic!("expected refusal");
    };
    assert_eq!(err.class, PlatformErrorClass::Unsupported);
    let empty = spawn_request(Vec::new());
    let BackendLaunchResult::Refused(err) = bare.spawn(&empty) else {
        panic!("expected refusal");
    };
    assert_eq!(err.class, PlatformErrorClass::PolicyDenied);
}

#[test]
fn r7_lease_released_on_end() {
    let request = spawn_request(vec!["root".into()]);
    let (backend, process, stdio) = backend(&request, true, true);
    let released = Arc::new(Mutex::new(Vec::new()));
    let seen = released.clone();
    let backend = backend.with_run_use_lease_release(Arc::new(move |lease, tree, close| {
        assert_eq!(close.tree_id, tree.tree_id);
        seen.lock().unwrap().push(lease.lease_id.clone());
        Ok(true)
    }));
    let BackendLaunchResult::Started(started) = backend.spawn(&request) else {
        panic!("expected a started tree");
    };
    assert!(released.lock().unwrap().is_empty());
    RetainedBackend::stop(&backend, &request, &started.tree).unwrap();
    assert!(released.lock().unwrap().is_empty());
    RetainedBackend::close(&backend, &request, &started.tree).unwrap();
    assert_eq!(
        released.lock().unwrap().as_slice(),
        std::slice::from_ref(&request.lease.lease_id)
    );
    assert_eq!(process.closes.load(Ordering::SeqCst), 1);
    assert_eq!(stdio.released.load(Ordering::SeqCst), 1);
    assert!(RetainedBackend::close(&backend, &request, &started.tree).is_err());
    assert_eq!(released.lock().unwrap().len(), 1);
}

#[test]
fn r7_unbound_lease_release_keeps_the_tree_owned() {
    let request = spawn_request(vec!["root".into()]);
    let (backend, _, _) = backend(&request, true, true);
    let BackendLaunchResult::Started(started) = backend.spawn(&request) else {
        panic!("expected a started tree");
    };
    assert!(RetainedBackend::close(&backend, &request, &started.tree).is_err());
    assert!(RetainedBackend::stop(&backend, &request, &started.tree).is_ok());
}

fn gate_now(process: &Process) -> &'static str {
    gate_state(
        process
            .command
            .lock()
            .unwrap()
            .as_ref()
            .expect("a spawn was attempted"),
    )
}

#[test]
fn r7_tree_is_registered_before_the_runtime_is_released() {
    let request = spawn_request(vec!["root".into()]);
    let (backend, process, _) = backend(&request, true, true);
    let BackendLaunchResult::Started(started) = backend.spawn(&request) else {
        panic!("expected a started tree");
    };
    assert_eq!(
        process.events(),
        ["spawn:gate=closed", "retain:gate=closed"]
    );
    assert_eq!(gate_now(&process), "open");
    assert_eq!(started.tree.work_identity_ref, "w");
    assert_eq!(started.tree.owner_epoch, request.work.owner_epoch);
    assert_eq!(
        started.tree.assignment_status,
        AssignmentStatus::NotApplicable
    );
}

#[test]
fn r7_refused_spawn_never_releases_the_runtime() {
    let request = spawn_request(vec!["root".into()]);
    let (backend, process, stdio) = backend_in(&request, true, true, Mode::Refuse);
    assert!(matches!(
        backend.spawn(&request),
        BackendLaunchResult::Refused(_)
    ));
    assert_eq!(process.events(), ["spawn:gate=closed"]);
    assert_eq!(process.closes.load(Ordering::SeqCst), 0);
    assert!(stdio.held.lock().unwrap().is_empty());
}

#[test]
fn r7_uncertain_spawn_keeps_the_runtime_held() {
    let request = spawn_request(vec!["root".into()]);
    let (backend, process, _) = backend_in(&request, true, true, Mode::Pending);
    assert!(matches!(
        backend.spawn(&request),
        BackendLaunchResult::Pending(_)
    ));
    assert_eq!(gate_now(&process), "closed");
    assert_eq!(process.events(), ["spawn:gate=closed"]);
    assert_eq!(process.closes.load(Ordering::SeqCst), 0);
    let (absent, process, _) = backend_in(&request, true, true, Mode::ClosedAbsent);
    assert!(matches!(
        absent.spawn(&request),
        BackendLaunchResult::Refused(_)
    ));
    assert_eq!(process.events(), ["spawn:gate=closed"]);
    let (adopted, process, _) = backend_in(&request, true, true, Mode::Adopt);
    assert!(matches!(
        adopted.spawn(&request),
        BackendLaunchResult::Started(_)
    ));
    assert_eq!(
        process.events(),
        ["spawn:gate=closed", "retain:gate=closed"]
    );
    assert_eq!(gate_now(&process), "open");
}

#[test]
fn r7_tree_with_the_wrong_stamp_is_closed_before_the_gate_drops() {
    let request = spawn_request(vec!["root".into()]);
    for mode in [Mode::WrongRef, Mode::WrongEpoch] {
        let (backend, process, stdio) = backend_in(&request, true, true, mode);
        assert!(matches!(
            backend.spawn(&request),
            BackendLaunchResult::Refused(_)
        ));
        assert_eq!(process.events(), ["spawn:gate=closed", "close:gate=closed"]);
        assert!(stdio.held.lock().unwrap().is_empty());
    }
}

#[test]
fn r7_failure_after_retention_closes_the_tree_before_the_gate_drops() {
    let request = spawn_request(vec!["root".into()]);
    let (backend, process, stdio) = short_refs_backend(&request);
    assert!(matches!(
        backend.spawn(&request),
        BackendLaunchResult::Refused(_)
    ));
    assert_eq!(
        process.events(),
        [
            "spawn:gate=closed",
            "retain:gate=closed",
            "close:gate=closed"
        ]
    );
    assert_eq!(stdio.released.load(Ordering::SeqCst), 1);
}

#[test]
fn r7_gate_open_failure_refuses_and_cleans_up_started_tree() {
    let request = spawn_request(vec!["root".into()]);
    let (backend, process, stdio) = backend_in(&request, true, true, Mode::GateFailure);
    let backend = backend.with_run_use_lease_release(Arc::new(|_, _, _| Ok(true)));
    let BackendLaunchResult::Refused(failure) = backend.spawn(&request) else {
        panic!("gate-open failure must refuse the launch");
    };
    assert_eq!(failure.reason_code, "linux_launch_gate_open_failed");
    assert_eq!(process.spawns.load(Ordering::SeqCst), 1);
    assert_eq!(process.closes.load(Ordering::SeqCst), 1);
    assert_eq!(stdio.released.load(Ordering::SeqCst), 1);
    assert_eq!(
        process.events(),
        ["spawn:gate=closed", "retain:gate=gone", "close:gate=gone"]
    );
}

#[test]
fn r7_full_network_requires_ca_bundle_but_isolated_does_not_probe_it() {
    let mut request = spawn_request(vec!["root".into()]);
    request.policy.network.mode = NetworkMode::Full;
    let mut full_admissions = admissions(&request);
    full_admissions.network.as_mut().unwrap().control = LinuxNetworkControl::Full;
    let process = Arc::new(Process::default());
    let stdio = Arc::new(Stdio::default());
    let mut values = Values::fake();
    values.ca_bundle_exists = false;
    let probes = values.ca_bundle_probes.clone();
    let values = Arc::new(values);
    let backend = with_launch_inputs(
        process.clone(),
        LinuxLaunchInputs {
            admissions: full_admissions,
            profiles: values.clone(),
            executables: values.clone(),
            authorization: values,
            stdio,
        },
        Some(granted(&request)),
    )
    .with_scope_limits(
        wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
    )
    .with_work_ref("w");
    let BackendLaunchResult::Refused(failure) = backend.spawn(&request) else {
        panic!("missing CA bundle must refuse full-network launch");
    };
    assert_eq!(failure.class, PlatformErrorClass::MissingComponent);
    assert_eq!(failure.reason_code, "network_ca_bundle_missing");
    assert_eq!(process.spawns.load(Ordering::SeqCst), 0);
    assert_eq!(probes.load(Ordering::SeqCst), 1);

    request.policy.network.mode = NetworkMode::None;
    let process = Arc::new(Process::default());
    let mut values = Values::fake();
    values.ca_bundle_exists = false;
    let probes = values.ca_bundle_probes.clone();
    let values = Arc::new(values);
    let backend = with_launch_inputs(
        process.clone(),
        LinuxLaunchInputs {
            admissions: admissions(&request),
            profiles: values.clone(),
            executables: values.clone(),
            authorization: values,
            stdio: Arc::new(Stdio::default()),
        },
        Some(granted(&request)),
    )
    .with_scope_limits(
        wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0).unwrap(),
    )
    .with_work_ref("w");
    let BackendLaunchResult::Started(_) = backend.spawn(&request) else {
        panic!("isolated launch must not require the host CA bundle");
    };
    assert_eq!(process.spawns.load(Ordering::SeqCst), 1);
    assert_eq!(probes.load(Ordering::SeqCst), 0);
}

fn short_refs_backend(
    request: &BackendSpawnRequest,
) -> (BubblewrapBackend, Arc<Process>, Arc<Stdio>) {
    let process = Arc::new(Process::default());
    let stdio = Arc::new(Stdio {
        short_refs: true,
        process: Some(process.clone()),
        ..Stdio::default()
    });
    let values = Arc::new(Values::fake());
    let backend = with_launch_inputs(
        process.clone(),
        LinuxLaunchInputs {
            admissions: admissions(request),
            profiles: values.clone(),
            executables: values.clone(),
            authorization: values,
            stdio: stdio.clone(),
        },
        Some(granted(request)),
    );
    (
        backend
            .with_scope_limits(
                wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0)
                    .unwrap(),
            )
            .with_work_ref("w"),
        process,
        stdio,
    )
}

use std::path::{Path, PathBuf};

const FAKE_BWRAP: &str = "#!/bin/bash\necho $$ > \"$0.pid\"\nn=\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = \"--block-fd\" ]; then n=$2; fi\n  shift\ndone\nread -r -N1 -u \"$n\" x || exit 7\n: > \"$0.ran\"\nread -r -t 30 -u \"$n\" y\n";

struct Probe {
    inner: wefton_process::linux_stdio::NativeStdioRetention,
    marker: PathBuf,
    short: bool,
    ran_at_retain: std::sync::atomic::AtomicBool,
}
#[rustfmt::skip]
impl StdioRetentionPort for Probe {
    fn preflight(&self, r: &BackendSpawnRequest) -> Result<(), PlatformError> { self.inner.preflight(r) }
    fn retain(&self, r: &BackendSpawnRequest, child: ChildHandle) -> Result<RetainedStdio, StdioRetentionFailure> {
        std::thread::sleep(std::time::Duration::from_millis(400));
        self.ran_at_retain.store(self.marker.exists(), Ordering::SeqCst);
        let mut retained = self.inner.retain(r, child)?;
        if self.short { retained.stdio_refs.truncate(1); }
        Ok(retained)
    }
    fn take(&self, r: &BackendSpawnRequest, t: &ProcessTreeIdentity, refs: &[String]) -> Result<ChildHandle, PlatformError> { self.inner.take(r, t, refs) }
    fn release(&self, r: &BackendSpawnRequest, t: &ProcessTreeIdentity) -> Result<(), PlatformError> { self.inner.release(r, t) }
}

struct Native {
    dir: PathBuf,
    backend: BubblewrapBackend,
    probe: Arc<Probe>,
    released: Arc<Mutex<Vec<String>>>,
    cancel_ref: String,
}
impl Native {
    fn new(request: &mut BackendSpawnRequest, name: &str, short: bool) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let dir =
            PathBuf::from(real_data_dir()).join(format!("r7-native-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("work")).unwrap();
        // The sampler writes usage files under the data dir, so point it at
        // this fixture's own Drop-cleaned dir instead of the shared temp root.
        std::fs::create_dir_all(dir.join("data")).unwrap();
        let data = dir.join("data").to_string_lossy().into_owned();
        request.scope.data_dir_identity = data.clone();
        request.work.scope.data_dir_identity = data.clone();
        request.version.scope.data_dir_identity = data.clone();
        request.lease.scope.data_dir_identity = data.clone();
        request.policy.scope.data_dir_identity = data;
        let script = dir.join("bwrap");
        std::fs::write(&script, FAKE_BWRAP).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let probe = Arc::new(Probe {
            inner: Default::default(),
            marker: dir.join("bwrap.ran"),
            short,
            ran_at_retain: Default::default(),
        });
        let values = Arc::new(Values {
            bwrap: script.to_string_lossy().into_owned(),
            host_cwd: dir.join("work").to_string_lossy().into_owned(),
            ca_bundle_exists: true,
            ca_bundle_probes: Default::default(),
        });
        let released = Arc::new(Mutex::new(Vec::new()));
        let seen = released.clone();
        let (supervisor, signal) = wefton_process::tree_supervision::native_tree_supervisor(false)
            .for_cancellation_run()
            .unwrap();
        let backend = with_launch_inputs(
            Arc::new(supervisor),
            LinuxLaunchInputs {
                admissions: admissions(request),
                profiles: values.clone(),
                executables: values.clone(),
                authorization: values,
                stdio: probe.clone(),
            },
            Some(granted(request)),
        )
        .with_scope_limits(
            wefton_isolation_backends::bwrap_launch::ScopeLimits::from_policy("6g", 256, 2.0)
                .unwrap(),
        )
        .with_work_ref("w")
        .with_run_use_lease_release(Arc::new(move |lease, tree, close| {
            assert_eq!(close.tree_id, tree.tree_id);
            assert_eq!(tree.launch_version_ref, lease.version_identity_ref);
            seen.lock().unwrap().push(lease.lease_id.clone());
            Ok(true)
        }));
        Self {
            dir,
            backend,
            probe,
            released,
            cancel_ref: signal.reference().to_string(),
        }
    }
    fn marker(&self) -> &Path {
        &self.probe.marker
    }
    fn pid(&self) -> Option<u32> {
        std::fs::read_to_string(self.dir.join("bwrap.pid"))
            .ok()?
            .trim()
            .parse()
            .ok()
    }
}
impl Drop for Native {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..100 {
        if done() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("timed out waiting for {what}");
}

#[test]
fn r7_native_supervisor_registers_the_tree_then_releases_the_runtime() {
    let mut request = spawn_request(vec!["root".into()]);
    let native = Native::new(&mut request, "ok", false);
    request.cancel_ref = native.cancel_ref.clone();
    let started = match native.backend.spawn(&request) {
        BackendLaunchResult::Started(started) => started,
        BackendLaunchResult::Refused(err) => {
            panic!("the real supervisor must start the scoped tree: {err:?}")
        }
        _ => panic!("the real supervisor left the launch pending"),
    };
    assert!(
        !native.probe.ran_at_retain.load(Ordering::SeqCst),
        "the runtime ran before the tree was owned"
    );
    eventually("the runtime to run", || native.marker().exists());
    assert_eq!(started.tree.work_identity_ref, "w");
    assert_eq!(started.tree.owner_epoch, request.work.owner_epoch);
    assert_eq!(
        started.tree.assignment_status,
        AssignmentStatus::NotApplicable
    );
    assert_eq!(
        started.tree.supervision_mechanism,
        SupervisionMechanism::ProcessGroup
    );
    let pid = native.pid().expect("the stand-in recorded its pid");
    assert!(Path::new(&format!("/proc/{pid}")).exists());
    RetainedBackend::stop(&native.backend, &request, &started.tree).unwrap();
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
    assert!(native.released.lock().unwrap().is_empty());
    RetainedBackend::close(&native.backend, &request, &started.tree).unwrap();
    assert_eq!(
        native.released.lock().unwrap().as_slice(),
        std::slice::from_ref(&request.lease.lease_id)
    );
}

#[test]
fn foreground_work_spawns_the_app_server_through_the_retained_backend() {
    let mut request = spawn_request(vec!["root".into()]);
    request.work.mode = "foreground".into();
    let native = Native::new(&mut request, "foreground-app-server", false);
    request.cancel_ref = native.cancel_ref.clone();

    let mut changed = request.clone();
    changed.mode = "exec".into();
    let BackendLaunchResult::Refused(error) = native.backend.spawn(&changed) else {
        panic!("runtime mode must match the installed version");
    };
    assert_eq!(error.reason_code, "linux_launch_binding_changed");
    for (key, value) in [
        ("field", "mode"),
        ("expected", "app-server"),
        ("actual", "exec"),
    ] {
        assert_eq!(error.message_args[key], JsonValue::String(value.into()));
    }
    assert!(native.pid().is_none());

    let BackendLaunchResult::Started(started) = native.backend.spawn(&request) else {
        panic!("foreground work must be able to start the app-server");
    };
    eventually("the runtime to run", || native.marker().exists());
    assert_eq!(started.stdio_refs.len(), 3);
    RetainedBackend::close(&native.backend, &request, &started.tree).unwrap();
    assert_eq!(
        native.released.lock().unwrap().as_slice(),
        std::slice::from_ref(&request.lease.lease_id)
    );
}

#[test]
fn r7_native_supervisor_failed_launch_never_runs_the_runtime() {
    let mut request = spawn_request(vec!["root".into()]);
    let native = Native::new(&mut request, "short", true);
    request.cancel_ref = native.cancel_ref.clone();
    let result = native.backend.spawn(&request);
    let BackendLaunchResult::Refused(err) = result else {
        panic!("a launch with unconfirmed streams is refused")
    };
    assert_eq!(err.reason_code, "linux_launch_input_unconfirmed");
    std::thread::sleep(std::time::Duration::from_millis(600));
    assert!(
        !native.marker().exists(),
        "the runtime ran although the launch was refused"
    );
    if let Some(pid) = native.pid() {
        eventually("the held tree to die", || {
            !Path::new(&format!("/proc/{pid}")).exists()
        });
    }
}

#[test]
fn r7_native_retention_accepts_only_a_supervised_tree() {
    let request = spawn_request(vec!["root".into()]);
    let retention = wefton_process::linux_stdio::NativeStdioRetention::default();
    let child = |tree: ProcessTreeIdentity| ChildHandle {
        tree,
        stdin: Box::new(std::io::sink()),
        stdout: Box::new(std::io::empty()),
        stderr: Box::new(std::io::empty()),
    };
    for status in [AssignmentStatus::Unverified, AssignmentStatus::Failed] {
        let mut tree = owned_tree("w", 1);
        tree.assignment_status = status;
        assert!(retention.retain(&request, child(tree)).is_err());
    }
    let mut tree = owned_tree("w", 1);
    tree.supervision_mechanism = SupervisionMechanism::PlatformNative;
    assert!(
        retention.retain(&request, child(tree)).is_err(),
        "NotApplicable is only the process-group tree"
    );
    assert!(
        retention
            .retain(&request, child(owned_tree("w", 1)))
            .is_ok()
    );
}

/// Every turn-shaped start holds its install's shared lock: the twin of
/// the wefton table over the backend spawn entries (worker, reviewer,
/// pi). Each arm first spawns free through the fakes, proving the
/// fixture reaches a start, then holds the install exclusive and spawns
/// again: the spawn must refuse with `install_busy` and start nothing.
/// A host without a scope cannot reach the lock and skips the arm. The
/// pi arm varies the runtime leg of the lock key; the pi argv branch is
/// pinned by `lnx_d48_pi_plans`, not here.
#[test]
fn r7_every_turn_entry_refuses_while_its_install_is_held_exclusive() {
    for role in ["worker", "reviewer", "pi"] {
        let scratch = wefton_testkit::TempDir::new(&format!("r7-lock-{role}"));
        let data: &std::path::Path = scratch.as_ref();
        let mut request = spawn_request(vec!["root".into()]);
        // The request self-binds: every sub-scope carries the same dir.
        let bound = data.to_string_lossy().into_owned();
        request.scope.data_dir_identity = bound.clone();
        request.work.scope.data_dir_identity = bound.clone();
        request.version.scope.data_dir_identity = bound.clone();
        request.lease.scope.data_dir_identity = bound.clone();
        request.policy.scope.data_dir_identity = bound;
        let runtime = if role == "pi" {
            "pi.pi"
        } else {
            "openai.codex"
        };
        request.runtime_id = runtime.into();
        request.work.runtime_id = runtime.into();
        request.version.runtime_id = runtime.into();
        request.lease.runtime_id = runtime.into();
        if role == "reviewer" {
            request.policy.role = "reviewer".into();
            request.policy.work_access = "ro".into();
        }
        let install = request.version.install_id.clone();
        // Free first, so the arm cannot pass on a broken fixture.
        let (free_backend, free_process, _) = backend(&request, true, true);
        free_process
            .scope
            .lock()
            .unwrap()
            .replace(request.scope.clone());
        match free_backend.spawn(&request) {
            BackendLaunchResult::Started(_) => {}
            BackendLaunchResult::Refused(refused)
                if refused.reason_code == "sandbox_user_scope_unavailable" =>
            {
                eprintln!("SKIP {role}: no scope on this host");
                continue;
            }
            BackendLaunchResult::Refused(refused) => {
                panic!("{role} refuses free: {}", refused.reason_code)
            }
            _ => panic!("{role} free spawn is not a start"),
        }
        assert_eq!(free_process.spawns.load(Ordering::SeqCst), 1, "{role} free");
        // The free tree holds its install while it lives: end it first.
        drop(free_backend);
        let _held = wefton_host_state::run_locks::take_exclusive(
            data,
            &wefton_host_state::run_locks::run_key(runtime, &install),
        )
        .unwrap();
        let (backend, process, _) = backend(&request, true, true);
        match backend.spawn(&request) {
            BackendLaunchResult::Refused(refused) if refused.reason_code == "install_busy" => {}
            BackendLaunchResult::Refused(refused)
                if refused.reason_code == "sandbox_user_scope_unavailable" =>
            {
                eprintln!("SKIP {role}: the scope refuses before the lock here");
            }
            BackendLaunchResult::Refused(refused) => {
                panic!("{role} refuses with {}", refused.reason_code)
            }
            BackendLaunchResult::Started(_) => {
                panic!("{role} started its program past the shared lock")
            }
            _ => panic!("{role} held spawn is not a refusal"),
        }
        assert_eq!(process.spawns.load(Ordering::SeqCst), 0, "{role} held");
    }
}
