use super::{ClosedWriterClone, FilesystemBoundary, WeftonError, refused};
use crate::app_entry::win_candidate::{CandidateRequest, valid_component};
use std::{
    path::{Path, PathBuf},
    sync::MutexGuard,
};
use wefton_contracts::{
    platform_records::BackendSpawnRequest, platform_tree_records::ProcessTreeIdentity,
};
use wefton_execution_ports::isolation_backend::RetainedBackend;
use wefton_isolation_backends::{
    win_mxc_retained::WinMxcRetained,
    win_paths::{GrantedAccess, LogicalAlias, map_native_paths},
};
use wefton_state_ports::filesystem::{EntryKind, OwnedEntry, PinnedEntry};

pub struct WriterCleanupScope<'a> {
    pub parent: &'a dyn FilesystemBoundary,
    pub parent_path: &'a Path,
    pub leaf: &'a str,
    pub clone: &'a dyn OwnedEntry,
    pub integration_path: &'a Path,
    pub integration: &'a dyn PinnedEntry,
}

fn normalize(path: &Path) -> Result<PathBuf, WeftonError> {
    path.to_str()
        .map(|text| PathBuf::from(text.to_lowercase()))
        .ok_or_else(invalid)
}

fn invalid() -> WeftonError {
    refused("win_writer_close_binding_invalid")
}

pub(super) struct AuthorizedCandidate {
    project: String,
    agent: String,
    task: String,
    revision: u64,
    branch: String,
    base: String,
    tip: String,
    epoch: u64,
}

impl<'a> ClosedWriterClone<'a> {
    pub(super) fn authorize_candidate(
        &self,
        candidate: &CandidateRequest<'_>,
    ) -> Result<u64, WeftonError> {
        let auth = self.authorized.as_ref().ok_or_else(invalid)?;
        if candidate.project_id != auth.project
            || candidate.agent_id != auth.agent
            || candidate.task_id != auth.task
            || candidate.report_revision != auth.revision
            || candidate.assigned_branch != auth.branch
            || candidate.expected_base != auth.base
            || candidate.nominated_tip != auth.tip
        {
            return Err(invalid());
        }
        self.integration_pin.check()?;
        self.parent.validate_for_launch()?;
        if self.parent.stat(Path::new(self.leaf))?.as_ref() != Some(&self.root) {
            return Err(invalid());
        }
        Ok(auth.epoch)
    }
    pub(crate) fn from_closed_receipt(
        scope: &WriterCleanupScope<'a>,
        candidate: &CandidateRequest<'_>,
        receipt: &crate::windows_writer::ClosedReceipt,
    ) -> Result<Self, WeftonError> {
        use wefton_projects::worktree_alloc::win_allocation::directory_key;
        candidate.validate()?;
        let root = scope.clone.identity();
        let repo = scope.integration.identity().ok_or_else(invalid)?;
        let allocation = &receipt.allocation;
        if !valid_component(scope.leaf)
            || scope.parent_path.join(scope.leaf) != Path::new(&allocation.path)
            || Path::new(&allocation.repository).join(".git") != scope.integration_path
            || directory_key(&scope.parent.identity())? != allocation.parent
            || directory_key(&root)? != allocation.root
            || directory_key(&repo)? != allocation.integration
            || scope.parent.stat(Path::new(scope.leaf))?.as_ref() != Some(&root)
            || candidate.assigned_branch != allocation.branch
            || candidate.expected_base != allocation.base
        {
            return Err(invalid());
        }
        scope.integration.check()?;
        scope.parent.validate_for_launch()?;
        Ok(Self {
            parent: scope.parent,
            integration_pin: scope.integration,
            leaf: scope.leaf,
            root,
            integration_repo: repo,
            authorized: Some(AuthorizedCandidate {
                project: candidate.project_id.into(),
                agent: candidate.agent_id.into(),
                task: candidate.task_id.into(),
                revision: candidate.report_revision,
                branch: candidate.assigned_branch.into(),
                base: candidate.expected_base.into(),
                tip: candidate.nominated_tip.into(),
                epoch: receipt.epoch,
            }),
        })
    }

    pub fn after_retained_close(
        scope: &WriterCleanupScope<'a>,
        candidate: &CandidateRequest<'_>,
        running: &BackendSpawnRequest,
        tree: &ProcessTreeIdentity,
        retained: &WinMxcRetained,
        _exclusion: &'a MutexGuard<'_, ()>,
    ) -> Result<Self, WeftonError> {
        candidate.validate()?;
        let work = &running.work;
        if candidate.project_id != work.project_id
            || candidate.agent_id != work.agent_id
            || !work.task_ids.iter().any(|id| id == candidate.task_id)
            || work.owner_epoch == 0
            || work.owner_epoch != tree.owner_epoch
            || !valid_component(scope.leaf)
            || !scope.parent_path.is_absolute()
            || !scope.integration_path.is_absolute()
        {
            return Err(invalid());
        }
        let [root] = running.policy.approved_root_identities.as_slice() else {
            return Err(invalid());
        };
        if !running.policy.git_metadata_roots.is_empty() {
            return Err(invalid());
        }
        let parent_pin = wefton_host_state::fs_identity::checked_path(scope.parent_path, false)?;
        let worker_path = scope.parent_path.join(scope.leaf);
        let worker_pin = wefton_host_state::fs_identity::checked_path(&worker_path, false)?;
        let repo_pin = wefton_host_state::fs_identity::checked_path(scope.integration_path, false)?;
        let repo = scope.integration.identity().ok_or_else(invalid)?;
        let worker = scope.clone.identity();
        let leaf = Path::new(scope.leaf);
        if parent_pin.identity().as_ref() != Some(&scope.parent.identity())
            || worker_pin.identity().as_ref() != Some(&worker)
            || repo_pin.identity().as_ref() != Some(&repo)
            || scope.parent.stat(leaf)?.as_ref() != Some(&worker)
            || worker.kind != EntryKind::Directory
            || repo.kind != EntryKind::Directory
            || worker == repo
            || worker == scope.parent.identity()
        {
            return Err(invalid());
        }
        let root_pin = wefton_host_state::fs_identity::checked_path(Path::new(root), false)?;
        if root_pin.identity().as_ref() != Some(&worker)
            || !map_native_paths(&running.policy)?.iter().any(|grant| {
                grant.alias == LogicalAlias::Work && grant.access == GrantedAccess::Writable
            })
        {
            return Err(invalid());
        }
        let resolve = |path: &Path| path.canonicalize().map_err(|_| invalid());
        let worker_path = normalize(&resolve(&worker_path)?)?;
        let repo_path = normalize(&resolve(scope.integration_path)?)?;
        if worker_path.starts_with(&repo_path) || repo_path.starts_with(&worker_path) {
            return Err(invalid());
        }
        scope.integration.check()?;
        scope.parent.validate_for_launch()?;
        worker_pin.check()?;
        parent_pin.check()?;
        repo_pin.check()?;
        root_pin.check()?;
        retained.close(running, tree)?;
        Ok(Self {
            parent: scope.parent,
            integration_pin: scope.integration,
            leaf: scope.leaf,
            root: worker,
            integration_repo: repo,
            authorized: Some(AuthorizedCandidate {
                project: candidate.project_id.into(),
                agent: candidate.agent_id.into(),
                task: candidate.task_id.into(),
                revision: candidate.report_revision,
                branch: candidate.assigned_branch.into(),
                base: candidate.expected_base.into(),
                tip: candidate.nominated_tip.into(),
                epoch: work.owner_epoch,
            }),
        })
    }
}
