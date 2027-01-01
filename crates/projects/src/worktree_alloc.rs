#[derive(Clone)]
pub struct WorktreeAlloc {
    _process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    _paths: std::sync::Arc<dyn crate::worktree_share::HostPathProbe>,
    _environment: wefton_contracts::child_env::ChildEnvironment,
    _platform: String,
    _git_run: std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>,
    _reopen_command: Option<String>,
    _private_copies: PrivateCopies,
}

type PrivateCopies = std::sync::Arc<
    std::sync::Mutex<
        std::collections::BTreeMap<
            String,
            (
                wefton_contracts::platform_policy_records::GitMetadataAuthority,
                WriterWorktree,
                String,
            ),
        >,
    >,
>;

pub fn worktree_alloc(
    _process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    _paths: std::sync::Arc<dyn crate::worktree_share::HostPathProbe>,
    _environment: wefton_contracts::child_env::ChildEnvironment,
    _platform: &str,
    _git_run: std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>,
) -> crate::worktree_alloc::WorktreeAlloc {
    WorktreeAlloc {
        _process,
        _paths,
        _environment,
        _platform: _platform.to_owned(),
        _git_run,
        _reopen_command: None,
        _private_copies: Default::default(),
    }
}

impl WorktreeAlloc {
    /// Supply a complete project-open repair command for Git refusals.
    pub fn with_reopen_command(mut self, command: Option<String>) -> Self {
        self._reopen_command = command;
        self
    }

    fn git_repo(
        &self,
        whose: &wefton_foundation::git_repo::GitRepo,
    ) -> wefton_foundation::git_repo::GitRepo {
        match self._reopen_command.as_ref() {
            Some(command) => whose.clone().with_reopen_command(command.clone()),
            None => whose.clone(),
        }
    }
}

mod git_copy;
#[cfg(target_os = "linux")]
mod linux_copy;
#[cfg(target_os = "linux")]
mod linux_copy_journal;
mod ownership;
#[cfg(target_os = "linux")]
pub(crate) use ownership::finish_worker_copy;

#[cfg(windows)]
pub(crate) mod win_allocate;
#[cfg(windows)]
pub mod win_allocation;
pub mod win_private_writer;
pub mod win_writer_budget;
pub use git_copy::{
    PrivateGitCopyRequest, WorkerSourceRecord, prepare_worker_git_copy, register_private_git_copy,
    undo_private_git_copy,
};

