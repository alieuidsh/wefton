//! ACCEPTANCE:
use std::collections::BTreeMap;
use std::time::SystemTime;
use wefton_contracts::platform_policy_records::{EffectivePolicy, NetworkMode, NetworkPolicy};
use wefton_contracts::platform_records::PlatformScope;
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism, TreeCloseMode,
};
use wefton_foundation::core_error::{ErrorCode, JsonValue};
use wefton_isolation_rules::iso_policy::{RoleLimits, RoleOverrides, WorkAccess};
use wefton_isolation_rules::win_limits::{
    EnforcementKind, LimitResource, TopLevelLimits, breach_action, breach_message,
    resolve_effective_limit,
};

fn scope() -> PlatformScope {
    PlatformScope {
        os: "windows".to_string(),
        user_identity: "user-1".to_string(),
        data_dir_identity: "data-1".to_string(),
        project_id: Some("proj-1".to_string()),
    }
}

fn host_limits() -> RoleLimits {
    RoleLimits {
        memory: "512m".to_string(),
        cpus: 2.0,
        pids_limit: 128,
        timeout_ms: 6 * 60 * 60_000,
        timeout_ms_explicit: None,
        idle_ms: None,
        tool_max_ms: None,
        total_ms: None,
        first_event_ms: None,
        work_access: WorkAccess::ReadWrite,
    }
}

fn overrides() -> RoleOverrides {
    RoleOverrides {
        memory: None,
        cpus: None,
        pids_limit: None,
        timeout_ms: None,
        idle_ms: None,
        tool_max_ms: None,
        total_ms: None,
        first_event_ms: None,
    }
}

fn top_level() -> TopLevelLimits {
    TopLevelLimits {
        memory: None,
        cpus: None,
        pids_limit: None,
    }
}

fn tree(mechanism: SupervisionMechanism, assignment: AssignmentStatus) -> ProcessTreeIdentity {
    ProcessTreeIdentity {
        interface_revision: "s15".to_string(),
        schema_version: 1,
        request_id: "req-1".to_string(),
        scope: scope(),
        reason_code: "test".to_string(),
        tree_id: "tree-1".to_string(),
        work_identity_ref: "work-1".to_string(),
        owner_epoch: 1,
        boot_identity: "boot-1".to_string(),
        root_pid: 100,
        root_start_identity: "start-1".to_string(),
        supervision_ref: "sup-1".to_string(),
        supervision_mechanism: mechanism,
        assignment_status: assignment,
        mechanism_evidence_ref: "ev-1".to_string(),
        lifecycle_claim_ref: "lc-1".to_string(),
        backend_invocation_id: "be-1".to_string(),
        launch_version_ref: "lv-1".to_string(),
        created_at: SystemTime::now(),
        last_verified_at: SystemTime::now(),
    }
}

fn policy() -> EffectivePolicy {
    EffectivePolicy {
        interface_revision: "s15".to_string(),
        schema_version: 1,
        request_id: "req-1".to_string(),
        scope: scope(),
        reason_code: "test".to_string(),
        actor_ref: "actor-1".to_string(),
        authorization_revision: 1,
        policy_revision: 1,
        role: "worker".to_string(),
        work_access: "read-write".to_string(),
        approved_root_identities: vec![],
        reference_roots: vec![],
        review_roots: vec![],
        data_mounts: vec![],
        git_metadata_roots: vec![],
        git_metadata_authority: None,
        state_identity: "state-1".to_string(),
        version_evidence: None,
        sign_in_store_access_ref: "signin-1".to_string(),
        install_identity: "install-1".to_string(),
        env_name_allowlist: vec![],
        secret_ref_names: vec![],
        network: NetworkPolicy {
            mode: NetworkMode::Full,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: BTreeMap::new(),
        stop_intent_revision: 1,
    }
}

#[test]
fn resolve_effective_limit_job_verified_claims_hard_cap() {
    let mut over = overrides();
    over.memory = Some("1g".to_string());
    over.timeout_ms = Some(3_600_000);
    let mut top = top_level();
    top.memory = Some("2g".to_string());
    top.cpus = Some(4.0);
    let host = host_limits();
    let recorded = tree(SupervisionMechanism::Job, AssignmentStatus::Verified);
    let pol = policy();

    let memory = resolve_effective_limit(
        Some(&over),
        Some(&top),
        &host,
        LimitResource::Memory,
        &recorded,
        &pol,
    )
    .unwrap();
    assert_eq!(memory.enforcement, EnforcementKind::HardCap);
    assert_eq!(memory.memory.as_deref(), Some("1g"));
    assert_eq!(memory.timeout_ms, 3_600_000);
    let cpus = resolve_effective_limit(
        Some(&over),
        Some(&top),
        &host,
        LimitResource::Cpu,
        &recorded,
        &pol,
    )
    .unwrap();
    assert_eq!(cpus.enforcement, EnforcementKind::HardCap);
    assert_eq!(cpus.cpus, Some(4.0));
    let pids =
        resolve_effective_limit(None, None, &host, LimitResource::Pids, &recorded, &pol).unwrap();
    assert_eq!(pids.enforcement, EnforcementKind::HardCap);
    assert_eq!(pids.pids_limit, Some(128));
}

#[test]
fn resolve_effective_limit_job_and_watchdog_verified_claims_hard_cap() {
    let over = overrides();
    let recorded = tree(
        SupervisionMechanism::JobAndWatchdog,
        AssignmentStatus::Verified,
    );
    let pol = policy();
    let host = host_limits();
    let limit = resolve_effective_limit(
        Some(&over),
        None,
        &host,
        LimitResource::Memory,
        &recorded,
        &pol,
    )
    .unwrap();
    assert_eq!(limit.enforcement, EnforcementKind::HardCap);
    assert_eq!(limit.memory.as_deref(), Some("512m"));
}

#[test]
fn resolve_effective_limit_launch_timeout_resolves_deadline() {
    let recorded = tree(SupervisionMechanism::Watchdog, AssignmentStatus::Verified);
    let pol = policy();
    let host = host_limits();
    let limit = resolve_effective_limit(
        None,
        None,
        &host,
        LimitResource::LaunchTimeout,
        &recorded,
        &pol,
    )
    .unwrap();
    assert_eq!(limit.enforcement, EnforcementKind::Deadline);
    assert_eq!(limit.timeout_ms, 6 * 60 * 60_000);
    assert_eq!(limit.memory, None);
    assert_eq!(limit.cpus, None);
    assert_eq!(limit.pids_limit, None);
}

#[test]
fn resolve_effective_limit_watchdog_only_refuses_unsupported() {
    let recorded = tree(SupervisionMechanism::Watchdog, AssignmentStatus::Verified);
    let pol = policy();
    let host = host_limits();
    let error = resolve_effective_limit(None, None, &host, LimitResource::Memory, &recorded, &pol)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(error.message, "not supported in this release");
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("win_limits_not_in_first_release".into()))
    );
    assert_eq!(
        error.details.get("enforcement"),
        Some(&JsonValue::String("sampled".into()))
    );
}

