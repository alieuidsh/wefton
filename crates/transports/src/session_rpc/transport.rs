//! Native-RPC transport opening, validation, and port implementation.
use wefton_execution_ports::transport::{TurnAcceptCallback, TurnActivity};

#[cfg(test)]
use super::fixture_codex_registry;
use super::lifecycle;
use super::turn;
use super::{
    NativeRpcAdmissionInputs, NativeRpcEvidenceContext, NativeRpcSessionConfig, NativeRpcTransport,
    NativeSession, OverrideSandbox, ReviewedCodexIdentity, ThreadSandbox, native_rpc_can_steer,
};

pub(crate) struct ReviewedCodec<'a> {
    pub(crate) protocol_id: &'a str,
    pub(crate) runtime_version: &'a str,
    pub(crate) schema_hash: &'a str,
    pub(crate) methods: &'a crate::xport_native_rpc::NativeRpcMethods,
}

pub(crate) fn reviewed_codex_registry<'a>(
    methods: &'a crate::xport_native_rpc::NativeRpcMethods,
    admitted: &ReviewedCodexIdentity,
) -> Vec<ReviewedCodec<'a>> {
    use crate::xport_native_rpc::codex;
    if methods.initialize != codex::INITIALIZE
        || methods.initialized.as_deref() != Some("initialized")
        || methods.start_session != codex::THREAD_START
        || methods.resume_session != codex::THREAD_RESUME
        || methods.send_turn != codex::TURN_START
        || methods.turn_completed != codex::TURN_COMPLETED
        || methods
            .steer
            .as_deref()
            .is_some_and(|value| value != codex::TURN_STEER)
        || methods
            .interrupt
            .as_deref()
            .is_some_and(|value| value != codex::TURN_INTERRUPT)
        || methods
            .compact
            .as_deref()
            .is_some_and(|value| value != codex::THREAD_COMPACT_START)
    {
        return Vec::new();
    }
    vec![ReviewedCodec {
        protocol_id: "openai.codex.app-server.v2",
        runtime_version: admitted.runtime_version,
        schema_hash: admitted.schema_hash,
        methods,
    }]
}

