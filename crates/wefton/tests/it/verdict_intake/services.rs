use super::*;
pub(crate) struct Agents {
    pub(super) locks: wefton_agents::agent_lock::AgentLocks,
    pub(super) state: Option<Arc<dyn StatePorts>>,
    pub(crate) work: std::sync::Mutex<String>,
}

pub(crate) fn unsupported() -> WeftonError {
    failure(ErrorCode::Unsupported, "unused fixture operation")
}

macro_rules! agent_stubs {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => { $(fn $name(&self, $($arg:$ty),*) -> $ret { let _ = ($($arg,)*); Err(unsupported()) })* };
}

impl ag::AgentService for Agents {
    fn queue_review_request(
        &self,
        project: &str,
        task: &str,
        reviewer: &str,
        message: &str,
        actor: &str,
    ) -> Result<String, WeftonError> {
        let state = self.state.as_deref().ok_or_else(unsupported)?;
        wefton_agents::agent_dispatch::queue_review_run(
            state, project, task, reviewer, message, actor,
        )
        .map(|r| r.run_id)
    }
    fn current_leader(&self, project_id: &str) -> Result<Option<String>, WeftonError> {
        if project_id != PROJECT {
            return Ok(None);
        }
        if let Some(state) = &self.state
            && let Ok(store) = state.project_store(project_id)
            && let Ok(rows) = store.list("agents", &|_| true)
            && rows.iter().any(|row| {
                row.id == LEADER
                    && row.fields.get("role") == Some(&text("leader"))
                    && row.fields.get("status") != Some(&text("RETIRED"))
            })
        {
            return Ok(Some(LEADER.into()));
        }
        Ok(Some(LEADER.into()))
    }
    fn list_agent_rows(
        &self,
        project_id: &str,
        status: Option<&str>,
        role: Option<&str>,
        _all: bool,
    ) -> Result<Vec<JsonValue>, WeftonError> {
        let Some(state) = &self.state else {
            return Err(unsupported());
        };
        let store = state.project_store(project_id)?;
        let rows = store.list("agents", &|_| true)?;
        let mut out = Vec::new();
        for row in rows {
            if row.fields.get("projectId") != Some(&text(project_id)) {
                continue;
            }
            if let Some(status) = status
                && row.fields.get("status") != Some(&text(status))
            {
                continue;
            }
            if let Some(role) = role
                && row.fields.get("role") != Some(&text(role))
            {
                continue;
            }
            let mut fields = row.fields.clone();
            fields.insert("id".into(), text(&row.id));
            out.push(JsonValue::Object(fields));
        }
        Ok(out)
    }
    agent_stubs! {
        fn admitted_work(project_id: &str) -> Result<Vec<ag::AdmittedWorkSummary>, WeftonError>;
        fn bindings(project_id: &str) -> Result<Vec<ucr::UsageBinding>, WeftonError>;
        fn capabilities(runtime_id: &str) -> Result<Vec<ucr::RuntimeCapabilityRecord>, WeftonError>;
        fn spawn_agent(_request: &ag::SpawnRequest) -> Result<JsonValue, WeftonError>;
        fn retire_agent(_request: &ag::RetireRequest) -> Result<Vec<JsonValue>, WeftonError>;
        fn get_agent_refs(_agent_id: &str) -> Result<Vec<JsonValue>, WeftonError>;
        fn inspect_agent(_agent_id: &str, _limit: u32) -> Result<JsonValue, WeftonError>;
        fn leader_status(_project_id: &str) -> Result<JsonValue, WeftonError>;
        fn transfer_leadership(_project_id: &str, _actor: &str, _target_agent_id: &str, _expected_epoch: u64) -> Result<JsonValue, WeftonError>;
        fn insights_for(_project_id: &str, _actor: &str, _since: Option<&str>, _group_by: &[String], _min_sample: u64) -> Result<JsonValue, WeftonError>;
        fn say_agent(_request: &me::SayRequest) -> Result<JsonValue, WeftonError>;
        fn ask_agent(_request: &wefton_feature_ports::sessions::AskRequest) -> Result<JsonValue, WeftonError>;
        fn begin_ask(_request: &wefton_feature_ports::sessions::AskRequest) -> Result<JsonValue, WeftonError>;
        fn wait_run(_run_id: &str, _timeout: std::time::Duration) -> Result<JsonValue, WeftonError>;
        fn agent_runs(_agent: Option<&str>, _project_id: Option<&str>, _finalize: Option<&str>, _actor: Option<&str>, _force: bool, _reason: Option<&str>) -> Result<Vec<JsonValue>, WeftonError>;
        fn request_status(_project_id: &str, _request_message_id: &str) -> Result<JsonValue, WeftonError>;
        fn runner_status(_project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError>;
        fn active_worktree_count(project_id: &str) -> Result<usize, WeftonError>;
    }
    fn roster(&self, project_id: &str) -> Result<Vec<ag::AgentRosterEntry>, WeftonError> {
        let _ = project_id;
        Ok([REVIEWER, WORKER, LEADER]
            .into_iter()
            .map(|id| ucr::UsageBinding {
                project_id: PROJECT.into(),
                runtime_or_route_id: RUNTIME.into(),
                opaque_source_binding: id.into(),
                pool_model_associations: Vec::new(),
                selected_at: UNIX_EPOCH,
                assigned_at: None,
                statuses: BTreeMap::new(),
                agent_id: Some(id.into()),
                current_turn: None,
                latest_admitted_turn_start: None,
                configured: true,
            })
            .collect())
    }
    fn wait_agent_lock(
        &self,
        _request: &ag::AgentLockRequest,
        _wait: std::time::Duration,
    ) -> Result<Box<dyn ag::AgentLockHandle>, WeftonError> {
        wefton_agents::agent_lock::wait_agent_lock(&self.locks, _request, _wait)
    }
    fn get_agent(&self, id: &str) -> Result<JsonValue, WeftonError> {
        if let Some(state) = &self.state
            && let Ok(store) = state.project_store(PROJECT)
            && let Ok(Some(row)) = store.get("agents", id)
        {
            let mut fields = row.fields.clone();
            fields.insert("id".into(), text(&row.id));
            fields
                .entry("status".into())
                .or_insert_with(|| text("IDLE"));
            fields
                .entry("projectId".into())
                .or_insert_with(|| text(PROJECT));
            fields
                .entry("runtimePluginId".into())
                .or_insert_with(|| text(RUNTIME));
            fields
                .entry("name".into())
                .or_insert_with(|| text("fixture-name"));
            fields
                .entry("worktree".into())
                .or_insert_with(|| text(&self.work.lock().unwrap()));
            if !fields.contains_key("role") {
                let role = match id {
                    REVIEWER => "reviewer",
                    LEADER => "leader",
                    _ => "worker",
                };
                fields.insert("role".into(), text(role));
            }
            return Ok(JsonValue::Object(fields));
        }
        Ok(JsonValue::Object(
            [
                ("id".into(), text(id)),
                ("status".into(), text("IDLE")),
                ("projectId".into(), text(PROJECT)),
                ("runtimePluginId".into(), text(RUNTIME)),
                (
                    "role".into(),
                    text(match id {
                        REVIEWER => "reviewer",
                        LEADER => "leader",
                        _ => "worker",
                    }),
                ),
                ("name".into(), text("fixture-name")),
                ("worktree".into(), text(&self.work.lock().unwrap())),
            ]
            .into(),
        ))
    }
    fn resolve_agent_id(
        &self,
        reference: &str,
        _project: Option<&str>,
    ) -> Result<String, WeftonError> {
        if let Some(state) = &self.state
            && let Ok(store) = state.project_store(PROJECT)
            && let Ok(Some(_)) = store.get("agents", reference)
        {
            return Ok(reference.into());
        }
        match reference {
            REVIEWER | WORKER | LEADER => Ok(reference.into()),
            _ => Err(failure(ErrorCode::NotFound, "seat missing")),
        }
    }
}

pub(crate) fn message_type_text(
    message_type: &wefton_contracts::proto_vocab::MessageType,
) -> &'static str {
    use wefton_contracts::proto_vocab::MessageType as T;
    match message_type {
        T::Info => "INFO",
        T::Question => "QUESTION",
        T::Answer => "ANSWER",
        T::TaskAssign => "TASK_ASSIGN",
        T::TaskResult => "TASK_RESULT",
        T::ReviewRequest => "REVIEW_REQUEST",
        T::ReviewResult => "REVIEW_RESULT",
        T::Blocker => "BLOCKER",
        T::ApprovalRequest => "APPROVAL_REQUEST",
        T::Cancel => "CANCEL",
        T::Heartbeat => "HEARTBEAT",
        T::Handoff => "HANDOFF",
    }
}

