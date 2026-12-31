pub fn default_interrupt_method() -> String {
    crate::xport_native_rpc::codex::TURN_INTERRUPT.to_string()
}

pub fn interrupt_grace_ms() -> u64 {
    5_000
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadSandbox {
    ReadOnly,
    WorkspaceWrite,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverrideSandbox {
    ReadOnly,
    WorkspaceWrite,
    DangerFullAccess,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverrideApproval {
    Untrusted,
    OnRequest,
    Never,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadOverrides {
    pub sandbox: Option<crate::session_rpc::OverrideSandbox>,
    pub approval_policy: Option<crate::session_rpc::OverrideApproval>,
}

#[derive(Clone, PartialEq, Eq)]
pub enum NativeRpcEvidenceContext {
    Full(wefton_contracts::usage_records::RuntimeProbeContextInput),
    Scoped(wefton_execution_ports::transport::ScopedRuntimeProbeContext),
}
impl NativeRpcEvidenceContext {
    fn mode_matches(
        &self,
        request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> bool {
        match self {
            Self::Full(context) => context.mode == request.mode,
            Self::Scoped(context) => context.mode == request.write_access,
        }
    }
    fn model(&self) -> &Option<String> {
        match self {
            Self::Full(context) => &context.model,
            Self::Scoped(context) => &context.model,
        }
    }
    fn effort(&self) -> &Option<String> {
        match self {
            Self::Full(context) => &context.effort,
            Self::Scoped(context) => &context.effort,
        }
    }
    fn scope_matches(&self, scope: &wefton_execution_ports::transport::LaunchScope) -> bool {
        match self {
            Self::Full(_) => true,
            Self::Scoped(context) => &context.scope == scope,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct NativeRpcProtocolProfile {
    pub runtime_id: String,
    pub candidate_id: String,
    pub protocol_id: String,
    pub runtime_version: String,
    pub binary_hash: String,
    pub schema_hash: String,
    pub manifest_revision: String,
    pub evidence_context: NativeRpcEvidenceContext,
    pub evidence_ref: String,
    pub evidence_expires_at: std::time::SystemTime,
    pub required_capabilities: Vec<String>,
}

impl std::fmt::Debug for NativeRpcProtocolProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeRpcProtocolProfile")
            .field("context", &format_args!("<redacted>"))
            .finish()
    }
}

#[derive(Clone)]
pub struct NativeRpcAdmissionInputs {
    pub now: std::time::SystemTime,
    pub caller_context: NativeRpcEvidenceContext,
    pub binary_hash: String,
    pub schema_hash: String,
}

#[derive(Clone, PartialEq, Eq)]
pub struct NativeRpcSessionConfig {
    pub profile: crate::session_rpc::NativeRpcProtocolProfile,
    pub command: String,
    pub argv: Vec<String>,
    pub cwd: std::path::PathBuf,
    pub env: wefton_contracts::child_env::ChildEnvironment,
    pub methods: crate::xport_native_rpc::NativeRpcMethods,
    pub model: Option<String>,
    pub sandbox: crate::session_rpc::ThreadSandbox,
    pub approval_policy: String,
    pub ephemeral: bool,
    pub effort: Option<String>,
    pub instructions: Option<String>,
    pub thread_overrides: Option<crate::session_rpc::ThreadOverrides>,
    pub resume_session_id: Option<String>,
    pub admitted: crate::session_rpc::ReviewedCodexIdentity,
}

impl std::fmt::Debug for NativeRpcSessionConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeRpcSessionConfig")
            .field("config", &format_args!("<redacted>"))
            .finish()
    }
}

pub fn native_rpc_can_steer(config: &crate::session_rpc::NativeRpcSessionConfig) -> bool {
    config
        .methods
        .steer
        .as_ref()
        .is_some_and(|method| !method.is_empty())
}

#[path = "session_rpc_lifecycle.rs"]
mod lifecycle;
#[path = "session_rpc_turn.rs"]
mod turn;

#[cfg(test)]
pub(crate) mod tests;
mod transport;

pub(crate) use transport::ReviewedCodec;
pub(crate) use transport::invalid_request;
pub(crate) use transport::reviewed_codex_registry;
pub(crate) use transport::validate_native_rpc_config;

use transport::native_rpc_error;
#[cfg(test)]
use transport::native_rpc_unverified;
use transport::open_native_rpc_transport_with_registry;

struct NativeSession {
    verified_progress: bool,
    driver: std::sync::Arc<dyn crate::xport_native_rpc::NativeRpcDriver>,
    turn_lock: std::sync::Mutex<()>,
    token_total: std::sync::Mutex<Option<[Option<u64>; 4]>>,
    state: std::sync::Mutex<lifecycle::State>,
    changed: std::sync::Condvar,
    closed: std::sync::Mutex<
        Option<
            Result<
                wefton_contracts::platform_tree_records::TreeCloseResult,
                wefton_foundation::core_error::WeftonError,
            >,
        >,
    >,
    failure: std::sync::Arc<std::sync::Mutex<Option<wefton_foundation::core_error::WeftonError>>>,
    stderr: std::sync::Arc<std::sync::Mutex<transport::StderrTail>>,
}

pub struct NativeRpcTransport {
    _held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
    _process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    _parent_env: wefton_contracts::child_env::ChildEnvironment,
    _config: crate::session_rpc::NativeRpcSessionConfig,
    _sessions: std::sync::Mutex<std::collections::BTreeMap<String, std::sync::Arc<NativeSession>>>,
    _orphans: std::sync::Mutex<Vec<std::sync::Arc<dyn crate::xport_native_rpc::NativeRpcDriver>>>,
    _admission: NativeRpcAdmissionInputs,
    #[cfg(test)]
    _fixture_codec: bool,
    _clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
    runtime_model_id: Option<String>,
    verified_progress: bool,
}

impl NativeRpcTransport {
    /// Test seam only: production transports always observe item notifications
    /// (the default), so no factory may route a build feature into this flag.
    #[doc(hidden)]
    pub fn with_item_observation_for_tests(mut self, enabled: bool) -> Self {
        self.verified_progress = enabled;
        self
    }
    pub fn with_runtime_model_id(mut self, model_id: Option<String>) -> Self {
        self.runtime_model_id = model_id;
        self
    }
}

pub fn open_native_rpc_transport(
    _process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    _parent_env: wefton_contracts::child_env::ChildEnvironment,
    _held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
    config: crate::session_rpc::NativeRpcSessionConfig,
    _admission: &crate::session_rpc::NativeRpcAdmissionInputs,
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> Result<crate::session_rpc::NativeRpcTransport, wefton_foundation::core_error::WeftonError> {
    let methods = config.methods.clone();
    let admitted = config.admitted.clone();
    let registry = reviewed_codex_registry(&methods, &admitted);
    open_native_rpc_transport_with_registry(
        _process,
        _parent_env,
        _held,
        config,
        _admission,
        &registry,
        clock,
    )
}

#[cfg(test)]
fn fixture_codex_registry(config: &NativeRpcSessionConfig) -> [ReviewedCodec<'_>; 1] {
    [ReviewedCodec {
        protocol_id: "openai.codex.app-server.v2",
        runtime_version: "fixture-version",
        schema_hash: "fake-test-schema",
        methods: &config.methods,
    }]
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn open_fixture_transport(
    process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    env: wefton_contracts::child_env::ChildEnvironment,
    held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
    config: NativeRpcSessionConfig,
    admission: &NativeRpcAdmissionInputs,
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> Result<NativeRpcTransport, wefton_foundation::core_error::WeftonError> {
    let methods = config.methods.clone();
    let registry = [ReviewedCodec {
        protocol_id: "openai.codex.app-server.v2",
        runtime_version: "fixture-version",
        schema_hash: "fake-test-schema",
        methods: &methods,
    }];
    open_native_rpc_transport_with_registry(process, env, held, config, admission, &registry, clock)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewedCodexIdentity {
    pub runtime_id: &'static str,
    pub runtime_version: &'static str,
    pub binary_hash: &'static str,
    pub linux_code_mode_host_hash: &'static str,
    pub linux_bwrap_hash: &'static str,
    pub linux_rg_hash: &'static str,
    pub nested_gate_helpers: Vec<&'static str>,
    pub schema_hash: &'static str,
}

pub const CODEC_SCHEMA_HASH: &str =
    "sha256:7fc7cd4b53cf2f9cb01e3d6898eccf8d0ee2f1fa18c7111b452795373599d3f3";

pub fn reviewed_codex_identity() -> ReviewedCodexIdentity {
    let unresolved = || crate::runtime_identity::unresolved_identity("openai.codex");
    let Ok(releases) = serde_json::from_str::<serde_json::Value>(include_str!(
        "../../artifacts/data/reviewed_releases.json"
    )) else {
        return unresolved();
    };
    let Some(version) = releases
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["runtime_id"] == "openai.codex"))
        .and_then(|row| row["version"].as_str())
    else {
        return unresolved();
    };
    let Ok(floor) = wefton_contracts::runtime_list::production_floor() else {
        return unresolved();
    };
    let Some(block) = floor.block("openai.codex") else {
        return unresolved();
    };
    let Ok(Some(row)) = block.row_by_version(version, "linux", "x86_64") else {
        return unresolved();
    };
    let resolved = wefton_contracts::runtime_list::resolve::ResolvedIdentity {
        runtime_id: block.runtime_id.clone(),
        protocol_id: block.protocol_id.clone(),
        version: version.into(),
        admission: wefton_contracts::runtime_list::resolve::AdmissionKind::Signed,
        executable_sha256: row.executable.sha256.clone(),
        executable_relpath: row.executable.relpath.clone(),
        helpers: row.helpers.clone(),
        egress_hosts: row.egress_hosts.clone(),
        evidence_verifiable: true,
    };
    crate::runtime_identity::identity_from_resolved(&resolved)
}
