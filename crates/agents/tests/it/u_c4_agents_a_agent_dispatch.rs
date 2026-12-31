use std::sync::Arc;
use std::time::Duration;

use wefton_agents::agent_dispatch::{
    AgentDispatch, AskRequest, AskResult, AskState, DispatchExit, HeldReason, ReadRequest,
    RunReply, RunRequest, RunsRequest, SayRequest, agent_dispatch, agent_queue, agent_runs,
    ask_agent, begin_ask, default_ask_timeout_minutes, dispatch_exit, finalize_run,
    held_fix_command, max_run_rows, read_inbox, request_status, run_agent, say_agent, wait_run,
};
use wefton_contracts::proto_vocab::MessageType;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

struct StubPorts;

impl wefton_state_ports::store::StorePort for StubPorts {
    #[rustfmt::skip]
    fn commit_audited(&self, _changes: &[wefton_state_ports::store::AuditedChange], _obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<wefton_state_ports::store::DurableCommit<()>, wefton_foundation::core_error::WeftonError> { Err(wefton_foundation::core_error::WeftonError { code: wefton_foundation::core_error::ErrorCode::Unsupported, message: "audited commit not implemented".to_string(), details: std::collections::BTreeMap::from([("reason".to_string(), wefton_foundation::core_error::JsonValue::String("audited_commit_not_implemented".to_string()))]) }) }
    fn get(
        &self,
        _collection: &str,
        _id: &str,
    ) -> Result<Option<wefton_state_ports::store::StoredRecord>, WeftonError> {
        stub_err()
    }
    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
    ) -> Result<Vec<wefton_state_ports::store::StoredRecord>, WeftonError> {
        stub_err()
    }
    fn insert(
        &self,
        _collection: &str,
        _record: &wefton_state_ports::store::InsertRecord,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        WeftonError,
    > {
        stub_err()
    }
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(
            &mut wefton_state_ports::store::StoredRecord,
        ) -> Result<
            Option<wefton_state_ports::store::StoredRecord>,
            WeftonError,
        >,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        WeftonError,
    > {
        stub_err()
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>,
        WeftonError,
    > {
        stub_err()
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<wefton_state_ports::store::DurableCommit<bool>, WeftonError> {
        stub_err()
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        stub_err()
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(
            &wefton_state_ports::store::StoredRecord,
        )
            -> Result<wefton_state_ports::store::InsertRecord, WeftonError>,
    ) -> Result<wefton_state_ports::store::DurableCommit<Vec<String>>, WeftonError> {
        stub_err()
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        stub_err()
    }
}

impl wefton_state_ports::audit::AuditPort for StubPorts {
    fn append(
        &self,
        _event: &wefton_state_ports::audit::SanitizedAuditEvent,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditRecord, WeftonError> {
        stub_err()
    }
    fn verify(
        &self,
        _options: &wefton_state_ports::audit::AuditVerifyOptions,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditVerification, WeftonError> {
        stub_err()
    }
    fn archive(
        &self,
        _request: &wefton_state_ports::audit::AuditArchiveRequest,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<wefton_state_ports::audit::AuditArchiveResult, WeftonError> {
        stub_err()
    }
    fn read_tail(
        &self,
        _limit: usize,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        stub_err()
    }
    fn read_since(
        &self,
        _after_seq: u64,
        _on_read: &mut dyn FnMut(u64),
    ) -> Result<Vec<wefton_state_ports::audit::AuditRecord>, WeftonError> {
        stub_err()
    }
}

impl wefton_state_ports::filesystem::FilesystemPort for StubPorts {
    fn allocate_disposable_copy(
        &self,
        _source: &wefton_state_ports::filesystem::AcquisitionRequest,
        _cwd: &std::path::Path,
        _parent: &std::path::Path,
    ) -> Result<
        wefton_state_ports::filesystem::DisposableCopy,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "allocate_disposable_copy is unsupported here".to_string(),
            details: std::collections::BTreeMap::new(),
        })
    }
    fn checked_path(
        &self,
        _path: &std::path::Path,
        _allow_missing: bool,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::PinnedEntry>, WeftonError> {
        stub_err()
    }
    fn acquire(
        &self,
        _request: &wefton_state_ports::filesystem::AcquisitionRequest,
    ) -> Result<Box<dyn wefton_state_ports::filesystem::FilesystemBoundary>, WeftonError> {
        stub_err()
    }
    fn entry_stat(
        &self,
        _path: &std::path::Path,
    ) -> Result<wefton_state_ports::filesystem::EntryStat, WeftonError> {
        stub_err()
    }
    fn real_path(&self, _path: &std::path::Path) -> Result<std::path::PathBuf, WeftonError> {
        stub_err()
    }
    fn readable_dir(&self, _path: &std::path::Path) -> Result<bool, WeftonError> {
        stub_err()
    }
}

impl wefton_state_ports::credentials::CredentialPort for StubPorts {
    fn save(
        &self,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
        _value: &[u8],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<
            wefton_state_ports::credentials::CredentialReference,
        >,
        WeftonError,
    > {
        stub_err()
    }
    fn acquire(
        &self,
        _reference: &wefton_state_ports::credentials::CredentialReference,
        _context: &wefton_contracts::usage_records::UsageLaunchContext,
    ) -> Result<Box<dyn wefton_state_ports::credentials::CredentialLease>, WeftonError> {
        stub_err()
    }
}

impl wefton_state_ports::store::StatePorts for StubPorts {
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        self
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        self
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, WeftonError> {
        stub_err()
    }
}

impl wefton_feature_ports::messages::MessageService for StubPorts {
    fn tasks(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::messages::TaskSummary>, WeftonError> {
        stub_err()
    }
    fn queued_tasks(
        &self,
        _project_id: &str,
    ) -> Result<Vec<wefton_feature_ports::messages::TaskSummary>, WeftonError> {
        stub_err()
    }
    fn eligibility(
        &self,
        _project_id: &str,
        _evaluated_bindings: &[String],
        _evaluation_id: &str,
    ) -> Result<wefton_contracts::usage_records::EligibilitySnapshot, WeftonError> {
        stub_err()
    }
    fn accept_notice(
        &self,
        _candidate: &wefton_contracts::usage_outcome_records::UsageNoticeCandidate,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        stub_err()
    }
    fn receipt(
        &self,
        _key: &wefton_contracts::usage_outcome_records::UsageNoticeKey,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        stub_err()
    }
    fn escalate_wake(
        &self,
        _intent: &wefton_contracts::usage_outcome_records::WakeEscalationIntent,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageDeliveryReceipt, WeftonError> {
        stub_err()
    }
    fn settle(
        &self,
        _task_id: &str,
    ) -> Result<wefton_feature_ports::messages::SettlementResult, WeftonError> {
        stub_err()
    }
    fn send(
        &self,
        _input: &wefton_contracts::proto_envelope::EnvelopeInput,
    ) -> Result<wefton_contracts::proto_envelope::Envelope, WeftonError> {
        stub_err()
    }
    fn get_task(&self, _task_id: &str) -> Result<JsonValue, WeftonError> {
        stub_err()
    }
    fn create_task(
        &self,
        _project_id: &str,
        _actor: &str,
        _description: &str,
        _acceptance_criteria: &[String],
        _dependencies: &[String],
        _assignee_agent_id: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        stub_err()
    }
    fn delegate_task(
        &self,
        _task_id: &str,
        _actor: &str,
        _agent_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        stub_err()
    }
    fn report_task(
        &self,
        _task_id: &str,
        _actor: &str,
        _artifacts: &[JsonValue],
        _checks: &[JsonValue],
        _summary: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        stub_err()
    }
    fn cancel_task(&self, _task_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
        stub_err()
    }
    fn list_tasks(&self, _project_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
        stub_err()
    }
    fn inbox(&self, _agent_id: &str, _cursor: u64, _limit: u32) -> Result<JsonValue, WeftonError> {
        stub_err()
    }
    fn queue(
        &self,
        _agent_id: &str,
        _actor: &str,
        _cursor: u64,
        _limit: u32,
    ) -> Result<JsonValue, WeftonError> {
        stub_err()
    }
    fn advance_delivery(
        &self,
        _message_id: &str,
        _actor: &str,
        _to: wefton_contracts::proto_vocab::DeliveryState,
        _outcome: Option<&str>,
    ) -> Result<JsonValue, WeftonError> {
        stub_err()
    }
    fn withdraw_message(
        &self,
        _message_id: &str,
        _actor: &str,
        _reason: &str,
    ) -> Result<JsonValue, WeftonError> {
        stub_err()
    }
    fn say_agent(
        &self,
        _request: &wefton_feature_ports::messages::SayRequest,
    ) -> Result<JsonValue, WeftonError> {
        stub_err()
    }
    fn wait_for_events(
        &self,
        _request: &wefton_feature_ports::messages::WaitRequest,
    ) -> Result<JsonValue, WeftonError> {
        stub_err()
    }
}

impl wefton_feature_ports::sessions::SessionService for StubPorts {
    fn session_command(
        &self,
        _command: &wefton_feature_ports::sessions::SessionCommand,
    ) -> Result<(), WeftonError> {
        stub_err()
    }
    fn start_turn(
        &self,
        _request: &wefton_contracts::turn_contract::TurnRequest,
        _on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
        stub_err()
    }
    fn cancel_turn(
        &self,
        _request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<wefton_contracts::turn_contract::CloseResult, WeftonError> {
        stub_err()
    }
    fn close_session(
        &self,
        _request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> Result<wefton_contracts::turn_contract::CloseResult, WeftonError> {
        stub_err()
    }
    fn assemble_prompt(
        &self,
        _session_id: &str,
    ) -> Result<wefton_feature_ports::sessions::PromptAssembly, WeftonError> {
        stub_err()
    }
    fn claim_work(
        &self,
        _identity: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Result<wefton_contracts::platform_tree_records::WorkClaimResult, WeftonError> {
        stub_err()
    }
    fn latest_event(
        &self,
        _project_id: &str,
    ) -> Result<wefton_contracts::usage_outcome_records::UsageLifecycleEvent, WeftonError> {
        stub_err()
    }
    fn run_durations(
        &self,
        _project_id: &str,
        _run_ids: &[String],
    ) -> Result<Vec<wefton_feature_ports::sessions::RunDuration>, WeftonError> {
        stub_err()
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, WeftonError> {
        stub_err()
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, WeftonError> {
        stub_err()
    }
    fn run_status(
        &self,
        run_id: &str,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, WeftonError> {
        if matches!(run_id, "missing-run" | "no-such") {
            let mut details = std::collections::BTreeMap::new();
            details.insert("reason".into(), JsonValue::String("run_not_found".into()));
            return Err(WeftonError {
                code: ErrorCode::NotFound,
                message: "run not found".into(),
                details,
            });
        }
        Ok(wefton_feature_ports::sessions::RunRecord {
            model: None,
            effort: None,
            run_id: run_id.into(),
            project_id: None,
            agent_id: String::new(),
            status: wefton_feature_ports::sessions::RunStatus::Running,
            started_at: None,
            last_activity_at: None,
            last_event: None,
            failure_summary: None,
            ended_at: None,
            exit_code: None,
            held: false,
            held_reason: None,
            request_message_id: None,
            reply_message_id: None,
            reply: None,
            reply_type: None,
            task_status: None,
            older_reply: false,
            pid: None,
            log_path: None,
            reason_code: None,
            next_step: None,
            withdrawal_reason: None,
            message: None,
            details: JsonValue::Null,
        })
    }
    fn wait_run(
        &self,
        _run_id: &str,
        _timeout: std::time::Duration,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, WeftonError> {
        stub_err()
    }
    fn agent_runs(
        &self,
        _agent: Option<&str>,
        _project_id: Option<&str>,
        _finalize: Option<&str>,
        _actor: Option<&str>,
        _force: bool,
        _reason: Option<&str>,
    ) -> Result<Vec<wefton_feature_ports::sessions::RunListRow>, WeftonError> {
        stub_err()
    }
    fn request_status(
        &self,
        _project_id: &str,
        _request_message_id: &str,
    ) -> Result<JsonValue, WeftonError> {
        stub_err()
    }
    fn stop_session(
        &self,
        _agent: &str,
        _actor: &str,
        _project: Option<&str>,
        _grace: Option<std::time::Duration>,
        _force_unconfirmed: bool,
    ) -> Result<JsonValue, WeftonError> {
        stub_err()
    }
    fn runner_status(&self, _project_id: &str, _actor: &str) -> Result<JsonValue, WeftonError> {
        stub_err()
    }
}

impl wefton_feature_ports::models::ModelService for StubPorts {
    fn catalog(&self) -> Result<Vec<wefton_feature_ports::models::CatalogEntry>, WeftonError> {
        stub_err()
    }
    fn provider_identity(
        &self,
        _provider_id: &str,
    ) -> Result<wefton_feature_ports::models::CatalogEntry, WeftonError> {
        stub_err()
    }
    fn route(
        &self,
        _model_id: &str,
    ) -> Result<wefton_feature_ports::models::RoutePolicy, WeftonError> {
        stub_err()
    }
    fn cost_policy(&self) -> Result<wefton_feature_ports::models::CostPolicy, WeftonError> {
        stub_err()
    }
    fn sync(
        &self,
        _request: &wefton_feature_ports::models::SyncRequest,
    ) -> Result<wefton_feature_ports::models::ModelSyncSummary, WeftonError> {
        stub_err()
    }
    fn model_policy(&self, _project_id: Option<&str>) -> Result<JsonValue, WeftonError> {
        stub_err()
    }
}

impl wefton_feature_ports::plugins::PluginService for StubPorts {
    fn manifest_inventory(
        &self,
    ) -> Result<Vec<wefton_feature_ports::plugins::ManifestEntry>, WeftonError> {
        stub_err()
    }
    fn approve(
        &self,
        _plugin_id: &str,
    ) -> Result<wefton_feature_ports::plugins::ManifestEntry, WeftonError> {
        stub_err()
    }
    fn probe(
        &self,
        _plugin_id: &str,
    ) -> Result<wefton_feature_ports::plugins::ProbeReport, WeftonError> {
        stub_err()
    }
}

fn stub_err<T>() -> Result<T, WeftonError> {
    Err(WeftonError {
        code: ErrorCode::Unsupported,
        message: "stub port".into(),
        details: std::collections::BTreeMap::new(),
    })
}

fn fixture_dispatch() -> AgentDispatch {
    let state: Arc<dyn wefton_state_ports::store::StatePorts> = Arc::new(StubPorts);
    let messages: Arc<dyn wefton_feature_ports::messages::MessageService> = Arc::new(StubPorts);
    let sessions: Arc<dyn wefton_feature_ports::sessions::SessionService> = Arc::new(StubPorts);
    let models: Arc<dyn wefton_feature_ports::models::ModelService> = Arc::new(StubPorts);
    let plugins: Arc<dyn wefton_feature_ports::plugins::PluginService> = Arc::new(StubPorts);
    use wefton_agents::agent_registry::agent_registry;
    struct Clock;
    impl wefton_execution_ports::clock::ClockPort for Clock {
        fn now(&self) -> std::time::SystemTime {
            panic!("unexpected clock read")
        }
        fn sleep(&self, _: u64) {
            panic!("unexpected sleep")
        }
        fn reconcile_clock(
            &self,
            _: &wefton_contracts::platform_policy_records::OperationClock,
        ) -> Result<wefton_contracts::platform_policy_records::ClockReconcileResult, WeftonError>
        {
            panic!("unexpected clock reconciliation")
        }
    }
    let registry = Arc::new(agent_registry(state.clone(), Arc::new(Clock)));
    agent_dispatch(state, registry, messages, sessions, models, plugins)
}

fn sample_run_request() -> RunRequest {
    RunRequest {
        agent: "agent_a".into(),
        text: "hello".into(),
        actor: "human:tester".into(),
        project_id: Some("proj".into()),
        from: None,
        task: false,
        write: false,
        model: None,
        effort: None,
        context: None,
        request_id: None,
        ignore_quota: false,
    }
}

fn sample_ask_request() -> AskRequest {
    AskRequest {
        routing: None,
        agent: "agent_a".into(),
        text: "hello".into(),
        actor: "human:tester".into(),
        project_id: Some("proj".into()),
        from: None,
        request_id: None,
        task: None,
        task_assign: false,
        task_tier: None,
        write: false,
        model: None,
        effort: None,
        named_choice: Default::default(),
        timeout_min: None,
        context: None,
        ignore_quota: false,
        kind: None,
        files: Vec::new(),
    }
}

fn error_reason(result: &Result<(), WeftonError>) -> String {
    match result {
        Ok(()) => String::new(),
        Err(error) => match error.details.get("reason") {
            Some(JsonValue::String(text)) => text.clone(),
            _ => String::new(),
        },
    }
}

#[test]
fn a_ask_agent_dispatch_default_timeout() {
    assert_eq!(default_ask_timeout_minutes(), 10);
}

#[test]
fn a_runs_agent_dispatch_row_limit() {
    assert_eq!(max_run_rows(), 50);
}

#[test]
fn edge_held_fix_budget() {
    let cmd = held_fix_command(HeldReason::Budget, "proj_a");
    assert!(cmd.contains("budget reset"));
    assert!(cmd.contains("proj_a"));
}

#[test]
fn edge_held_fix_env() {
    let cmd = held_fix_command(HeldReason::ProjectEnvStale, "proj_a");
    assert!(cmd.contains("project env build"));
}

#[test]
fn edge_held_fix_lock() {
    let cmd = held_fix_command(HeldReason::LockBusy, "proj_a");
    assert!(cmd.contains("session run"));
    assert!(cmd.contains("proj_a"));
}

#[test]
fn edge_held_fix_empty_project() {
    let cmd = held_fix_command(HeldReason::Budget, "");
    assert!(cmd.contains("--project "));
}

#[test]
fn edge_held_fix_ws_project() {
    let cmd = held_fix_command(HeldReason::Budget, "   ");
    assert!(cmd.contains("   "));
}

#[test]
fn edge_held_fix_project() {
    let cmd = held_fix_command(HeldReason::Quota, "proj_b");
    assert!(cmd.contains("proj_b"));
}

#[test]
fn edge_agent_dispatch_construct() {
    let dispatch = fixture_dispatch();
    let _: &AgentDispatch = &dispatch;
    assert_eq!(
        run_agent(&dispatch, &sample_run_request())
            .unwrap_err()
            .code,
        ErrorCode::Unsupported
    );
}

#[test]
fn edge_dispatch_exit_ok() {
    let outcome = Ok(AskResult {
        state: AskState::Done,
        reply: Some(RunReply {
            id: "msg1".into(),
            reply_type: MessageType::Answer,
            text: Some("ok".into()),
            task_id: None,
        }),
        message_id: None,
        request_message_id: "req1".into(),
        run_id: "run1".into(),
        files_changed: None,
        older_queued_count: 0,
        reply_message_id: None,
        task_status: None,
        older_reply: false,
        context_decision: None,
    });
    assert_eq!(dispatch_exit(&outcome), DispatchExit::Success);
}

#[test]
fn edge_dispatch_exit_blocker() {
    let outcome = Ok(AskResult {
        state: AskState::Done,
        reply: Some(RunReply {
            id: "msg1".into(),
            reply_type: MessageType::Blocker,
            text: Some("blocked".into()),
            task_id: None,
        }),
        message_id: None,
        request_message_id: "req1".into(),
        run_id: "run1".into(),
        files_changed: None,
        older_queued_count: 0,
        reply_message_id: None,
        task_status: None,
        older_reply: false,
        context_decision: None,
    });
    assert_eq!(dispatch_exit(&outcome), DispatchExit::RuntimeFailure);
}

#[test]
fn edge_dispatch_exit_running() {
    let outcome = Ok(AskResult {
        state: AskState::Running,
        reply: None,
        message_id: None,
        request_message_id: "req1".into(),
        run_id: "run1".into(),
        files_changed: None,
        older_queued_count: 0,
        reply_message_id: None,
        task_status: None,
        older_reply: false,
        context_decision: None,
    });
    assert_eq!(dispatch_exit(&outcome), DispatchExit::WaitTimeout);
}

#[test]
fn edge_dispatch_exit_usage() {
    let outcome = Err(WeftonError {
        code: ErrorCode::InvalidInput,
        message: "bad".into(),
        details: std::collections::BTreeMap::new(),
    });
    assert_eq!(dispatch_exit(&outcome), DispatchExit::UsageError);
}

#[test]
fn edge_dispatch_exit_held() {
    let mut details = std::collections::BTreeMap::new();
    details.insert("held".into(), JsonValue::Bool(true));
    let outcome = Err(WeftonError {
        code: ErrorCode::Forbidden,
        message: "held".into(),
        details,
    });
    assert_eq!(dispatch_exit(&outcome), DispatchExit::Held);
}

#[test]
fn edge_run_valid() {
    let dispatch = fixture_dispatch();
    let result = run_agent(&dispatch, &sample_run_request());
    assert_eq!(result.unwrap_err().code, ErrorCode::Unsupported);
}

#[test]
fn edge_run_empty_text() {
    let dispatch = fixture_dispatch();
    let mut req = sample_run_request();
    req.text = String::new();
    let result = run_agent(&dispatch, &req);
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::InvalidInput);
    assert_eq!(error_reason(&result.map(drop)), "missing_text");
}

#[test]
fn edge_run_ws_text() {
    let dispatch = fixture_dispatch();
    let mut req = sample_run_request();
    req.text = "   ".into();
    let result = run_agent(&dispatch, &req);
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::InvalidInput);
    assert_eq!(error_reason(&result.map(drop)), "missing_text");
}

#[test]
fn edge_run_actor_valid() {
    let dispatch = fixture_dispatch();
    let req = sample_run_request();
    let result = run_agent(&dispatch, &req);
    assert_eq!(result.unwrap_err().code, ErrorCode::Unsupported);
}

#[test]
fn edge_run_actor_empty() {
    let dispatch = fixture_dispatch();
    let mut req = sample_run_request();
    req.actor = String::new();
    let result = run_agent(&dispatch, &req);
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::InvalidInput);
    assert_eq!(error_reason(&result.map(drop)), "missing_actor");
}

#[test]
fn edge_run_actor_bad() {
    let dispatch = fixture_dispatch();
    let mut req = sample_run_request();
    req.actor = "bot:bad".into();
    let result = run_agent(&dispatch, &req);
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::InvalidInput);
    assert_eq!(error_reason(&result.map(drop)), "actor_invalid");
}

#[test]
fn edge_read_human() {
    let dispatch = fixture_dispatch();
    let req = ReadRequest {
        agent: Some("agent_a".into()),
        project_id: None,
        since: None,
        limit: None,
        ack: false,
        actor: "human:alice".into(),
    };
    let result = read_inbox(&dispatch, &req);
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::Unsupported);
    assert_eq!(error_reason(&result.map(drop)), "dispatch_not_wired");
}

#[test]
fn edge_read_own_inbox() {
    let dispatch = fixture_dispatch();
    let req = ReadRequest {
        agent: Some("agent_a".into()),
        project_id: None,
        since: Some(3),
        limit: None,
        ack: false,
        actor: "agent:agent_a".into(),
    };
    let result = read_inbox(&dispatch, &req);
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::Unsupported);
    assert_eq!(error_reason(&result.map(drop)), "dispatch_not_wired");
}

#[test]
fn edge_read_other_inbox() {
    let dispatch = fixture_dispatch();
    let req = ReadRequest {
        agent: Some("agent_b".into()),
        project_id: None,
        since: Some(3),
        limit: None,
        ack: false,
        actor: "agent:agent_a".into(),
    };
    let result = read_inbox(&dispatch, &req);
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::Forbidden);
    assert_eq!(error_reason(&result.map(drop)), "inbox_not_own");
}

#[test]
fn edge_finalize_no_force() {
    let dispatch = fixture_dispatch();
    let result = finalize_run(&dispatch, "run1", "human:bob", false, None);
    assert_eq!(result.unwrap_err().code, ErrorCode::Unsupported);
}

#[test]
fn edge_finalize_reason_valid() {
    let dispatch = fixture_dispatch();
    let reason = "abcdefgh";
    let result = finalize_run(&dispatch, "run1", "human:bob", true, Some(reason));
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::Unsupported);
    assert_eq!(error_reason(&result.map(drop)), "dispatch_not_wired");
}

#[test]
fn edge_finalize_reason_seven() {
    let dispatch = fixture_dispatch();
    let result = finalize_run(&dispatch, "run1", "human:bob", true, Some("1234567"));
    assert_eq!(error_reason(&result.map(drop)), "force_reason_invalid");
}

#[test]
fn edge_finalize_reason_long() {
    let dispatch = fixture_dispatch();
    let reason = "x".repeat(301);
    let result = finalize_run(&dispatch, "run1", "human:bob", true, Some(&reason));
    assert_eq!(error_reason(&result.map(drop)), "force_reason_invalid");
}

#[test]
fn edge_wait_zero() {
    let dispatch = fixture_dispatch();
    let result = wait_run(&dispatch, "run-1", Duration::ZERO);
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::Unsupported);
    assert_eq!(error_reason(&result.map(drop)), "dispatch_not_wired");
}

#[test]
fn edge_wait_run_valid() {
    let dispatch = fixture_dispatch();
    let result = wait_run(&dispatch, "run-1", Duration::from_secs(1));
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::Unsupported);
    assert_eq!(error_reason(&result.map(drop)), "dispatch_not_wired");
}

#[test]
fn edge_wait_run_empty() {
    let dispatch = fixture_dispatch();
    let result = wait_run(&dispatch, "", Duration::from_secs(1));
    assert_eq!(error_reason(&result.map(drop)), "missing_run_id");
}

#[test]
fn edge_request_status_older() {
    let dispatch = fixture_dispatch();
    let reply = RunReply {
        id: "reply1".into(),
        reply_type: MessageType::Answer,
        text: None,
        task_id: None,
    };
    let status = request_status(&dispatch, "proj", "req1", Some(&reply), true).unwrap();
    assert!(status.reply_message_id.is_none());
    assert!(status.older_reply);
}

#[test]
fn edge_request_status_match() {
    let dispatch = fixture_dispatch();
    let reply = RunReply {
        id: "reply1".into(),
        reply_type: MessageType::Answer,
        text: None,
        task_id: None,
    };
    let status = request_status(&dispatch, "proj", "req1", Some(&reply), false).unwrap();
    assert_eq!(status.reply_message_id.as_deref(), Some("reply1"));
}

#[test]
fn edge_ask_agent_stub() {
    let dispatch = fixture_dispatch();
    let result = ask_agent(&dispatch, &sample_ask_request());
    assert_eq!(result.unwrap_err().code, ErrorCode::Unsupported);
}

#[test]
fn edge_begin_ask_stub() {
    let dispatch = fixture_dispatch();
    let result = begin_ask(&dispatch, &sample_ask_request());
    assert_eq!(result.unwrap_err().code, ErrorCode::Unsupported);
}

#[test]
fn edge_begin_ask_model_claim_is_refused() {
    let dispatch = fixture_dispatch();
    let mut request = sample_ask_request();
    request.actor = "model:atlas".into();
    let error = begin_ask(&dispatch, &request).unwrap_err();
    assert_eq!(
        error.code,
        ErrorCode::InvalidInput,
        "a bare model claim fails actor validation: {error:?}"
    );
}

#[test]
fn edge_say_agent_stub() {
    let dispatch = fixture_dispatch();
    let req = SayRequest {
        agent: "agent_a".into(),
        text: "hi".into(),
        actor: "human:bob".into(),
        project_id: None,
        from: None,
        message_type: None,
        request_id: None,
        context: None,
    };
    let result = say_agent(&dispatch, &req);
    assert_eq!(result.unwrap_err().code, ErrorCode::Unsupported);
}

#[test]
fn edge_agent_queue_stub() {
    let dispatch = fixture_dispatch();
    let result = agent_queue(
        &dispatch,
        &wefton_agents::agent_dispatch::QueueRequest {
            agent: "agent_a".into(),
            actor: "human:bob".into(),
            project_id: None,
            since: None,
            limit: None,
        },
    );
    assert_eq!(
        result.as_ref().err().map(|error| error.code),
        Some(ErrorCode::Unsupported)
    );
    assert_eq!(error_reason(&result.map(drop)), "dispatch_not_wired");
}

#[test]
fn edge_agent_runs_stub() {
    let dispatch = fixture_dispatch();
    let result = agent_runs(
        &dispatch,
        &RunsRequest {
            agent: Some("agent_a".into()),
            project_id: None,
            finalize: None,
            actor: None,
            force: false,
            reason: None,
        },
    );
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::Unsupported);
    assert_eq!(error_reason(&result.map(drop)), "dispatch_not_wired");
}

#[test]
fn edge_stub_new_port_methods_return_fixed_error() {
    let ports = StubPorts;
    let result = wefton_state_ports::audit::AuditPort::read_tail(&ports, 0, &mut |_| {});
    assert_eq!(
        result.err().map(|error| error.code),
        Some(ErrorCode::Unsupported)
    );
    let result = wefton_state_ports::store::StatePorts::project_store(&ports, "project");
    assert_eq!(
        result.err().map(|error| error.code),
        Some(ErrorCode::Unsupported)
    );
}

#[test]
fn edge_stub_delete_version_returns_fixed_error() {
    let ports = StubPorts;
    for expected_version in [None, Some(1)] {
        let result = wefton_state_ports::store::StorePort::delete(
            &ports,
            "collection",
            "id",
            expected_version,
        );
        assert_eq!(
            result.err().map(|error| error.code),
            Some(ErrorCode::Unsupported)
        );
    }
}

#[test]
fn held_fix_quota_command() {
    let command = held_fix_command(HeldReason::Quota, "proj");
    assert!(command.contains("session run"));
    assert!(!command.contains("budget reset"));
}

#[test]
fn wait_missing_run_zero() {
    let result = wait_run(&fixture_dispatch(), "missing-run", Duration::ZERO);
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::NotFound);
    assert_eq!(error_reason(&result.map(drop)), "run_not_found");
}

#[test]
fn finalize_missing_short_reason() {
    let result = finalize_run(
        &fixture_dispatch(),
        "no-such",
        "human:bob",
        true,
        Some("1234567"),
    );
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::NotFound);
    assert_eq!(error_reason(&result.map(drop)), "run_not_found");
}

#[test]
fn read_human_needs_agent() {
    let request = ReadRequest {
        agent: None,
        project_id: None,
        since: None,
        limit: None,
        ack: false,
        actor: "human:alice".into(),
    };
    let error = read_inbox(&fixture_dispatch(), &request).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.message,
        "agent read as a human needs --agent <agentId>"
    );
}