pub(super) fn open_native_rpc_transport_with_registry(
    process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    parent_env: wefton_contracts::child_env::ChildEnvironment,
    held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
    config: NativeRpcSessionConfig,
    admission: &NativeRpcAdmissionInputs,
    registry: &[ReviewedCodec<'_>],
    clock: std::sync::Arc<dyn wefton_execution_ports::clock::ClockPort>,
) -> Result<NativeRpcTransport, wefton_foundation::core_error::WeftonError> {
    validate_native_rpc_config(&config, admission, registry)?;
    #[cfg(test)]
    let fixture_codec = config.profile.binary_hash
        == "b77a030616b3a774238eae28ea5821e326320d7830303bcc9cdca040ff083911";
    Ok(NativeRpcTransport {
        _held: held,
        _process: process,
        _parent_env: parent_env,
        _config: config,
        _sessions: std::sync::Mutex::new(std::collections::BTreeMap::new()),
        _orphans: std::sync::Mutex::new(Vec::new()),
        _admission: admission.clone(),
        #[cfg(test)]
        _fixture_codec: fixture_codec,
        _clock: clock,
        runtime_model_id: None,
        // The native-RPC transport only speaks the reviewed Codex app-server
        // protocol, so item notifications are observed by default; release
        // builds do not enable stall-zero-a, and a false default left every
        // tool/reasoning notification unsubscribed there.
        verified_progress: true,
    })
}

pub(crate) fn validate_native_rpc_config(
    config: &NativeRpcSessionConfig,
    admission: &NativeRpcAdmissionInputs,
    registry: &[ReviewedCodec<'_>],
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::ErrorCode;
    let profile = &config.profile;
    if config
        .thread_overrides
        .as_ref()
        .and_then(|overrides| overrides.sandbox.as_ref())
        == Some(&OverrideSandbox::DangerFullAccess)
    {
        return Err(invalid_request(
            "Codex requires verified outer bubblewrap isolation",
            &config.methods.start_session,
            "outer_bubblewrap_unverified",
            "sandbox",
        ));
    }
    if config.command.is_empty()
        || profile.runtime_id.is_empty()
        || profile.candidate_id.is_empty()
        || profile.runtime_version.is_empty()
        || profile.binary_hash.is_empty()
        || (matches!(&profile.evidence_context, NativeRpcEvidenceContext::Full(_))
            && profile.manifest_revision.is_empty())
        || admission.binary_hash.is_empty()
    {
        return Err(native_rpc_error(
            ErrorCode::InvalidInput,
            "Invalid native RPC configuration",
        ));
    }
    let methods = &config.methods;
    if profile.protocol_id.is_empty()
        || profile.schema_hash.is_empty()
        || admission.schema_hash.is_empty()
        || methods.initialize.is_empty()
        || methods.start_session.is_empty()
        || methods.resume_session.is_empty()
        || methods.send_turn.is_empty()
        || methods.turn_completed.is_empty()
        || methods.initialized.as_ref().is_some_and(String::is_empty)
        || profile
            .required_capabilities
            .iter()
            .any(|capability| match capability.as_str() {
                "steer" => methods.steer.as_ref().is_none_or(String::is_empty),
                "interrupt" => methods.interrupt.as_ref().is_none_or(String::is_empty),
                _ => false,
            })
        || !registry.iter().any(|codec| {
            codec.protocol_id == profile.protocol_id
                && codec.runtime_version == profile.runtime_version
                && codec.schema_hash == profile.schema_hash
                && codec.methods == methods
        })
    {
        return Err(native_rpc_unverified());
    }

    #[allow(unused_mut)]
    let mut expected_binary = config.admitted.binary_hash;
    #[cfg(test)]
    if profile.binary_hash == "b77a030616b3a774238eae28ea5821e326320d7830303bcc9cdca040ff083911"
        && profile.schema_hash == "fake-test-schema"
    {
        expected_binary = "b77a030616b3a774238eae28ea5821e326320d7830303bcc9cdca040ff083911";
    }
    if profile.protocol_id == "openai.codex.app-server.v2"
        && (profile.runtime_id != config.admitted.runtime_id
            || profile.binary_hash != expected_binary)
    {
        return Err(native_rpc_error(
            ErrorCode::Incompatible,
            "Native RPC protocol identity mismatch",
        ));
    }
    if profile.binary_hash != admission.binary_hash || profile.schema_hash != admission.schema_hash
    {
        return Err(native_rpc_error(
            ErrorCode::Incompatible,
            "Native RPC protocol identity mismatch",
        ));
    }
    if profile.evidence_ref.is_empty()
        || profile.evidence_expires_at <= admission.now
        || profile.evidence_context != admission.caller_context
        || match &profile.evidence_context {
            NativeRpcEvidenceContext::Full(context) => {
                context.runtime != profile.runtime_id
                    || context.version_hash != profile.binary_hash
                    || context.manifest_revision != profile.manifest_revision
            }
            NativeRpcEvidenceContext::Scoped(context) => {
                !profile.manifest_revision.is_empty()
                    || context.runtime_id != profile.runtime_id
                    || context.version != profile.runtime_version
                    || context.binary_hash != profile.binary_hash
                    || context.schema_hash != profile.schema_hash
                    || context.evidence_ref != profile.evidence_ref
                    || context.expires_at != profile.evidence_expires_at
                    || context.observed_at > admission.now
                    || context.scope.project_id.is_empty()
                    || context.scope.agent_id.is_empty()
                    || context.scope.session_id.is_empty()
                    || context.os.is_empty()
                    || context.mode != context.scope.mode
                    || context.model.as_ref().is_some_and(String::is_empty)
                    || context.effort.as_ref().is_some_and(String::is_empty)
            }
        }
    {
        return Err(native_rpc_error(
            ErrorCode::PluginNotReady,
            "Native RPC capability evidence is unavailable",
        ));
    }
    Ok(())
}

pub(super) fn native_rpc_error(
    code: wefton_foundation::core_error::ErrorCode,
    message: &str,
) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code,
        message: message.to_string(),
        details: std::collections::BTreeMap::new(),
    }
}

