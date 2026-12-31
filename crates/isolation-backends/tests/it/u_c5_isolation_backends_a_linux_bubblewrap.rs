use wefton_contracts::platform_policy_records::{
    EffectivePolicy, InstallationLease, IntegrityEvidence, LaunchVersionIdentity, LeasePurpose,
    NetworkMode, NetworkPolicy,
};
use wefton_contracts::platform_records::{
    BackendIntegrationIdentity, BackendLaunchResult, BackendProbeRequest, BackendProbeStatus,
    BackendSpawnRequest, BoundedExecRequest, ClockEvidence, EnforcementCapabilityLevel,
    NetworkApplyRequest, OwnedIdentity, PendingPlatformOperation, PlatformDeadline,
    PlatformErrorClass, PlatformScope,
};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, WorkIdentity,
};
use wefton_execution_ports::isolation_backend::{
    BoundedExecResult, IsolationBackend, NetworkApplyResult,
};
use wefton_isolation_backends::linux_bubblewrap::{
    BubblewrapBackend, RetainedControl, reconcile, retained_controls,
};

fn scope() -> PlatformScope {
    PlatformScope {
        os: "linux".to_string(),
        user_identity: "user-fixture".to_string(),
        data_dir_identity: "data-fixture".to_string(),
        project_id: Some("project-fixture".to_string()),
    }
}

fn deadline(operation_id: &str) -> PlatformDeadline {
    PlatformDeadline {
        operation_id: operation_id.to_string(),
        phase: "fixture".to_string(),
        remaining_ms: 10_000,
        absolute_not_after_utc: None,
        clock_evidence: ClockEvidence::Unconfirmed,
    }
}

fn tree(tree_id: &str) -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-tree-fixture".to_string(),
        scope: scope(),
        reason_code: "reason-tree-fixture".to_string(),
        tree_id: tree_id.to_string(),
        work_identity_ref: "work-ref-fixture".to_string(),
        owner_epoch: 1,
        boot_identity: "boot-fixture".to_string(),
        root_pid: 4242,
        root_start_identity: "start-fixture".to_string(),
        supervision_ref: "supervision-fixture".to_string(),
        supervision_mechanism: SupervisionMechanism::Job,
        assignment_status: AssignmentStatus::NotApplicable,
        mechanism_evidence_ref: "evidence-fixture".to_string(),
        lifecycle_claim_ref: "claim-fixture".to_string(),
        backend_invocation_id: "invocation-fixture".to_string(),
        launch_version_ref: "version-ref-fixture".to_string(),
        created_at: std::time::SystemTime::UNIX_EPOCH,
        last_verified_at: std::time::SystemTime::UNIX_EPOCH,
    }
}

fn work() -> WorkIdentity {
    WorkIdentity {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-spawn-1".to_string(),
        scope: scope(),
        reason_code: "reason-spawn-1".to_string(),
        project_id: "project-fixture".to_string(),
        agent_id: "agent-fixture".to_string(),
        run_id: "run-fixture".to_string(),
        session_id: "session-fixture".to_string(),
        turn_id: None,
        attempt_id: "attempt-spawn-1".to_string(),
        request_message_ids: Vec::new(),
        task_ids: Vec::new(),
        runtime_id: "openai.codex".to_string(),
        mode: "fixture".to_string(),
        context_identity_ref: "context-fixture".to_string(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    }
}

fn version() -> LaunchVersionIdentity {
    LaunchVersionIdentity {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-spawn-1".to_string(),
        scope: scope(),
        reason_code: "reason-spawn-1".to_string(),
        runtime_id: "openai.codex".to_string(),
        mode: "fixture".to_string(),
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
        integrity_evidence: IntegrityEvidence::NotPublished,
    }
}

fn lease() -> InstallationLease {
    InstallationLease {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-spawn-1".to_string(),
        scope: scope(),
        reason_code: "reason-spawn-1".to_string(),
        lease_id: "lease-fixture".to_string(),
        runtime_id: "openai.codex".to_string(),
        install_id: "install-fixture".to_string(),
        version_identity_ref: "version-ref-fixture".to_string(),
        purpose: LeasePurpose::RunUse,
        owner_identity: "owner-fixture".to_string(),
        owner_epoch: 1,
        fencing_revision: 1,
        expires_at_utc: std::time::SystemTime::UNIX_EPOCH,
        operation_id: "op-lease-fixture".to_string(),
    }
}

fn policy(approved_root_identities: Vec<String>) -> EffectivePolicy {
    EffectivePolicy {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-spawn-1".to_string(),
        scope: scope(),
        reason_code: "reason-spawn-1".to_string(),
        actor_ref: "actor-fixture".to_string(),
        authorization_revision: 1,
        policy_revision: 1,
        role: "worker".to_string(),
        work_access: "read-write".to_string(),
        approved_root_identities,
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
            mode: NetworkMode::None,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: std::collections::BTreeMap::new(),
        stop_intent_revision: 0,
    }
}

fn spawn_request(approved_root_identities: Vec<String>) -> BackendSpawnRequest {
    BackendSpawnRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-spawn-1".to_string(),
        scope: scope(),
        reason_code: "reason-spawn-1".to_string(),
        work: work(),
        parent_tree: None,
        version: version(),
        lease: lease(),
        policy: policy(approved_root_identities),
        profile_ref: "profile-fixture".to_string(),
        runtime_id: "openai.codex".to_string(),
        mode: "fixture".to_string(),
        argv_template_ref: "argv-fixture".to_string(),
        transient_input_ref: "input-fixture".to_string(),
        deadline: deadline("op-spawn-1"),
        cancel_ref: "cancel-fixture".to_string(),
        account_login_ref: None,
        model: None,
        effort: None,
        session_id: None,
        compact: false,
    }
}

