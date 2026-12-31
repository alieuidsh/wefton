pub use wefton_contracts::launch_scope::{LaunchScope, RuntimeWriteAccess};

#[derive(Clone)]
pub struct RetainedRuntimeBinding(std::sync::Arc<RetainedRuntimeBindingInner>);

struct RetainedRuntimeBindingInner {
    backend: std::sync::Arc<dyn crate::isolation_backend::RetainedBackend>,
    request: wefton_contracts::platform_records::BackendSpawnRequest,
    started: wefton_contracts::platform_records::StartedTree,
    process: Option<std::sync::Arc<dyn crate::process::ProcessPort>>,
}

impl RetainedRuntimeBinding {
    pub fn new(
        backend: std::sync::Arc<dyn crate::isolation_backend::RetainedBackend>,
        request: wefton_contracts::platform_records::BackendSpawnRequest,
        started: wefton_contracts::platform_records::StartedTree,
    ) -> Self {
        Self::build(backend, request, started, None)
    }

    pub fn new_scoped(
        backend: std::sync::Arc<dyn crate::isolation_backend::RetainedBackend>,
        request: wefton_contracts::platform_records::BackendSpawnRequest,
        started: wefton_contracts::platform_records::StartedTree,
        process: std::sync::Arc<dyn crate::process::ProcessPort>,
    ) -> Self {
        Self::build(backend, request, started, Some(process))
    }

    fn build(
        backend: std::sync::Arc<dyn crate::isolation_backend::RetainedBackend>,
        request: wefton_contracts::platform_records::BackendSpawnRequest,
        started: wefton_contracts::platform_records::StartedTree,
        process: Option<std::sync::Arc<dyn crate::process::ProcessPort>>,
    ) -> Self {
        Self(std::sync::Arc::new(RetainedRuntimeBindingInner {
            backend,
            request,
            started,
            process,
        }))
    }

    pub fn process(&self) -> Option<&std::sync::Arc<dyn crate::process::ProcessPort>> {
        self.0.process.as_ref()
    }

    pub fn backend(&self) -> &std::sync::Arc<dyn crate::isolation_backend::RetainedBackend> {
        &self.0.backend
    }
    pub fn request(&self) -> &wefton_contracts::platform_records::BackendSpawnRequest {
        &self.0.request
    }
    pub fn started(&self) -> &wefton_contracts::platform_records::StartedTree {
        &self.0.started
    }
}

impl std::fmt::Debug for RetainedRuntimeBinding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("RetainedRuntimeBinding(<redacted>)")
    }
}
impl PartialEq for RetainedRuntimeBinding {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}
impl Eq for RetainedRuntimeBinding {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreparedMuseState {
    Prepared,
    Starting,
    Started,
    Failed,
    Cancelled,
}

impl PreparedMuseState {
    fn as_u8(self) -> u8 {
        match self {
            Self::Prepared => 0,
            Self::Starting => 1,
            Self::Started => 2,
            Self::Failed => 3,
            Self::Cancelled => 4,
        }
    }
    fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Starting,
            2 => Self::Started,
            3 => Self::Failed,
            4 => Self::Cancelled,
            _ => Self::Prepared,
        }
    }
}

fn prepared_error(
    code: wefton_foundation::core_error::ErrorCode,
    message: &str,
    reason: &str,
) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code,
        message: message.into(),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(reason.into()),
        )]
        .into(),
    }
}

#[derive(Clone, PartialEq)]
pub struct PreparedMuseEvidence {
    spawn_request: wefton_contracts::platform_records::BackendSpawnRequest,
    runtime_id: String,
    mode: String,
    plugin_version: String,
    cwd: std::path::PathBuf,
    write_access: crate::transport::RuntimeWriteAccess,
    model: Option<wefton_contracts::wire_model::WireModelId>,
    effort: Option<String>,
    cancellation_ref: String,
    deadline: std::time::Instant,
    /// Selected-account login reference pinned at prepare time
    /// The late start must ask for this same login.
    account_login_ref: Option<String>,
}

impl std::fmt::Debug for PreparedMuseEvidence {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PreparedMuseEvidence(<redacted>)")
    }
}

