use super::*;
pub struct Held {
    id: String,
    rig: Rig,
}

impl wefton_feature_ports::agents::AgentLockHandle for Held {
    fn path(&self) -> PathBuf {
        PathBuf::from("lock")
    }
    fn token(&self) -> String {
        "token".into()
    }
    fn lost(&self) -> bool {
        false
    }
    fn is_held(&self) -> bool {
        true
    }
    fn heartbeat(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        let mut memory = self.rig.0.lock().unwrap();
        memory.locks_held.remove(&self.id);
        Ok(())
    }
}

pub use wefton_feature_ports::agents::AgentService;

impl AgentService for Rig {
    fn roster(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AgentRosterEntry>, WeftonError> {
        Err(fixture_error())
    }
    fn current_leader(&self, _project_id: &str) -> Result<Option<String>, WeftonError> {
        Err(fixture_error())
    }
    fn admitted_work(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>, WeftonError> {
        Err(fixture_error())
    }
    fn bindings(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError> {
        Err(fixture_error())
    }
    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError> {
        Err(fixture_error())
    }
    fn wait_agent_lock(
        &self,
        _request: &wefton_feature_ports::agents::AgentLockRequest,
        _wait: Duration,
    ) -> Result<Box<dyn wefton_feature_ports::agents::AgentLockHandle>, WeftonError> {
        let mut memory = self.0.lock().unwrap();
        if memory.lock_fail || !memory.locks_held.insert(_request.agent_id.clone()) {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "lock held".into(),
                details: BTreeMap::new(),
            });
        }
        if let Some(peer) = memory.late_owner.take() {
            memory.agents.push(peer)
        }
        Ok(Box::new(Held {
            id: _request.agent_id.clone(),
            rig: self.clone(),
        }))
    }
    fn get_agent(&self, _agent_id: &str) -> Result<JsonValue, WeftonError> {
        let mut memory = self.0.lock().unwrap();
        memory.get_calls += 1;
        let row = memory
            .agents
            .iter()
            .find(|row| {
                matches!(row, JsonValue::Object(fields) if fields.get("id") == Some(&string(_agent_id)))
            })
            .cloned();
        let mut row = row.ok_or_else(fixture_error)?;
        if memory.flip_to_idle.contains(_agent_id)
            && let JsonValue::Object(ref mut fields) = row
        {
            fields.insert("status".into(), string("IDLE"));
        }
        Ok(row)
    }
    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, WeftonError> {
        Err(fixture_error())
    }
    fn list_agent_rows(
        &self,
        _project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .agents
            .iter()
            .filter(|row| {
                let JsonValue::Object(fields) = row else {
                    return false;
                };
                fields.get("projectId") == Some(&string(_project_id))
                    && _status.is_none_or(|status| fields.get("status") == Some(&string(status)))
            })
            .cloned()
            .collect())
    }
    fn spawn_agent(
        &self,
        _request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn retire_agent(
        &self,
        _request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Err(fixture_error())
    }
    fn get_agent_refs(&self, _agent_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
        Err(fixture_error())
    }
    fn inspect_agent(&self, _agent_id: &str, _limit: u32) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn leader_status(&self, _project_id: &str) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn wait_run(&self, _run_id: &str, _timeout: Duration) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        Err(fixture_error())
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
        Err(fixture_error())
    }
    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        Err(fixture_error())
    }
}

pub struct Engine;

