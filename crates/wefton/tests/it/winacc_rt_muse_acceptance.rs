//! ACCEPTANCE:
use wefton_contracts::platform_records::{
    BackendLaunchResult, BackendSpawnRequest, PlatformErrorClass,
};
use wefton_execution_ports::isolation_backend::IsolationBackend;
use wefton_foundation::core_error::JsonValue;
use wefton_isolation_backends::win_launch::WindowsMxcBackend;

fn scope() -> wefton_contracts::platform_records::PlatformScope {
    wefton_contracts::platform_records::PlatformScope {
        os: "linux".to_string(),
        user_identity: "user-fixture".to_string(),
        data_dir_identity: "data-fixture".to_string(),
        project_id: None,
    }
}

fn spawn_request(roots: Vec<String>) -> BackendSpawnRequest {
    use wefton_contracts::platform_policy_records::*;
    use wefton_contracts::platform_records::*;
    use wefton_contracts::platform_tree_records::*;
    let scope = scope();
    BackendSpawnRequest {
        interface_revision: "S15-IF-2".to_string(),
        schema_version: 1,
        request_id: "req-w3-1".to_string(),
        scope: scope.clone(),
        reason_code: "reason-w3-1".to_string(),
        work: WorkIdentity {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-w3-1".to_string(),
            scope: scope.clone(),
            reason_code: "reason-w3-1".to_string(),
            project_id: "project-fixture".to_string(),
            agent_id: "agent-fixture".to_string(),
            run_id: "run-fixture".to_string(),
            session_id: "session-fixture".to_string(),
            turn_id: None,
            attempt_id: "attempt-w3-1".to_string(),
            request_message_ids: Vec::new(),
            task_ids: Vec::new(),
            runtime_id: "meta.muse".to_string(),
            mode: "one-shot".to_string(),
            context_identity_ref: "context-fixture".to_string(),
            owner_epoch: 1,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        },
        parent_tree: None,
        version: LaunchVersionIdentity {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-w3-1".to_string(),
            scope: scope.clone(),
            reason_code: "reason-w3-1".to_string(),
            runtime_id: "meta.muse".to_string(),
            mode: "one-shot".to_string(),
            install_id: "install-fixture".to_string(),
            selected_version: "0.0.0-fixture".to_string(),
            artifact_identity: "artifact-fixture".to_string(),
            canonical_executable_identity: "".to_string(),
            asset_identities: Vec::new(),
            verification_record_ref: "verification-fixture".to_string(),
            capability_record_ref: "capability-fixture".to_string(),
            active_generation: 1,
            known_good_ref: None,
            provenance_ref: "provenance-fixture".to_string(),
            integrity_evidence: IntegrityEvidence::NotPublished,
        },
        lease: InstallationLease {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-w3-1".to_string(),
            scope: scope.clone(),
            reason_code: "reason-w3-1".to_string(),
            lease_id: "lease-fixture".to_string(),
            runtime_id: "meta.muse".to_string(),
            install_id: "install-fixture".to_string(),
            version_identity_ref: "version-ref-fixture".to_string(),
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
            request_id: "req-w3-1".to_string(),
            scope: scope.clone(),
            reason_code: "reason-w3-1".to_string(),
            actor_ref: "actor-fixture".to_string(),
            authorization_revision: 1,
            policy_revision: 7,
            role: "worker".to_string(),
            work_access: "rw".to_string(),
            approved_root_identities: roots,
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
        },
        profile_ref: "test-catalog:meta.muse:one-shot".to_string(),
        runtime_id: "meta.muse".to_string(),
        mode: "one-shot".to_string(),
        argv_template_ref: "test-catalog:meta.muse:one-shot:argv".to_string(),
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

fn assert_refusal(result: BackendLaunchResult, class: PlatformErrorClass, reason: &str) {
    let BackendLaunchResult::Refused(error) = result else {
        panic!("expected refusal")
    };
    assert_eq!(error.class, class);
    assert_eq!(
        error.message_args.get("reason"),
        Some(&JsonValue::String(reason.to_string()))
    );
    assert_eq!(error.owned_identity, None);
}

fn root() -> tempfile::TempDir {
    let dir = tempfile::Builder::new()
        .prefix("muse 根 ")
        .tempdir()
        .unwrap();
    println!("root: {}", dir.path().display());
    dir
}

#[test]
fn winacc_muse_mxc_refuses_missing_approved_root() {
    let request = spawn_request(vec![]);
    let result = WindowsMxcBackend.spawn(&request);
    assert_refusal(result, PlatformErrorClass::PolicyDenied, "policy_denied");
}

#[test]
fn winacc_muse_mxc_refuses_expired_prelaunch_deadline() {
    let dir = root();
    let mut request = spawn_request(vec![dir.path().to_string_lossy().into_owned()]);
    request.deadline.remaining_ms = 0;
    let result = WindowsMxcBackend.spawn(&request);
    assert_refusal(result, PlatformErrorClass::Deadline, "launch_deadline");
}

#[test]
fn winacc_muse_mxc_refuses_unknown_catalog_refs() {
    let dir = root();
    let request = spawn_request(vec![dir.path().to_string_lossy().into_owned()]);
    let result = WindowsMxcBackend.spawn(&request);
    assert_refusal(
        result,
        PlatformErrorClass::Unsupported,
        "muse_uses_prepared_oneshot",
    );
}
