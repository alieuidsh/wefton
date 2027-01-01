use crate::project_store_time::{format_iso, parse_iso};
#[path = "project_store_review_mode.rs"]
mod review_mode;
pub use review_mode::{apply_setup_review, migrate_review_mode, set_review_mode};
use std::collections::{BTreeMap, BTreeSet};
use wefton_feature_ports::compose::{BoundService, ServiceSlot, bind_service, bound_service};
use wefton_feature_ports::projects::{EnvironmentSelection, ProjectRecord, ProjectSandbox};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError, wefton_error};
use wefton_foundation::core_ids::{new_id, opaque_id_text, validate_id};
use wefton_foundation::person::Person;
use wefton_foundation::redact::held_value_registry;
use wefton_policy_rules::policy_limits::{
    cpu_effective, cpu_max_concurrent_of, cpu_threads, default_limits, disk_effective,
    entries_effective, memory_effective, policy_configures_checks, retention_limits_of,
    validate_limits,
};
use wefton_policy_rules::rbac::agent_id_of;
use wefton_state_ports::audit::sanitize_audit_event;
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, DurableCommit, InsertRecord, StoredRecord,
};

pub(super) struct SyncPathProbe {
    pub(super) filesystem: std::sync::Arc<dyn wefton_state_ports::filesystem::FilesystemPort>,
}

impl crate::worktree_share::HostPathProbe for SyncPathProbe {
    fn real_path(&self, path: &str) -> Result<Option<String>, WeftonError> {
        self.filesystem
            .probe_path(std::path::Path::new(path))?
            .map(|(resolved, _)| {
                resolved.into_os_string().into_string().map_err(|_| {
                    refuse(
                        ErrorCode::InvalidInput,
                        "path is not valid Unicode",
                        Fields::new(),
                    )
                })
            })
            .transpose()
    }

    fn is_directory(&self, path: &str) -> bool {
        self.filesystem
            .probe_path(std::path::Path::new(path))
            .is_ok_and(|entry| matches!(entry, Some((_, true))))
    }

    fn filesystem(&self) -> Option<&dyn wefton_state_ports::filesystem::FilesystemPort> {
        Some(self.filesystem.as_ref())
    }
}

pub(crate) fn sync_platform(os: &str) -> String {
    match os {
        "windows" => "win32",
        other => other,
    }
    .to_owned()
}

pub(crate) fn safe_sync_environment(
    parent: &wefton_contracts::child_env::ChildEnvironment,
    platform: &str,
) -> Result<wefton_contracts::child_env::ChildEnvironment, WeftonError> {
    let mut env = wefton_contracts::child_env::child_env(parent, &BTreeMap::new())?;
    env.retain(|key, _| {
        if platform == "win32" {
            !key.to_ascii_uppercase().starts_with("GIT_")
        } else {
            !key.starts_with("GIT_")
        }
    });
    Ok(env)
}

#[derive(Clone)]
pub struct ProjectStore {
    pub(crate) _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    pub(crate) _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    _status_exclusion: std::sync::Arc<dyn wefton_execution_ports::process::StatusExclusionPort>,
    _process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    _authorization: (
        std::sync::Arc<dyn wefton_feature_ports::isolation::LaunchAuthorization>,
        std::sync::Arc<dyn wefton_feature_ports::intake::EffectAuthorization>,
    ),
    _launch: (
        std::sync::Arc<dyn wefton_feature_ports::isolation::IsolationService>,
        std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    ),
    pub(crate) _sync_inputs: (
        std::sync::Arc<dyn crate::worktree_share::HostPathProbe + Send + Sync>,
        wefton_contracts::child_env::ChildEnvironment,
        String,
        std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>,
    ),
    pub(crate) worker_copies: std::sync::Arc<crate::worker_git_copy::WorkerCopies>,
}

type ExecutionParts = (
    std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    (
        std::sync::Arc<dyn crate::worktree_share::HostPathProbe + Send + Sync>,
        wefton_contracts::child_env::ChildEnvironment,
        String,
        std::sync::Arc<dyn wefton_execution_ports::process::GitRunPort>,
    ),
);

pub fn project_store(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    _status_exclusion: std::sync::Arc<dyn wefton_execution_ports::process::StatusExclusionPort>,
    _authorization: (
        std::sync::Arc<dyn wefton_feature_ports::isolation::LaunchAuthorization>,
        std::sync::Arc<dyn wefton_feature_ports::intake::EffectAuthorization>,
    ),
    _launch: (
        std::sync::Arc<dyn wefton_feature_ports::isolation::IsolationService>,
        std::sync::Arc<dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    ),
    _execution: ExecutionParts,
) -> crate::project_store::ProjectStore {
    ProjectStore {
        _state,
        _agents,
        _clock,
        _status_exclusion,
        _process: _execution.0,
        _authorization,
        _launch,
        _sync_inputs: _execution.1,
        worker_copies: Default::default(),
    }
}

impl ProjectStore {
    fn writer_allocator(&self) -> crate::worktree_alloc::WorktreeAlloc {
        let (paths, environment, platform, git) = &self._sync_inputs;
        crate::worktree_alloc::worktree_alloc(
            self._process.clone(),
            paths.clone(),
            environment.clone(),
            platform,
            git.clone(),
        )
    }

    fn writer_allocator_for(
        &self,
        row: &wefton_state_ports::store::StoredRecord,
    ) -> crate::worktree_alloc::WorktreeAlloc {
        let command = match (row.fields.get("repo"), self._state.store().data_root()) {
            (Some(JsonValue::String(repo)), Some(data)) => {
                let actor = match row.fields.get("lastHumanOpenedBy") {
                    Some(JsonValue::String(actor))
                        if wefton_policy_rules::lead::may_lead(
                            &wefton_policy_rules::lead::LeadProof {
                                actor,
                                leader_id: None,
                            },
                        ) =>
                    {
                        actor.clone()
                    }
                    _ => format!(
                        "human:{}",
                        wefton_foundation::fs_probe::env_var_os("USER")
                            .and_then(|value| value.into_string().ok())
                            .or_else(|| wefton_foundation::fs_probe::env_var_os("USERNAME")
                                .and_then(|value| value.into_string().ok()))
                            .unwrap_or_else(|| "op".into())
                    ),
                };
                Some(wefton_foundation::next_command::command(&[
                    "project".into(),
                    "open".into(),
                    "--actor".into(),
                    actor,
                    "--repo".into(),
                    repo.clone(),
                    "--data-dir".into(),
                    data.to_string_lossy().into_owned(),
                ]))
            }
            _ => None,
        };
        self.writer_allocator().with_reopen_command(command)
    }

    // gitrepo-reviewed: allocate_worktree
    fn allocate_worktree(
        &self,
        project_id: &str,
        path: &str,
        name: Option<&str>,
        private_linux: bool,
    ) -> Result<wefton_feature_ports::projects::WorktreeRecord, WeftonError> {
        let record = load(self, project_id)?;
        let project = record_to_project(&record)?;
        let stored = wefton_feature_ports::main_ref::stored_main_ref(&record.fields)?;
        // Fresh always starts from configured main, even on a legacy
        // project opened on a different branch.
        let fresh = std::path::Path::new(path)
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(wefton_foundation::core_path_key::fresh_worktree_parts);
        let base_ref = if fresh.is_some() {
            Some(wefton_feature_ports::main_ref::effective_main_ref(stored)?)
        } else {
            stored.map(str::to_owned)
        };
        let allocator = self.writer_allocator_for(&record);
        use std::path::Path;
        use wefton_feature_ports::projects::ProjectService;
        use wefton_foundation::git_repo::{GitRepo, VerifiedGitFolder};
        let request = crate::worktree_alloc::WriterWorktreeRequest {
            repo: project.repo.clone(),
            worktree: path.to_owned(),
            name: name.map(str::to_owned),
            project_id: project_id.to_owned(),
            verified_git_folder: VerifiedGitFolder::from_row(&record.fields),
        };
        let allocate = || {
            crate::worktree_alloc::ensure_worktree(
                &allocator,
                &request,
                private_linux,
                base_ref.as_deref(),
            )
        };
        let record = match allocate() {
            Err(error)
                if wefton_feature_ports::worktree_recovery::failed_registration(&error)
                    .is_some() =>
            {
                let mut common_dir = None;
                if let (Some(repo), Some(parent)) =
                    (project.repo.as_deref(), Path::new(path).parent())
                {
                    let whose = GitRepo::project_record_or_legacy(
                        VerifiedGitFolder::from_row(&record.fields),
                        Path::new(repo),
                    );
                    let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"]
                        .map(str::to_owned);
                    let git = &self._sync_inputs.3;
                    let env = &self._sync_inputs.1;
                    let out = git.run_git(Path::new(repo), &args, env, None, &whose)?;
                    if out.exit_code == 0
                        && let Ok(common) = std::str::from_utf8(&out.stdout)
                        && Path::new(common.trim()).is_absolute()
                    {
                        common_dir = Some(Path::new(common.trim()).to_path_buf());
                        wefton_feature_ports::worktree_recovery::recover(
                            self._state.filesystem(),
                            Path::new(common.trim()),
                            parent,
                            &|p| self.lock_worker_worktree(p),
                            self._clock.elapsed_origin().as_ref(),
                            &|ms| self._clock.sleep(ms),
                        )?;
                    }
                }
                allocate().map_err(|error| match common_dir {
                    Some(common) => {
                        wefton_feature_ports::worktree_recovery::retry_error(error, &common)
                    }
                    None => error,
                })?
            }
            result => result?,
        };
        #[cfg(windows)]
        if record.created
            && let Err(error) = crate::worktree_alloc::win_allocation::record(
                self._state.as_ref(),
                project_id,
                &record,
            )
        {
            crate::worktree_alloc::undo_allocation(&allocator, &record)?;
            return Err(error);
        }
        Ok(record)
    }
}

