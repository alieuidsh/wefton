#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageType {
    Info,
    Question,
    Answer,
    TaskAssign,
    TaskResult,
    ReviewRequest,
    ReviewResult,
    Blocker,
    ApprovalRequest,
    Cancel,
    Heartbeat,
    Handoff,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessagePriority {
    Low,
    Normal,
    High,
    Urgent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextPolicy {
    Continue,
    Compact,
    Fresh,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryState {
    Queued,
    Routed,
    Injected,
    Acknowledged,
    Failed,
    Expired,
    Withdrawn,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryTransition {
    pub from: crate::proto_vocab::DeliveryState,
    pub to: crate::proto_vocab::DeliveryState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapabilityLevel {
    Native,
    Emulated,
    Unsupported,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginCategory {
    AgentRuntime,
    ModelProvider,
    Transport,
    Tool,
    Frontend,
    McpConnector,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginState {
    Discovered,
    TrustReview,
    Installed,
    Unconfigured,
    AuthRequired,
    Probed,
    Ready,
    Draining,
    Disabled,
    Removed,
    Incompatible,
    Quarantined,
    Updating,
    Failed,
    UnsupportedOs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskState {
    Pending,
    Ready,
    Assigned,
    InProgress,
    Reported,
    Verified,
    Done,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApprovalDecision {
    Pending,
    Approved,
    Denied,
    Expired,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HumanApprovalAction {
    SecretsAccess,
    ProtectedBranchMerge,
    ProductionDeployment,
    DestructiveMigration,
    NetworkEgress,
    FileDelete,
}

pub fn schema_version() -> String {
    "1.0".to_string()
}

pub fn delivery_transitions() -> Vec<crate::proto_vocab::DeliveryTransition> {
    use crate::proto_vocab::DeliveryState as S;
    vec![
        crate::proto_vocab::DeliveryTransition {
            from: S::Queued,
            to: S::Routed,
        },
        crate::proto_vocab::DeliveryTransition {
            from: S::Queued,
            to: S::Failed,
        },
        crate::proto_vocab::DeliveryTransition {
            from: S::Queued,
            to: S::Expired,
        },
        crate::proto_vocab::DeliveryTransition {
            from: S::Queued,
            to: S::Withdrawn,
        },
        crate::proto_vocab::DeliveryTransition {
            from: S::Routed,
            to: S::Injected,
        },
        crate::proto_vocab::DeliveryTransition {
            from: S::Routed,
            to: S::Failed,
        },
        crate::proto_vocab::DeliveryTransition {
            from: S::Routed,
            to: S::Expired,
        },
        crate::proto_vocab::DeliveryTransition {
            from: S::Routed,
            to: S::Withdrawn,
        },
        crate::proto_vocab::DeliveryTransition {
            from: S::Injected,
            to: S::Acknowledged,
        },
        crate::proto_vocab::DeliveryTransition {
            from: S::Injected,
            to: S::Failed,
        },
        crate::proto_vocab::DeliveryTransition {
            from: S::Injected,
            to: S::Queued,
        },
    ]
}
