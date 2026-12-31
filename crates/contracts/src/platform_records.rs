pub fn interface_revision() -> String {
    "S15-IF-2".to_string()
}

pub fn schema_version() -> u32 {
    1
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformScope {
    pub os: String,
    pub user_identity: String,
    pub data_dir_identity: String,
    pub project_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformErrorClass {
    InvalidInput,
    Unsupported,
    MissingComponent,
    PolicyDenied,
    AuthDenied,
    Conflict,
    IntegrityFailed,
    IoError,
    Deadline,
    Cancelled,
    Unconfirmed,
}

pub fn platform_error_class_wire(class: &PlatformErrorClass) -> &'static str {
    match class {
        PlatformErrorClass::InvalidInput => "invalid_input",
        PlatformErrorClass::Unsupported => "unsupported",
        PlatformErrorClass::MissingComponent => "missing_component",
        PlatformErrorClass::PolicyDenied => "policy_denied",
        PlatformErrorClass::AuthDenied => "auth_denied",
        PlatformErrorClass::Conflict => "conflict",
        PlatformErrorClass::IntegrityFailed => "integrity_failed",
        PlatformErrorClass::IoError => "io_error",
        PlatformErrorClass::Deadline => "deadline",
        PlatformErrorClass::Cancelled => "cancelled",
        PlatformErrorClass::Unconfirmed => "unconfirmed",
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlatformError {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub class: crate::platform_records::PlatformErrorClass,
    pub reason_code: String,
    pub retryable: bool,
    pub phase: String,
    pub deadline_exceeded: bool,
    pub owned_identity: Option<crate::platform_records::OwnedIdentity>,
    pub message_key: String,
    pub message_args: std::collections::BTreeMap<String, wefton_foundation::core_error::JsonValue>,
    pub remedy_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnedIdentity {
    Work(Box<crate::platform_tree_records::WorkIdentity>),
    Tree(Box<crate::platform_tree_records::ProcessTreeIdentity>),
    Operation(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClockEvidence {
    Verified,
    Unconfirmed,
    VerifiedWithBaseline {
        boot_identity: String,
        source: String,
        sampled_utc: std::time::SystemTime,
        awake_ms: u64,
        suspend_inclusive_ms: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlatformDeadline {
    pub operation_id: String,
    pub phase: String,
    pub remaining_ms: u64,
    pub absolute_not_after_utc: Option<std::time::SystemTime>,
    pub clock_evidence: crate::platform_records::ClockEvidence,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendIntegrationIdentity {
    pub backend_id: String,
    pub sdk_or_helper_version: String,
    pub policy_contract_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OsVersionEvidence {
    pub major: Option<u32>,
    pub minor: Option<u32>,
    pub build: Option<u32>,
    pub revision: Option<u32>,
    pub architecture: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendProbeStatus {
    Supported,
    Unsupported,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InteractiveSessionStatus {
    Present,
    Absent,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnforcementCapabilityLevel {
    Native,
    Partial,
    Absent,
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuJobContainerSemantic {
    ResolvedImage,
    HardenedDetached,
    ApprovedLabeledMounts,
    OwnerInitialization,
    ContainerOnly,
    GpuAvailability,
    DeviceRestriction,
    SoftSelection,
    SoftAcknowledgement,
    LaunchRevalidation,
    OwnedCleanup,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnforcementCapabilityEvidence {
    pub name: String,
    pub level: crate::platform_records::EnforcementCapabilityLevel,
    pub evidence_ref: String,
    pub preserved_gpu_semantics: Vec<crate::platform_records::GpuJobContainerSemantic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendProbeRequest {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub required_capabilities: Vec<String>,
    pub integration_identity: crate::platform_records::BackendIntegrationIdentity,
    pub deadline: crate::platform_records::PlatformDeadline,
    pub cancel_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendProbeResult {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub status: crate::platform_records::BackendProbeStatus,
    pub backend_id: String,
    pub observed_integration: Option<crate::platform_records::BackendIntegrationIdentity>,
    pub os_version: Option<crate::platform_records::OsVersionEvidence>,
    pub interactive_session: crate::platform_records::InteractiveSessionStatus,
    pub capabilities: Vec<crate::platform_records::EnforcementCapabilityEvidence>,
    pub observed_at: std::time::SystemTime,
    pub fix_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnControlAvailability {
    Available,
    Unavailable,
    Unverified,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BackendSpawnRequest {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub work: crate::platform_tree_records::WorkIdentity,
    pub parent_tree: Option<crate::platform_tree_records::ProcessTreeIdentity>,
    pub version: crate::platform_policy_records::LaunchVersionIdentity,
    pub lease: crate::platform_policy_records::InstallationLease,
    pub policy: crate::platform_policy_records::EffectivePolicy,
    pub profile_ref: String,
    pub runtime_id: String,
    pub mode: String,
    pub argv_template_ref: String,
    pub transient_input_ref: String,
    pub deadline: crate::platform_records::PlatformDeadline,
    pub cancel_ref: String,
    /// Selected-account login reference copied from the runtime open request
    /// `None` on the legacy single-login path. The retained
    /// backends resolve it through the shared
    /// `wefton_transports::account_login` helper and launch the container
    /// with that login; an unknown reference fails closed before spawning.
    pub account_login_ref: Option<String>,
    /// Model and effort the one start core chose, copied from the runtime
    /// open request. The model is the program's own id (made only by the
    /// one resolver); `None` names the shipped profile default at the
    /// outer spawn. One-shot launches (Muse, agy) render them into the
    /// program's argv; other launches ignore them. A `None` effort renders
    /// no level flag: rows that offer no level launch without one.
    pub model: Option<crate::wire_model::WireModelId>,
    pub effort: Option<String>,
    /// Real session UUID for retained one-shot runtimes that resume on disk
    /// (Muse `--session-id`). `None` for other runtimes or non-resumed launches.
    pub session_id: Option<String>,
    /// When `true` and `session_id` is `Some`, pass on-launch context
    /// compaction flags (Muse `--context-compaction-*`).
    pub compact: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartedTree {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub work: crate::platform_tree_records::WorkIdentity,
    pub tree: crate::platform_tree_records::ProcessTreeIdentity,
    pub selected_version: crate::platform_policy_records::LaunchVersionIdentity,
    pub effective_policy_revision: u64,
    pub stdio_refs: Vec<String>,
    pub spawn_control_ref: Option<String>,
    pub spawn_control_availability: crate::platform_records::SpawnControlAvailability,
    pub started_at: std::time::SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingPlatformOperation {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub operation_id: String,
    pub poll_route: String,
    pub reconcile_route: String,
    pub attempt_id: String,
    pub deadline: crate::platform_records::PlatformDeadline,
    pub last_owned_identity: Option<crate::platform_records::OwnedIdentity>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum BackendLaunchResult {
    Started(Box<crate::platform_records::StartedTree>),
    Attached(Box<crate::platform_records::StartedTree>),
    Refused(Box<crate::platform_records::PlatformError>),
    Pending(Box<crate::platform_records::PendingPlatformOperation>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkApplyRequest {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub policy_revision: u64,
    pub tree: crate::platform_tree_records::ProcessTreeIdentity,
    pub deadline: crate::platform_records::PlatformDeadline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoundedExecRequest {
    pub interface_revision: String,
    pub schema_version: u32,
    pub request_id: String,
    pub scope: crate::platform_records::PlatformScope,
    pub reason_code: String,
    pub tree: crate::platform_tree_records::ProcessTreeIdentity,
    pub operation_id: String,
    pub deadline: crate::platform_records::PlatformDeadline,
}
