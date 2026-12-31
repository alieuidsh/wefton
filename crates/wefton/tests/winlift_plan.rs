use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use wefton_contracts::platform_policy_records::{
    EffectivePolicy, InstallationLease, IntegrityEvidence, LaunchVersionIdentity, LeasePurpose,
    NetworkMode, NetworkPolicy, PublishedVerificationEvidence,
};
#[cfg(target_os = "windows")]
use wefton_contracts::platform_records::{BackendLaunchResult, PlatformErrorClass};
use wefton_contracts::platform_records::{
    BackendSpawnRequest, ClockEvidence, PlatformDeadline, PlatformScope,
};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseRequest, TreeCloseResult,
    TreeLivenessRequest, TreeLivenessResult, WorkIdentity,
};
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_isolation_backends::win_mxc_plan as plan;
use wefton_transports::windows_login::{
    DirIdentity, WindowsApproval, WindowsLaunch, WindowsLogin, WindowsLoginError, WindowsLoginHost,
    WindowsLoginKind,
};

static NEXT: AtomicU32 = AtomicU32::new(0);

#[path = "winlift_plan/env_login_and_review.rs"]
mod env_login_and_review;
#[cfg(all(windows, feature = "test-runtime"))]
#[path = "winlift_plan/full.rs"]
mod full;
#[path = "winlift_plan/native_launch_checks.rs"]
mod native_launch_checks;
#[path = "winlift_plan/plan_checks.rs"]
mod plan_checks;

fn unique(tag: &str) -> String {
    let id = NEXT.fetch_add(1, Ordering::SeqCst);
    format!("winlift-plan-{tag}-{}-{id}", std::process::id())
}

fn reason_of(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason.clone(),
        _ => String::new(),
    }
}

fn scope() -> PlatformScope {
    PlatformScope {
        os: "windows".to_string(),
        user_identity: "user-fixture".to_string(),
        data_dir_identity: "data-fixture".to_string(),
        project_id: None,
    }
}