impl wefton_feature_ports::projects::ProjectService for ProjectStore {
    fn project_owner(&self, project_id: &str) -> Result<Option<String>, WeftonError> {
        let project = load(self, project_id)?;
        if let Some(value) = project.fields.get("openedBy") {
            return Ok(match value {
                JsonValue::String(actor) if owner_actor(actor) => Some(actor.clone()),
                _ => None,
            });
        }
        let scope = text(&format!("project:{project_id}"));
        let entries = self
            ._state
            .audit()
            .read_actions(&["project.open"], &mut |_| {})?;
        let mut opens = entries.into_iter().filter(|entry| entry.scope == scope);
        Ok(match (opens.next(), opens.next()) {
            (Some(entry), None) if owner_actor(&entry.actor) => Some(entry.actor),
            _ => None,
        })
    }
    fn project_main_ref(&self, project_id: &str) -> Result<Option<String>, WeftonError> {
        let project = load(self, project_id)?;
        Ok(wefton_feature_ports::main_ref::stored_main_ref(&project.fields)?.map(str::to_owned))
    }
    fn projects(
        &self,
    ) -> Result<
        Vec<wefton_feature_ports::projects::ProjectRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        committed_projects(self)
    }
    fn allocate_writer_worktree(
        &self,
        project_id: &str,
        path: &str,
        name: Option<&str>,
    ) -> Result<wefton_feature_ports::projects::WorktreeRecord, WeftonError> {
        self.allocate_worktree(project_id, path, name, false)
    }

    fn allocate_worker_worktree(
        &self,
        project_id: &str,
        path: &str,
        name: Option<&str>,
    ) -> Result<wefton_feature_ports::projects::WorktreeRecord, WeftonError> {
        // Every Linux worker gets its own Git copy, whatever program runs it: its sandbox
        // can write only there, and the report checks ask for exactly that copy.
        self.allocate_worktree(project_id, path, name, cfg!(target_os = "linux"))
    }

    #[cfg(target_os = "linux")]
    fn lock_worker_worktree(
        &self,
        path: &str,
    ) -> Result<Option<Box<dyn wefton_state_ports::store::AdvisoryLock>>, WeftonError> {
        use wefton_state_ports::store::{LockOptions, default_lock_options};
        let path = wefton_foundation::core_path_key::worker_copy_lock(path);
        // Do not wait under the project lock. A detached copy may already
        // hold the workspace lock and be waiting to reacquire the project.
        let options = LockOptions {
            timeout: std::time::Duration::ZERO,
            ..default_lock_options()
        };
        self._state
            .store()
            .acquire_file_lock(&path, &options)
            .map(Some)
    }

    #[cfg(target_os = "linux")]
    fn finish_worker_worktree(
        &self,
        record: &wefton_feature_ports::projects::WorktreeRecord,
    ) -> Result<(), WeftonError> {
        crate::worktree_alloc::finish_worker_copy(record)
    }

    fn undo_writer_worktree(
        &self,
        record: &wefton_feature_ports::projects::WorktreeRecord,
    ) -> Result<wefton_feature_ports::projects::WriterWorktreeUndo, WeftonError> {
        let project = crate::worktree_alloc::allocated_project(record)?;
        let allocator = match load(self, project) {
            Ok(row) => self.writer_allocator_for(&row),
            Err(_) => self.writer_allocator(),
        };
        crate::worktree_alloc::undo_allocation(&allocator, record)
    }
    fn worktrees(
        &self,
        project_id: &str,
    ) -> Result<
        Vec<wefton_feature_ports::projects::WorktreeRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        load(self, project_id)?;
        Ok(Vec::new())
    }
    fn select_environment(
        &self,
        project_id: &str,
    ) -> Result<
        wefton_feature_ports::projects::EnvironmentSelection,
        wefton_foundation::core_error::WeftonError,
    > {
        load(self, project_id)?;
        Ok(EnvironmentSelection)
    }
    fn set_sandbox(
        &self,
        request: &wefton_feature_ports::projects::SandboxSetRequest,
        mutate: Option<&mut wefton_feature_ports::projects::SandboxMutation>,
    ) -> Result<
        wefton_feature_ports::projects::ProjectSandbox,
        wefton_foundation::core_error::WeftonError,
    > {
        let Some(mutate) = mutate else {
            return set_project_sandbox(self, request);
        };
        let record = load(self, &request.project_id)?;
        let current = match policy_of(&record).get("sandbox") {
            None | Some(JsonValue::Null) => None,
            Some(value) => Some(value.clone()),
        };
        let project = record_to_project(&record)?;
        let next = mutate(current.as_ref(), &project)?;
        let mut request = request.clone();
        request.sandbox = next;
        set_project_sandbox_from(self, &request, record)
    }
    fn active_worktree_count(
        &self,
        _project_id: &str,
    ) -> Result<usize, wefton_foundation::core_error::WeftonError> {
        Err(refuse(
            ErrorCode::Unsupported,
            NOT_IN_FIRST_RELEASE_MESSAGE,
            one(
                "reason",
                text("project_active_worktree_count_not_in_first_release"),
            ),
        ))
    }
    fn open_project(
        &self,
        name: &str,
        repo: Option<&str>,
        policy: Option<wefton_foundation::core_error::JsonValue>,
        actor: &str,
    ) -> Result<
        wefton_feature_ports::projects::ProjectRecord,
        wefton_foundation::core_error::WeftonError,
    > {
        let now = self._clock.now();
        open_project(
            self,
            &OpenProjectRequest {
                checks_source: None,
                name: name.to_string(),
                repo: repo.map(str::to_string),
                policy,
                actor: actor.to_string(),
                now,
                verified_git_folder: None,
                main_ref: None,
            },
        )
    }
    fn get_project(
        &self,
        project_id: &str,
    ) -> Result<
        wefton_feature_ports::projects::ProjectRecord,
        wefton_foundation::core_error::WeftonError,
    > {
        get_project(self, project_id)
    }
    fn verified_git_folder(
        &self,
        project_id: &str,
    ) -> Option<wefton_foundation::git_repo::VerifiedGitFolder> {
        let row = load(self, project_id).ok()?;
        wefton_foundation::git_repo::VerifiedGitFolder::from_row(&row.fields)
    }
    fn prepare_worker_git_copy(
        &self,
        request: &wefton_feature_ports::projects::WorkerGitCopyRequest,
    ) -> Result<wefton_feature_ports::projects::WorkerGitCopy, WeftonError> {
        self.worker_copies.prepare(
            (self._clock.as_ref(), self._state.filesystem()),
            (
                self._sync_inputs.3.as_ref(),
                &self._sync_inputs.1,
                &self._sync_inputs.2,
            ),
            self._authorization.1.as_ref(),
            request,
            || {
                let project = get_project(self, &request.project_id)?;
                if project.repo != request.repo {
                    return Err(crate::worker_git_copy::mismatch());
                }
                crate::worker_git_copy::verify_copy_worker(
                    self._agents.as_ref(),
                    &request.owner_agent_id,
                    &request.project_id,
                    std::path::Path::new(&request.worktree),
                    false,
                )
            },
        )
    }

    fn release_worker_git_copy(
        &self,
        request: &wefton_feature_ports::projects::WorkerGitCopyReleaseRequest,
    ) -> Result<wefton_feature_ports::projects::WorkerGitCopyRelease, WeftonError> {
        self.worker_copies.release(
            self._clock.as_ref(),
            self._state.filesystem(),
            self._authorization.1.as_ref(),
            request,
            |worker, project, path| {
                crate::worker_git_copy::verify_copy_worker(
                    self._agents.as_ref(),
                    worker,
                    project,
                    path,
                    request.force,
                )?;
                if !request.force {
                    return Ok(Vec::new());
                }
                crate::worker_git_copy::copy_shared_peers(self._agents.as_ref(), worker, project)
            },
        )
    }

    fn effective_project_limits(
        &self,
        project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        effective_project_limits(self, project_id)
    }
}

pub fn construct(
    state: &wefton_state_ports::compose::StateInputs,
    execution: &wefton_execution_ports::compose::ExecutionInputs,
    services: &std::sync::Arc<wefton_feature_ports::compose::ServiceHandles>,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let agents = match bound_service(services, ServiceSlot::Agents)? {
        BoundService::Agents(agents) => agents,
        _ => {
            return Err(refuse(
                ErrorCode::IntegrityFailure,
                "agent service is not bound",
                Fields::new(),
            ));
        }
    };
    let projects = std::sync::Arc::<dyn wefton_feature_ports::projects::ProjectService>::from(
        std::boxed::Box::new(project_store(
            state.state.clone(),
            agents,
            execution.clock.clone(),
            execution.status_exclusion.clone(),
            (services.clone(), services.clone()),
            (services.clone(), execution.backend.clone()),
            (
                execution.process.clone(),
                (
                    std::sync::Arc::new(SyncPathProbe {
                        filesystem: state.filesystem.clone(),
                    }),
                    safe_sync_environment(
                        &execution.child_environment,
                        &sync_platform(&execution.platform_scope.os),
                    )?,
                    sync_platform(&execution.platform_scope.os),
                    execution.git_run.clone(),
                ),
            ),
        )) as std::boxed::Box<dyn wefton_feature_ports::projects::ProjectService>,
    );
    bind_service(services, BoundService::Projects(projects))
}

