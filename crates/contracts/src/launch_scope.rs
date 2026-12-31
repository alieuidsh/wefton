#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeWriteAccess {
    Read,
    Write,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchScope {
    pub project_id: String,
    pub agent_id: String,
    pub session_id: String,
    pub mode: RuntimeWriteAccess,
}