fn pending_operation(last_owned_identity: Option<OwnedIdentity>) -> PendingPlatformOperation {
    PendingPlatformOperation {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-pending-1".to_string(),
        scope: scope(),
        reason_code: "reason-pending-1".to_string(),
        operation_id: "op-1".to_string(),
        poll_route: "poll-route-1".to_string(),
        reconcile_route: "reconcile-route-1".to_string(),
        attempt_id: "attempt-1".to_string(),
        deadline: deadline("op-1"),
        last_owned_identity,
    }
}

#[test]
fn i02_exec_bounded_untracked_tree_bubblewrap() {
    let request = BoundedExecRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-exec-1".to_string(),
        scope: scope(),
        reason_code: "reason-exec-1".to_string(),
        tree: tree("tree-untracked-1"),
        operation_id: "op-exec-1".to_string(),
        deadline: deadline("op-exec-1"),
    };
    match BubblewrapBackend.exec_bounded(&request) {
        Ok(BoundedExecResult::Refused {
            request_id,
            operation_id,
            tree,
            error,
            ..
        }) => {
            assert_eq!(request_id, "req-exec-1");
            assert_eq!(operation_id, "op-exec-1");
            assert_eq!(tree.tree_id, "tree-untracked-1");
            assert_eq!(error.request_id, "req-exec-1");
            assert!(matches!(error.class, PlatformErrorClass::InvalidInput));
        }
        _ => panic!("expected Ok(Refused) with class invalid_input for an untracked tree"),
    }
}

#[test]
fn i02_spawn_without_approved_root_refused_bubblewrap() {
    let request = spawn_request(Vec::new());
    match BubblewrapBackend.spawn(&request) {
        BackendLaunchResult::Refused(error) => {
            assert!(matches!(error.class, PlatformErrorClass::PolicyDenied));
            assert_eq!(error.request_id, "req-spawn-1");
            assert_eq!(error.reason_code, "reason-spawn-1");
            assert!(!error.retryable);
        }
        _ => {
            panic!("expected Refused with class policy_denied; never Started, Attached or Pending")
        }
    }
}

#[test]
fn spawn_with_approved_root_control_refused_unsupported() {
    let request = spawn_request(vec!["root-fixture-1".to_string()]);
    match BubblewrapBackend.spawn(&request) {
        BackendLaunchResult::Refused(error) => {
            assert!(matches!(error.class, PlatformErrorClass::Unsupported));
            assert_eq!(error.request_id, "req-spawn-1");
        }
        _ => panic!("expected Refused with class unsupported (no launch is specified)"),
    }
}

#[test]
fn network_apply_refused_unsupported() {
    let request = NetworkApplyRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-net-1".to_string(),
        scope: scope(),
        reason_code: "reason-net-1".to_string(),
        policy_revision: 3,
        tree: tree("tree-net-1"),
        deadline: deadline("op-net-1"),
    };
    match BubblewrapBackend.network_apply(&request) {
        Ok(NetworkApplyResult::Refused {
            request_id,
            effective_policy_revision,
            operation_id,
            tree,
            error,
            ..
        }) => {
            assert_eq!(request_id, "req-net-1");
            assert_eq!(effective_policy_revision, 3);
            assert_eq!(operation_id, "op-net-1");
            assert_eq!(tree.tree_id, "tree-net-1");
            assert!(matches!(error.class, PlatformErrorClass::Unsupported));
        }
        _ => panic!("expected Ok(Refused) with class unsupported and nothing applied"),
    }
}

#[test]
fn od_retained_controls_four() {
    assert_eq!(
        retained_controls(),
        vec![
            RetainedControl::NetworkPolicy,
            RetainedControl::ReviewerAccess,
            RetainedControl::SignInIsolation,
            RetainedControl::ResourceLimits,
        ]
    );
}

