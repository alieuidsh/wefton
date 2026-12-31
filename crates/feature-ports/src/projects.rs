#[derive(Debug, Clone, PartialEq)]
pub struct ProjectRecord {
    pub id: String,
    pub name: String,
    pub repo: Option<String>,
    pub policy: wefton_foundation::core_error::JsonValue,
    pub created_at: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeRecord {
    pub path: String,
    pub branch: Option<String>,
    pub created: bool,
    proof: Option<crate::projects::WorktreeProof>,
    base: Option<String>,
}

#[derive(Debug, Clone)]
struct WorktreeProof(std::sync::Arc<dyn std::any::Any + Send + Sync>);

impl PartialEq for WorktreeProof {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for WorktreeProof {}

impl WorktreeRecord {
    pub fn new(
        path: String,
        branch: Option<String>,
        proof: Option<std::sync::Arc<dyn std::any::Any + Send + Sync>>,
    ) -> Self {
        Self {
            path,
            branch,
            created: proof.is_some(),
            proof: proof.map(WorktreeProof),
            base: None,
        }
    }

    pub fn with_base(mut self, base: Option<String>) -> Self {
        self.base = base;
        self
    }

    pub fn base(&self) -> Option<&str> {
        self.base.as_deref()
    }

    pub fn proof<T: std::any::Any + Send + Sync>(&self) -> Option<&T> {
        self.proof.as_ref()?.0.downcast_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriterWorktreeUndo {
    pub kept_branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentSelection;

#[derive(Debug, Clone, PartialEq)]
pub struct ProjectSandbox {
    pub project_id: String,
    pub sandbox: Option<wefton_foundation::core_error::JsonValue>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SandboxSetRequest {
    pub actor: String,
    pub project_id: String,
    pub sandbox: Option<wefton_foundation::core_error::JsonValue>,
    pub replace_gpu_windows: bool,
    pub requested_by: Option<String>,
    pub requested_action: String,
}

pub type SandboxMutation<'a> = dyn FnMut(
        Option<&wefton_foundation::core_error::JsonValue>,
        &crate::projects::ProjectRecord,
    ) -> Result<
        Option<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > + 'a;

#[derive(Debug, Clone, PartialEq)]
pub struct WorkerGitCopyRequest {
    pub repo: Option<String>,
    pub worktree: String,
    pub name: Option<String>,
    pub project_id: String,
    pub owner_agent_id: String,
    pub policy: wefton_contracts::platform_policy_records::EffectivePolicy,
    pub max_bytes: u64,
    pub deadline: wefton_contracts::platform_records::PlatformDeadline,
    /// The project row's verified git folder, if the caller read the row.
    pub verified_git_folder: Option<wefton_foundation::git_repo::VerifiedGitFolder>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkerGitCopy {
    pub created: bool,
    pub path: String,
    pub branch: Option<String>,
    pub authority: wefton_contracts::platform_policy_records::GitMetadataAuthority,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkerGitHandbackRequest {
    pub authority: wefton_contracts::platform_policy_records::GitMetadataAuthority,
    pub policy: wefton_contracts::platform_policy_records::EffectivePolicy,
    pub target_ref: String,
    pub proposed_head: String,
    pub max_object_bytes: u64,
    pub max_objects: u64,
    pub max_history_depth: u32,
    pub max_steps: u64,
    pub max_quarantine_bytes: u64,
    pub deadline: wefton_contracts::platform_records::PlatformDeadline,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkerGitCopyReleaseRequest {
    pub authority: wefton_contracts::platform_policy_records::GitMetadataAuthority,
    pub policy: wefton_contracts::platform_policy_records::EffectivePolicy,
    pub force: bool,
    pub deadline: wefton_contracts::platform_records::PlatformDeadline,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkerGitCopyRelease {
    pub removed: bool,
    pub kept_reason: Option<String>,
    pub shared_peers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkerGitSyncRequest {
    pub repo: String,
    pub worktree: String,
    pub from: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum WorkerGitSyncStatus {
    UpToDate,
    Synced,
    Conflict,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WorkerGitSyncResult {
    pub from_head: String,
    pub original_head: String,
    pub snapshot: Option<String>,
    pub to_head: String,
    pub status: crate::projects::WorkerGitSyncStatus,
    pub files: Vec<String>,
}

pub trait ProjectService: Send + Sync {
    fn project_owner(
        &self,
        _project_id: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        Ok(None)
    }
    fn project_main_ref(
        &self,
        _project_id: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        Ok(None)
    }
    fn projects(
        &self,
    ) -> Result<Vec<crate::projects::ProjectRecord>, wefton_foundation::core_error::WeftonError>;
    fn allocate_writer_worktree(
        &self,
        _project_id: &str,
        _path: &str,
        _name: Option<&str>,
    ) -> Result<crate::projects::WorktreeRecord, wefton_foundation::core_error::WeftonError> {
        Err(writer_worktree_unavailable())
    }
    fn allocate_worker_worktree(
        &self,
        project_id: &str,
        path: &str,
        name: Option<&str>,
    ) -> Result<WorktreeRecord, wefton_foundation::core_error::WeftonError> {
        self.allocate_writer_worktree(project_id, path, name)
    }
    /// Exclude another allocation of this worktree while a worker is prepared.
    fn lock_worker_worktree(
        &self,
        _path: &str,
    ) -> Result<
        Option<Box<dyn wefton_state_ports::store::AdvisoryLock>>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(None)
    }
    /// Clear the copy journal after the worker record has committed.
    fn finish_worker_worktree(
        &self,
        _record: &WorktreeRecord,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }
    fn undo_writer_worktree(
        &self,
        _record: &crate::projects::WorktreeRecord,
    ) -> Result<crate::projects::WriterWorktreeUndo, wefton_foundation::core_error::WeftonError>
    {
        Err(writer_worktree_unavailable())
    }
    fn worktrees(
        &self,
        _project_id: &str,
    ) -> Result<Vec<crate::projects::WorktreeRecord>, wefton_foundation::core_error::WeftonError>;
    fn select_environment(
        &self,
        _project_id: &str,
    ) -> Result<crate::projects::EnvironmentSelection, wefton_foundation::core_error::WeftonError>;
    fn set_sandbox(
        &self,
        _request: &crate::projects::SandboxSetRequest,
        _mutate: Option<&mut crate::projects::SandboxMutation>,
    ) -> Result<crate::projects::ProjectSandbox, wefton_foundation::core_error::WeftonError>;
    fn active_worktree_count(
        &self,
        _project_id: &str,
    ) -> Result<usize, wefton_foundation::core_error::WeftonError>;
    fn open_project(
        &self,
        _name: &str,
        _repo: Option<&str>,
        _policy: Option<wefton_foundation::core_error::JsonValue>,
        _actor: &str,
    ) -> Result<crate::projects::ProjectRecord, wefton_foundation::core_error::WeftonError>;
    fn get_project(
        &self,
        _project_id: &str,
    ) -> Result<crate::projects::ProjectRecord, wefton_foundation::core_error::WeftonError>;
    /// The project row's verified git folder, if the row names one. Rows stored by an
    /// older wefton name none; their calls fall back to the legacy road.
    fn verified_git_folder(
        &self,
        _project_id: &str,
    ) -> Option<wefton_foundation::git_repo::VerifiedGitFolder> {
        None
    }
    fn effective_project_limits(
        &self,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn prepare_worker_git_copy(
        &self,
        _request: &crate::projects::WorkerGitCopyRequest,
    ) -> Result<crate::projects::WorkerGitCopy, wefton_foundation::core_error::WeftonError> {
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
    fn hand_back_worker_git(
        &self,
        _request: &crate::projects::WorkerGitHandbackRequest,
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
    fn release_worker_git_copy(
        &self,
        _request: &crate::projects::WorkerGitCopyReleaseRequest,
    ) -> Result<crate::projects::WorkerGitCopyRelease, wefton_foundation::core_error::WeftonError>
    {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "worker Git copy cleanup is unavailable".to_owned(),
            details: std::collections::BTreeMap::from([(
                "reason".to_owned(),
                wefton_foundation::core_error::JsonValue::String(
                    "git_metadata_cleanup_unavailable".to_owned(),
                ),
            )]),
        })
    }
    fn sync_worker_git(
        &self,
        _request: &crate::projects::WorkerGitSyncRequest,
    ) -> Result<crate::projects::WorkerGitSyncResult, wefton_foundation::core_error::WeftonError>
    {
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
}

fn writer_worktree_unavailable() -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "writer worktree owner is unavailable".into(),
        details: [(
            "reason".into(),
            JsonValue::String("writer_worktree_unavailable".into()),
        )]
        .into(),
    }
}