#[derive(Debug, Clone, PartialEq)]
pub struct OpenProjectRequest {
    pub checks_source: Option<&'static str>,
    pub name: String,
    pub repo: Option<String>,
    pub policy: Option<wefton_foundation::core_error::JsonValue>,
    pub actor: String,
    pub now: std::time::SystemTime,
    /// The verified git folder, set only by the person's own `wefton project open`
    /// after it verified the repository. Every other opener leaves it empty.
    pub verified_git_folder: Option<wefton_foundation::git_repo::VerifiedGitFolder>,
    pub main_ref: Option<String>,
}

fn owner_actor(actor: &str) -> bool {
    // Who opened a project: a person or an agent leader, recorded with the
    // real actor. Never a bare word.
    matches!(
        wefton_policy_rules::rbac::parse_principal(actor),
        wefton_policy_rules::rbac::Principal::Human(_)
            | wefton_policy_rules::rbac::Principal::Agent(_)
    ) && !actor.chars().any(char::is_control)
}

/// The live leader agent id of every project that has one now. Creation-time
/// gates (no project yet) admit a sitting leader of any project.
fn live_leaders(store: &crate::project_store::ProjectStore) -> Vec<String> {
    let Ok(projects) = store._state.store().list("projects", &|_| true) else {
        return Vec::new();
    };
    projects
        .into_iter()
        .filter_map(|project| store._agents.current_leader(&project.id).ok().flatten())
        .collect()
}

pub fn reject_url_userinfo(repo: &str) -> Result<(), WeftonError> {
    if let Some((scheme, rest)) = repo.split_once("://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https")
            && authority
                .rsplit_once('@')
                .is_some_and(|(userinfo, _)| userinfo.contains(':'))
        {
            return Err(refuse(
                ErrorCode::InvalidInput,
                "repository URL must not contain a password; use a Git credential helper / 儲存庫網址不可包含密碼；請使用 Git 憑證助手",
                one("reason", text("repository_url_password_forbidden")),
            ));
        }
    }
    Ok(())
}

#[test]
fn repository_url_credentials_are_refused() {
    let err = reject_url_userinfo("https://user:made-up-password@example.test/repo").unwrap_err();
    assert!(err.message.contains("credential helper"));
    assert!(reject_url_userinfo("https://example.test/repo").is_ok());
    assert!(reject_url_userinfo("git@example.test:repo").is_ok());
    assert!(reject_url_userinfo("https://user@example.test/repo").is_ok());
    assert!(reject_url_userinfo("ssh://git@example.test/repo").is_ok());
    assert!(err.message.contains("儲存庫網址不可包含密碼"));
    assert_eq!(
        err.details.get("reason"),
        Some(&text("repository_url_password_forbidden"))
    );
}

pub fn open_project(
    store: &crate::project_store::ProjectStore,
    request: &crate::project_store::OpenProjectRequest,
) -> Result<wefton_feature_ports::projects::ProjectRecord, wefton_foundation::core_error::WeftonError>
{
    require_string(&request.name, "name")?;
    require_string(&request.actor, "actor")?;
    if let Some(repo) = &request.repo {
        require_string(repo, "repo")?;
        reject_url_userinfo(repo)?;
    }
    let mut policy = match &request.policy {
        None => Fields::new(),
        Some(JsonValue::Object(map)) => {
            if agent_policy_forbidden(map)
                && !crate::project_gate::leader_or_human(store, &request.actor, None, None)
            {
                return Err(wefton_policy_rules::lead::leader_required(
                    "project policy set",
                    None,
                    None,
                ));
            }
            map.clone()
        }
        Some(_) => {
            return Err(refuse(
                ErrorCode::InvalidInput,
                "policy must be an object",
                Fields::new(),
            ));
        }
    };
    let policy_value = JsonValue::Object(policy.clone());
    let review_mode = path(&policy_value, &["review", "mode"])
        .or_else(|| path(&policy_value, &["limits", "review", "mode"]))
        .or_else(|| path(&policy_value, &["mod", "review", "mode"]));
    // An initial review mode is set by the top authority: a person, or a
    // sitting leader of any project (there is no project yet to lead).
    // Undoable: the mode can be changed after the project opens.
    if review_mode.is_some()
        && !wefton_policy_rules::lead::may_lead_any(&request.actor, &live_leaders(store))
    {
        return Err(wefton_policy_rules::lead::leader_required(
            "project review mode set",
            None,
            None,
        ));
    }
    for keys in [
        &["review", "mode"][..],
        &["limits", "review", "mode"][..],
        &["mod", "review", "mode"][..],
    ] {
        if let Some(value) = path(&policy_value, keys)
            && !matches!(value, JsonValue::String(ref mode) if ["standard", "t3-only", "off"].contains(&mode.as_str()))
        {
            return Err(refuse(
                ErrorCode::InvalidInput,
                "invalid review.mode: expected standard, t3-only or off / review.mode 無效：應為 standard、t3-only 或 off",
                one("reason", text("review_mode_invalid")),
            ));
        }
    }
    if let Some(JsonValue::Object(limits)) = policy.get_mut("limits")
        && let Some(JsonValue::Object(review)) = limits.get_mut("review")
    {
        let legacy = review.remove("mode");
        if review.is_empty() {
            limits.remove("review");
        }
        if let Some(mode) = legacy {
            let target = policy.entry("review".into()).or_insert_with(empty_object);
            let JsonValue::Object(review) = target else {
                return Err(refuse(
                    ErrorCode::IntegrityFailure,
                    "project review policy is malformed / 專案審查政策格式錯誤",
                    one("reason", text("project_malformed")),
                ));
            };
            review.entry("mode".into()).or_insert(mode);
        }
    }
    if let Some(limits) = policy.get_mut("limits") {
        check_usage_settings(limits)?;
        *limits = wefton_foundation::core_error::canonicalize_whole_numbers(limits);
    }
    // The gate stands at the write: a spend ceiling never enters
    // through the initial policy, by any spelling. Open first, then
    // the person sets the ceiling through `set_project_limits`,
    // which takes the typed proof. No opener passes a ceiling today
    // (open policies carry checks, never limits), so this refuses
    // only smuggled values, whoever the actor claims to be.
    if let Some(limits) = policy.get("limits")
        && crate::person_write::person_only_limit_changed(&empty_object(), limits).is_some()
    {
        return Err(extra_spend_refusal());
    }
    let initial_review_mode = effective_review_mode(&policy);
    let normalized_main_ref = request
        .main_ref
        .as_deref()
        .map(wefton_feature_ports::main_ref::normalize_main_ref)
        .transpose()?;
    let id = opaque_id_text(&new_id("proj")?).to_string();
    let mut fields = Fields::new();
    fields.insert("name".to_string(), text(&request.name));
    if let Some(ref main_ref) = normalized_main_ref {
        fields.insert("mainRef".to_string(), text(main_ref));
    }
    fields.insert(
        "openedBy".to_string(),
        if owner_actor(&request.actor) {
            text(&request.actor)
        } else {
            JsonValue::Null
        },
    );
    fields.insert(
        "lastHumanOpenedBy".to_string(),
        if owner_actor(&request.actor)
            && wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
                actor: &request.actor,
                leader_id: None,
            })
        {
            text(&request.actor)
        } else {
            JsonValue::Null
        },
    );
    fields.insert(
        "repo".to_string(),
        request
            .repo
            .as_ref()
            .map_or(JsonValue::Null, |repo| text(repo)),
    );
    if let Some(verified) = request.verified_git_folder.as_ref() {
        fields.insert(
            wefton_foundation::git_repo::VERIFIED_GIT_FOLDER_FIELD.to_string(),
            verified.json(),
        );
    }
    fields.insert("policy".to_string(), JsonValue::Object(policy));
    fields.insert(
        "policyRevision".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(1)),
    );
    fields.insert(
        "messageSeq".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(0)),
    );
    fields.insert(
        "createdAt".to_string(),
        text(&format_iso(request.now).ok_or_else(|| malformed(&id))?),
    );
    fields.insert(
        "checksSource".into(),
        text(request.checks_source.unwrap_or("none")),
    );
    if request.checks_source.is_some() {
        fields.insert("openCopyPending".into(), JsonValue::Bool(true));
    }
    let mut data = Fields::new();
    data.insert("name".to_string(), text(&request.name));
    if let Some(source) = request.checks_source {
        data.insert("checksSource".into(), text(source));
    }
    if let Some(ref main_ref) = normalized_main_ref {
        data.insert("mainRef".into(), text(main_ref));
    }
    crate::project_gate::gate_fields(&mut data, "B12", &request.actor);
    if let Some(JsonValue::Object(map)) = &request.policy
        && agent_policy_forbidden(map)
    {
        data.insert("policyGate".to_string(), text("B23"));
        let digest = crate::project_gate::policy_digest(&JsonValue::Object(map.clone()));
        data.insert("policyDigest".to_string(), digest);
    }
    let record = InsertRecord {
        id: id.clone(),
        fields,
    };
    if review_mode.is_some() {
        data.insert("reviewMode".into(), text(&initial_review_mode));
    }
    let created = authority_write(store, || {
        review_mode::commit_open(store, &request.actor, record, data)
    })?;
    record_to_project(&created)
}