impl PreparedMuseEvidence {
    pub fn new(
        spawn_request: wefton_contracts::platform_records::BackendSpawnRequest,
        open: &RuntimeOpenRequest,
        now: std::time::Instant,
    ) -> Result<Self, wefton_foundation::core_error::WeftonError> {
        validate_prepared_pair(&spawn_request, open, now)?;
        Ok(Self {
            spawn_request,
            runtime_id: open.runtime_id.clone(),
            mode: open.mode.clone(),
            plugin_version: open.plugin_version.clone(),
            cwd: open.cwd.clone(),
            write_access: open.write_access.clone(),
            model: open.model.clone(),
            effort: open.effort.clone(),
            cancellation_ref: open.cancellation_ref.clone(),
            deadline: open.deadline.expires_at,
            account_login_ref: open.account_login_ref.clone(),
        })
    }

    pub fn spawn_request(&self) -> &wefton_contracts::platform_records::BackendSpawnRequest {
        &self.spawn_request
    }

    pub fn runtime_id(&self) -> &str {
        &self.runtime_id
    }

    pub fn mode(&self) -> &str {
        &self.mode
    }

    pub fn plugin_version(&self) -> &str {
        &self.plugin_version
    }

    pub fn cwd(&self) -> &std::path::Path {
        &self.cwd
    }

    pub fn write_access(&self) -> crate::transport::RuntimeWriteAccess {
        self.write_access.clone()
    }

    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    pub fn effort(&self) -> Option<&str> {
        self.effort.as_deref()
    }

    pub fn cancellation_ref(&self) -> &str {
        &self.cancellation_ref
    }

    pub fn deadline(&self) -> std::time::Instant {
        self.deadline
    }

    pub fn account_login_ref(&self) -> Option<&str> {
        self.account_login_ref.as_deref()
    }

    pub fn verify_open(
        &self,
        open: &RuntimeOpenRequest,
        now: std::time::Instant,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        use wefton_foundation::core_error::ErrorCode;
        if open.runtime_id != self.runtime_id || open.mode != self.mode {
            return Err(prepared_error(
                ErrorCode::InvalidInput,
                "unknown muse mode for prepared binding",
                "muse_mode_unsupported",
            ));
        }
        if open.plugin_version != self.plugin_version
            || open.cwd != self.cwd
            || open.write_access != self.write_access
            || open.model != self.model
            || open.effort != self.effort
            || open.cancellation_ref != self.cancellation_ref
            || open.deadline.expires_at != self.deadline
            || open.account_login_ref != self.account_login_ref
            || open.deadline.expires_at <= now
        {
            return Err(prepared_error(
                ErrorCode::InvalidInput,
                "prepared muse binding revalidation failed",
                "prepared_binding_mismatch",
            ));
        }
        validate_prepared_pair(&self.spawn_request, open, now)
    }
}

fn validate_prepared_pair(
    spawn_request: &wefton_contracts::platform_records::BackendSpawnRequest,
    open: &RuntimeOpenRequest,
    now: std::time::Instant,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::ErrorCode;
    let invalid = |field: &str| {
        prepared_error(
            ErrorCode::InvalidInput,
            &format!("prepared muse binding mismatch ({field})"),
            "prepared_binding_mismatch",
        )
    };
    if open.runtime_id != "meta.muse" || spawn_request.runtime_id != "meta.muse" {
        return Err(prepared_error(
            ErrorCode::InvalidInput,
            "prepared muse binding is only for meta.muse",
            "muse_mode_unsupported",
        ));
    }
    if open.mode != "one-shot" || spawn_request.mode != "one-shot" {
        return Err(prepared_error(
            ErrorCode::InvalidInput,
            "unknown muse mode for prepared binding",
            "muse_mode_unsupported",
        ));
    }
    if spawn_request.runtime_id != open.runtime_id
        || spawn_request.mode != open.mode
        || spawn_request.version.selected_version != open.plugin_version
        || open.plugin_version.is_empty()
        || spawn_request.cancel_ref != open.cancellation_ref
        || open.cancellation_ref.is_empty()
        || spawn_request.work.project_id != open.scope.project_id
        || spawn_request.work.agent_id != open.scope.agent_id
        || spawn_request.work.session_id != open.scope.session_id
        || spawn_request.work.scope != spawn_request.scope
        || open.scope.mode != open.write_access
        || spawn_request.work.runtime_id != open.runtime_id
        || spawn_request.work.mode != open.mode
        || spawn_request.account_login_ref != open.account_login_ref
        || open.cwd.as_os_str().is_empty()
    {
        return Err(invalid("open"));
    }
    let allowed: &[&str] = match open.write_access {
        crate::transport::RuntimeWriteAccess::Write => &["rw", "read-write"],
        crate::transport::RuntimeWriteAccess::Read => &["ro", "read-only"],
    };
    if !allowed.contains(&spawn_request.policy.work_access.as_str()) {
        return Err(invalid("policy"));
    }
    if spawn_request.deadline.remaining_ms == 0 {
        return Err(invalid("deadline"));
    }
    if open.deadline.expires_at <= now {
        return Err(prepared_error(
            ErrorCode::InvalidInput,
            "prepared muse binding deadline expired",
            "prepared_binding_expired",
        ));
    }
    Ok(())
}

