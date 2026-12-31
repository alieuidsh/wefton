pub fn acp_protocol_version() -> u32 {
    1
}

/// JSON-RPC error code that means the CLI needs login.
pub fn auth_error_reason(code: Option<i64>) -> Option<&'static str> {
    match code {
        Some(-32000) => Some("acp_auth_required"),
        _ => None,
    }
}

/// Classify an initialize-phase failure into a stable
/// `acp_not_supported` sub-reason. `upstream_reason` is the rpc layer's
/// reason for a failed initialize request; when the response arrived,
/// pass `None` and say whether it carried a protocolVersion.
pub fn initialize_failure_subreason(
    upstream_reason: Option<&str>,
    protocol_version_present: bool,
) -> Option<&'static str> {
    if !protocol_version_present {
        // Only meaningful when a response arrived without a version;
        // upstream failures are classified by their own reason below.
        if upstream_reason.is_none() {
            return Some("no_protocol_version");
        }
    }
    match upstream_reason {
        Some("process_exited") => Some("exited_before_initialize"),
        Some("timeout") => Some("initialize_timeout"),
        Some("malformed_line" | "invalid_message") => Some("stdout_not_jsonrpc"),
        _ => None,
    }
}

pub fn probe_report_ttl_ms() -> u64 {
    604800000
}

pub fn max_buffered_updates() -> usize {
    1000
}

pub fn steer_acceptance_window_ms() -> u64 {
    250
}

