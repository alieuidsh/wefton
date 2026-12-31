use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use wefton_contracts::platform_policy_records::{
    EffectivePolicy, InstallationLease, LaunchVersionIdentity, LeasePurpose, NetworkMode,
    NetworkPolicy,
};
use wefton_contracts::platform_records::{
    BackendSpawnRequest, ClockEvidence, PlatformDeadline, PlatformScope,
};
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_execution_ports::transport::{
    LaunchScope, PreparedMuseEvidence, PreparedMuseState, PreparedWindowsMuse, RuntimeOpenRequest,
    RuntimeWriteAccess,
};
use wefton_foundation::core_error::JsonValue;

fn scope() -> PlatformScope {
    PlatformScope {
        os: "windows".into(),
        user_identity: "owner-fixture".into(),
        data_dir_identity: "data-fixture".into(),
        project_id: Some("project-fixture".into()),
    }
}

fn spawn_request() -> BackendSpawnRequest {
    BackendSpawnRequest {
        interface_revision: "S15-IF-2".into(),
        schema_version: 1,
        request_id: "req-muse-1".into(),
        scope: scope(),
        reason_code: "reason-muse-1".into(),
        work: WorkIdentity {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "req-muse-1".into(),
            scope: scope(),
            reason_code: "reason-muse-1".into(),
            project_id: "project-fixture".into(),
            agent_id: "agent-fixture".into(),
            run_id: "run-fixture".into(),
            session_id: "session-fixture".into(),
            turn_id: None,
            attempt_id: "attempt-muse-1".into(),
            request_message_ids: Vec::new(),
            task_ids: Vec::new(),
            runtime_id: "meta.muse".into(),
            mode: "one-shot".into(),
            context_identity_ref: "context-fixture".into(),
            owner_epoch: 7,
            checkpoint_ref: None,
            stop_intent_revision: 0,
            predecessor_attempt_id: None,
        },
        parent_tree: None,
        version: LaunchVersionIdentity {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "req-muse-1".into(),
            scope: scope(),
            reason_code: "reason-muse-1".into(),
            runtime_id: "meta.muse".into(),
            mode: "one-shot".into(),
            install_id: "install-fixture".into(),
            selected_version: "1.0.0".into(),
            artifact_identity: "artifact-fixture".into(),
            canonical_executable_identity: "exe-fixture".into(),
            asset_identities: Vec::new(),
            verification_record_ref: "verification-fixture".into(),
            capability_record_ref: "capability-fixture".into(),
            active_generation: 1,
            known_good_ref: None,
            provenance_ref: "provenance-fixture".into(),
            integrity_evidence:
                wefton_contracts::platform_policy_records::IntegrityEvidence::NotPublished,
        },
        lease: InstallationLease {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "req-muse-1".into(),
            scope: scope(),
            reason_code: "reason-muse-1".into(),
            lease_id: "lease-fixture".into(),
            runtime_id: "meta.muse".into(),
            install_id: "install-fixture".into(),
            version_identity_ref: "version-ref-fixture".into(),
            purpose: LeasePurpose::RunUse,
            owner_identity: "owner-fixture".into(),
            owner_epoch: 7,
            fencing_revision: 1,
            expires_at_utc: std::time::SystemTime::UNIX_EPOCH,
            operation_id: "op-lease-fixture".into(),
        },
        policy: EffectivePolicy {
            interface_revision: "S15-IF-2".into(),
            schema_version: 1,
            request_id: "req-muse-1".into(),
            scope: scope(),
            reason_code: "reason-muse-1".into(),
            actor_ref: "actor-fixture".into(),
            authorization_revision: 1,
            policy_revision: 1,
            role: "reviewer".into(),
            work_access: "ro".into(),
            approved_root_identities: Vec::new(),
            reference_roots: Vec::new(),
            review_roots: Vec::new(),
            data_mounts: Vec::new(),
            git_metadata_roots: Vec::new(),
            git_metadata_authority: None,
            state_identity: "state-fixture".into(),
            version_evidence: None,
            sign_in_store_access_ref: "sign-in-fixture".into(),
            install_identity: "install-fixture".into(),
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
        profile_ref: "profile-fixture".into(),
        runtime_id: "meta.muse".into(),
        mode: "one-shot".into(),
        argv_template_ref: "argv-fixture".into(),
        transient_input_ref: "input-fixture".into(),
        deadline: PlatformDeadline {
            operation_id: "op-muse-1".into(),
            phase: "fixture".into(),
            remaining_ms: 10_000,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
        cancel_ref: "cancel-fixture".into(),
        account_login_ref: None,
        model: None,
        effort: None,
        session_id: None,
        compact: false,
    }
}

fn open_request() -> RuntimeOpenRequest {
    RuntimeOpenRequest {
        account_login_ref: None,
        retained_backend: None,
        prepared_windows_muse: None,
        scope: LaunchScope {
            project_id: "project-fixture".into(),
            agent_id: "agent-fixture".into(),
            session_id: "session-fixture".into(),
            mode: RuntimeWriteAccess::Read,
        },
        runtime_id: "meta.muse".into(),
        mode: "one-shot".into(),
        plugin_version: "1.0.0".into(),
        model: None,
        effort: None,
        write_access: RuntimeWriteAccess::Read,
        cwd: std::path::PathBuf::from("/host/worktree"),
        deadline: wefton_contracts::turn_contract::TurnDeadline {
            expires_at: Instant::now() + Duration::from_secs(60),
            cleanup_budget: Duration::from_secs(1),
        },
        cancellation_ref: "cancel-fixture".into(),
        session_id: None,
        compact: false,
    }
}

fn evidence() -> PreparedMuseEvidence {
    PreparedMuseEvidence::new(spawn_request(), &open_request(), Instant::now()).unwrap()
}

fn reason_of(error: &wefton_foundation::core_error::WeftonError) -> Option<&str> {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => Some(reason),
        _ => None,
    }
}

struct ForeignPayload(Arc<AtomicBool>);

impl Drop for ForeignPayload {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[test]
fn prepared_binding_contract() {
    let dropped = Arc::new(AtomicBool::new(false));
    let prepared = PreparedWindowsMuse::seal(evidence(), ForeignPayload(dropped.clone()));
    assert_eq!(prepared.state(), PreparedMuseState::Prepared);
    let error = prepared
        .take_payload::<wefton_sessions::session_command::SessionPreparedMuse>()
        .unwrap_err();
    assert_eq!(reason_of(&error), Some("prepared_binding_unverified"));
    assert!(dropped.load(Ordering::SeqCst));

    let prepared = PreparedWindowsMuse::seal(evidence(), 7u32);
    let clone = prepared.clone();
    assert!(prepared.abandon());
    assert_eq!(prepared.state(), PreparedMuseState::Failed);
    let error = clone.take_payload::<u32>().unwrap_err();
    assert_eq!(reason_of(&error), Some("prepared_binding_single_consume"));

    let open = open_request();
    let evidence2 = PreparedMuseEvidence::new(spawn_request(), &open, Instant::now()).unwrap();
    let mut wrong_open = open.clone();
    wrong_open.cwd = std::path::PathBuf::from("/host/other");
    let error = evidence2
        .verify_open(&wrong_open, Instant::now())
        .unwrap_err();
    assert_eq!(reason_of(&error), Some("prepared_binding_mismatch"));
    assert!(evidence2.verify_open(&open, Instant::now()).is_ok());
    assert_eq!(
        format!("{:?}", PreparedWindowsMuse::seal(evidence(), 1u32)),
        "PreparedWindowsMuse(<redacted>)"
    );
}

#[test]
fn honest_pinned_launch_is_authorized_and_forged_launch_is_refused() {
    use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
    use wefton_transports::session_oneshot::OneShotLaunch;
    let pinned = wefton_transports::PinnedMuseExpectation {
        program: "muse".into(),
        model: Some("model-a".into()),
        effort: None,
        write_access: RuntimeWriteAccess::Read,
        cwd: std::path::PathBuf::from("/host/worktree"),
        allowed_argv_template: vec!["--model".into(), "model-a".into(), "{prompt}".into()],
        max_prompt_bytes: 4_096,
        windows_cmdline_limit: 32_767,
    };
    let launch = |command: &str, argv: Vec<String>| OneShotLaunch {
        request: ProcessSpawnRequest {
            command: command.into(),
            argv,
            cwd: std::path::PathBuf::from("/host/worktree"),
            environment: Default::default(),
            controls: SpawnControls::none(),
            deadline: PlatformDeadline {
                operation_id: "op-muse-1".into(),
                phase: "fixture".into(),
                remaining_ms: 10_000,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        },
        input: None,
    };
    let authorized = wefton_transports::authorize_muse_invocation(
        &pinned,
        &launch(
            "muse",
            vec!["--model".into(), "model-a".into(), "review this".into()],
        ),
    )
    .unwrap();
    assert_eq!(authorized.program(), "muse");
    assert_eq!(authorized.prompt_bytes(), 11);
    let forged = wefton_transports::authorize_muse_invocation(
        &pinned,
        &launch(
            "cmd.exe",
            vec!["--model".into(), "model-a".into(), "review this".into()],
        ),
    )
    .unwrap_err();
    assert_eq!(reason_of(&forged), Some("authorized_invocation_mismatch"));
}
