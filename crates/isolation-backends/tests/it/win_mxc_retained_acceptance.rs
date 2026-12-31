//! ACCEPTANCE:

use std::collections::BTreeMap;
use std::sync::Arc;
use wefton_contracts::platform_policy_records::{
    EffectivePolicy, InstallationLease, IntegrityEvidence, LaunchVersionIdentity, LeasePurpose,
    NetworkMode, NetworkPolicy, PublishedVerificationEvidence,
};
use wefton_contracts::platform_records::BackendSpawnRequest;
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseRequest, TreeCloseResult, TreeLivenessRequest,
    TreeLivenessResult, WorkIdentity,
};
use wefton_execution_ports::isolation_backend::RetainedBackendFactory;
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_isolation_backends::win_mxc_retained::WinMxcRetainedFactory;

struct FixtureLaunchOwner {
    work: WorkIdentity,
    lease_id: String,
}

impl wefton_contracts::retained_launch::RetainedLaunchOwner for FixtureLaunchOwner {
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

struct FixtureCancellationPort;

impl ProcessPort for FixtureCancellationPort {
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
        Ok(false)
    }
    fn close_tree(&self, _request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        unreachable!()
    }
}

fn catalog_request() -> BackendSpawnRequest {
    let scope = PlatformScope {
        os: "windows".to_string(),
        user_identity: "user-fixture".to_string(),
        data_dir_identity: "data-fixture".to_string(),
        project_id: None,
    };
    let work = WorkIdentity {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-bind-1".to_string(),
        scope: scope.clone(),
        reason_code: "reason-bind-1".to_string(),
        project_id: "project-fixture".to_string(),
        agent_id: "agent-fixture".to_string(),
        run_id: "run-fixture".to_string(),
        session_id: "session-fixture".to_string(),
        turn_id: None,
        attempt_id: "attempt-bind-1".to_string(),
        request_message_ids: Vec::new(),
        task_ids: Vec::new(),
        runtime_id: "openai.codex".to_string(),
        mode: "app-server".to_string(),
        context_identity_ref: "context-fixture".to_string(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    BackendSpawnRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-bind-1".to_string(),
        scope: scope.clone(),
        reason_code: "reason-bind-1".to_string(),
        work,
        parent_tree: None,
        version: LaunchVersionIdentity {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-bind-1".to_string(),
            scope: scope.clone(),
            reason_code: "reason-bind-1".to_string(),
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
            integrity_evidence: IntegrityEvidence::PublishedVerified(
                PublishedVerificationEvidence {
                    algorithm: "test-only-catalog-evidence".into(),
                    result: true,
                    evidence_ref: "verification-fixture".into(),
                },
            ),
        },
        lease: InstallationLease {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-bind-1".to_string(),
            scope: scope.clone(),
            reason_code: "reason-bind-1".to_string(),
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
            request_id: "req-bind-1".to_string(),
            scope: scope.clone(),
            reason_code: "reason-bind-1".to_string(),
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
            sign_in_store_access_ref: "sign-in-fixture".to_string(),
            install_identity: "install-fixture".to_string(),
            env_name_allowlist: Vec::new(),
            secret_ref_names: Vec::new(),
            network: NetworkPolicy {
                mode: NetworkMode::Allowlist,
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

#[test]
fn win_mxc_bind_accepts_catalog_refs_and_refuses_mutated_ref() {
    let factory = WinMxcRetainedFactory::default();
    let request = catalog_request();
    let owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner> =
        Arc::new(FixtureLaunchOwner {
            work: request.work.clone(),
            lease_id: request.lease.lease_id.clone(),
        });
    let process: Arc<dyn ProcessPort> = Arc::new(FixtureCancellationPort);
    factory
        .bind(&request, owner.clone(), process.clone())
        .expect("planner catalog refs bind");

    let mut mutated = request.clone();
    mutated.profile_ref.push('x');
    let error = factory
        .bind(&mutated, owner.clone(), process.clone())
        .err()
        .expect("mutated profile_ref refuses");
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("retained_bind_mismatch".to_string()))
    );

    let mut mutated_argv = request.clone();
    mutated_argv.argv_template_ref.push('x');
    let error = factory
        .bind(&mutated_argv, owner.clone(), process.clone())
        .err()
        .expect("mutated argv_template_ref refuses");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("retained_bind_mismatch".to_string()))
    );

    let mut empty = request.clone();
    empty.profile_ref.clear();
    let error = factory
        .bind(&empty, owner, process)
        .err()
        .expect("empty profile_ref refuses");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("retained_bind_missing_refs".to_string()))
    );
}

