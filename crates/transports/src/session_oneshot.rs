use wefton_execution_ports::transport::{TurnAcceptCallback, TurnActivity};
pub fn parse_of_output(
    output: &wefton_foundation::core_error::JsonValue,
) -> crate::structured_cli::ParseMode {
    use crate::structured_cli::ParseMode;
    use wefton_foundation::core_error::JsonValue;
    match output {
        JsonValue::Object(fields) => match fields.get("format") {
            Some(JsonValue::String(format)) if format == "json" => ParseMode::Json,
            Some(JsonValue::String(format)) if format == "jsonl" => ParseMode::Jsonl,
            Some(JsonValue::String(format)) if format == "events" => ParseMode::Events,
            _ => ParseMode::Text,
        },
        _ => ParseMode::Text,
    }
}

/// The one-shot transport of a runtime, made from its start record.
pub fn manifest_transport(
    runtime: &str,
) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError> {
    use wefton_contracts::runtime_start;
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let strings =
        |words: Vec<String>| JsonValue::Array(words.into_iter().map(JsonValue::String).collect());
    let transport = runtime_start::record(runtime).and_then(|row| row.get("transport"));
    let Some(JsonValue::Object(mut fields)) = transport.cloned().map(crate::meta_muse::to_json)
    else {
        return Err(WeftonError {
            code: ErrorCode::InvalidInput,
            message: format!("{runtime} has no one-shot start record"),
            details: Default::default(),
        });
    };
    let args = strings(runtime_start::argv(runtime, "argv_template"));
    let write = match runtime_start::argv(runtime, "write_argv_template") {
        words if words.is_empty() => args.clone(),
        words => strings(words),
    };
    fields.insert("driver".into(), JsonValue::String("structured-cli".into()));
    fields.insert("args".into(), args);
    fields.insert("write_args".into(), write);
    Ok(JsonValue::Object(fields))
}

pub type AuthErrorClassifier = fn(&str) -> bool;

pub const AUTHENTICATION_REQUIRED_REASON: &str = "runtime_authentication_required";

#[derive(Clone, PartialEq, Eq)]
pub struct OneShotResume {
    pub runtime_session_id: String,
    pub send_instructions: bool,
}

impl std::fmt::Debug for OneShotResume {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OneShotResume")
            .field("runtime_session_id", &format_args!("<redacted>"))
            .field("send_instructions", &self.send_instructions)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct OneShotSessionOptions {
    pub cwd: std::path::PathBuf,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub options: std::collections::BTreeMap<String, String>,
    pub placeholders: std::collections::BTreeMap<String, String>,
    pub instructions: Option<String>,
    pub recap: Option<String>,
    pub write: bool,
    pub conversation: bool,
    pub resume: Option<crate::session_oneshot::OneShotResume>,
}

impl std::fmt::Debug for OneShotSessionOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OneShotSessionOptions(..)")
    }
}

pub fn windows_command_line_limit() -> usize {
    32767
}

pub fn check_command_length(
    argv: &[String],
    limit: usize,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
    let mut size = 1usize;
    for (index, arg) in argv.iter().enumerate() {
        if index > 0 {
            size = size.saturating_add(1);
        }
        let quoted = arg.is_empty() || arg.chars().any(|c| c == ' ' || c == '\t');
        if quoted {
            size = size.saturating_add(2);
        }
        let mut slashes = 0usize;
        for c in arg.chars() {
            if c == '\\' {
                slashes = slashes.saturating_add(1);
                continue;
            }
            size = size.saturating_add(slashes);
            if c == '"' {
                size = size.saturating_add(slashes).saturating_add(1);
            }
            size = size.saturating_add(c.len_utf16());
            slashes = 0;
        }
        size = size.saturating_add(slashes);
        if quoted {
            size = size.saturating_add(slashes);
        }
    }
    if size <= limit {
        return Ok(());
    }
    Err(WeftonError {
        code: ErrorCode::LimitExceeded,
        message: format!("Cannot start: command length {size} exceeds limit {limit}."),
        details: [
            (
                "size".into(),
                JsonValue::Number(JsonNumber::Unsigned(size as u64)),
            ),
            (
                "limit".into(),
                JsonValue::Number(JsonNumber::Unsigned(limit as u64)),
            ),
        ]
        .into(),
    })
}