fn work_identity() -> WorkIdentity {
    let scope = scope();
    WorkIdentity {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-plan-1".to_string(),
        scope: scope.clone(),
        reason_code: "reason-plan-1".to_string(),
        project_id: "project-fixture".to_string(),
        agent_id: "agent-fixture".to_string(),
        run_id: "run-fixture".to_string(),
        session_id: "session-fixture".to_string(),
        turn_id: None,
        attempt_id: "attempt-plan-1".to_string(),
        request_message_ids: Vec::new(),
        task_ids: Vec::new(),
        runtime_id: "openai.codex".to_string(),
        mode: "app-server".to_string(),
        context_identity_ref: "context-fixture".to_string(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    }
}

fn verified_evidence() -> IntegrityEvidence {
    IntegrityEvidence::PublishedVerified(PublishedVerificationEvidence {
        algorithm: "ed25519-fixture".to_string(),
        result: true,
        evidence_ref: "evidence-fixture".to_string(),
    })
}

fn spawn_request() -> BackendSpawnRequest {
    let scope = scope();
    BackendSpawnRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-plan-1".to_string(),
        scope: scope.clone(),
        reason_code: "reason-plan-1".to_string(),
        work: work_identity(),
        parent_tree: None,
        version: LaunchVersionIdentity {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-plan-1".to_string(),
            scope: scope.clone(),
            reason_code: "reason-plan-1".to_string(),
            runtime_id: "openai.codex".to_string(),
            mode: "app-server".to_string(),
            install_id: "install-fixture".to_string(),
            selected_version: "0.0.0-fixture".to_string(),
            artifact_identity: "artifact-fixture".to_string(),
            canonical_executable_identity: "executable-fixture".to_string(),
            asset_identities: Vec::new(),
            verification_record_ref: "verification-fixture".to_string(),
            capability_record_ref: "capability-fixture".to_string(),
            active_generation: 1,
            known_good_ref: None,
            provenance_ref: "provenance-fixture".to_string(),
            integrity_evidence: verified_evidence(),
        },
        lease: InstallationLease {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-plan-1".to_string(),
            scope: scope.clone(),
            reason_code: "reason-plan-1".to_string(),
            lease_id: "lease-fixture".to_string(),
            runtime_id: "openai.codex".to_string(),
            install_id: "install-fixture".to_string(),
            version_identity_ref: "verification-fixture".to_string(),
            purpose: LeasePurpose::RunUse,
            owner_identity: "owner-fixture".to_string(),
            owner_epoch: 1,
            fencing_revision: 1,
            expires_at_utc: std::time::SystemTime::UNIX_EPOCH,
            operation_id: "op-lease-fixture".to_string(),
        },
        policy: EffectivePolicy {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-plan-1".to_string(),
            scope: scope.clone(),
            reason_code: "reason-plan-1".to_string(),
            actor_ref: "actor-fixture".to_string(),
            authorization_revision: 1,
            policy_revision: 7,
            role: "worker".to_string(),
            work_access: "rw".to_string(),
            approved_root_identities: vec!["C:\\work".to_string()],
            reference_roots: Vec::new(),
            review_roots: Vec::new(),
            data_mounts: Vec::new(),
            git_metadata_roots: Vec::new(),
            git_metadata_authority: None,
            state_identity: "state-fixture".to_string(),
            version_evidence: None,
            sign_in_store_access_ref: String::new(),
            install_identity: "install-fixture".to_string(),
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
        profile_ref: "native-catalog:openai.codex:app-server".to_string(),
        runtime_id: "openai.codex".to_string(),
        mode: "app-server".to_string(),
        argv_template_ref: "native-catalog:openai.codex:app-server:argv".to_string(),
        transient_input_ref: "input-fixture".to_string(),
        deadline: PlatformDeadline {
            operation_id: "op-spawn-1".to_string(),
            phase: "spawn".to_string(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: "cancel-fixture".to_string(),
        account_login_ref: None,
        model: None,
        effort: None,
        session_id: None,
        compact: false,
    }
}

struct FakeOwner {
    work: WorkIdentity,
    lease_id: String,
}

impl wefton_contracts::retained_launch::RetainedLaunchOwner for FakeOwner {
    fn work(&self) -> &WorkIdentity {
        &self.work
    }
    fn work_ref(&self) -> Option<&str> {
        Some("work-fixture")
    }
    fn lease_id(&self) -> &str {
        &self.lease_id
    }
    fn verify(
        &self,
        _scope: &PlatformScope,
        _launch: &wefton_contracts::launch_scope::LaunchScope,
        _lease: &InstallationLease,
    ) -> Result<(), WeftonError> {
        Ok(())
    }
}

#[derive(Default)]
struct FakeProcess(AtomicBool);

impl ProcessPort for FakeProcess {
    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        unreachable!()
    }
    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        unreachable!()
    }
    fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        unreachable!()
    }
    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        unreachable!()
    }
    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        unreachable!()
    }
    fn cancellation_requested(&self, _cancel_ref: &str) -> Result<bool, WeftonError> {
        Ok(self.0.load(Ordering::SeqCst))
    }
    fn close_tree(&self, _request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        unreachable!()
    }
}

fn canonical_spec_none() -> plan::CanonicalEnvSpec {
    plan::CanonicalEnvSpec {
        system_root: "C:\\Windows".to_string(),
        comspec: "C:\\Windows\\System32\\cmd.exe".to_string(),
        pathext: ".COM;.EXE;.BAT;.CMD".to_string(),
        system_path: "C:\\Windows\\System32;C:\\Windows".to_string(),
        proxy_url: None,
        credential: plan::RuntimeCredential::None,
    }
}

struct MuseFixtureHost {
    approval: WindowsApproval,
}

impl WindowsLoginHost for MuseFixtureHost {
    fn approval(&self) -> &WindowsApproval {
        &self.approval
    }
    fn exclusive_use_held(&self) -> bool {
        true
    }
    fn canonical_dedicated_dir(&self) -> Result<std::path::PathBuf, WindowsLoginError> {
        Ok(self.approval.approved_root.clone())
    }
    fn check_directory(&self, _path: &std::path::Path) -> Result<DirIdentity, WindowsLoginError> {
        Ok(DirIdentity {
            volume_serial: self.approval.volume_serial,
            file_id: self.approval.file_id,
        })
    }
    fn check_auth_file(&self, _auth_path: &std::path::Path) -> Result<(), WindowsLoginError> {
        Ok(())
    }
}

