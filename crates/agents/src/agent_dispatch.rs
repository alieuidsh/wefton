mod actor_gate;
mod begin;
pub use begin::{check_first_turn_request, check_transfer_idle};
mod finalize;
mod run;
mod sender;
mod support;

pub(crate) use actor_gate::granted_agent;

pub fn actor_record_admits(
    record: Option<&wefton_foundation::core_error::JsonValue>,
    actor: &str,
    action: &str,
    project_id: &str,
) -> bool {
    actor_gate::record_admits(record, actor, action, project_id)
}

#[derive(Clone)]
pub struct AgentDispatch {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _registry: std::sync::Arc<crate::agent_registry::AgentRegistry>,
    _messages: std::sync::Arc<dyn wefton_feature_ports::messages::MessageService>,
    _sessions: std::sync::Arc<dyn wefton_feature_ports::sessions::SessionService>,
    _models: std::sync::Arc<dyn wefton_feature_ports::models::ModelService>,
    _plugins: std::sync::Arc<dyn wefton_feature_ports::plugins::PluginService>,
    _sender: Option<std::sync::Arc<dyn crate::agent_dispatch::RequestSender>>,
}

#[derive(Clone, PartialEq, Eq)]
pub struct RequestSend {
    pub use_task_brief: bool,
    pub dispatch_decision: bool,
    pub owner_epoch: u64,
    pub routing: Option<String>,
    pub project_id: String,
    pub from: String,
    pub to: String,
    pub task_id: Option<String>,
    pub task_assign: bool,
    pub text: String,
    pub idempotency_key: String,
    pub message_id: String,
    pub context: Option<wefton_contracts::proto_vocab::ContextPolicy>,
    pub actor: String,
    pub named_choice: wefton_state_ports::stall_zero::ModelFlags,
}

#[derive(Clone, PartialEq, Eq)]
pub struct RequestTask {
    pub tier: Option<String>,
    pub dispatch_brief: bool,
    pub project_id: String,
    pub actor: String,
    pub description: String,
    pub source_id: String,
    pub assignee: String,
    pub files: Vec<String>,
}

impl std::fmt::Debug for RequestTask {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestTask")
            .field("project_id", &self.project_id)
            .field("actor", &self.actor)
            .field("description", &format_args!("<redacted>"))
            .field("source_id", &self.source_id)
            .field("assignee", &self.assignee)
            .field("files", &self.files)
            .finish()
    }
}

impl std::fmt::Debug for RequestSend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RequestSend")
            .field("project_id", &self.project_id)
            .field("from", &self.from)
            .field("to", &self.to)
            .field("task_id", &self.task_id)
            .field("task_assign", &self.task_assign)
            .field("text", &format_args!("<redacted>"))
            .field("idempotency_key", &self.idempotency_key)
            .field("message_id", &self.message_id)
            .field("context", &self.context)
            .field("actor", &self.actor)
            .finish()
    }
}