#[test]
fn resolve_effective_limit_unverified_assignment_refuses_unsupported() {
    let recorded = tree(SupervisionMechanism::Job, AssignmentStatus::Unverified);
    let pol = policy();
    let host = host_limits();
    let error = resolve_effective_limit(None, None, &host, LimitResource::Cpu, &recorded, &pol)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("win_limits_not_in_first_release".into()))
    );
    assert_eq!(
        error.details.get("assignment"),
        Some(&JsonValue::String("unverified".into()))
    );
}

#[test]
fn breach_action_hard_cap_event_returns_cancel() {
    let action = breach_action(LimitResource::Memory, EnforcementKind::HardCap, 0)
        .expect("hard-cap memory event returns an action");
    assert_eq!(action.resource, LimitResource::Memory);
    assert_eq!(action.close_mode, TreeCloseMode::Cancel);
    assert!(action.message.contains("memory"));
    assert!(!action.message.contains("sandbox file"));
}

#[test]
fn breach_action_deadline_event_returns_cancel() {
    let action = breach_action(LimitResource::LaunchTimeout, EnforcementKind::Deadline, 0)
        .expect("deadline event returns an action");
    assert_eq!(action.resource, LimitResource::LaunchTimeout);
    assert_eq!(action.close_mode, TreeCloseMode::Cancel);
}

#[test]
fn breach_action_sampled_thresholds_and_unsupported_pairs() {
    assert!(breach_action(LimitResource::Memory, EnforcementKind::SampledBreach, 4).is_none());
    assert!(breach_action(LimitResource::Memory, EnforcementKind::SampledBreach, 5).is_some());
    assert!(breach_action(LimitResource::Cpu, EnforcementKind::SampledBreach, 4).is_none());
    assert!(breach_action(LimitResource::Pids, EnforcementKind::SampledBreach, 1).is_some());
    assert!(
        breach_action(
            LimitResource::LaunchTimeout,
            EnforcementKind::SampledBreach,
            100
        )
        .is_none()
    );
    assert!(breach_action(LimitResource::Memory, EnforcementKind::Deadline, 0).is_none());
    assert!(breach_action(LimitResource::LaunchTimeout, EnforcementKind::HardCap, 0).is_none());
}

#[test]
fn breach_message_names_sandbox_file_and_command() {
    let path = std::path::Path::new("/tmp/my dir/sandbox 測試.json");
    let message = breach_message(path, LimitResource::Memory);
    let shown = path.display().to_string();
    assert!(message.contains(&shown), "{message}");
    assert!(
        message.contains(
            "wefton.cmd project limits set 'memory.<role>=<value>' --project '<id>' --actor 'human:<name>'"
        ),
        "{message}"
    );
    assert!(message.contains("容器"), "{message}");
    assert!(!message.contains("project policy"), "{message}");
    let action = breach_action(LimitResource::Memory, EnforcementKind::HardCap, 0).unwrap();
    assert_ne!(action.message, message);
    assert!(!action.message.contains(&shown));
}

#[test]
fn every_breach_command_comes_from_the_command_table() {
    use wefton_contracts::printed_commands::ALL_ROUTES;
    let path = std::path::Path::new("/tmp/sandbox.json");
    for resource in [
        LimitResource::Memory,
        LimitResource::Cpu,
        LimitResource::Pids,
        LimitResource::LaunchTimeout,
    ] {
        let message = breach_message(path, resource.clone());
        assert!(!message.contains("sandbox set"), "{message}");
        assert!(
            ALL_ROUTES
                .iter()
                .any(|route| message.contains(&format!("wefton.cmd {route}"))),
            "{message}"
        );
    }
}
