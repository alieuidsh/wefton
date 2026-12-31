pub mod codex;
pub mod codex_contract;

mod turn;
pub(crate) use turn::{quota_fields, window_samples};
pub mod wire;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeRpcMethods {
    pub initialize: String,
    pub initialized: Option<String>,
    pub start_session: String,
    pub resume_session: String,
    pub send_turn: String,
    pub turn_completed: String,
    pub steer: Option<String>,
    pub interrupt: Option<String>,
    pub compact: Option<String>,
}

pub fn default_native_methods() -> crate::xport_native_rpc::NativeRpcMethods {
    NativeRpcMethods {
        initialize: codex::INITIALIZE.into(),
        initialized: None,
        start_session: codex::THREAD_START.into(),
        resume_session: codex::THREAD_RESUME.into(),
        send_turn: codex::TURN_START.into(),
        turn_completed: codex::TURN_COMPLETED.into(),
        steer: None,
        interrupt: None,
        compact: None,
    }
}

pub fn no_active_turn_code() -> i64 {
    -32600
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeTurnStatus {
    Completed,
    Failed,
    Interrupted,
}

pub trait NativeRpcDriver: Send + Sync {
    fn probe(
        &self,
        _now: std::time::SystemTime,
        _deadline: &wefton_contracts::turn_contract::TurnDeadline,
        _cancel: &dyn wefton_contracts::turn_contract::CancellationState,
    ) -> Result<crate::acp_driver::DriverCapabilityReport, wefton_foundation::core_error::WeftonError>;
    fn start_session(
        &self,
        _cwd: Option<&std::path::Path>,
        _model: Option<&str>,
        _deadline: &wefton_contracts::turn_contract::TurnDeadline,
        _cancel: &dyn wefton_contracts::turn_contract::CancellationState,
    ) -> Result<String, wefton_foundation::core_error::WeftonError>;
    fn resume_session(
        &self,
        _runtime_session_id: &str,
        _deadline: &wefton_contracts::turn_contract::TurnDeadline,
        _cancel: &dyn wefton_contracts::turn_contract::CancellationState,
    ) -> Result<String, wefton_foundation::core_error::WeftonError>;
    fn compact(
        &self,
        _runtime_session_id: &str,
        _deadline: &wefton_contracts::turn_contract::TurnDeadline,
        _cancel: &dyn wefton_contracts::turn_contract::CancellationState,
    ) -> wefton_execution_ports::transport::RuntimeCompaction {
        wefton_execution_ports::transport::RuntimeCompaction::NotOffered
    }
    fn compacted_turn(&self, _turn_id: &str) -> bool {
        false
    }
    fn send_turn(
        &self,
        _runtime_session_id: &str,
        _text: &str,
        _deadline: &wefton_contracts::turn_contract::TurnDeadline,
        _cancel: &dyn wefton_contracts::turn_contract::CancellationState,
    ) -> Result<crate::acp_driver::TurnAcceptance, wefton_foundation::core_error::WeftonError>;
    fn send_turn_with_receipt(
        &self,
        runtime_session_id: &str,
        text: &str,
        deadline: &wefton_contracts::turn_contract::TurnDeadline,
        cancel: &dyn wefton_contracts::turn_contract::CancellationState,
        written: &mut dyn FnMut(),
    ) -> Result<crate::acp_driver::TurnAcceptance, wefton_foundation::core_error::WeftonError> {
        written();
        self.send_turn(runtime_session_id, text, deadline, cancel)
    }
    fn subscribe(
        &self,
        _runtime_session_id: &str,
    ) -> Result<
        std::sync::Arc<crate::event_queue::EventQueue<crate::event_queue::DriverEvent>>,
        wefton_foundation::core_error::WeftonError,
    >;
    fn interrupt_turn(
        &self,
        thread_id: &str,
        turn_id: &str,
        deadline: &wefton_contracts::turn_contract::TurnDeadline,
    ) -> Result<(), wefton_foundation::core_error::WeftonError>;
    fn has_exited(&self) -> bool;
    fn exit_status(&self) -> Option<crate::rpc_client::RpcExit> {
        None
    }
    fn process_limit(&self) -> Option<wefton_execution_ports::process::ProcessLimitEvidence> {
        None
    }
    fn oom_killed(&self) -> bool {
        false
    }
    fn limit_stop_reason(&self) -> Option<wefton_execution_ports::process::LimitStop> {
        use wefton_execution_ports::process::{LimitResource, LimitStop};
        self.oom_killed()
            .then(|| LimitStop::new(LimitResource::Memory, None, None))
    }
    fn end_reason_unreadable(&self) -> bool {
        false
    }
    fn process_members(&self) -> Option<Vec<(u32, String)>> {
        None
    }
    fn steer(
        &self,
        _request: &wefton_contracts::steer::SteerRequest,
        _deadline: &wefton_contracts::turn_contract::TurnDeadline,
        _cancel: &dyn wefton_contracts::turn_contract::CancellationState,
    ) -> Result<wefton_contracts::steer::SteerOutcome, wefton_foundation::core_error::WeftonError>;
    fn interrupt(
        &self,
        _request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn cancel(
        &self,
        _request: &wefton_contracts::turn_contract::CancellationRequest,
        _cancel: &dyn wefton_contracts::turn_contract::CancellationState,
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn shutdown(
        &self,
        _mode: wefton_contracts::platform_tree_records::TreeCloseMode,
        _deadline: &wefton_contracts::turn_contract::TurnDeadline,
    ) -> Result<
        wefton_contracts::platform_tree_records::TreeCloseResult,
        wefton_foundation::core_error::WeftonError,
    >;
}

pub fn open_native_rpc_driver(
    client: Box<dyn crate::rpc_client::RpcChannel>,
    config: crate::session_rpc::NativeRpcSessionConfig,
    held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
    admission: &crate::session_rpc::NativeRpcAdmissionInputs,
) -> Result<
    Box<dyn crate::xport_native_rpc::NativeRpcDriver>,
    wefton_foundation::core_error::WeftonError,
> {
    let methods = config.methods.clone();
    let admitted = config.admitted.clone();
    let registry = crate::session_rpc::reviewed_codex_registry(&methods, &admitted);
    open_native_rpc_driver_with_registry(
        client,
        config,
        held,
        admission,
        &registry,
        OuterIsolation::None,
    )
}

#[derive(Clone, Copy)]
pub(crate) enum OuterIsolation {
    None,
    Bubblewrap,
    WindowsMxc,
}

#[rustfmt::skip]
pub(crate) fn open_native_rpc_driver_with_registry(
    client: Box<dyn crate::rpc_client::RpcChannel>,
    config: crate::session_rpc::NativeRpcSessionConfig,
    held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
    admission: &crate::session_rpc::NativeRpcAdmissionInputs,
    registry: &[crate::session_rpc::ReviewedCodec<'_>],
    isolation: OuterIsolation,
) -> Result<
    Box<dyn crate::xport_native_rpc::NativeRpcDriver>,
    wefton_foundation::core_error::WeftonError,
> {
    open_native_rpc_driver_observing(client, config, held, admission, registry, isolation, false)
}

#[rustfmt::skip]
pub(crate) fn open_native_rpc_driver_observing(
    client: Box<dyn crate::rpc_client::RpcChannel>,
    config: crate::session_rpc::NativeRpcSessionConfig,
    held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
    admission: &crate::session_rpc::NativeRpcAdmissionInputs,
    registry: &[crate::session_rpc::ReviewedCodec<'_>],
    isolation: OuterIsolation,
    observe_tools: bool,
) -> Result<Box<dyn NativeRpcDriver>, wefton_foundation::core_error::WeftonError> {
    crate::session_rpc::validate_native_rpc_config(&config, admission, registry)?;
    let (events, subscriptions) = if config.profile.protocol_id == "openai.codex.app-server.v2" {
        turn::register(client.as_ref(), observe_tools)
    } else {
        (std::sync::Arc::new(crate::event_queue::new_event_queue()), Vec::new())
    };
    Ok(Box::new(ConcreteNativeRpcDriver {
        client, config, held, events, subscriptions: std::sync::Mutex::new(subscriptions),
        session_id: std::sync::Mutex::new(None),
        compaction_turn: std::sync::Mutex::new(None), isolation,
    }))
}

struct ConcreteNativeRpcDriver {
    client: Box<dyn crate::rpc_client::RpcChannel>,
    config: crate::session_rpc::NativeRpcSessionConfig,
    held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
    events: std::sync::Arc<crate::event_queue::EventQueue<crate::event_queue::DriverEvent>>,
    subscriptions: std::sync::Mutex<Vec<crate::rpc_client::Unsubscribe>>,
    session_id: std::sync::Mutex<Option<String>>,
    compaction_turn: std::sync::Mutex<Option<String>>,
    isolation: OuterIsolation,
}

#[rustfmt::skip]
impl Drop for ConcreteNativeRpcDriver {
    fn drop(&mut self) {
        let subscriptions = self.subscriptions.get_mut().unwrap_or_else(|p| p.into_inner());
        for unsubscribe in subscriptions.drain(..) { unsubscribe(); }
    }
}

impl std::fmt::Debug for ConcreteNativeRpcDriver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let _ = (&self.client, &self.config, &self.held, &self.subscriptions);
        f.write_str("ConcreteNativeRpcDriver { <redacted> }")
    }
}

fn unverified_operation() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "Native RPC protocol is unverified".to_string(),
        details: std::collections::BTreeMap::new(),
    }
}

#[rustfmt::skip]
impl ConcreteNativeRpcDriver {
    fn thread_params(
        &self,
        cwd: Option<&std::path::Path>,
        model: Option<&str>,
        resume: bool,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
        use crate::session_rpc::{OverrideApproval, OverrideSandbox, ThreadSandbox};
        use wefton_foundation::core_error::JsonValue;
        if self.config.profile.protocol_id != "openai.codex.app-server.v2" {
            return Err(unverified_operation());
        }
        let method = if resume { codex::THREAD_RESUME } else { codex::THREAD_START };
        let cwd = cwd.unwrap_or(&self.config.cwd).to_str().ok_or_else(|| {
            crate::session_rpc::invalid_request("Invalid runtime working directory", method, "runtime_cwd_invalid", "cwd")
        })?;
        let confined = matches!(self.isolation, OuterIsolation::Bubblewrap | OuterIsolation::WindowsMxc);
        let sandbox = if confined { "danger-full-access" } else { match self.config.thread_overrides.as_ref().and_then(|v| v.sandbox.as_ref()) {
            Some(OverrideSandbox::ReadOnly) => "read-only",
            Some(OverrideSandbox::WorkspaceWrite) => "workspace-write",
            Some(OverrideSandbox::DangerFullAccess) => return Err(unverified_operation()),
            None => match self.config.sandbox {
                ThreadSandbox::ReadOnly => "read-only",
                ThreadSandbox::WorkspaceWrite => "workspace-write",
            },
        }};
        let approval = if confined { "never" } else { match self.config.thread_overrides.as_ref().and_then(|v| v.approval_policy.as_ref()) {
            Some(OverrideApproval::Untrusted) => "untrusted",
            Some(OverrideApproval::OnRequest) => "on-request",
            Some(OverrideApproval::Never) => "never",
            None => self.config.approval_policy.as_str(),
        }};
        if !matches!(approval, "untrusted" | "on-request" | "never") {
            return Err(crate::session_rpc::invalid_request("Invalid native approval policy", method, "runtime_approval_policy_invalid", "approvalPolicy"));
        }
        let mut params = std::collections::BTreeMap::from([
            ("cwd".into(), JsonValue::String(cwd.into())),
            ("sandbox".into(), JsonValue::String(sandbox.into())),
            ("approvalPolicy".into(), JsonValue::String(approval.into())),
        ]);
        if let Some(model) = model.or(self.config.model.as_deref()) {
            params.insert("model".into(), JsonValue::String(model.into()));
        }
        if let Some(effort) = &self.config.effort {
            params.insert("config".into(), JsonValue::Object([
                ("model_reasoning_effort".into(), JsonValue::String(effort.clone())),
            ].into()));
        }
        if !resume {
            params.insert("ephemeral".into(), JsonValue::Bool(self.config.ephemeral));
            if let Some(instructions) = &self.config.instructions {
                params.insert("developerInstructions".into(), JsonValue::String(instructions.clone()));
            }
        }
        Ok(JsonValue::Object(params))
    }
}

fn opening_cancelled() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::InvalidTransition,
        message: "Runtime opening cancelled".into(),
        details: std::collections::BTreeMap::new(),
    }
}

