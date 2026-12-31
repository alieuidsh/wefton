mod adapt;
pub(crate) mod sampling;

/// Read the bounded set of late answers linked to this task's part reviews.
pub fn review_part_notes(
    store: &dyn wefton_state_ports::store::StorePort,
    task_id: &str,
) -> Result<Vec<wefton_foundation::core_error::JsonValue>, wefton_foundation::core_error::WeftonError>
{
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    use wefton_state_ports::store::Bounded;
    match store.list_bounded(
        "review-part-notes",
        &|row| row.fields.get("taskId") == Some(&JsonValue::String(task_id.into())),
        256,
        50_000,
    )? {
        Bounded::Complete(notes) => Ok(notes
            .into_iter()
            .map(|row| JsonValue::Object(row.fields))
            .collect()),
        Bounded::Exceeded { .. } => Err(WeftonError {
            code: ErrorCode::LimitExceeded,
            message: "review notes exceed the task view limit".into(),
            details: Default::default(),
        }),
    }
}

pub type ReportChecks = std::sync::Arc<
    dyn Fn(&str, &str, u64) -> Result<(), wefton_foundation::core_error::WeftonError> + Send + Sync,
>;

pub struct MessageServiceFacade {
    report_checks: Option<ReportChecks>,
    dispatch_work: bool,
    _sender: crate::msg_send::MessageSender,
    _query: crate::msg_query::MessageQuery,
    _tasks: crate::task_lifecycle::TaskLifecycle,
    _waiter: crate::wait_events::EventWaiter,
    _settlement: crate::tasks_messages::recovery_settlement::RecoverySettlement,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
}

pub fn message_service_facade(
    _sender: crate::msg_send::MessageSender,
    _query: crate::msg_query::MessageQuery,
    _tasks: crate::task_lifecycle::TaskLifecycle,
    _waiter: crate::wait_events::EventWaiter,
    _settlement: crate::tasks_messages::recovery_settlement::RecoverySettlement,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
) -> crate::message_service::MessageServiceFacade {
    MessageServiceFacade {
        dispatch_work: false,
        report_checks: None,
        _sender,
        _query,
        _tasks,
        _waiter,
        _settlement,
        _agents,
    }
}

impl MessageServiceFacade {
    pub(crate) fn with_report_checks(mut self, checks: Option<ReportChecks>) -> Self {
        self.report_checks = checks;
        self
    }

    pub(crate) fn with_dispatch_work(mut self, enabled: bool) -> Self {
        self.dispatch_work = enabled;
        self
    }

    fn agent_query(
        &self,
        agent_id: &str,
    ) -> Result<crate::msg_query::MessageQuery, wefton_foundation::core_error::WeftonError> {
        let project = crate::project_scope::project_of(
            self._query.global_state().as_ref(),
            "agents",
            agent_id,
        )?;
        self._query.scoped(&project)
    }

    fn task_owner(
        &self,
        task_id: &str,
    ) -> Result<crate::task_lifecycle::TaskLifecycle, wefton_foundation::core_error::WeftonError>
    {
        let project = crate::project_scope::project_of(
            self._query.global_state().as_ref(),
            "tasks",
            task_id,
        )?;
        self._tasks.scoped(&project)
    }

    fn task_query(
        &self,
        task_id: &str,
    ) -> Result<crate::msg_query::MessageQuery, wefton_foundation::core_error::WeftonError> {
        let project = crate::project_scope::project_of(
            self._query.global_state().as_ref(),
            "tasks",
            task_id,
        )?;
        self._query.scoped(&project)
    }

    fn message_settlement(
        &self,
        message_id: &str,
    ) -> Result<
        crate::tasks_messages::recovery_settlement::RecoverySettlement,
        wefton_foundation::core_error::WeftonError,
    > {
        let project = crate::project_scope::project_of(
            self._query.global_state().as_ref(),
            "messages",
            message_id,
        )?;
        self._settlement.scoped(&project)
    }
}