pub fn writer_worktree_alloc(
    process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    filesystem: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
    environment: wefton_contracts::child_env::ChildEnvironment,
    platform: &str,
    git: std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>,
) -> WorktreeAlloc {
    worktree_alloc(
        process,
        std::sync::Arc::new(crate::project_store::SyncPathProbe { filesystem }),
        environment,
        platform,
        git,
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriterWorktreeRequest {
    pub repo: Option<String>,
    pub worktree: String,
    pub name: Option<String>,
    pub project_id: String,
    /// The project row's verified git folder, if the caller read the row.
    pub verified_git_folder: Option<wefton_foundation::git_repo::VerifiedGitFolder>,
}

pub type WriterWorktree = wefton_feature_ports::projects::WorktreeRecord;

pub fn ensure_writer_worktree(
    _alloc: &crate::worktree_alloc::WorktreeAlloc,
    _request: &crate::worktree_alloc::WriterWorktreeRequest,
) -> Result<crate::worktree_alloc::WriterWorktree, wefton_foundation::core_error::WeftonError> {
    ensure_worktree(_alloc, _request, false, None)
}

// gitrepo-reviewed: ensure_worktree
pub(crate) fn ensure_worktree(
    _alloc: &WorktreeAlloc,
    _request: &WriterWorktreeRequest,
    private_linux: bool,
    base_ref: Option<&str>,
) -> Result<WriterWorktree, wefton_foundation::core_error::WeftonError> {
    validate_path(&_request.worktree)?;
    if let Some(repo) = _request.repo.as_deref() {
        validate_path(repo)?;
    }
    let path = &_request.worktree;
    #[cfg(target_os = "linux")]
    let copy_journal = private_linux && linux_copy_journal::has_journal(_alloc, path)?;
    #[cfg(not(target_os = "linux"))]
    let copy_journal = false;
    if !copy_journal && _alloc._paths.is_directory(path) {
        let whose = match _request.repo.as_deref() {
            Some(repo) => wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(
                std::path::Path::new(path),
                _request.verified_git_folder.clone(),
                std::path::Path::new(repo),
            ),
            // Without a recorded repo the assert below runs no git at all.
            None => wefton_foundation::git_repo::GitRepo::wefton_made(),
        };
        #[cfg(windows)]
        if matches!(_alloc._platform.as_str(), "win32" | "windows")
            && let Some(repo) = _request.repo.as_deref()
            && _alloc._paths.is_directory(repo)
            && is_git_repo(_alloc, repo, &whose)?
        {
            return Err(ownership::unproven());
        }
        assert_git_worktree_of(_alloc, _request.repo.as_deref(), path, &whose)?;
        let path = _alloc
            ._paths
            .real_path(path)?
            .unwrap_or_else(|| path.clone());
        return Ok(WriterWorktree::new(path, None, None));
    }
    if !copy_journal && _alloc._paths.real_path(path)?.is_some() {
        return Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Conflict,
            message: format!("worktree path already exists: {path}"),
            details: Default::default(),
        });
    }
    let native = std::path::Path::new(path);
    let parent = native.parent().ok_or_else(parent_missing)?;
    let leaf = native.file_name().ok_or_else(parent_missing)?;
    let parent_text = parent.to_str().ok_or_else(parent_missing)?;
    let parent = _alloc
        ._paths
        .real_path(parent_text)?
        .ok_or_else(parent_missing)?;
    if !_alloc._paths.is_directory(&parent) {
        return Err(parent_missing());
    }
    let resolved = std::path::Path::new(&parent).join(leaf);
    let resolved = resolved.to_str().ok_or_else(parent_missing)?.to_owned();
    let repo = _request
        .repo
        .as_deref()
        .filter(|r| !r.is_empty() && _alloc._paths.is_directory(r));
    let repo = match repo {
        Some(repo) => repo,
        None => {
            return Err(missing(
                &resolved,
                "the project has no repo folder to create it from",
            ));
        }
    };
    let repo = _alloc
        ._paths
        .real_path(repo)?
        .unwrap_or_else(|| repo.to_owned());
    let whose = wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(
        std::path::Path::new(&resolved),
        _request.verified_git_folder.clone(),
        std::path::Path::new(&repo),
    );
    if !is_git_repo(_alloc, &repo, &whose)? {
        return ownership::allocate(
            _alloc,
            &repo,
            resolved,
            None,
            false,
            _request.name.as_deref(),
            &_request.project_id,
            None,
            &whose,
        );
    }
    let branch = branch_name_for(_request.name.as_deref(), &_request.project_id)?;
    if branch.contains("..")
        || branch.starts_with('-')
        || !branch
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._/-".contains(&c))
    {
        return Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::InvalidInput,
            message: format!("invalid branch name: {branch}"),
            details: Default::default(),
        });
    }
    ownership::allocate(
        _alloc,
        &repo,
        resolved,
        Some(branch),
        private_linux,
        _request.name.as_deref(),
        &_request.project_id,
        base_ref,
        &whose,
    )
}

pub(crate) fn allocated_project(
    record: &WriterWorktree,
) -> Result<&str, wefton_foundation::core_error::WeftonError> {
    ownership::proven_project(record)
}

pub fn undo_writer_worktree(
    alloc: &WorktreeAlloc,
    repo: &str,
    made: &WriterWorktree,
) -> Result<
    wefton_feature_ports::projects::WriterWorktreeUndo,
    wefton_foundation::core_error::WeftonError,
> {
    let proven_repo = ownership::proven_repo(made)?;
    if alloc._paths.real_path(repo)?.as_deref() != Some(proven_repo) {
        return Err(ownership::unproven());
    }
    // The proof inside `made` already names the seat and the project it was
    // allocated from; the value is built there.
    undo_allocation(alloc, made)
}

pub(crate) use ownership::undo_allocation;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeRemoval {
    pub removed: bool,
    pub kept_reason: Option<String>,
    pub shared_peers: Vec<String>,
}