fn muse_key() -> wefton_transports::windows_login::ProtectedSecret {
    let host = MuseFixtureHost {
        approval: WindowsApproval {
            runtime_id: "meta.muse".to_string(),
            approved_root: std::path::PathBuf::from("C:\\unused"),
            volume_serial: 0,
            file_id: 0,
            expires_at_utc_secs: 0,
            allow_rw_rotate: false,
            descendant_access_accepted: false,
        },
    };
    let mut env = BTreeMap::new();
    env.insert(
        wefton_transports::windows_login::META_API_KEY_NAME.to_string(),
        "sk\x2dwinlift-plan-fake-key".to_string(),
    );
    let login = wefton_transports::windows_login::select_windows_login(
        "meta.muse",
        &env,
        1_700_000_000,
        &host,
    )
    .expect("fixture Muse key selects");
    match login {
        WindowsLogin::SecretEnv { value, .. } => value,
        WindowsLogin::InPlace { .. } => panic!("Muse selects only the secret env login"),
    }
}

fn muse_request(prompt: &str) -> plan::MuseOneShotRequest {
    let copy = std::path::PathBuf::from("C:\\review\\copy");
    plan::MuseOneShotRequest {
        role: "reviewer".to_string(),
        work_access: "rw".to_string(),
        program: "C:\\tools\\muse.exe".to_string(),
        argv_template: vec![
            "exec".to_string(),
            "--json".to_string(),
            "--disable-approval".to_string(),
            "--trust-workspace".to_string(),
            "{prompt}".to_string(),
        ],
        argv: vec![
            "exec".to_string(),
            "--json".to_string(),
            "--disable-approval".to_string(),
            "--trust-workspace".to_string(),
            prompt.to_string(),
        ],
        cwd: copy.clone(),
        copy_root: copy,
        proxy_required: false,
    }
}

fn muse_env_none() -> plan::CanonicalEnv {
    plan::canonical_runtime_env(&plan::CanonicalEnvSpec {
        proxy_url: None,
        credential: plan::RuntimeCredential::MuseKey(muse_key()),
        ..canonical_spec_none()
    })
    .expect("Muse env composes")
}

#[cfg(target_os = "windows")]
fn current_user_sid() -> String {
    let out = std::process::Command::new("whoami")
        .args(["/user", "/fo", "csv"])
        .output()
        .expect("whoami resolves the test user");
    assert!(out.status.success(), "whoami must resolve the test user");
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines().skip(1) {
        let fields: Vec<&str> = line
            .split(',')
            .map(|field| field.trim().trim_matches('"'))
            .collect();
        if fields.len() == 2 {
            let sid = fields[1];
            if sid.starts_with("S-1-")
                && sid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            {
                return sid.to_string();
            }
        }
    }
    panic!("whoami must print the test user SID, got: {text}");
}

#[cfg(target_os = "windows")]
fn harden_owner_only(path: &std::path::Path) {
    harden_owner_with_permissions(path, "F");
}

#[cfg(windows)]
fn harden_owner_with_permissions(path: &std::path::Path, permissions: &str) {
    let principal = format!("*{}", current_user_sid());
    let owned = std::process::Command::new("icacls")
        .arg(path)
        .arg("/setowner")
        .arg(&principal)
        .status()
        .expect("icacls sets the fixture owner");
    assert!(owned.success(), "icacls must own {}", path.display());
    let status = std::process::Command::new("icacls")
        .arg(path)
        .arg("/inheritance:r")
        .arg("/grant:r")
        .arg(format!("{principal}:{permissions}"))
        .status()
        .expect("icacls sets the fixture DACL");
    assert!(status.success(), "icacls must harden {}", path.display());
}

#[cfg(target_os = "windows")]
fn write_approval(data_dir: &std::path::Path, dedicated: &std::path::Path, expires: u64) {
    let (volume_serial, file_id) =
        wefton_isolation_backends::win_mxc_plan::dir_identity_of(dedicated)
            .expect("dedicated identity");
    let approval = serde_json::json!({
        "runtimeId": "openai.codex",
        "approvedRoot": dedicated.to_str().unwrap(),
        "volumeSerial": volume_serial,
        "fileId": file_id,
        "expiresAtUtc": expires,
        "allowRwRotate": true,
        "descendantAccessAccepted": true,
    });
    std::fs::write(
        data_dir.join("windows-switch-codex.json"),
        approval.to_string(),
    )
    .expect("write the approval");
}

/// Every install's agents stamp the one window station of this logon session, and a launch
/// refuses a station another install's environment SID can use: native fixtures (each its own
/// install) run one at a time and revoke their entries before the next one starts.
#[cfg(windows)]
static SESSION: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A registry key that does not exist, so a fixture install writes no registry entry.
#[cfg(windows)]
const ABSENT_KEY: &str = r"Software\wefton-test-absent-key";