fn append_dispatch_event(
    query: &crate::msg_query::MessageQuery,
    actor: &str,
    event: &str,
    project_id: &str,
    task_id: &str,
    key: &str,
    value: &str,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    let scope = JsonValue::Object(std::collections::BTreeMap::from([
        ("projectId".into(), JsonValue::String(project_id.into())),
        ("taskId".into(), JsonValue::String(task_id.into())),
    ]));
    let data = JsonValue::Object(std::collections::BTreeMap::from([(
        key.into(),
        JsonValue::String(value.into()),
    )]));
    let event = wefton_state_ports::audit::sanitize_audit_event(
        actor,
        event,
        &scope,
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )?;
    query.global_state().audit().append(&event, &mut |_| {})?;
    Ok(())
}

mod vendor_notice;

impl wefton_feature_ports::messages::MessageService for MessageServiceFacade {
    fn sample_review(
        &self,
        project: &str,
        task: &str,
        revision: u64,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        sampling::sample_review(self._query.global_state().as_ref(), project, task, revision)
    }
    fn auto_review_failed(
        &self,
        project: &str,
        task: &str,
        actor: &str,
        reason: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        use wefton_foundation::core_error::JsonValue;
        let state = self._query.global_state();
        let stored = state.project_store(project)?.get("tasks", task)?;
        if !stored
            .as_ref()
            .is_some_and(|row| row.fields.contains_key("reviewPlan"))
        {
            return Ok(());
        }
        let scope = JsonValue::Object(std::collections::BTreeMap::from([
            ("projectId".into(), JsonValue::String(project.into())),
            ("taskId".into(), JsonValue::String(task.into())),
        ]));
        let data = JsonValue::Object(std::collections::BTreeMap::from([(
            "reason".into(),
            JsonValue::String(reason.into()),
        )]));
        let event = wefton_state_ports::audit::sanitize_audit_event(
            actor,
            "auto_review.failed",
            &scope,
            &JsonValue::Null,
            &data,
            &wefton_foundation::redact::held_value_registry(),
        )?;
        state.audit().append(&event, &mut |_| {})?;
        Ok(())
    }
    fn plan_leader_task(
        &self,
        task: &str,
        actor: &str,
        tier: Option<&str>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        let tasks = self.task_owner(task)?;
        crate::task_lifecycle::leader_plan(&tasks, task, actor, tier).map(|_| ())
    }
    fn note_vendors(
        &self,
        project: &str,
        from: &str,
        admitted: &[String],
        working: &[String],
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        vendor_notice::note(self, project, from, admitted, working)
    }
    fn review_mode(
        &self,
        project: &str,
        task_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        use wefton_foundation::core_error::JsonValue;
        let Some(record) = self
            ._query
            .global_state()
            .store()
            .get("projects", project)?
        else {
            return Ok(JsonValue::Null);
        };
        let record = wefton_state_ports::store::review_mode_migration::migrate_review_mode(
            self._query.global_state().as_ref(),
            record,
        )?;
        let policy = record
            .fields
            .get("policy")
            .cloned()
            .unwrap_or(JsonValue::Null);
        let task = self
            ._query
            .global_state()
            .project_store(project)?
            .get("tasks", task_id)?;
        let recorded = task.as_ref().and_then(|row| row.fields.get("mod"));
        Ok(JsonValue::String(
            wefton_mods::task_review(&policy, recorded).mode,
        ))
    }
    fn lock_dispatch_replies(
        &self,
        project: &str,
    ) -> Result<
        Box<dyn wefton_state_ports::store::AdvisoryLock>,
        wefton_foundation::core_error::WeftonError,
    > {
        self._query
            .global_state()
            .project_store(project)?
            .acquire_file_lock(
                std::path::Path::new("locks/dispatch-replies.lock"),
                &wefton_state_ports::store::default_lock_options(),
            )
    }
    fn dispatch_unusable(
        &self,
        project_id: &str,
        task_id: &str,
        actor: &str,
        reason: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        append_dispatch_event(
            &self._query,
            actor,
            "dispatch.reply_unusable",
            project_id,
            task_id,
            "reason",
            reason,
        )
    }

