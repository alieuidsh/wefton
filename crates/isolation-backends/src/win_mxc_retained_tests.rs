use super::*;
use std::collections::BTreeMap;
use wefton_contracts::platform_policy_records::{
    EffectivePolicy, InstallationLease, IntegrityEvidence, LaunchVersionIdentity, LeasePurpose,
    NetworkMode, NetworkPolicy,
};
use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline, PlatformScope};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseRequest, TreeCloseResult,
    TreeLivenessRequest, TreeLivenessResult, WorkIdentity,
};
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};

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

struct FakeProcess;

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
                wefton_contracts::platform_policy_records::PublishedVerificationEvidence {
                    algorithm: "ed25519-fixture".into(),
                    result: true,
                    evidence_ref: "fixture-signed".into(),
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
fn retained_backend_spawn_delegates_off_windows() {
    if cfg!(target_os = "windows") {
        return;
    }
    let request = catalog_request();
    let owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner> =
        Arc::new(FakeOwner {
            work: request.work.clone(),
            lease_id: request.lease.lease_id.clone(),
        });
    let process: Arc<dyn ProcessPort> = Arc::new(FakeProcess);
    let backend = WinMxcRetainedFactory::default()
        .bind(&request, owner, process)
        .expect("planner catalog refs bind");
    match backend.spawn(&request) {
        BackendLaunchResult::Refused(_) => {}
        BackendLaunchResult::Started(_)
        | BackendLaunchResult::Attached(_)
        | BackendLaunchResult::Pending(_) => {
            panic!("off-windows spawn must refuse without launching")
        }
    }
}

#[test]
fn retained_start_config_defaults_to_order_caps_without_launch_time() {
    let config = RetainedStartConfig::default_config();
    assert_eq!(config.job_limits().cpu_rate_basis_points, 1250);
    assert!(config.effective_launch_time.is_none());
    let rate_zero = RetainedStartConfig::default().with_cpu_rate_basis_points(0);
    assert_eq!(rate_zero.job_limits().cpu_rate_basis_points, 0);
    assert_eq!(
        rate_zero
            .with_cpu_rate_basis_points(625)
            .job_limits()
            .cpu_rate_basis_points,
        625
    );
}

#[test]
fn retained_evidence_ref_names_the_actual_job_caps() {
    let limits = wefton_process::win_process::JobLimits {
        max_active_processes: 32,
        job_memory_bytes: 2_147_483_648,
        cpu_rate_basis_points: 1250,
    };
    let evidence = retained_evidence_ref(&limits);
    assert!(evidence.contains("kill-on-close"), "{evidence}");
    assert!(evidence.contains("maxproc:32"), "{evidence}");
    assert!(evidence.contains("jobmem:2147483648"), "{evidence}");
    assert!(evidence.contains("cpu_bps:1250"), "{evidence}");
    let custom = wefton_process::win_process::JobLimits {
        max_active_processes: 8,
        job_memory_bytes: 1_073_741_824,
        cpu_rate_basis_points: 625,
    };
    assert_eq!(
        retained_evidence_ref(&custom),
        "jobobject-nested-assign+kill-on-close+maxproc:8+jobmem:1073741824+cpu_bps:625",
    );
}

#[test]
fn retained_stdio_refs_are_scoped_and_distinct() {
    let first = retained_stdio_ref("tree-1", 0, 1);
    let second = retained_stdio_ref("tree-1", 1, 1);
    let other = retained_stdio_ref("tree-2", 0, 1);
    assert_ne!(first, second);
    assert_ne!(first, other);
    assert!(first.starts_with("winmxc-stdio:tree-1:0:"));
    assert_eq!(first.len(), "winmxc-stdio:tree-1:0:".len() + 16);
}

#[test]
fn win_mxc_bind_accepts_catalog_refs_and_refuses_mutated_ref() {
    let factory = WinMxcRetainedFactory::default();
    let request = catalog_request();
    let owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner> =
        Arc::new(FakeOwner {
            work: request.work.clone(),
            lease_id: request.lease.lease_id.clone(),
        });
    let process: Arc<dyn ProcessPort> = Arc::new(FakeProcess);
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

#[test]
fn win_mxc_bind_sealed_carries_plan_owners_and_launch_time() {
    let request = catalog_request();
    let owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner> =
        Arc::new(FakeOwner {
            work: request.work.clone(),
            lease_id: request.lease.lease_id.clone(),
        });
    let process: Arc<dyn ProcessPort> = Arc::new(FakeProcess);
    let at = std::time::SystemTime::UNIX_EPOCH
        .checked_add(std::time::Duration::from_secs(1_700_000_000))
        .expect("launch time fits");
    let config = RetainedStartConfig::default_config()
        .with_cpu_rate_basis_points(625)
        .with_effective_launch_time(at)
        .attach_owner(Arc::new(7u32));
    WinMxcRetainedFactory::default()
        .bind_sealed(&request, owner, process, config)
        .expect("sealed bind accepts plan owners and launch time");
}

fn fixture_tree(request: &BackendSpawnRequest) -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: request.request_id.clone(),
        scope: request.scope.clone(),
        reason_code: request.reason_code.clone(),
        tree_id: "tree-fixture".to_string(),
        work_identity_ref: request.work.attempt_id.clone(),
        owner_epoch: request.work.owner_epoch,
        boot_identity: "windows-mxc".to_string(),
        root_pid: 4242,
        root_start_identity: "99".to_string(),
        supervision_ref: "win-job".to_string(),
        supervision_mechanism: SupervisionMechanism::Job,
        assignment_status: AssignmentStatus::Verified,
        mechanism_evidence_ref: "evidence-fixture".to_string(),
        lifecycle_claim_ref: request.lease.lease_id.clone(),
        backend_invocation_id: request.request_id.clone(),
        launch_version_ref: request.lease.version_identity_ref.clone(),
        created_at: SystemTime::UNIX_EPOCH,
        last_verified_at: SystemTime::UNIX_EPOCH,
    }
}

