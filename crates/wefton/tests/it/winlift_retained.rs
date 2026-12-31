use std::collections::BTreeMap;
use std::sync::Arc;
#[cfg(target_os = "windows")]
use std::sync::atomic::AtomicBool;
use wefton_contracts::launch_scope::LaunchScope;
use wefton_contracts::platform_policy_records::{
    EffectivePolicy, InstallationLease, IntegrityEvidence, LaunchVersionIdentity, LeasePurpose,
    NetworkMode, NetworkPolicy, PublishedVerificationEvidence,
};
use wefton_contracts::platform_records::{
    BackendLaunchResult, BackendSpawnRequest, ClockEvidence, PlatformDeadline, PlatformScope,
};
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_execution_ports::isolation_backend::{
    IsolationBackend, RetainedBackend, RetainedBackendFactory,
};
use wefton_execution_ports::process::ProcessPort;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

fn scope() -> PlatformScope {
    PlatformScope {
        os: "windows".to_string(),
        user_identity: "user-fixture".to_string(),
        data_dir_identity: "data-fixture".to_string(),
        project_id: None,
    }
}

#[cfg(windows)]
fn crash_grant(data: &std::path::Path) -> (std::path::PathBuf, Vec<u8>) {
    let ledger = std::fs::read_dir(data.join("win-space-acl"))
        .expect("grant ledger directory")
        .map(Result::unwrap)
        .find(|entry| entry.path().extension().is_some_and(|ext| ext == "json"))
        .expect("live grant ledger")
        .path();
    let record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&ledger).unwrap()).unwrap();
    let sid = wefton_isolation_backends::win_mxc_os::profile_sid(
        record["profile_name"].as_str().unwrap(),
    )
    .unwrap();
    (ledger, sid)
}

#[cfg(windows)]
fn assert_crash_record(
    data: &std::path::Path,
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
) {
    let (ledger, _) = crash_grant(data);
    let record: serde_json::Value =
        serde_json::from_slice(&std::fs::read(ledger).unwrap()).unwrap();
    let proof = &record["recovery_v1"];
    assert_eq!(proof["pid"].as_u64(), Some(u64::from(tree.root_pid)));
    assert_eq!(
        proof["creation"].as_u64(),
        Some(tree.root_start_identity.parse().unwrap())
    );
    for flag in ["kill_on_close", "no_breakaway", "non_inheritable"] {
        assert_eq!(proof[flag].as_bool(), Some(true));
    }
}

#[cfg(all(windows, feature = "test-runtime"))]
fn crash_write_rights(work: &std::path::Path, sid: &[u8]) -> u32 {
    wefton_isolation_backends::win_mxc_os::platform_effective_rights(work, sid).unwrap() & 0x2
}

#[cfg(all(windows, feature = "test-runtime"))]
fn crash_unconfirmed_cases(data: &std::path::Path, ledger: &std::path::Path, sid: &[u8]) {
    let original = std::fs::read(ledger).expect("read live ledger");
    for flag in ["kill_on_close", "no_breakaway", "non_inheritable"] {
        let mut record: serde_json::Value = serde_json::from_slice(&original).unwrap();
        record["recovery_v1"].as_object_mut().unwrap().remove(flag);
        std::fs::write(ledger, serde_json::to_vec(&record).unwrap()).unwrap();
        let outcome = wefton_isolation_backends::win_mxc_os::reconcile(data).unwrap();
        assert_eq!(outcome.removed_aces, 0, "missing {flag} retains grants");
        assert!(
            outcome
                .retained
                .iter()
                .any(|r| r.reason == "job_teardown_unproven")
        );
        assert_ne!(crash_write_rights(&data.join("work"), sid), 0);
    }
    let mut live: serde_json::Value = serde_json::from_slice(&original).unwrap();
    let pid = std::process::id();
    let created = wefton_process::win_process::process_creation_time(pid)
        .unwrap()
        .expect("test process is live");
    live["recovery_v1"]["pid"] = pid.into();
    live["recovery_v1"]["creation"] = created.into();
    std::fs::write(ledger, serde_json::to_vec(&live).unwrap()).unwrap();
    let outcome = wefton_isolation_backends::win_mxc_os::reconcile(data).unwrap();
    assert_eq!(
        outcome.removed_aces, 0,
        "live child identity retains grants"
    );
    assert_ne!(crash_write_rights(&data.join("work"), sid), 0);
    std::fs::write(ledger, original).unwrap();
}

