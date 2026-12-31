use std::sync::atomic::{AtomicBool, Ordering};
use wefton_execution_ports::transport::{
    LaunchScope, PreparedMuseEvidence, PreparedWindowsMuse, RuntimeOpenRequest, RuntimeWriteAccess,
};

fn scope() -> wefton_contracts::platform_records::PlatformScope {
    wefton_contracts::platform_records::PlatformScope {
        os: "windows".into(),
        user_identity: "user-fixture".into(),
        data_dir_identity: "data-fixture".into(),
        project_id: Some("project-fixture".into()),
    }
}

fn spawn_request() -> wefton_contracts::platform_records::BackendSpawnRequest {
    spawn_request_with("ro")
}

fn spawn_request_with(
    work_access: &str,
) -> wefton_contracts::platform_records::BackendSpawnRequest {
    use wefton_contracts::platform_policy_records::*;
    use wefton_contracts::platform_records::*;
    use wefton_contracts::platform_tree_records::*;
    let work = WorkIdentity {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-1".into(),
        scope: scope(),
        reason_code: "reason".into(),
        project_id: "project-fixture".into(),
        agent_id: "agent-fixture".into(),
        run_id: "run-fixture".into(),
        session_id: "session-fixture".into(),
        turn_id: None,
        attempt_id: "attempt-1".into(),
        request_message_ids: Vec::new(),
        task_ids: Vec::new(),
        runtime_id: "meta.muse".into(),
        mode: "one-shot".into(),
        context_identity_ref: "context".into(),
        owner_epoch: 1,
        checkpoint_ref: None,
        stop_intent_revision: 0,
        predecessor_attempt_id: None,
    };
    BackendSpawnRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-1".into(),
        scope: scope(),
        reason_code: "reason".into(),
        work,
        parent_tree: None,
        version: LaunchVersionIdentity {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "req-1".into(),
            scope: scope(),
            reason_code: "reason".into(),
            runtime_id: "meta.muse".into(),
            mode: "one-shot".into(),
            install_id: "install".into(),
            selected_version: "1.0.0".into(),
            artifact_identity: "artifact".into(),
            canonical_executable_identity: "exe".into(),
            asset_identities: Vec::new(),
            verification_record_ref: "verification".into(),
            capability_record_ref: "capability".into(),
            active_generation: 1,
            known_good_ref: None,
            provenance_ref: "provenance".into(),
            integrity_evidence: IntegrityEvidence::NotPublished,
        },
        lease: InstallationLease {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "req-1".into(),
            scope: scope(),
            reason_code: "reason".into(),
            lease_id: "lease-1".into(),
            runtime_id: "meta.muse".into(),
            install_id: "install".into(),
            version_identity_ref: "version-ref".into(),
            purpose: LeasePurpose::RunUse,
            owner_identity: "owner".into(),
            owner_epoch: 1,
            fencing_revision: 1,
            expires_at_utc: std::time::SystemTime::UNIX_EPOCH,
            operation_id: "op-lease".into(),
        },
        policy: EffectivePolicy {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "req-1".into(),
            scope: scope(),
            reason_code: "reason".into(),
            actor_ref: "actor".into(),
            authorization_revision: 1,
            policy_revision: 1,
            role: "worker".into(),
            work_access: work_access.into(),
            approved_root_identities: Vec::new(),
            reference_roots: Vec::new(),
            review_roots: Vec::new(),
            data_mounts: Vec::new(),
            git_metadata_roots: Vec::new(),
            git_metadata_authority: None,
            state_identity: "state".into(),
            version_evidence: None,
            sign_in_store_access_ref: "sign-in".into(),
            install_identity: "install".into(),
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
        profile_ref: "profile".into(),
        runtime_id: "meta.muse".into(),
        mode: "one-shot".into(),
        argv_template_ref: "argv".into(),
        transient_input_ref: "input".into(),
        deadline: PlatformDeadline {
            operation_id: "op-1".into(),
            phase: "fixture".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: "cancel-1".into(),
        account_login_ref: None,
        model: None,
        effort: None,
        session_id: None,
        compact: false,
    }
}

fn open() -> RuntimeOpenRequest {
    open_with(RuntimeWriteAccess::Read)
}

fn open_with(access: RuntimeWriteAccess) -> RuntimeOpenRequest {
    RuntimeOpenRequest {
        account_login_ref: None,
        retained_backend: None,
        prepared_windows_muse: None,
        scope: LaunchScope {
            project_id: "project-fixture".into(),
            agent_id: "agent-fixture".into(),
            session_id: "session-fixture".into(),
            mode: access.clone(),
        },
        runtime_id: "meta.muse".into(),
        mode: "one-shot".into(),
        plugin_version: "1.0.0".into(),
        model: None,
        effort: None,
        write_access: access,
        cwd: std::path::PathBuf::from("/tmp/fixture"),
        deadline: wefton_contracts::turn_contract::TurnDeadline {
            expires_at: std::time::Instant::now() + std::time::Duration::from_secs(60),
            cleanup_budget: std::time::Duration::from_secs(1),
        },
        cancellation_ref: "cancel-1".into(),
        session_id: None,
        compact: false,
    }
}

fn evidence() -> PreparedMuseEvidence {
    PreparedMuseEvidence::new(spawn_request(), &open(), std::time::Instant::now()).unwrap()
}

struct DropFlag(std::sync::Arc<AtomicBool>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[test]
fn foreign_payload_is_rejected_and_dropped() {
    let dropped = std::sync::Arc::new(AtomicBool::new(false));
    let prepared = PreparedWindowsMuse::seal(evidence(), DropFlag(dropped.clone()));
    let error = prepared.take_payload::<u32>().unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "prepared_binding_unverified".into()
        ))
    );
    assert!(dropped.load(Ordering::SeqCst));
}