#[cfg(target_os = "linux")]
#[test]
fn retained_backend_default_refuses_unverified_mxc_launch() {
    use wefton_contracts::platform_policy_records::LaunchVersionEvidence;
    use wefton_contracts::platform_records::{SpawnControlAvailability, StartedTree};
    use wefton_contracts::platform_tree_records::{AssignmentStatus, SupervisionMechanism};
    use wefton_execution_ports::isolation_backend::RetainedBackend;
    use wefton_isolation_backends::linux_bubblewrap::BubblewrapBackend;

    let mut request = catalog_request();
    let now = std::time::SystemTime::now();
    request.policy.version_evidence = Some(LaunchVersionEvidence {
        runtime_id: request.runtime_id.clone(),
        runtime_version: request.version.selected_version.clone(),
        schema_hash: "fixture-schema".into(),
        binary_hash: "fixture-binary".into(),
        evidence_ref: "fixture-evidence".into(),
        expires_at: now + std::time::Duration::from_secs(60),
    });
    let started = StartedTree {
        interface_revision: request.interface_revision.clone(),
        schema_version: request.schema_version,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        reason_code: request.reason_code.clone(),
        work: request.work.clone(),
        tree: ProcessTreeIdentity {
            interface_revision: request.interface_revision.clone(),
            schema_version: request.schema_version,
            request_id: request.request_id.clone(),
            scope: request.scope.clone(),
            reason_code: request.reason_code.clone(),
            tree_id: "fixture-job".into(),
            work_identity_ref: request.work.attempt_id.clone(),
            owner_epoch: request.work.owner_epoch,
            boot_identity: "fixture-boot".into(),
            root_pid: 42,
            root_start_identity: "fixture-start".into(),
            supervision_ref: "fixture-job".into(),
            supervision_mechanism: SupervisionMechanism::Job,
            assignment_status: AssignmentStatus::Verified,
            mechanism_evidence_ref: "fixture-assignment".into(),
            lifecycle_claim_ref: request.lease.lease_id.clone(),
            backend_invocation_id: "fixture-invocation".into(),
            launch_version_ref: request.lease.version_identity_ref.clone(),
            created_at: now,
            last_verified_at: now,
        },
        selected_version: request.version.clone(),
        effective_policy_revision: request.policy.policy_revision,
        stdio_refs: ["stdin", "stdout", "stderr"].map(str::to_owned).into(),
        spawn_control_ref: None,
        spawn_control_availability: SpawnControlAvailability::Available,
        started_at: now,
    };
    let error = BubblewrapBackend
        .verified_mxc_launch(&request, &started)
        .expect_err("default backend must refuse MXC proof");
    assert_eq!(error.code, ErrorCode::PluginNotReady);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("mxc_launch_proof_unavailable".into()))
    );
}

#[cfg(windows)]
pub(crate) mod live {
    use super::*;
    mod scenario;
    pub(crate) use scenario::Scenario;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::time::Duration;
    use wefton_contracts::platform_records::BackendLaunchResult;
    use wefton_execution_ports::isolation_backend::RetainedBackend;
    use wefton_isolation_backends::win_mxc_os;