pub(crate) fn non_secret_parent(
    parent: &wefton_contracts::child_env::ChildEnvironment,
    manifest: &wefton_foundation::core_error::JsonValue,
) -> wefton_contracts::child_env::ChildEnvironment {
    use wefton_foundation::core_error::JsonValue;
    let names = match manifest {
        JsonValue::Object(fields) => match fields.get("env_from") {
            Some(JsonValue::Object(names)) => Some(names),
            _ => None,
        },
        _ => None,
    };
    parent.iter().filter(|(key, _)| !names.is_some_and(|names| names.iter().any(|(name, reference)| name.eq_ignore_ascii_case(key) || matches!(reference, JsonValue::String(reference) if reference.eq_ignore_ascii_case(key))))).filter(|(key, _)| {
        // A native vendor turn, outside any sandbox, keeps its sign-in
        // lookup (HOME plus XDG_CONFIG_HOME/XDG_DATA_HOME) but never the
        // session socket directory or the state/cache folders.
        !wefton_contracts::child_env::NON_LOGIN_XDG_DIR_NAMES
            .iter()
            .any(|name| name.eq_ignore_ascii_case(key))
    }).map(|(key, value)| (key.clone(), value.clone())).collect()
}

pub(crate) fn manifest_env(
    manifest: &wefton_foundation::core_error::JsonValue,
) -> Result<wefton_contracts::child_env::ChildEnvironment, wefton_foundation::core_error::WeftonError>
{
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let mut env = wefton_contracts::child_env::ChildEnvironment::new();
    if let JsonValue::Object(fields) = manifest
        && let Some(value) = fields.get("env")
    {
        let JsonValue::Object(values) = value else {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: "invalid env".into(),
                details: Default::default(),
            });
        };
        for (key, value) in values {
            let JsonValue::String(value) = value else {
                return Err(WeftonError {
                    code: ErrorCode::InvalidInput,
                    message: "invalid env".into(),
                    details: Default::default(),
                });
            };
            if !key.to_ascii_uppercase().starts_with("WEFTON_") {
                env.insert(key.clone(), value.clone());
            }
        }
    }
    Ok(non_secret_parent(&env, manifest))
}

pub fn missing_session_warning(stderr_tail: &str, conversation_id: &str) -> bool {
    let text = stderr_tail.to_ascii_lowercase();
    !conversation_id.is_empty()
        && text.contains(&conversation_id.to_ascii_lowercase())
        && text.contains("session")
        && (text.contains("not found")
            || text.contains("does not exist")
            || text.contains("no project session found with id"))
}

#[derive(Clone)]
pub struct OneShotTransport {
    pub(crate) process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    pub(crate) held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
    pub(crate) active: std::sync::Arc<ActiveState>,
    pub(crate) parent_env: wefton_contracts::child_env::ChildEnvironment,
    pub(crate) manifest_transport: wefton_foundation::core_error::JsonValue,
    pub(crate) options: crate::session_oneshot::OneShotSessionOptions,
    pub(crate) session_id: std::sync::Arc<std::sync::Mutex<Option<String>>>,
    pub(crate) running: std::sync::Arc<std::sync::Mutex<()>>,
    pub(crate) resumed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(crate) cleanup_unconfirmed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(crate) cancellation: std::sync::Arc<
        std::sync::Mutex<Option<wefton_contracts::turn_contract::CancellationRequest>>,
    >,
    pub(crate) verified_windows_argv: bool,
    pub(crate) linux_tree: Option<wefton_contracts::platform_tree_records::ProcessTreeIdentity>,
    pub(crate) linux_tree_closed: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub(crate) verified_progress: bool,
    pub(crate) muse_compact_on_launch: bool,
    /// Resolved selected-account login overlays by runtime session id, stashed
    /// at open (failover selection) and applied to the per-turn spawn.
    pub(crate) open_logins: std::sync::Arc<
        std::sync::Mutex<
            std::collections::BTreeMap<String, wefton_contracts::child_env::ChildEnvironment>,
        >,
    >,
}

