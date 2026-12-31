use super::*;

fn scope() -> wefton_contracts::platform_records::PlatformScope {
    wefton_contracts::platform_records::PlatformScope {
        os: "windows".to_string(),
        user_identity: "user-fixture".to_string(),
        data_dir_identity: "data-fixture".to_string(),
        project_id: None,
    }
}

pub(crate) fn spawn_request(roots: Vec<String>) -> BackendSpawnRequest {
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
            runtime_id: "openai.codex".to_string(),
            mode: "app-server".to_string(),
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
                    algorithm: "ed25519-fixture".to_string(),
                    result: true,
                    evidence_ref: "evidence-fixture".to_string(),
                },
            ),
        },
        lease: InstallationLease {
            interface_revision: "S15-IF-2".to_string(),
            schema_version: 1,
            request_id: "req-w3-1".to_string(),
            scope: scope.clone(),
            reason_code: "reason-w3-1".to_string(),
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
fn launch_control_bound_is_thirty_seconds() {
    assert_eq!(launch_control_bound_ms(), 30_000);
}

#[test]
fn engine_command_refuses_without_an_engine() {
    let error = WindowsMxcBackend
        .engine_command(&["x".to_string()], std::time::Duration::from_secs(1))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
}

#[test]
fn spawn_refuses_without_an_approved_root() {
    match WindowsMxcBackend.spawn(&spawn_request(Vec::new())) {
        BackendLaunchResult::Refused(error) => {
            assert_eq!(error.class, PlatformErrorClass::PolicyDenied);
        }
        other => panic!("expected a policy_denied refusal, got {other:?}"),
    }
}

#[test]
#[cfg(not(target_os = "windows"))]
fn spawn_with_catalog_refs_refuses_windows_only_off_windows() {
    match WindowsMxcBackend.spawn(&spawn_request(vec!["C:\\work".to_string()])) {
        BackendLaunchResult::Refused(error) => {
            assert_eq!(error.class, PlatformErrorClass::Unsupported);
            assert_eq!(
                error.message_args.get("reason"),
                Some(&wefton_foundation::core_error::JsonValue::String(
                    "windows_only".to_string()
                ))
            );
        }
        other => panic!("off Windows catalog spawn must refuse windows_only, got {other:?}"),
    }
}

#[test]
#[cfg(windows)]
fn spawn_without_retained_owner_refuses_on_windows() {
    match WindowsMxcBackend.spawn(&spawn_request(vec!["C:\\work".to_string()])) {
        BackendLaunchResult::Refused(error) => {
            assert_eq!(error.class, PlatformErrorClass::PolicyDenied);
            assert_eq!(
                error.message_args.get("reason"),
                Some(&wefton_foundation::core_error::JsonValue::String(
                    "windows_launch_owner_unverified".into()
                ))
            );
        }
        other => panic!("Windows spawn without a login must refuse, got {other:?}"),
    }
}

#[cfg(windows)]
#[test]
fn close_does_not_use_profile_absence_as_death_evidence() {
    let tag = live_tag("close-unowned");
    crate::win_mxc_os::with_throwaway_profile(&tag, || {
        let error = close_mxc_tree_verified(&tag).unwrap_err();
        assert_eq!(error.code, ErrorCode::NotFound);
        assert!(
            crate::win_mxc_os::is_tree_live(&tag),
            "close may not delete an unowned profile"
        );
        Ok(())
    })
    .unwrap();
    assert!(close_mxc_tree_verified(&tag).is_err());
}

#[test]
fn exec_bounded_refuses_an_unknown_tree_without_starting_anything() {
    use wefton_contracts::platform_records::BoundedExecRequest;
    let tree = ProcessTreeIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-w3-1".into(),
        scope: scope(),
        reason_code: "reason-w3-1".into(),
        tree_id: "tree-unknown".into(),
        work_identity_ref: "attempt-w3-1".into(),
        owner_epoch: 1,
        boot_identity: "boot-fixture".into(),
        root_pid: 0,
        root_start_identity: "start-fixture".into(),
        supervision_ref: "scope".into(),
        supervision_mechanism: SupervisionMechanism::Job,
        assignment_status: AssignmentStatus::Unverified,
        mechanism_evidence_ref: "proof".into(),
        lifecycle_claim_ref: "claim".into(),
        backend_invocation_id: "invocation".into(),
        launch_version_ref: "v".into(),
        created_at: std::time::SystemTime::UNIX_EPOCH,
        last_verified_at: std::time::SystemTime::UNIX_EPOCH,
    };
    let request = BoundedExecRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-w3-1".into(),
        scope: scope(),
        reason_code: "reason-w3-1".into(),
        tree,
        operation_id: "op-exec-1".into(),
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "op-exec-1".into(),
            phase: "exec".into(),
            remaining_ms: 2_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    };
    match WindowsMxcBackend.exec_bounded(&request).unwrap() {
        BoundedExecResult::Refused { error, .. } => {
            assert_eq!(error.class, PlatformErrorClass::InvalidInput);
        }
        other => panic!("expected an invalid_input refusal, got {other:?}"),
    }
}

#[test]
fn network_apply_refuses_loudly_for_w4() {
    use wefton_contracts::platform_records::NetworkApplyRequest;
    let tree = ProcessTreeIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-w3-1".into(),
        scope: scope(),
        reason_code: "reason-w3-1".into(),
        tree_id: "tree-fixture".into(),
        work_identity_ref: "attempt-w3-1".into(),
        owner_epoch: 1,
        boot_identity: "boot-fixture".into(),
        root_pid: 0,
        root_start_identity: "start-fixture".into(),
        supervision_ref: "scope".into(),
        supervision_mechanism: SupervisionMechanism::Job,
        assignment_status: AssignmentStatus::Unverified,
        mechanism_evidence_ref: "proof".into(),
        lifecycle_claim_ref: "claim".into(),
        backend_invocation_id: "invocation".into(),
        launch_version_ref: "v".into(),
        created_at: std::time::SystemTime::UNIX_EPOCH,
        last_verified_at: std::time::SystemTime::UNIX_EPOCH,
    };
    let request = NetworkApplyRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-w3-1".into(),
        scope: scope(),
        reason_code: "reason-w3-1".into(),
        policy_revision: 7,
        tree,
        deadline: wefton_contracts::platform_records::PlatformDeadline {
            operation_id: "op-net-1".into(),
            phase: "network_apply".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
        },
    };
    match WindowsMxcBackend.network_apply(&request).unwrap() {
        NetworkApplyResult::Refused { error, .. } => {
            assert_eq!(error.class, PlatformErrorClass::Unsupported);
        }
        other => panic!("expected an unsupported refusal, got {other:?}"),
    }
}