pub fn remove_writer_worktree(
    _alloc: &crate::worktree_alloc::WorktreeAlloc,
    _repo: &str,
    _path: &str,
    _force: bool,
) -> Result<crate::worktree_alloc::WorktreeRemoval, wefton_foundation::core_error::WeftonError> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "worktree removal is not available".to_owned(),
        details: std::collections::BTreeMap::from([(
            "reason".to_owned(),
            wefton_foundation::core_error::JsonValue::String(
                "worktree_removal_unavailable".to_owned(),
            ),
        )]),
    })
}

pub fn branch_name_for(
    _name: Option<&str>,
    _project_id: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    fn sanitize(value: &str, limit: usize) -> String {
        let mut result = String::new();
        let mut replacing = false;
        for c in value.to_lowercase().chars() {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-') {
                result.push(c);
                replacing = false;
            } else if !replacing {
                result.push('-');
                replacing = true;
            }
        }
        result
            .trim_matches(['-', '.'])
            .chars()
            .take(limit)
            .collect()
    }
    let project = sanitize(_project_id, 16);
    if project.is_empty() {
        return Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::InvalidInput,
            message: "projectId is required to create an automatic worktree branch".to_owned(),
            details: Default::default(),
        });
    }
    let base = sanitize(_name.unwrap_or(""), 40);
    let base = if base.is_empty() {
        let id = wefton_foundation::core_ids::new_id("agent")?;
        let text = wefton_foundation::core_ids::opaque_id_text(&id);
        format!("agent-{}", &text[text.len() - 6..])
    } else {
        base
    };
    Ok(format!("wefton/{project}/{base}"))
}

/// The full ref of a seat branch as written down when the seat was made:
/// the stored short name (`wefton/<project>/<leaf>`) or an already-full
/// ref. `None` when nothing usable was stored, so the caller falls back
/// to the name-derived branch of a seat made before branches were stored.
pub fn stored_branch_ref(stored: Option<&str>) -> Option<String> {
    let stored = stored?.trim();
    if stored.is_empty() || stored.contains(['\0', '\n', '\r']) {
        return None;
    }
    if let Some(short) = stored.strip_prefix("refs/heads/") {
        (!short.is_empty()).then(|| stored.to_owned())
    } else {
        Some(format!("refs/heads/{stored}"))
    }
}

/// A seat's branch ref, read from what was written down with the seat
/// when it was made; the name-derived branch only for a seat stored
/// before branches were written down. Nothing guesses a branch from a
/// folder name, or a folder from a branch.
pub fn seat_branch_ref(
    stored: Option<&str>,
    name: Option<&str>,
    project_id: &str,
) -> Result<String, wefton_foundation::core_error::WeftonError> {
    match stored_branch_ref(stored) {
        Some(reference) => Ok(reference),
        None => Ok(format!("refs/heads/{}", branch_name_for(name, project_id)?)),
    }
}