#[derive(Default)]
pub(crate) struct ActiveState {
    pub(crate) turn: std::sync::Mutex<Option<ActiveTurn>>,
    pub(crate) changed: std::sync::Condvar,
}
pub(crate) struct ActiveTurn {
    pub(crate) turn_id: String,
    pub(crate) session_id: String,
    pub(crate) outcome: Option<
        Result<
            wefton_contracts::turn_contract::TurnResult,
            wefton_foundation::core_error::WeftonError,
        >,
    >,
}
impl OneShotTransport {
    /// Test seam only: production transports always observe item notifications
    /// (the default), so no factory may route a build feature into this flag.
    #[doc(hidden)]
    pub fn with_item_observation_for_tests(mut self, enabled: bool) -> Self {
        self.verified_progress = enabled;
        self
    }

    pub fn with_held_values(
        mut self,
        held: std::sync::Arc<wefton_foundation::redact::HeldValueRegistry>,
    ) -> Self {
        self.held = held;
        self
    }

    #[cfg(target_os = "linux")]
    pub fn with_verified_linux_stdin(
        mut self,
        binding: &wefton_execution_ports::transport::RetainedRuntimeBinding,
    ) -> Result<Self, WeftonError> {
        if !matches!(
            binding.request().runtime_id.as_str(),
            "meta.muse" | "google.agy" | "pi.pi"
        ) || binding.request().scope.os != "linux"
            || !binding
                .backend()
                .outer_bubblewrap_verified(binding.started())
        {
            return Err(crate::session_oneshot_turn::acceptance_unconfirmed());
        }
        self.linux_tree = Some(binding.started().tree.clone());
        Ok(self)
    }

    #[cfg(target_os = "linux")]
    pub fn with_muse_compact_on_launch(mut self, compact: bool) -> Self {
        self.muse_compact_on_launch = compact;
        self
    }

    pub fn with_verified_windows_argv(mut self) -> Self {
        self.verified_windows_argv = true;
        self
    }

    /// Resolve the open request's selected account login (failover selection)
    /// and stash its environment overlay for the per-turn spawn. An unknown
    /// reference refuses the open; a legacy open without one clears any stash
    /// left by an earlier selected open of the same session.
    pub(crate) fn stash_open_login(
        &self,
        session_id: &str,
        request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> Result<(), WeftonError> {
        let login = crate::account_login::resolve_account_login_env(
            &request.runtime_id,
            &request.account_login_ref,
        )?;
        let mut open = self
            .open_logins
            .lock()
            .map_err(|_| lifecycle_error(ErrorCode::Conflict, "session_unavailable"))?;
        match login {
            Some(env) => {
                open.insert(session_id.to_owned(), env);
            }
            None => {
                open.remove(session_id);
            }
        }
        Ok(())
    }

    /// Stashed login overlay for one session, if its open selected an account.
    pub(crate) fn open_login_env(
        &self,
        session_id: &str,
    ) -> Option<wefton_contracts::child_env::ChildEnvironment> {
        self.open_logins.lock().ok()?.get(session_id).cloned()
    }
}

pub fn open_one_shot_transport(
    process: std::sync::Arc<dyn wefton_execution_ports::process::ProcessPort>,
    parent_env: wefton_contracts::child_env::ChildEnvironment,
    manifest_transport: wefton_foundation::core_error::JsonValue,
    options: crate::session_oneshot::OneShotSessionOptions,
) -> Result<crate::session_oneshot::OneShotTransport, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let invalid = |field: &str| WeftonError {
        code: ErrorCode::InvalidInput,
        message: format!("invalid {field}"),
        details: Default::default(),
    };
    let JsonValue::Object(fields) = &manifest_transport else {
        return Err(invalid("manifest"));
    };
    if fields.get("driver") != Some(&JsonValue::String("structured-cli".into())) {
        return Err(invalid("driver"));
    }
    if !matches!(fields.get("output"), Some(JsonValue::Object(output)) if matches!(output.get("format"), Some(JsonValue::String(format)) if ["text", "json", "jsonl", "events"].contains(&format.as_str())))
    {
        return Err(invalid("output"));
    }
    manifest_env(&manifest_transport)?;
    let request = crate::session_oneshot_turn::empty_spawn(&options);
    map_one_shot_launch(&manifest_transport, &options, "", request)?;
    let session_id = options
        .resume
        .as_ref()
        .map(|r| r.runtime_session_id.clone())
        .or_else(|| options.placeholders.get("{session_id}").cloned())
        .filter(|id| !id.is_empty());
    if options
        .resume
        .as_ref()
        .is_some_and(|resume| !valid_resume_id(&manifest_transport, &resume.runtime_session_id))
    {
        return Err(invalid("runtime_session_id"));
    }
    let resumed = options.resume.is_some();
    Ok(OneShotTransport {
        process,
        held: std::sync::Arc::new(wefton_foundation::redact::held_value_registry()),
        active: Default::default(),
        parent_env,
        manifest_transport,
        options,
        session_id: std::sync::Arc::new(std::sync::Mutex::new(session_id)),
        running: Default::default(),
        resumed: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(resumed)),
        cleanup_unconfirmed: Default::default(),
        cancellation: Default::default(),
        verified_windows_argv: false,
        linux_tree: None,
        linux_tree_closed: Default::default(),
        // The one-shot CLIs (cursor-agent, grok, muse) stream text and event
        // records while tools run; item observation is on by default because
        // release builds do not enable the stall-zero-a flag, and a false
        // default left tool activity unobserved there.
        verified_progress: true,
        muse_compact_on_launch: false,
        open_logins: Default::default(),
    })
}

