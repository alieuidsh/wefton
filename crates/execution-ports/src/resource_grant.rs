use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;
use wefton_contracts::platform_tree_records::ProcessTreeIdentity;
use wefton_contracts::stall_zero::ResourceKind;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub const BROKER_SOCKET: &str = "/run/wefton-resource/broker.sock";
pub const BROKER_CLI: &str = "/run/wefton-resource/bin/wefton";
pub const BROKER_CLI_DIR: &str = "/run/wefton-resource/bin";
pub const GRANT_DECISION_MAX_MS: u64 = 120_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantScopeV1 {
    pub project: String,
    pub dispatch_id: String,
    pub generation: u64,
    pub resource: ResourceKind,
    pub seat: String,
    pub build_class: String,
    pub authority: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantRequestV1 {
    pub scope: GrantScopeV1,
    pub call_id: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct GrantLeaseToken(String);

impl GrantLeaseToken {
    pub fn from_controller(value: String) -> Self {
        Self(value)
    }

    pub fn for_controller(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantRefusalV1 {
    pub code: String,
    pub authority: String,
    pub action: String,
}

pub enum GrantDecisionV1 {
    Granted {
        lease: GrantLeaseToken,
        expires_at: SystemTime,
    },
    Denied(GrantRefusalV1),
    Unavailable {
        code: String,
        action: String,
    },
}

pub struct GrantUseV1 {
    pub scope: GrantScopeV1,
    pub lease: GrantLeaseToken,
    pub use_id: String,
    pub action: String,
}

pub enum GrantUseOutcomeV1 {
    Started { job_ref: String },
    Refused(GrantRefusalV1),
    Unavailable { code: String, action: String },
}

pub struct GrantReleaseV1 {
    pub scope: GrantScopeV1,
    pub lease: GrantLeaseToken,
    pub release_id: String,
}

pub enum ReleaseOutcomeV1 {
    Released,
    AlreadyReleased,
    AlreadyConsumed,
    Unavailable { code: String, action: String },
}

pub trait GrantAdapter: Send + Sync {
    fn request(&self, request: GrantRequestV1, deadline: SystemTime) -> GrantDecisionV1;
    fn consume(&self, request: GrantUseV1, deadline: SystemTime) -> GrantUseOutcomeV1;
    fn release(&self, request: GrantReleaseV1, deadline: SystemTime) -> ReleaseOutcomeV1;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrokerOperation {
    Require,
    Consume,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokerCallV1 {
    pub nonce: String,
    pub operation: BrokerOperation,
    pub resource: ResourceKind,
    pub action: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrokerOutcomeV1 {
    Available,
    Started { job_ref: String },
    Refused(GrantRefusalV1),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokerReplyV1 {
    pub nonce: String,
    pub outcome: BrokerOutcomeV1,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrokerBindingV1 {
    pub scope: GrantScopeV1,
}

#[derive(Clone, PartialEq, Eq)]
pub struct ResourceLaunchBinding {
    pub broker: BrokerBindingV1,
    pub pinned_socket: PathBuf,
    pub socket_identity: String,
}

pub type BrokerHandler = dyn Fn(BrokerCallV1) -> BrokerReplyV1 + Send + Sync;

pub trait ResourceBrokerPort: Send + Sync {
    fn open(
        &self,
        binding: BrokerBindingV1,
        handler: Arc<BrokerHandler>,
        deadline: SystemTime,
    ) -> Result<BrokerSession, WeftonError>;
}

pub trait BrokerSessionPort: Send + Sync {
    fn launch_binding(&self) -> &ResourceLaunchBinding;
    fn bind_tree(&self, identity: &ProcessTreeIdentity) -> Result<(), WeftonError>;
    fn revoke(&self);
}

pub struct BrokerSession(Box<dyn BrokerSessionPort>);

impl BrokerSession {
    pub fn new(port: Box<dyn BrokerSessionPort>) -> Self {
        Self(port)
    }

    pub fn launch_binding(&self) -> &ResourceLaunchBinding {
        self.0.launch_binding()
    }

    pub fn bind_tree(&self, identity: &ProcessTreeIdentity) -> Result<(), WeftonError> {
        self.0.bind_tree(identity)
    }

    pub fn revoke(&self) {
        self.0.revoke();
    }
}

impl Drop for BrokerSession {
    fn drop(&mut self) {
        self.revoke();
    }
}

#[derive(Default, Clone)]
pub struct ResourcePorts {
    ports: Option<(Arc<dyn GrantAdapter>, Arc<dyn ResourceBrokerPort>)>,
    preflight: Option<Preflight>,
    actions: Option<Vec<String>>,
}

pub struct RuntimeGrant {
    pub adapter: Arc<dyn GrantAdapter>,
    pub broker: Arc<dyn ResourceBrokerPort>,
    pub actions: Vec<String>,
}

#[derive(Clone)]
struct Preflight {
    adapter: Arc<dyn GrantAdapter>,
    seat: String,
    build_class: String,
    authority: String,
}

impl ResourcePorts {
    pub fn new(grant: Arc<dyn GrantAdapter>, broker: Arc<dyn ResourceBrokerPort>) -> Self {
        Self {
            ports: Some((grant, broker)),
            preflight: None,
            actions: None,
        }
    }

    pub fn with_preflight(
        adapter: Arc<dyn GrantAdapter>,
        seat: String,
        build_class: String,
        authority: String,
    ) -> Self {
        Self {
            ports: None,
            preflight: Some(Preflight {
                adapter,
                seat,
                build_class,
                authority,
            }),
            actions: None,
        }
    }

    pub fn with_broker(mut self, broker: Arc<dyn ResourceBrokerPort>) -> Self {
        if let Some(preflight) = &self.preflight {
            self.ports = Some((preflight.adapter.clone(), broker));
        }
        self
    }

    pub fn with_runtime_actions(mut self, actions: Option<Vec<String>>) -> Self {
        self.actions = actions;
        self
    }

    pub fn runtime_grant(&self) -> Option<RuntimeGrant> {
        let (adapter, broker) = self.ports.as_ref()?;
        Some(RuntimeGrant {
            adapter: adapter.clone(),
            broker: broker.clone(),
            actions: self.actions.clone()?,
        })
    }

    pub fn preflight(
        &self,
        dispatch: &wefton_contracts::stall_zero::DispatchV1,
    ) -> Option<(&dyn GrantAdapter, GrantScopeV1)> {
        let preflight = self.preflight.as_ref()?;
        Some((
            preflight.adapter.as_ref(),
            GrantScopeV1 {
                project: dispatch.project.clone(),
                dispatch_id: dispatch.dispatch_id.clone(),
                generation: dispatch.generation,
                resource: dispatch.grant_requirement?,
                seat: preflight.seat.clone(),
                build_class: preflight.build_class.clone(),
                authority: preflight.authority.clone(),
            },
        ))
    }

    pub fn require(&self) -> Result<(&dyn GrantAdapter, &dyn ResourceBrokerPort), WeftonError> {
        self.ports
            .as_ref()
            .map(|(grant, broker)| (grant.as_ref(), broker.as_ref()))
            .ok_or_else(resource_unavailable)
    }
}

pub(crate) fn resource_unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "resource binding unavailable".into(),
        details: [(
            "reason".into(),
            JsonValue::String("windows_grant_unavailable".into()),
        )]
        .into(),
    }
}