#[derive(Clone)]
#[doc = "Opaque prepared binding for a late Windows Muse one-shot (I1). No started evidence exists in Prepared."]
#[doc = "```compile_fail,E0423"]
#[doc = "use wefton_execution_ports::transport::PreparedWindowsMuse;"]
#[doc = "let fabricated = PreparedWindowsMuse;"]
#[doc = "```"]
#[doc = "```compile_fail,E0599"]
#[doc = "use wefton_execution_ports::transport::PreparedWindowsMuse;"]
#[doc = "fn forge(prepared: &PreparedWindowsMuse) { prepared.mark_started(); }"]
#[doc = "```"]
pub struct PreparedWindowsMuse(std::sync::Arc<PreparedWindowsMuseInner>);

struct PreparedWindowsMuseInner {
    evidence: PreparedMuseEvidence,
    payload: std::sync::Mutex<Option<Box<dyn std::any::Any + Send + Sync>>>,
    state: std::sync::atomic::AtomicU8,
}

impl PreparedWindowsMuse {
    pub fn seal<T>(evidence: PreparedMuseEvidence, payload: T) -> Self
    where
        T: std::any::Any + Send + Sync,
    {
        Self(std::sync::Arc::new(PreparedWindowsMuseInner {
            evidence,
            payload: std::sync::Mutex::new(Some(Box::new(payload))),
            state: std::sync::atomic::AtomicU8::new(PreparedMuseState::Prepared.as_u8()),
        }))
    }

    pub fn evidence(&self) -> &PreparedMuseEvidence {
        &self.0.evidence
    }

    pub fn spawn_request(&self) -> &wefton_contracts::platform_records::BackendSpawnRequest {
        self.0.evidence.spawn_request()
    }

    pub fn state(&self) -> PreparedMuseState {
        PreparedMuseState::from_u8(self.0.state.load(std::sync::atomic::Ordering::SeqCst))
    }

    pub fn take_payload<T>(&self) -> Result<T, wefton_foundation::core_error::WeftonError>
    where
        T: std::any::Any + Send + Sync,
    {
        use wefton_foundation::core_error::ErrorCode;
        let payload = {
            let mut slot = self.0.payload.lock().map_err(|_| {
                prepared_error(
                    ErrorCode::Conflict,
                    "prepared muse binding already consumed",
                    "prepared_binding_single_consume",
                )
            })?;
            slot.take()
        };
        let Some(payload) = payload else {
            return Err(prepared_error(
                ErrorCode::Conflict,
                "prepared muse binding already consumed",
                "prepared_binding_single_consume",
            ));
        };
        match payload.downcast::<T>() {
            Ok(payload) => {
                self.0.state.store(
                    PreparedMuseState::Starting.as_u8(),
                    std::sync::atomic::Ordering::SeqCst,
                );
                Ok(*payload)
            }
            Err(payload) => {
                drop(payload);
                self.0.state.store(
                    PreparedMuseState::Failed.as_u8(),
                    std::sync::atomic::Ordering::SeqCst,
                );
                Err(prepared_error(
                    ErrorCode::InvalidInput,
                    "prepared muse binding unverified",
                    "prepared_binding_unverified",
                ))
            }
        }
    }

