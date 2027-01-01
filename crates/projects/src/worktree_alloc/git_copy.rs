use super::{WorktreeAlloc, fixed_error, ownership};
use wefton_feature_ports::projects::WorkerGitCopy;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerSourceRecord {
    pub toplevel: String,
    pub common_dir: String,
    pub head: String,
    pub branch: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivateGitCopyRequest {
    pub actor: String,
    pub repo: String,
    pub worktree: String,
    pub name: Option<String>,
    pub project_id: String,
    pub owner_agent_id: String,
    pub source: WorkerSourceRecord,
    pub verified_git_folder: Option<wefton_foundation::git_repo::VerifiedGitFolder>,
    pub write_roots: Vec<String>,
}

fn refuse(reason: &str) -> WeftonError {
    fixed_error(
        ErrorCode::IntegrityFailure,
        "worker Git copy refused",
        reason,
    )
}

// No caller yet: kept for native Windows, which comes later.
pub fn prepare_worker_git_copy(
    _alloc: &WorktreeAlloc,
    _state: &dyn wefton_state_ports::store::StatePorts,
    _authorization: (
        &dyn wefton_feature_ports::isolation::LaunchAuthorization,
        &dyn wefton_feature_ports::intake::EffectAuthorization,
    ),
    _request: &PrivateGitCopyRequest,
) -> Result<WorkerGitCopy, WeftonError> {
    #[cfg(windows)]
    if matches!(_alloc._platform.as_str(), "windows" | "win32") {
        return prepare_windows(_alloc, _state, _authorization.1, _request);
    }
    Err(refuse("use_shared_copy_primitive"))
}

pub fn undo_private_git_copy(
    alloc: &WorktreeAlloc,
    copy: &WorkerGitCopy,
) -> Result<(), WeftonError> {
    let mut copies = alloc
        ._private_copies
        .lock()
        .map_err(|_| refuse("copy_registry_unavailable"))?;
    let (authority, owned, _) = copies
        .get(&copy.path)
        .ok_or_else(|| refuse("copy_ownership_unproven"))?;
    if *authority != copy.authority || !copy.created {
        return Err(refuse("copy_ownership_unproven"));
    }
    ownership::undo_allocation(alloc, owned)?;
    copies.remove(&copy.path);
    Ok(())
}

pub fn register_private_git_copy(
    alloc: &WorktreeAlloc,
    repo: &str,
    project_id: &str,
    copy: &WorkerGitCopy,
    owned: Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
    verified: Option<wefton_foundation::git_repo::VerifiedGitFolder>,
) -> Result<(), WeftonError> {
    if !copy.created || copy.path != copy.authority.copy_worktree_identity {
        return Err(refuse("copy_ownership_unproven"));
    }
    let owned = ownership::adopt(alloc, repo, &copy.path, owned, verified, project_id)?;
    let mut copies = alloc
        ._private_copies
        .lock()
        .map_err(|_| refuse("copy_registry_unavailable"))?;
    if copies.contains_key(&copy.path) {
        return Err(refuse("copy_already_registered"));
    }
    copies.insert(
        copy.path.clone(),
        (copy.authority.clone(), owned, project_id.into()),
    );
    Ok(())
}

#[cfg(windows)]
// gitrepo-reviewed: prepare_windows
fn prepare_windows(
    alloc: &WorktreeAlloc,
    state: &dyn wefton_state_ports::store::StatePorts,
    effects: &dyn wefton_feature_ports::intake::EffectAuthorization,
    request: &PrivateGitCopyRequest,
) -> Result<WorkerGitCopy, WeftonError> {
    use std::path::Path;
    use wefton_contracts::platform_policy_records::GitMetadataAuthority;
    use wefton_feature_ports::intake::EffectScope;
    use wefton_foundation::core_ids::{new_id, opaque_id_text};
    let destination = Path::new(&request.worktree);
    let parent = destination
        .parent()
        .ok_or_else(|| refuse("copy_root_unproven"))?;
    let native = state.filesystem();
    let registered = native.bound_data_root()?;
    let parent_pin = native.checked_path(parent, false)?;
    let repo_pin = native.checked_path(Path::new(&request.repo), false)?;
    let common_pin = native.checked_path(Path::new(&request.source.common_dir), false)?;
    if !destination.is_absolute()
        || !parent.starts_with(&registered)
        || !request
            .write_roots
            .iter()
            .any(|root| Path::new(root) == parent)
        || native
            .checked_path(Path::new(&request.source.toplevel), false)?
            .identity()
            != repo_pin.identity()
    {
        return Err(refuse("copy_root_unproven"));
    }
    let scope = EffectScope {
        project_id: Some(request.project_id.clone()),
        task_id: None,
        workspace_root: Some(destination.to_path_buf()),
        workspace_identity: None,
        resource: Some("worker_git_copy".into()),
        runtime_id: None,
        plugin_id: None,
        run_id: None,
    };
    let operation = "projects.worker_git_copy";
    let authorization = effects.authorize_effect(&request.actor, operation, &scope)?;
    let mut issued = None;
    // The request's repo comes from the project record, so the copy verifies
    // against it.
    let whose = wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(
        std::path::Path::new(&request.worktree),
        request.verified_git_folder.clone(),
        std::path::Path::new(&request.repo),
    );
    let performed = effects.with_effect(
        &authorization,
        &request.actor,
        operation,
        &scope,
        &mut || {
            if issued.is_some() {
                return Err(refuse("copy_already_registered"));
            }
            let read = |args: &[&str]| -> Result<String, WeftonError> {
                let out = super::run(alloc, &request.repo, args, &whose)?;
                if out.exit_code != 0 {
                    return Err(refuse("copy_source_changed"));
                }
                Ok(std::str::from_utf8(&out.stdout)
                    .map_err(|_| refuse("copy_source_changed"))?
                    .trim()
                    .into())
            };
            let full_ref = format!("refs/heads/{}", request.source.branch);
            let sym = super::run(
                alloc,
                &request.repo,
                &["symbolic-ref", "--quiet", &full_ref],
                &whose,
            )?;
            if sym.exit_code != 1 {
                return Err(refuse("copy_source_changed"));
            }
            let head = read(&[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{full_ref}^{{commit}}"),
            ])?;
            let common = read(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
            if head != request.source.head
                || native.checked_path(Path::new(&common), false)?.identity()
                    != common_pin.identity()
            {
                return Err(refuse("copy_source_changed"));
            }
            parent_pin.check()?;
            repo_pin.check()?;
            common_pin.check()?;
            let id = new_id("gitcopy")?;
            let mut copies = alloc
                ._private_copies
                .lock()
                .map_err(|_| refuse("copy_registry_unavailable"))?;
            if copies.contains_key(&request.worktree) {
                return Err(refuse("copy_already_registered"));
            }
            let owned = super::ensure_writer_worktree(
                alloc,
                &super::WriterWorktreeRequest {
                    repo: Some(request.repo.clone()),
                    worktree: request.worktree.clone(),
                    name: request.name.clone(),
                    project_id: request.project_id.clone(),
                    verified_git_folder: request.verified_git_folder.clone(),
                },
            )?;
            let build = (|| {
                let branch = owned
                    .branch
                    .as_ref()
                    .ok_or_else(|| refuse("copy_source_changed"))?;
                let actual = super::run(
                    alloc,
                    &owned.path,
                    &["rev-parse", "--verify", "HEAD^{commit}"],
                    &whose,
                )?;
                if actual.exit_code != 0
                    || std::str::from_utf8(&actual.stdout)
                        .map_err(|_| refuse("copy_source_changed"))?
                        .trim()
                        != head
                {
                    return Err(refuse("copy_source_changed"));
                }
                let metadata = Path::new(&owned.path).join(".git");
                native.checked_path(&metadata, false)?.check()?;
                Ok::<_, WeftonError>(WorkerGitCopy {
                    created: true,
                    path: owned.path.clone(),
                    branch: owned.branch.clone(),
                    authority: GitMetadataAuthority {
                        authority_ref: opaque_id_text(&id).into(),
                        owner_agent_id: request.owner_agent_id.clone(),
                        own_branch_ref: format!("refs/heads/{branch}"),
                        expected_head: head,
                        source_repository_identity: request.source.common_dir.clone(),
                        copy_worktree_identity: owned.path.clone(),
                        copy_metadata_identity: metadata
                            .to_str()
                            .ok_or_else(|| refuse("copy_root_unproven"))?
                            .into(),
                    },
                })
            })();
            match build {
                Ok(copy) => {
                    copies.insert(
                        copy.path.clone(),
                        (copy.authority.clone(), owned, request.project_id.clone()),
                    );
                    issued = Some(copy);
                    Ok(())
                }
                Err(error) => {
                    ownership::undo_allocation(alloc, &owned)?;
                    Err(error)
                }
            }
        },
    );
    match (performed, issued) {
        (Ok(()), Some(copy)) => Ok(copy),
        (Err(error), Some(copy)) => {
            undo_private_git_copy(alloc, &copy)?;
            Err(error)
        }
        (Err(error), None) => Err(error),
        _ => Err(refuse("copy_ownership_unproven")),
    }
}
