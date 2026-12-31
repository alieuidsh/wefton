use super::*;

fn unsupported() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "fixture agent operation unavailable".into(),
        details: BTreeMap::new(),
    }
}

pub(super) struct OldClock;

impl wefton_execution_ports::clock::ClockPort for OldClock {
    fn now(&self) -> std::time::SystemTime {
        std::time::UNIX_EPOCH + Duration::from_millis(OLD_MS)
    }
    fn sleep(&self, _ms: u64) {}
    fn reconcile_clock(
        &self,
        _clock: &wefton_contracts::platform_policy_records::OperationClock,
    ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError> {
        Err(unsupported())
    }
}

pub(super) struct NoAgents;

impl wefton_feature_ports::agents::AgentService for NoAgents {
    fn roster(&self, _project_id: &str) -> Result<Vec<UsageBinding>, WeftonError> {
        Ok(Vec::new())
    }
    fn current_leader(&self, _project_id: &str) -> Result<Option<String>, WeftonError> {
        Ok(None)
    }
    fn admitted_work(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>, WeftonError> {
        Ok(Vec::new())
    }
    fn bindings(&self, _project_id: &str) -> Result<Vec<UsageBinding>, WeftonError> {
        Ok(Vec::new())
    }
    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError> {
        Ok(Vec::new())
    }
    fn wait_agent_lock(
        &self,
        _request: &wefton_feature_ports::agents::AgentLockRequest,
        _wait: Duration,
    ) -> Result<Box<dyn wefton_feature_ports::agents::AgentLockHandle>, WeftonError> {
        Err(unsupported())
    }
    fn get_agent(&self, _agent_id: &str) -> Result<V, WeftonError> {
        Err(unsupported())
    }
    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, WeftonError> {
        Err(unsupported())
    }
    fn list_agent_rows(
        &self,
        _project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<Vec<V>, WeftonError> {
        Ok(Vec::new())
    }
    fn spawn_agent(
        &self,
        _request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<V, WeftonError> {
        Err(unsupported())
    }
    fn retire_agent(
        &self,
        _request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<Vec<V>, WeftonError> {
        Err(unsupported())
    }
    fn get_agent_refs(&self, _agent_id: &str) -> Result<Vec<V>, WeftonError> {
        Err(unsupported())
    }
    fn inspect_agent(&self, _agent_id: &str, _limit: u32) -> Result<V, WeftonError> {
        Err(unsupported())
    }
    fn leader_status(&self, _project_id: &str) -> Result<V, WeftonError> {
        Err(unsupported())
    }
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<V, WeftonError> {
        Err(unsupported())
    }
    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<V, WeftonError> {
        Err(unsupported())
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<V, WeftonError> {
        Err(unsupported())
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<V, WeftonError> {
        Err(unsupported())
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<V, WeftonError> {
        Err(unsupported())
    }
    fn wait_run(&self, _run_id: &str, _timeout: Duration) -> Result<V, WeftonError> {
        Err(unsupported())
    }
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<Vec<V>, WeftonError> {
        Err(unsupported())
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<V, WeftonError> {
        Err(unsupported())
    }
    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<V, WeftonError> {
        Err(unsupported())
    }
    fn active_worktree_count(&self, _project_id: &str) -> Result<usize, WeftonError> {
        Err(unsupported())
    }
}