pub fn cancellation_ack_bound_ms() -> u64 {
    10000
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProbeStatus {
    Incompatible,
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbePlatform {
    pub os: String,
    pub arch: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureEvidence {
    pub level: wefton_contracts::proto_vocab::CapabilityLevel,
    pub evidence: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverCapabilityReport {
    pub status: crate::acp_driver::ProbeStatus,
    pub runtime_version: String,
    pub protocol_version: Option<String>,
    pub platform: crate::acp_driver::ProbePlatform,
    pub tested_at: std::time::SystemTime,
    pub expires_at: std::time::SystemTime,
    pub features: std::collections::BTreeMap<String, crate::acp_driver::FeatureEvidence>,
    pub evidence: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientInfo {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteerVia {
    Prompt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpDriverOptions {
    pub client_info: Option<crate::acp_driver::ClientInfo>,
    pub steer_via: Option<crate::acp_driver::SteerVia>,
    pub steer_acceptance_ms: u64,
    pub usage_sources: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcceptanceStatus {
    Accepted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnAcceptance {
    pub turn_id: String,
    pub status: crate::acp_driver::AcceptanceStatus,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ReportedUsage {
    Reported {
        counters: wefton_contracts::usage_records::TokenCounters,
        cost: Option<f64>,
    },
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SteerPath {
    Injected,
    CancelAndResume,
    Unsupported,
}

pub trait AcpDriver: Send + Sync {
    fn probe(&self, _now: std::time::SystemTime) -> crate::acp_driver::DriverCapabilityReport;
    fn start_session(
        &self,
        _cwd: &std::path::Path,
        _mcp_servers: &[wefton_foundation::core_error::JsonValue],
    ) -> Result<String, wefton_foundation::core_error::WeftonError>;
    fn resume_session(
        &self,
        _runtime_session_id: &str,
        _cwd: &std::path::Path,
        _mcp_servers: &[wefton_foundation::core_error::JsonValue],
    ) -> Result<String, wefton_foundation::core_error::WeftonError>;
    fn last_update_at(&self, _runtime_session_id: &str) -> Option<std::time::SystemTime>;
    fn send_turn(
        &self,
        _runtime_session_id: &str,
        _text: &str,
    ) -> Result<crate::acp_driver::TurnAcceptance, wefton_foundation::core_error::WeftonError>;
    fn active_turn_id(&self, _runtime_session_id: &str) -> Option<String>;
    fn can_steer(&self) -> bool;
    fn steer(
        &self,
        _request: &wefton_contracts::steer::SteerRequest,
    ) -> Result<wefton_contracts::steer::SteerOutcome, wefton_foundation::core_error::WeftonError>;
    fn steer_or_resume(
        &self,
        _request: &wefton_contracts::steer::SteerRequest,
        _resume_permitted: bool,
        _deadline: &wefton_contracts::turn_contract::TurnDeadline,
    ) -> Result<
        (
            crate::acp_driver::SteerPath,
            wefton_contracts::steer::SteerOutcome,
        ),
        wefton_foundation::core_error::WeftonError,
    >;
    fn pending_steer_count(&self, _runtime_session_id: &str) -> usize;
    fn wait_for_steers(
        &self,
        _runtime_session_id: &str,
        _deadline: &wefton_contracts::turn_contract::TurnDeadline,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn subscribe(
        &self,
        _runtime_session_id: &str,
    ) -> Result<
        std::sync::Arc<crate::event_queue::EventQueue<crate::event_queue::DriverEvent>>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn cancel(&self, _target: &str) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn turn_usage(&self, _turn_id: &str) -> crate::acp_driver::ReportedUsage;
    fn ignored_responses(&self) -> (u64, Option<wefton_foundation::core_error::JsonValue>) {
        (0, None)
    }
    fn shutdown(
        &self,
        _mode: wefton_contracts::platform_tree_records::TreeCloseMode,
        _deadline: &wefton_contracts::turn_contract::TurnDeadline,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    >;
}

#[path = "acp_live.rs"]
mod live;
#[cfg(any(test, feature = "test-runtime"))]
pub use live::open_acp_transport;
pub use live::{
    AcpTransport, ProbeCatalog, acp_session_config, catalog_probe_deadline, checked_session_launch,
    checked_session_launch_live, open_acp_driver, open_catalog_probe, open_manifest_transport,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelVia {
    SetModel,
    Flag,
}

#[derive(Clone, PartialEq)]
pub struct AcpSessionConfig {
    pub command: String,
    pub argv: Vec<String>,
    pub cwd: std::path::PathBuf,
    pub env_from: std::collections::BTreeMap<String, String>,
    /// Literal environment values from the manifest (not credential
    /// source names); merged into the child env after `env_from`.
    pub env_literals: std::collections::BTreeMap<String, String>,
    pub model: Option<String>,
    pub model_via: crate::acp_driver::ModelVia,
    pub write: bool,
    pub permission_mode: Option<crate::acp_permission::PermissionMode>,
    pub resume_session_id: Option<String>,
    pub steer_via: Option<crate::acp_driver::SteerVia>,
    pub steer_acceptance_ms: u64,
    pub read_roots: Vec<String>,
    pub allow_all_permissions: bool,
    pub mcp_servers: Vec<wefton_foundation::core_error::JsonValue>,
    /// manifest `usage.turn` sources (empty = usage unsupported).
    pub usage_sources: Vec<String>,
    /// `capabilities.resume` of the selected (possibly data-dir)
    /// manifest; `None` falls back to the embedded lookup.
    pub resume_supported: Option<bool>,
}

impl std::fmt::Debug for AcpSessionConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AcpSessionConfig")
            .field("command", &self.command)
            .field("argv", &self.argv)
            .field("cwd", &self.cwd)
            .field("env_from", &self.env_from)
            .field("env_literals", &self.env_literals)
            .field("model", &self.model)
            .field("model_via", &self.model_via)
            .field("write", &self.write)
            .field("permission_mode", &self.permission_mode)
            .field("resume_session_id", &format_args!("<redacted>"))
            .field("steer_via", &self.steer_via)
            .field("steer_acceptance_ms", &self.steer_acceptance_ms)
            .field("read_roots", &self.read_roots)
            .field("allow_all_permissions", &self.allow_all_permissions)
            .field("mcp_servers", &format_args!("<redacted>"))
            .finish()
    }
}