fn fixture_slot(request: &BackendSpawnRequest) -> RetainedSlot {
    RetainedSlot {
        process: Arc::new(FakeProcess),
        config: RetainedStartConfig::default_config(),
        start: None,
        closed_tree: None,
        owner: None,
        bound: BoundRequest::capture(request),
    }
}

fn take_err(
    backend: &Arc<dyn wefton_execution_ports::isolation_backend::RetainedBackend>,
    request: &BackendSpawnRequest,
    tree: &ProcessTreeIdentity,
    refs: &[String],
) -> WeftonError {
    match backend.take_stdio(request, tree, refs) {
        Err(error) => error,
        Ok(_) => panic!("take must refuse this input"),
    }
}

#[test]
fn spawn_binding_enforces_each_pinned_record() {
    let request = catalog_request();
    let bound = BoundRequest::capture(&request);
    assert!(spawn_binding_reason(&bound, &request).is_none());
    let mut work = request.clone();
    work.work.attempt_id = "attempt-forged".to_string();
    assert_eq!(
        spawn_binding_reason(&bound, &work),
        Some("retained_spawn_work_mismatch")
    );
    let mut lease = request.clone();
    lease.lease.lease_id = "lease-forged".to_string();
    assert_eq!(
        spawn_binding_reason(&bound, &lease),
        Some("retained_spawn_lease_mismatch")
    );
    let mut version = request.clone();
    version.version.selected_version = "9.9.9-forged".to_string();
    assert_eq!(
        spawn_binding_reason(&bound, &version),
        Some("retained_spawn_version_mismatch")
    );
    let mut policy = request.clone();
    policy.policy.policy_revision = 4242;
    assert_eq!(
        spawn_binding_reason(&bound, &policy),
        Some("retained_spawn_policy_mismatch")
    );
}