pub struct ProjectOpenRollback {
    project: ProjectRecord,
    actor: String,
}

pub fn open_project_with_rollback(
    store: &ProjectStore,
    request: &OpenProjectRequest,
) -> Result<(ProjectRecord, ProjectOpenRollback), WeftonError> {
    let project = open_project(store, request)?;
    let proof = ProjectOpenRollback {
        project: project.clone(),
        actor: request.actor.clone(),
    };
    Ok((project, proof))
}

pub fn rollback_open_project(
    store: &ProjectStore,
    proof: ProjectOpenRollback,
) -> Result<(), WeftonError> {
    let project = &proof.project;
    migrate_before_write(store, &project.id)?;
    authority_write(store, || {
        let row = load(store, &project.id)?;
        if row.version != 1 || record_to_project(&row)? != *project {
            return Err(refuse(
                ErrorCode::Conflict,
                "project changed before rollback",
                Fields::new(),
            ));
        }
        commit_project_change(
            store,
            AuditedChange::Delete {
                collection: PROJECTS.into(),
                id: project.id.clone(),
                version: row.version,
            },
            &proof.actor,
            "project.open.rollback",
            &project.id,
            Fields::new(),
        )
    })
}

pub fn get_project(
    store: &crate::project_store::ProjectStore,
    project_id: &str,
) -> Result<wefton_feature_ports::projects::ProjectRecord, wefton_foundation::core_error::WeftonError>
{
    record_to_project(&load(store, project_id)?)
}

/// Write a validated main branch after the caller checks the project is quiet.
/// The activity guards returned by `before_write` stay held through the commit.
pub fn set_project_main_ref_checked<G>(
    store: &ProjectStore,
    project_id: &str,
    main_ref: &str,
    actor: &str,
    before_write: impl FnOnce() -> Result<G, WeftonError>,
) -> Result<Option<String>, WeftonError> {
    use wefton_state_ports::store::{AuditObligation, AuditedChange};

    require_string(actor, "actor")?;
    require_top_authority(store, actor, project_id, "project set-main-branch")?;
    let normalized = wefton_feature_ports::main_ref::normalize_main_ref(main_ref)?;
    authority_write(store, || {
        let _guard = before_write()?;
        let machine = store._state.store();
        let mut row = machine
            .get(PROJECTS, project_id)?
            .ok_or_else(|| not_found(project_id))?;
        let previous =
            wefton_feature_ports::main_ref::stored_main_ref(&row.fields)?.map(str::to_owned);
        if previous.as_deref() == Some(&normalized) {
            return Ok(previous);
        }
        row.fields.insert("mainRef".into(), text(&normalized));
        row.fields.remove("policyRevision");
        let label = format!("project.main_branch.set:{project_id}:{}", row.version);
        let hex: String = label.bytes().map(|byte| format!("{byte:02x}")).collect();
        let key = format!("audit.obligation/{hex}");
        let data = JsonValue::Object(Fields::from([
            ("mainRef".into(), text(&normalized)),
            (
                "previousMainRef".into(),
                previous.as_deref().map_or(JsonValue::Null, text),
            ),
            ("outboxKey".into(), text(&key)),
        ]));
        let event = sanitize_audit_event(
            actor,
            "project.main_branch.set",
            &text(&format!("project:{project_id}")),
            &JsonValue::Null,
            &data,
            &held_value_registry(),
        )?;
        settle_audited_commit(machine.commit_audited_at_head(
            &[AuditedChange::Replace {
                collection: PROJECTS.into(),
                record: row,
            }],
            &[AuditObligation {
                key,
                after_seq: 0,
                event,
            }],
        ))?;
        Ok(previous)
    })
}

pub fn show_project_sandbox(
    store: &crate::project_store::ProjectStore,
    project_id: &str,
) -> Result<
    wefton_feature_ports::projects::ProjectSandbox,
    wefton_foundation::core_error::WeftonError,
> {
    let record = load(store, project_id)?;
    let sandbox = match policy_of(&record).remove("sandbox") {
        None | Some(JsonValue::Null) => None,
        Some(value) => Some(value),
    };
    Ok(ProjectSandbox {
        project_id: record.id,
        sandbox,
    })
}

pub fn set_project_sandbox(
    store: &crate::project_store::ProjectStore,
    request: &wefton_feature_ports::projects::SandboxSetRequest,
) -> Result<
    wefton_feature_ports::projects::ProjectSandbox,
    wefton_foundation::core_error::WeftonError,
> {
    require_string(&request.actor, "actor")?;
    require_top_authority(
        store,
        &request.actor,
        &request.project_id,
        "project sandbox set",
    )?;
    set_project_sandbox_from(store, request, load(store, &request.project_id)?)
}

fn sandbox_requests_memory(sandbox: &JsonValue) -> bool {
    let JsonValue::Object(map) = sandbox else {
        return false;
    };
    if map.contains_key("memory") {
        return true;
    }
    let Some(JsonValue::Object(roles)) = map.get("roles") else {
        return false;
    };
    roles.values().any(
        |role| matches!(role, JsonValue::Object(overrides) if overrides.contains_key("memory")),
    )
}

fn set_project_sandbox_from(
    store: &ProjectStore,
    request: &wefton_feature_ports::projects::SandboxSetRequest,
    record: StoredRecord,
) -> Result<ProjectSandbox, WeftonError> {
    require_string(&request.actor, "actor")?;
    let previous_sandbox = or_null(policy_of(&record).get("sandbox"));
    let requested = request.sandbox.clone().unwrap_or(JsonValue::Null);
    // The top authority sets the sandbox, weaker or not: a weaker sandbox
    // is undoable (set it back), so the leader needs no confirmation.
    let holder = store
        ._agents
        .current_leader(&request.project_id)
        .ok()
        .flatten();
    let top = wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
        actor: &request.actor,
        leader_id: holder.as_deref(),
    });
    if !top
        && (!crate::project_gate::sandbox_not_weaker(&previous_sandbox, &requested)
            || !crate::project_gate::leader_or_human(
                store,
                &request.actor,
                Some(&request.project_id),
                None,
            ))
    {
        return Err(wefton_policy_rules::lead::leader_required(
            "project sandbox set",
            Some(&request.project_id),
            holder.as_deref(),
        ));
    }
    if let Some(requested_by) = &request.requested_by {
        assert_current_leader(
            store,
            requested_by,
            &request.project_id,
            &request.requested_action,
        )?;
    }
    if let Some(sandbox) = request.sandbox.as_ref()
        && sandbox_requests_memory(sandbox)
    {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "sandbox memory is fixed at project open; set worker memory with `project limits set memory.worker=<value>` (e.g. `project limits set memory.worker=6g`) / sandbox 記憶體於專案開啟時固定；請以 `project limits set memory.worker=<值>` 設定工作者記憶體（例如 `project limits set memory.worker=6g`）",
            one("reason", text("sandbox_memory_fixed_at_open")),
        ));
    }
    let next_sandbox = match &request.sandbox {
        None => JsonValue::Null,
        Some(value) => value.clone(),
    };
    let expected = record.version;
    let mut data = Fields::new();
    data.insert(
        "changed".to_string(),
        string_array(&["sandbox".to_string()]),
    );
    data.insert(
        "enabled".to_string(),
        JsonValue::Bool(!request.sandbox.is_none()),
    );
    data.insert(
        "clearedGpuWindows".to_string(),
        JsonValue::Array(Vec::new()),
    );
    crate::project_gate::gate_fields(&mut data, "B18", &request.actor);
    data.insert("before".to_string(), previous_sandbox.clone());
    data.insert("after".to_string(), next_sandbox.clone());
    authority_write(store, || {
        let stored = store
            ._state
            .store()
            .get(PROJECTS, &request.project_id)?
            .ok_or_else(|| not_found(&request.project_id))?;
        if stored.version != expected {
            return Err(refuse(
                ErrorCode::Conflict,
                "the project policy changed since this change was checked; try again",
                one("reason", text("policy_changed")),
            ));
        }
        let mut updated = stored;
        let mut policy = policy_of(&updated);
        policy.insert("sandbox".to_string(), next_sandbox.clone());
        replace_policy(&mut updated, policy)?;
        commit_project_change(
            store,
            AuditedChange::Replace {
                collection: PROJECTS.into(),
                record: updated,
            },
            &request.actor,
            "project.sandbox.set",
            &request.project_id,
            data,
        )
    })?;
    show_project_sandbox(store, &request.project_id)
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChecksSetRequest {
    pub actor: String,
    pub project_id: String,
    pub checks: Option<wefton_foundation::core_error::JsonValue>,
    pub sandbox_checks: Option<wefton_foundation::core_error::JsonValue>,
    pub required_checks: Option<Vec<String>>,
}

pub fn set_project_checks(
    store: &crate::project_store::ProjectStore,
    request: &crate::project_store::ChecksSetRequest,
) -> Result<wefton_feature_ports::projects::ProjectRecord, wefton_foundation::core_error::WeftonError>
{
    change_project_checks(store, request, None)
}

/// A leader's explicit requirement must survive even if a trial is
/// concurrently deciding whether to keep this detected command.
pub fn require_project_check(
    store: &ProjectStore,
    actor: &str,
    project: &str,
    name: &str,
) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError> {
    change_project_checks(
        store,
        &ChecksSetRequest {
            project_id: project.into(),
            actor: actor.into(),
            checks: None,
            sandbox_checks: None,
            required_checks: None,
        },
        Some(name),
    )
}