use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

impl wefton_execution_ports::transport::TransportPort for OneShotTransport {
    fn open_runtime(
        &self,
        request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        let _guard = self
            .running
            .try_lock()
            .map_err(|_| lifecycle_error(ErrorCode::Conflict, "turn_in_progress"))?;
        if self
            .cleanup_unconfirmed
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(lifecycle_error(ErrorCode::Conflict, "cleanup_unconfirmed"));
        }
        let mut id = self
            .session_id
            .lock()
            .map_err(|_| lifecycle_error(ErrorCode::Conflict, "session_unavailable"))?;
        let id = match request.session_id.as_deref().filter(|sid| !sid.is_empty()) {
            Some(requested) => {
                *id = Some(requested.to_owned());
                requested.to_owned()
            }
            None => id.get_or_insert_with(fresh_id).clone(),
        };
        self.stash_open_login(&id, request)?;
        Ok(id)
    }
    fn offers_compaction(&self, runtime_session_id: &str) -> bool {
        self.muse_compact_on_launch
            && self
                .session_id
                .lock()
                .ok()
                .and_then(|id| id.clone())
                .as_deref()
                == Some(runtime_session_id)
    }
    fn compact_runtime(
        &self,
        runtime_session_id: &str,
        _request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> wefton_execution_ports::transport::RuntimeCompaction {
        if self.offers_compaction(runtime_session_id) {
            // Compaction is applied at launch via Muse's --context-compaction-* flags.
            wefton_execution_ports::transport::RuntimeCompaction::Completed(None)
        } else {
            wefton_execution_ports::transport::RuntimeCompaction::NotOffered
        }
    }
    fn send_turn(
        &self,
        request: &wefton_contracts::turn_contract::TurnRequest,
        on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
        crate::session_oneshot_turn::send(self, request, None, None, on_event)
    }
    fn send_turn_with_acceptance(
        &self,
        request: &wefton_contracts::turn_contract::TurnRequest,
        on_accept: &mut dyn FnMut(&str) -> Result<(), WeftonError>,
        on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
        self.send_turn_observed(request, Some(on_accept), &mut |_| {}, on_event)
    }
    fn send_turn_observed(
        &self,
        request: &wefton_contracts::turn_contract::TurnRequest,
        accept: Option<TurnAcceptCallback<'_>>,
        activity: &mut dyn FnMut(TurnActivity),
        on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
        if accept.is_some() && !self.verified_windows_argv && self.linux_tree.is_none() {
            return Err(crate::session_oneshot_turn::acceptance_unconfirmed());
        }
        crate::session_oneshot_turn::send(self, request, accept, Some(activity), on_event)
    }
    fn steer(
        &self,
        _request: &wefton_contracts::steer::SteerRequest,
    ) -> Result<wefton_contracts::steer::SteerOutcome, WeftonError> {
        Err(lifecycle_error(ErrorCode::Unsupported, "steer_unsupported"))
    }
    fn interrupt(
        &self,
        request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<wefton_contracts::turn_contract::TurnResult, WeftonError> {
        interrupt(self, request)
    }
    fn resume_runtime(
        &self,
        runtime_session_id: &str,
        request: &wefton_execution_ports::transport::RuntimeOpenRequest,
    ) -> Result<String, WeftonError> {
        if !valid_resume_id(&self.manifest_transport, runtime_session_id) {
            return Err(lifecycle_error(
                ErrorCode::InvalidInput,
                "runtime_session_id",
            ));
        }
        self.stash_open_login(runtime_session_id, request)?;
        let _guard = self
            .running
            .try_lock()
            .map_err(|_| lifecycle_error(ErrorCode::Conflict, "turn_in_progress"))?;
        if self
            .cleanup_unconfirmed
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(lifecycle_error(ErrorCode::Conflict, "cleanup_unconfirmed"));
        }
        *self
            .session_id
            .lock()
            .map_err(|_| lifecycle_error(ErrorCode::Conflict, "session_unavailable"))? =
            Some(runtime_session_id.to_string());
        self.resumed
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(runtime_session_id.to_string())
    }
    fn drain(
        &self,
        request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> wefton_contracts::turn_contract::CloseResult {
        use wefton_contracts::turn_contract::{CleanupStatus, CloseResult};
        let guard = self.running.try_lock();
        let mut stopped = guard.is_ok();
        if stopped
            && let Some(tree) = &self.linux_tree
            && !self
                .linux_tree_closed
                .load(std::sync::atomic::Ordering::SeqCst)
        {
            stopped = crate::captured_child::close_tree(self.process.as_ref(), tree, "", "drain")
                == wefton_execution_ports::bounded_run::BoundedCleanup::VerifiedDead;
            if stopped {
                self.linux_tree_closed
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                self.cleanup_unconfirmed
                    .store(false, std::sync::atomic::Ordering::SeqCst);
            }
        }
        stopped = stopped
            && !self
                .cleanup_unconfirmed
                .load(std::sync::atomic::Ordering::SeqCst);
        CloseResult {
            runtime_session_id: request.runtime_session_id.clone(),
            cleanup: if stopped {
                CleanupStatus::VerifiedStopped
            } else {
                CleanupStatus::CleanupUnconfirmed
            },
            reason: (!stopped).then(|| "cleanup_unconfirmed".into()),
        }
    }
}

fn valid_resume_id(manifest: &JsonValue, id: &str) -> bool {
    if id.is_empty() {
        return false;
    }
    match manifest {
        JsonValue::Object(fields) => match fields.get("resume_id_format") {
            None => true,
            Some(JsonValue::String(format)) if format == "ascii-token-128" => {
                id.len() <= 128
                    && id
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
            }
            _ => false,
        },
        _ => false,
    }
}

fn lifecycle_error(code: ErrorCode, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: reason.into(),
        details: [("reason".into(), JsonValue::String(reason.into()))].into(),
    }
}