pub(crate) struct Messages {
    pub(super) state: Arc<dyn StatePorts>,
    pub(super) locks: std::path::PathBuf,
    pub(crate) sent: Mutex<Vec<pe::EnvelopeInput>>,
    pub(crate) fail_early_evidence: std::sync::atomic::AtomicBool,
    pub(super) delivery: Option<Arc<dyn me::MessageService>>,
}

impl Messages {
    fn envelope(&self, input: &pe::EnvelopeInput, message_id: &str) -> pe::Envelope {
        pe::Envelope {
            schema_version: "1.0".into(),
            message_id: message_id.into(),
            project_id: input.project_id.clone(),
            from: input.from.clone(),
            to: input.to.clone(),
            message_type: input.message_type.clone(),
            body: input.body.clone(),
            idempotency_key: input.idempotency_key.clone(),
            task_id: input.task_id.clone(),
            thread_id: input.thread_id.clone(),
            correlation_id: input.correlation_id.clone(),
            priority: input
                .priority
                .clone()
                .unwrap_or(wefton_contracts::proto_vocab::MessagePriority::Normal),
            response_required: input.response_required.unwrap_or(false),
            context_policy: input.context_policy.clone(),
        }
    }
}

macro_rules! message_stubs {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => { $(fn $name(&self, $($arg:$ty),*) -> $ret { let _ = ($($arg,)*); Err(unsupported()) })* };
}