#[test]
fn lifecycle_binding_checks_lease_and_owner_epoch() {
    let request = catalog_request();
    let bound = BoundRequest::capture(&request);
    let tree = fixture_tree(&request);
    assert!(lifecycle_binding_ok(
        &request,
        &request.request_id,
        &tree,
        &bound
    ));
    let mut lease = request.clone();
    lease.lease.lease_id = "lease-forged".to_string();
    assert!(!lifecycle_binding_ok(
        &lease,
        &request.request_id,
        &tree,
        &bound
    ));
    let mut epoch = request.clone();
    epoch.work.owner_epoch = request.work.owner_epoch + 1;
    assert!(!lifecycle_binding_ok(
        &epoch,
        &request.request_id,
        &tree,
        &bound
    ));
    let mut attempt = request.clone();
    attempt.work.attempt_id = "attempt-forged".to_string();
    assert!(!lifecycle_binding_ok(
        &attempt,
        &request.request_id,
        &tree,
        &bound
    ));
    let mut scope = request.clone();
    scope.scope.project_id = Some("opposite-project".to_string());
    assert!(!lifecycle_binding_ok(
        &scope,
        &request.request_id,
        &tree,
        &bound
    ));
    let mut version = request.clone();
    version.version.install_id = "install-forged".to_string();
    assert!(!lifecycle_binding_ok(
        &version,
        &request.request_id,
        &tree,
        &bound
    ));
    let mut policy = request.clone();
    policy.policy.policy_revision = 4242;
    assert!(!lifecycle_binding_ok(
        &policy,
        &request.request_id,
        &tree,
        &bound
    ));
    assert!(!lifecycle_binding_ok(&request, "req-forged", &tree, &bound));
}

#[test]
fn spawn_gate_covers_cancel_and_expiry() {
    let now = SystemTime::UNIX_EPOCH
        .checked_add(Duration::from_secs(1_700_000_000))
        .unwrap();
    let mut deadline = PlatformDeadline {
        operation_id: "op-spawn-1".to_string(),
        phase: "spawn".to_string(),
        remaining_ms: 10_000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    };
    assert!(spawn_gate(Ok(false), &deadline, Duration::from_millis(0), now).is_none());
    let cancelled = spawn_gate(Ok(true), &deadline, Duration::from_millis(0), now).unwrap();
    assert_eq!(cancelled.reason, "retained_spawn_cancelled");
    assert_eq!(
        cancelled.class,
        wefton_contracts::platform_records::PlatformErrorClass::InvalidInput
    );
    let unchecked = spawn_gate(Err(()), &deadline, Duration::from_millis(0), now).unwrap();
    assert_eq!(unchecked.reason, "retained_cancel_unchecked");
    let expired = spawn_gate(Ok(false), &deadline, Duration::from_millis(10_000), now).unwrap();
    assert_eq!(expired.reason, "launch_deadline");
    assert_eq!(
        expired.class,
        wefton_contracts::platform_records::PlatformErrorClass::Deadline
    );
    deadline.remaining_ms = 0;
    assert!(spawn_gate(Ok(false), &deadline, Duration::from_millis(0), now).is_some());
}

#[test]
fn launch_uses_its_own_cap_and_both_caller_bounds() {
    let start = Instant::now();
    let now = SystemTime::UNIX_EPOCH;
    let mut deadline = catalog_request().deadline;
    deadline.remaining_ms = 4_000;
    assert_eq!(
        launch_end(start, &deadline, now),
        start + Duration::from_secs(4)
    );
    deadline.remaining_ms = u64::MAX;
    assert_eq!(
        launch_end(start, &deadline, now),
        start + Duration::from_millis(crate::win_mxc_plan::LAUNCH_CONTROL_BOUND_MS)
    );
    deadline.absolute_not_after_utc = Some(now + Duration::from_secs(2));
    assert_eq!(
        launch_end(start, &deadline, now),
        start + Duration::from_secs(2)
    );
    assert_eq!(
        launch_end(start, &deadline, now + Duration::from_secs(3)),
        start
    );
}

