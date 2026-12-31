#[path = "u_c4_projects_d_project_store.rs"]
mod fixtures;
use std::collections::BTreeMap;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use wefton_feature_ports::projects::*;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
fn test_policy() -> wefton_contracts::platform_policy_records::EffectivePolicy {
    wefton_contracts::platform_policy_records::EffectivePolicy {
        interface_revision: "test".to_string(),
        schema_version: 1,
        request_id: "test".to_string(),
        scope: wefton_contracts::platform_records::PlatformScope {
            os: "linux".to_string(),
            user_identity: "test".to_string(),
            data_dir_identity: "test".to_string(),
            project_id: None,
        },
        reason_code: "test".to_string(),
        actor_ref: "test".to_string(),
        authorization_revision: 0,
        policy_revision: 0,
        role: "worker".to_string(),
        work_access: "test".to_string(),
        approved_root_identities: vec![],
        reference_roots: vec![],
        review_roots: vec![],
        data_mounts: vec![],
        git_metadata_roots: vec![],
        git_metadata_authority: None,
        state_identity: "test".to_string(),
        version_evidence: None,
        sign_in_store_access_ref: "test".to_string(),
        install_identity: "test".to_string(),
        env_name_allowlist: vec![],
        secret_ref_names: vec![],
        network: wefton_contracts::platform_policy_records::NetworkPolicy {
            mode: wefton_contracts::platform_policy_records::NetworkMode::None,
            domain_policy_ref: None,
            native_cidr_policy_ref: None,
        },
        effective_limits: BTreeMap::new(),
        stop_intent_revision: 0,
    }
}
fn authority() -> wefton_contracts::platform_policy_records::GitMetadataAuthority {
    wefton_contracts::platform_policy_records::GitMetadataAuthority {
        authority_ref: "a".into(),
        owner_agent_id: "owner".into(),
        own_branch_ref: "branch".into(),
        expected_head: "head".into(),
        source_repository_identity: "source".into(),
        copy_worktree_identity: "worktree".into(),
        copy_metadata_identity: "metadata".into(),
    }
}

fn deadline() -> wefton_contracts::platform_records::PlatformDeadline {
    wefton_contracts::platform_records::PlatformDeadline {
        operation_id: "test".into(),
        phase: "test".into(),
        remaining_ms: 1,
        absolute_not_after_utc: None,
        clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
    }
}
fn check<T>(value: Result<T, WeftonError>, reason: &str, message: &str, calls: &AtomicUsize) {
    let error = match value {
        Err(error) => error,
        Ok(_) => panic!("expected refusal"),
    };
    assert!(error.code == ErrorCode::Unsupported, "error code");
    assert!(error.message == message, "error message");
    assert!(
        error.details == BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
        "error details",
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}
#[test]
fn defaults_refuse_without_calling_ports() {
    let calls = Arc::new(AtomicUsize::new(0));
    let store = fixtures::git_stub_store(calls.clone());
    let policy = test_policy();
    let authority = authority();
    check(
        store.prepare_worker_git_copy(&WorkerGitCopyRequest {
            repo: None,
            worktree: "work".into(),
            name: None,
            project_id: "project".into(),
            owner_agent_id: "agent".into(),
            policy: policy.clone(),
            max_bytes: 1,
            deadline: deadline(),
            verified_git_folder: None,
        }),
        "git_metadata_copy_unavailable",
        "worker Git copy is unavailable",
        &calls,
    );
    check(
        store.hand_back_worker_git(&WorkerGitHandbackRequest {
            authority: authority.clone(),
            policy: policy.clone(),
            target_ref: "ref".into(),
            proposed_head: "head".into(),
            max_object_bytes: 1,
            max_objects: 1,
            max_history_depth: 1,
            max_steps: 1,
            max_quarantine_bytes: 1,
            deadline: deadline(),
        }),
        "git_metadata_handback_unavailable",
        "worker Git hand-back is unavailable",
        &calls,
    );
    check(
        store.release_worker_git_copy(&WorkerGitCopyReleaseRequest {
            authority,
            policy,
            force: false,
            deadline: deadline(),
        }),
        "git_metadata_cleanup_unavailable",
        "worker Git copy cleanup is unavailable",
        &calls,
    );
    check(
        store.sync_worker_git(&WorkerGitSyncRequest {
            repo: "repo".into(),
            worktree: "work".into(),
            from: "head".into(),
        }),
        "git_metadata_copy_unavailable",
        "worker Git copy is unavailable",
        &calls,
    );
}
type Auth<'a> = (
    &'a dyn wefton_feature_ports::isolation::LaunchAuthorization,
    &'a dyn wefton_feature_ports::intake::EffectAuthorization,
);
type Prep = fn(
    &wefton_projects::worktree_alloc::WorktreeAlloc,
    &dyn wefton_state_ports::store::StatePorts,
    Auth<'_>,
    &wefton_projects::worktree_alloc::PrivateGitCopyRequest,
) -> Result<WorkerGitCopy, WeftonError>;
type Release = fn(
    &wefton_projects::worktree_alloc::WorktreeAlloc,
    &dyn wefton_state_ports::store::StatePorts,
    Auth<'_>,
    &WorkerGitCopyReleaseRequest,
) -> Result<WorkerGitCopyRelease, WeftonError>;
type Handback =
    fn(
        &wefton_projects::worktree_sync::WorktreeSync,
        &dyn wefton_state_ports::store::StatePorts,
        Auth<'_>,
        &WorkerGitHandbackRequest,
    ) -> Result<wefton_contracts::platform_policy_records::GitMetadataAuthority, WeftonError>;
type Sync = fn(
    &wefton_projects::project_store::ProjectStore,
    &WorkerGitSyncRequest,
) -> Result<WorkerGitSyncResult, WeftonError>;
#[test]
fn sheet_helper_signatures() {
    let _: Prep = wefton_projects::worktree_alloc::prepare_worker_git_copy;
    let _: Release = wefton_projects::worktree_alloc::release_worker_git_copy;
    let _: Handback = wefton_projects::worktree_sync::hand_back_worker_git;
    let _: Sync = wefton_projects::worktree_sync::sync_worker_git;
}