fn retry_session_open<T>(
    deadline: &wefton_contracts::turn_contract::TurnDeadline,
    cancel: &dyn wefton_contracts::turn_contract::CancellationState,
    mut operation: impl FnMut() -> Result<T, wefton_foundation::core_error::WeftonError>,
) -> Result<T, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::JsonValue;
    for attempt in 1..=3 {
        if cancel.is_cancelled() {
            return Err(opening_cancelled());
        }
        let result = operation();
        let Err(ref error) = result else {
            return result;
        };
        // A correlated JSON-RPC rejection of conversation setup precedes
        // sending any turn text. A lost response or disconnected process is
        // ambiguous and is never repeated.
        if !matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "json_rpc_error")
        {
            return result;
        }
        let cause = match error.details.get("message") {
            Some(JsonValue::String(message)) => message.as_str(),
            _ => error.message.as_str(),
        };
        let cause = cause.to_ascii_lowercase();
        let transient = cause
            .split(|ch: char| !ch.is_ascii_digit())
            .any(|code| matches!(code, "500" | "502" | "503" | "504" | "529"))
            || [
                "overloaded",
                "service unavailable",
                "internal server error",
                "bad gateway",
                "gateway timeout",
            ]
            .iter()
            .any(|phrase| cause.contains(phrase));
        if !transient || attempt == 3 {
            return result;
        }
        let Some(until) = std::time::Instant::now()
            .checked_add(std::time::Duration::from_millis(100 << (attempt - 1)))
        else {
            return result;
        };
        if until >= deadline.expires_at {
            return result;
        }
        while std::time::Instant::now() < until {
            if cancel.is_cancelled() {
                return Err(opening_cancelled());
            }
            std::thread::sleep(
                until
                    .saturating_duration_since(std::time::Instant::now())
                    .min(std::time::Duration::from_millis(10)),
            );
        }
    }
    unreachable!("retry loop returns on its final attempt")
}