    fn dispatch_applied(
        &self,
        project: &str,
        key: &str,
    ) -> Result<
        Option<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        Ok(self
            ._query
            .global_state()
            .project_store(project)?
            .get("dispatch-applied", key)?
            .and_then(|r| r.fields.get("outcome").cloned()))
    }
    fn record_dispatch_applied(
        &self,
        project: &str,
        key: &str,
        outcome: &wefton_foundation::core_error::JsonValue,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self._query.global_state().project_store(project)?.insert(
            "dispatch-applied",
            &wefton_state_ports::store::InsertRecord {
                id: key.into(),
                fields: std::collections::BTreeMap::from([("outcome".into(), outcome.clone())]),
            },
        )?;
        Ok(())
    }
    fn dispatch_lines_refused(
        &self,
        project_id: &str,
        task_id: &str,
        actor: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        use wefton_foundation::core_error::JsonValue;
        let scope = JsonValue::Object(std::collections::BTreeMap::from([
            ("projectId".into(), JsonValue::String(project_id.into())),
            ("taskId".into(), JsonValue::String(task_id.into())),
        ]));
        let event = wefton_state_ports::audit::sanitize_audit_event(
            actor,
            "dispatch.lines_refused",
            &scope,
            &JsonValue::Null,
            &JsonValue::Null,
            &wefton_foundation::redact::held_value_registry(),
        )?;
        self._query
            .global_state()
            .audit()
            .append(&event, &mut |_| {})?;
        Ok(())
    }

    fn dispatch_skills_refused(
        &self,
        project_id: &str,
        task_id: &str,
        actor: &str,
        skills: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        append_dispatch_event(
            &self._query,
            actor,
            "dispatch.skills_refused",
            project_id,
            task_id,
            "skills",
            skills,
        )
    }

    fn dispatch_action(
        &self,
        task_id: &str,
        actor: &str,
        action: &wefton_feature_ports::messages::DispatchAction,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        use wefton_feature_ports::messages::DispatchAction;
        let tasks = self.task_owner(task_id)?;
        match action {
            DispatchAction::Assign {
                seat,
                tier,
                review,
                reviewer,
                skills,
            } => crate::task_lifecycle::dispatch_task(
                &tasks,
                task_id,
                actor,
                crate::task_lifecycle::DispatchPlan {
                    seat: seat.clone(),
                    tier: tier.clone(),
                    review: review.clone(),
                    reviewer: reviewer.clone(),
                    skills: skills.clone(),
                },
            ),
            DispatchAction::Return { reasons } => {
                crate::task_lifecycle::return_task(&tasks, task_id, actor, reasons)
            }
            DispatchAction::SeatsNeeded {
                seats,
                tier,
                proposals,
            } => {
                use wefton_feature_ports::sessions::SeatProposalOutcome;
                use wefton_foundation::core_error::JsonValue;
                let encoded = proposals
                    .iter()
                    .map(|p| {
                        let mut m = std::collections::BTreeMap::from([
                            ("role".to_string(), JsonValue::String(p.role.clone())),
                            ("name".to_string(), JsonValue::String(p.name.clone())),
                        ]);
                        match &p.outcome {
                            SeatProposalOutcome::Proposed {
                                runtime,
                                model,
                                effort,
                                reason,
                                command,
                                same_vendor_note,
                            } => {
                                m.insert("status".into(), JsonValue::String("proposed".into()));
                                m.insert("runtime".into(), JsonValue::String(runtime.clone()));
                                m.insert("model".into(), JsonValue::String(model.clone()));
                                m.insert(
                                    "effort".into(),
                                    effort.clone().map_or(JsonValue::Null, JsonValue::String),
                                );
                                m.insert("reason".into(), JsonValue::String(reason.clone()));
                                m.insert("command".into(), JsonValue::String(command.clone()));
                                if let Some(note) = same_vendor_note {
                                    m.insert(
                                        "sameVendorNote".into(),
                                        JsonValue::String(note.clone()),
                                    );
                                }
                            }
                            SeatProposalOutcome::Hold { reason, ends_at } => {
                                m.insert("status".into(), JsonValue::String("hold".into()));
                                m.insert("reason".into(), JsonValue::String(reason.clone()));
                                if let Some(ends) = ends_at {
                                    m.insert("endsAt".into(), JsonValue::String(ends.clone()));
                                }
                            }
                        }
                        JsonValue::Object(m)
                    })
                    .collect();
                crate::task_lifecycle::seats_needed_with_plan(
                    &tasks,
                    task_id,
                    actor,
                    seats.clone(),
                    tier.clone(),
                    encoded,
                )
            }
        }
        .map(adapt::task)
    }
    fn tasks(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_feature_ports::messages::TaskSummary>,
        wefton_foundation::core_error::WeftonError,
    > {
        crate::task_lifecycle::list_tasks(&self._tasks.scoped(_project_id)?, _project_id)
            .map(|tasks| tasks.into_iter().map(adapt::summary).collect())
    }
    fn queued_tasks(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_feature_ports::messages::TaskSummary>,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(adapt::unresolved("queued_tasks"))
    }
    fn eligibility(
        &self,
        _project_id: &str,
        _evaluated_bindings: &[String],
        _evaluation_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::EligibilitySnapshot,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(adapt::unresolved("eligibility"))
    }
    fn accept_notice(
        &self,
        _candidate: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate,
    ) -> Result<
        wefton_contracts::usage_outcome_records::UsageDeliveryReceipt,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(adapt::unresolved("accept_notice"))
    }
    fn receipt(
        &self,
        _key: &wefton_contracts::usage_outcome_records::UsageNoticeKey,
    ) -> Result<
        wefton_contracts::usage_outcome_records::UsageDeliveryReceipt,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(adapt::unresolved("receipt"))
    }
    fn escalate_wake(
        &self,
        _intent: &wefton_contracts::usage_outcome_records::WakeEscalationIntent,
    ) -> Result<
        wefton_contracts::usage_outcome_records::UsageDeliveryReceipt,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(adapt::unresolved("escalate_wake"))
    }
    fn settle(
        &self,
        _task_id: &str,
    ) -> Result<
        wefton_feature_ports::messages::SettlementResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(adapt::held("MessageRecovery::settle_message"))
    }
    fn result_candidates(
        &self,
        project: &str,
    ) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
        use wefton_state_ports::store::Bounded;
        let state = self._query.global_state();
        let store = state.project_store(project)?;
        match store.list_bounded("tasks", &crate::msg_send::pending_result, 4096, 100_000)? {
            Bounded::Complete(rows) => Ok(rows.into_iter().map(|row| row.id).collect()),
            Bounded::Exceeded { .. } => Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Unsupported,
                message: "report result scan limit".into(),
                details: Default::default(),
            }),
        }
    }

    fn give_report_result(
        &self,
        project: &str,
        task: &str,
        revision: u64,
        review: wefton_feature_ports::messages::ReportReview<'_>,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        crate::msg_send::give_report_result(&self._sender, project, task, revision, review)
    }

    fn send(
        &self,
        _input: &wefton_contracts::proto_envelope::EnvelopeInput,
    ) -> Result<
        wefton_contracts::proto_envelope::Envelope,
        wefton_foundation::core_error::WeftonError,
    > {
        if self.dispatch_work {
            crate::msg_send::send_actionable_envelope(&self._sender, _input, None)
        } else {
            crate::msg_send::send_envelope(&self._sender, _input)
        }
    }
    fn send_notice_envelope(
        &self,
        input: &wefton_contracts::proto_envelope::EnvelopeInput,
    ) -> Result<
        wefton_contracts::proto_envelope::Envelope,
        wefton_foundation::core_error::WeftonError,
    > {
        crate::msg_send::send_envelope_bound(&self._sender, input, None, true)
    }
    fn send_review_assignment(
        &self,
        input: &wefton_contracts::proto_envelope::EnvelopeInput,
        requester: &str,
    ) -> Result<
        wefton_contracts::proto_envelope::Envelope,
        wefton_foundation::core_error::WeftonError,
    > {
        if self.dispatch_work {
            crate::msg_send::send_actionable_envelope(&self._sender, input, Some(requester))
        } else {
            self.send(input)
        }
    }
    fn get_task(
        &self,
        _task_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        let query = self.task_query(_task_id)?;
        let mut view = adapt::view(crate::msg_query::task_view(&query, _task_id)?);
        let project = crate::project_scope::project_of(
            self._query.global_state().as_ref(),
            "tasks",
            _task_id,
        )?;
        if let (wefton_foundation::core_error::JsonValue::Object(fields), Some(task)) = (
            &mut view,
            self._query
                .global_state()
                .project_store(&project)?
                .get("tasks", _task_id)?,
        ) {
            let policy = crate::task_lifecycle::project_check_policy(&self._tasks, &project)?;
            if let Some(hold) =
                wefton_feature_ports::required_checks::hold(&policy, &task.fields, &project)
            {
                fields.insert(
                    "requiredCheckHold".into(),
                    wefton_foundation::core_error::JsonValue::String(hold.message()),
                );
            }
            use wefton_feature_ports::review_freshness as freshness;
            for key in [
                wefton_feature_ports::required_checks::WAIVER,
                freshness::REPAIR_PENDING,
                freshness::REPAIR_LEADER,
                freshness::REPAIR_RECHECK,
                freshness::REPAIR_CORRECTION,
                freshness::REPAIR_CORRECTION_REVIEWER,
                "dispatchedBy",
                "partialReport",
                "checkRecoveryError",
                "reviewSeatWait",
                "returnedBy",
                "reviewPlan",
                "answerNoChange",
                "answerOwnerEpoch",
                "tier",
                "tip",
                "ownerEpoch",
                "assignedBase",
                "reportDeliveries",
                "tierSeatClass",
                "tierFailCount",
                "tierLastWorker",
                "tierStepUpCount",
                "redesignRequired",
                "tierReturnedToLeader",
                "instructionFileChanges",
                "instructionFileCheckReason",
                "budgetModelCallsSpent",
                "budgetTokensSpent",
                "budgetMaxModelCalls",
                "budgetMaxTokens",
                "budgetExhausted",
            ] {
                if let Some(value) = task.fields.get(key) {
                    fields.insert(key.into(), value.clone());
                }
            }
            if freshness::repair_followup(&task.fields) {
                for key in ["reviewerAgentId", "reviewRequestMessageId"] {
                    if let Some(value) = task.fields.get(key) {
                        fields.insert(key.into(), value.clone());
                    }
                }
            }
            // An explicit review can have a verdict without an automatic plan.
            // An empty review list is the ordinary task view.
            if task.fields.contains_key("reviewPlan")
                || matches!(task.fields.get("reviews"), Some(wefton_foundation::core_error::JsonValue::Array(reviews)) if !reviews.is_empty())
            {
                for key in [
                    "reworkRound",
                    "reviewerAgentId",
                    "reviewRequestMessageId",
                    "reviewParts",
                    "reviewPartsRevision",
                    "reviewPartsOid",
                    "reviewPartsSuperseded",
                    "reviewPartsFiles",
                    "reviewPartVerdicts",
                    "reviews",
                ] {
                    if let Some(value) = task.fields.get(key) {
                        fields.insert(key.into(), value.clone());
                    }
                }
            }
        }
        Ok(view)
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
        let mut request = adapt::create_request(
            _project_id,
            _actor,
            _description,
            _acceptance_criteria,
            _dependencies,
            _assignee_agent_id,
        );
        request.mod_snapshot = Some(crate::task_lifecycle::project_mod_snapshot(
            self._query.global_state().store(),
            _project_id,
        )?);
        crate::task_lifecycle::create_task(&self._tasks.scoped(_project_id)?, &request)
            .map(adapt::task)
    }
    fn hand_task_to_seat(
        &self,
        _project_id: &str,
        _task_id: &str,
        _seat: &str,
        _marker: &wefton_feature_ports::messages::SwapMarker,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        let tasks = self.task_owner(_task_id)?;
        crate::task_lifecycle::hand_to_seat(&tasks, _project_id, _task_id, _seat, _marker)
    }
    fn delegate_task(
        &self,
        _task_id: &str,
        _actor: &str,
        _agent_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        let tasks = self.task_owner(_task_id)?;
        crate::task_lifecycle::delegate_task(&tasks, _task_id, _actor, _agent_id, None)
            .map(adapt::task)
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
    ) -> Result<
        wefton_feature_ports::messages::SeatCommitState,
        wefton_foundation::core_error::WeftonError,
    > {
        crate::task_lifecycle::seat_commit_state(&self.task_owner(task_id)?, task_id)
    }
    fn own_new_commit(
        &self,
        task_id: &str,
    ) -> Result<Option<String>, wefton_foundation::core_error::WeftonError> {
        crate::task_lifecycle::own_new_commit(&self.task_owner(task_id)?, task_id)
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
        let tasks = self.task_owner(_task_id)?;
        let reported = crate::task_lifecycle::report_task_at_epoch(
            &tasks,
            _task_id,
            &adapt::report_request(_actor, _artifacts, _checks, _summary),
            epoch,
        )?;
        if let Some(checks) = &self.report_checks
            && reported.state == wefton_contracts::proto_vocab::TaskState::Reported
        {
            checks(&reported.project_id, &reported.id, reported.report_revision)?;
            return crate::task_lifecycle::get_task(&tasks, _task_id).map(adapt::task);
        }
        Ok(adapt::task(reported))
    }
    #[allow(clippy::too_many_arguments)]
    fn file_task_report_with_label(
        &self,
        _task_id: &str,
        _actor: &str,
        _artifacts: &[wefton_foundation::core_error::JsonValue],
        _checks: &[wefton_foundation::core_error::JsonValue],
        _summary: Option<&str>,
        epoch: u64,
        written_label: Option<&str>,
        commit: Option<wefton_feature_ports::messages::WorkerReportCommit<'_>>,
        source: Option<wefton_feature_ports::launch_judge::ReportRun<'_>>,
    ) -> Result<wefton_feature_ports::FilingOutcome, wefton_foundation::core_error::WeftonError>
    {
        let tasks = self.task_owner(_task_id)?;
        let mut request = adapt::report_request(_actor, _artifacts, _checks, _summary);
        request.written_label = written_label.map(str::to_string);
        let outcome = crate::task_lifecycle::report_task_at_epoch_checked(
            &tasks, _task_id, &request, epoch, commit, source,
        )?;
        match outcome {
            wefton_feature_ports::FilingOutcome::Filed(reported) => {
                let final_task = if let Some(checks) = &self.report_checks
                    && reported.state == wefton_contracts::proto_vocab::TaskState::Reported
                {
                    checks(&reported.project_id, &reported.id, reported.report_revision)?;
                    crate::task_lifecycle::get_task(&tasks, _task_id)?
                } else {
                    reported
                };
                Ok(wefton_feature_ports::FilingOutcome::Filed(adapt::task(
                    final_task,
                )))
            }
            refused => Ok(refused.map(adapt::task)),
        }
    }
    fn cancel_task(
        &self,
        _task_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        let tasks = self.task_owner(_task_id)?;
        let state = self._query.global_state();
        let project = crate::project_scope::project_of(state.as_ref(), "tasks", _task_id)?;
        let store = state.project_store(&project)?;
        let has_plan = store
            .get("tasks", _task_id)?
            .is_some_and(|task| task.fields.contains_key("reviewPlan"));
        let _lock = if has_plan {
            Some(store.acquire_file_lock(
                std::path::Path::new("locks/dispatch-replies.lock"),
                &wefton_state_ports::store::default_lock_options(),
            )?)
        } else {
            None
        };
        crate::task_lifecycle::cancel_task(&tasks, _task_id, _actor).map(adapt::task)
    }
    fn list_tasks(
        &self,
        _project_id: &str,
    ) -> Result<
        Vec<wefton_foundation::core_error::JsonValue>,
        wefton_foundation::core_error::WeftonError,
    > {
        crate::msg_query::task_views(&self._query.scoped(_project_id)?, _project_id)
            .map(|v| v.into_iter().map(adapt::view).collect())
    }
    fn inbox(
        &self,
        _agent_id: &str,
        _cursor: u64,
        _limit: u32,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        let query = self.agent_query(_agent_id)?;
        crate::msg_query::inbox(&query, _agent_id, _cursor, _limit).map(adapt::inbox)
    }
    fn queue(
        &self,
        _agent_id: &str,
        _actor: &str,
        _cursor: u64,
        _limit: u32,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        let query = self.agent_query(_agent_id)?;
        crate::msg_query::queue(&query, _agent_id, _actor, _cursor, _limit).map(adapt::queue)
    }
    fn advance_delivery(
        &self,
        _message_id: &str,
        _actor: &str,
        _to: wefton_contracts::proto_vocab::DeliveryState,
        _outcome: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        let settlement = self.message_settlement(_message_id)?;
        let record = crate::tasks_messages::recovery_settlement::advance_delivery(
            &settlement,
            _message_id,
            _actor,
            _to,
            _outcome,
        )?;
        Ok(adapt::delivery_record(record))
    }
    fn route_for_run(
        &self,
        message_id: &str,
        actor: &str,
        run: &wefton_feature_ports::messages::RouteRun<'_>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        let settlement = self.message_settlement(message_id)?;
        let record = crate::tasks_messages::recovery_settlement::route_for_run(
            &settlement,
            message_id,
            actor,
            run,
        )?;
        Ok(adapt::delivery_record(record))
    }
    fn release_route(
        &self,
        message_id: &str,
        actor: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        // A released route is QUEUED again; the store reports the
        // commit behind the store port.
        let project = crate::project_scope::project_of(
            self._query.global_state().as_ref(),
            "messages",
            message_id,
        )?;
        let settlement = self._settlement.scoped(&project)?;
        crate::tasks_messages::recovery_settlement::release_route(&settlement, message_id, actor)?;
        Ok(())
    }
    fn withdraw_message(
        &self,
        message_id: &str,
        actor: &str,
        reason: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        let settlement = self.message_settlement(message_id)?;
        crate::tasks_messages::recovery_settlement::withdraw_message(
            &settlement,
            message_id,
            actor,
            reason,
        )
        .map(adapt::delivery_record)
    }
    fn retry_message(
        &self,
        message_id: &str,
        actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        let settlement = self.message_settlement(message_id)?;
        let record = crate::tasks_messages::recovery_settlement::retry_message(
            &settlement,
            message_id,
            actor,
        )?;
        Ok(adapt::delivery_record(record))
    }
    fn settle_uncertain_message(
        &self,
        message_id: &str,
        actor: &str,
        outcome: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        let settlement = self.message_settlement(message_id)?;
        let record = crate::tasks_messages::recovery_settlement::settle_uncertain_message(
            &settlement,
            message_id,
            actor,
            outcome,
        )?;
        Ok(adapt::delivery_record(record))
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        self._agents.say_agent(_request)
    }
    fn wait_for_events(
        &self,
        _request: &wefton_feature_ports::messages::WaitRequest,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        let kind = adapt::parse_wait_kind(&_request.for_kinds)?;
        let result = crate::wait_events::wait_for_events(
            &self._waiter,
            &crate::wait_events::WaitRequest {
                project_id: _request.project_id.clone(),
                actor_ref: _request.actor_ref.clone(),
                agent: _request.agent.clone(),
                for_kinds: kind,
                since: _request.since.clone(),
                timeout_ms: _request.timeout_ms,
                poll_ms: _request.poll_ms,
            },
        )?;
        Ok(crate::wait_events::wait_json(&result))
    }
}