pub(crate) fn invalid_request(
    message: &str,
    method: &str,
    reason: &str,
    field: &str,
) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue};
    let mut error = native_rpc_error(ErrorCode::InvalidInput, message);
    for (key, value) in [("reason", reason), ("method", method), ("field", field)] {
        error
            .details
            .insert(key.into(), JsonValue::String(value.into()));
    }
    error
}

pub(super) fn native_rpc_unverified() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "Native RPC protocol is unverified".to_string(),
        details: std::collections::BTreeMap::new(),
    }
}

struct OpenCancellation<'a> {
    process: &'a dyn wefton_execution_ports::process::ProcessPort,
    cancel_ref: &'a str,
}

#[rustfmt::skip]
impl wefton_contracts::turn_contract::CancellationState for OpenCancellation<'_> {
    fn is_cancelled(&self) -> bool {
        self.process.cancellation_requested(self.cancel_ref).unwrap_or(true)
    }
    fn cancellation(&self) -> Option<wefton_contracts::turn_contract::CancellationRequest> {
        None
    }
}

#[rustfmt::skip]
impl NativeRpcTransport {
    fn open_with_resume(
        &self,
        request: &wefton_execution_ports::transport::RuntimeOpenRequest,
        resume: Option<&str>,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
        use wefton_contracts::platform_tree_records::{TreeCloseMode, TreeCloseStatus};
        use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
        use wefton_foundation::core_error::{ErrorCode, JsonValue};
        use crate::xport_native_rpc::{OuterIsolation, codex};
        let method = if resume.is_some() { codex::THREAD_RESUME } else { codex::THREAD_START };
        let context = &self._admission.caller_context;
        let access_field = match context {
            NativeRpcEvidenceContext::Full(_) => "mode",
            NativeRpcEvidenceContext::Scoped(_) => "write_access",
        };
        let checks = [
            ("runtime_id", request.runtime_id == self._config.profile.runtime_id),
            (access_field, context.mode_matches(request)),
            ("model", request.model.as_deref() == context.model().as_deref() && request.model.as_deref() == self._config.model.as_deref()),
            ("effort", &request.effort == context.effort() && request.effort == self._config.effort),
            ("scope", context.scope_matches(&request.scope)),
            ("cwd", request.cwd == self._config.cwd),
        ];
        if let Some((field, _)) = checks.into_iter().find(|(_, matches)| !matches) {
            return Err(invalid_request("Invalid native runtime request", method, "runtime_open_binding_mismatch", field));
        }
        let required = [
            ("threadId", resume.is_none_or(|id| !id.is_empty())),
            ("cancellation_ref", !request.cancellation_ref.is_empty()),
            ("plugin_version", !request.plugin_version.is_empty()),
        ];
        if let Some((field, _)) = required.into_iter().find(|(_, present)| !present) {
            return Err(invalid_request("Invalid native runtime request", method, "runtime_open_field_missing", field));
        }
        let account_login = crate::account_login::resolve_account_login_env(&request.runtime_id, &request.account_login_ref)?;
        let write = matches!(request.write_access, wefton_execution_ports::transport::RuntimeWriteAccess::Write);
        let sandbox_write = match self._config.thread_overrides.as_ref().and_then(|overrides| overrides.sandbox.as_ref()) {
            Some(OverrideSandbox::ReadOnly) => false,
            Some(OverrideSandbox::WorkspaceWrite | OverrideSandbox::DangerFullAccess) => true,
            None => matches!(self._config.sandbox, ThreadSandbox::WorkspaceWrite),
        };
        if write != sandbox_write {
            return Err(invalid_request("Runtime write access mismatch", method, "runtime_write_access_mismatch", "sandbox"));
        }
        let registry = reviewed_codex_registry(&self._config.methods, &self._config.admitted);
        #[cfg(test)]
        let registry = if self._fixture_codec { Vec::from(fixture_codex_registry(&self._config)) } else { registry };
        let mut admission = self._admission.clone();
        admission.now = self._clock.now();
        validate_native_rpc_config(&self._config, &admission, &registry)?;
        if self._process.cancellation_requested(&request.cancellation_ref)? {
            return Err(native_rpc_error(ErrorCode::InvalidTransition, "Runtime opening cancelled"));
        }
        let remaining = request.deadline.expires_at.saturating_duration_since(crate::rpc_client::deadline_after(0));
        let remaining_ms = u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX);
        if remaining_ms == 0 {
            return Err(native_rpc_error(ErrorCode::IoError, "Runtime opening deadline elapsed"));
        }
        let mut spawn_env = self._config.env.clone();
        if let Some(login) = account_login.as_ref() {
            spawn_env.extend(login.iter().map(|(k, v)| (k.clone(), v.clone())));
        }
        let spawn = ProcessSpawnRequest {
            command: self._config.command.clone(),
            argv: self._config.argv.clone(),
            cwd: self._config.cwd.clone(),
            environment: wefton_contracts::child_env::child_env(&self._parent_env, &spawn_env)?,
            controls: SpawnControls::none(),
            deadline: PlatformDeadline {
                operation_id: request.cancellation_ref.clone(),
                phase: "runtime_open".into(),
                remaining_ms,
                absolute_not_after_utc: None,
                clock_evidence: ClockEvidence::Unconfirmed,
            },
        };
        let mxc_cwd = crate::retained_process::verified_mxc_cwd(request, &admission.caller_context, method)?;
        let protocol_failure = std::sync::Arc::new(std::sync::Mutex::new(None));
        let failure_sink = protocol_failure.clone();
        let stderr_tail = std::sync::Arc::new(std::sync::Mutex::new(StderrTail::default()));
        let tail_sink = stderr_tail.clone();
        let process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort> = match &request.retained_backend {
            Some(binding) => std::sync::Arc::new(crate::retained_process::RetainedProcess::new(binding.clone(), self._process.clone(), request, &self._config.profile.runtime_version)?),
            None => self._process.clone(),
        };
        let channel = crate::rpc_client::spawn_rpc_client(
            process, &spawn,
            &crate::rpc_client::RpcClientOptions {
                request_timeout_ms: crate::rpc_client::default_request_timeout_ms(),
                drain_timeout_ms: crate::rpc_client::default_drain_timeout_ms(),
            },
            Box::new(move |error| {
                let mut slot = failure_sink.lock().unwrap_or_else(|poison| poison.into_inner());
                if slot.is_none() { *slot = Some(error); }
            }), Box::new(move |text: String| {
                // Bounded tail of the runtime's (already sanitized) stderr, named when it exits before answering.
                tail_sink.lock().unwrap_or_else(|poison| poison.into_inner()).push(&text);
            }),
        )?;
        let mut wire_config = self._config.clone();
        if let Some(cwd) = &mxc_cwd {
            wire_config.cwd = cwd.clone();
        }
        if let Some(model_id) = &self.runtime_model_id {
            wire_config.model = Some(model_id.clone());
        }
        let isolation = if mxc_cwd.is_some() {
            OuterIsolation::WindowsMxc
        } else if request.retained_backend.as_ref().is_some_and(|bound| {
            bound.backend().outer_bubblewrap_verified(bound.started())
        }) {
            OuterIsolation::Bubblewrap
        } else {
            OuterIsolation::None
        };
        let driver: std::sync::Arc<dyn crate::xport_native_rpc::NativeRpcDriver> = crate::xport_native_rpc::open_native_rpc_driver_observing(
            channel, wire_config, self._held.clone(), &admission, &registry, isolation, self.verified_progress,
        )?.into();
        let cancel = OpenCancellation { process: self._process.as_ref(), cancel_ref: &request.cancellation_ref };
        let opened = match resume {
            Some(id) => driver.resume_session(id, &request.deadline, &cancel),
            None => driver.start_session(Some(mxc_cwd.as_deref().unwrap_or(&request.cwd)), None, &request.deadline, &cancel),
        };
        let observed = protocol_failure.lock().unwrap_or_else(|poison| poison.into_inner()).take();
        let opened = match observed { Some(error) => Err(error), None => opened };
        let mut result = match opened {
            Ok(id) => match self._process.cancellation_requested(&request.cancellation_ref) {
                Ok(false) => Ok(id),
                Ok(true) => Err(native_rpc_error(ErrorCode::InvalidTransition, "Runtime opening cancelled")),
                Err(error) => Err(error),
            },
            Err(error) => Err(error),
        };
        if let Ok(id) = &result {
            let mut sessions = self._sessions.lock().unwrap_or_else(|poison| poison.into_inner());
            if sessions.get(id).is_none_or(|session| lifecycle::retired(session)) {
                let id = id.clone();
                sessions.insert(id.clone(), std::sync::Arc::new(NativeSession { driver, verified_progress: self.verified_progress, turn_lock: std::sync::Mutex::new(()), token_total: std::sync::Mutex::new(if resume.is_none() { Some([Some(0); 4]) } else { None }), state: std::sync::Mutex::new(lifecycle::State::default()), changed: std::sync::Condvar::new(), closed: std::sync::Mutex::new(None), failure: protocol_failure, stderr: stderr_tail }));
                return Ok(id);
            }
            result = Err(native_rpc_error(ErrorCode::Conflict, "Runtime session is already open"));
        }
        let mut error = result.expect_err("successful opens return above");
        let cleanup = driver.shutdown(TreeCloseMode::Cancel, &request.deadline);
        if !matches!(cleanup, Ok(ref done) if matches!(done.status, TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone)) {
            error.details.insert("cleanup".into(), JsonValue::String("cleanup_unconfirmed".into()));
            self._orphans.lock().unwrap_or_else(|poison| poison.into_inner()).push(driver);
        }
        // A runtime that exits before answering, or before it reads its first
        // request, is named with the tail of what it wrote to stderr.
        if matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "process_exited" || reason == "write_failed")
            && !error.details.contains_key("stderrTail")
        {
            let captured = stderr_tail.lock().unwrap_or_else(|poison| poison.into_inner()).render(&self._held);
            let tail = crate::rpc_client::format_stderr_tail(&captured);
            if !tail.is_empty() {
                error.message = format!("{}; runtime stderr: {tail}", error.message);
                error.details.insert("stderrTail".into(), JsonValue::String(tail));
            }
        }
        Err(wefton_foundation::core_error::wefton_error(
            error.code, &error.message, &error.details, &self._held,
        ))
    }
}

