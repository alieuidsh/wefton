#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntakeDecision;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedService;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerTransport {
    Stdio,
    Http,
    Sse,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntakeState {
    Pending,
    Approved,
    Denied,
    Expired,
    Revoked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerEgress {
    pub allow_hosts: Vec<String>,
    pub allow_ports: Vec<u16>,
    pub max_bytes_per_call: u64,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ServerCatalogEntry {
    pub name: String,
    pub purpose: String,
    pub transport: crate::intake::ServerTransport,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub env_names: Vec<String>,
    pub tools: Vec<String>,
    pub egress: Option<crate::intake::ServerEgress>,
    pub decision: crate::intake::IntakeState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntakeKind {
    Skill,
    McpServer,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillIntakeProposal {
    pub name: String,
    pub purpose: String,
    pub description: Option<String>,
    pub source: Option<String>,
}

/// What a tool server may do with the project of the turn it serves.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProjectAccess {
    #[default]
    None,
    Read,
    /// Also write, in the turn's own worktree only.
    Write,
}

impl ProjectAccess {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Read => "read",
            Self::Write => "write",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Self::None, Self::Read, Self::Write]
            .into_iter()
            .find(|access| access.as_str() == text)
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct McpServerProposal {
    pub name: String,
    pub purpose: String,
    pub transport: crate::intake::ServerTransport,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub url: Option<String>,
    pub env_names: Vec<String>,
    pub tools: Vec<String>,
    /// The server may reach the network, where the project allows it.
    pub network: bool,
    pub project: crate::intake::ProjectAccess,
}

impl std::fmt::Debug for ServerCatalogEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerCatalogEntry")
            .field("name", &self.name)
            .field("purpose", &self.purpose)
            .field("transport", &self.transport)
            .field("command", &self.command)
            .field("args", &self.args)
            .field("url", &format_args!("<redacted>"))
            .field("env_names", &self.env_names)
            .field("tools", &self.tools)
            .field("egress", &self.egress)
            .field("decision", &self.decision)
            .finish()
    }
}

impl std::fmt::Debug for McpServerProposal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpServerProposal")
            .field("name", &self.name)
            .field("purpose", &self.purpose)
            .field("transport", &self.transport)
            .field("command", &self.command)
            .field("args", &self.args)
            .field("url", &format_args!("<redacted>"))
            .field("env_names", &self.env_names)
            .field("tools", &self.tools)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntakeProposal {
    Skill(crate::intake::SkillIntakeProposal),
    McpServer(crate::intake::McpServerProposal),
}

pub trait IntakeService: Send + Sync {
    fn intake_decision(
        &self,
        _candidate_id: &str,
    ) -> Result<crate::intake::IntakeDecision, wefton_foundation::core_error::WeftonError>;
    fn server_catalog(
        &self,
        _project_id: &str,
    ) -> Result<Vec<crate::intake::ServerCatalogEntry>, wefton_foundation::core_error::WeftonError>;
    fn open_authorized_service(
        &self,
        _decision: &crate::intake::IntakeDecision,
    ) -> Result<crate::intake::AuthorizedService, wefton_foundation::core_error::WeftonError>;
    fn propose(
        &self,
        _project_id: &str,
        _actor: &str,
        _proposal: &crate::intake::IntakeProposal,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn decide(
        &self,
        _kind: crate::intake::IntakeKind,
        _id: &str,
        _principal: &str,
        _decision: crate::intake::IntakeState,
        _rationale: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn revoke(
        &self,
        _kind: crate::intake::IntakeKind,
        _id: &str,
        _principal: &str,
        _rationale: Option<&str>,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn replay(
        &self,
        _kind: crate::intake::IntakeKind,
        _project_id: &str,
        _actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn list(
        &self,
        _kind: crate::intake::IntakeKind,
        _project_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>;
    fn issue_agent_token(
        &self,
        _project_id: &str,
        _agent_id: &str,
        _ttl_seconds: u64,
    ) -> Result<String, wefton_foundation::core_error::WeftonError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectScope {
    pub project_id: Option<String>,
    pub task_id: Option<String>,
    pub workspace_root: Option<std::path::PathBuf>,
    pub workspace_identity: Option<String>,
    pub resource: Option<String>,
    pub runtime_id: Option<String>,
    pub plugin_id: Option<String>,
    pub run_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectEvidence {
    pub decision_id: String,
    pub principal: String,
    pub operation: String,
    pub scope: crate::intake::EffectScope,
    pub authorization_revision: u64,
}

pub trait SessionRunVerifier: Send + Sync {
    fn issue(
        &self,
        principal: &str,
        scope: &EffectScope,
    ) -> Result<EffectEvidence, wefton_foundation::core_error::WeftonError>;
    fn with_verified_run(
        &self,
        evidence: &EffectEvidence,
        principal: &str,
        scope: &EffectScope,
        effect: &mut dyn FnMut() -> Result<(), wefton_foundation::core_error::WeftonError>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
}

pub trait EffectAuthorization: Send + Sync {
    fn authorize_effect(
        &self,
        _principal: &str,
        _operation: &str,
        _scope: &crate::intake::EffectScope,
    ) -> Result<crate::intake::EffectEvidence, wefton_foundation::core_error::WeftonError>;
    fn with_effect(
        &self,
        _evidence: &crate::intake::EffectEvidence,
        _principal: &str,
        _operation: &str,
        _scope: &crate::intake::EffectScope,
        _effect: &mut dyn FnMut() -> Result<(), wefton_foundation::core_error::WeftonError>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn with_native_writer(
        &self,
        _evidence: &crate::intake::EffectEvidence,
        _principal: &str,
        _scope: &crate::intake::EffectScope,
        _read_scopes: &[crate::intake::EffectScope],
        _spawn: &mut dyn FnMut() -> Result<
            wefton_contracts::platform_tree_records::ProcessTreeIdentity,
            wefton_foundation::core_error::WeftonError,
        >,
    ) -> Result<
        wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        wefton_foundation::core_error::WeftonError,
    >;
}
