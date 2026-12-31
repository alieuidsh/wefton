#[derive(Clone)]
pub struct InboxWatcher {
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
}

pub fn inbox_watcher(
    _state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> crate::inbox_watch::InboxWatcher {
    todo!("S05:spec-tasks-messages.md:319")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxWaitRequest {
    pub agent_id: String,
    pub project_id: Option<String>,
    pub poll_ms: u64,
    pub timeout_min: u64,
    pub since_seq: Option<u64>,
}

pub fn default_inbox_poll_ms() -> u64 {
    todo!("S05:spec-tasks-messages.md:319")
}

pub fn default_inbox_timeout_min() -> u64 {
    todo!("S05:spec-tasks-messages.md:319")
}

#[derive(Debug, Clone, PartialEq)]
pub struct InboxWaitResult {
    pub timeout: bool,
    pub messages: Vec<crate::msg_send::MessageRecord>,
}

pub fn wait_for_inbox(
    _watcher: &crate::inbox_watch::InboxWatcher,
    _request: &crate::inbox_watch::InboxWaitRequest,
) -> Result<crate::inbox_watch::InboxWaitResult, wefton_foundation::core_error::WeftonError> {
    todo!("S05:spec-tasks-messages.md:319")
}