pub fn is_git_repo(
    _alloc: &crate::worktree_alloc::WorktreeAlloc,
    _path: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<bool, wefton_foundation::core_error::WeftonError> {
    validate_path(_path)?;
    let args = vec!["rev-parse".to_owned(), "--git-dir".to_owned()];
    let output = _alloc._git_run.run_git(
        std::path::Path::new(_path),
        &args,
        &_alloc._environment,
        None,
        &_alloc.git_repo(whose),
    )?;
    Ok(output.exit_code == 0)
}

pub fn assert_git_worktree_of(
    _alloc: &crate::worktree_alloc::WorktreeAlloc,
    _repo: Option<&str>,
    _path: &str,
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    validate_path(_path)?;
    let repo = match _repo {
        Some(repo) => repo,
        None => return Ok(()),
    };
    validate_path(repo)?;
    if !_alloc._paths.is_directory(repo) {
        return Ok(());
    }
    let repo = _alloc
        ._paths
        .real_path(repo)?
        .unwrap_or_else(|| repo.to_owned());
    if !is_git_repo(_alloc, &repo, whose)? {
        return Ok(());
    }
    let top = run(_alloc, _path, &["rev-parse", "--show-toplevel"], whose)?;
    let text = String::from_utf8_lossy(&top.stdout).trim().to_owned();
    if top.exit_code != 0 || text.is_empty() {
        return Err(guard_error(_path, &repo, "is not a git working folder"));
    }
    let listing = run(
        _alloc,
        &repo,
        &["worktree", "list", "--porcelain", "-z"],
        whose,
    )?;
    if listing.exit_code != 0 {
        return Err(guard_error(
            _path,
            &repo,
            "is not a worktree of the project repo",
        ));
    }
    let roots = registry(&listing.stdout, &_alloc._platform)?;
    let top = _alloc._paths.real_path(&text)?.unwrap_or(text);
    let top_key = wefton_foundation::core_path_key::path_key(&top, &_alloc._platform);
    for root in roots {
        let root = _alloc._paths.real_path(&root)?.unwrap_or(root);
        if wefton_foundation::core_path_key::path_key(&root, &_alloc._platform) == top_key {
            return Ok(());
        }
    }
    Err(guard_error(
        _path,
        &repo,
        "is not a worktree of the project repo",
    ))
}

fn validate_path(path: &str) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let (message, reason) = if path.chars().any(|c| matches!(c, '\0' | '\r' | '\n')) {
        ("invalid worktree path", "worktree_path_invalid")
    } else if !std::path::Path::new(path).is_absolute() {
        (
            "worktree path must be absolute",
            "worktree_path_not_absolute",
        )
    } else {
        return Ok(());
    };
    Err(WeftonError {
        code: ErrorCode::InvalidInput,
        message: message.to_owned(),
        details: std::collections::BTreeMap::from([(
            "reason".to_owned(),
            JsonValue::String(reason.to_owned()),
        )]),
    })
}

fn fixed_error(
    code: wefton_foundation::core_error::ErrorCode,
    message: &str,
    reason: &str,
) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{JsonValue, WeftonError};
    WeftonError {
        code,
        message: message.into(),
        details: std::collections::BTreeMap::from([(
            "reason".into(),
            JsonValue::String(reason.into()),
        )]),
    }
}
fn parent_missing() -> wefton_foundation::core_error::WeftonError {
    fixed_error(
        wefton_foundation::core_error::ErrorCode::InvalidInput,
        "worktree parent directory is missing",
        "worktree_parent_missing",
    )
}
fn missing(path: &str, why: &str) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!(
            "{path} does not exist and {why}; create the folder yourself or pass --worktree of an existing folder"
        ),
        details: std::collections::BTreeMap::from([
            (
                "reason".into(),
                JsonValue::String("worktree_missing".into()),
            ),
            ("worktree".into(), JsonValue::String(path.into())),
        ]),
    }
}
fn guard_error(path: &str, repo: &str, why: &str) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!(
            "{path} exists but {why}; use a git worktree of the project repo {repo} (git worktree add), or a new path so one is created"
        ),
        details: std::collections::BTreeMap::from([
            (
                "reason".into(),
                JsonValue::String("worktree_not_git".into()),
            ),
            ("worktree".into(), JsonValue::String(path.into())),
        ]),
    }
}
/// `git_error` for a command that ran in `repo`: when an object store outside the sandbox
/// failed it, the reason carries the way out too.
fn git_error_for(
    command: &str,
    reason: &str,
    repo: &str,
) -> wefton_foundation::core_error::WeftonError {
    let mut reason = reason.to_owned();
    if let Some(remedy) = wefton_foundation::git_remedy::alternate_store_remedy(
        reason.as_bytes(),
        std::path::Path::new(repo),
    ) {
        reason.push_str("; ");
        reason.push_str(&remedy);
    }
    git_error(command, &reason)
}
fn git_error(command: &str, reason: &str) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, wefton_error};
    let details = std::collections::BTreeMap::from([(
        "reason".to_owned(),
        JsonValue::String(reason.to_owned()),
    )]);
    let mut error = wefton_error(
        ErrorCode::IoError,
        &format!("git {command} failed"),
        &details,
        &wefton_foundation::redact::held_value_registry(),
    );
    if matches!(error.details.get("reason"), Some(JsonValue::String(value)) if value.is_empty()) {
        error.details.insert(
            "reason".to_owned(),
            JsonValue::String("git command failed".to_owned()),
        );
    }
    error
}
fn run(
    alloc: &WorktreeAlloc,
    cwd: &str,
    args: &[&str],
    whose: &wefton_foundation::git_repo::GitRepo,
) -> Result<wefton_execution_ports::process::GitRunOutput, wefton_foundation::core_error::WeftonError>
{
    alloc._git_run.run_git(
        std::path::Path::new(cwd),
        &args.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
        &alloc._environment,
        None,
        &alloc.git_repo(whose),
    )
}
fn registry(
    bytes: &[u8],
    platform: &str,
) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
    let invalid = || {
        fixed_error(
            wefton_foundation::core_error::ErrorCode::IntegrityFailure,
            "invalid worktree registry output",
            "worktree_registry_invalid",
        )
    };
    if bytes.is_empty() || !bytes.ends_with(&[0]) {
        return Err(invalid());
    }
    let mut roots = Vec::new();
    let mut keys = std::collections::HashSet::new();
    let mut in_record = false;
    for raw in bytes.split(|b| *b == 0) {
        if raw.is_empty() {
            in_record = false;
            continue;
        }
        let item = std::str::from_utf8(raw).map_err(|_| invalid())?;
        if let Some(root) = item.strip_prefix("worktree ") {
            if in_record
                || root.is_empty()
                || root.contains(['\r', '\n'])
                || !std::path::Path::new(root).is_absolute()
            {
                return Err(invalid());
            }
            let key = wefton_foundation::core_path_key::path_key(root, platform);
            if !keys.insert(key) {
                return Err(invalid());
            }
            roots.push(root.to_owned());
            in_record = true;
        } else if !in_record || item.starts_with("worktree") {
            return Err(invalid());
        }
    }
    if roots.is_empty() {
        return Err(invalid());
    }
    Ok(roots)
}