    pub fn claim_start<T>(
        &self,
    ) -> Result<(T, PreparedMuseClaim), wefton_foundation::core_error::WeftonError>
    where
        T: std::any::Any + Send + Sync,
    {
        self.take_payload()
            .map(|payload| (payload, PreparedMuseClaim(self.clone())))
    }

    pub fn abandon(&self) -> bool {
        let payload = match self.0.payload.lock() {
            Ok(mut slot) => slot.take(),
            Err(_) => None,
        };
        let present = payload.is_some();
        drop(payload);
        if present {
            self.0.state.store(
                PreparedMuseState::Failed.as_u8(),
                std::sync::atomic::Ordering::SeqCst,
            );
        }
        present
    }
}

pub struct PreparedMuseClaim(PreparedWindowsMuse);

impl PreparedMuseClaim {
    pub fn confirm_started(self) {
        self.transition(PreparedMuseState::Started);
    }

    pub fn cancel(self) {
        self.transition(PreparedMuseState::Cancelled);
    }

    fn transition(&self, target: PreparedMuseState) {
        use std::sync::atomic::Ordering::SeqCst;
        let _ = self.0.0.state.compare_exchange(
            PreparedMuseState::Starting.as_u8(),
            target.as_u8(),
            SeqCst,
            SeqCst,
        );
    }
}

impl Drop for PreparedMuseClaim {
    fn drop(&mut self) {
        self.transition(PreparedMuseState::Failed);
    }
}

impl std::fmt::Debug for PreparedWindowsMuse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PreparedWindowsMuse(<redacted>)")
    }
}

impl PartialEq for PreparedWindowsMuse {
    fn eq(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for PreparedWindowsMuse {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeOpenRequest {
    pub retained_backend: Option<RetainedRuntimeBinding>,
    pub prepared_windows_muse: Option<PreparedWindowsMuse>,
    pub scope: crate::transport::LaunchScope,
    pub runtime_id: String,
    /// Opaque login reference of the selected per-vendor account, when the
    /// session admission pinned one. `None` on the legacy
    /// single-login path. The reference names the account's login home
    /// directory (absolute path); every production transport resolves it and
    /// runs the turn with that login in place, refusing an unknown reference
    /// with reason `runtime_account_login_unknown` instead of silently using
    /// the ambient login.
    pub account_login_ref: Option<String>,
    pub mode: String,
    pub plugin_version: String,
    pub model: Option<wefton_contracts::wire_model::WireModelId>,
    pub effort: Option<String>,
    /// Real session UUID for retained one-shot runtimes that resume on disk
    /// (Muse `--session-id`). `None` for other runtimes or non-resumed launches.
    pub session_id: Option<String>,
    /// When `true` and `session_id` is `Some`, pass on-launch context
    /// compaction flags (Muse `--context-compaction-*`).
    pub compact: bool,
    pub write_access: crate::transport::RuntimeWriteAccess,
    pub cwd: std::path::PathBuf,
    pub deadline: wefton_contracts::turn_contract::TurnDeadline,
    pub cancellation_ref: String,
}

/// Whether a stored vendor conversation survives a change of effort: the
/// runtime applies the new effort to the resumed conversation, or it can
/// only start a new one. Transports that do not say keep the old behavior
/// (a changed effort starts a new conversation, silently).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffortSwitch {
    Unknown,
    SwitchInSession,
    NoSwitch,
}

/// In-process signals for the current prompt. They carry no reply or durable
/// acceptance evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TurnActivity {
    PromptHandedOver,
    RuntimeActivity,
}

pub type TurnAcceptCallback<'a> =
    &'a mut dyn FnMut(&str) -> Result<(), wefton_foundation::core_error::WeftonError>;

/// The outcome of one bounded vendor compaction, separate from the task turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeCompaction {
    Completed(Option<wefton_contracts::usage_records::TokenCounters>),
    NotOffered,
    Refused,
    TimedOut,
    Interrupted,
}