impl me::MessageService for Messages {
    message_stubs! {
        fn tasks(project_id: &str) -> Result<Vec<me::TaskSummary>, WeftonError>;
        fn queued_tasks(project_id: &str) -> Result<Vec<me::TaskSummary>, WeftonError>;
        fn eligibility(project_id: &str, evaluated_bindings: &[String], evaluation_id: &str) -> Result<ucr::EligibilitySnapshot, WeftonError>;
        fn accept_notice(candidate: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError>;
        fn receipt(key: &wefton_contracts::usage_outcome_records::UsageNoticeKey) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError>;
        fn escalate_wake(intent: &wefton_contracts::usage_outcome_records::WakeEscalationIntent) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError>;
        fn settle(task_id: &str) -> Result<me::SettlementResult, WeftonError>;
        fn create_task(_project_id: &str, _actor: &str, _description: &str, _acceptance_criteria: &[String], _dependencies: &[String], _assignee_agent_id: Option<&str>) -> Result<JsonValue, WeftonError>;
        fn delegate_task(_task_id: &str, _actor: &str, _agent_id: &str) -> Result<JsonValue, WeftonError>;
        fn report_task(_task_id: &str, _actor: &str, _artifacts: &[JsonValue], _checks: &[JsonValue], _summary: Option<&str>) -> Result<JsonValue, WeftonError>;
        fn cancel_task(_task_id: &str, _actor: &str) -> Result<JsonValue, WeftonError>;
        fn list_tasks(_project_id: &str) -> Result<Vec<JsonValue>, WeftonError>;
        fn inbox(_agent_id: &str, _cursor: u64, _limit: u32) -> Result<JsonValue, WeftonError>;
        fn withdraw_message(_message_id: &str, _actor: &str, _reason: &str) -> Result<JsonValue, WeftonError>;
        fn say_agent(_request: &me::SayRequest) -> Result<JsonValue, WeftonError>;
        fn wait_for_events(_request: &me::WaitRequest) -> Result<JsonValue, WeftonError>;
    }
    fn lock_dispatch_replies(&self, _project: &str) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        self.state.store().acquire_file_lock(
            &self.locks.join("dispatch.lock"),
            &wefton_state_ports::store::default_lock_options(),
        )
    }
    fn auto_review_failed(
        &self,
        _project: &str,
        _task: &str,
        _actor: &str,
        _reason: &str,
    ) -> Result<(), WeftonError> {
        Ok(())
    }
    fn get_task(&self, id: &str) -> Result<JsonValue, WeftonError> {
        let row = self
            .state
            .project_store(PROJECT)?
            .get("tasks", id)?
            .ok_or_else(unsupported)?;
        Ok(JsonValue::Object(row.fields))
    }
    fn queue(
        &self,
        agent: &str,
        _actor: &str,
        _cursor: u64,
        _limit: u32,
    ) -> Result<JsonValue, WeftonError> {
        let store = self.state.project_store(PROJECT)?;
        let kind = if agent == WORKER {
            "rework_request"
        } else {
            "verdict_correction"
        };
        let correction = store.list("messages", &|row| row.fields.get("to") == Some(&text(agent)) && matches!(row.fields.get("body"), Some(JsonValue::Object(body)) if body.get("kind") == Some(&text(kind))))?.into_iter().next();
        let request = if let Some(correction) = correction {
            correction.id.clone()
        } else {
            let mut mine: Vec<_> = store.list("messages", &|row| {
                row.fields.get("to") == Some(&text(agent))
                    && row.fields.get("delivery_state") == Some(&text("QUEUED"))
                    && matches!(row.fields.get("body"), Some(JsonValue::Object(body)) if body.get("kind") == Some(&text("review_request")))
            })?.into_iter().map(|row| row.id).collect();
            mine.sort();
            mine.into_iter().next().unwrap_or_else(|| REQ.into())
        };
        let request = request.as_str();
        Ok(JsonValue::Object(
            [
                (
                    "items".into(),
                    JsonValue::Array(vec![JsonValue::Object(
                        [
                            ("id".into(), text(request)),
                            ("status".into(), text("QUEUED")),
                            ("consuming".into(), JsonValue::Bool(false)),
                        ]
                        .into(),
                    )]),
                ),
                ("nextCursor".into(), noun(1)),
            ]
            .into(),
        ))
    }
    fn advance_delivery(
        &self,
        _message: &str,
        _actor: &str,
        _state: wefton_contracts::proto_vocab::DeliveryState,
        _note: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        match &self.delivery {
            Some(service) => service.advance_delivery(_message, _actor, _state, _note),
            None => Ok(JsonValue::Null),
        }
    }
    fn route_for_run(
        &self,
        message: &str,
        actor: &str,
        run: &wefton_feature_ports::messages::RouteRun<'_>,
    ) -> Result<JsonValue, WeftonError> {
        match &self.delivery {
            Some(service) => service.route_for_run(message, actor, run),
            None => Ok(JsonValue::Null),
        }
    }
    fn release_route(&self, message: &str, actor: &str) -> Result<(), WeftonError> {
        match &self.delivery {
            Some(service) => service.release_route(message, actor),
            None => Err(unsupported()),
        }
    }
    fn give_report_result(
        &self,
        project: &str,
        task: &str,
        revision: u64,
        review: wefton_feature_ports::messages::ReportReview<'_>,
    ) -> Result<bool, WeftonError> {
        let line = match review {
            wefton_feature_ports::messages::ReportReview::Passed { line, .. } => line.to_owned(),
            wefton_feature_ports::messages::ReportReview::Skipped { reason, .. } => {
                reason.delivery_line()
            }
            wefton_feature_ports::messages::ReportReview::AnswerNoChange => {
                "answer, no change".to_owned()
            }
        };
        let key = format!("auto-review:{task}:{revision}:delivery");
        self.send(&pe::EnvelopeInput {
            project_id: project.into(),
            from: "system:wefton".into(),
            to: LEADER.into(),
            message_type: wefton_contracts::proto_vocab::MessageType::Info,
            body: [("text".into(), text(&format!("Review: {line}")))].into(),
            idempotency_key: key.clone(),
            task_id: Some(task.into()),
            thread_id: None,
            correlation_id: None,
            priority: None,
            response_required: None,
            message_id: Some(key),
            context_policy: None,
        })?;
        self.state
            .project_store(project)?
            .update("tasks", task, None, &mut |row| {
                let receipts = row
                    .fields
                    .entry("reportDeliveries".into())
                    .or_insert_with(|| JsonValue::Object(Default::default()));
                if let JsonValue::Object(history) = receipts {
                    history.insert(
                        revision.to_string(),
                        JsonValue::Object(
                            [
                                ("leaderSeat".into(), text(LEADER)),
                                ("at".into(), text("2026-01-01T00:00:00Z")),
                            ]
                            .into(),
                        ),
                    );
                }
                Ok(None)
            })?;
        Ok(true)
    }
    fn send_notice_envelope(&self, input: &pe::EnvelopeInput) -> Result<pe::Envelope, WeftonError> {
        let project = self.state.project_store(PROJECT)?;
        if !project
            .find_by_fields(
                "messages-archive",
                &[("idempotency_key", &input.idempotency_key)],
            )?
            .is_empty()
        {
            return Err(WeftonError {
                code: ErrorCode::Conflict,
                message: "idempotency key reused with different content".into(),
                details: BTreeMap::from([("reason".into(), text(pe::IDEMPOTENCY_KEY_REUSED))]),
            });
        }
        self.send(input)
    }
    fn send(&self, input: &pe::EnvelopeInput) -> Result<pe::Envelope, WeftonError> {
        if input.idempotency_key.starts_with("early-answer:")
            && self
                .fail_early_evidence
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(failure(ErrorCode::IoError, "evidence_inbox_unavailable"));
        }
        let project = self.state.project_store(PROJECT)?;
        if let Some(row) = project
            .list("messages", &|row| {
                row.fields.get("idempotency_key") == Some(&text(&input.idempotency_key))
            })?
            .into_iter()
            .next()
        {
            return Ok(self.envelope(input, &row.id));
        }
        let message_id = input
            .message_id
            .clone()
            .unwrap_or_else(|| format!("msg:{}", input.idempotency_key));
        if project.get("messages", &message_id)?.is_some() {
            return Ok(self.envelope(input, &message_id));
        }
        let mut fields = BTreeMap::from([
            ("project_id".into(), text(&input.project_id)),
            ("message_id".into(), text(&message_id)),
            ("from".into(), text(&input.from)),
            ("to".into(), text(&input.to)),
            ("type".into(), text(message_type_text(&input.message_type))),
            ("body".into(), JsonValue::Object(input.body.clone())),
            ("idempotency_key".into(), text(&input.idempotency_key)),
            (
                "correlation_id".into(),
                input
                    .correlation_id
                    .clone()
                    .map(|id| text(&id))
                    .unwrap_or(JsonValue::Null),
            ),
            (
                "response_required".into(),
                JsonValue::Bool(input.response_required.unwrap_or(false)),
            ),
            ("delivery_state".into(), text("QUEUED")),
        ]);
        if let Some(task) = &input.task_id {
            fields.insert("task_id".into(), text(task));
        }
        project.insert(
            "messages",
            &InsertRecord {
                id: message_id.clone(),
                fields,
            },
        )?;
        self.sent.lock().unwrap().push(input.clone());
        Ok(self.envelope(input, &message_id))
    }
}

