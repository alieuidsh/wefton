#![allow(dead_code)]

use std::collections::BTreeMap;

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

fn stub_err() -> WeftonError {
    let details = BTreeMap::new();
    wefton_foundation::core_error::wefton_error(
        ErrorCode::Unsupported,
        "stub",
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

pub(crate) struct FakeAgents {
    pub(crate) agents: BTreeMap<String, JsonValue>,
    pub(crate) leader: Option<String>,
    pub(crate) members: BTreeMap<String, Vec<String>>,
}

impl wefton_feature_ports::agents::AgentService for FakeAgents {
    fn roster(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AgentRosterEntry>, WeftonError> {
        Ok(self
            .members
            .get(_project_id)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|agent| wefton_contracts::usage_records::UsageBinding {
                project_id: _project_id.to_string(),
                runtime_or_route_id: agent.clone(),
                opaque_source_binding: "fake-binding".to_string(),
                pool_model_associations: Vec::new(),
                selected_at: std::time::SystemTime::UNIX_EPOCH,
                assigned_at: None,
                statuses: BTreeMap::new(),
                agent_id: Some(agent),
                current_turn: None,
                latest_admitted_turn_start: None,
                configured: true,
            })
            .collect())
    }
    fn current_leader(&self, _project_id: &str) -> Result<Option<String>, WeftonError> {
        Ok(self.leader.clone())
    }
    fn admitted_work(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::agents::AdmittedWorkSummary>, WeftonError> {
        Ok(vec![])
    }
    fn bindings(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::UsageBinding>, WeftonError> {
        Ok(vec![])
    }
    fn capabilities(
        &self,
        _runtime_id: &str,
    ) -> Result<Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>, WeftonError> {
        Ok(vec![])
    }
    fn wait_agent_lock(
        &self,
        _request: &wefton_feature_ports::agents::AgentLockRequest,
        _wait: std::time::Duration,
    ) -> Result<Box<dyn wefton_feature_ports::agents::AgentLockHandle>, WeftonError> {
        Err(stub_err())
    }
    fn get_agent(
        &self,
        _agent_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.agents.get(_agent_id).cloned().ok_or_else(stub_err)
    }

    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        Err(stub_err())
    }

    fn list_agent_rows(
        &self,
        _project_id: &str,
        _status: Option<&str>,
        _role: Option<&str>,
        _all: bool,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(stub_err())
    }

    fn spawn_agent(
        &self,
        _request: &wefton_feature_ports::agents::SpawnRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn retire_agent(
        &self,
        _request: &wefton_feature_ports::agents::RetireRequest,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(stub_err())
    }

    fn get_agent_refs(
        &self,
        _agent_id: &str,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(stub_err())
    }

    fn inspect_agent(
        &self,
        _agent_id: &str,
        _limit: u32,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn leader_status(
        &self,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn insights_for(
        &self,
        _project_id: &str,
        _actor: &str,
        _since: Option<&str>,
        _group_by: &[String],
        _min_sample: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn queue_review_request(
        &self,
        _project_id: &str,
        _task_id: &str,
        _reviewer_id: &str,
        message_id: &str,
        _actor: &str,
    ) -> Result<String, WeftonError> {
        Ok(format!("fake-run:{message_id}"))
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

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
    > {
        Err(stub_err())
    }

    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn runner_status(
        &self,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Err(stub_err())
    }

    fn active_worktree_count(
        &self,
        _project_id: &str,
    ) -> Result<usize, wefton_foundation::core_error::WeftonError> {
        Err(stub_err())
    }
}