impl wefton_execution_ports::isolation_backend::IsolationBackend for Engine {
    fn engine_command(
        &self,
        _argv: &[String],
        _timeout: Duration,
    ) -> Result<(i32, Vec<u8>, Vec<u8>), WeftonError> {
        Err(fixture_error())
    }
    fn probe(
        &self,
        _request: &wefton_contracts::platform_records::BackendProbeRequest,
    ) -> Result<wefton_contracts::platform_records::BackendProbeResult, WeftonError> {
        Err(fixture_error())
    }
    fn spawn(
        &self,
        _request: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> wefton_contracts::platform_records::BackendLaunchResult {
        panic!("engine spawn is not used by the worktree pass")
    }
    fn network_apply(
        &self,
        _request: &wefton_contracts::platform_records::NetworkApplyRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::NetworkApplyResult, WeftonError> {
        Err(fixture_error())
    }
    fn exec_bounded(
        &self,
        _request: &wefton_contracts::platform_records::BoundedExecRequest,
    ) -> Result<wefton_execution_ports::isolation_backend::BoundedExecResult, WeftonError> {
        Err(fixture_error())
    }
}

pub struct Fixture {
    _root: TempRoot,
    pub rig: Rig,
    pub repo: PathBuf,
    pub data: PathBuf,
    pub now: SystemTime,
}

// Cleanup asks Git whether a remote-tracking ref contains HEAD. Record that
// ref directly; no transport or background Git process is needed in the rig.
pub fn mark_remote_contains_head(repo: &Path, branch: &str) {
    git(
        repo,
        &[
            "update-ref",
            &format!("refs/remotes/origin/{branch}"),
            "HEAD",
        ],
    );
}

pub fn setup(tag: &str) -> Fixture {
    git(Path::new("/"), &["--version"]);
    let root = TempRoot::new(tag);
    let repo = root.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-b", "main", "."]);
    git(&repo, &["config", "user.email", "dg-host@example.com"]);
    git(&repo, &["config", "user.name", "dg-host"]);
    std::fs::write(repo.join("seed.txt"), "seed\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-m", "seed"]);
    let remote = root.path().join("remote.git");
    git(root.path(), &["init", "--bare", remote.to_str().unwrap()]);
    git(
        &repo,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    mark_remote_contains_head(&repo, "main");
    let data = root.path().join("data");
    std::fs::create_dir_all(data.join("worktrees").join("p")).unwrap();
    Fixture {
        _root: root,
        rig: Rig::new(),
        repo,
        data,
        now: SystemTime::now(),
    }
}

pub enum TreeMode {
    CleanPushed,
    Dirty,
    Unmerged,
}

pub fn add_tree(
    fixture: &Fixture,
    agent: &str,
    status: &str,
    name: &str,
    branch: &str,
    mode: TreeMode,
    retired_days_ago: Option<u64>,
) -> PathBuf {
    let path = fixture.data.join("worktrees").join("p").join(name);
    git(
        &fixture.repo,
        &["worktree", "add", path.to_str().unwrap(), "-b", branch],
    );
    std::fs::write(path.join("work.txt"), "work\n").unwrap();
    git(&path, &["add", "-A"]);
    git(&path, &["commit", "-m", "work"]);
    match mode {
        TreeMode::CleanPushed => {
            mark_remote_contains_head(&path, branch);
        }
        TreeMode::Dirty => {
            std::fs::write(path.join("work.txt"), "dirty\n").unwrap();
        }
        TreeMode::Unmerged => {}
    }
    fixture
        .rig
        .agent_row(agent, status, Some(&path), retired_days_ago, fixture.now);
    path
}

pub fn add_legacy_tree(
    fixture: &Fixture,
    agent: &str,
    status: &str,
    name: &str,
    branch: &str,
    mode: TreeMode,
    retired_days_ago: Option<u64>,
) -> PathBuf {
    let path = fixture.data.join("p").join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    git(
        &fixture.repo,
        &["worktree", "add", path.to_str().unwrap(), "-b", branch],
    );
    std::fs::write(path.join("work.txt"), "work\n").unwrap();
    git(&path, &["add", "-A"]);
    git(&path, &["commit", "-m", "work"]);
    match mode {
        TreeMode::CleanPushed => {
            mark_remote_contains_head(&path, branch);
        }
        TreeMode::Dirty => {
            std::fs::write(path.join("work.txt"), "dirty\n").unwrap();
        }
        TreeMode::Unmerged => {}
    }
    fixture
        .rig
        .agent_row(agent, status, Some(&path), retired_days_ago, fixture.now);
    path
}

pub fn host_request(
    fixture: &Fixture,
    include: Vec<PruneTarget>,
    dry_run: bool,
) -> HostRetentionRequest {
    HostRetentionRequest {
        data_dir: fixture.data.clone(),
        project: wefton_feature_ports::projects::ProjectRecord {
            id: "p".into(),
            name: "p".into(),
            repo: Some(fixture.repo.to_str().unwrap().into()),
            policy: JsonValue::Null,
            created_at: UNIX_EPOCH,
        },
        actor: "human:test".into(),
        dry_run,
        include,
        host_root: None,
        lock_held: false,
        now: fixture.now,
    }
}

pub fn run_worktrees(fixture: &Fixture, dry_run: bool) -> WorktreeRetentionResult {
    let request = host_request(fixture, vec![PruneTarget::Worktrees], dry_run);
    let result = prune_host_resources(&fixture.rig, &fixture.rig, &Engine, &fixture.rig, &request)
        .expect("worktree prune runs");
    let Some(HostStepOutcome::Worktrees(worktrees)) = result.counts.get("worktrees") else {
        panic!("worktrees step outcome is present");
    };
    assert!(result.dry_run == dry_run, "dry_run echoes the request");
    worktrees.clone()
}

pub fn real_tree_bytes(root: &Path) -> u64 {
    let mut stack = vec![root.to_path_buf()];
    let mut bytes = 0_u64;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            } else if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                bytes = bytes.saturating_add(meta.len());
            }
        }
    }
    bytes
}

pub fn kept_reason(worktrees: &WorktreeRetentionResult, path: &Path) -> WorktreeKeptReason {
    worktrees
        .kept
        .iter()
        .find(|kept| kept.path == path)
        .unwrap_or_else(|| panic!("{} is listed kept", path.display()))
        .reason
        .clone()
}

pub fn branch_exists(repo: &Path, branch: &str) -> bool {
    !git(repo, &["branch", "--list", branch]).trim().is_empty()
}