pub(crate) struct Projects {
    pub(super) limits: Arc<Mutex<JsonValue>>,
}

macro_rules! project_stubs {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => { $(fn $name(&self, $($arg:$ty),*) -> $ret { let _ = ($($arg,)*); Err(unsupported()) })* };
}

impl wefton_feature_ports::projects::ProjectService for Projects {
    project_stubs! {
        fn worktrees(project_id: &str) -> Result<Vec<wefton_feature_ports::projects::WorktreeRecord>, WeftonError>;
        fn select_environment(project_id: &str) -> Result<wefton_feature_ports::projects::EnvironmentSelection, WeftonError>;
        fn set_sandbox(request: &wefton_feature_ports::projects::SandboxSetRequest, mutate: Option<&mut wefton_feature_ports::projects::SandboxMutation>) -> Result<wefton_feature_ports::projects::ProjectSandbox, WeftonError>;
        fn active_worktree_count(project_id: &str) -> Result<usize, WeftonError>;
        fn open_project(name: &str, repo: Option<&str>, policy: Option<JsonValue>, actor: &str) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError>;
        fn get_project(project_id: &str) -> Result<wefton_feature_ports::projects::ProjectRecord, WeftonError>;
    }
    fn projects(&self) -> Result<Vec<wefton_feature_ports::projects::ProjectRecord>, WeftonError> {
        Ok(vec![wefton_feature_ports::projects::ProjectRecord {
            id: PROJECT.into(),
            name: "project".into(),
            repo: None,
            policy: JsonValue::Null,
            created_at: UNIX_EPOCH,
        }])
    }
    fn effective_project_limits(&self, _project: &str) -> Result<JsonValue, WeftonError> {
        Ok(self.limits.lock().unwrap().clone())
    }
}