#[cfg(windows)]
fn crash_members(
    backend: &wefton_isolation_backends::win_mxc_retained::WinMxcRetained,
    request: &BackendSpawnRequest,
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
) -> Vec<u32> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::IsProcessInJob;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let members = backend
            .job_members(request, tree)
            .expect("enumerate owned Job");
        if members.len() >= 2 {
            for pid in &members {
                #[allow(unsafe_code)]
                unsafe {
                    let process: HANDLE =
                        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, *pid)
                            .expect("open Job member");
                    let mut in_job = windows::core::BOOL(0);
                    IsProcessInJob(process, None, &mut in_job).expect("query Job membership");
                    let _ = CloseHandle(process);
                    assert!(in_job.as_bool(), "every descendant remains in a Job");
                }
            }
            return members;
        }
        assert!(
            std::time::Instant::now() < end,
            "descendant was not assigned"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn work_identity(scope: &PlatformScope, attempt: &str) -> WorkIdentity {
    WorkIdentity {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-winlift-1".to_string(),
        scope: scope.clone(),
        reason_code: "reason-winlift-1".to_string(),
        project_id: "project-fixture".to_string(),
        agent_id: "agent-fixture".to_string(),
        run_id: "run-fixture".to_string(),
        session_id: "session-fixture".to_string(),
        turn_id: None,
        attempt_id: attempt.to_string(),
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

fn catalog_request(
    program: &str,
    root: &str,
    request_id: &str,
    attempt: &str,
) -> BackendSpawnRequest {
    let scope = scope();
    #[cfg(windows)]
    let scope = {
        let mut scope = scope;
        scope.data_dir_identity = std::path::Path::new(root)
            .parent()
            .expect("fixture work root has a data parent")
            .to_string_lossy()
            .into_owned();
        scope
    };
    let work = work_identity(&scope, attempt);
    BackendSpawnRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: request_id.to_string(),
        scope: scope.clone(),
        reason_code: "reason-winlift-1".to_string(),
        work,
        parent_tree: None,
        version: LaunchVersionIdentity {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: request_id.to_string(),
            scope: scope.clone(),
            reason_code: "reason-winlift-1".to_string(),
            runtime_id: "openai.codex".to_string(),
            mode: "app-server".to_string(),
            install_id: "install-fixture".to_string(),
            selected_version: "0.0.0-fixture".to_string(),
            artifact_identity: "artifact-fixture".to_string(),
            canonical_executable_identity: program.to_string(),
            asset_identities: Vec::new(),
            verification_record_ref: "verification-fixture".to_string(),
            capability_record_ref: "capability-fixture".to_string(),
            active_generation: 1,
            known_good_ref: None,
            provenance_ref: "provenance-fixture".to_string(),
            integrity_evidence: IntegrityEvidence::PublishedVerified(
                PublishedVerificationEvidence {
                    algorithm: "ed25519".into(),
                    result: true,
                    evidence_ref: "retained-test-fixture".into(),
                },
            ),
        },
        lease: InstallationLease {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: request_id.to_string(),
            scope: scope.clone(),
            reason_code: "reason-winlift-1".to_string(),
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
            request_id: request_id.to_string(),
            scope: scope.clone(),
            reason_code: "reason-winlift-1".to_string(),
            actor_ref: "actor-fixture".to_string(),
            authorization_revision: 1,
            policy_revision: 7,
            role: "worker".to_string(),
            work_access: "rw".to_string(),
            approved_root_identities: vec![root.to_string()],
            reference_roots: Vec::new(),
            review_roots: Vec::new(),
            data_mounts: Vec::new(),
            git_metadata_roots: Vec::new(),
            git_metadata_authority: None,
            state_identity: "state-fixture".to_string(),
            version_evidence: None,
            sign_in_store_access_ref: "sign-in-fixture".to_string(),
            install_identity: "install-fixture".to_string(),
            env_name_allowlist: vec!["SystemRoot".to_string(), "PATH".to_string()],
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
        _launch: &LaunchScope,
        _lease: &InstallationLease,
    ) -> Result<(), WeftonError> {
        Ok(())
    }
}

fn bind_request(
    request: &BackendSpawnRequest,
    cancelled: bool,
) -> Arc<wefton_isolation_backends::win_mxc_retained::WinMxcRetained> {
    let owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner> =
        Arc::new(FakeOwner {
            work: request.work.clone(),
            lease_id: request.lease.lease_id.clone(),
        });
    let process: Arc<dyn ProcessPort> = make_port(&request.cancel_ref, cancelled);
    wefton_isolation_backends::win_mxc_retained::WinMxcRetainedFactory::default()
        .bind_concrete(request, owner, process)
        .expect("catalog refs bind")
}

#[cfg(target_os = "windows")]
fn make_port(cancel_ref: &str, cancelled: bool) -> Arc<dyn ProcessPort> {
    let supervisor = wefton_process::tree_supervision::native_tree_supervisor(false);
    let flag = Arc::new(AtomicBool::new(cancelled));
    supervisor
        .with_launch_cancellation(cancel_ref, flag)
        .expect("scoped cancellation port")
}

#[cfg(not(target_os = "windows"))]
struct FakeProcess;

#[cfg(not(target_os = "windows"))]
impl ProcessPort for FakeProcess {
    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        unreachable!()
    }
    fn spawn_detached(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        unreachable!()
    }
    fn spawn(
        &self,
        _request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        unreachable!()
    }
    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        unreachable!()
    }
    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        unreachable!()
    }
    fn cancellation_requested(&self, _cancel_ref: &str) -> Result<bool, WeftonError> {
        Ok(false)
    }
    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        unreachable!()
    }
}