pub use crate::session_oneshot_argv::{OneShotLaunch, map_one_shot_launch};

use wefton_contracts::turn_contract::{CancellationRequest, CleanupStatus, TurnResult, TurnStatus};
use wefton_execution_ports::process::ProcessSpawnRequest;

pub(crate) fn fresh_id() -> String {
    crate::meta_muse::new_session_uuid()
}

pub(crate) fn interrupt(
    transport: &OneShotTransport,
    request: &CancellationRequest,
) -> Result<TurnResult, WeftonError> {
    use wefton_foundation::core_error::ErrorCode;
    let mut state = transport
        .active
        .turn
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let active = state
        .as_ref()
        .filter(|active| active.turn_id == request.turn_id && active.outcome.is_none())
        .ok_or_else(|| WeftonError {
            code: ErrorCode::NotFound,
            message: "unknown active turn".into(),
            details: Default::default(),
        })?;
    let session_id = active.session_id.clone();
    *transport
        .cancellation
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = Some(request.clone());
    let now = std::time::Instant::now();
    let cleanup_end = now
        .checked_add(request.deadline.cleanup_budget)
        .unwrap_or(now);
    let end = if request.deadline.expires_at > now {
        request.deadline.expires_at.min(cleanup_end)
    } else {
        cleanup_end
    };
    loop {
        if let Some(outcome) = state
            .as_ref()
            .filter(|active| active.turn_id == request.turn_id)
            .and_then(|active| active.outcome.clone())
        {
            let mut result = outcome?;
            result.runtime_session_id = session_id.clone();
            return Ok(result);
        }
        let remaining = end.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Ok(TurnResult {
                failure_class: None,
                failure_detail: None,
                failure_retry_after_ms: None,
                quota_windows: Vec::new(),
                refusals: Vec::new(),
                ok: false,
                status: TurnStatus::Cancelled,
                reply: None,
                reason: Some("cleanup_unconfirmed".into()),
                turn_id: request.turn_id.clone(),
                runtime_session_id: session_id,
                request_message_ids: vec![],
                addressed_message_ids: vec![],
                duration_ms: 0,
                exit_code: None,
                os_error_code: None,
                cleanup: CleanupStatus::CleanupUnconfirmed,
                usage: None,
            });
        }
        let (next, _) = transport
            .active
            .changed
            .wait_timeout(state, remaining)
            .unwrap_or_else(|p| p.into_inner());
        state = next;
    }
}