pub fn release_worker_git_copy(
    alloc: &WorktreeAlloc,
    _state: &dyn wefton_state_ports::store::StatePorts,
    authorization: (
        &dyn wefton_feature_ports::isolation::LaunchAuthorization,
        &dyn wefton_feature_ports::intake::EffectAuthorization,
    ),
    request: &wefton_feature_ports::projects::WorkerGitCopyReleaseRequest,
) -> Result<
    wefton_feature_ports::projects::WorkerGitCopyRelease,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_contracts::platform_policy_records::PolicyDecisionStatus;
    let deny = || {
        fixed_error(
            wefton_foundation::core_error::ErrorCode::Forbidden,
            "worker Git copy release refused",
            "release_not_authorized",
        )
    };
    if request.deadline.remaining_ms == 0
        || request.policy.git_metadata_authority.as_ref() != Some(&request.authority)
    {
        return Err(deny());
    }
    {
        let copies = alloc._private_copies.lock().map_err(|_| deny())?;
        let (authority, _, project) = copies
            .get(&request.authority.copy_worktree_identity)
            .ok_or_else(deny)?;
        if authority != &request.authority
            || request.policy.scope.project_id.as_deref() != Some(project.as_str())
        {
            return Err(deny());
        }
    }
    if !request.force {
        return Err(deny());
    }
    let decision = authorization.0.authorize(&request.policy)?;
    if decision.status != PolicyDecisionStatus::Authorized
        || decision.request_id != request.policy.request_id
        || decision.scope != request.policy.scope
        || decision.effective_policy_revision != request.policy.policy_revision
    {
        return Err(deny());
    }
    let scope = wefton_feature_ports::intake::EffectScope {
        project_id: request.policy.scope.project_id.clone(),
        task_id: None,
        workspace_root: Some(std::path::PathBuf::from(
            &request.authority.copy_worktree_identity,
        )),
        workspace_identity: None,
        resource: Some("worker_git_copy".into()),
        runtime_id: None,
        plugin_id: None,
        run_id: None,
    };
    let op = "projects.release_worker_git_copy";
    let actor = &request.policy.actor_ref;
    let evidence = authorization.1.authorize_effect(actor, op, &scope)?;
    let copy = wefton_feature_ports::projects::WorkerGitCopy {
        created: true,
        path: request.authority.copy_worktree_identity.clone(),
        branch: None,
        authority: request.authority.clone(),
    };
    let mut removed = false;
    let mut remove = || {
        undo_private_git_copy(alloc, &copy)?;
        removed = true;
        Ok(())
    };
    authorization
        .1
        .with_effect(&evidence, actor, op, &scope, &mut remove)?;
    if !removed {
        return Err(deny());
    }
    Ok(wefton_feature_ports::projects::WorkerGitCopyRelease {
        removed: true,
        kept_reason: None,
        shared_peers: vec![],
    })
}