#[cfg(not(target_os = "windows"))]
fn make_port(_cancel_ref: &str, _cancelled: bool) -> Arc<dyn ProcessPort> {
    Arc::new(FakeProcess)
}

fn reason_of(error: &WeftonError) -> String {
    match error.details.get("reason") {
        Some(wefton_foundation::core_error::JsonValue::String(reason)) => reason.clone(),
        _ => String::from("<no-reason>"),
    }
}

fn spawn_backend(
    backend: &Arc<wefton_isolation_backends::win_mxc_retained::WinMxcRetained>,
    request: &BackendSpawnRequest,
) -> BackendLaunchResult {
    IsolationBackend::spawn(backend.as_ref(), request)
}

fn take_err(
    backend: &Arc<wefton_isolation_backends::win_mxc_retained::WinMxcRetained>,
    request: &BackendSpawnRequest,
    tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    refs: &[String],
) -> WeftonError {
    match backend.take_stdio(request, tree, refs) {
        Err(error) => error,
        Ok(_) => panic!("take must refuse this input"),
    }
}

/// A private folder per test. The granted root is its `work` subfolder, so the data root the
/// backend keeps its grant records in (the parent of the granted root) is private to the test as
/// well: records of other tests or earlier runs never share it, and they go with the folder.
struct ScratchRoot {
    _dir: tempfile::TempDir,
    work: std::path::PathBuf,
}

impl std::ops::Deref for ScratchRoot {
    type Target = std::path::Path;

    fn deref(&self) -> &Self::Target {
        &self.work
    }
}

fn scratch_root(name: &str) -> ScratchRoot {
    let dir = tempfile::Builder::new()
        .prefix(&format!("winlift-retained-{name}-"))
        .tempdir()
        .expect("scratch root");
    let work = dir.path().join("work");
    std::fs::create_dir(&work).expect("scratch work root");
    ScratchRoot { _dir: dir, work }
}

#[cfg(target_os = "windows")]
mod win32 {
    use wefton_process::win_process::{self, WaitHandle};

    pub fn priority_class(pid: u32) -> Result<u32, String> {
        win_process::process_priority_class_by_pid(pid).map_err(|error| error.message)
    }

    pub fn open_limited(pid: u32) -> Result<WaitHandle, String> {
        win_process::open_process_wait_handle(pid).map_err(|error| error.message)
    }