#[test]
fn read_model_claim_is_refused() {
    let request = ReadRequest {
        agent: None,
        project_id: None,
        since: None,
        limit: None,
        ack: false,
        actor: "model:atlas".into(),
    };
    let error = read_inbox(&fixture_dispatch(), &request).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(
        error.message,
        "dispatch needs --actor agent:<id> or human:<name>"
    );
}

#[test]
fn dispatch_exit_exit_code_4() {
    for number in [
        wefton_foundation::core_error::JsonNumber::Signed(4),
        wefton_foundation::core_error::JsonNumber::Unsigned(4),
        wefton_foundation::core_error::JsonNumber::Float(4.0),
    ] {
        let mut details = std::collections::BTreeMap::new();
        details.insert("exitCode".into(), JsonValue::Number(number));
        let outcome = Err(WeftonError {
            code: ErrorCode::Forbidden,
            message: "held".into(),
            details,
        });
        assert_eq!(dispatch_exit(&outcome), DispatchExit::Held);
    }
}

#[test]
fn runs_finalize_force_control() {
    let request = RunsRequest {
        agent: Some("agent_a".into()),
        project_id: None,
        finalize: Some("run1".into()),
        actor: Some("human:bob".into()),
        force: true,
        reason: Some("long enough reason".into()),
    };
    let result = agent_runs(&fixture_dispatch(), &request);
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::Unsupported);
    assert_eq!(error_reason(&result.map(drop)), "dispatch_not_wired");
}