#[test]
fn a_slow_launch_keeps_time_and_a_hung_one_runs_out() {
    let wall = SystemTime::UNIX_EPOCH;
    let mut deadline = catalog_request().deadline;
    deadline.remaining_ms = u64::MAX;
    deadline.absolute_not_after_utc = None;
    let now = Instant::now();
    let began = |secs| now.checked_sub(Duration::from_secs(secs)).expect("uptime");
    assert!(
        launch_end(began(12), &deadline, wall) > now,
        "a 12 s launch still has time"
    );
    assert!(
        launch_end(began(31), &deadline, wall) <= now,
        "a hung launch is refused"
    );
}

#[test]
fn bounded_end_respects_the_caller_deadline() {
    let deadline = PlatformDeadline {
        operation_id: "op-stop-1".to_string(),
        phase: "stop".to_string(),
        remaining_ms: 10_000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    };
    let before = Instant::now();
    let budget = bounded_end(&deadline).saturating_duration_since(before);
    assert!(budget >= Duration::from_millis(4_995), "{budget:?}");
    assert!(budget <= Duration::from_millis(6_000), "{budget:?}");
    let tight = PlatformDeadline {
        remaining_ms: 100,
        ..deadline
    };
    let before = Instant::now();
    let budget = bounded_end(&tight).saturating_duration_since(before);
    assert!(budget >= Duration::from_millis(95), "{budget:?}");
    assert!(budget <= Duration::from_millis(1_000), "{budget:?}");
}

#[test]
fn lock_slot_before_times_out_on_a_held_mutex() {
    let request = catalog_request();
    let slot = Mutex::new(fixture_slot(&request));
    let held = slot.lock().unwrap();
    let error = match lock_slot_before(&slot, Instant::now() + Duration::from_millis(50)) {
        Err(error) => error,
        Ok(_) => panic!("a held mutex must time out"),
    };
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("retained_owner_unavailable".to_string()))
    );
    drop(held);
    assert!(lock_slot_before(&slot, Instant::now() + Duration::from_secs(60)).is_ok());
}

#[test]
fn off_windows_spawn_refuses_a_mutated_binding_before_delegating() {
    if cfg!(target_os = "windows") {
        return;
    }
    let mut request = catalog_request();
    request.policy.network.mode = NetworkMode::None;
    let owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner> =
        Arc::new(FakeOwner {
            work: request.work.clone(),
            lease_id: request.lease.lease_id.clone(),
        });
    let backend = WinMxcRetainedFactory::default()
        .bind(&request, owner, Arc::new(FakeProcess))
        .expect("catalog refs bind");
    let mut forged = request.clone();
    forged.lease.lease_id = "lease-forged".to_string();
    match backend.spawn(&forged) {
        BackendLaunchResult::Refused(error) => {
            assert_eq!(
                error.message_args.get("reason"),
                Some(&JsonValue::String(
                    "retained_spawn_lease_mismatch".to_string()
                ))
            );
        }
        other => panic!("mutated lease must refuse before delegating, got {other:?}"),
    }
    match backend.spawn(&request) {
        BackendLaunchResult::Refused(error) => {
            assert_eq!(
                error.message_args.get("reason"),
                Some(&JsonValue::String("windows_only".to_string()))
            );
        }
        other => panic!("matching request still delegates off Windows, got {other:?}"),
    }
}