#[rustfmt::skip]
impl NativeRpcDriver for ConcreteNativeRpcDriver {
    fn probe(
        &self,
        _now: std::time::SystemTime,
        _deadline: &wefton_contracts::turn_contract::TurnDeadline,
        _cancel: &dyn wefton_contracts::turn_contract::CancellationState,
    ) -> Result<crate::acp_driver::DriverCapabilityReport, wefton_foundation::core_error::WeftonError>
    {
        Err(unverified_operation())
    }
    fn start_session(
        &self,
        cwd: Option<&std::path::Path>,
        model: Option<&str>,
        deadline: &wefton_contracts::turn_contract::TurnDeadline,
        cancel: &dyn wefton_contracts::turn_contract::CancellationState,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        let params = self.thread_params(cwd, model, false)?;
        if cancel.is_cancelled() {
            return Err(opening_cancelled());
        }
        let wire = crate::xport_native_rpc::wire::CodexWire::new(self.client.as_ref());
        retry_session_open(deadline, cancel, || wire.initialize(deadline))?;
        if cancel.is_cancelled() {
            return Err(opening_cancelled());
        }
        let id = retry_session_open(deadline, cancel, || wire.start_thread(&params, deadline))?;
        *self.session_id.lock().unwrap_or_else(|p| p.into_inner()) = Some(id.clone());
        Ok(id)
    }
    fn resume_session(
        &self,
        runtime_session_id: &str,
        deadline: &wefton_contracts::turn_contract::TurnDeadline,
        cancel: &dyn wefton_contracts::turn_contract::CancellationState,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        let params = self.thread_params(None, None, true)?;
        if cancel.is_cancelled() {
            return Err(opening_cancelled());
        }
        let wire = crate::xport_native_rpc::wire::CodexWire::new(self.client.as_ref());
        retry_session_open(deadline, cancel, || wire.initialize(deadline))?;
        if cancel.is_cancelled() {
            return Err(opening_cancelled());
        }
        let id = retry_session_open(deadline, cancel, || wire.resume_thread(runtime_session_id, &params, deadline))?;
        *self.session_id.lock().unwrap_or_else(|p| p.into_inner()) = Some(id.clone());
        Ok(id)
    }
    fn compact(
        &self,
        runtime_session_id: &str,
        deadline: &wefton_contracts::turn_contract::TurnDeadline,
        cancel: &dyn wefton_contracts::turn_contract::CancellationState,
    ) -> wefton_execution_ports::transport::RuntimeCompaction {
        use wefton_execution_ports::transport::RuntimeCompaction;
        if self.config.methods.compact.as_deref() != Some(codex::THREAD_COMPACT_START) {
            return RuntimeCompaction::NotOffered;
        }
        if self.subscribe(runtime_session_id).is_err() {
            return RuntimeCompaction::Refused;
        }
        crate::session_rpc_compact::run(
            self.client.as_ref(), runtime_session_id, deadline, cancel, &self.compaction_turn,
        )
    }
    fn compacted_turn(&self, turn_id: &str) -> bool {
        self.compaction_turn.lock().unwrap_or_else(|p| p.into_inner()).as_deref() == Some(turn_id)
    }
    fn send_turn(
        &self,
        runtime_session_id: &str,
        text: &str,
        deadline: &wefton_contracts::turn_contract::TurnDeadline,
        cancel: &dyn wefton_contracts::turn_contract::CancellationState,
    ) -> Result<crate::acp_driver::TurnAcceptance, wefton_foundation::core_error::WeftonError> {
        self.send_turn_with_receipt(runtime_session_id, text, deadline, cancel, &mut || {})
    }
    fn send_turn_with_receipt(
        &self,
        runtime_session_id: &str,
        text: &str,
        deadline: &wefton_contracts::turn_contract::TurnDeadline,
        cancel: &dyn wefton_contracts::turn_contract::CancellationState,
        written: &mut dyn FnMut(),
    ) -> Result<crate::acp_driver::TurnAcceptance, wefton_foundation::core_error::WeftonError> {
        if self.config.profile.protocol_id != "openai.codex.app-server.v2" { return Err(unverified_operation()); }
        self.subscribe(runtime_session_id)?;
        if cancel.is_cancelled() { return Err(opening_cancelled()); }
        let turn_id = wire::CodexWire::new(self.client.as_ref()).start_turn_with_receipt(runtime_session_id, text, deadline, written)?;
        Ok(crate::acp_driver::TurnAcceptance { turn_id, status: crate::acp_driver::AcceptanceStatus::Accepted })
    }
    fn subscribe(
        &self,
        runtime_session_id: &str,
    ) -> Result<std::sync::Arc<crate::event_queue::EventQueue<crate::event_queue::DriverEvent>>, wefton_foundation::core_error::WeftonError> {
        if self.config.profile.protocol_id != "openai.codex.app-server.v2" { return Err(unverified_operation()); }
        if self.session_id.lock().unwrap_or_else(|p| p.into_inner()).as_deref() != Some(runtime_session_id) {
            return Err(turn::error("unknown_session"));
        }
        Ok(self.events.clone())
    }
    fn interrupt_turn(&self, thread_id: &str, turn_id: &str, deadline: &wefton_contracts::turn_contract::TurnDeadline) -> Result<(), wefton_foundation::core_error::WeftonError> {
        if self.config.profile.protocol_id != "openai.codex.app-server.v2" || self.config.methods.interrupt.as_deref() != Some(codex::TURN_INTERRUPT) { return Err(unverified_operation()); }
        self.subscribe(thread_id)?;
        wire::CodexWire::new(self.client.as_ref()).interrupt(thread_id, turn_id, deadline)
    }
    fn has_exited(&self) -> bool {
        self.client.wait_exit(&wefton_contracts::turn_contract::TurnDeadline {
            expires_at: std::time::Instant::now(), cleanup_budget: std::time::Duration::ZERO,
        }).is_ok()
    }
    fn exit_status(&self) -> Option<crate::rpc_client::RpcExit> {
        self.client.exit_status()
    }
    fn process_limit(&self) -> Option<wefton_execution_ports::process::ProcessLimitEvidence> {
        self.client.process_limit()
    }
    fn end_reason_unreadable(&self) -> bool {
        self.client.end_reason_unreadable()
    }
    fn oom_killed(&self) -> bool {
        self.client.oom_killed()
    }
    fn limit_stop_reason(&self) -> Option<wefton_execution_ports::process::LimitStop> {
        self.client.limit_stop_reason()
    }
    fn process_members(&self) -> Option<Vec<(u32, String)>> {
        self.client.process_members()
    }
    fn steer(
        &self,
        request: &wefton_contracts::steer::SteerRequest,
        deadline: &wefton_contracts::turn_contract::TurnDeadline,
        _cancel: &dyn wefton_contracts::turn_contract::CancellationState,
    ) -> Result<wefton_contracts::steer::SteerOutcome, wefton_foundation::core_error::WeftonError>
    {
        if self.config.profile.protocol_id != "openai.codex.app-server.v2"
            || self.config.methods.steer.as_deref() != Some(codex::TURN_STEER)
        {
            return Err(unverified_operation());
        }
        let turn_id = request.expected_turn_id.as_deref().unwrap_or_default();
        wire::CodexWire::new(self.client.as_ref()).steer(
            &request.runtime_session_id,
            turn_id,
            &request.text,
            deadline,
        )?;
        Ok(wefton_contracts::steer::SteerOutcome {
            status: wefton_contracts::steer::SteerStatus::Accepted,
            turn_id: Some(turn_id.to_owned()),
        })
    }
    fn interrupt(
        &self,
        _request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unverified_operation())
    }
    fn cancel(
        &self,
        _request: &wefton_contracts::turn_contract::CancellationRequest,
        _cancel: &dyn wefton_contracts::turn_contract::CancellationState,
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(unverified_operation())
    }
    fn shutdown(
        &self,
        mode: wefton_contracts::platform_tree_records::TreeCloseMode,
        deadline: &wefton_contracts::turn_contract::TurnDeadline,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, wefton_foundation::core_error::WeftonError> {
        if self.config.profile.protocol_id != "openai.codex.app-server.v2" {
            return Err(unverified_operation());
        }
        let result = self.client.close(mode, deadline);
        crate::event_queue::close_queue(&self.events);
        result
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_rpc::tests::{FixtureChannel, fixture_config, fixture_registry};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use std::time::{Duration, Instant, SystemTime};
    use wefton_contracts::turn_contract::{
        CancellationReason, CancellationRequest, CancellationState, TurnDeadline,
    };
    use wefton_foundation::core_error::{ErrorCode, WeftonError};

    #[test]
    fn defaults_use_pinned_methods_without_optional_capabilities() {
        let methods = default_native_methods();
        assert_eq!(methods.initialize, "initialize");
        assert_eq!(methods.start_session, "thread/start");
        assert_eq!(methods.send_turn, "turn/start");
        assert_eq!(methods.turn_completed, "turn/completed");
        assert_eq!(methods.interrupt, None);
        assert_eq!(no_active_turn_code(), -32600);
    }

    struct NotCancelled;
    impl CancellationState for NotCancelled {
        fn is_cancelled(&self) -> bool {
            false
        }
        fn cancellation(&self) -> Option<CancellationRequest> {
            None
        }
    }

    fn check<T>(result: Result<T, WeftonError>) {
        let error = match result {
            Ok(_) => panic!("operation unexpectedly succeeded"),
            Err(error) => error,
        };
        assert_eq!(error.code, ErrorCode::Unsupported);
        assert_eq!(error.message, "Native RPC protocol is unverified");
        assert_eq!(error.details, std::collections::BTreeMap::new());
    }

    #[test]
    fn reviewed_fixture_driver_refuses_held_operations_without_writes() {
        let (config, admission) = fixture_config();
        let methods = config.methods.clone();
        let registry = fixture_registry(&methods);
        let writes = Arc::new(AtomicUsize::new(0));
        let held = Arc::new(wefton_foundation::redact::held_value_registry());
        let mut concrete = ConcreteNativeRpcDriver {
            client: Box::new(FixtureChannel(writes.clone())),
            config: config.clone(),
            held: held.clone(),
            events: Arc::new(crate::event_queue::new_event_queue()),
            subscriptions: std::sync::Mutex::new(Vec::new()),
            session_id: std::sync::Mutex::new(None),
            compaction_turn: std::sync::Mutex::new(None),
            isolation: OuterIsolation::None,
        };
        assert_eq!(
            format!("{concrete:?}"),
            "ConcreteNativeRpcDriver { <redacted> }"
        );
        assert_eq!(concrete.config, config);
        assert!(Arc::ptr_eq(&concrete.held, &held));
        use wefton_foundation::core_error::JsonValue;
        let mut unverified = config.clone();
        unverified.thread_overrides = Some(crate::session_rpc::ThreadOverrides {
            sandbox: Some(crate::session_rpc::OverrideSandbox::DangerFullAccess),
            approval_policy: None,
        });
        let refusal =
            crate::session_rpc::validate_native_rpc_config(&unverified, &admission, &registry)
                .unwrap_err();
        assert_eq!(
            refusal.details["reason"],
            JsonValue::String("outer_bubblewrap_unverified".into())
        );
        concrete.config.profile.protocol_id = "openai.codex.app-server.v2".into();
        concrete.config.approval_policy = "never".into();
        for resume in [false, true] {
            let params = concrete.thread_params(None, None, resume).unwrap();
            let JsonValue::Object(params) = params else {
                panic!("thread parameters must be an object");
            };
            assert_eq!(params["sandbox"], JsonValue::String("read-only".into()));
        }
        concrete.isolation = OuterIsolation::Bubblewrap;
        for resume in [false, true] {
            let params = concrete.thread_params(None, None, resume).unwrap();
            let JsonValue::Object(params) = params else {
                panic!("thread parameters must be an object");
            };
            assert_eq!(
                params["sandbox"],
                JsonValue::String("danger-full-access".into())
            );
            assert_eq!(params["approvalPolicy"], JsonValue::String("never".into()));
        }
        let driver = match open_native_rpc_driver_with_registry(
            Box::new(FixtureChannel(writes.clone())),
            config.clone(),
            held.clone(),
            &admission,
            &registry,
            OuterIsolation::None,
        ) {
            Ok(driver) => driver,
            Err(error) => panic!("fixture refused: {error:?}"),
        };
        let deadline = TurnDeadline {
            expires_at: Instant::now(),
            cleanup_budget: Duration::ZERO,
        };
        let cancellation = CancellationRequest {
            caller: None,
            turn_id: "turn".into(),
            revision: 1,
            reason: CancellationReason {
                reason: "reason".into(),
            },
            deadline: deadline.clone(),
        };
        let steer = wefton_contracts::steer::SteerRequest {
            runtime_session_id: "session".into(),
            text: "text".into(),
            expected_turn_id: None,
        };
        check(driver.probe(SystemTime::UNIX_EPOCH, &deadline, &NotCancelled));
        check(driver.start_session(None, None, &deadline, &NotCancelled));
        check(driver.resume_session("session", &deadline, &NotCancelled));
        check(driver.send_turn("session", "text", &deadline, &NotCancelled));
        check(driver.subscribe("session"));
        check(driver.steer(&steer, &deadline, &NotCancelled));
        check(driver.interrupt(&cancellation));
        check(driver.cancel(&cancellation, &NotCancelled));
        check(driver.shutdown(
            wefton_contracts::platform_tree_records::TreeCloseMode::Drain,
            &deadline,
        ));
        check(open_native_rpc_driver(
            Box::new(FixtureChannel(writes.clone())),
            config,
            held,
            &admission,
        ));
        assert_eq!(writes.load(Ordering::SeqCst), 0);
    }
}