pub trait RequestSender: Send + Sync {
    fn ensure_task(
        &self,
        request: &crate::agent_dispatch::RequestTask,
    ) -> Result<String, wefton_foundation::core_error::WeftonError>;
    fn message_exists(
        &self,
        project_id: &str,
        message_id: &str,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError>;

    fn send(
        &self,
        request: &crate::agent_dispatch::RequestSend,
    ) -> Result<String, wefton_foundation::core_error::WeftonError>;

    fn dispatch_clock(&self) -> Option<&dyn wefton_execution_ports::clock::ClockPort> {
        None
    }

    /// The commit `seat`'s work on the task starts from.
    fn assignee_base(
        &self,
        _project_id: &str,
        _task_id: &str,
        _seat: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        Ok(wefton_foundation::core_error::JsonValue::Null)
    }

    fn enqueue_dispatch(
        &self,
        _request: &RequestSend,
        _binding: &wefton_contracts::stall_zero::DispatchV1,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        Err(wefton_feature_ports::stall_zero::unavailable())
    }
}

pub fn message_request_sender(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    review: std::sync::Arc<dyn wefton_feature_ports::review::ReviewService>,
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> std::sync::Arc<dyn crate::agent_dispatch::RequestSender> {
    let legacy = sender::message_request_sender(
        state.clone(),
        agents.clone(),
        review.clone(),
        clock.clone(),
    );
    if cfg!(feature = "stall-zero-a") {
        std::sync::Arc::new(begin::DispatchSender {
            legacy,
            state,
            agents,
            review,
            clock,
        })
    } else {
        legacy
    }
}

impl AgentDispatch {
    pub fn with_request_sender(
        mut self,
        sender: std::sync::Arc<dyn crate::agent_dispatch::RequestSender>,
    ) -> Self {
        self._sender = Some(sender);
        self
    }
}

pub fn agent_dispatch(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _registry: std::sync::Arc<crate::agent_registry::AgentRegistry>,
    _messages: std::sync::Arc<dyn wefton_feature_ports::messages::MessageService>,
    _sessions: std::sync::Arc<dyn wefton_feature_ports::sessions::SessionService>,
    _models: std::sync::Arc<dyn wefton_feature_ports::models::ModelService>,
    _plugins: std::sync::Arc<dyn wefton_feature_ports::plugins::PluginService>,
) -> crate::agent_dispatch::AgentDispatch {
    AgentDispatch {
        _state,
        _registry,
        _messages,
        _sessions,
        _models,
        _plugins,
        _sender: None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchExit {
    Success,
    RuntimeFailure,
    UsageError,
    WaitTimeout,
    Held,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeldReason {
    Budget,
    Quota,
    ProjectEnvStale,
    LockBusy,
}

pub fn held_fix_command(reason: crate::agent_dispatch::HeldReason, project_id: &str) -> String {
    run::held_fix_command(reason, project_id)
}

pub fn default_ask_timeout_minutes() -> u64 {
    10
}

pub fn max_run_rows() -> usize {
    50
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskRequest {
    pub routing: Option<String>,
    pub agent: String,
    pub text: String,
    pub actor: String,
    pub project_id: Option<String>,
    pub from: Option<String>,
    pub request_id: Option<String>,
    pub task: Option<String>,
    pub task_assign: bool,
    pub task_tier: Option<String>,
    pub write: bool,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub named_choice: wefton_state_ports::stall_zero::ModelFlags,
    pub timeout_min: Option<u64>,
    pub context: Option<wefton_contracts::proto_vocab::ContextPolicy>,
    pub ignore_quota: bool,
    pub kind: Option<String>,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunState {
    Running,
    Done,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunReply {
    pub id: String,
    pub reply_type: wefton_contracts::proto_vocab::MessageType,
    pub text: Option<String>,
    pub task_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskState {
    Done,
    Running,
    Skipped,
    OlderReply,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskResult {
    pub state: crate::agent_dispatch::AskState,
    pub reply: Option<crate::agent_dispatch::RunReply>,
    pub message_id: Option<String>,
    pub request_message_id: String,
    pub run_id: String,
    pub files_changed: Option<u64>,
    pub older_queued_count: u64,
    pub reply_message_id: Option<String>,
    pub task_status: Option<wefton_contracts::proto_vocab::TaskState>,
    pub older_reply: bool,
    pub context_decision: Option<wefton_contracts::proto_vocab::ContextPolicy>,
}

pub fn ask_agent(
    dispatch: &crate::agent_dispatch::AgentDispatch,
    request: &crate::agent_dispatch::AskRequest,
) -> Result<crate::agent_dispatch::AskResult, wefton_foundation::core_error::WeftonError> {
    run::ask_agent(dispatch, request)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunStart {
    pub run_id: String,
    pub request_message_id: String,
    pub agent_id: String,
    pub project_id: String,
    pub task_id: Option<String>,
    pub request_id: String,
    /// Whether the ask may change the task (`transfer::ask_may_change_task`
    /// at begin time): false means the question was queued as a plain
    /// question and the task was left alone.
    pub task_changed: bool,
    /// The task's present assignee at begin time, when a task was named.
    pub assignee: Option<String>,
}

pub fn begin_ask(
    dispatch: &crate::agent_dispatch::AgentDispatch,
    request: &crate::agent_dispatch::AskRequest,
) -> Result<crate::agent_dispatch::RunStart, wefton_foundation::core_error::WeftonError> {
    run::begin_ask(dispatch, request)
}

pub fn queue_review_run(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    task: &str,
    reviewer: &str,
    message_id: &str,
    actor: &str,
) -> Result<RunStart, wefton_foundation::core_error::WeftonError> {
    begin::queue_review_run(state, project, task, reviewer, message_id, actor)
}

#[allow(clippy::too_many_arguments)]
pub fn queue_review_run_for_part(
    state: &dyn wefton_state_ports::store::StatePorts,
    project: &str,
    task: &str,
    reviewer: &str,
    message_id: &str,
    actor: &str,
    part: &str,
    revision: u64,
    run_row_id: &str,
) -> Result<RunStart, wefton_foundation::core_error::WeftonError> {
    begin::queue_review_run_for_part(
        state, project, task, reviewer, message_id, actor, part, revision, run_row_id,
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRequest {
    pub agent: String,
    pub text: String,
    pub actor: String,
    pub project_id: Option<String>,
    pub from: Option<String>,
    pub task: bool,
    pub write: bool,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub context: Option<wefton_contracts::proto_vocab::ContextPolicy>,
    pub request_id: Option<String>,
    pub ignore_quota: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunResult {
    pub run_id: String,
    pub state: crate::agent_dispatch::RunState,
    pub reply: Option<String>,
    pub reply_type: Option<wefton_contracts::proto_vocab::MessageType>,
    pub message_id: Option<String>,
}

pub fn run_agent(
    dispatch: &crate::agent_dispatch::AgentDispatch,
    request: &crate::agent_dispatch::RunRequest,
) -> Result<crate::agent_dispatch::RunResult, wefton_foundation::core_error::WeftonError> {
    run::run_agent(dispatch, request)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SayRequest {
    pub agent: String,
    pub text: String,
    pub actor: String,
    pub project_id: Option<String>,
    pub from: Option<String>,
    pub message_type: Option<wefton_contracts::proto_vocab::MessageType>,
    pub request_id: Option<String>,
    pub context: Option<wefton_contracts::proto_vocab::ContextPolicy>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SayResult {
    pub message_id: String,
    pub context_decision: Option<wefton_contracts::proto_vocab::ContextPolicy>,
}

pub fn say_agent(
    dispatch: &crate::agent_dispatch::AgentDispatch,
    request: &crate::agent_dispatch::SayRequest,
) -> Result<crate::agent_dispatch::SayResult, wefton_foundation::core_error::WeftonError> {
    run::say_agent(dispatch, request)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadRequest {
    pub agent: Option<String>,
    pub project_id: Option<String>,
    pub since: Option<u64>,
    pub limit: Option<u64>,
    pub ack: bool,
    pub actor: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxLine {
    pub seq: u64,
    pub message_type: wefton_contracts::proto_vocab::MessageType,
    pub sender: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxPage {
    pub lines: Vec<crate::agent_dispatch::InboxLine>,
    pub next: u64,
}

pub fn read_inbox(
    dispatch: &crate::agent_dispatch::AgentDispatch,
    request: &crate::agent_dispatch::ReadRequest,
) -> Result<crate::agent_dispatch::InboxPage, wefton_foundation::core_error::WeftonError> {
    run::read_inbox(dispatch, request)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueRequest {
    pub agent: String,
    pub actor: String,
    pub project_id: Option<String>,
    pub since: Option<u64>,
    pub limit: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct QueuePage {
    pub messages: Vec<wefton_contracts::proto_envelope::Envelope>,
    pub next_cursor: Option<u64>,
}

pub fn agent_queue(
    dispatch: &crate::agent_dispatch::AgentDispatch,
    request: &crate::agent_dispatch::QueueRequest,
) -> Result<crate::agent_dispatch::QueuePage, wefton_foundation::core_error::WeftonError> {
    run::agent_queue(dispatch, request)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunsRequest {
    pub agent: Option<String>,
    pub project_id: Option<String>,
    pub finalize: Option<String>,
    pub actor: Option<String>,
    pub force: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailurePhase {
    Start,
    Sandbox,
    Runtime,
    Turn,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FailureRecordStatus {
    Complete,
    Incomplete,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastEventView {
    pub event: Option<String>,
    pub at: Option<String>,
    pub phase: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunFailureSummary {
    pub phase: crate::agent_dispatch::FailurePhase,
    pub exit_code: Option<i32>,
    pub exit_code_hex: Option<String>,
    pub exit_code_name: Option<String>,
    pub run_id: String,
    pub log_path: String,
    pub last_event: Option<crate::agent_dispatch::LastEventView>,
    pub message_outcome: String,
    pub write_state: String,
    pub status: crate::agent_dispatch::FailureRecordStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRow {
    pub run_id: String,
    pub agent_id: String,
    pub agent_name: String,
    pub state: crate::agent_dispatch::RunState,
    pub exit: Option<i32>,
    pub held: bool,
    pub request: Option<String>,
    pub reply: Option<String>,
    pub task: Option<String>,
    pub reason_code: Option<String>,
    pub next_step: Option<String>,
    pub log_path: Option<String>,
    pub pid: Option<u32>,
    pub failure_summary: Option<crate::agent_dispatch::RunFailureSummary>,
}

pub fn agent_runs(
    dispatch: &crate::agent_dispatch::AgentDispatch,
    request: &crate::agent_dispatch::RunsRequest,
) -> Result<Vec<crate::agent_dispatch::RunRow>, wefton_foundation::core_error::WeftonError> {
    run::agent_runs(dispatch, request)
}

pub fn finalize_run(
    dispatch: &crate::agent_dispatch::AgentDispatch,
    run_id: &str,
    actor: &str,
    force: bool,
    reason: Option<&str>,
) -> Result<crate::agent_dispatch::RunRow, wefton_foundation::core_error::WeftonError> {
    finalize::finalize_run(dispatch, run_id, actor, force, reason)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunWaitResult {
    pub state: crate::agent_dispatch::RunState,
    pub run_id: String,
    pub exit_code: Option<i32>,
    pub reply: Option<crate::agent_dispatch::RunReply>,
    pub reason_code: Option<String>,
    pub message: Option<String>,
    pub next_step: Option<String>,
    pub withdrawal_reason: Option<String>,
}

pub fn wait_run(
    dispatch: &crate::agent_dispatch::AgentDispatch,
    run_id: &str,
    _timeout: std::time::Duration,
) -> Result<crate::agent_dispatch::RunWaitResult, wefton_foundation::core_error::WeftonError> {
    run::wait_run(dispatch, run_id, _timeout)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestStatus {
    pub request_message_id: Option<String>,
    pub reply_message_id: Option<String>,
    pub task_status: Option<wefton_contracts::proto_vocab::TaskState>,
    pub older_reply: bool,
}

pub fn request_status(
    dispatch: &crate::agent_dispatch::AgentDispatch,
    project_id: &str,
    request_message_id: &str,
    reply: Option<&crate::agent_dispatch::RunReply>,
    older_reply: bool,
) -> Result<crate::agent_dispatch::RequestStatus, wefton_foundation::core_error::WeftonError> {
    run::request_status(dispatch, project_id, request_message_id, reply, older_reply)
}

pub fn dispatch_exit(
    outcome: &Result<crate::agent_dispatch::AskResult, wefton_foundation::core_error::WeftonError>,
) -> crate::agent_dispatch::DispatchExit {
    finalize::dispatch_exit(outcome)
}
