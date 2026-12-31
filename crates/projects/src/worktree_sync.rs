#[derive(Clone)]
pub struct WorktreeSync {
    _process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    _paths: std::sync::Arc<dyn crate::worktree_share::HostPathProbe>,
    _environment: wefton_contracts::child_env::ChildEnvironment,
    _platform: String,
    _git_run: std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>,
    _projects: std::sync::Arc<dyn wefton_feature_ports::projects::ProjectService>,
}

pub fn worktree_sync(
    _process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    _paths: std::sync::Arc<dyn crate::worktree_share::HostPathProbe>,
    _environment: wefton_contracts::child_env::ChildEnvironment,
    _platform: &str,
    _git_run: std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>,
    _projects: std::sync::Arc<dyn wefton_feature_ports::projects::ProjectService>,
) -> crate::worktree_sync::WorktreeSync {
    WorktreeSync {
        _process,
        _paths,
        _environment,
        _platform: _platform.to_owned(),
        _git_run,
        _projects,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncRequest {
    pub repo: String,
    pub worktree: String,
    pub from: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncStatus {
    UpToDate,
    Synced,
    Conflict,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncResult {
    pub from_head: String,
    pub original_head: String,
    pub snapshot: Option<String>,
    pub to_head: String,
    pub status: crate::worktree_sync::SyncStatus,
    pub files: Vec<String>,
}

pub fn sync_worktree_git(
    _sync: &crate::worktree_sync::WorktreeSync,
    _request: &crate::worktree_sync::SyncRequest,
) -> Result<crate::worktree_sync::SyncResult, wefton_foundation::core_error::WeftonError> {
    use wefton_feature_ports::projects::{WorkerGitSyncRequest, WorkerGitSyncStatus};

    let result = _sync._projects.sync_worker_git(&WorkerGitSyncRequest {
        repo: _request.repo.clone(),
        worktree: _request.worktree.clone(),
        from: _request.from.clone(),
    })?;
    Ok(SyncResult {
        from_head: result.from_head,
        original_head: result.original_head,
        snapshot: result.snapshot,
        to_head: result.to_head,
        status: match result.status {
            WorkerGitSyncStatus::UpToDate => SyncStatus::UpToDate,
            WorkerGitSyncStatus::Synced => SyncStatus::Synced,
            WorkerGitSyncStatus::Conflict => SyncStatus::Conflict,
        },
        files: result.files,
    })
}

pub fn hand_back_worker_git(
    _sync: &crate::worktree_sync::WorktreeSync,
    _state: &dyn wefton_state_ports::store::StatePorts,
    _authorization: (
        &dyn wefton_feature_ports::isolation::LaunchAuthorization,
        &dyn wefton_feature_ports::intake::EffectAuthorization,
    ),
    _request: &wefton_feature_ports::projects::WorkerGitHandbackRequest,
) -> Result<
    wefton_contracts::platform_policy_records::GitMetadataAuthority,
    wefton_foundation::core_error::WeftonError,
> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "worker Git hand-back is unavailable".to_owned(),
        details: std::collections::BTreeMap::from([(
            "reason".to_owned(),
            wefton_foundation::core_error::JsonValue::String(
                "git_metadata_handback_unavailable".to_owned(),
            ),
        )]),
    })
}

pub fn sync_worker_git(
    _store: &crate::project_store::ProjectStore,
    _request: &wefton_feature_ports::projects::WorkerGitSyncRequest,
) -> Result<
    wefton_feature_ports::projects::WorkerGitSyncResult,
    wefton_foundation::core_error::WeftonError,
> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "worker Git copy is unavailable".to_owned(),
        details: std::collections::BTreeMap::from([(
            "reason".to_owned(),
            wefton_foundation::core_error::JsonValue::String(
                "git_metadata_copy_unavailable".to_owned(),
            ),
        )]),
    })
}