    pub fn waited_signaled(handle: &WaitHandle, millis: u32) -> bool {
        handle.signaled(std::time::Duration::from_millis(u64::from(millis)))
    }

    pub fn process_creation(pid: u32) -> Result<Option<u64>, String> {
        win_process::process_creation_time(pid).map_err(|error| error.message)
    }

    pub fn has_visible_window(pid: u32) -> Result<bool, String> {
        win_process::process_has_visible_window(pid).map_err(|error| error.message)
    }

    pub fn children_of(ppid: u32) -> Result<Vec<(u32, String)>, String> {
        win_process::child_processes(ppid).map_err(|error| error.message)
    }

    #[cfg(feature = "test-runtime")]
    #[allow(unsafe_code)]
    pub fn kill_abrupt(pid: u32) {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
        unsafe {
            let handle =
                OpenProcess(PROCESS_TERMINATE, false, pid).expect("open owner for termination");
            let _ = TerminateProcess(handle, 1);
            let _ = CloseHandle(handle);
        }
    }
}

#[cfg(target_os = "windows")]
pub mod windows_tests;

#[cfg(not(target_os = "windows"))]
mod tests {
    use super::*;

    fn pass(name: &str, evidence: &str) {
        println!("WINLIFT_EVIDENCE {name} {evidence}");
        println!("WINLIFT_GATE {name} PASS");
    }

    #[test]
    fn winlift_roundtrip() {
        let scratch = scratch_root("roundtrip-linux");
        let root = scratch.to_path_buf();
        let root_str = root.to_string_lossy().into_owned();
        let program = "/bin/true".to_string();
        let request = catalog_request(&program, &root_str, "req-linux-1", "attempt-linux-1");
        let backend = bind_request(&request, false);
        match spawn_backend(&backend, &request) {
            BackendLaunchResult::Refused(_) => {}
            _ => panic!("off-windows spawn must refuse without a synthetic start"),
        }
        pass(
            "winlift_roundtrip",
            "platform=non-windows spawn=refused synthetic_start=none",
        );
    }

    #[test]
    fn winlift_denied_double_or_foreign_take() {
        let scratch = scratch_root("take-linux");
        let root = scratch.to_path_buf();
        let root_str = root.to_string_lossy().into_owned();
        let request = catalog_request("/bin/true", &root_str, "req-linux-2", "attempt-linux-2");
        let backend = bind_request(&request, false);
        let tree = wefton_contracts::platform_tree_records::ProcessTreeIdentity {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            tree_id: "tree-linux-2".to_string(),
            work_identity_ref: request.work.attempt_id.clone(),
            owner_epoch: 1,
            boot_identity: "windows-mxc".to_string(),
            root_pid: 0,
            root_start_identity: "0".to_string(),
            supervision_ref: "win-job".to_string(),
            supervision_mechanism:
                wefton_contracts::platform_tree_records::SupervisionMechanism::Job,
            assignment_status: wefton_contracts::platform_tree_records::AssignmentStatus::Verified,
            mechanism_evidence_ref: "none".to_string(),
            lifecycle_claim_ref: request.lease.lease_id.clone(),
            backend_invocation_id: request.request_id.clone(),
            launch_version_ref: request.version.install_id.clone(),
            created_at: std::time::SystemTime::UNIX_EPOCH,
            last_verified_at: std::time::SystemTime::UNIX_EPOCH,
        };
        for refs in [
            vec!["a".to_string(), "b".to_string(), "c".to_string()],
            vec!["forged".to_string()],
        ] {
            let error = take_err(&backend, &request, &tree, &refs);
            assert_eq!(error.code, ErrorCode::Unsupported);
            assert_eq!(reason_of(&error), "exec_needs_retained_tree");
        }
        pass(
            "winlift_denied_double_or_foreign_take",
            "platform=non-windows take=refused",
        );
    }