fn change_project_checks(
    store: &crate::project_store::ProjectStore,
    request: &crate::project_store::ChecksSetRequest,
    require: Option<&str>,
) -> Result<wefton_feature_ports::projects::ProjectRecord, wefton_foundation::core_error::WeftonError>
{
    require_string(&request.actor, "actor")?;
    require_string(&request.project_id, "projectId")?;
    require_top_authority(
        store,
        &request.actor,
        &request.project_id,
        "project checks set",
    )?;
    if request.checks.is_none()
        && request.sandbox_checks.is_none()
        && request.required_checks.is_none()
        && require.is_none()
    {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "give checks, sandbox_checks or requiredChecks",
            one("reason", text("checks_missing")),
        ));
    }
    let record = load(store, &request.project_id)?;
    let policy = policy_of(&record);
    let next_checks = request
        .checks
        .clone()
        .unwrap_or_else(|| or_empty(policy.get("checks")));
    let next_sandbox = request
        .sandbox_checks
        .clone()
        .unwrap_or_else(|| or_empty(policy.get("sandbox_checks")));
    let old_required = names_of(
        policy
            .get("requiredChecks")
            .or_else(|| policy.get("required_checks")),
    );
    let mut required = request.required_checks.clone();
    if let Some(name) = require {
        let mut names = old_required.clone();
        if !names.iter().any(|item| item == name) {
            names.push(name.into());
        }
        required = Some(names);
    }
    let next_required = match &required {
        Some(required) => {
            let distinct: BTreeSet<&String> = required.iter().collect();
            if required.len() > MAX_REQUIRED_CHECKS
                || required.iter().any(|name| name.trim().is_empty())
                || distinct.len() != required.len()
            {
                return Err(refuse(
                    ErrorCode::InvalidInput,
                    &format!(
                        "policy.requiredChecks must be an array of at most {MAX_REQUIRED_CHECKS} distinct check names"
                    ),
                    Fields::new(),
                ));
            }
            required.clone()
        }
        None => old_required.clone(),
    };
    let preserves = |old: JsonValue, new: &JsonValue| match (old, new) {
        (JsonValue::Object(old), JsonValue::Object(new)) => {
            old.iter().all(|(key, value)| new.get(key) == Some(value))
        }
        (old, new) => &old == new,
    };
    let add_only = preserves(or_empty(policy.get("checks")), &next_checks)
        && preserves(or_empty(policy.get("sandbox_checks")), &next_sandbox)
        && old_required.iter().all(|name| next_required.contains(name))
        && keys_of(&next_checks).iter().all(|name| {
            !has_key(&or_empty(policy.get("sandbox_checks")), name)
                || has_key(&or_empty(policy.get("checks")), name)
        })
        && keys_of(&next_sandbox).iter().all(|name| {
            !has_key(&or_empty(policy.get("checks")), name)
                || has_key(&or_empty(policy.get("sandbox_checks")), name)
        });
    // The top authority defines verification checks, removals included:
    // removing a check is undoable (add it back), so the leader needs no
    // confirmation.
    let holder = store
        ._agents
        .current_leader(&request.project_id)
        .ok()
        .flatten();
    let top = wefton_policy_rules::lead::may_lead(&wefton_policy_rules::lead::LeadProof {
        actor: &request.actor,
        leader_id: holder.as_deref(),
    });
    if !top
        && (!add_only
            || !crate::project_gate::leader_or_human(
                store,
                &request.actor,
                Some(&request.project_id),
                None,
            ))
    {
        return Err(wefton_policy_rules::lead::leader_required(
            "project checks set",
            Some(&request.project_id),
            holder.as_deref(),
        ));
    }
    for name in &next_required {
        if !has_key(&next_checks, name) && !has_key(&next_sandbox, name) {
            return Err(refuse(
                ErrorCode::InvalidInput,
                "policy.requiredChecks names a check that is not defined",
                one("name", text(name)),
            ));
        }
    }
    let required_json = string_array(&next_required);
    let expected = record.version;
    let mut changed = Vec::new();
    if request.checks.is_some() {
        changed.push("checks".to_string());
    }
    if request.sandbox_checks.is_some() {
        changed.push("sandbox_checks".to_string());
    }
    if required.is_some() {
        changed.push("requiredChecks".to_string());
    }
    let mut data = Fields::new();
    data.insert("changed".to_string(), string_array(&changed));
    data.insert("checks".to_string(), string_array(&keys_of(&next_checks)));
    data.insert(
        "sandboxChecks".to_string(),
        string_array(&keys_of(&next_sandbox)),
    );
    data.insert("requiredChecks".to_string(), string_array(&next_required));
    crate::project_gate::gate_fields(&mut data, "B19", &request.actor);
    let definitions = |checks: JsonValue, sandbox: JsonValue, required: JsonValue| {
        let mut map = Fields::new();
        map.insert("checks".to_string(), checks);
        map.insert("sandbox_checks".to_string(), sandbox);
        map.insert("requiredChecks".to_string(), required);
        JsonValue::Object(map)
    };
    let before = definitions(
        or_empty(policy.get("checks")),
        or_empty(policy.get("sandbox_checks")),
        string_array(&old_required),
    );
    data.insert("before".to_string(), before);
    data.insert(
        "after".to_string(),
        definitions(
            next_checks.clone(),
            next_sandbox.clone(),
            required_json.clone(),
        ),
    );
    authority_write(store, || {
        require_top_authority(
            store,
            &request.actor,
            &request.project_id,
            "project checks set",
        )?;
        let stored = store
            ._state
            .store()
            .get(PROJECTS, &request.project_id)?
            .ok_or_else(|| not_found(&request.project_id))?;
        if stored.version != expected {
            return Err(refuse(
                ErrorCode::Conflict,
                "the project policy changed since this change was checked; try again",
                one("reason", text("policy_changed")),
            ));
        }
        let mut updated = stored;
        let mut next_policy = policy.clone();
        next_policy.insert("checks".into(), next_checks);
        next_policy.insert("sandbox_checks".into(), next_sandbox.clone());
        next_policy.insert("requiredChecks".into(), required_json);
        next_policy.remove("required_checks");
        if request.sandbox_checks.is_some() {
            // A racing discovery result must see the source change
            // in the same version as the new definitions.
            if let Some(JsonValue::Object(trials)) = updated.fields.get_mut("checkTrials") {
                use wefton_feature_ports::required_checks::object as as_object;
                let old = policy.get("sandbox_checks").and_then(as_object);
                let new = as_object(&next_sandbox);
                trials.retain(|name, _| {
                    new.and_then(|map| map.get(name))
                        .is_some_and(|def| old.and_then(|map| map.get(name)) == Some(def))
                });
            }
            updated.fields.insert("checksSource".into(), text("file"));
        } else if let Some(name) = require
            && updated.fields.get("checksSource") == Some(&text("detected"))
        {
            let trials = updated
                .fields
                .entry("checkTrials".to_owned())
                .or_insert_with(|| JsonValue::Object(Fields::new()));
            if let JsonValue::Object(rows) = trials {
                let trial = rows.entry(name.to_owned()).or_insert_with(|| {
                    JsonValue::Object(Fields::from([("outcome".into(), text("not_tried"))]))
                });
                if let JsonValue::Object(trial) = trial {
                    trial.insert("requiredBy".into(), text(&request.actor));
                }
            }
        }
        replace_policy(&mut updated, next_policy)?;
        let project = record_to_project(&updated)?;
        commit_project_change(
            store,
            AuditedChange::Replace {
                collection: PROJECTS.into(),
                record: updated,
            },
            &request.actor,
            "policy.checks_set",
            &request.project_id,
            data,
        )?;
        Ok(project)
    })
}

pub fn project_limits(
    store: &crate::project_store::ProjectStore,
    project_id: &str,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    require_string(project_id, "projectId")?;
    limits_of(&load(store, project_id)?)
}

fn limits_of(record: &StoredRecord) -> Result<JsonValue, WeftonError> {
    if !matches!(
        record.fields.get("policy"),
        None | Some(JsonValue::Null | JsonValue::Object(_))
    ) {
        return Err(malformed(&record.id));
    }
    Ok(match policy_of(record).remove("limits") {
        None | Some(JsonValue::Null) => empty_object(),
        Some(limits) => limits,
    })
}

pub fn effective_project_limits(
    store: &crate::project_store::ProjectStore,
    project_id: &str,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    effective_project_limits_of(&load(store, project_id)?)
}

/// Evaluate the limits of a project row already read by a status command.
pub fn effective_project_limits_of(record: &StoredRecord) -> Result<JsonValue, WeftonError> {
    // `limits show` prints the reviewer's memory as it is used: a review
    // that may build resolves the worker's budget, so with checks
    // configured the shown reviewer default is the worker's (6g), else the
    // small review one (2g). Stored values always win either way.
    let review_builds = record.fields.get("policy").is_some_and(|policy| {
        matches!(policy, JsonValue::Object(_)) && policy_configures_checks(policy)
    });
    let stored_limits =
        wefton_foundation::core_error::canonicalize_whole_numbers(&limits_of(record)?);
    let validated = validate_limits(&stored_limits)?;
    let retention = retention_limits_of(&validated)?;
    match (default_limits(), validated) {
        (JsonValue::Object(mut effective), JsonValue::Object(stored)) => {
            let memory = match stored.get("memory") {
                Some(value) => memory_effective(Some(value), review_builds),
                None => memory_effective(None, review_builds),
            };
            let disk = match stored.get("disk") {
                Some(value) => disk_effective(Some(value)),
                None => disk_effective(None),
            };
            let cpu = cpu_effective(
                stored.get("cpu"),
                cpu_threads(),
                cpu_max_concurrent_of(&JsonValue::Object(stored.clone())),
            );
            let entries = match stored.get("entries") {
                Some(value) => entries_effective(Some(value)),
                None => entries_effective(None),
            };
            effective.extend(stored);
            effective.insert("memory".to_string(), memory);
            effective.insert("disk".to_string(), disk);
            effective.insert("cpu".to_string(), cpu);
            effective.insert("entries".to_string(), entries);
            effective.insert("retention".to_string(), retention);
            Ok(JsonValue::Object(effective))
        }
        (_, validated) => Ok(validated),
    }
}