#[test]
fn runs_force_without_finalize() {
    let request = RunsRequest {
        agent: Some("agent_a".into()),
        project_id: None,
        finalize: None,
        actor: Some("human:bob".into()),
        force: true,
        reason: Some("long enough reason".into()),
    };
    let error = agent_runs(&fixture_dispatch(), &request).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(dispatch_exit(&Err(error)), DispatchExit::UsageError);
}

#[test]
fn runs_reason_without_finalize() {
    let request = RunsRequest {
        agent: Some("agent_a".into()),
        project_id: None,
        finalize: None,
        actor: Some("human:bob".into()),
        force: false,
        reason: Some("long enough reason".into()),
    };
    let error = agent_runs(&fixture_dispatch(), &request).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidInput);
    assert_eq!(dispatch_exit(&Err(error)), DispatchExit::UsageError);
}

#[test]
fn edge_run_unicode_whitespace() {
    let mut request = sample_run_request();
    request.text = "\u{00a0}".into();
    let result = run_agent(&fixture_dispatch(), &request);
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::InvalidInput);
    assert_eq!(error_reason(&result.map(drop)), "missing_text");
}

#[test]
fn read_ack_fails_closed() {
    let request = ReadRequest {
        agent: Some("agent_a".into()),
        project_id: None,
        since: None,
        limit: None,
        ack: true,
        actor: "human:alice".into(),
    };
    let result = read_inbox(&fixture_dispatch(), &request);
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::Unsupported);
    assert_eq!(error_reason(&result.map(drop)), "dispatch_not_wired");
}