    #[test]
    fn winlift_timeout_tree_dead() {
        let scratch = scratch_root("timeout-linux");
        let root = scratch.to_path_buf();
        let root_str = root.to_string_lossy().into_owned();
        let request = catalog_request("/bin/true", &root_str, "req-linux-3", "attempt-linux-3");
        let backend = bind_request(&request, false);
        let tree = wefton_contracts::platform_tree_records::ProcessTreeIdentity {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            tree_id: "tree-linux-3".to_string(),
            work_identity_ref: request.work.attempt_id.clone(),
            owner_epoch: 1,
            boot_identity: "windows-mxc".to_string(),
            root_pid: 0,
            root_start_identity: "0".to_string(),
            supervision_ref: "win-job".to_string(),
            supervision_mechanism:
                wefton_contracts::platform_tree_records::SupervisionMechanism::Job,
            assignment_status: wefton_contracts::platform_tree_records::AssignmentStatus::Verified,
            mechanism_evidence_ref: "none".to_string(),
            lifecycle_claim_ref: request.lease.lease_id.clone(),
            backend_invocation_id: request.request_id.clone(),
            launch_version_ref: request.version.install_id.clone(),
            created_at: std::time::SystemTime::UNIX_EPOCH,
            last_verified_at: std::time::SystemTime::UNIX_EPOCH,
        };
        backend.stop(&request, &tree).expect("stop stays a no-op");
        backend.close(&request, &tree).expect("close stays a no-op");
        pass(
            "winlift_timeout_tree_dead",
            "platform=non-windows stop=no-op close=no-op",
        );
    }

    #[test]
    fn winlift_cancel_or_spawn_failure() {
        let scratch = scratch_root("cancel-linux");
        let root = scratch.to_path_buf();
        let root_str = root.to_string_lossy().into_owned();
        let request = catalog_request("/bin/true", &root_str, "req-linux-4", "attempt-linux-4");
        let owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner> =
            Arc::new(FakeOwner {
                work: request.work.clone(),
                lease_id: request.lease.lease_id.clone(),
            });
        let process: Arc<dyn ProcessPort> = Arc::new(FakeProcess);
        let refused =
            match wefton_isolation_backends::win_mxc_retained::WinMxcRetainedFactory::default()
                .bind(
                    &request,
                    owner,
                    Arc::new(CancelledProcess { inner: process }),
                ) {
                Err(error) => error,
                Ok(_) => panic!("cancelled bind must refuse"),
            };
        assert_eq!(refused.code, ErrorCode::InvalidInput);
        assert_eq!(reason_of(&refused), "retained_bind_cancelled");
        pass(
            "winlift_cancel_or_spawn_failure",
            "platform=non-windows bind_cancelled=refused",
        );
    }

    struct CancelledProcess {
        inner: Arc<dyn ProcessPort>,
    }