/// Merge one patch value into the stored limits. A patch `null` removes
/// the key at any depth, so `section.key=null` drops the override
/// instead of storing a null; a full replacement keeps nulls as given.
fn merge_limit_value(target: &mut JsonValue, patch: &JsonValue, patch_mode: bool) {
    // A patch for a section that is not stored yet merges into an empty
    // one, so its `null` entries remove nothing instead of being stored.
    let section = matches!(patch, JsonValue::Object(_));
    if patch_mode && section && !matches!(target, JsonValue::Object(_)) {
        *target = JsonValue::Object(Default::default());
    }
    match (target, patch) {
        (JsonValue::Object(target), JsonValue::Object(patch)) => {
            for (key, value) in patch {
                if patch_mode && *value == JsonValue::Null {
                    target.remove(key);
                } else {
                    merge_limit_value(
                        target.entry(key.clone()).or_insert(JsonValue::Null),
                        value,
                        patch_mode,
                    );
                }
            }
        }
        (target, patch) => *target = patch.clone(),
    }
}

fn extra_spend_refusal() -> WeftonError {
    refuse(
        ErrorCode::Forbidden,
        "Only a person can change the extra plan spend ceiling, blocking on exhaustion or paid API models / 只有本人能變更方案外支出上限、額度用盡時是否停止或付費 API 模型設定",
        one("reason", text("usage_extra_spend_human_required")),
    )
}

fn check_usage_settings(limits: &JsonValue) -> Result<(), WeftonError> {
    for key in ["idle_reminder", "reset_countdown_hours"] {
        if path(limits, &["usage", key]).is_some_and(|v| v != JsonValue::Null) {
            return Err(refuse(
                ErrorCode::InvalidInput,
                &format!("usage.{key} is retired and has no effect / usage.{key} 已停用，不會生效"),
                one("reason", text("usage_setting_unsupported")),
            ));
        }
    }
    Ok(())
}

/// The wall for the person-only limit: the merged change needs a
/// `Person`, minted only by `admit_person`. A bare `human:<name>`
/// string never passes, whatever the actor claims.
fn require_extra_spend_person(person: Option<&Person>) -> Result<(), WeftonError> {
    if person.is_some() {
        return Ok(());
    }
    Err(extra_spend_refusal())
}

/// Writes a project's limits. The gate stands at the write: the
/// merged old and new records are compared with the one
/// [`person_write`](crate::person_write) list, and a changed
/// person-only value needs `person` — the typed proof from
/// `admit_person` — or the write is refused and nothing is stored.
/// Callers pass `None` when no person was admitted; the entrance
/// may still refuse earlier for a better sentence.
pub fn set_project_limits(
    store: &crate::project_store::ProjectStore,
    actor: &str,
    project_id: &str,
    limits: &wefton_foundation::core_error::JsonValue,
    patch: bool,
    person: Option<&Person>,
) -> Result<wefton_feature_ports::projects::ProjectRecord, wefton_foundation::core_error::WeftonError>
{
    require_string(actor, "actor")?;
    require_top_authority(store, actor, project_id, "project limits set")?;
    let JsonValue::Object(input) = limits else {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "limits must be a JSON object",
            one("reason", text("limits_invalid")),
        ));
    };
    migrate_before_write(store, project_id)?;
    authority_write(store, || {
        let record = load(store, project_id)?;
        require_settings_change(store, actor, project_id)?;
        check_usage_settings(limits)?;
        if let Some(JsonValue::Object(review)) = input.get("review")
            && ["automatic", "unavailable_alert_threshold"]
                .iter()
                .any(|key| {
                    review
                        .get(*key)
                        .is_some_and(|value| *value != JsonValue::Null)
                })
        {
            return Err(refuse(
                ErrorCode::InvalidInput,
                "this review setting is not supported / 此審查設定尚不支援",
                one("reason", text("review_setting_unsupported")),
            ));
        }
        // Doctor and the writer share the same list. A null patch removes
        // an override, so it must still be possible to clear a retired key.
        for key in wefton_policy_rules::policy_limits::removed_settings(limits) {
            if patch && path(limits, &key.split('.').collect::<Vec<_>>()) == Some(JsonValue::Null) {
                continue;
            }
            let advice = match key {
                "checks_run" => {
                    "Wefton runs the required checks on reports. Configure them with wefton project checks. / Wefton 會執行回報的必要檢查，請用 wefton project checks 設定。"
                }
                "runner.paused" => {
                    "Use wefton runner stop or wefton runner start. / 請用 wefton runner stop 或 wefton runner start。"
                }
                _ => {
                    "This limit has no effect. Use wefton settings show to see available settings. / 此限制無效，請用 wefton settings show 查看可用設定。"
                }
            };
            return Err(refuse(
                ErrorCode::InvalidInput,
                &format!("{key} is retired / {key} 已停用。 {advice}"),
                one("reason", text("limit_retired")),
            ));
        }
        let previous = policy_of(&record)
            .remove("limits")
            .unwrap_or_else(empty_object);
        let mut candidate = if patch && matches!(previous, JsonValue::Object(_)) {
            previous.clone()
        } else {
            empty_object()
        };
        if let JsonValue::Object(ref mut root) = candidate {
            for (key, value) in input {
                if patch && *value == JsonValue::Null {
                    root.remove(key);
                } else {
                    merge_limit_value(
                        root.entry(key.clone()).or_insert(JsonValue::Null),
                        value,
                        patch,
                    );
                }
            }
        }
        let canonical = wefton_foundation::core_error::canonicalize_whole_numbers(&candidate);
        // Check explicit writes only. An unrelated patch can still repair a
        // project whose stored count exceeds the seat limit.
        let skill_key = &["skills", "link_top_k"];
        let max = wefton_contracts::seat_skills::MAX;
        if path(limits, skill_key).is_some()
            && let Some(value) = path(&canonical, skill_key)
            && value != JsonValue::Null
            && !matches!(value, JsonValue::Number(n) if n.as_i64().is_some_and(|v| (1..=max as i64).contains(&v)))
        {
            return Err(refuse(
                ErrorCode::InvalidInput,
                &format!(
                    "skills.link_top_k accepts 1 to {max} skills per turn / 每回合可選 1 到 {max} 個技能"
                ),
                one("reason", text("skills_invalid")),
            ));
        }
        let next = validate_limits(&canonical)?;
        let changed = |keys: &[&str]| path(&previous, keys) != path(&next, keys);
        if crate::person_write::person_only_limit_changed(&previous, &next).is_some() {
            require_extra_spend_person(person)?;
        }
        let mut updated = record;
        let mut policy = policy_of(&updated);
        policy.insert("limits".to_string(), next.clone());
        replace_policy(&mut updated, policy)?;
        let b21 = ["session", "retention", "project_env"]
            .iter()
            .any(|key| changed(&[*key]));
        let b22 = changed(&["images", "auto_update_with_project_env"]);
        let mut data = Fields::new();
        data.insert("before".to_string(), string_array(&keys_of(&previous)));
        data.insert("after".to_string(), string_array(&keys_of(&next)));
        let gates: Vec<&str> = [(patch, "B20"), (b21, "B21"), (b22, "B22")]
            .iter()
            .filter_map(|(crossed, gate)| crossed.then_some(*gate))
            .collect();
        if !gates.is_empty() {
            crate::project_gate::gate_fields(&mut data, &gates.join(","), actor);
        }
        data.insert(
            "changes".to_string(),
            crate::project_gate::changed_sections(&previous, &next),
        );
        // Use the version we authorized for the audited replacement. A
        // failed read after commit must not turn success into a failed set.
        let project = record_to_project(&updated)?;
        commit_project_change(
            store,
            AuditedChange::Replace {
                collection: PROJECTS.into(),
                record: updated,
            },
            actor,
            "policy.limits_set",
            project_id,
            data,
        )?;
        Ok(project)
    })
}

