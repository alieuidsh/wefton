pub type AgentRosterEntry = wefton_contracts::usage_records::UsageBinding;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmittedWorkSummary;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentLockRequest {
    pub project_id: String,
    pub agent_id: String,
    pub kind: String,
    pub pid: u32,
    pub heartbeat_ms: u64,
    pub stale_ms: u64,
}

pub trait AgentLockHandle: Send + Sync {
    fn path(&self) -> std::path::PathBuf;
    fn token(&self) -> String;
    fn lost(&self) -> bool;
    fn is_held(&self) -> bool;
    fn heartbeat(&self) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn release(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError>;
}

/// The lifecycle lock shared with session launch. A short operation can hold
/// this without waiting while it holds a project transaction or project lock.
pub fn try_session_lock(
    project: &str,
    agent: &str,
    pid: u32,
    acquire: impl FnOnce(
        &AgentLockRequest,
    )
        -> Result<Box<dyn AgentLockHandle>, wefton_foundation::core_error::WeftonError>,
) -> Result<Box<dyn AgentLockHandle>, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    let request = AgentLockRequest {
        project_id: project.into(),
        agent_id: agent.into(),
        kind: "session".into(),
        pid,
        heartbeat_ms: 5_000,
        stale_ms: 120_000,
    };
    let lock = acquire(&request)?;
    if !lock.is_held() || lock.lost() {
        let _ = lock.release();
        return Err(WeftonError {
            code: ErrorCode::Conflict,
            message: "agent lifecycle lock was lost".into(),
            details: Default::default(),
        });
    }
    Ok(lock)
}

/// The durable witnesses of an active turn. A queued run has yet to take
/// possession of the seat. The runner's reservation covers its launch window.
pub fn seat_activity(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    agent: &str,
) -> Result<Option<&'static str>, wefton_foundation::core_error::WeftonError> {
    if store
        .get("runner-running", &format!("{project}:{agent}"))?
        .is_some()
    {
        return Ok(Some("runner turn lease / 執行器回合租約"));
    }
    running_seat_activity(store, project, agent, None)
}

/// The launch path already owns the lifecycle lock. Ignore the requested run
/// itself so its pre-existing reservation cannot prevent it from starting.
pub fn running_seat_activity(
    store: &dyn wefton_state_ports::store::StorePort,
    project: &str,
    agent: &str,
    requested_run: Option<&str>,
) -> Result<Option<&'static str>, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::Bounded;
    let runs = store.list_bounded(
        "runs",
        &|row| {
            let field = |key: &str| match row.fields.get(key) {
                Some(JsonValue::String(value)) => Some(value.as_str()),
                _ => None,
            };
            field("agentId") == Some(agent)
                && field("projectId") == Some(project)
                && matches!(field("status"), Some("running" | "starting"))
                && requested_run.is_none_or(|run| row.id != run && field("runId") != Some(run))
        },
        1,
        100_000,
    )?;
    Ok(match runs {
        Bounded::Complete(rows) if rows.is_empty() => None,
        Bounded::Exceeded {
            matches_seen: 0, ..
        } => Some("run scan incomplete / 執行掃描未完成"),
        _ => Some("running session / 執行中的會話"),
    })
}

pub trait AgentService: Send + Sync {
    /// The leader gave a task itself: write its review plan (`tier` left out
    /// is T2) before the turn runs.
    fn plan_leader_task(
        &self,
        _project_id: &str,
        _task_id: &str,
        _agent_id: &str,
        _actor: &str,
        _tier: Option<&str>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }
    fn roster(
        &self,
        _project_id: &str,
    ) -> Result<Vec<crate::agents::AgentRosterEntry>, wefton_foundation::core_error::WeftonError>;
    fn current_leader(
        &self,
        _project_id: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError>;
    fn admitted_work(
        &self,
        _project_id: &str,
    ) -> Result<Vec<crate::agents::AdmittedWorkSummary>, wefton_foundation::core_error::WeftonError>;
    fn bindings(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_contracts::usage_records::UsageBinding>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<
        Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn wait_agent_lock(
        &self,
        _request: &crate::agents::AgentLockRequest,
        _wait: std::time::Duration,
    ) -> Result<Box<dyn crate::agents::AgentLockHandle>, wefton_foundation::core_error::WeftonError>;
    fn get_agent(
        &self,
        _agent_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, wefton_foundation::core_error::WeftonError>;
    fn list_agent_rows(
        &self,
        _project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn spawn_agent(
        &self,
        _request: &crate::agents::SpawnRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn spawn_agent_for_request(
        &self,
        _request: &crate::agents::SpawnRequest,
        _request_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "idempotent spawn unavailable".to_string(),
            details: Default::default(),
        })
    }
    fn retire_agent(
        &self,
        _request: &crate::agents::RetireRequest,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn get_agent_refs(
        &self,
        _agent_id: &str,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn inspect_agent(
        &self,
        _agent_id: &str,
        _limit: u32,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn leader_status(
        &self,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn transfer_leadership_as_operator(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "operator transfer unavailable".to_string(),
            details: Default::default(),
        })
    }
    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn say_agent(
        &self,
        _request: &crate::messages::SayRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn ask_agent(
        &self,
        _request: &crate::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn begin_ask(
        &self,
        _request: &crate::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    /// Bind an existing reviewed request to one idempotent queued run.
    fn queue_review_request(
        &self,
        _project_id: &str,
        _task_id: &str,
        _reviewer_id: &str,
        _message_id: &str,
        _actor: &str,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "review run queue unavailable".into(),
            details: Default::default(),
        })
    }
    fn claimed_spawn(
        &self,
        _project_id: &str,
        _request_id: &str,
        _actor: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        Ok(None)
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn runner_status(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn active_worktree_count(
        &self,
        _project_id: &str,
    ) -> Result<usize, wefton_foundation::core_error::WeftonError>;
}

pub struct SpawnRequest {
    pub project_id: String,
    pub role: String,
    pub actor: String,
    pub runtime: Option<String>,
    pub parent: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub worktree: Option<String>,
    pub worktree_of: Option<String>,
    pub refs: Vec<(String, String)>,
    pub options: Vec<String>,
    pub no_create_worktree: bool,
    pub purpose: Option<String>,
    pub name: Option<String>,
    pub task_class: Option<String>,
}

pub struct RetireRequest {
    pub agent: Option<String>,
    pub actor: String,
    pub project_id: Option<String>,
    pub keep_refs: bool,
    pub remove_worktree: bool,
    pub remove_state: bool,
    pub force: bool,
    pub all: bool,
    pub keep_state: bool,
}
