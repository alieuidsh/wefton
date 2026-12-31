use super::ServiceHandles;

impl ServiceHandles {
    pub fn finish_dispatch_failure(
        &self,
        claim: &wefton_contracts::stall_zero::DispatchClaimV1,
        evidence: wefton_contracts::stall_zero::TurnEndEvidenceV1,
    ) -> Result<wefton_contracts::stall_zero::TurnEndV1, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, MessageRecovery)?.finish_dispatch_failure(claim, evidence)
    }

    pub fn settle_dispatch_reply(
        &self,
        reply: &crate::messages::ReplySettlement,
        claim: &wefton_contracts::stall_zero::DispatchClaimV1,
        evidence: wefton_contracts::stall_zero::TurnEndEvidenceV1,
    ) -> Result<wefton_contracts::stall_zero::TurnEndV1, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, MessageRecovery)?.settle_dispatch_reply(reply, claim, evidence)
    }
}

impl crate::sessions::SessionService for ServiceHandles {
    fn seat_model(
        &self,
        project: &str,
        agent: &str,
    ) -> Result<crate::sessions::SeatModelAnswer, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Sessions)?.seat_model(project, agent)
    }
    fn named_seat_model(
        &self,
        project: &str,
        agent: &str,
        choice: &wefton_state_ports::stall_zero::ModelFlags,
    ) -> Result<crate::sessions::SeatModelAnswer, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Sessions)?.named_seat_model(project, agent, choice)
    }
    fn reconcile_seat_model(
        &self,
        project: &str,
        agent: &str,
        queued_message: Option<&str>,
    ) -> Result<crate::sessions::SeatModelAnswer, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Sessions)?.reconcile_seat_model(project, agent, queued_message)
    }
    fn check_seat_start(
        &self,
        project_id: &str,
        agent_id: &str,
    ) -> Result<crate::sessions::SeatStartStatus, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Sessions)?.check_seat_start(project_id, agent_id)
    }
    fn plan_seats_needed(
        &self,
        project_id: &str,
        task_id: &str,
        spawn_actor: &str,
        seats: &[(String, u32)],
        tier: &str,
    ) -> Result<Option<crate::sessions::SeatsNeededPlan>, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Sessions)?.plan_seats_needed(project_id, task_id, spawn_actor, seats, tier)
    }
    fn register_pending_reports(
        &self,
        project_id: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Sessions)?.register_pending_reports(project_id)
    }
    fn run_host(
        &self,
        request: &crate::sessions::SessionHostRequest,
    ) -> Result<crate::sessions::SessionHostOutcome, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Sessions)?.run_host(request)
    }
    fn run_host_dispatch(
        &self,
        request: &crate::sessions::SessionHostRequest,
        dispatch_id: &str,
    ) -> Result<crate::sessions::SessionHostOutcome, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Sessions)?.run_host_dispatch(request, dispatch_id)
    }

    fn run_claimed_host(
        &self,
        request: &crate::sessions::SessionHostRequest,
        claim: &wefton_contracts::stall_zero::DispatchClaimV1,
    ) -> Result<crate::sessions::SessionHostOutcome, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Sessions)?.run_claimed_host(request, claim)
    }
    fn session_command(
        &self,
        command: &crate::sessions::SessionCommand,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Sessions)?.session_command(command)
    }
    fn start_turn(
        &self,
        request: &wefton_contracts::turn_contract::TurnRequest,
        on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Sessions)?.start_turn(request, on_event)
    }
    forward! {
    via Sessions {
    fn cancel_turn(
        &self,
        request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<
        wefton_contracts::turn_contract::CloseResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn close_session(
        &self,
        request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> Result<
        wefton_contracts::turn_contract::CloseResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn claim_work(
        &self,
        identity: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Result<
        wefton_contracts::platform_tree_records::WorkClaimResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn latest_event(
        &self,
        project_id: &str,
    ) -> Result<
        wefton_contracts::usage_outcome_records::UsageLifecycleEvent,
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
    }
    }

    fn assemble_prompt(
        &self,
        session_id: &str,
    ) -> Result<crate::sessions::PromptAssembly, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Sessions)?.assemble_prompt(session_id)
    }

    fn run_durations(
        &self,
        project_id: &str,
        run_ids: &[String],
    ) -> Result<Vec<crate::sessions::RunDuration>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Sessions)?.run_durations(project_id, run_ids)
    }
    fn ask_agent(
        &self,
        request: &crate::sessions::AskRequest,
    ) -> Result<crate::sessions::AskHandle, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Sessions)?.ask_agent(request)
    }
    fn begin_ask(
        &self,
        request: &crate::sessions::AskRequest,
    ) -> Result<crate::sessions::AskHandle, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Sessions)?.begin_ask(request)
    }
    fn run_status(
        &self,
        run_id: &str,
    ) -> Result<crate::sessions::RunRecord, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Sessions)?.run_status(run_id)
    }
    fn wait_run(
        &self,
        run_id: &str,
        timeout: std::time::Duration,
    ) -> Result<crate::sessions::RunRecord, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Sessions)?.wait_run(run_id, timeout)
    }
    fn agent_runs(
        &self,
        agent: Option<&str>,
        project_id: Option<&str>,
        finalize: Option<&str>,
        actor: Option<&str>,
        force: bool,
        reason: Option<&str>,
    ) -> Result<Vec<crate::sessions::RunListRow>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Sessions)?.agent_runs(agent, project_id, finalize, actor, force, reason)
    }

    fn stop_session(
        &self,
        _agent: &str,
        _actor: &str,
        _project: Option<&str>,
        _grace: Option<std::time::Duration>,
        _force_unconfirmed: bool,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Sessions)?.stop_session(
            _agent,
            _actor,
            _project,
            _grace,
            _force_unconfirmed,
        )
    }

    fn reconcile_runs(
        &self,
        request: &wefton_contracts::platform_recovery_records::RecoveryReconcileRequest,
    ) -> Result<
        Vec<wefton_contracts::platform_recovery_records::RecoveryItem>,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Sessions)?.reconcile_runs(request)
    }
}