#[test]
fn take_payload_is_single_consume_under_concurrency() {
    let prepared = PreparedWindowsMuse::seal(evidence(), 42u32);
    let mut handles = Vec::new();
    for _ in 0..8 {
        let clone = prepared.clone();
        handles.push(std::thread::spawn(move || clone.take_payload::<u32>()));
    }
    let results: Vec<_> = handles
        .into_iter()
        .map(|handle| handle.join().unwrap())
        .collect();
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    assert_eq!(
        results
            .iter()
            .filter(|result| matches!(result, Err(error) if error.details.get("reason") == Some(&wefton_foundation::core_error::JsonValue::String("prepared_binding_single_consume".into()))))
            .count(),
        7
    );
}

#[test]
fn abandon_drops_payload_while_clone_is_alive() {
    let dropped = std::sync::Arc::new(AtomicBool::new(false));
    let prepared = PreparedWindowsMuse::seal(evidence(), DropFlag(dropped.clone()));
    let clone = prepared.clone();
    assert!(prepared.abandon());
    assert!(dropped.load(Ordering::SeqCst));
    assert!(clone.take_payload::<DropFlag>().is_err());
}

#[test]
fn read_write_policy_matrix() {
    for (access, policy, allowed) in [
        (RuntimeWriteAccess::Read, "ro", true),
        (RuntimeWriteAccess::Read, "read-only", true),
        (RuntimeWriteAccess::Read, "rw", false),
        (RuntimeWriteAccess::Read, "read-write", false),
        (RuntimeWriteAccess::Write, "rw", true),
        (RuntimeWriteAccess::Write, "read-write", true),
        (RuntimeWriteAccess::Write, "ro", false),
        (RuntimeWriteAccess::Write, "read-only", false),
    ] {
        let result = PreparedMuseEvidence::new(
            spawn_request_with(policy),
            &open_with(access),
            std::time::Instant::now(),
        );
        assert_eq!(result.is_ok(), allowed, "{policy}");
        if !allowed {
            assert_eq!(
                result.unwrap_err().details.get("reason"),
                Some(&wefton_foundation::core_error::JsonValue::String(
                    "prepared_binding_mismatch".into()
                ))
            );
        }
    }
}

#[test]
fn debug_is_redacted() {
    let prepared = PreparedWindowsMuse::seal(evidence(), 1u32);
    assert_eq!(format!("{prepared:?}"), "PreparedWindowsMuse(<redacted>)");
    assert_eq!(
        format!("{:?}", prepared.evidence()),
        "PreparedMuseEvidence(<redacted>)"
    );
}