/// Changes a project's network for its NEXT turns only (`full` or
/// `none`). Every launch reads `policy.sandbox.network` afresh, so a
/// running turn keeps the network it launched with; the stored value
/// only reaches new launches. Same authority as the first setting at
/// open (a person or the current leader); a worker is refused. One
/// audited `policy.network_set` line carries before/after. `allowlist`
/// stays refused: Linux enforces nothing, like at open.
pub fn set_project_network(
    store: &crate::project_store::ProjectStore,
    actor: &str,
    project_id: &str,
    mode: &str,
) -> Result<(ProjectRecord, String), WeftonError> {
    require_string(actor, "actor")?;
    require_top_authority(
        store,
        actor,
        project_id,
        "project limits set sandbox.network",
    )?;
    if !matches!(mode, "full" | "none") {
        return Err(refuse(
            ErrorCode::InvalidInput,
            "sandbox.network must be full or none; allowlist is not enforced, like at open / sandbox.network 只能是 full 或 none；allowlist 無法強制執行，與開啟時相同",
            one("reason", text("network_invalid")),
        ));
    }
    // The Windows sandbox has no network boundary, so only `full` is
    // accepted, like at open.
    #[cfg(target_os = "windows")]
    if mode != "full" {
        return Err(refuse(
            ErrorCode::InvalidInput,
            wefton_contracts::platform_policy_records::NetworkMode::WINDOWS_FULL_ONLY,
            one("reason", text("network_enforcement_unavailable")),
        ));
    }
    migrate_before_write(store, project_id)?;
    authority_write(store, || {
        let record = load(store, project_id)?;
        require_settings_change(store, actor, project_id)?;
        let mut policy = policy_of(&record);
        let Some(JsonValue::Object(sandbox)) = policy.get_mut("sandbox") else {
            return Err(refuse(
                ErrorCode::InvalidInput,
                "this project has no sandbox policy; reopen it / 此專案沒有沙箱政策；請重新開啟",
                one("reason", text("network_no_policy")),
            ));
        };
        let previous = match sandbox.get("network") {
            Some(JsonValue::String(previous)) => previous.clone(),
            _ => {
                return Err(refuse(
                    ErrorCode::InvalidInput,
                    "this project has no sandbox policy; reopen it / 此專案沒有沙箱政策；請重新開啟",
                    one("reason", text("network_no_policy")),
                ));
            }
        };
        sandbox.insert("network".to_string(), JsonValue::String(mode.to_string()));
        let mut updated = record;
        replace_policy(&mut updated, policy)?;
        let mut data = Fields::new();
        data.insert("before".to_string(), text(&previous));
        data.insert("after".to_string(), text(mode));
        let project = record_to_project(&updated)?;
        commit_project_change(
            store,
            AuditedChange::Replace {
                collection: PROJECTS.into(),
                record: updated,
            },
            actor,
            "policy.network_set",
            project_id,
            data,
        )?;
        Ok((project, previous))
    })
}

/// Chooses the working-style mod of one project: exactly one at a time.
/// Needs the same authority as other project settings (a human or the
/// current leader); the audited `policy.mod` snapshot is what new tasks
/// record, so the choice is one atomic record update.
pub fn set_project_mod(
    store: &crate::project_store::ProjectStore,
    actor: &str,
    project_id: &str,
    selection: &wefton_foundation::core_error::JsonValue,
) -> Result<wefton_feature_ports::projects::ProjectRecord, wefton_foundation::core_error::WeftonError>
{
    require_string(actor, "actor")?;
    require_top_authority(store, actor, project_id, "project mod set")?;
    let mut data = Fields::new();
    if let wefton_foundation::core_error::JsonValue::Object(map) = selection {
        for key in ["id", "version", "digest"] {
            if let Some(value) = map.get(key) {
                data.insert(key.to_string(), value.clone());
            }
        }
    }
    migrate_before_write(store, project_id)?;
    let record = authority_write(store, || {
        let record = load(store, project_id)?;
        assert_current_leader(store, actor, project_id, "policy.mod_set")?;
        let mut policy = policy_of(&record);
        let before = effective_review_mode(&policy);
        let explicit_mode = matches!(
            path(&JsonValue::Object(policy.clone()), &["review", "mode"]),
            Some(JsonValue::String(_))
        );
        let mod_changed = policy.get("mod") != Some(selection);
        policy.insert("mod".into(), selection.clone());
        let after = effective_review_mode(&policy);
        if before != after || (!explicit_mode && mod_changed) {
            require_settings_change(store, actor, project_id)?;
            let holder = store._agents.current_leader(project_id)?;
            if let Some(agent) = agent_id_of(actor)
                && holder.as_deref() != Some(agent.as_str())
            {
                return Err(wefton_policy_rules::lead::leader_required(
                    "project review mode set",
                    Some(project_id),
                    holder.as_deref(),
                ));
            }
            let mut updated = record;
            replace_policy(&mut updated, policy)?;
            data.insert("beforeReviewMode".into(), text(&before));
            data.insert("afterReviewMode".into(), text(&after));
            review_mode::commit(
                store._state.as_ref(),
                updated,
                actor,
                "policy.mod_set",
                data.clone(),
            )?;
            store
                ._state
                .store()
                .get(PROJECTS, project_id)?
                .ok_or_else(|| not_found(project_id))
        } else {
            let mut updated = record.clone();
            replace_policy(&mut updated, policy.clone())?;
            commit_project_change(
                store,
                AuditedChange::Replace {
                    collection: PROJECTS.into(),
                    record: updated,
                },
                actor,
                "policy.mod_set",
                project_id,
                data.clone(),
            )?;
            store
                ._state
                .store()
                .get(PROJECTS, project_id)?
                .ok_or_else(|| not_found(project_id))
        }
    })?;
    record_to_project(&record)
}

fn effective_review_mode(policy: &Fields) -> String {
    wefton_mods::effective_review(&JsonValue::Object(policy.clone())).mode
}

const MAX_REQUIRED_CHECKS: usize = 20;
const PROJECTS: &str = "projects";

type Fields = BTreeMap<String, JsonValue>;

fn authority_write<T>(
    store: &ProjectStore,
    body: impl FnOnce() -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    let options = wefton_state_ports::store::LockOptions {
        timeout: std::time::Duration::from_secs(30),
        stale_after: std::time::Duration::from_secs(10),
    };
    wefton_state_ports::store::authority_reentry::with_authority_lock(
        store._state.store(),
        &options,
        body,
    )
}

fn refuse(code: ErrorCode, message: &str, details: Fields) -> WeftonError {
    wefton_error(code, message, &details, &held_value_registry())
}

const NOT_IN_FIRST_RELEASE_MESSAGE: &str = "not supported in this release / 本版本尚不支援";