    const FIXTURE: &str = r#"
use std::io::{BufRead, Write};
fn main() {
    let argv: Vec<_> = std::env::args().skip(1).collect();
    if argv == ["--descendant"] {
        std::thread::sleep(std::time::Duration::from_secs(3600));
        return;
    }
    assert_eq!(argv, ["-c", "cli_auth_credentials_store=file", "app-server"]);
    let cwd = std::env::current_dir().unwrap();
    let allowed = std::fs::write(cwd.join("inside.txt"), b"inside").is_ok();
    let denied = std::fs::write(cwd.join("../outside/denied.txt"), b"outside").is_err();
    if cwd.join("stall-before-marker").exists() {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
    println!("{allowed}:{denied}");
    std::io::stdout().flush().unwrap();
    for input in std::io::stdin().lock().lines() {
        match input.unwrap().as_str() {
            "finish" => {
                println!("finished");
                eprintln!("original stderr");
                std::process::exit(37);
            }
            "descendant" => {
                let child = std::process::Command::new(std::env::current_exe().unwrap())
                    .arg("--descendant")
                    // The AppContainer may not open NUL. Give the sleeper its own pipes.
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .spawn().unwrap_or_else(|error| {
                        println!("descendant launch failed: {error}");
                        std::process::exit(1)
                    });
                println!("{}", child.id());
                std::io::stdout().flush().unwrap();
            }
            other => panic!("unknown fixture command {other}"),
        }
    }
}
"#;

    #[test]
    fn retained_mxc_proves_exact_launch_and_grants() {
        let scenario = Scenario::new();
        let backend = scenario.bind();
        let started = scenario.started(backend.as_ref());
        assert!(!started.tree.root_start_identity.is_empty());
        let proof = backend
            .verified_mxc_launch(&scenario.request, &started)
            .unwrap();
        assert_eq!(
            proof.cwd.canonicalize().unwrap(),
            scenario.dir.0.join("data/work with spaces 測試")
        );
        let mut wrong = started.clone();
        wrong.effective_policy_revision += 1;
        assert_eq!(
            backend
                .verified_mxc_launch(&scenario.request, &wrong)
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
        let mut wrong = started.clone();
        wrong.stdio_refs.swap(0, 1);
        assert_eq!(
            backend
                .verified_mxc_launch(&scenario.request, &wrong)
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
        let mut wrong = scenario.request.clone();
        wrong.lease.owner_epoch += 1;
        assert_eq!(
            backend
                .verified_mxc_launch(&wrong, &started)
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
        let mut wrong_refs = started.stdio_refs.clone();
        wrong_refs.swap(1, 2);
        assert_eq!(
            backend
                .take_stdio(&scenario.request, &started.tree, &wrong_refs)
                .err()
                .unwrap()
                .code,
            ErrorCode::InvalidInput
        );
        let mut child = backend
            .take_stdio(&scenario.request, &started.tree, &started.stdio_refs)
            .unwrap();
        assert_eq!(child.tree, started.tree);
        let (send, recv) = std::sync::mpsc::channel();
        let out = std::thread::spawn(move || {
            let mut reader = BufReader::new(child.stdout);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            send.send(line).unwrap();
            reader
        });
        assert_eq!(
            recv.recv_timeout(Duration::from_secs(60)).unwrap().trim(),
            "true:true"
        );
        assert_eq!(
            std::fs::read(scenario.dir.0.join("data/work with spaces 測試/inside.txt")).unwrap(),
            b"inside"
        );
        assert!(!scenario.dir.0.join("data/outside/denied.txt").exists());
        assert_eq!(
            backend
                .take_stdio(&scenario.request, &started.tree, &started.stdio_refs)
                .err()
                .unwrap()
                .code,
            ErrorCode::PluginNotReady
        );
        assert!(matches!(
            backend.spawn(&scenario.request),
            BackendLaunchResult::Refused(_)
        ));
        child.stdin.write_all(b"finish\n").unwrap();
        child.stdin.flush().unwrap();
        let exit = scenario
            .process
            .wait_exit(&started.tree, &scenario.request.deadline)
            .unwrap()
            .unwrap();
        assert_eq!(exit.exit_code, Some(37));
        let mut stderr = String::new();
        child.stderr.read_to_string(&mut stderr).unwrap();
        assert_eq!(stderr.trim(), "original stderr");
        let mut stdout = String::new();
        out.join().unwrap().read_to_string(&mut stdout).unwrap();
        assert_eq!(stdout.trim(), "finished");
        backend.close(&scenario.request, &started.tree).unwrap();
        assert!(win_mxc_os::no_leftovers(&started.tree.tree_id));
    }

    #[test]
    fn retained_mxc_rejects_wrong_executable_digest_before_start() {
        let mut scenario = Scenario::new();
        scenario
            .request
            .policy
            .version_evidence
            .as_mut()
            .unwrap()
            .binary_hash = "f".repeat(64);
        let backend = scenario.bind();
        let BackendLaunchResult::Refused(error) = backend.spawn(&scenario.request) else {
            panic!("unverified executable must refuse");
        };
        // Bytes other than the admitted ones are a runtime file changed since admission,
        // refused by name.
        assert_eq!(
            error.message_args.get("reason"),
            Some(&JsonValue::String("runtime_identity_changed".into()))
        );
        assert!(
            matches!(error.message_args.get("path"), Some(JsonValue::String(path)) if !path.is_empty()),
            "{error:?}"
        );
        assert!(
            !scenario
                .dir
                .0
                .join("data/work with spaces 測試/inside.txt")
                .exists()
        );
    }

    #[test]
    fn retained_mxc_stop_requires_whole_job_confirmation() {
        let scenario = Scenario::new();
        let backend = scenario.bind();
        let started = scenario.started(backend.as_ref());
        let mut expired = scenario.request.clone();
        expired.deadline.remaining_ms = 0;
        let error = backend.stop(&expired, &started.tree).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("cleanup_unconfirmed".into()))
        );
        assert!(
            scenario
                .process
                .wait_exit(&started.tree, &expired.deadline)
                .unwrap()
                .is_none()
        );
        let mut wrong = started.tree.clone();
        wrong.root_start_identity.push('x');
        assert!(backend.close(&scenario.request, &wrong).is_err());
        backend.stop(&scenario.request, &started.tree).unwrap();
        let exit = scenario
            .process
            .wait_exit(&started.tree, &scenario.request.deadline)
            .unwrap()
            .unwrap();
        assert_eq!(exit.exit_code, Some(1));
        backend.close(&scenario.request, &started.tree).unwrap();
        backend.close(&scenario.request, &started.tree).unwrap();
        assert!(win_mxc_os::no_leftovers(&started.tree.tree_id));
    }

    #[test]
    #[ignore = "requires the opt-in wefton-process/test-runtime Windows adapter"]
    fn retained_mxc_rechecks_same_job_before_releasing_lease() {
        use wefton_contracts::platform_tree_records::TreeCloseStatus;

        let case = "job-query-once";
        if std::env::var("WEFTON_TEST_MXC_OS_CASE").as_deref() != Ok(case) {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "win_mxc_retained_acceptance::live::retained_mxc_rechecks_same_job_before_releasing_lease",
                    "--include-ignored",
                    "--nocapture",
                ])
                .env("WEFTON_TEST_MXC_OS_CASE", case)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert!(output.status.success(), "{stdout}\n{stderr}");
            assert!(
                stdout.contains("test result: ok. 1 passed; 0 failed"),
                "the child must run exactly one test: {stdout}\n{stderr}",
            );
            return;
        }

        let scenario = Scenario::new();
        let released = Arc::new(std::sync::Mutex::new(Vec::new()));
        let receipts = Arc::clone(&released);
        let backend = scenario.bind_with(WinMxcRetainedFactory::with_lease_release(Arc::new(
            move |lease, tree, proof| {
                receipts.lock().unwrap().push((
                    lease.lease_id.clone(),
                    tree.clone(),
                    proof.status.clone(),
                ));
                Ok(true)
            },
        )));
        let started = scenario.started(backend.as_ref());
        let first = backend.close(&scenario.request, &started.tree);
        assert_eq!(
            first
                .expect_err("failed Job query certified closure")
                .details
                .get("reason"),
            Some(&JsonValue::String("retained_close_unconfirmed".into()))
        );
        assert!(released.lock().unwrap().is_empty());
        let mut live_check = scenario.request.deadline.clone();
        live_check.remaining_ms = 100;
        assert!(
            scenario
                .process
                .wait_exit(&started.tree, &live_check)
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            backend.spawn(&scenario.request),
            BackendLaunchResult::Refused(_)
        ));