pub(crate) struct Plugins;

impl wefton_feature_ports::plugins::PluginService for Plugins {
    fn manifest_inventory(
        &self,
    ) -> Result<Vec<wefton_feature_ports::plugins::ManifestEntry>, WeftonError> {
        Ok(vec![wefton_feature_ports::plugins::ManifestEntry {
            id: RUNTIME.into(),
            state: wefton_contracts::proto_vocab::PluginState::Installed,
            path: None,
            plugin_version: "1".into(),
            digest: "fixture".into(),
            command: None,
            serve: false,
            report_tested_at: None,
            report_status: None,
            fixture: true,
            manifest: JsonValue::Object(Default::default()),
        }])
    }
    fn approve(
        &self,
        _plugin: &str,
    ) -> Result<wefton_feature_ports::plugins::ManifestEntry, WeftonError> {
        Err(unsupported())
    }
    fn probe(
        &self,
        _plugin: &str,
    ) -> Result<wefton_feature_ports::plugins::ProbeReport, WeftonError> {
        Err(unsupported())
    }
}

pub(crate) struct Models;

macro_rules! model_stubs {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => { $(fn $name(&self, $($arg:$ty),*) -> $ret { let _ = ($($arg,)*); Err(unsupported()) })* };
}

impl wefton_feature_ports::models::ModelService for Models {
    model_stubs! {
        fn catalog() -> Result<Vec<wefton_feature_ports::models::CatalogEntry>, WeftonError>;
        fn provider_identity(_provider_id: &str) -> Result<wefton_feature_ports::models::CatalogEntry, WeftonError>;
        fn route(_model_id: &str) -> Result<wefton_feature_ports::models::RoutePolicy, WeftonError>;
        fn cost_policy() -> Result<wefton_feature_ports::models::CostPolicy, WeftonError>;
        fn sync(_request: &wefton_feature_ports::models::SyncRequest) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError>;
        fn model_policy(_project_id: Option<&str>) -> Result<JsonValue, WeftonError>;
    }
    fn spawn_model_policy(
        &self,
    ) -> Result<wefton_feature_ports::models::SpawnModelPolicy, WeftonError> {
        Ok(wefton_feature_ports::models::SpawnModelPolicy {
            catalog: Vec::new(),
            assignments: BTreeMap::new(),
        })
    }
}