pub(crate) fn bind_ask_dispatch(
    state: &dyn wefton_state_ports::store::StatePorts,
    request: &crate::msg_send::SendRequest,
    message_id: &str,
    expected: &wefton_contracts::stall_zero::DispatchV1,
) -> Result<wefton_contracts::stall_zero::DispatchV1, wefton_foundation::core_error::WeftonError> {
    use wefton_contracts::stall_zero::{DispatchOrigin, DispatchSelector, ResolvedDispatchV1};
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    use wefton_state_ports::stall_zero::DispatchLedger;
    let dispatch_binding_conflict = || WeftonError {
        code: ErrorCode::Conflict,
        message: "dispatch and ask run binding mismatch".into(),
        details: Default::default(),
    };
    let project = &request.project_id;
    if request.idempotency_key != expected.dispatch_id {
        return Err(dispatch_binding_conflict());
    }
    let store = state.project_store(project)?;
    let ledger = DispatchLedger::new(store, project);
    let binding = ledger
        .lookup(
            &request.actor,
            &DispatchSelector::RequestId(expected.request_id.clone()),
        )?
        .ok_or_else(dispatch_binding_conflict)?;
    if binding.dispatch_id != expected.dispatch_id
        || binding.generation != expected.generation
        || !matches!(
            binding.origin,
            DispatchOrigin::Ask
                | DispatchOrigin::AskRun
                | DispatchOrigin::SpawnTask
                | DispatchOrigin::AfterSettlement
        )
    {
        return Err(dispatch_binding_conflict());
    }
    let run = store
        .get("runs", &binding.dispatch_id)?
        .ok_or_else(dispatch_binding_conflict)?;
    let field = |key| match run.fields.get(key) {
        Some(JsonValue::String(value)) => value.as_str(),
        _ => "",
    };
    if field("projectId") != project
        || field("agentId") != request.to
        || field("actor") != request.actor
        || field("requestId") != expected.request_id
        || field("requestMessageId") != message_id
    {
        return Err(dispatch_binding_conflict());
    }
    let run_id = field("runId");
    if run_id.is_empty() || binding.run_id.as_deref().is_some_and(|id| id != run_id) {
        return Err(dispatch_binding_conflict());
    }
    let optional = |key| match run.fields.get(key) {
        Some(JsonValue::String(value)) if !value.is_empty() => Some(value.clone()),
        _ => None,
    };
    if optional("taskId") != request.task_id {
        return Err(dispatch_binding_conflict());
    }
    Ok(ledger
        .bind_resolved(
            &binding.dispatch_id,
            binding.generation,
            ResolvedDispatchV1 {
                agent_id: request.to.clone(),
                task_id: request.task_id.clone(),
                model: optional("model"),
                effort: optional("effort"),
                write: run.fields.get("write") == Some(&JsonValue::Bool(true)),
            },
            run_id,
        )?
        .dispatch)
}

