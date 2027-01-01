use super::{WorktreeAlloc, WriterWorktree, fixed_error, git_error_for, run};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use wefton_execution_ports::git_identity::{GitIdentity, read_project_identity, wefton_identity};
use wefton_feature_ports::projects::WriterWorktreeUndo;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::filesystem::{AcquisitionRequest, FilesystemBoundary, PinnedEntry};

struct Proof {
    project_id: String,
    repo: String,
    path: String,
    branch: Option<String>,
    base: Option<String>,
    verified: Option<wefton_foundation::git_repo::VerifiedGitFolder>,
    private: bool,
    repo_pin: Box<dyn PinnedEntry>,
    directory: Box<dyn PinnedEntry>,
    parent: Box<dyn FilesystemBoundary>,
    leaf: PathBuf,
    _owned: Option<Box<dyn wefton_state_ports::filesystem::OwnedEntry>>,
    #[cfg(target_os = "linux")]
    journal: Option<super::linux_copy_journal::Journal>,
    outcome: Mutex<Option<WriterWorktreeUndo>>,
}

pub(super) fn unproven() -> WeftonError {
    fixed_error(
        ErrorCode::Conflict,
        "worktree rollback ownership could not be verified",
        "worktree_ownership_unproven",
    )
}

fn proof(record: &WriterWorktree) -> Result<&Proof, WeftonError> {
    record
        .proof::<Proof>()
        .filter(|proof| {
            record.created && record.path == proof.path && record.branch == proof.branch
        })
        .ok_or_else(unproven)
}

#[cfg(windows)]
pub(super) fn allocation(
    filesystem: &dyn wefton_state_ports::filesystem::FilesystemPort,
    record: &WriterWorktree,
) -> Result<Option<super::win_allocation::WriterAllocation>, WeftonError> {
    let proof = proof(record)?;
    let (Some(branch), Some(base)) = (&proof.branch, &proof.base) else {
        return Ok(None);
    };
    if !proof.private {
        return Ok(None);
    }
    proof.parent.validate_for_launch()?;
    proof.directory.check()?;
    proof.repo_pin.check()?;
    let root = proof.directory.identity().ok_or_else(unproven)?;
    if proof.parent.stat(&proof.leaf)?.as_ref() != Some(&root) {
        return Err(unproven());
    }
    let git_dir = |path: &str| filesystem.checked_path(&Path::new(path).join(".git"), false);
    let worker_git = git_dir(&proof.path)?;
    worker_git.check()?;
    let repo_git = git_dir(&proof.repo)?;
    repo_git.check()?;
    use super::win_allocation::{WriterAllocation, directory_key};
    Ok(Some(WriterAllocation {
        path: proof.path.clone(),
        repository: proof.repo.clone(),
        branch: branch.clone(),
        base: base.clone(),
        root: directory_key(&root)?,
        parent: directory_key(&proof.parent.identity())?,
        metadata: directory_key(&worker_git.identity().ok_or_else(unproven)?)?,
        integration: directory_key(&repo_git.identity().ok_or_else(unproven)?)?,
    }))
}

pub(super) fn proven_project(record: &WriterWorktree) -> Result<&str, WeftonError> {
    Ok(&proof(record)?.project_id)
}

pub(super) fn proven_repo(record: &WriterWorktree) -> Result<&str, WeftonError> {
    Ok(&proof(record)?.repo)
}

fn branch_exists(branch: &str, repo: &str, path: &str) -> WeftonError {
    let mut error = fixed_error(
        ErrorCode::Conflict,
        &format!(
            "branch {branch} already exists in {repo}; pick another --name or remove the branch yourself"
        ),
        "worktree_branch_exists",
    );
    error
        .details
        .insert("branch".into(), JsonValue::String(branch.into()));
    error
        .details
        .insert("worktree".into(), JsonValue::String(path.into()));
    error
}

fn branch_tip(
    alloc: &WorktreeAlloc,
    repo: &str,
    branch_ref: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<Option<String>, WeftonError> {
    let out = run(
        alloc,
        repo,
        &["rev-parse", "--verify", "--quiet", branch_ref],
        whose,
    )?;
    match out.exit_code {
        0 => oid(&out.stdout).map(Some),
        1 => Ok(None),
        _ => Err(git_error_for(
            "rev-parse",
            &String::from_utf8_lossy(&out.stderr),
            repo,
        )),
    }
}

fn oid(bytes: &[u8]) -> Result<String, WeftonError> {
    let value = std::str::from_utf8(bytes).map_err(|_| unproven())?.trim();
    if !matches!(value.len(), 40 | 64) || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(unproven());
    }
    Ok(value.into())
}