fn finalize_request(run_id: &str) -> RunsRequest {
    RunsRequest {
        agent: Some("agent_a".into()),
        project_id: None,
        finalize: Some(run_id.into()),
        actor: Some("human:bob".into()),
        force: false,
        reason: None,
    }
}

#[test]
fn runs_finalize_valid_id() {
    let result = agent_runs(&fixture_dispatch(), &finalize_request("run1"));
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::Unsupported);
    assert_eq!(error_reason(&result.map(drop)), "dispatch_not_wired");
}

#[test]
fn runs_finalize_empty_id() {
    let result = agent_runs(&fixture_dispatch(), &finalize_request(""));
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::InvalidInput);
    assert_eq!(error_reason(&result.map(drop)), "missing_run_id");
}

#[test]
fn runs_finalize_whitespace_id() {
    let result = agent_runs(&fixture_dispatch(), &finalize_request("   "));
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::InvalidInput);
    assert_eq!(error_reason(&result.map(drop)), "missing_run_id");
}

#[test]
fn runs_finalize_unknown_id() {
    let result = agent_runs(&fixture_dispatch(), &finalize_request("no-such"));
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::NotFound);
    assert_eq!(error_reason(&result.map(drop)), "run_not_found");
}

#[test]
fn runs_finalize_unicode_id() {
    let result = agent_runs(&fixture_dispatch(), &finalize_request("run-é"));
    assert_eq!(result.as_ref().unwrap_err().code, ErrorCode::Unsupported);
    assert_eq!(error_reason(&result.map(drop)), "dispatch_not_wired");
}

#[test]
fn explicit_owner_handles_default_run_unchanged() {
    let result = run_agent(&fixture_dispatch(), &sample_run_request());
    let error = result.unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert_eq!(
        error.message,
        "agent run dispatch is not wired in this build"
    );
}

#[test]
fn gag_force_agent_queues() {
    let dispatch = fixture_dispatch();
    for reason in [Some("abcdefgh"), Some("short"), None] {
        let error = finalize_run(&dispatch, "run1", "agent:agent_a", true, reason).unwrap_err();
        assert_eq!(
            error.code,
            ErrorCode::Unsupported,
            "normal path, not forced"
        );
        assert_eq!(error.details.get("forced"), Some(&JsonValue::Bool(false)));
        assert_eq!(
            error.details.get("forceReason"),
            Some(&JsonValue::String("force_queued".into()))
        );
    }
    let human = finalize_run(&dispatch, "run1", "human:bob", true, Some("1234567"));
    assert_eq!(error_reason(&human.map(drop)), "force_reason_invalid");
    let model = finalize_run(&dispatch, "run1", "model:atlas", true, Some("1234567"));
    assert_eq!(
        error_reason(&model.map(drop)),
        "actor_invalid",
        "a bare model claim never reaches the force path"
    );
}