/// A data folder with the Windows sandbox set up, revoked again when the fixture ends.
#[cfg(windows)]
struct NativeRoot {
    dir: tempfile::TempDir,
    _session: std::sync::MutexGuard<'static, ()>,
}

#[cfg(windows)]
impl NativeRoot {
    fn new() -> Self {
        let session = SESSION
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let root = Self {
            dir: tempfile::tempdir().expect("fixture root"),
            _session: session,
        };
        let setup = root.sandbox(&["setup"]);
        assert!(setup.status.success(), "sandbox setup: {setup:?}");
        root
    }

    fn path(&self) -> &std::path::Path {
        self.dir.path()
    }

    fn sandbox(&self, args: &[&str]) -> std::process::Output {
        wefton_testkit::command_from(env!("CARGO_BIN_EXE_wefton"))
            .arg("sandbox")
            .args(args)
            .args(["--registry-key", ABSENT_KEY, "--data-dir"])
            .arg(self.dir.path())
            .output()
            .expect("run wefton sandbox")
    }
}

#[cfg(windows)]
impl Drop for NativeRoot {
    fn drop(&mut self) {
        let revoked = self.sandbox(&["revoke", "--all"]);
        if !std::thread::panicking() {
            assert!(revoked.status.success(), "sandbox revoke: {revoked:?}");
        }
    }
}

#[cfg(windows)]
fn native_fixture() -> (NativeRoot, BackendSpawnRequest) {
    let root = NativeRoot::new();
    let home = root.path().join("dedicated");
    std::fs::create_dir(&home).unwrap();
    std::fs::write(home.join("auth.json"), "{}").unwrap();
    harden_owner_only(&home.join("auth.json"));
    harden_owner_only(&home);
    let mut request = spawn_request();
    request.request_id = unique("native");
    request.lease.lease_id = request.request_id.clone();
    let now = std::time::SystemTime::now();
    request.lease.expires_at_utc = now + std::time::Duration::from_secs(120);
    request.deadline.absolute_not_after_utc = Some(now + std::time::Duration::from_secs(60));
    request.deadline.clock_evidence = ClockEvidence::Verified;
    request.policy.sign_in_store_access_ref =
        format!("{}{}", plan::STAGED_LOGIN_PREFIX, request.lease.lease_id);
    request.version.canonical_executable_identity =
        std::env::var("ComSpec").expect("fixture executable");
    let root_path = root.path().to_str().unwrap();
    for scope in [
        &mut request.scope,
        &mut request.work.scope,
        &mut request.lease.scope,
        &mut request.version.scope,
        &mut request.policy.scope,
    ] {
        scope.data_dir_identity = root_path.into();
    }
    request.policy.approved_root_identities = vec![root_path.into()];
    (root, request)
}

/// A launch the restricted token can run: it has no network boundary, so the policy is `full`.
#[cfg(windows)]
fn launchable_native_fixture() -> (NativeRoot, BackendSpawnRequest) {
    use sha2::{Digest, Sha256};
    let (root, mut request) = native_fixture();
    let home = root.path().join("dedicated");
    harden_owner_with_permissions(&home, "(OI)(CI)F");
    let inherit = std::process::Command::new("icacls")
        .arg(home.join("auth.json"))
        .arg("/inheritance:e")
        .status()
        .expect("enable the checked fixture's inherited DACL");
    assert!(inherit.success());
    let work = root.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let program = root.path().join("cmd.exe");
    let executable = std::fs::read(&request.version.canonical_executable_identity).unwrap();
    std::fs::write(&program, &executable).unwrap();
    request.version.canonical_executable_identity = program.to_str().unwrap().into();
    request.policy.approved_root_identities = vec![work.to_str().unwrap().into()];
    request.policy.network.mode = NetworkMode::Full;
    request.policy.version_evidence = Some(
        wefton_contracts::platform_policy_records::LaunchVersionEvidence {
            runtime_id: request.runtime_id.clone(),
            runtime_version: request.version.selected_version.clone(),
            schema_hash: "fixture".into(),
            binary_hash: Sha256::digest(&executable)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
            evidence_ref: request.version.verification_record_ref.clone(),
            expires_at: request.lease.expires_at_utc,
        },
    );
    (root, request)
}