pub(crate) struct TrackedProcess<'a> {
    pub(crate) inner: &'a dyn wefton_execution_ports::process::ProcessPort,
    pub(crate) linux_tree_closed: &'a std::sync::atomic::AtomicBool,
    pub(crate) closed: std::sync::atomic::AtomicBool,
    pub(crate) started: std::sync::atomic::AtomicBool,
}
impl wefton_execution_ports::process::ProcessPort for TrackedProcess<'_> {
    fn git_runner(&self) -> &dyn wefton_execution_ports::process::GitRunPort {
        self.inner.git_runner()
    }

    fn spawn(
        &self,
        r: &ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        self.inner.spawn(r)
    }
    fn spawn_owned(
        &self,
        r: &ProcessSpawnRequest,
    ) -> wefton_execution_ports::process::SpawnOutcome {
        let result = self.inner.spawn_owned(r);
        if matches!(
            result,
            wefton_execution_ports::process::SpawnOutcome::Started(_)
                | wefton_execution_ports::process::SpawnOutcome::Uncertain { .. }
        ) {
            self.started
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        result
    }
    fn spawn_detached(
        &self,
        r: &ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        self.inner.spawn_detached(r)
    }
    fn wait_exit(
        &self,
        t: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        d: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        self.inner.wait_exit(t, d)
    }
    fn check_fresh_identity(
        &self,
        r: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        self.inner.check_fresh_identity(r)
    }
    fn sample_activity(
        &self,
        t: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        self.inner.sample_activity(t)
    }
    fn sample_process_members(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Option<Vec<(u32, String)>> {
        self.inner.sample_process_members(tree)
    }
    fn limit_stop_reason(
        &self,
        tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Option<wefton_execution_ports::process::LimitStop> {
        self.inner.limit_stop_reason(tree)
    }
    fn close_tree(
        &self,
        r: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        let result = self.inner.close_tree(r);
        if matches!(&result, Ok(result) if matches!(result.status, wefton_contracts::platform_tree_records::TreeCloseStatus::VerifiedDead | wefton_contracts::platform_tree_records::TreeCloseStatus::AlreadyGone))
        {
            self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
            self.linux_tree_closed
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        result
    }
}

pub(crate) struct CancelGuard<'a> {
    pub(crate) transport: &'a OneShotTransport,
    pub(crate) turn_id: &'a str,
}
impl Drop for CancelGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut pending) = self.transport.cancellation.lock()
            && pending
                .as_ref()
                .is_some_and(|request| request.turn_id == self.turn_id)
        {
            *pending = None;
        }
    }
}
