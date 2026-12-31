use super::ServiceHandles;

impl crate::agents::AgentService for ServiceHandles {
    fn plan_leader_task(
        &self,
        project_id: &str,
        task_id: &str,
        agent_id: &str,
        actor: &str,
        tier: Option<&str>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        use crate::messages::MessageService;
        MessageService::plan_leader_task(self, task_id, actor, tier)?;
        self.tell_vendor_change(project_id, agent_id)
    }
    fn roster(
        &self,
        project_id: &str,
    ) -> Result<Vec<crate::agents::AgentRosterEntry>, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Agents)?.roster(project_id)
    }
    fn current_leader(
        &self,
        project_id: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Agents)?.current_leader(project_id)
    }
    fn admitted_work(
        &self,
        project_id: &str,
    ) -> Result<Vec<crate::agents::AdmittedWorkSummary>, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Agents)?.admitted_work(project_id)
    }
    fn bindings(
        &self,
        project_id: &str,
    ) -> Result<
        Vec<wefton_contracts::usage_records::UsageBinding>,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Agents)?.bindings(project_id)
    }
    fn capabilities(
        &self,
        runtime_id: &str,
    ) -> Result<
        Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Agents)?.capabilities(runtime_id)
    }
    fn wait_agent_lock(
        &self,
        request: &crate::agents::AgentLockRequest,
        wait: std::time::Duration,
    ) -> Result<Box<dyn crate::agents::AgentLockHandle>, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Agents)?.wait_agent_lock(request, wait)
    }
    fn get_agent(
        &self,
        _agent_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Agents)?.get_agent(_agent_id)
    }
    fn resolve_agent_id(
        &self,
        _reference: &str,
        _project_id: Option<&str>,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Agents)?.resolve_agent_id(_reference, _project_id)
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
        slot_get!(self, Agents)?.list_agent_rows(_project_id, _status, _role, _all)
    }
    fn spawn_agent(
        &self,
        _request: &crate::agents::SpawnRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Agents)?.spawn_agent(_request)
    }
    fn spawn_agent_for_request(
        &self,
        request: &crate::agents::SpawnRequest,
        request_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Agents)?.spawn_agent_for_request(request, request_id)
    }
    fn retire_agent(
        &self,
        _request: &crate::agents::RetireRequest,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Agents)?.retire_agent(_request)
    }
    fn get_agent_refs(
        &self,
        _agent_id: &str,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Agents)?.get_agent_refs(_agent_id)
    }
    fn inspect_agent(
        &self,
        _agent_id: &str,
        _limit: u32,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Agents)?.inspect_agent(_agent_id, _limit)
    }
    fn leader_status(
        &self,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Agents)?.leader_status(_project_id)
    }
    fn transfer_leadership(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Agents)?.transfer_leadership(
            _project_id,
            _actor,
            _target_agent_id,
            _expected_epoch,
        )
    }
    fn transfer_leadership_as_operator(
        &self,
        _project_id: &str,
        _actor: &str,
        _target_agent_id: &str,
        _expected_epoch: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Agents)?.transfer_leadership_as_operator(
            _project_id,
            _actor,
            _target_agent_id,
            _expected_epoch,
        )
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
        slot_get!(self, Agents)?.insights_for(_project_id, _actor, _since, _group_by, _min_sample)
    }
    fn say_agent(
        &self,
        _request: &crate::messages::SayRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Agents)?.say_agent(_request)
    }
    fn ask_agent(
        &self,
        _request: &crate::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Agents)?.ask_agent(_request)
    }
    fn begin_ask(
        &self,
        _request: &crate::sessions::AskRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Agents)?.begin_ask(_request)
    }
    fn queue_review_request(
        &self,
        project_id: &str,
        task_id: &str,
        reviewer_id: &str,
        message_id: &str,
        actor: &str,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Agents)?.queue_review_request(
            project_id,
            task_id,
            reviewer_id,
            message_id,
            actor,
        )
    }
    fn claimed_spawn(
        &self,
        project_id: &str,
        request_id: &str,
        actor: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Agents)?.claimed_spawn(project_id, request_id, actor)
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Agents)?.wait_run(_run_id, _timeout)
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
        slot_get!(self, Agents)?.agent_runs(_agent, _project_id, _finalize, _actor, _force, _reason)
    }
    forward! {
    via Agents {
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
    }
    }

    fn active_worktree_count(
        &self,
        project_id: &str,
    ) -> Result<usize, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Agents)?.active_worktree_count(project_id)
    }
}

impl ServiceHandles {
    /// The notice of a vendor change never stops the work that found it.
    pub(crate) fn tell_vendor_change(
        &self,
        project_id: &str,
        from: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        use crate::messages::MessageService;
        use crate::review::ReviewService;
        let Ok((admitted, working)) = ReviewService::vendors(self) else {
            return Ok(());
        };
        let _ = self.note_vendors(project_id, from, &admitted, &working);
        Ok(())
    }
}
