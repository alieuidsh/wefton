#[derive(Clone)]
pub struct MessageQuery {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    _tokens: std::sync::Arc<dyn wefton_feature_ports::usage_reading::TokenSource>,
}

impl MessageQuery {
    pub(crate) fn global_state(
        &self,
    ) -> &std::sync::Arc<dyn wefton_state_ports::store::StatePorts> {
        &self._state
    }

    pub(crate) fn scoped(
        &self,
        project_id: &str,
    ) -> Result<MessageQuery, wefton_foundation::core_error::WeftonError> {
        Ok(self.with_state(crate::project_scope::scoped_state(
            &self._state,
            project_id,
        )?))
    }

    pub(crate) fn with_state(
        &self,
        state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    ) -> MessageQuery {
        MessageQuery {
            _state: state,
            ..self.clone()
        }
    }
}

pub fn message_query(
    state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    agents: std::sync::Arc<dyn wefton_feature_ports::agents::AgentService>,
    tokens: std::sync::Arc<dyn wefton_feature_ports::usage_reading::TokenSource>,
) -> crate::msg_query::MessageQuery {
    inbox::message_query(state, agents, tokens)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageCategory {
    Action,
    Notice,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InboxEntry {
    pub record: crate::msg_send::MessageRecord,
    pub category: crate::msg_query::MessageCategory,
    pub from_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InboxPage {
    pub messages: Vec<crate::msg_query::InboxEntry>,
    pub next_cursor: u64,
}

pub fn inbox_default_limit() -> u32 {
    50
}

pub fn inbox_max_limit() -> u32 {
    200
}

pub fn inbox(
    query: &crate::msg_query::MessageQuery,
    agent_id: &str,
    cursor: u64,
    limit: u32,
) -> Result<crate::msg_query::InboxPage, wefton_foundation::core_error::WeftonError> {
    inbox::inbox_page(query, agent_id, cursor, limit, false, None)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WithdrawRefusal {
    NotSender,
    NotAuthorized,
    NotWithdrawable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueItem {
    pub id: String,
    pub from: String,
    pub message_type: wefton_contracts::proto_vocab::MessageType,
    pub status: wefton_contracts::proto_vocab::DeliveryState,
    pub seq: u64,
    pub consuming: bool,
    pub may_withdraw: bool,
    pub withdraw_reason: Option<crate::msg_query::WithdrawRefusal>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuePage {
    pub agent_id: String,
    pub items: Vec<crate::msg_query::QueueItem>,
    pub next_cursor: u64,
}

pub fn queue(
    query: &crate::msg_query::MessageQuery,
    agent_id: &str,
    actor: &str,
    cursor: u64,
    limit: u32,
) -> Result<crate::msg_query::QueuePage, wefton_foundation::core_error::WeftonError> {
    inbox::queue_page(query, agent_id, actor, cursor, limit)
}

#[derive(Debug, Clone, PartialEq)]
pub struct MessageStatus {
    pub record: crate::msg_send::MessageRecord,
    pub run_id: Option<String>,
    pub reply_message_id: Option<String>,
    pub reply_refusals: Vec<wefton_foundation::core_error::JsonValue>,
}

pub fn request_reply(
    store: &dyn wefton_state_ports::store::StorePort,
    project_id: &str,
    message_id: &str,
) -> Result<(Option<String>, bool), wefton_foundation::core_error::WeftonError> {
    inbox::request_reply(store, project_id, message_id)
}

pub fn message_status(
    query: &crate::msg_query::MessageQuery,
    message_id: &str,
) -> Result<crate::msg_query::MessageStatus, wefton_foundation::core_error::WeftonError> {
    inbox::message_status(query, message_id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestEntry {
    pub id: String,
    pub message_type: wefton_contracts::proto_vocab::MessageType,
    pub seq: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DigestRow {
    pub task_id: Option<String>,
    pub task: Option<String>,
    pub worker: String,
    pub worker_name: Option<String>,
    pub latest: Option<crate::msg_query::DigestEntry>,
    pub open: Vec<crate::msg_query::DigestEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageNoticeRow {
    pub id: String,
    pub seq: u64,
    pub task_id: Option<String>,
    pub from: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxDigest {
    pub project_id: String,
    pub agent_id: String,
    pub rows: Vec<crate::msg_query::DigestRow>,
    pub usage_notices: Vec<crate::msg_query::UsageNoticeRow>,
}

pub fn inbox_digest(
    query: &crate::msg_query::MessageQuery,
    agent_id: &str,
    project_id: Option<&str>,
) -> Result<crate::msg_query::InboxDigest, wefton_foundation::core_error::WeftonError> {
    inbox::inbox_digest(query, agent_id, project_id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArtifactFreshness {
    Current,
    Stale,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewArtifactView {
    pub head: Option<String>,
    pub current: Option<bool>,
    pub status: crate::msg_query::ArtifactFreshness,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewerView {
    pub id: String,
    pub name: Option<String>,
    pub verdict: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskReviewView {
    pub status: String,
    pub reviewer: Option<crate::msg_query::ReviewerView>,
    pub artifact: Option<crate::msg_query::ReviewArtifactView>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskTokenGroup {
    pub key: Option<String>,
    pub totals: wefton_usage_rules::aggregate::TokenTotals,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskTokenTurn {
    pub at: Option<std::time::SystemTime>,
    pub agent_id: Option<String>,
    pub task_id: Option<String>,
    pub model: Option<String>,
    pub tokens: Option<wefton_contracts::usage_records::TokenCounters>,
    pub unknown: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskTokenUsage {
    pub coverage: wefton_contracts::usage_records::TokenIntervalCoverage,
    pub reasons: Vec<String>,
    pub totals: wefton_usage_rules::aggregate::TokenTotals,
    pub by_agent: Vec<crate::msg_query::TaskTokenGroup>,
    pub by_model: Vec<crate::msg_query::TaskTokenGroup>,
    pub turns: Vec<crate::msg_query::TaskTokenTurn>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TaskView {
    pub task: crate::task_lifecycle::TaskRecord,
    pub review: crate::msg_query::TaskReviewView,
    pub token_usage: crate::msg_query::TaskTokenUsage,
}

pub fn task_view(
    query: &crate::msg_query::MessageQuery,
    task_id: &str,
) -> Result<crate::msg_query::TaskView, wefton_foundation::core_error::WeftonError> {
    views::task_view(query, task_id)
}

pub fn task_views(
    query: &crate::msg_query::MessageQuery,
    project_id: &str,
) -> Result<Vec<crate::msg_query::TaskView>, wefton_foundation::core_error::WeftonError> {
    views::task_views(query, project_id)
}

mod inbox;
mod views;