#[test]
fn off_windows_lifecycle_rejects_a_mutated_binding() {
    if cfg!(target_os = "windows") {
        return;
    }
    let request = catalog_request();
    let owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner> =
        Arc::new(FakeOwner {
            work: request.work.clone(),
            lease_id: request.lease.lease_id.clone(),
        });
    let backend = WinMxcRetainedFactory::default()
        .bind(&request, owner, Arc::new(FakeProcess))
        .expect("catalog refs bind");
    let tree = fixture_tree(&request);
    let mut forged = request.clone();
    forged.work.owner_epoch = request.work.owner_epoch + 1;
    for error in [
        backend.stop(&forged, &tree).unwrap_err(),
        backend.close(&forged, &tree).unwrap_err(),
        take_err(&backend, &forged, &tree, &["a".to_string()]),
    ] {
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(
            error.details.get("reason"),
            Some(&JsonValue::String("retained_tree_mismatch".to_string()))
        );
    }
    backend.stop(&request, &tree).expect("stop stays a no-op");
    backend.close(&request, &tree).expect("close stays a no-op");
    let error = take_err(&backend, &request, &tree, &["a".to_string()]);
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("exec_needs_retained_tree".to_string()))
    );
}

#[test]
fn finish_close_profile_preserves_start_when_delete_fails() {
    let request = catalog_request();
    let mut slot = fixture_slot(&request);
    let error = finish_close_profile(&mut slot, |_| true).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    let owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner> =
        Arc::new(FakeOwner {
            work: request.work.clone(),
            lease_id: request.lease.lease_id.clone(),
        });
    slot.start = Some(RetainedStart {
        request_id: request.request_id.clone(),
        tree: fixture_tree(&request),
        stdio_refs: ["a".to_string(), "b".to_string(), "c".to_string()],
        taken: true,
        os: None,
        #[cfg(windows)]
        workspace: None,
        owner,
        extra_owners: Vec::new(),
        bound: BoundRequest::capture(&request),
        profile_tag: "tag-fixture".to_string(),
        #[cfg(windows)]
        owned_cleanup_unconfirmed: false,
    });
    let error = finish_close_profile(&mut slot, |_| false).unwrap_err();
    assert_eq!(error.code, ErrorCode::IoError);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "retained_profile_cleanup_unconfirmed".to_string()
        ))
    );
    assert!(slot.start.is_some(), "failed cleanup stays retryable");
    finish_close_profile(&mut slot, |tag| {
        assert_eq!(tag, "tag-fixture");
        true
    })
    .expect("retry deletes the profile");
    assert!(slot.start.is_none());
}

#[test]
fn retained_errors_render_bilingually_with_a_stable_reason() {
    for (error, english) in [
        (conflict("retained_tree_mismatch"), "retained tree conflict"),
        (
            unconfirmed("retained_close_unconfirmed"),
            "retained tree unconfirmed",
        ),
        (refusal("retained_bind_mismatch"), "retained bind refused"),
    ] {
        let (head, tail) = error
            .message
            .split_once(" / ")
            .expect("display message carries both languages");
        assert!(head.contains(english), "{}", error.message);
        assert!(
            tail.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)),
            "{}",
            error.message
        );
    }
    assert_eq!(
        conflict("retained_tree_mismatch").details.get("reason"),
        Some(&JsonValue::String("retained_tree_mismatch".to_string()))
    );
    assert_eq!(
        unconfirmed("retained_close_unconfirmed")
            .details
            .get("reason"),
        Some(&JsonValue::String("retained_close_unconfirmed".to_string()))
    );
    assert_eq!(
        refusal("retained_bind_mismatch").details.get("reason"),
        Some(&JsonValue::String("retained_bind_mismatch".to_string()))
    );
}

#[test]
fn bind_concrete_returns_an_inspectable_backend() {
    let request = catalog_request();
    let owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner> =
        Arc::new(FakeOwner {
            work: request.work.clone(),
            lease_id: request.lease.lease_id.clone(),
        });
    let backend = WinMxcRetainedFactory::default()
        .bind_concrete(&request, owner, Arc::new(FakeProcess))
        .expect("catalog refs bind");
    assert_eq!(backend.runtime_id(), "openai.codex");
    assert_eq!(backend.mode(), "app-server");
    if cfg!(target_os = "windows") {
        return;
    }
    let error = backend
        .job_snapshot(&request, &fixture_tree(&request))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("windows_only".to_string()))
    );
}