#[test]
fn s15_reconcile_never_blind_retry() {
    let pending = pending_operation(Some(OwnedIdentity::Tree(Box::new(tree("tree-missing-1")))));
    match reconcile(&pending) {
        Ok(BackendLaunchResult::Pending(next)) => {
            assert_eq!(next.attempt_id, "attempt-1");
            assert_eq!(next.operation_id, "op-1");
            assert_eq!(next.poll_route, "poll-route-1");
            assert_eq!(next.reconcile_route, "reconcile-route-1");
        }
        _ => panic!("expected Ok(Pending) with the same attempt_id and operation_id"),
    }
}

#[test]
fn s15_reconcile_no_identity_not_started() {
    let pending = pending_operation(None);
    match reconcile(&pending) {
        Ok(BackendLaunchResult::Refused(error)) => {
            assert!(matches!(error.class, PlatformErrorClass::Unconfirmed));
            assert_eq!(error.request_id, "req-pending-1");
            assert_eq!(error.phase, "reconcile");
        }
        _ => panic!("expected Ok(Refused) with class unconfirmed; never Started or Attached"),
    }
}

#[test]
fn reconcile_pending_keeps_owned_tree_identity() {
    let pending = pending_operation(Some(OwnedIdentity::Tree(Box::new(tree("tree-missing-1")))));
    match reconcile(&pending) {
        Ok(BackendLaunchResult::Pending(next)) => match next.last_owned_identity {
            Some(OwnedIdentity::Tree(kept)) => {
                assert_eq!(kept.tree_id, "tree-missing-1");
                assert_eq!(kept.root_pid, 4242);
            }
            _ => panic!("expected the owned tree identity to be kept"),
        },
        _ => panic!("expected Ok(Pending)"),
    }
}

fn probe_request() -> BackendProbeRequest {
    BackendProbeRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-probe-1".to_string(),
        scope: PlatformScope {
            os: "linux".to_string(),
            user_identity: "user-fixture".to_string(),
            data_dir_identity: "data-fixture".to_string(),
            project_id: None,
        },
        reason_code: "reason-probe-1".to_string(),
        required_capabilities: vec![
            "NetworkPolicy".to_string(),
            "ReviewerAccess".to_string(),
            "SignInIsolation".to_string(),
            "ResourceLimits".to_string(),
        ],
        integration_identity: BackendIntegrationIdentity {
            backend_id: "linux-bubblewrap".to_string(),
            sdk_or_helper_version: "fixture".to_string(),
            policy_contract_version: "fixture".to_string(),
        },
        deadline: PlatformDeadline {
            operation_id: "op-probe-1".to_string(),
            phase: "probe".to_string(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: "cancel-fixture".to_string(),
    }
}

#[test]
fn i01_probe_header_echo_linux_backends() {
    let request = probe_request();
    if let Ok(result) = BubblewrapBackend.probe(&request) {
        assert_eq!(result.interface_revision, "S15-IF-2");
        assert_eq!(result.schema_version, 1);
        assert_eq!(result.request_id, "req-probe-1");
    }
}

#[test]
fn x_spawn_approved_root_variants_bubblewrap() {
    for roots in [
        vec!["".to_string()],
        vec!["  ".to_string()],
        vec!["/unknown-root".to_string()],
        vec!["/工作".to_string()],
        vec!["/a".to_string(), "/a".to_string()],
    ] {
        let request = spawn_request(roots);
        match BubblewrapBackend.spawn(&request) {
            BackendLaunchResult::Refused(error) => {
                assert!(matches!(error.class, PlatformErrorClass::Unsupported));
                assert_eq!(error.request_id, "req-spawn-1");
            }
            _ => panic!("expected Refused with class unsupported for a non-empty root list"),
        }
    }
}

#[test]
fn od_bwrap_supported_needs_all_controls() {
    let request = probe_request();
    if let Ok(r) = BubblewrapBackend.probe(&request)
        && matches!(&r.status, BackendProbeStatus::Supported)
    {
        for control in retained_controls() {
            let name = match control {
                RetainedControl::NetworkPolicy => "NetworkPolicy",
                RetainedControl::ReviewerAccess => "ReviewerAccess",
                RetainedControl::SignInIsolation => "SignInIsolation",
                RetainedControl::ResourceLimits => "ResourceLimits",
            };
            assert!(r.capabilities.iter().any(|e| {
                e.name == name && matches!(&e.level, EnforcementCapabilityLevel::Native)
            }));
        }
    }
}

#[test]
fn edge_exec_bounded_valid_request_is_refused_invalid_input() {
    let request = BoundedExecRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-exec-2".to_string(),
        scope: scope(),
        reason_code: "reason-exec-2".to_string(),
        tree: tree("tree-valid-1"),
        operation_id: "op-exec-2".to_string(),
        deadline: deadline("op-exec-2"),
    };
    let result = BubblewrapBackend.exec_bounded(&request);
    assert!(matches!(
        result,
        Ok(BoundedExecResult::Refused { ref error, .. })
            if matches!(error.class, PlatformErrorClass::InvalidInput) && error.request_id == "req-exec-2"
    ));
}
