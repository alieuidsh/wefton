use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use wefton_contracts::activity_event::ProcessActivitySample;
use wefton_contracts::platform_records::PlatformDeadline;
use wefton_contracts::platform_tree_records::{
    ProcessTreeIdentity, TreeCloseMode, TreeCloseRequest, TreeCloseResult, TreeLivenessRequest,
    TreeLivenessResult,
};
use wefton_contracts::turn_contract::TurnDeadline;
use wefton_execution_ports::process::{ChildExit, ChildHandle, ProcessPort, ProcessSpawnRequest};
use wefton_feature_ports::policy::{ApprovalDecision, GuardDecision, PolicyPreset, PolicyService};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_transports::acp_driver::{
    AcpDriverOptions, AcpSessionConfig, ModelVia, steer_acceptance_window_ms,
};
use wefton_transports::rpc_client::{
    NotificationHandler, RequestBound, RequestHandler, RpcChannel, RpcExit, Unsubscribe,
};

pub(crate) struct CountingChannel {
    calls: std::sync::Arc<Mutex<Vec<String>>>,
}

impl CountingChannel {
    pub(crate) fn new(calls: std::sync::Arc<Mutex<Vec<String>>>) -> Self {
        Self { calls }
    }
}

fn channel_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "unused".to_string(),
        details: BTreeMap::new(),
    }
}

impl RpcChannel for CountingChannel {
    fn request(
        &self,
        method: &str,
        _params: &JsonValue,
        _bound: &RequestBound,
    ) -> Result<JsonValue, WeftonError> {
        self.calls.lock().unwrap().push(method.to_string());
        Err(channel_error())
    }

    fn notify(
        &self,
        method: &str,
        _params: &JsonValue,
        _bound: &RequestBound,
    ) -> Result<(), WeftonError> {
        self.calls.lock().unwrap().push(method.to_string());
        Err(channel_error())
    }

    fn on_notification(&self, _method: &str, _handler: NotificationHandler) -> Unsubscribe {
        Box::new(|| {})
    }

    fn on_request(&self, _method: &str, _handler: RequestHandler) -> Unsubscribe {
        Box::new(|| {})
    }

    fn exit_status(&self) -> Option<RpcExit> {
        None
    }

    fn wait_exit(&self, _deadline: &TurnDeadline) -> Result<RpcExit, WeftonError> {
        Err(channel_error())
    }

    fn close(
        &self,
        _mode: TreeCloseMode,
        _deadline: &TurnDeadline,
    ) -> Result<TreeCloseResult, WeftonError> {
        Err(channel_error())
    }
}

pub(crate) struct CountingProcess {
    pub(crate) spawns: AtomicUsize,
}

impl CountingProcess {
    pub(crate) fn new() -> Self {
        Self {
            spawns: AtomicUsize::new(0),
        }
    }
}

fn process_error() -> WeftonError {
    WeftonError {
        code: ErrorCode::IoError,
        message: "unused".to_string(),
        details: BTreeMap::new(),
    }
}

impl ProcessPort for CountingProcess {
    fn wait_exit(
        &self,
        _tree: &ProcessTreeIdentity,
        _deadline: &PlatformDeadline,
    ) -> Result<Option<ChildExit>, WeftonError> {
        Ok(None)
    }

    fn spawn_detached(
        &self,
        _request: &ProcessSpawnRequest,
    ) -> Result<ProcessTreeIdentity, WeftonError> {
        Err(process_error())
    }

    fn spawn(&self, _request: &ProcessSpawnRequest) -> Result<ChildHandle, WeftonError> {
        self.spawns.fetch_add(1, Ordering::SeqCst);
        Err(process_error())
    }

    fn check_fresh_identity(
        &self,
        _request: &TreeLivenessRequest,
    ) -> Result<TreeLivenessResult, WeftonError> {
        Err(process_error())
    }

    fn sample_activity(
        &self,
        _tree: &ProcessTreeIdentity,
    ) -> Result<ProcessActivitySample, WeftonError> {
        Err(process_error())
    }

    fn close_tree(&self, _request: &TreeCloseRequest) -> Result<TreeCloseResult, WeftonError> {
        Err(process_error())
    }
}

pub(crate) struct PanicPolicy;

impl PolicyService for PanicPolicy {
    fn approval(&self, _action: &str) -> Result<ApprovalDecision, WeftonError> {
        panic!("policy must not be called for a deferred approval");
    }

    fn guard(&self, _action: &str) -> Result<GuardDecision, WeftonError> {
        panic!("policy must not be called for a deferred approval");
    }

    fn presets(&self) -> Result<Vec<PolicyPreset>, WeftonError> {
        panic!("policy must not be called for a deferred approval");
    }

    fn call_policy(&self, _preset_id: &str) -> Result<PolicyPreset, WeftonError> {
        panic!("policy must not be called for a deferred approval");
    }

    fn request_approval(
        &self,
        _project_id: &str,
        _actor: &str,
        _action: &str,
        _scope: Option<&str>,
        _rationale: &str,
        _expires_in_ms: u64,
    ) -> Result<JsonValue, WeftonError> {
        panic!("policy must not be called for a deferred approval");
    }

    fn list_approvals(&self, _project_id: &str) -> Result<Vec<JsonValue>, WeftonError> {
        panic!("policy must not be called for a deferred approval");
    }

    fn decide_approval(
        &self,
        _approval_id: &str,
        _principal: &str,
        _decision: &str,
    ) -> Result<JsonValue, WeftonError> {
        panic!("policy must not be called for a deferred approval");
    }

    fn effective_project_limits(&self, _project_id: &str) -> Result<JsonValue, WeftonError> {
        panic!("policy must not be called for a deferred approval");
    }
}

pub(crate) fn driver_options() -> AcpDriverOptions {
    AcpDriverOptions {
        client_info: None,
        steer_via: None,
        steer_acceptance_ms: steer_acceptance_window_ms(),
        usage_sources: Vec::new(),
    }
}

pub(crate) fn session_config() -> AcpSessionConfig {
    AcpSessionConfig {
        command: "does-not-run".to_string(),
        argv: Vec::new(),
        cwd: std::path::PathBuf::from("/tmp/rt-agy-fixture"),
        env_from: BTreeMap::new(),
        env_literals: std::collections::BTreeMap::new(),
        model: None,
        model_via: ModelVia::SetModel,
        write: false,
        permission_mode: None,
        resume_session_id: None,
        steer_via: None,
        steer_acceptance_ms: steer_acceptance_window_ms(),
        read_roots: vec!["/ref/game".to_string()],
        allow_all_permissions: false,
        mcp_servers: Vec::new(),
        usage_sources: Vec::new(),
        resume_supported: None,
    }
}

pub(crate) fn turn_deadline() -> TurnDeadline {
    TurnDeadline {
        expires_at: Instant::now() + Duration::from_secs(60),
        cleanup_budget: Duration::from_secs(1),
    }
}