pub trait TransportPort: Send + Sync {
    fn runtime_id(&self) -> Option<&str> {
        None
    }
    /// Whether a stored conversation survives an effort change TO
    /// `new_effort` (`None` is back to "none given"). The caller asks
    /// before the old session is chosen.
    fn effort_switch(&self, _new_effort: Option<&str>) -> EffortSwitch {
        EffortSwitch::Unknown
    }
    fn preflight_runtime(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Ok(())
    }
    fn offers_compaction(&self, _runtime_session_id: &str) -> bool {
        false
    }
    fn compact_runtime(
        &self,
        _runtime_session_id: &str,
        _request: &RuntimeOpenRequest,
    ) -> RuntimeCompaction {
        RuntimeCompaction::NotOffered
    }
    fn open_runtime(
        &self,
        _request: &crate::transport::RuntimeOpenRequest,
    ) -> Result<String, wefton_foundation::core_error::WeftonError>;
    fn send_turn(
        &self,
        _request: &wefton_contracts::turn_contract::TurnRequest,
        _on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn send_turn_with_acceptance(
        &self,
        _request: &wefton_contracts::turn_contract::TurnRequest,
        _on_accept: &mut dyn FnMut(&str) -> Result<(), wefton_foundation::core_error::WeftonError>,
        _on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "Transport acceptance is unavailable".into(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String(
                    "transport_accept_unconfirmed".into(),
                ),
            )]
            .into(),
        })
    }
    /// Production transports report the write or launch that handed over the
    /// prompt. Synchronous adapters can use the default call boundary.
    fn send_turn_observed(
        &self,
        request: &wefton_contracts::turn_contract::TurnRequest,
        accept: Option<TurnAcceptCallback<'_>>,
        activity: &mut dyn FnMut(TurnActivity),
        event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    > {
        activity(TurnActivity::PromptHandedOver);
        match accept {
            Some(accept) => self.send_turn_with_acceptance(request, accept, event),
            None => self.send_turn(request, event),
        }
    }
    fn steer(
        &self,
        _request: &wefton_contracts::steer::SteerRequest,
    ) -> Result<wefton_contracts::steer::SteerOutcome, wefton_foundation::core_error::WeftonError>;
    fn interrupt(
        &self,
        _request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    >;
    fn resume_runtime(
        &self,
        _runtime_session_id: &str,
        _request: &crate::transport::RuntimeOpenRequest,
    ) -> Result<String, wefton_foundation::core_error::WeftonError>;
    fn drain(
        &self,
        _request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> wefton_contracts::turn_contract::CloseResult;
    fn lock_loss_retry_observed_turn_over(&self) {}
    fn lock_loss_retry_thread_exited(&self) {}
}

pub trait RuntimeProbeInputPort: Send + Sync {
    fn context(
        &self,
        _runtime_id: &str,
    ) -> Result<
        wefton_contracts::usage_records::RuntimeProbeContextInput,
        wefton_foundation::core_error::WeftonError,
    >;
    fn scoped_context(
        &self,
        _scope: &crate::transport::LaunchScope,
        _runtime_id: &str,
    ) -> Result<
        crate::transport::ScopedRuntimeProbeContext,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Unsupported,
            message: "scoped runtime probe is unavailable".into(),
            details: [(
                "reason".into(),
                wefton_foundation::core_error::JsonValue::String("scoped_probe_unavailable".into()),
            )]
            .into_iter()
            .collect(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopedRuntimeProbeContext {
    pub scope: crate::transport::LaunchScope,
    pub runtime_id: String,
    pub version: String,
    pub binary_path: std::path::PathBuf,
    pub binary_hash: String,
    pub schema_hash: String,
    pub os: String,
    pub evidence_ref: String,
    pub observed_at: std::time::SystemTime,
    pub expires_at: std::time::SystemTime,
    pub mode: RuntimeWriteAccess,
    pub model: Option<String>,
    pub effort: Option<String>,
}

pub trait ScopedRuntimeProbeInputPort: Send + Sync {
    fn context(
        &self,
        scope: &crate::transport::LaunchScope,
        runtime_id: &str,
    ) -> Result<
        crate::transport::ScopedRuntimeProbeContext,
        wefton_foundation::core_error::WeftonError,
    >;
}
