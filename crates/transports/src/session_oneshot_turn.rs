use crate::captured_child::{CaptureObserver, TransportEventMark};
use crate::oneshot_model_flags::NestedOutputMap;
use crate::session_oneshot::{
    CancelGuard, OneShotSessionOptions, OneShotTransport, TrackedProcess, fresh_id,
    map_one_shot_launch, parse_of_output,
};
use crate::session_oneshot_argv::map_launch_with_output;
use crate::structured_cli::{ParseMode, StructuredCliRequest, run_structured_cli};
use wefton_contracts::platform_tree_records::{
    AssignmentStatus, ProcessTreeIdentity, SupervisionMechanism,
};
use wefton_contracts::turn_contract::{
    CancellationRequest, CancellationState, CleanupStatus, FailureClass, TurnEvent, TurnEventKind,
    TurnRequest, TurnResult, TurnStatus,
};
use wefton_execution_ports::process::{ProcessSpawnRequest, SpawnControls};
use wefton_execution_ports::transport::{TurnAcceptCallback, TurnActivity};
use wefton_foundation::core_error::{JsonValue, WeftonError};

pub(crate) fn empty_spawn(options: &OneShotSessionOptions) -> ProcessSpawnRequest {
    use wefton_contracts::platform_records::{ClockEvidence, PlatformDeadline};
    ProcessSpawnRequest {
        command: String::new(),
        argv: vec![],
        cwd: options.cwd.clone(),
        environment: Default::default(),
        controls: SpawnControls::none(),
        deadline: PlatformDeadline {
            operation_id: String::new(),
            phase: String::new(),
            remaining_ms: 0,
            absolute_not_after_utc: None,
            clock_evidence: ClockEvidence::Unconfirmed,
        },
    }
}
struct Live<'a> {
    transport: &'a OneShotTransport,
    turn: &'a TurnRequest,
}
impl CancellationState for Live<'_> {
    fn is_cancelled(&self) -> bool {
        self.cancellation().is_some()
            || self
                .transport
                .process
                .cancellation_requested(&self.turn.cancellation_ref)
                .unwrap_or(false)
    }
    fn cancellation(&self) -> Option<CancellationRequest> {
        self.transport.cancellation.lock().ok().and_then(|request| {
            request
                .as_ref()
                .filter(|request| request.turn_id == self.turn.turn_id)
                .cloned()
        })
    }
}

pub(crate) fn acceptance_unconfirmed() -> WeftonError {
    WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "Verified transport acceptance is unavailable / 無法確認傳輸已接收回合".into(),
        details: [(
            "reason".into(),
            JsonValue::String("transport_accept_unconfirmed".into()),
        )]
        .into(),
    }
}

#[derive(Clone, Copy)]
enum Stream {
    Muse,
    Grok,
    Pi,
    Opaque,
}

impl Stream {
    /// Tool execution lifecycle for the pi JSON wire: `tool_execution_start`
    /// and `tool_execution_end` carry the running tool in `toolCallId` (pi
    /// `docs/json.md`). Returns true for a start, false for an end.
    fn pi_tool_lifecycle(event: &JsonValue) -> Option<(bool, String)> {
        let JsonValue::Object(event) = event else {
            return None;
        };
        let started = match event.get("type") {
            Some(JsonValue::String(kind)) if kind == "tool_execution_start" => true,
            Some(JsonValue::String(kind)) if kind == "tool_execution_end" => false,
            _ => return None,
        };
        match event.get("toolCallId") {
            Some(JsonValue::String(id)) if !id.is_empty() => Some((started, id.clone())),
            _ => None,
        }
    }

    fn assistant_text(self, event: &JsonValue) -> Option<&str> {
        let JsonValue::Object(event) = event else {
            return None;
        };
        let (record, key, kind, field) = match self {
            Self::Muse => {
                let JsonValue::Object(payload) = event.get("payload")? else {
                    return None;
                };
                (payload, "kind", "run_output_delta", "text")
            }
            Self::Grok => (event, "type", "text", "data"),
            Self::Pi => {
                // pi streams assistant text as `message_update` records
                // carrying `assistantMessageEvent.text_delta` (pi
                // `docs/json.md`); anything else is not text.
                if !matches!(event.get("type"), Some(JsonValue::String(kind)) if kind == "message_update")
                {
                    return None;
                }
                let JsonValue::Object(nested) = event.get("assistantMessageEvent")? else {
                    return None;
                };
                (nested, "type", "text_delta", "delta")
            }
            Self::Opaque => return None,
        };
        if !matches!(record.get(key), Some(JsonValue::String(actual)) if actual == kind) {
            return None;
        }
        match record.get(field)? {
            JsonValue::String(text) if !text.is_empty() => Some(text),
            _ => None,
        }
    }
}

