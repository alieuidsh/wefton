use super::ServiceHandles;

impl crate::messages::MessageService for ServiceHandles {
    fn sample_review(
        &self,
        project: &str,
        task: &str,
        revision: u64,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Messages)?.sample_review(project, task, revision)
    }
    fn auto_review_failed(
        &self,
        project: &str,
        task: &str,
        actor: &str,
        reason: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Messages)?.auto_review_failed(project, task, actor, reason)
    }
    fn plan_leader_task(
        &self,
        task: &str,
        actor: &str,
        tier: Option<&str>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Messages)?.plan_leader_task(task, actor, tier)
    }
    fn note_vendors(
        &self,
        project: &str,
        from: &str,
        admitted: &[String],
        working: &[String],
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Messages)?.note_vendors(project, from, admitted, working)
    }
    fn review_mode(
        &self,
        project: &str,
        task_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Messages)?.review_mode(project, task_id)
    }
    fn lock_dispatch_replies(
        &self,
        project: &str,
    ) -> Result<
        Box<dyn wefton_state_ports::store::AdvisoryLock>,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Messages)?.lock_dispatch_replies(project)
    }
    fn dispatch_unusable(
        &self,
        project_id: &str,
        task_id: &str,
        actor: &str,
        reason: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Messages)?.dispatch_unusable(project_id, task_id, actor, reason)
    }
    fn dispatch_applied(
        &self,
        project: &str,
        key: &str,
    ) -> Result<
        Option<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Messages)?.dispatch_applied(project, key)
    }
    fn record_dispatch_applied(
        &self,
        project: &str,
        key: &str,
        outcome: &wefton_foundation::core_error::JsonValue,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Messages)?.record_dispatch_applied(project, key, outcome)
    }
    fn dispatch_lines_refused(
        &self,
        project_id: &str,
        task_id: &str,
        actor: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Messages)?.dispatch_lines_refused(project_id, task_id, actor)
    }
    fn dispatch_skills_refused(
        &self,
        project_id: &str,
        task_id: &str,
        actor: &str,
        skills: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Messages)?.dispatch_skills_refused(project_id, task_id, actor, skills)
    }
    fn dispatch_action(
        &self,
        task_id: &str,
        actor: &str,
        action: &crate::messages::DispatchAction,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Messages)?.dispatch_action(task_id, actor, action)
    }
    fn tasks(
        &self,
        project_id: &str,
    ) -> Result<Vec<crate::messages::TaskSummary>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Messages)?.tasks(project_id)
    }
    fn queued_tasks(
        &self,
        project_id: &str,
    ) -> Result<Vec<crate::messages::TaskSummary>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Messages)?.queued_tasks(project_id)
    }
    fn eligibility(
        &self,
        project_id: &str,
        evaluated_bindings: &[String],
        evaluation_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::EligibilitySnapshot,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Messages)?.eligibility(project_id, evaluated_bindings, evaluation_id)
    }
    forward! {
    via Messages {
    fn accept_notice(
        &self,
        candidate: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate,
    ) -> Result<
        wefton_contracts::usage_outcome_records::UsageDeliveryReceipt,
        wefton_foundation::core_error::WeftonError,
    >;
    fn receipt(
        &self,
        key: &wefton_contracts::usage_outcome_records::UsageNoticeKey,
    ) -> Result<
        wefton_contracts::usage_outcome_records::UsageDeliveryReceipt,
        wefton_foundation::core_error::WeftonError,
    >;
    fn escalate_wake(
        &self,
        intent: &wefton_contracts::usage_outcome_records::WakeEscalationIntent,
    ) -> Result<
        wefton_contracts::usage_outcome_records::UsageDeliveryReceipt,
        wefton_foundation::core_error::WeftonError,
    >;
    fn send(
        &self,
        input: &wefton_contracts::proto_envelope::EnvelopeInput,
    ) -> Result<
        wefton_contracts::proto_envelope::Envelope,
        wefton_foundation::core_error::WeftonError,
    >;
    fn send_notice_envelope(
        &self,
        input: &wefton_contracts::proto_envelope::EnvelopeInput,
    ) -> Result<
        wefton_contracts::proto_envelope::Envelope,
        wefton_foundation::core_error::WeftonError,
    >;
    fn send_review_assignment(
        &self,
        input: &wefton_contracts::proto_envelope::EnvelopeInput,
        requester: &str,
    ) -> Result<
        wefton_contracts::proto_envelope::Envelope,
        wefton_foundation::core_error::WeftonError,
    >;
    fn cancel_task(
        &self,
        _task_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn retry_message(
        &self,
        message_id: &str,
        actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn settle_uncertain_message(
        &self,
        message_id: &str,
        actor: &str,
        outcome: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    }
    }

    fn settle(
        &self,
        task_id: &str,
    ) -> Result<crate::messages::SettlementResult, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Messages)?.settle(task_id)
    }
    fn result_candidates(
        &self,
        project: &str,
    ) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Messages)?.result_candidates(project)
    }

    fn give_report_result(
        &self,
        project: &str,
        task: &str,
        revision: u64,
        review: crate::messages::ReportReview<'_>,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Messages)?.give_report_result(project, task, revision, review)
    }

    fn get_task(
        &self,
        _task_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Messages)?.get_task(_task_id)
    }
    fn create_task(
        &self,
        _project_id: &str,
        _actor: &str,
        _description: &str,
        _acceptance_criteria: &[String],
        _dependencies: &[String],
        _assignee_agent_id: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Messages)?.create_task(
            _project_id,
            _actor,
            _description,
            _acceptance_criteria,
            _dependencies,
            _assignee_agent_id,
        )
    }
    fn hand_task_to_seat(
        &self,
        _project_id: &str,
        _task_id: &str,
        _seat: &str,
        _marker: &crate::messages::SwapMarker,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Messages)?.hand_task_to_seat(_project_id, _task_id, _seat, _marker)
    }
    fn delegate_task(
        &self,
        _task_id: &str,
        _actor: &str,
        _agent_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Messages)?.delegate_task(_task_id, _actor, _agent_id)
    }
    fn report_task(
        &self,
        _task_id: &str,
        _actor: &str,
        _artifacts: &[wefton_foundation::core_error::JsonValue],
        _checks: &[wefton_foundation::core_error::JsonValue],
        _summary: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self.report_task_at_epoch(_task_id, _actor, _artifacts, _checks, _summary, 0)
    }
    fn seat_commit_state(
        &self,
        task_id: &str,
    ) -> Result<crate::messages::SeatCommitState, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Messages)?.seat_commit_state(task_id)
    }
    fn own_new_commit(
        &self,
        task_id: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Messages)?.own_new_commit(task_id)
    }
    fn file_task_at_epoch(
        &self,
        task_id: &str,
        actor: &str,
        artifacts: &[wefton_foundation::core_error::JsonValue],
        checks: &[wefton_foundation::core_error::JsonValue],
        summary: Option<&str>,
        epoch: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Messages)?
            .report_task_at_epoch(task_id, actor, artifacts, checks, summary, epoch)
    }
    #[allow(clippy::too_many_arguments)]
    fn file_task_report_with_label(
        &self,
        task_id: &str,
        actor: &str,
        artifacts: &[wefton_foundation::core_error::JsonValue],
        checks: &[wefton_foundation::core_error::JsonValue],
        summary: Option<&str>,
        epoch: u64,
        written_label: Option<&str>,
        commit: Option<crate::messages::WorkerReportCommit<'_>>,
        source: Option<crate::launch_judge::ReportRun<'_>>,
    ) -> Result<crate::FilingOutcome, wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Messages)?.file_task_report_with_label(
            task_id,
            actor,
            artifacts,
            checks,
            summary,
            epoch,
            written_label,
            commit,
            source,
        )
    }
    fn after_task_report(&self, project: &str, task_id: &str, actor: &str) {
        let reviewed = super::compose_dispatch::compose_auto_review::after_report(
            self, project, task_id, actor,
        );
        let audit = || -> Result<(), wefton_foundation::core_error::WeftonError> {
            let Err(error) = &reviewed else {
                return Ok(());
            };
            let reason = match error.details.get("reason") {
                Some(wefton_foundation::core_error::JsonValue::String(reason)) => reason.as_str(),
                _ => error.message.as_str(),
            };
            slot_get!(self, Messages)?.auto_review_failed(project, task_id, actor, reason)
        };
        let _ = audit();
    }
    fn report_task_at_epoch(
        &self,
        _task_id: &str,
        _actor: &str,
        _artifacts: &[wefton_foundation::core_error::JsonValue],
        _checks: &[wefton_foundation::core_error::JsonValue],
        _summary: Option<&str>,
        epoch: u64,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        let result =
            self.file_task_at_epoch(_task_id, _actor, _artifacts, _checks, _summary, epoch)?;
        if let wefton_foundation::core_error::JsonValue::Object(fields) = &result
            && let Some(wefton_foundation::core_error::JsonValue::String(project)) =
                fields.get("projectId")
        {
            self.after_task_report(project, _task_id, _actor);
        }
        Ok(result)
    }

    fn list_tasks(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        slot_get!(self, Messages)?.list_tasks(_project_id)
    }
    fn inbox(
        &self,
        _agent_id: &str,
        _cursor: u64,
        _limit: u32,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Messages)?.inbox(_agent_id, _cursor, _limit)
    }
    fn queue(
        &self,
        _agent_id: &str,
        _actor: &str,
        _cursor: u64,
        _limit: u32,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Messages)?.queue(_agent_id, _actor, _cursor, _limit)
    }
    fn advance_delivery(
        &self,
        _message_id: &str,
        _actor: &str,
        _to: wefton_contracts::proto_vocab::DeliveryState,
        _outcome: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Messages)?.advance_delivery(_message_id, _actor, _to, _outcome)
    }
    fn route_for_run(
        &self,
        message_id: &str,
        actor: &str,
        run: &crate::messages::RouteRun<'_>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Messages)?.route_for_run(message_id, actor, run)
    }
    fn withdraw_message(
        &self,
        _message_id: &str,
        _actor: &str,
        _reason: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Messages)?.withdraw_message(_message_id, _actor, _reason)
    }
    fn release_route(
        &self,
        message_id: &str,
        actor: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        slot_get!(self, Messages)?.release_route(message_id, actor)
    }

    fn say_agent(
        &self,
        _request: &crate::messages::SayRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Messages)?.say_agent(_request)
    }
    fn wait_for_events(
        &self,
        _request: &crate::messages::WaitRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        slot_get!(self, Messages)?.wait_for_events(_request)
    }
}