        backend.close(&scenario.request, &started.tree).unwrap();
        assert_eq!(
            *released.lock().unwrap(),
            [(
                scenario.request.lease.lease_id.clone(),
                started.tree.clone(),
                TreeCloseStatus::VerifiedDead,
            )]
        );
        assert!(win_mxc_os::no_leftovers(&started.tree.tree_id));
    }

    #[test]
    fn retained_mxc_close_confirms_the_live_descendant() {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows::Win32::System::JobObjects::IsProcessInJob;
        use windows::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
            WaitForSingleObject,
        };

        let scenario = Scenario::new();
        let backend = scenario.bind_concrete();
        let started = scenario.started(backend.as_ref());
        let mut child = backend
            .take_stdio(&scenario.request, &started.tree, &started.stdio_refs)
            .unwrap();
        let (send, recv) = std::sync::mpsc::channel();
        let out = std::thread::spawn(move || {
            let mut lines = BufReader::new(child.stdout).lines();
            send.send(lines.next().unwrap().unwrap()).unwrap();
            send.send(lines.next().unwrap().unwrap()).unwrap();
        });
        assert_eq!(
            recv.recv_timeout(Duration::from_secs(60)).unwrap(),
            "true:true"
        );
        child.stdin.write_all(b"descendant\n").unwrap();
        child.stdin.flush().unwrap();
        let line = recv.recv_timeout(Duration::from_secs(60)).unwrap();
        let pid = line.parse().unwrap_or_else(|_| panic!("{line}"));
        out.join().unwrap();
        // SAFETY: OpenProcess uses the fixture's reported pid for an
        #[allow(unsafe_code)]
        let descendant = unsafe {
            let handle = OpenProcess(
                PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                false,
                pid,
            )
            .unwrap();
            OwnedHandle::from_raw_handle(handle.0)
        };
        let mut in_job = windows::core::BOOL(0);
        #[allow(unsafe_code)]
        unsafe {
            IsProcessInJob(HANDLE(descendant.as_raw_handle()), None, &mut in_job).unwrap();
        }
        assert!(in_job.as_bool());
        assert!(
            backend
                .job_members(&scenario.request, &started.tree)
                .unwrap()
                .contains(&pid)
        );
        let wait = |ms| {
            // SAFETY: the independently owned handle stays live.
            #[allow(unsafe_code)]
            unsafe {
                WaitForSingleObject(HANDLE(descendant.as_raw_handle()), ms)
            }
        };
        assert_eq!(wait(0), WAIT_TIMEOUT, "descendant started before close");
        let mut expired = scenario.request.clone();
        expired.deadline.remaining_ms = 0;
        assert!(backend.close(&expired, &started.tree).is_err());
        assert_eq!(
            wait(0),
            WAIT_TIMEOUT,
            "expired close cannot publish confirmed death"
        );
        backend.close(&scenario.request, &started.tree).unwrap();
        assert_eq!(wait(0), WAIT_OBJECT_0, "confirmed close covers descendants");
    }

    #[test]
    fn retained_mxc_read_only_work_grant_denies_write() {
        let mut scenario = Scenario::new();
        scenario.request.policy.work_access = "ro".into();
        let backend = scenario.bind();
        let started = scenario.started(backend.as_ref());
        let child = backend
            .take_stdio(&scenario.request, &started.tree, &started.stdio_refs)
            .unwrap();
        let (send, recv) = std::sync::mpsc::channel();
        let out = std::thread::spawn(move || {
            let mut line = String::new();
            BufReader::new(child.stdout).read_line(&mut line).unwrap();
            send.send(line).unwrap();
        });
        assert_eq!(
            recv.recv_timeout(Duration::from_secs(60)).unwrap().trim(),
            "false:true"
        );
        out.join().unwrap();
        backend.close(&scenario.request, &started.tree).unwrap();
    }
}