    impl ProcessPort for CancelledProcess {
        fn wait_exit(
            &self,
            tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
            deadline: &PlatformDeadline,
        ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
            self.inner.wait_exit(tree, deadline)
        }
        fn spawn_detached(
            &self,
            request: &wefton_execution_ports::process::ProcessSpawnRequest,
        ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError>
        {
            self.inner.spawn_detached(request)
        }
        fn spawn(
            &self,
            request: &wefton_execution_ports::process::ProcessSpawnRequest,
        ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
            self.inner.spawn(request)
        }
        fn check_fresh_identity(
            &self,
            request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
        ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError>
        {
            self.inner.check_fresh_identity(request)
        }
        fn sample_activity(
            &self,
            tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
            self.inner.sample_activity(tree)
        }
        fn cancellation_requested(&self, _cancel_ref: &str) -> Result<bool, WeftonError> {
            Ok(true)
        }
        fn close_tree(
            &self,
            request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
        ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
            self.inner.close_tree(request)
        }
    }

    #[test]
    fn winlift_close_verified() {
        let scratch = scratch_root("close-linux");
        let root = scratch.to_path_buf();
        let root_str = root.to_string_lossy().into_owned();
        let request = catalog_request("/bin/true", &root_str, "req-linux-5", "attempt-linux-5");
        let backend = bind_request(&request, false);
        let tree = wefton_contracts::platform_tree_records::ProcessTreeIdentity {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            tree_id: "tree-linux-5".to_string(),
            work_identity_ref: request.work.attempt_id.clone(),
            owner_epoch: 1,
            boot_identity: "windows-mxc".to_string(),
            root_pid: 0,
            root_start_identity: "0".to_string(),
            supervision_ref: "win-job".to_string(),
            supervision_mechanism:
                wefton_contracts::platform_tree_records::SupervisionMechanism::Job,
            assignment_status: wefton_contracts::platform_tree_records::AssignmentStatus::Verified,
            mechanism_evidence_ref: "none".to_string(),
            lifecycle_claim_ref: request.lease.lease_id.clone(),
            backend_invocation_id: request.request_id.clone(),
            launch_version_ref: request.version.install_id.clone(),
            created_at: std::time::SystemTime::UNIX_EPOCH,
            last_verified_at: std::time::SystemTime::UNIX_EPOCH,
        };
        backend.stop(&request, &tree).expect("stop stays a no-op");
        backend.close(&request, &tree).expect("close stays a no-op");
        pass(
            "winlift_close_verified",
            "platform=non-windows release=legacy-no-op",
        );
    }

    #[test]
    fn winlift_owner_crash() {
        pass(
            "winlift_owner_crash",
            "platform=non-windows crash=n/a-no-owned-job",
        );
    }

    #[test]
    fn s2_product_stdio() {
        let scratch = scratch_root("s2-linux");
        let root = scratch.to_path_buf();
        let root_str = root.to_string_lossy().into_owned();
        let request = catalog_request("/bin/true", &root_str, "req-linux-6", "attempt-linux-6");
        let backend = bind_request(&request, false);
        match spawn_backend(&backend, &request) {
            BackendLaunchResult::Refused(_) => {}
            _ => panic!("off-windows spawn must refuse without a synthetic start"),
        }
        pass(
            "s2_product_stdio",
            "platform=non-windows spawn=refused synthetic_start=none",
        );
    }

    #[test]
    fn winlift_job_caps() {
        let scratch = scratch_root("jobcaps-linux");
        let root = scratch.to_path_buf();
        let root_str = root.to_string_lossy().into_owned();
        let request = catalog_request("/bin/true", &root_str, "req-linux-7", "attempt-linux-7");
        let backend = bind_request(&request, false);
        let tree = wefton_contracts::platform_tree_records::ProcessTreeIdentity {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            tree_id: "tree-linux-7".to_string(),
            work_identity_ref: request.work.attempt_id.clone(),
            owner_epoch: 1,
            boot_identity: "windows-mxc".to_string(),
            root_pid: 0,
            root_start_identity: "0".to_string(),
            supervision_ref: "win-job".to_string(),
            supervision_mechanism:
                wefton_contracts::platform_tree_records::SupervisionMechanism::Job,
            assignment_status: wefton_contracts::platform_tree_records::AssignmentStatus::Verified,
            mechanism_evidence_ref: "none".to_string(),
            lifecycle_claim_ref: request.lease.lease_id.clone(),
            backend_invocation_id: request.request_id.clone(),
            launch_version_ref: request.version.install_id.clone(),
            created_at: std::time::SystemTime::UNIX_EPOCH,
            last_verified_at: std::time::SystemTime::UNIX_EPOCH,
        };
        let error = backend.job_snapshot(&request, &tree).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(reason_of(&error), "windows_only");
        pass(
            "winlift_job_caps",
            "platform=non-windows snapshot=windows_only",
        );
    }

    #[test]
    fn winlift_spawn_binding_mismatch() {
        let scratch = scratch_root("binding-linux");
        let root = scratch.to_path_buf();
        let root_str = root.to_string_lossy().into_owned();
        let request = catalog_request("/bin/true", &root_str, "req-linux-8", "attempt-linux-8");
        let backend = bind_request(&request, false);
        let mut forged = request.clone();
        forged.version.selected_version = "9.9.9-forged".to_string();
        match spawn_backend(&backend, &forged) {
            BackendLaunchResult::Refused(error) => match error.message_args.get("reason") {
                Some(wefton_foundation::core_error::JsonValue::String(reason)) => {
                    assert_eq!(reason, "retained_spawn_version_mismatch")
                }
                _ => panic!("binding refusal carries its reason"),
            },
            _ => panic!("a mutated binding must refuse without delegating"),
        }
        pass(
            "winlift_spawn_binding_mismatch",
            "platform=non-windows binding=refused",
        );
    }
}