/// The commit identity a fresh private tree starts with: the
/// user's own from the source project's configuration, or a wefton
/// identity naming the agent. `None` only when the source names no
/// identity and no agent name reached the allocator; the launch
/// boundary still asserts the agent's identity then.
fn commit_identity(
    alloc: &WorktreeAlloc,
    repo: &str,
    agent: Option<&str>,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Option<GitIdentity> {
    let host_env: BTreeMap<String, String> = alloc
        ._environment
        .iter()
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
    if let Some(identity) =
        read_project_identity(alloc._git_run.as_ref(), Path::new(repo), &host_env, whose)
    {
        return Some(identity);
    }
    agent.map(wefton_identity)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn allocate(
    alloc: &WorktreeAlloc,
    repo: &str,
    path: String,
    branch: Option<String>,
    private_linux: bool,
    agent: Option<&str>,
    project_id: &str,
    base_ref: Option<&str>,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<WriterWorktree, WeftonError> {
    let filesystem = alloc._paths.filesystem().ok_or_else(|| {
        fixed_error(
            ErrorCode::Unsupported,
            "writer worktree filesystem is unavailable",
            "writer_worktree_filesystem_unavailable",
        )
    })?;
    let repo_pin = filesystem.checked_path(Path::new(repo), false)?;
    let private_windows = cfg!(windows) && matches!(alloc._platform.as_str(), "win32" | "windows");
    let private = private_linux || private_windows;
    let base = if let Some(branch) = &branch {
        let branch_ref = format!("refs/heads/{branch}");
        if branch_tip(alloc, repo, &branch_ref, whose)?.is_some() {
            return Err(branch_exists(branch, repo, &path));
        }
        let oid = match base_ref {
            Some(ref_name) => {
                wefton_feature_ports::main_ref::resolve_project_main(
                    project_id,
                    Some(ref_name),
                    |r| branch_tip(alloc, repo, &format!("{r}^{{commit}}"), whose),
                )?
                .oid
            }
            None => branch_tip(alloc, repo, "HEAD", whose)?.ok_or_else(unproven)?,
        };
        Some(oid)
    } else {
        None
    };
    let native = Path::new(&path);
    let parent_path = native.parent().ok_or_else(unproven)?;
    let leaf = PathBuf::from(native.file_name().ok_or_else(unproven)?);
    let parent_pin = filesystem.checked_path(parent_path, false)?;
    let parent = filesystem.acquire(&AcquisitionRequest {
        registered_source: parent_path.into(),
        authorized_identity: parent_pin.identity().ok_or_else(unproven)?,
    })?;
    #[cfg(target_os = "linux")]
    let journal = (private_linux && super::linux_copy_journal::managed_leaf(filesystem, native))
        .then(|| super::linux_copy_journal::Journal::begin(parent.as_ref(), &leaf))
        .transpose()?;
    #[cfg(target_os = "linux")]
    let relative = journal
        .as_ref()
        .map_or_else(|| leaf.clone(), |journal| journal.workspace());
    #[cfg(not(target_os = "linux"))]
    let relative = leaf.clone();
    let owned = parent.create_directory(&relative)?;
    let filling_path = parent_path.join(&relative);
    let directory = filesystem.checked_path(&filling_path, false)?;
    if directory.identity().as_ref() != Some(&owned.identity()) {
        return Err(unproven());
    }
    if let (Some(branch), Some(base)) = (&branch, &base) {
        repo_pin.check()?;
        directory.check()?;
        // Only private trees get a fresh config; linked worktrees
        // share the source repo's.
        let identity = || commit_identity(alloc, repo, agent, whose);
        if private_linux {
            #[cfg(target_os = "linux")]
            {
                let result = super::linux_copy::initialize(
                    alloc,
                    repo,
                    filling_path.to_str().ok_or_else(unproven)?,
                    branch,
                    base,
                    identity().as_ref(),
                    whose,
                )
                .and_then(|()| directory.check())
                .and_then(|()| repo_pin.check());
                if let Err(error) = result {
                    // A fresh path is never retried. Leave an interrupted
                    // copy for the same checks as a killed allocation.
                    if leaf
                        .to_str()
                        .and_then(wefton_foundation::core_path_key::fresh_worktree_parts)
                        .is_none()
                        && error.details.get("reason")
                            != Some(&JsonValue::String("cleanup_unconfirmed".into()))
                    {
                        if let Some(journal) = &journal {
                            journal.clear(parent.as_ref())?;
                        } else if !parent.remove_tree_expect(&leaf, &owned.identity())? {
                            return Err(unproven());
                        }
                    }
                    return Err(error);
                }
            }
        } else if private_windows {
            #[cfg(windows)]
            {
                let result = (|| {
                    let format = run(alloc, repo, &["rev-parse", "--show-object-format"], whose)?;
                    if format.exit_code != 0
                        || std::str::from_utf8(&format.stdout)
                            .map_err(|_| unproven())?
                            .trim()
                            != "sha1"
                    {
                        return Err(unproven());
                    }
                    let admin = run(
                        alloc,
                        repo,
                        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
                        whose,
                    )?;
                    if admin.exit_code != 0 {
                        return Err(unproven());
                    }
                    let admin = std::str::from_utf8(&admin.stdout)
                        .map_err(|_| unproven())?
                        .trim();
                    let source = std::path::Path::new(admin);
                    if !source.is_absolute() {
                        return Err(unproven());
                    }
                    let source_pin = filesystem.checked_path(source, false)?;
                    super::win_allocate::initialize(
                        super::win_allocate::CloneScope {
                            fs: filesystem,
                            parent: parent.as_ref(),
                            source_pin: source_pin.as_ref(),
                            source,
                            target: native,
                            target_pin: directory.as_ref(),
                            branch,
                            base,
                            identity: identity().as_ref(),
                            timeout: super::win_writer_budget::CLONE_DEADLINE,
                            max_bytes: super::win_writer_budget::WRITER_BYTES,
                        },
                        alloc._git_run.as_ref(),
                        &alloc._environment,
                        whose,
                    )
                })();
                if let Err(error) = result {
                    if error.details.get("reason")
                        != Some(&JsonValue::String("cleanup_unconfirmed".into()))
                        && !parent.remove_tree_expect(&leaf, &owned.identity())?
                    {
                        return Err(unproven());
                    }
                    return Err(error);
                }
            }
        } else {
            let out = run(
                alloc,
                repo,
                &["worktree", "add", "-b", branch, "--", &path, base],
                whose,
            )?;
            if out.exit_code != 0 {
                owned.remove()?;
                let stderr = String::from_utf8_lossy(&out.stderr);
                if stderr.to_ascii_lowercase().contains("already exists") {
                    return Err(branch_exists(branch, repo, &path));
                }
                return Err(git_error_for(
                    "worktree",
                    &stderr.trim().chars().take(500).collect::<String>(),
                    repo,
                ));
            }
        }
        directory.check().map_err(|_| unproven())?;
    }
    #[cfg(target_os = "linux")]
    let (owned, directory) = if let Some(journal) = &journal {
        let mut owned = owned;
        journal.publish(parent.as_ref(), owned.as_mut(), &leaf)?;
        let directory = filesystem.checked_path(native, false)?;
        if directory.identity().as_ref() != Some(&owned.identity()) {
            return Err(unproven());
        }
        alloc._git_run.publish_copy_progress(100);
        (owned, directory)
    } else {
        (owned, directory)
    };
    let worktree_base = base.clone();
    let proof = Proof {
        project_id: project_id.into(),
        repo: repo.into(),
        path: path.clone(),
        branch: branch.clone(),
        base,
        verified: whose.verified().cloned(),
        private,
        repo_pin,
        directory,
        parent,
        leaf,
        _owned: Some(owned),
        #[cfg(target_os = "linux")]
        journal,
        outcome: Mutex::new(None),
    };
    Ok(WriterWorktree::new(path, branch, Some(Arc::new(proof))).with_base(worktree_base))
}

pub(super) fn adopt(
    alloc: &WorktreeAlloc,
    repo: &str,
    path: &str,
    owned: Box<dyn wefton_state_ports::filesystem::OwnedEntry>,
    verified: Option<wefton_foundation::git_repo::VerifiedGitFolder>,
    project_id: &str,
) -> Result<WriterWorktree, WeftonError> {
    let expected = owned.identity();
    let filesystem = alloc._paths.filesystem().ok_or_else(unproven)?;
    let repo_pin = filesystem.checked_path(Path::new(repo), false)?;
    let native = Path::new(path);
    let parent_path = native.parent().ok_or_else(unproven)?;
    let leaf = PathBuf::from(native.file_name().ok_or_else(unproven)?);
    let parent_pin = filesystem.checked_path(parent_path, false)?;
    let parent = filesystem.acquire(&AcquisitionRequest {
        registered_source: parent_path.into(),
        authorized_identity: parent_pin.identity().ok_or_else(unproven)?,
    })?;
    let directory = filesystem.checked_path(native, false)?;
    if directory.identity().as_ref() != Some(&expected) {
        return Err(unproven());
    }
    let proof = Proof {
        project_id: project_id.into(),
        repo: repo.into(),
        path: path.into(),
        branch: None,
        base: None,
        verified,
        private: true,
        repo_pin,
        directory,
        parent,
        leaf,
        _owned: Some(owned),
        #[cfg(target_os = "linux")]
        journal: None,
        outcome: Mutex::new(None),
    };
    Ok(WriterWorktree::new(
        path.into(),
        None,
        Some(Arc::new(proof)),
    ))
}

#[cfg(target_os = "linux")]
pub(crate) fn finish_worker_copy(record: &WriterWorktree) -> Result<(), WeftonError> {
    let proof = proof(record)?;
    if let Some(journal) = &proof.journal {
        journal.clear(proof.parent.as_ref())?;
    }
    Ok(())
}

// gitrepo-reviewed: undo_allocation
pub(crate) fn undo_allocation(
    alloc: &WorktreeAlloc,
    record: &WriterWorktree,
) -> Result<WriterWorktreeUndo, WeftonError> {
    let proof = proof(record)?;
    // The proof carries the seat and the project it was allocated from.
    let whose = wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(
        std::path::Path::new(&proof.path),
        proof.verified.clone(),
        std::path::Path::new(&proof.repo),
    );

    let mut outcome = proof.outcome.lock().map_err(|_| unproven())?;
    if let Some(outcome) = outcome.as_ref() {
        return Ok(outcome.clone());
    }
    proof.repo_pin.check().map_err(|_| unproven())?;
    proof.directory.check().map_err(|_| unproven())?;
    let kept_branch = if !proof.private
        && let (Some(branch), Some(base)) = (&proof.branch, &proof.base)
    {
        undo_git(alloc, proof, branch, base, &whose)?
    } else {
        let identity = proof.directory.identity().ok_or_else(unproven)?;
        if !proof.parent.remove_tree_expect(&proof.leaf, &identity)? {
            return Err(unproven());
        }
        None
    };
    let result = WriterWorktreeUndo { kept_branch };
    *outcome = Some(result.clone());
    #[cfg(target_os = "linux")]
    if let Some(journal) = &proof.journal {
        journal.clear(proof.parent.as_ref())?;
    }
    Ok(result)
}

fn undo_git(
    alloc: &WorktreeAlloc,
    proof: &Proof,
    branch: &str,
    base: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<Option<String>, WeftonError> {
    super::assert_git_worktree_of(alloc, Some(&proof.repo), &proof.path, whose)?;
    let branch_ref = format!("refs/heads/{branch}");
    let tip = branch_tip(alloc, &proof.repo, &branch_ref, whose)?;
    let deletable = match tip.as_deref() {
        Some(tip) if tip == base => true,
        Some(tip) => {
            let history = run(
                alloc,
                &proof.path,
                &["reflog", "show", "--format=%H %gs", "HEAD"],
                whose,
            )?;
            history.exit_code == 0
                && String::from_utf8_lossy(&history.stdout)
                    .lines()
                    .any(|line| {
                        line.split_once(' ').is_some_and(|(oid, action)| {
                            oid == tip
                                && (action.starts_with("commit: ")
                                    || action.starts_with("commit ("))
                        })
                    })
        }
        None => false,
    };
    proof.repo_pin.check().map_err(|_| unproven())?;
    proof.directory.check().map_err(|_| unproven())?;
    let out = run(
        alloc,
        &proof.repo,
        &["worktree", "remove", "--force", "--", &proof.path],
        whose,
    )?;
    if out.exit_code != 0 {
        return Err(git_error_for(
            "worktree remove",
            &String::from_utf8_lossy(&out.stderr),
            &proof.repo,
        ));
    }
    let Some(tip) = tip else {
        return Ok(None);
    };
    if deletable
        && !branch_checked_out(alloc, &proof.repo, &branch_ref, whose)
        && run(
            alloc,
            &proof.repo,
            &["update-ref", "-d", &branch_ref, &tip],
            whose,
        )
        .is_ok_and(|result| result.exit_code == 0)
    {
        return Ok(None);
    }
    Ok(Some(branch.to_owned()))
}

fn branch_checked_out(
    alloc: &WorktreeAlloc,
    repo: &str,
    branch_ref: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> bool {
    let field = format!("branch {branch_ref}");
    !run(
        alloc,
        repo,
        &["worktree", "list", "--porcelain", "-z"],
        whose,
    )
    .is_ok_and(|out| {
        out.exit_code == 0
            && out.stdout.ends_with(&[0])
            && !out
                .stdout
                .split(|&byte| byte == 0)
                .any(|entry| entry == field.as_bytes())
    })
}