fn one(key: &str, value: JsonValue) -> Fields {
    let mut fields = Fields::new();
    fields.insert(key.to_string(), value);
    fields
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn string_array(values: &[String]) -> JsonValue {
    JsonValue::Array(values.iter().map(|value| text(value)).collect())
}

fn empty_object() -> JsonValue {
    JsonValue::Object(Fields::new())
}

fn or_null(value: Option<&JsonValue>) -> JsonValue {
    value.cloned().unwrap_or(JsonValue::Null)
}

fn or_empty(value: Option<&JsonValue>) -> JsonValue {
    match value {
        None | Some(JsonValue::Null) => empty_object(),
        Some(value) => value.clone(),
    }
}

fn names_of(value: Option<&JsonValue>) -> Vec<String> {
    match value {
        Some(JsonValue::Array(items)) => items
            .iter()
            .filter_map(|item| match item {
                JsonValue::String(name) => Some(name.clone()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn keys_of(value: &JsonValue) -> Vec<String> {
    match value {
        JsonValue::Object(map) => map.keys().cloned().collect(),
        _ => Vec::new(),
    }
}

fn has_key(value: &JsonValue, name: &str) -> bool {
    matches!(value, JsonValue::Object(map) if map.contains_key(name))
}

fn path(value: &JsonValue, keys: &[&str]) -> Option<JsonValue> {
    let mut current = value;
    for key in keys {
        match current {
            JsonValue::Object(map) => current = map.get(*key)?,
            _ => return None,
        }
    }
    Some(current.clone())
}

fn replace_policy(record: &mut StoredRecord, policy: Fields) -> Result<(), WeftonError> {
    if !matches!(
        record.fields.get("policyRevision"),
        None | Some(JsonValue::Number(JsonNumber::Unsigned(_)))
    ) {
        return Err(malformed(&record.id));
    }
    if matches!(record.fields.get("policyRevision"), Some(JsonValue::Number(JsonNumber::Unsigned(revision))) if *revision > record.version)
    {
        return Err(malformed(&record.id));
    }
    let next = record
        .version
        .checked_add(1)
        .ok_or_else(|| malformed(&record.id))?;
    record
        .fields
        .insert("policy".into(), JsonValue::Object(policy));
    record.fields.insert(
        "policyRevision".into(),
        JsonValue::Number(JsonNumber::Unsigned(next)),
    );
    Ok(())
}

fn policy_of(record: &StoredRecord) -> Fields {
    match record.fields.get("policy") {
        Some(JsonValue::Object(map)) => map.clone(),
        _ => Fields::new(),
    }
}

fn require_string(value: &str, name: &str) -> Result<(), WeftonError> {
    if value.trim().is_empty() {
        return Err(refuse(
            ErrorCode::InvalidInput,
            &format!("{name} must be a non-empty string"),
            Fields::new(),
        ));
    }
    Ok(())
}

fn not_found(project_id: &str) -> WeftonError {
    refuse(
        ErrorCode::NotFound,
        "project not found",
        one("id", text(project_id)),
    )
}

fn malformed(project_id: &str) -> WeftonError {
    refuse(
        ErrorCode::IntegrityFailure,
        "stored project record is malformed",
        one("id", text(project_id)),
    )
}

/// The project-id rule every command must use: the same `validate_id`
/// check `load` applies to stored rows. Real ids are `new_id("proj")`
/// values; never match a hard-coded prefix at the call site.
pub fn is_project_id(project_id: &str) -> bool {
    validate_id(project_id).is_ok()
}

fn load(
    store: &crate::project_store::ProjectStore,
    project_id: &str,
) -> Result<StoredRecord, WeftonError> {
    if !is_project_id(project_id) {
        return Err(not_found(project_id));
    }
    let record = store
        ._state
        .store()
        .get(PROJECTS, project_id)?
        .ok_or_else(|| not_found(project_id))?;
    review_mode::migrate(store, record)
}

/// Move a legacy review mode before taking the authority lock. `load`
/// migrates under that same lock, so reading a legacy record inside
/// `authority_write` would refuse with `lock_reentrant`. No writer creates a
/// legacy mode (open normalizes it, limits validation rejects it), so a
/// record migrated here stays migrated for the locked read below. Unknown
/// ids and missing rows are left for `load` to report.
fn migrate_before_write(store: &ProjectStore, project_id: &str) -> Result<(), WeftonError> {
    if !is_project_id(project_id) {
        return Ok(());
    }
    let Some(record) = store._state.store().get(PROJECTS, project_id)? else {
        return Ok(());
    };
    review_mode::migrate(store, record)?;
    Ok(())
}

fn record_to_project(record: &StoredRecord) -> Result<ProjectRecord, WeftonError> {
    let name = match record.fields.get("name") {
        Some(JsonValue::String(name)) => name.clone(),
        _ => return Err(malformed(&record.id)),
    };
    let repo = match record.fields.get("repo") {
        None | Some(JsonValue::Null) => None,
        Some(JsonValue::String(repo)) => Some(repo.clone()),
        _ => return Err(malformed(&record.id)),
    };
    let created_at = match record.fields.get("createdAt") {
        Some(JsonValue::String(at)) => parse_iso(at).ok_or_else(|| malformed(&record.id))?,
        _ => return Err(malformed(&record.id)),
    };
    Ok(ProjectRecord {
        id: record.id.clone(),
        name,
        repo,
        policy: record
            .fields
            .get("policy")
            .cloned()
            .unwrap_or_else(empty_object),
        created_at,
    })
}

fn committed_projects(
    store: &crate::project_store::ProjectStore,
) -> Result<Vec<ProjectRecord>, WeftonError> {
    let records = store
        ._state
        .store()
        .list(PROJECTS, &|_: &StoredRecord| true)?;
    let mut projects = Vec::with_capacity(records.len());
    for record in &records {
        projects.push(record_to_project(record)?);
    }
    projects.sort_by(|a, b| {
        a.created_at
            .cmp(&b.created_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(projects)
}

/// Commit a project-record change and its audit line as one step: the record
/// and a durable obligation for the event land in a single transaction, so a
/// crash between the two can neither lose the audit line nor strand the
/// change (a pending obligation replays on the next command). The event keeps
/// `emit`'s shape plus its `outboxKey`. Call inside `authority_write`, like
/// the review-mode commits.
fn commit_project_change(
    store: &ProjectStore,
    change: AuditedChange,
    actor: &str,
    action: &str,
    project_id: &str,
    mut data: Fields,
) -> Result<(), WeftonError> {
    let stamp = match &change {
        AuditedChange::Insert { record, .. } => format!("open:{}", record.id),
        AuditedChange::Replace { record, .. } => format!("{}:{}", record.id, record.version),
        AuditedChange::Delete { id, version, .. } => format!("{id}:{version}"),
        AuditedChange::Fence { .. } => {
            return Err(refuse(
                ErrorCode::IntegrityFailure,
                "a project change is never a fence",
                Fields::new(),
            ));
        }
    };
    let label = format!("{action}:{stamp}");
    let hex: String = label.bytes().map(|byte| format!("{byte:02x}")).collect();
    let key = format!("audit.obligation/{hex}");
    data.insert("outboxKey".into(), text(&key));
    let event = sanitize_audit_event(
        actor,
        action,
        &text(&format!("project:{project_id}")),
        &JsonValue::Null,
        &JsonValue::Object(data),
        &held_value_registry(),
    )?;
    settle_audited_commit(store._state.store().commit_audited_at_head(
        &[change],
        &[AuditObligation {
            key,
            after_seq: 0,
            event,
        }],
    ))
}

/// Settle an audited project commit: when the change stands but its audit
/// line is still pending (the relay failed after the SQL commit, e.g. the
/// disk filled between the two), the write succeeded — the line relays on
/// the next command. Anything else, including an unconfirmed commit, stays
/// an error.
pub(crate) fn settle_audited_commit(
    result: Result<DurableCommit<()>, WeftonError>,
) -> Result<(), WeftonError> {
    match result {
        Ok(_) => Ok(()),
        Err(error)
            if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "audit_pending")
                && matches!(error.details.get("committed"), Some(JsonValue::Bool(true))) =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

/// The authority pre-gate for project mutations: asked before any lookup or
/// validation, so a missing or foreign project answers the same refusal as
/// an existing one. A malformed actor is refused outright; anybody else needs
/// the project's live holder (a person passes without one).
/// The one rule for project-wide authority: a person, a registered leader
/// of the project, or the live lease holder when a lease names one. This is
/// `leader_or_human` with a refusal that names the holder.
fn require_top_authority(
    store: &crate::project_store::ProjectStore,
    actor: &str,
    project_id: &str,
    action: &str,
) -> Result<(), WeftonError> {
    if !crate::project_gate::leader_or_human(store, actor, Some(project_id), None) {
        let holder = store._agents.current_leader(project_id).ok().flatten();
        return Err(wefton_policy_rules::lead::leader_required(
            action,
            Some(project_id),
            holder.as_deref(),
        ));
    }
    Ok(())
}

/// The one rule for changing a project's settings: a person, or the project's
/// controlling leader. Workers, reviewers, researchers and dispatchers: none.
fn require_settings_change(
    store: &crate::project_store::ProjectStore,
    actor: &str,
    project_id: &str,
) -> Result<(), WeftonError> {
    let action = "policy.limits.set";
    if !crate::project_gate::leader_or_human(store, actor, Some(project_id), Some(action)) {
        let holder = store._agents.current_leader(project_id).ok().flatten();
        return Err(wefton_policy_rules::lead::leader_required(
            "project settings change",
            Some(project_id),
            holder.as_deref(),
        ));
    }
    assert_current_leader(store, actor, project_id, action)
}

fn assert_current_leader(
    store: &crate::project_store::ProjectStore,
    actor: &str,
    project_id: &str,
    action: &str,
) -> Result<(), WeftonError> {
    let Some(agent_id) = agent_id_of(actor) else {
        return Ok(());
    };
    let Some(leader) = store._agents.current_leader(project_id)? else {
        return Ok(());
    };
    if leader == agent_id {
        return Ok(());
    }
    let mut error =
        wefton_policy_rules::lead::leader_required(action, Some(project_id), Some(&leader));
    error
        .details
        .insert("currentLeaderId".to_string(), text(&leader));
    Err(error)
}

fn agent_policy_forbidden(policy: &Fields) -> bool {
    ["checks", "sandbox", "requiredChecks", "limits"]
        .iter()
        .any(|key| policy.contains_key(*key))
}

#[cfg(test)]
#[path = "project_store_sync_input_tests.rs"]
mod sync_input_tests;

#[cfg(test)]
mod settle_audited_commit_tests {
    use super::settle_audited_commit;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

    fn pending(committed: JsonValue) -> WeftonError {
        WeftonError {
            code: ErrorCode::IoError,
            message: "audit pending".into(),
            details: std::collections::BTreeMap::from([
                ("reason".into(), JsonValue::String("audit_pending".into())),
                ("committed".into(), committed),
            ]),
        }
    }

    #[test]
    fn pending_line_after_a_standing_change_is_success() {
        assert!(settle_audited_commit(Err(pending(JsonValue::Bool(true)))).is_ok());
    }

    #[test]
    fn unconfirmed_and_other_errors_stay_errors() {
        assert!(
            settle_audited_commit(Err(pending(JsonValue::String("unconfirmed".into())))).is_err()
        );
        assert!(settle_audited_commit(Err(pending(JsonValue::Bool(false)))).is_err());
        assert!(
            settle_audited_commit(Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "audit key collision".into(),
                details: std::collections::BTreeMap::from([(
                    "reason".into(),
                    JsonValue::String("audit_key_collision".into()),
                )]),
            }))
            .is_err()
        );
    }
}

#[cfg(test)]
mod policy_revision_tests {
    use super::*;

    #[test]
    fn policy_revision_tracks_cas_version_and_rejects_invalid_evidence() {
        let mut record = StoredRecord {
            id: "project".into(),
            version: 7,
            fields: BTreeMap::new(),
        };
        replace_policy(&mut record, BTreeMap::new()).unwrap();
        assert_eq!(
            record.fields.get("policyRevision"),
            Some(&JsonValue::Number(JsonNumber::Unsigned(8)))
        );
        record.version = 12;
        replace_policy(&mut record, BTreeMap::new()).unwrap();
        assert_eq!(
            record.fields.get("policyRevision"),
            Some(&JsonValue::Number(JsonNumber::Unsigned(13)))
        );
        record
            .fields
            .insert("policyRevision".into(), JsonValue::String("invalid".into()));
        let before = record.clone();
        assert_eq!(
            replace_policy(&mut record, BTreeMap::new())
                .unwrap_err()
                .code,
            ErrorCode::IntegrityFailure
        );
        assert_eq!(record, before);
        record.version = u64::MAX;
        record.fields.remove("policyRevision");
        assert_eq!(
            replace_policy(&mut record, BTreeMap::new())
                .unwrap_err()
                .code,
            ErrorCode::IntegrityFailure
        );
    }
}