// gitrepo-reviewed: ensure_verified_writer_worktree
pub fn ensure_verified_writer_worktree(
    alloc: &WorktreeAlloc,
    request: &WriterWorktreeRequest,
    expected_head: &str,
) -> Result<WriterWorktree, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::ErrorCode;
    let mismatch = || {
        fixed_error(
            ErrorCode::IntegrityFailure,
            "source commit differs from recorded evidence",
            "source_commit_mismatch",
        )
    };
    if !matches!(expected_head.len(), 40 | 64)
        || !expected_head.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(mismatch());
    }
    let repo = request.repo.as_deref().ok_or_else(mismatch)?;
    let mut guarded = alloc.clone();
    guarded._environment.retain(|key, _| {
        !matches!(
            key.to_ascii_uppercase().as_str(),
            "GIT_DIR"
                | "GIT_WORK_TREE"
                | "GIT_INDEX_FILE"
                | "GIT_COMMON_DIR"
                | "GIT_OBJECT_DIRECTORY"
                | "GIT_ALTERNATE_OBJECT_DIRECTORIES"
        )
    });
    // The request's repo comes from the project record, so the seat's worktree
    // verifies against it.
    let whose = wefton_foundation::git_repo::GitRepo::seat_record_or_legacy(
        std::path::Path::new(&request.worktree),
        request.verified_git_folder.clone(),
        std::path::Path::new(repo),
    );
    let alloc = &guarded;
    let read_head = |path: &str| -> Result<String, wefton_foundation::core_error::WeftonError> {
        let output = run(alloc, path, &["rev-parse", "HEAD"], &whose)?;
        if output.exit_code != 0 {
            return Err(mismatch());
        }
        Ok(std::str::from_utf8(&output.stdout)
            .map_err(|_| mismatch())?
            .trim()
            .to_owned())
    };
    if read_head(repo)? != expected_head {
        return Err(mismatch());
    }
    let made = ensure_writer_worktree(alloc, request)?;
    if !made.created {
        return Err(mismatch());
    }
    let valid = matches!(read_head(&made.path), Ok(ref head) if head == expected_head)
        && matches!(read_head(repo), Ok(ref head) if head == expected_head);
    if !valid {
        undo_writer_worktree(alloc, repo, &made)?;
        return Err(mismatch());
    }
    Ok(made)
}

#[cfg(test)]
mod worktree_alloc_remedy_tests {
    use super::git_error_for;
    use wefton_foundation::core_error::JsonValue;

    fn reason_of(error: &wefton_foundation::core_error::WeftonError) -> &str {
        match error.details.get("reason") {
            Some(JsonValue::String(reason)) => reason,
            _ => panic!("reason missing: {error:?}"),
        }
    }

    #[test]
    fn git_error_for_appends_the_remedy() {
        let error = git_error_for(
            "worktree",
            "error: unable to normalize alternate object path: /srv/src/.git/objects",
            "/work/dst",
        );
        let reason = reason_of(&error);
        assert!(
            reason.contains("repack -a -d")
                && reason.contains("/srv/src/.git/objects")
                && reason.contains("/work/dst/.git/objects/info/alternates"),
            "{reason}"
        );
    }

    #[test]
    fn git_error_for_leaves_other_reasons_alone() {
        let error = git_error_for("worktree", "fatal: not a git repository", "/work/dst");
        assert!(
            !reason_of(&error).contains("repack -a -d"),
            "{:?}",
            error.details.get("reason")
        );
    }
}