/// A sentence is bounded by its acceptance window alone.
struct NeverCancelled;
impl wefton_contracts::turn_contract::CancellationState for NeverCancelled {
    fn is_cancelled(&self) -> bool {
        false
    }
    fn cancellation(&self) -> Option<wefton_contracts::turn_contract::CancellationRequest> {
        None
    }
}

#[derive(Default)]
pub(super) struct StderrTail {
    text: String,
    skip_line: bool,
}

impl StderrTail {
    fn push(&mut self, mut text: &str) {
        const BYTES: usize = 32 * 1024;
        if self.skip_line {
            let Some((_, rest)) = text.split_once('\n') else {
                return;
            };
            self.skip_line = false;
            text = rest;
        }
        self.text.push_str(text);
        if self.text.len() > BYTES {
            // Start at a line boundary so no clipped secret reaches the redactor.
            let cut = self.text.len() - BYTES;
            if let Some(end) = self.text.as_bytes()[cut..].iter().position(|b| *b == b'\n') {
                self.text.drain(..cut + end + 1);
            } else {
                self.text.clear();
                self.skip_line = true;
            }
        }
    }

    fn render(&self, held: &wefton_foundation::redact::HeldValueRegistry) -> String {
        let mut lines: Vec<_> = self.text.lines().rev().take(20).collect();
        lines.reverse();
        let safe = wefton_foundation::redact::scrub_secrets(&lines.join("\n"), held);
        safe.lines()
            .map(|line| {
                // Trim only after redaction. Bound the bytes carried through
                // the record and the terminal notice even for non-ASCII logs.
                if line.len() <= 160 {
                    line.to_owned()
                } else {
                    format!("{}…", &line[..line.floor_char_boundary(157)])
                }
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

impl wefton_execution_ports::transport::TransportPort for NativeRpcTransport {
    fn runtime_id(&self) -> Option<&str> {
        Some(&self._config.profile.runtime_id)
    }
    fn offers_compaction(&self, _runtime_session_id: &str) -> bool {
        self._config.methods.compact.as_deref()
            == Some(crate::xport_native_rpc::codex::THREAD_COMPACT_START)
    }
    fn compact_runtime(
        &self,
        runtime_session_id: &str,
        request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> wefton_execution_ports::transport::RuntimeCompaction {
        use wefton_execution_ports::transport::RuntimeCompaction;
        let Some(session) = self
            ._sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(runtime_session_id)
            .cloned()
        else {
            return RuntimeCompaction::Interrupted;
        };
        let Ok(_turn) = session.turn_lock.try_lock() else {
            return RuntimeCompaction::Interrupted;
        };
        // Compaction can advance the thread total without a turn update here.
        *session
            .token_total
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = None;
        session.driver.compact(
            runtime_session_id,
            &request.deadline,
            &OpenCancellation {
                process: self._process.as_ref(),
                cancel_ref: &request.cancellation_ref,
            },
        )
    }
    fn open_runtime(
        &self,
        _request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        self.open_with_resume(_request, None)
    }
    fn send_turn(
        &self,
        request: &wefton_contracts::turn_contract::TurnRequest,
        on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    > {
        self.send_turn_with_acceptance(request, &mut |_| Ok(()), on_event)
    }
    #[rustfmt::skip]
    fn send_turn_with_acceptance(
        &self,
        request: &wefton_contracts::turn_contract::TurnRequest,
        on_accept: &mut dyn FnMut(&str) -> Result<(), wefton_foundation::core_error::WeftonError>,
        on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<wefton_contracts::turn_contract::TurnResult, wefton_foundation::core_error::WeftonError> {
        self.send_turn_observed(request, Some(on_accept), &mut |_| {}, on_event)
    }
    #[rustfmt::skip]
    fn send_turn_observed(
        &self,
        request: &wefton_contracts::turn_contract::TurnRequest,
        accept: Option<TurnAcceptCallback<'_>>,
        activity: &mut dyn FnMut(TurnActivity),
        on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<wefton_contracts::turn_contract::TurnResult, wefton_foundation::core_error::WeftonError>
    {
        let mut ignored = |_: &str| Ok(());
        let on_accept: TurnAcceptCallback<'_> = match accept {
            Some(accept) => accept,
            None => &mut ignored,
        };
        use wefton_contracts::platform_tree_records::{TreeCloseMode, TreeCloseStatus};
        use wefton_foundation::core_error::{ErrorCode, JsonValue};
        let session = self._sessions.lock().unwrap_or_else(|p| p.into_inner()).get(&request.runtime_session_id).cloned()
            .ok_or_else(|| native_rpc_error(ErrorCode::NotFound, "Unknown runtime session"))?;
        let _turn = session.turn_lock.try_lock().map_err(|_| native_rpc_error(ErrorCode::Conflict, "Runtime turn already active"))?;
        if !self._sessions.lock().unwrap_or_else(|p| p.into_inner()).get(&request.runtime_session_id).is_some_and(|current| std::sync::Arc::ptr_eq(current, &session)) {
            return Err(native_rpc_error(ErrorCode::NotFound, "Unknown runtime session"));
        }
        lifecycle::begin(&session, request)?;
        let cancel = OpenCancellation { process: self._process.as_ref(), cancel_ref: &request.cancellation_ref };
        let result = turn::run(&session, request, &cancel, self._clock.as_ref(), &self._held, on_accept, on_event, activity, self.runtime_model_id.as_deref());
        let closing = session.state.lock().unwrap_or_else(|p| p.into_inner()).closing;
        let result = match result {
            Ok(value) if value.ok => Ok(value),
            Ok(value) if closing => Ok(value),
            Ok(mut value) => {
                lifecycle::forget(self, &request.runtime_session_id, &session);
                let cleanup = lifecycle::shutdown(&session, TreeCloseMode::Cancel, &request.deadline);
                if !matches!(cleanup, Ok(ref done) if matches!(done.status, TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone)) {
                    value.cleanup = wefton_contracts::turn_contract::CleanupStatus::CleanupUnconfirmed;
                    self._orphans.lock().unwrap_or_else(|p| p.into_inner()).push(session.driver.clone());
                }
                Ok(value)
            }
            Err(error) if closing => Err(error),
            Err(mut error) => {
                let cleanup = lifecycle::shutdown(&session, TreeCloseMode::Cancel, &request.deadline);
                if !matches!(cleanup, Ok(ref done) if matches!(done.status, TreeCloseStatus::VerifiedDead | TreeCloseStatus::AlreadyGone)) {
                    error.details.insert("cleanup".into(), JsonValue::String("cleanup_unconfirmed".into()));
                    lifecycle::forget(self, &request.runtime_session_id, &session);
                    self._orphans.lock().unwrap_or_else(|p| p.into_inner()).push(session.driver.clone());
                } else {
                    error.details.insert("cleanup".into(), JsonValue::String("verified_stopped".into()));
                    lifecycle::retire(&session);
                }
                let tail = session.stderr.lock().unwrap_or_else(|p| p.into_inner()).render(&self._held);
                error.details.insert("stderrTail".into(), JsonValue::String(tail));
                Err(wefton_foundation::core_error::wefton_error(error.code, &error.message, &error.details, &self._held))
            }
        };
        lifecycle::finish(&session, &result);
        result
    }
    fn steer(
        &self,
        request: &wefton_contracts::steer::SteerRequest,
    ) -> Result<wefton_contracts::steer::SteerOutcome, wefton_foundation::core_error::WeftonError>
    {
        use wefton_contracts::steer::{SteerOutcome, SteerRequest, SteerStatus};
        if !native_rpc_can_steer(&self._config) {
            return Err(native_rpc_error(
                wefton_foundation::core_error::ErrorCode::Unsupported,
                "Operation is not supported",
            ));
        }
        let session = self
            ._sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&request.runtime_session_id)
            .cloned();
        let running = session.as_ref().and_then(|session| {
            let local = request.expected_turn_id.as_deref()?;
            Some((session, lifecycle::running_turn(session, local)?))
        });
        let Some((session, turn_id)) = running else {
            return Ok(SteerOutcome {
                status: SteerStatus::NotActive,
                turn_id: None,
            });
        };
        let window =
            std::time::Duration::from_millis(crate::acp_driver::steer_acceptance_window_ms());
        let deadline = wefton_contracts::turn_contract::TurnDeadline {
            expires_at: std::time::Instant::now() + window,
            cleanup_budget: window,
        };
        let outcome = session.driver.steer(
            &SteerRequest {
                expected_turn_id: Some(turn_id),
                ..request.clone()
            },
            &deadline,
            &NeverCancelled,
        )?;
        // The caller knows the turn by its own id.
        Ok(SteerOutcome {
            status: outcome.status,
            turn_id: request.expected_turn_id.clone(),
        })
    }
    fn interrupt(
        &self,
        request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    > {
        lifecycle::interrupt(self, request)
    }
    fn resume_runtime(
        &self,
        runtime_session_id: &str,
        request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> Result<String, wefton_foundation::core_error::WeftonError> {
        self.open_with_resume(request, Some(runtime_session_id))
    }
    fn drain(
        &self,
        request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> wefton_contracts::turn_contract::CloseResult {
        lifecycle::drain(self, request)
    }
}