pub(crate) fn ask_queue_change(
    store: &dyn wefton_state_ports::store::StorePort,
    dispatch: &wefton_contracts::stall_zero::DispatchV1,
    message_id: &str,
    recipient: &str,
) -> Result<
    Option<(
        wefton_state_ports::store::AuditedChange,
        wefton_state_ports::store::AuditObligation,
    )>,
    wefton_foundation::core_error::WeftonError,
> {
    use wefton_contracts::stall_zero::DispatchOrigin;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    use wefton_state_ports::store::{AuditObligation, AuditedChange};
    if !matches!(
        dispatch.origin,
        DispatchOrigin::Ask
            | DispatchOrigin::AskRun
            | DispatchOrigin::SpawnTask
            | DispatchOrigin::AfterSettlement
    ) {
        return Ok(None);
    }
    let text = |value: &str| JsonValue::String(value.into());
    let id = &dispatch.dispatch_id;
    let mismatch = || WeftonError {
        code: ErrorCode::Conflict,
        message: "ask enqueue run changed before commit".into(),
        details: Default::default(),
    };
    let mut run = store.get("runs", id)?.ok_or_else(mismatch)?;
    if run.fields.get("runId") != dispatch.run_id.as_ref().map(|id| text(id)).as_ref()
        || run.fields.get("status") != Some(&text("reserved"))
        || run.fields.get("requestMessageId") != Some(&text(message_id))
        || run.fields.get("actor") != Some(&text(&dispatch.requester))
        || run.fields.get("agentId") != Some(&text(recipient))
    {
        return Err(mismatch());
    }
    run.fields.insert("step".into(), text("queued"));
    run.fields.insert("status".into(), text("queued"));
    let unique = format!("stall-zero:run.queue:{}", dispatch.dispatch_id);
    let key = format!(
        "audit.obligation/{}",
        unique
            .bytes()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );
    let event = wefton_state_ports::audit::sanitize_audit_event(
        &dispatch.requester,
        "run.queue",
        &text(&format!("run:{id}")),
        &text(&dispatch.project),
        &JsonValue::Object(
            [
                ("outboxKey".into(), text(&key)),
                ("requestId".into(), text(&dispatch.request_id)),
                ("agentId".into(), text(recipient)),
                ("step".into(), text("queued")),
            ]
            .into(),
        ),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    Ok(Some((
        AuditedChange::Replace {
            collection: "runs".into(),
            record: run,
        },
        AuditObligation {
            key,
            after_seq: 0,
            event,
        },
    )))
}