pub(crate) struct Review {
    pub(crate) coordinator: wefton_review::review_assign::ReviewCoordinator,
    pub(crate) services: Arc<ServiceHandles>,
}

macro_rules! review_stubs {
    ($(fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $ret:ty;)*) => { $(fn $name(&self, $($arg:$ty),*) -> $ret { let _ = ($($arg,)*); Err(unsupported()) })* };
}

impl wefton_feature_ports::review::ReviewService for Review {
    fn cross_vendor(&self, task_id: &str, reviewer_agent_id: &str) -> Result<bool, WeftonError> {
        self.coordinator.cross_vendor(task_id, reviewer_agent_id)
    }
    fn assign_review(
        &self,
        task_id: &str,
        actor: &str,
        reviewer_agent_id: &str,
        focus: Option<&str>,
        override_diversity: bool,
        audit_of: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        self.coordinator.assign_review(
            task_id,
            actor,
            reviewer_agent_id,
            focus,
            override_diversity,
            audit_of,
        )
    }
    review_stubs! {
        fn assign(_target_ref: &str) -> Result<wefton_feature_ports::review::ReviewAssignment, WeftonError>;
        fn evidence(_review_id: &str) -> Result<Vec<wefton_feature_ports::review::EvidenceRef>, WeftonError>;
        fn packet(_review_id: &str) -> Result<wefton_feature_ports::review::ReviewPacket, WeftonError>;
        fn verdict(_review_id: &str) -> Result<wefton_feature_ports::review::Verdict, WeftonError>;
        fn run_task_checks(_task_id: &str, _report_revision: Option<u64>, _log_dir: &std::path::Path, _check_names: &[String], _worktree_path: &std::path::Path) -> Result<JsonValue, WeftonError>;
    }
    fn record_review(
        &self,
        task_id: &str,
        actor: &str,
        reviewer_agent_id: &str,
        verdict: &str,
        summary: Option<&str>,
        request_message_id: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        let result = self.coordinator.record_review(
            task_id,
            actor,
            reviewer_agent_id,
            verdict,
            summary,
            request_message_id,
        )?;
        self.after_recorded(&result, task_id, actor, reviewer_agent_id, verdict);
        Ok(result)
    }
    fn record_review_checked(
        &self,
        task_id: &str,
        actor: &str,
        reviewer_agent_id: &str,
        verdict: &str,
        summary: Option<&str>,
        request_message_id: Option<&str>,
    ) -> Result<wefton_feature_ports::FilingOutcome, WeftonError> {
        let outcome = self.coordinator.record_review_checked(
            task_id,
            actor,
            reviewer_agent_id,
            verdict,
            summary,
            request_message_id,
        )?;
        if let wefton_feature_ports::FilingOutcome::Filed(ref result) = outcome {
            self.after_recorded(result, task_id, actor, reviewer_agent_id, verdict);
        }
        Ok(outcome)
    }
}

impl Review {
    fn after_recorded(
        &self,
        result: &JsonValue,
        task_id: &str,
        actor: &str,
        reviewer_agent_id: &str,
        verdict: &str,
    ) {
        if verdict == "PASS"
            && let Err(error) =
                wefton_feature_ports::compose::compose_dispatch::compose_auto_review::after_verdict(
                    self.services.as_ref(),
                    task_id,
                    actor,
                    reviewer_agent_id,
                )
            && let JsonValue::Object(fields) = result
            && let Some(JsonValue::String(project)) = fields.get("projectId")
            && let Ok(messages) = bound_service(&self.services, ServiceSlot::Messages)
            && let BoundService::Messages(messages) = messages
        {
            let _ = messages.auto_review_failed(project, task_id, actor, &error.message);
        }
    }
}