struct Streaming<'a> {
    mode: Stream,
    turn: &'a TurnRequest,
    held: &'a wefton_foundation::redact::HeldValueRegistry,
    emit: &'a mut dyn FnMut(TurnEvent),
}

fn observed(turn: &TurnRequest, event: TurnEventKind) -> TurnEvent {
    TurnEvent {
        turn_id: turn.turn_id.clone(),
        runtime_session_id: turn.runtime_session_id.clone(),
        request_message_ids: turn.prompt_member_ids.clone(),
        observed_at: std::time::SystemTime::now(),
        event,
    }
}

mod diagnostic;
mod muse_tools;

#[derive(Default)]
struct Quiet<'turn, 'accept, 'signal> {
    activity: Option<&'signal mut dyn FnMut(TurnActivity)>,
    streaming: Option<Streaming<'turn>>,
    events: Vec<JsonValue>,
    resume_id: Option<String>,
    warned: bool,
    diagnostic: diagnostic::FirstError,
    linux_tree: Option<&'turn ProcessTreeIdentity>,
    accept: Option<(&'turn str, TurnAcceptCallback<'accept>)>,
    /// Set when any tool lifecycle event (start or end) is emitted. When the
    /// stream carries none, the turn reports tool activity as unknown
    /// (never report 0 for an unreported stream).
    tool_lifecycle_seen: bool,
    muse_tools: muse_tools::MuseTools,
    process: Option<&'turn dyn wefton_execution_ports::process::ProcessPort>,
    process_tree: Option<ProcessTreeIdentity>,
    original_processes: Option<Vec<(u32, String)>>,
    running_processes: Vec<String>,
}
impl Quiet<'_, '_, '_> {
    fn record_running(&mut self, after: Option<Vec<(u32, String)>>) {
        if let (Some(before), Some(after)) = (&self.original_processes, after) {
            self.running_processes.extend(
                after
                    .into_iter()
                    .filter(|entry| !before.contains(entry))
                    .map(|(_, name)| name),
            );
            self.running_processes.sort();
            self.running_processes.dedup();
        }
    }
}
impl CaptureObserver for Quiet<'_, '_, '_> {
    fn on_started(&mut self, tree: &ProcessTreeIdentity) -> Result<(), WeftonError> {
        self.process_tree = Some(tree.clone());
        self.original_processes = self
            .process
            .and_then(|process| process.sample_process_members(tree));
        let Some((project, accept)) = self.accept.take() else {
            return Ok(());
        };
        let verified = match self.linux_tree {
            Some(expected) => {
                tree == expected
                    && tree.scope.os == "linux"
                    && (tree.assignment_status == AssignmentStatus::Verified
                        || (tree.supervision_mechanism == SupervisionMechanism::ProcessGroup
                            && tree.assignment_status == AssignmentStatus::NotApplicable))
            }
            None => {
                tree.scope.os == "windows"
                    && tree.supervision_mechanism == SupervisionMechanism::Job
                    && tree.assignment_status == AssignmentStatus::Verified
            }
        };
        if !verified
            || tree.scope.project_id.as_deref() != Some(project)
            || tree.owner_epoch == 0
            || tree.root_pid == 0
            || tree.root_start_identity.is_empty()
            || tree.tree_id.is_empty()
        {
            return Err(acceptance_unconfirmed());
        }
        accept(&tree.tree_id)
    }
    fn before_cleanup(
        &mut self,
        process: &dyn wefton_execution_ports::process::ProcessPort,
        tree: &ProcessTreeIdentity,
        exit_code: Option<i32>,
    ) -> Result<(), WeftonError> {
        self.record_running(process.sample_process_members(tree));
        // A memory stop with a root that exited zero notes the kill and
        // the finished turn stands; any other end fails as before.
        if let Some(noted) = crate::captured_child::check_limit_stop_or_note(
            process.limit_stop_reason(tree),
            exit_code == Some(0),
        )? {
            self.events
                .push(crate::captured_child::memory_kill_note(&noted));
        }
        Ok(())
    }
    fn on_spawn_refused(&mut self, error: &WeftonError) -> Result<(), WeftonError> {
        if self.accept.is_none() {
            return Ok(());
        }
        let token = |key: &str| match error.details.get(key) {
            Some(JsonValue::String(value))
                if !value.is_empty()
                    && value.len() <= 96
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') =>
            {
                Some(value.clone())
            }
            _ => None,
        };
        let reason = token("reason").unwrap_or_else(|| "prepared_spawn_refused".into());
        let mut details = [("reason".into(), JsonValue::String(reason))]
            .into_iter()
            .collect::<std::collections::BTreeMap<_, _>>();
        if let Some(stage) = token("stage") {
            details.insert("stage".into(), JsonValue::String(stage));
        }
        if let Some(code @ JsonValue::Number(_)) = error.details.get("win32") {
            details.insert("win32".into(), code.clone());
        }
        Err(WeftonError {
            code: error.code,
            message: if self.linux_tree.is_some() {
                "Retained Linux CLI could not start / Linux 執行環境無法啟動"
            } else {
                "Prepared Windows Muse could not start / 預先綁定的 Windows Muse 無法啟動"
            }
            .into(),
            details,
        })
    }
    fn on_input_ready(&mut self) {
        if let Some(signal) = &mut self.activity {
            signal(TurnActivity::PromptHandedOver);
        }
    }
    fn on_activity(&mut self) {
        if let Some(signal) = &mut self.activity {
            signal(TurnActivity::RuntimeActivity);
        }
    }
    fn on_stderr_chunk(&mut self, bytes: &[u8]) {
        self.diagnostic.observe(bytes);
    }
    fn on_stderr(&mut self, tail: &str) -> bool {
        let missing = self
            .resume_id
            .as_ref()
            .is_some_and(|id| crate::session_oneshot::missing_session_warning(tail, id));
        self.warned |= missing;
        missing
    }
    fn on_event(&mut self, event: &JsonValue) {
        use wefton_foundation::output_sanitize::{
            CsiPattern, OscNewline, OutputSanitizeOptions, sanitize_output_value,
        };
        let event = sanitize_output_value(
            event.clone(),
            &OutputSanitizeOptions {
                csi_pattern: CsiPattern::Output,
                osc_newline: OscNewline::Span,
            },
        );
        if let Some(streaming) = self.streaming.as_mut()
            && matches!(streaming.mode, Stream::Muse)
        {
            for event in self.muse_tools.observe(&event) {
                self.tool_lifecycle_seen |= matches!(event, TurnEventKind::ToolStart { .. });
                (streaming.emit)(observed(streaming.turn, event));
            }
        }
        if let Some(streaming) = self.streaming.as_mut()
            && matches!(streaming.mode, Stream::Pi)
            && let Some((start, activity_id)) = Stream::pi_tool_lifecycle(&event)
        {
            let event = if start {
                TurnEventKind::ToolStart { activity_id }
            } else {
                TurnEventKind::ToolEnd { activity_id }
            };
            (streaming.emit)(observed(streaming.turn, event));
            self.tool_lifecycle_seen = true;
        }
        if let Some(streaming) = self.streaming.as_mut()
            && let Some(text) = streaming.mode.assistant_text(&event)
        {
            let text = wefton_foundation::redact::scrub_secrets(text, streaming.held);
            (streaming.emit)(observed(streaming.turn, TurnEventKind::Text { text }));
        }
        self.events.push(event);
    }
    fn on_transport_event(&mut self, _: &TransportEventMark) {}
    fn is_final_result(&mut self, _: &str) -> bool {
        false
    }
    fn on_result(&mut self) -> bool {
        let after = self
            .process
            .zip(self.process_tree.as_ref())
            .and_then(|(process, tree)| process.sample_process_members(tree));
        self.record_running(after);
        false
    }
}
pub(crate) fn send(
    transport: &OneShotTransport,
    turn: &TurnRequest,
    on_accept: Option<TurnAcceptCallback<'_>>,
    activity: Option<&mut dyn FnMut(TurnActivity)>,
    on_event: &mut dyn FnMut(TurnEvent),
) -> Result<TurnResult, WeftonError> {
    let _guard = transport.running.try_lock().map_err(|_| WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Conflict,
        message: "turn already in progress".into(),
        details: [(
            "reason".into(),
            JsonValue::String("turn_in_progress".into()),
        )]
        .into(),
    })?;
    if transport
        .cleanup_unconfirmed
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        return Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::Conflict,
            message: "previous process cleanup unconfirmed".into(),
            details: [(
                "reason".into(),
                JsonValue::String("cleanup_unconfirmed".into()),
            )]
            .into(),
        });
    }
    {
        let mut state = transport
            .active
            .turn
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        *state = Some(crate::session_oneshot::ActiveTurn {
            turn_id: turn.turn_id.clone(),
            session_id: turn.runtime_session_id.clone(),
            outcome: None,
        });
    }
    let outcome = (|| {
        let _cancel_guard = CancelGuard {
            transport,
            turn_id: &turn.turn_id,
        };
        let cancel = Live { transport, turn };
        if turn.deadline.expires_at <= std::time::Instant::now() {
            return Ok(TurnResult {
                failure_class: None,
                failure_detail: None,
                failure_retry_after_ms: None,
                quota_windows: Vec::new(),
                refusals: Vec::new(),
                ok: false,
                status: TurnStatus::TimedOut,
                reply: None,
                reason: Some("Timeout".into()),
                turn_id: turn.turn_id.clone(),
                runtime_session_id: turn.runtime_session_id.clone(),
                request_message_ids: turn.prompt_member_ids.clone(),
                addressed_message_ids: vec![],
                duration_ms: 0,
                exit_code: None,
                os_error_code: None,
                cleanup: CleanupStatus::VerifiedStopped,
                usage: None,
            });
        }
        let mut options = transport.options.clone();
        if let Ok(id) = transport.session_id.lock()
            && let Some(id) = id.as_ref()
        {
            options
                .placeholders
                .insert("{session_id}".into(), id.clone());
        }

        let flag_resume = transport.options.conversation
            && matches!(&transport.manifest_transport, JsonValue::Object(fields)
                if fields.contains_key("resume_flag") && !fields.contains_key("continuity"));
        if flag_resume && transport.resumed.load(std::sync::atomic::Ordering::SeqCst) {
            options.resume = transport
                .session_id
                .lock()
                .ok()
                .and_then(|id| id.clone())
                .map(|runtime_session_id| crate::session_oneshot::OneShotResume {
                    runtime_session_id,
                    send_instructions: false,
                });
        }
        let (launch, nested_output) = map_launch_with_output(
            &transport.manifest_transport,
            &options,
            &turn.text,
            empty_spawn(&transport.options),
        )?;
        if on_accept.is_some()
            && (launch.input.is_some() != transport.linux_tree.is_some()
                || options.conversation
                || options.resume.is_some())
        {
            return Err(acceptance_unconfirmed());
        }
        let output = match &transport.manifest_transport {
            JsonValue::Object(fields) => fields.get("output").unwrap_or(&JsonValue::Null),
            _ => &JsonValue::Null,
        };
        let parse = parse_of_output(output);

        let muse_stream = crate::meta_muse::is_muse_stream(output);
        let pi_stream = crate::pi_pi::is_pi_stream(&transport.manifest_transport);
        let grok_stream = crate::xai_grok::is_grok_stream(&transport.manifest_transport);
        let declares_event_map =
            matches!(output, JsonValue::Object(fields) if fields.keys().any(|key| key != "format"));
        let declares_json_map =
            matches!(output, JsonValue::Object(fields) if fields.contains_key("reply_field"));
        let invalid_output = |_| WeftonError {
            code: wefton_foundation::core_error::ErrorCode::InvalidInput,
            message: "invalid output".into(),
            details: Default::default(),
        };
        let (event_map, json_map) = match (nested_output, &parse) {
            (Some(NestedOutputMap::Events(map)), _) => (Some(map), None),
            (Some(NestedOutputMap::Json(map)), _) => (None, Some(map)),
            (None, ParseMode::Events) if declares_event_map && !muse_stream => (
                Some(crate::structured_cli::normalize_event_map(output).map_err(invalid_output)?),
                None,
            ),
            (None, ParseMode::Json) if declares_json_map => (
                None,
                Some(crate::structured_cli::normalize_json_map(output).map_err(invalid_output)?),
            ),
            _ => (None, None),
        };
        let stream = if muse_stream {
            Stream::Muse
        } else if crate::turn_usage::source_for_manifest(&transport.manifest_transport)
            == "xai.grok"
        {
            Stream::Grok
        } else if pi_stream {
            Stream::Pi
        } else {
            Stream::Opaque
        };
        let mut request = StructuredCliRequest {
            command: launch.request.command,
            argv: launch.request.argv,
            cwd: launch.request.cwd,
            env: crate::session_oneshot::manifest_env(&transport.manifest_transport)?,
            exact_env: false,
            input: launch.input.map(String::into_bytes),
            timeout_ms: turn
                .deadline
                .expires_at
                .saturating_duration_since(std::time::Instant::now())
                .as_millis()
                .min(u128::from(u64::MAX))
                .max(1) as u64,
            max_output_bytes: None,
            parse,
            event_map,
            json_map,
            reply_pattern: None,
            result_grace_ms: 1000,
        };
        let tracked = TrackedProcess {
            inner: transport.process.as_ref(),
            linux_tree_closed: &transport.linux_tree_closed,
            closed: std::sync::atomic::AtomicBool::new(false),
            started: std::sync::atomic::AtomicBool::new(false),
        };
        let mut parent_env = crate::session_oneshot::non_secret_parent(
            &transport.parent_env,
            &transport.manifest_transport,
        );
        // The ambient parent also carries the daemon's vendor folder
        // variables; a vendor's program never sees them (its own login
        // comes from the manifest literals and the login env below,
        // which name guest paths). Read from the one daemon list, so
        // no second list can drift.
        parent_env.retain(|key, _| {
            use wefton_contracts::child_env::{
                LOGIN_XDG_DIR_NAMES as LOGIN, NON_LOGIN_XDG_DIR_NAMES as NON_LOGIN,
                PERSON_FOLDER_VAR_NAMES as PERSON,
            };
            !(PERSON.iter().any(|name| name.eq_ignore_ascii_case(key))
                && !LOGIN.iter().any(|name| name.eq_ignore_ascii_case(key))
                && !NON_LOGIN.iter().any(|name| name.eq_ignore_ascii_case(key)))
        });
        if let Some(login) = transport.open_login_env(&turn.runtime_session_id) {
            parent_env.extend(login);
        }
        if transport.verified_progress {
            on_event(observed(
                turn,
                TurnEventKind::Progress {
                    detail: JsonValue::Object(
                        [(
                            "tool_activity".into(),
                            JsonValue::String("unobservable".into()),
                        )]
                        .into(),
                    ),
                },
            ));
        }
        let mut observer = Quiet {
            activity,
            linux_tree: transport.linux_tree.as_ref(),
            process: Some(transport.process.as_ref()),
            accept: on_accept.map(|accept| (turn.project_id.as_str(), accept)),
            streaming: transport.verified_progress.then_some(Streaming {
                mode: stream,
                turn,
                held: transport.held.as_ref(),
                emit: on_event,
            }),
            resume_id: transport
                .resumed
                .load(std::sync::atomic::Ordering::SeqCst)
                .then(|| options.placeholders.get("{session_id}").cloned())
                .flatten(),
            ..Default::default()
        };
        let result = run_structured_cli(&tracked, &parent_env, &request, &cancel, &mut observer)
            .inspect_err(|_| {
                if tracked.started.load(std::sync::atomic::Ordering::SeqCst)
                    && !tracked.closed.load(std::sync::atomic::Ordering::SeqCst)
                {
                    transport
                        .cleanup_unconfirmed
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                }
            })?;
        let result = if muse_stream {
            crate::meta_muse::remap_muse_result(result)
        } else if pi_stream {
            crate::pi_pi::remap_pi_result(result)
        } else if grok_stream {
            crate::xai_grok::remap_grok_result(result)
        } else if crate::antigravity::is_agy_print(&transport.manifest_transport) {
            crate::antigravity::remap_print_result(result)
        } else {
            result
        };
        let mut result = if result.reason
            == Some(crate::structured_cli::StructuredFailureReason::ResumeMissing)
            && tracked.closed.load(std::sync::atomic::Ordering::SeqCst)
            && !cancel.is_cancelled()
        {
            let id = fresh_id();
            if flag_resume {
                options.resume = None;
            }
            options
                .placeholders
                .insert("{session_id}".into(), id.clone());
            let prompt = [
                options.instructions.as_deref(),
                options.recap.as_deref(),
                Some(turn.text.as_str()),
            ]
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
            let launch = map_one_shot_launch(
                &transport.manifest_transport,
                &options,
                &prompt,
                empty_spawn(&options),
            )?;
            request.command = launch.request.command;
            request.argv = launch.request.argv;
            request.input = launch.input.map(String::into_bytes);
            request.timeout_ms = turn
                .deadline
                .expires_at
                .saturating_duration_since(std::time::Instant::now())
                .as_millis()
                .min(u128::from(u64::MAX)) as u64;
            observer.resume_id = None;
            observer.diagnostic = Default::default();
            if request.timeout_ms == 0 {
                result
            } else {
                if let Ok(mut session_id) = transport.session_id.lock() {
                    *session_id = Some(id);
                }
                transport
                    .resumed
                    .store(false, std::sync::atomic::Ordering::SeqCst);
                tracked
                    .closed
                    .store(false, std::sync::atomic::Ordering::SeqCst);
                tracked
                    .started
                    .store(false, std::sync::atomic::Ordering::SeqCst);
                run_structured_cli(&tracked, &parent_env, &request, &cancel, &mut observer)
                    .inspect_err(|_| {
                        if tracked.started.load(std::sync::atomic::Ordering::SeqCst)
                            && !tracked.closed.load(std::sync::atomic::Ordering::SeqCst)
                        {
                            transport
                                .cleanup_unconfirmed
                                .store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                    })?
            }
        } else {
            result
        };
        if result.reason == Some(crate::structured_cli::StructuredFailureReason::ResumeMissing)
            && cancel.is_cancelled()
        {
            result.status = TurnStatus::Cancelled;
            result.reason = Some(crate::structured_cli::StructuredFailureReason::Cancelled);
        }
        if result.reason == Some(crate::structured_cli::StructuredFailureReason::ResumeMissing)
            && turn.deadline.expires_at <= std::time::Instant::now()
        {
            result.status = TurnStatus::TimedOut;
            result.reason = Some(crate::structured_cli::StructuredFailureReason::Timeout);
        }
        let unconfirmed = result.cleanup == CleanupStatus::CleanupUnconfirmed;
        if unconfirmed {
            transport
                .cleanup_unconfirmed
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        if observer.warned {
            observer.events.insert(
                0,
                JsonValue::Object(
                    [("resumeState".into(), JsonValue::String("stale".into()))].into(),
                ),
            );
        }
        let events = std::mem::take(&mut observer.events);
        let running_processes = std::mem::take(&mut observer.running_processes);
        let tool_lifecycle_seen = observer.tool_lifecycle_seen;
        // The Muse remap has already replaced this sign-in diagnostic with
        // the login instruction. Its captured copy can name the sign-in file.
        if result.reason.is_some()
            && !(muse_stream && result.typed_class == Some(FailureClass::AuthFailed))
        {
            observer.diagnostic.prepend(&mut result.stderr_tail);
        }
        drop(observer);
        if !running_processes.is_empty() {
            on_event(observed(
                turn,
                TurnEventKind::Progress {
                    detail: JsonValue::Object(
                        [
                            ("kind".into(), JsonValue::String("running_processes".into())),
                            (
                                "names".into(),
                                JsonValue::Array(
                                    running_processes
                                        .into_iter()
                                        .map(|name| {
                                            JsonValue::String(
                                                wefton_foundation::redact::scrub_secrets(
                                                    &name,
                                                    &transport.held,
                                                ),
                                            )
                                        })
                                        .collect(),
                                ),
                            ),
                        ]
                        .into(),
                    ),
                },
            ));
        }
        for event in events {
            on_event(TurnEvent {
                turn_id: turn.turn_id.clone(),
                runtime_session_id: turn.runtime_session_id.clone(),
                request_message_ids: turn.prompt_member_ids.clone(),
                observed_at: std::time::SystemTime::now(),
                event: TurnEventKind::Progress { detail: event },
            });
        }
        // When the vendor's one-shot output carries no tool
        // lifecycle events, report tool activity as unknown (never 0), in
        // both the JSON detail and the bilingual human text.
        if transport.verified_progress && !tool_lifecycle_seen {
            on_event(observed(
                turn,
                TurnEventKind::Progress {
                    detail: JsonValue::Object(
                        [
                            (
                                "tool_activity".into(),
                                JsonValue::String("unknown".into()),
                            ),
                            (
                                "reason".into(),
                                JsonValue::String("tool_activity_not_reported".into()),
                            ),
                            (
                                "message".into(),
                                JsonValue::String(
                                    "tool activity: not reported by this runtime / 工具活動：此執行環境不回報"
                                        .into(),
                                ),
                            ),
                        ]
                        .into(),
                    ),
                },
            ));
        }

        if flag_resume
            && result.status != TurnStatus::Cancelled
            && let Some(id) = result.session_id.as_ref().filter(|id| !id.is_empty())
        {
            *transport
                .session_id
                .lock()
                .unwrap_or_else(|p| p.into_inner()) = Some(id.clone());
            transport
                .resumed
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        let ok = result.status == TurnStatus::Completed;
        // The transport names what it knows: the stable reason and the
        // remap's typed class, set only from the exact table per vendor.
        // The one-shot error channel is stderr of a failed run, plus the
        // protocol's typed error object when a remap parsed one out (grok
        // and pi report theirs in the stream while stderr stays empty):
        // it travels apart in `failure_detail`, masked of everything
        // standing in the task text or in the answer, so word readers
        // never classify those. Raw stdout, partial output, the answer
        // and the task never become words.
        let source = crate::turn_usage::source_for_manifest(&transport.manifest_transport);
        let now = std::time::SystemTime::now();
        let typed_event = (!ok)
            .then(|| {
                result.events.iter().rev().take(256).find_map(|event| {
                    let wire = crate::rpc_client::to_json(event);
                    let kind = wire["type"].as_str().or_else(|| wire["event"].as_str())?;
                    if !matches!(kind, "error" | "session.error" | "model.call_failure")
                        || !wire["parentToolCallId"].is_null()
                    {
                        return None;
                    }
                    crate::vendor_diagnostic::structured_error(source, &wire, now).map(
                        |(diagnostic, words)| {
                            (diagnostic, words.chars().take(4096).collect::<String>())
                        },
                    )
                })
            })
            .flatten();
        let (failure_class, quota_reset_at) = match result.typed_class {
            Some(class) => (Some(class), result.quota_reset_at),
            None => {
                use crate::vendor_diagnostic::{Channel, diagnostic_at};
                typed_event
                    .as_ref()
                    .map(|(diagnostic, _)| *diagnostic)
                    .or_else(|| {
                        (!ok && result.reply.is_none())
                            .then(|| {
                                diagnostic_at(
                                    source,
                                    Channel::StartupStderr,
                                    &result.stderr_tail,
                                    now,
                                )
                            })
                            .flatten()
                    })
                    .map_or((None, None), |diag| (Some(diag.class), diag.reset_at))
            }
        };
        let reason = result.reason.map(|reason| match reason {
            crate::structured_cli::StructuredFailureReason::Classified(ref tag)
                if tag == "context_too_long" =>
            {
                "context_too_long".to_string()
            }
            other => format!("{other:?}"),
        });
        // A failed startup can itself print prose on stdout. Preserve
        // it as a diagnostic when the adapter produced no answer or
        // protocol events. Its channel never becomes stderr for matching.
        let diagnostic =
            if let Some((_, words)) = typed_event.as_ref().filter(|(_, words)| !words.is_empty()) {
                words
            } else if !ok
                && result.reply.is_none()
                && result.stderr_tail.is_empty()
                && result.exit_code.is_some_and(|code| code != 0)
                && crate::vendor_diagnostic::startup_prose(source)
                && crate::structured_cli::lines_of(&result.partial_output)
                    .all(|line| crate::structured_cli::parse_record(line).is_none())
            {
                &result.partial_output
            } else {
                &result.stderr_tail
            };
        let failure_detail = (!ok && !diagnostic.is_empty())
            .then(|| {
                let tail = wefton_foundation::redact::scrub_secrets(diagnostic, &transport.held);
                let phrases: Vec<&str> = std::iter::once(turn.text.as_str())
                    .chain(result.reply.as_deref())
                    .chain(
                        [
                            transport.options.instructions.as_deref(),
                            transport.options.recap.as_deref(),
                        ]
                        .into_iter()
                        .flatten(),
                    )
                    .chain(
                        transport
                            .parent_env
                            .values()
                            .filter(|v| v.len() >= 8)
                            .map(String::as_str),
                    )
                    .collect();
                wefton_contracts::vendor_fault::VendorWords::from_vendor_channel(&tail, &phrases)
                    .map(|words| diagnostic::bounded(words.masked_text()))
            })
            .flatten();
        let reported = (!result.usage_model_ambiguous)
            .then_some(result.usage_model.as_deref())
            .flatten();
        let turn_usage = result
            .usage
            .as_ref()
            .and_then(|payload| crate::turn_usage::parse_turn_usage(payload, reported, source))
            .or_else(|| {
                // No counters, but the program named the model it really
                // ran with: the records and the review rule use it.
                reported.and_then(|model| crate::turn_usage::reported_model_only(model, source))
            });
        let quota_windows = match (failure_class, quota_reset_at) {
            (Some(FailureClass::QuotaExhausted), Some(resets_at)) => {
                vec![wefton_contracts::vendor_fault::QuotaWindowSample {
                    limit_id: source.to_owned(),
                    window: "reported".to_owned(),
                    model_scope: None,
                    used_percent: Some(100.0),
                    resets_at: Some(resets_at),
                    observed_at: now,
                }]
            }
            _ => Vec::new(),
        };
        Ok(TurnResult {
            failure_class,
            failure_detail,
            failure_retry_after_ms: (failure_class == Some(FailureClass::RateLimited))
                .then(|| quota_reset_at.and_then(|at| at.duration_since(now).ok()))
                .flatten()
                .and_then(|duration| u64::try_from(duration.as_millis()).ok()),
            quota_windows,
            refusals: Vec::new(),
            ok,
            status: result.status.clone(),
            reply: result.reply,
            reason,
            turn_id: turn.turn_id.clone(),
            runtime_session_id: (result.status != TurnStatus::Cancelled)
                .then_some(result.session_id)
                .flatten()
                .or_else(|| {
                    (result.status != TurnStatus::Cancelled)
                        .then(|| transport.session_id.lock().ok().and_then(|id| id.clone()))
                        .flatten()
                })
                .unwrap_or_else(|| turn.runtime_session_id.clone()),
            request_message_ids: turn.prompt_member_ids.clone(),
            addressed_message_ids: if ok {
                turn.prompt_member_ids.clone()
            } else {
                vec![]
            },
            duration_ms: result.duration_ms,
            exit_code: result.exit_code,
            os_error_code: result.os_error_code,
            cleanup: result.cleanup,
            usage: turn_usage,
        })
    })();
    let mut state = transport
        .active
        .turn
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if let Some(active) = state
        .as_mut()
        .filter(|active| active.turn_id == turn.turn_id)
    {
        active.outcome = Some(outcome.clone());
    }
    transport.active.changed.notify_all();
    outcome
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn only_the_bound_linux_tree_can_accept_muse_stdin() {
    let mut tree = crate::retained_integration_tests::identity();
    tree.scope.os = "linux".into();
    tree.scope.project_id = Some("p".into());
    tree.assignment_status = AssignmentStatus::NotApplicable;
    let mut accepted = vec![];
    let mut accept = |id: &str| {
        accepted.push(id.to_string());
        Ok(())
    };
    let mut observer = Quiet {
        accept: Some(("p", &mut accept)),
        ..Default::default()
    };
    assert!(observer.on_started(&tree).is_err());
    let mut observer = Quiet {
        accept: Some(("p", &mut accept)),
        ..Default::default()
    };
    observer.linux_tree = Some(&tree);
    let mut changed = tree.clone();
    changed.root_pid += 1;
    assert!(observer.on_started(&changed).is_err());
    let mut observer = Quiet {
        linux_tree: Some(&tree),
        accept: Some(("p", &mut accept)),
        ..Default::default()
    };
    observer.on_started(&tree).unwrap();
    assert_eq!(accepted, [tree.tree_id]);
}