#[cfg(windows)]
#[test]
fn winlift_retained_owned_profile_and_job_close() {
    use crate::win_mxc_os::{
        AccessClass, SpaceRoot, SpaceSpec, capture_identity, current_owner_identity, no_leftovers,
    };
    use wefton_execution_ports::isolation_backend::RetainedBackend;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let data = std::env::temp_dir().join(format!(
        "wefton-retained-owned-{}-{nonce}",
        std::process::id()
    ));
    let root = data.join("worker");
    std::fs::create_dir_all(&root).expect("owned scratch root");
    let mut request = catalog_request();
    request.policy.network.mode = NetworkMode::Full;
    request.policy.network.domain_policy_ref = Some("signed-endpoints-fixture".to_string());
    let system = std::env::var_os("SystemRoot").expect("SystemRoot");
    request.version.canonical_executable_identity = std::path::Path::new(&system)
        .join("System32")
        .join("cmd.exe")
        .to_string_lossy()
        .into_owned();
    request.policy.approved_root_identities = vec![root.to_string_lossy().into_owned()];
    let space = SpaceSpec {
        profile_name: String::new(),
        sid: Vec::new(),
        roots: vec![SpaceRoot {
            path: root.clone(),
            identity: capture_identity(&root).expect("scratch identity"),
            access: AccessClass::ReadWrite,
        }],
        owner: current_owner_identity().expect("live owner identity"),
        space_id: "space-fixture".into(),
        run_id: request.work.run_id.clone(),
        attempt_id: request.work.attempt_id.clone(),
        data_root: data.clone(),
    };
    let owner = Arc::new(FakeOwner {
        work: request.work.clone(),
        lease_id: request.lease.lease_id.clone(),
    });
    let mut foreign = space.clone();
    foreign.attempt_id = "foreign-attempt".into();
    let foreign_bind = WinMxcRetainedFactory::default().bind_sealed_concrete(
        &request,
        owner.clone(),
        Arc::new(FakeProcess),
        RetainedStartConfig::default().with_owned_space(foreign, false),
    );
    assert_eq!(
        foreign_bind.unwrap_err().details.get("reason"),
        Some(&JsonValue::String("retained_bind_space_mismatch".into()))
    );
    let backend = WinMxcRetainedFactory::default()
        .bind_sealed_concrete(
            &request,
            owner,
            Arc::new(FakeProcess),
            RetainedStartConfig::default().with_owned_space(space, false),
        )
        .expect("bind checked space");
    let launch = backend.spawn(&request);
    let BackendLaunchResult::Started(start) = launch else {
        panic!("owned retained launch refused: {launch:?}");
    };
    let (profile, ledger) = {
        let slot = backend.slot.lock().expect("slot");
        let job = &slot.start.as_ref().unwrap().os.as_ref().unwrap().job;
        let RetainedJob::Owned(owner) = job else {
            panic!("sealed launch lost custody of the owned Job");
        };
        assert!(owner.job().teardown_id().is_some());
        (
            owner.grants().spec().profile_name.clone(),
            owner.grants().ledger_path().to_path_buf(),
        )
    };
    assert!(ledger.is_file(), "profile/Job proof was recorded");
    let streams = backend
        .take_stdio(&request, &start.tree, &start.stdio_refs)
        .expect("owned stdio");
    let handle = wefton_process::win_process::open_process_wait_handle(start.tree.root_pid)
        .expect("root wait handle");
    backend
        .close(&request, &start.tree)
        .expect("teardown removes the bound profile and grant ledger");
    assert!(handle.signaled(Duration::ZERO));
    assert!(!ledger.exists());
    assert!(no_leftovers(&profile));
    drop(streams);
    std::fs::remove_dir_all(data).expect("remove owned scratch fixture");
}
