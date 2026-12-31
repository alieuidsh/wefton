use wefton_execution_ports::transport::{TurnAcceptCallback, TurnActivity};
type SessionSlot = Arc<Mutex<Option<ConfiguredSession>>>;

struct ConfiguredTurn {
    driver: Arc<Driver>,
    session: Arc<Session>,
    turn: Arc<Turn>,
    runtime: String,
    copilot: Option<crate::vendor_diagnostic::CopilotTurn>,
}

/// What a catalog probe reports: the agent name, whether it loads
/// sessions, the protocol version, and the models and effort levels
/// advertised at session/new.
/// Agent name, load support, protocol, models, effort levels, the
/// levels per model where the effort is a model setting, and the
/// session's current model (the one the effort levels were told for).
pub type ProbeCatalog = (
    String,
    bool,
    u32,
    Vec<String>,
    Vec<String>,
    Vec<(String, Vec<String>)>,
    Option<String>,
);

pub struct AcpTransport {
    manifest: Option<crate::acp_manifest::AcpManifest>,
    admission: Option<wefton_contracts::runtime_list::community::CommunityLaunch>,
    process: Arc<dyn ProcessPort>,
    parent: wefton_contracts::child_env::ChildEnvironment,
    held: Arc<HeldValueRegistry>,
    config: AcpSessionConfig,
    roots: Vec<ReadRoot>,
    observer: Arc<RejectionObserver>,
    drivers: Mutex<BTreeMap<String, SessionSlot>>,
    spawn_controls: wefton_execution_ports::process::SpawnControls,
}

#[cfg(any(test, feature = "test-runtime"))]
pub fn open_acp_transport(
    process: Arc<dyn ProcessPort>,
    parent: wefton_contracts::child_env::ChildEnvironment,
    _policy: Arc<dyn PolicyService>,
    held: Arc<HeldValueRegistry>,
    config: AcpSessionConfig,
    observer: RejectionObserver,
) -> Result<AcpTransport> {
    build_transport(process, parent, held, config, observer)
}

fn build_transport(
    process: Arc<dyn ProcessPort>,
    parent: wefton_contracts::child_env::ChildEnvironment,
    held: Arc<HeldValueRegistry>,
    config: AcpSessionConfig,
    observer: RejectionObserver,
) -> Result<AcpTransport> {
    let roots = config
        .read_roots
        .iter()
        .map(|root| acp_permission::read_root(root))
        .collect::<Result<_>>()?;
    for source in config.env_from.values() {
        if !parent.contains_key(source) {
            return Err(error(
                ErrorCode::InvalidInput,
                &format!("credential source is not set: {source}"),
                "credential_env_missing",
            ));
        }
    }
    Ok(AcpTransport {
        manifest: None,
        admission: None,
        process,
        parent,
        held,
        config,
        roots,
        observer: Arc::new(observer),
        drivers: Mutex::default(),
        spawn_controls: wefton_execution_ports::process::SpawnControls::none(),
    })
}

impl AcpTransport {
    pub(crate) fn with_manifest(
        mut self,
        manifest: crate::acp_manifest::AcpManifest,
        admission: Option<wefton_contracts::runtime_list::community::CommunityLaunch>,
    ) -> Self {
        self.manifest = Some(manifest);
        self.admission = admission;
        self
    }
    /// Carry spawn controls (inherited fds) to the catalog probe's spawn
    /// request. The catalog probe decomposes a sealed sandbox command into
    /// program plus arguments, which drops fd inheritance; the sandbox's
    /// lent filter travels here instead. The caller keeps the lent file
    /// alive until the probe returns.
    pub(crate) fn with_spawn_controls(
        mut self,
        controls: wefton_execution_ports::process::SpawnControls,
    ) -> Self {
        self.spawn_controls = controls;
        self
    }
    /// Isolated probe: spawn the CLI, run initialize only, and
    /// report (agentInfo.name, loadSession, protocolVersion). The driver
    /// is dropped before returning, which closes the process tree. This
    /// path deliberately skips the retained-backend cancellation check:
    /// a probe owns no session to cancel.
    pub fn probe_initialize(
        &self,
        runtime_id: &str,
        cwd: &std::path::Path,
        deadline: &TurnDeadline,
    ) -> Result<(String, bool, u32)> {
        let (name, load, protocol, ..) =
            self.probe_catalog(runtime_id, cwd, false, None, deadline)?;
        Ok((name, load, protocol))
    }
    pub fn probe_catalog(
        &self,
        runtime_id: &str,
        cwd: &Path,
        discover: bool,
        setting: Option<&str>,
        deadline: &TurnDeadline,
    ) -> Result<ProbeCatalog> {
        // The caller's deadline goes all the way through: no constant
        // here. First start 30 s, else 10 s, decided once by the
        // caller (catalog_probe_deadline).
        let bound = deadline.clone();
        let mut extra: BTreeMap<String, String> = self
            .config
            .env_from
            .iter()
            .map(|(dest, source)| (dest.clone(), self.parent[source].clone()))
            .collect();
        extra.extend(self.config.env_literals.clone());
        // A sealed probe spawns through the scope launcher, which reaches
        // the user bus through XDG_RUNTIME_DIR; without it the launch
        // fails before the sandbox exists. The scope wrapper unsets the
        // variable (with the bus address) before the guest starts, so the
        // guest never sees it
        let allow_runtime_dir = ["XDG_RUNTIME_DIR".to_string()];
        let mut allow = allow_runtime_dir.to_vec();
        for name in wefton_contracts::child_env::LOGIN_XDG_DIR_NAMES {
            allow.push(name.to_string());
        }
        let spawn = wefton_execution_ports::process::ProcessSpawnRequest {
            command: self.config.command.clone(),
            argv: self.config.argv.clone(),
            cwd: cwd.to_path_buf(),
            environment: wefton_contracts::child_env::allowlisted_env(
                &self.parent,
                &extra,
                &allow,
                &[],
            )?,
            controls: self.spawn_controls.clone(),
            deadline: wefton_contracts::platform_records::PlatformDeadline {
                operation_id: "acp-catalog-probe".to_owned(),
                phase: "runtime_open".into(),
                remaining_ms: bound
                    .expires_at
                    .saturating_duration_since(Instant::now())
                    .as_millis()
                    .min(u128::from(u64::MAX)) as u64,
                absolute_not_after_utc: None,
                clock_evidence: wefton_contracts::platform_records::ClockEvidence::Unconfirmed,
            },
        };
        let held = Arc::new(Mutex::new((*self.held).clone()));
        let driver = Driver::new(
            crate::rpc_client::spawn_stdio_client(
                self.process.clone(),
                &spawn,
                &crate::rpc_client::RpcClientOptions {
                    request_timeout_ms: crate::rpc_client::default_request_timeout_ms(),
                    drain_timeout_ms: crate::rpc_client::default_drain_timeout_ms(),
                },
                Box::new(|_| {}),
                Box::new(|_| {}),
                true,
            )?,
            &AcpDriverOptions {
                client_info: None,
                steer_via: None,
                steer_acceptance_ms: self.config.steer_acceptance_ms,
                usage_sources: Vec::new(),
            },
            held,
        );
        let _ = runtime_id;
        let result = driver.initialize(&bound)?;
        let name = result["agentInfo"]["name"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let load_session = result["agentCapabilities"]["loadSession"]
            .as_bool()
            .unwrap_or(false);
        let protocol = u32::try_from(result["protocolVersion"].as_u64().unwrap_or(0)).unwrap_or(0);
        let mut per_model = Vec::new();
        let (models, efforts) = if discover {
            let id = driver.create(Path::new("/tmp"), &[], None, &bound)?;
            let models: Vec<String> = lock(&driver.models).remove(&id).unwrap_or_default();
            if let Some(key) = setting {
                for model in &models {
                    let levels = offered_settings(&driver, &id, model, key, &bound)?;
                    per_model.push((model.clone(), levels));
                }
            }
            (
                models,
                lock(&driver.efforts).remove(&id).unwrap_or_default(),
            )
        } else {
            (vec![], vec![])
        };
        // The model a session offers first is its current one: the
        // effort levels were told for it.
        let current = models.first().cloned();
        Ok((
            name,
            load_session,
            protocol,
            models,
            efforts,
            per_model,
            current,
        ))
    }

    /// models advertised at session/new for this session.
    pub fn session_models(&self, id: &str) -> Vec<String> {
        let slot = lock(&self.drivers).get(id).cloned();
        let Some(slot) = slot else {
            return Vec::new();
        };
        let configured = lock(&slot);
        configured
            .as_ref()
            .and_then(|c| lock(&c.driver.models).get(id).cloned())
            .unwrap_or_default()
    }

    /// effort levels advertised at session/new for this session.
    pub fn session_efforts(&self, id: &str) -> Vec<String> {
        let slot = lock(&self.drivers).get(id).cloned();
        let Some(slot) = slot else {
            return Vec::new();
        };
        let configured = lock(&slot);
        configured
            .as_ref()
            .and_then(|c| lock(&c.driver.efforts).get(id).cloned())
            .unwrap_or_default()
    }

    pub fn ignored_responses(&self, id: &str) -> Option<(u64, Option<JsonValue>)> {
        let slot = lock(&self.drivers).get(id).cloned()?;
        let configured = lock(&slot);
        Some(configured.as_ref()?.driver.client.ignored_responses())
    }

    fn open(&self, request: &RuntimeOpenRequest, resume: Option<&str>) -> Result<String> {
        acp_mcp::check_support(&request.runtime_id, &self.config.mcp_servers)?;
        let mut opened = ConfiguredSession::open(self, request, resume);
        if let Some(binding) = &request.retained_backend
            && let Some(m) = &self.manifest
            && m.id == request.runtime_id
            && m.login.check.kind == "acp_auth"
        {
            let result = match &mut opened {
                Ok(_) => Some(true),
                Err(e) if matches!(e.details.get("reason"),Some(JsonValue::String(s)) if s=="acp_auth_required") =>
                {
                    e.message.push(' ');
                    e.message.push_str(&m.login.hint);
                    Some(false)
                }
                _ => None,
            };
            let request = binding.request();
            let evidence = self
                .admission
                .as_ref()
                .map(|a| a.evidence_hash.as_str())
                .or_else(|| {
                    request
                        .policy
                        .version_evidence
                        .as_ref()
                        .filter(|v| v.runtime_id == m.id)
                        .map(|v| v.binary_hash.as_str())
                });
            if let (Some(ok), Some(key)) = (result, evidence) {
                let root = Path::new(&request.scope.data_dir_identity);
                let _ = crate::acp_manifest::publication::record_open(root, &m.id, key, ok);
            }
        }
        let (id, configured) = opened?;
        if self
            .process
            .cancellation_requested(&request.cancellation_ref)?
        {
            return Err(error(
                ErrorCode::InvalidTransition,
                "ACP opening cancelled",
                "acp_open_cancelled",
            ));
        }
        let mut drivers = lock(&self.drivers);
        if drivers.contains_key(&id) {
            return Err(error(
                ErrorCode::Conflict,
                "ACP session is already open",
                "acp_duplicate_session",
            ));
        }
        drivers.insert(id.clone(), Arc::new(Mutex::new(Some(configured))));
        Ok(id)
    }

    fn begin_configured_turn(
        &self,
        request: &TurnRequest,
    ) -> Result<ConfiguredTurn> {
        let slot = lock(&self.drivers)
            .get(&request.runtime_session_id)
            .cloned();
        let unknown = || {
            error(
                ErrorCode::NotFound,
                "Unknown ACP session",
                "acp_unknown_session",
            )
        };
        let slot = slot.ok_or_else(unknown)?;
        let mut configured = lock(&slot);
        let configured = configured.as_mut().ok_or_else(unknown)?;
        if let Err(error) = configured.configure_turn(self, request) {
            // A memory stop with a live root keeps the configure error
            // (the turn never began, so there is nothing to note on);
            // only a dead root upgrades it to the stop.
            crate::captured_child::check_limit_stop_or_note(
                configured.driver.client.limit_stop_reason(),
                configured.driver.client.exit_status().is_none(),
            )?;
            return Err(error);
        }
        let driver = configured.driver.clone();
        let session = driver.session(&request.runtime_session_id)?;
        let turn = driver.begin(&session, request.turn_id.clone(), false)?;
        let copilot = configured.copilot_state.as_ref()
            .and_then(|state| state.begin(&request.runtime_session_id));
        Ok(ConfiguredTurn { driver, session, turn, runtime: configured.runtime.clone(), copilot })
    }

    fn run(
        &self,
        request: &TurnRequest,
        accept: &mut dyn FnMut(&str) -> Result<()>,
        activity: &mut dyn FnMut(TurnActivity),
        emit: &mut dyn FnMut(TurnEvent),
    ) -> Result<TurnResult> {
        match self.run_inner(request, accept, activity, emit) {
            Err(mut error) => {
                // Backstop: a turn error that already carries
                // transport-masked words keeps them; anything else with a
                // vendor message is masked of the task here, before
                // anything was said.
                annotate_vendor_words(&request.text, "", &mut error);
                Err(error)
            }
            ok => ok,
        }
    }

    fn run_inner(
        &self,
        request: &TurnRequest,
        accept: &mut dyn FnMut(&str) -> Result<()>,
        activity: &mut dyn FnMut(TurnActivity),
        emit: &mut dyn FnMut(TurnEvent),
    ) -> Result<TurnResult> {
        let started = Instant::now();
        // An unbound reference means no cancellation signal exists for this
        // turn, so the turn proceeds; only a fired bound signal cancels.
        let cancelled = self
            .process
            .cancellation_requested(&request.cancellation_ref)
            .unwrap_or_default();
        if cancelled {
            // Cancelled before the turn began: no refusal could happen.
            return Ok(turn_result(
                request,
                TurnStatus::Cancelled,
                None,
                started.elapsed(),
                None,
                Some("cancelled".into()),
                Vec::new(),
            ));
        }
        let ConfiguredTurn { driver, session, turn, runtime, copilot } = self.begin_configured_turn(request)?;
        let original_processes = driver.client.process_members();
        let _cleanup = TurnGuard {
            driver: &driver,
            session: &session,
            turn: &turn,
            bound: &request.deadline,
        };
        let result: Result<String> = std::thread::scope(|scope| {
            let (accepted, receipt) = mpsc::channel();
            let (worker_driver, worker_session, worker_turn) = (&driver, &session, &turn);
            let worker = std::thread::Builder::new()
                .name("acp-turn".into())
                .spawn_scoped(scope, move || {
                    let _cleanup = TurnGuard {
                        driver: worker_driver,
                        session: worker_session,
                        turn: worker_turn,
                        bound: &request.deadline,
                    };
                    worker_driver.prompt(
                        worker_session,
                        worker_turn,
                        &request.runtime_session_id,
                        &request.text,
                        &request.deadline,
                        &mut || {
                            let _ = accepted.send(());
                        },
                    );
                })
                .map_err(|_| {
                    error(
                        ErrorCode::IoError,
                        "Could not start ACP prompt worker",
                        "acp_worker_failed",
                    )
                })?;
            let work = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if receipt
                    .recv_timeout(
                        request
                            .deadline
                            .expires_at
                            .saturating_duration_since(Instant::now()),
                    )
                    .is_ok()
                {
                    activity(TurnActivity::PromptHandedOver);
                    accept(&turn.id)?;
                    emit(turn_event(request, TurnEventKind::Started));
                }
                let mut reply = String::new();
                let mut text_redaction =
                    (!self.config.mcp_servers.is_empty()).then(redaction_stream);
                let mut open_tools = BTreeSet::new();
                while let Ok(event) =
                    event_queue::next_event(&turn.queue, request.deadline.expires_at)
                {
                    if event.kind != DriverEventKind::SessionUpdate {
                        continue;
                    }
                    activity(TurnActivity::RuntimeActivity);
                    if let Some(data) = event.data {
                        let wire = to_json(&data);
                        let update = &wire["update"];
                        if update["sessionUpdate"] == "agent_message_chunk" {
                            if let Some(text) = update["content"]["text"].as_str() {
                                let text = match &mut text_redaction {
                                    Some(stream) => {
                                        scrub_secret_chunk(stream, text, &lock(&driver.held))
                                    }
                                    None => text.into(),
                                };
                                if text_redaction.is_none() || !text.is_empty() {
                                    append_text(request, &mut reply, text, emit);
                                }
                            }
                        } else {
                            if matches!(
                                update["sessionUpdate"].as_str(),
                                Some("tool_call" | "tool_call_update")
                            ) && let Some(id) = update["toolCallId"].as_str()
                            {
                                let status = update["status"].as_str().or_else(|| {
                                    (update["sessionUpdate"] == "tool_call").then_some("pending")
                                });
                                match status {
                                    Some("pending" | "in_progress")
                                        if open_tools.insert(id.to_owned()) =>
                                    {
                                        if let Some(kind) = update["kind"].as_str() {
                                            emit(turn_event(
                                                request,
                                                crate::tool_fact::label(id, kind),
                                            ));
                                        }
                                        emit(turn_event(
                                            request,
                                            TurnEventKind::ToolStart {
                                                activity_id: id.into(),
                                            },
                                        ));
                                    }
                                    Some("completed" | "failed" | "cancelled")
                                        if open_tools.remove(id) =>
                                    {
                                        emit(turn_event(
                                            request,
                                            TurnEventKind::ToolEnd {
                                                activity_id: id.into(),
                                            },
                                        ));
                                    }
                                    // Anything more about an open tool is it
                                    // at work: output, a new title.
                                    Some("pending" | "in_progress") | None
                                        if open_tools.contains(id) =>
                                    {
                                        emit(turn_event(request, crate::tool_fact::output(id)));
                                    }
                                    _ => {}
                                }
                            }
                            emit(turn_event(
                                request,
                                TurnEventKind::Progress { detail: data },
                            ));
                        }
                    }
                }
                if let Some(stream) = text_redaction {
                    let text = finish_secret_redaction(stream, &lock(&driver.held));
                    if !text.is_empty() {
                        append_text(request, &mut reply, text, emit);
                    }
                }
                Ok(reply)
            }));
            if !matches!(work, Ok(Ok(_))) {
                driver.force_close(&request.deadline);
            }
            let _ = worker.join();
            match work {
                Ok(value) => value,
                Err(panic) => std::panic::resume_unwind(panic),
            }
        });
        // A memory stop with a live root notes the kill once and the
        // turn's work stands; only a dead root fails it on the stop.
        match crate::captured_child::check_limit_stop_or_note(
            driver.client.limit_stop_reason(),
            driver.client.exit_status().is_none(),
        ) {
            Ok(Some(noted)) => emit(turn_event(
                request,
                TurnEventKind::Progress {
                    detail: crate::captured_child::memory_kill_note(&noted),
                },
            )),
            Ok(None) => {}
            Err(error) => {
                emit(turn_event(
                    request,
                    TurnEventKind::Failed {
                        reason: error.message.clone(),
                    },
                ));
                return Err(with_refusals(error, &lock(&turn.state).refusals));
            }
        }
        if let (Some(before), Some(after)) = (original_processes, driver.client.process_members()) {
            let mut names: Vec<_> = after
                .into_iter()
                .filter(|entry| !before.contains(entry))
                .map(|(_, name)| {
                    wefton_foundation::redact::scrub_secrets(&name, self.held.as_ref())
                })
                .collect();
            names.sort();
            names.dedup();
            if !names.is_empty() {
                emit(turn_event(
                    request,
                    TurnEventKind::Progress {
                        detail: JsonValue::Object(
                            [
                                ("kind".into(), JsonValue::String("running_processes".into())),
                                (
                                    "names".into(),
                                    JsonValue::Array(
                                        names.into_iter().map(JsonValue::String).collect(),
                                    ),
                                ),
                            ]
                            .into(),
                        ),
                    },
                ));
            }
        }
        let reply = match result {
            Ok(reply) => reply,
            Err(error) => {
                let mut state = lock(&turn.state);
                let refusals = state.refusals.clone();
                if state.done.is_none() {
                    state.done = Some(Err(error.clone()));
                }
                turn.changed.notify_all();
                return Err(with_refusals(error, &refusals));
            }
        };
        let outcome = lock(&turn.state)
            .done
            .clone()
            .expect("worker always sets outcome");
        let now = SystemTime::now();
        let rpc = outcome.as_ref().err().filter(|error|
            matches!(error.details.get("reason"), Some(JsonValue::String(s)) if s == "json_rpc_error")
        ).map(|error| to_json(&JsonValue::Object(error.details.clone())));
        let grok = (runtime == "xai.grok"
            && outcome.as_ref().ok().is_none_or(|response| response["stopReason"] == "rate_limit"))
            .then(|| lock(&turn.state).quota_error.clone())
            .flatten();
        let copilot = copilot.and_then(|turn| turn.finish(now));
        let diagnostic = rpc.as_ref().into_iter().chain(grok.as_ref())
            .find_map(|error| crate::vendor_diagnostic::structured_error(&runtime, error, now))
            .or_else(|| copilot.as_ref().map(|(diagnostic, words)| (*diagnostic, words.as_str())));
        if let Some((diagnostic, words)) = diagnostic {
            let reason = diagnostic.class.name().to_owned();
            emit(turn_event(request, TurnEventKind::Failed { reason: reason.clone() }));
            let refusals = lock(&turn.state).refusals.clone();
            let mut result = turn_result(
                request,
                TurnStatus::Failed,
                // The Copilot refusal chunk is evidence of the vendor error,
                // not a draft. Keep earlier output if the turn actually worked.
                (!reply.trim().is_empty() && (copilot.is_none()
                    || reply.trim().strip_prefix("Error: ") != Some(words.trim())))
                    .then_some(reply.clone()),
                started.elapsed(),
                None,
                Some(reason),
                crate::acp_permission::turn_refusals(&refusals),
            );
            let safe = wefton_foundation::redact::scrub_secrets(words, &lock(&driver.held));
            result.failure_detail = wefton_contracts::vendor_fault::VendorWords::from_vendor_channel(
                &safe, &[&request.text, &reply],
            ).map(|words| words.masked_text().to_owned());
            crate::vendor_diagnostic::apply_limit(&mut result, &runtime, diagnostic, now);
            return Ok(result);
        }
        let response = match outcome {
            Ok(response) => response,
            Err(error) => {
                let refusals = lock(&turn.state).refusals.clone();
                emit(turn_event(
                    request,
                    TurnEventKind::Failed {
                        reason: error.message.clone(),
                    },
                ));
                // The vendor's error channel, masked of everything
                // standing in the task text or in the answer said so far.
                let mut error = error;
                annotate_vendor_words(&request.text, &reply, &mut error);
                if reply.trim().is_empty() {
                    return Err(with_refusals(error, &refusals));
                }
                let fault = wefton_contracts::vendor_fault::VendorFault::from_error_record(&error);
                let mut result = turn_result(
                    request,
                    TurnStatus::Failed,
                    Some(reply),
                    started.elapsed(),
                    None,
                    Some(error.message),
                    crate::acp_permission::turn_refusals(&refusals),
                );
                result.failure_class = fault.class;
                result.failure_detail = fault.words.map(|words| words.masked_text().to_owned());
                return Ok(result);
            }
        };
        // The stop table: a stop is compared by name, never read for
        // words. Only `end_turn` is a finished answer; a stop for tokens,
        // turn requests or a refusal ends the turn with the stop's name
        // and keeps what was said. A missing, empty or non-string stop is
        // an unknown ending, not a completion. Every refusal is part of
        // the turn's result either way, as fields; the leader text is
        // rendered from them where it is shown.
        enum Stop {
            End,
            Cancelled,
            Named(String),
            Unknown,
        }
        let stop = match response.get("stopReason") {
            Some(Value::String(stop)) if stop == "end_turn" => Stop::End,
            Some(Value::String(stop)) if stop == "cancelled" => Stop::Cancelled,
            Some(Value::String(stop)) if !stop.is_empty() => Stop::Named(stop.clone()),
            _ => Stop::Unknown,
        };
        let refusals = lock(&turn.state).refusals.clone();
        let cancelled = matches!(stop, Stop::Cancelled);
        let stopped = !matches!(stop, Stop::End | Stop::Cancelled);
        let empty = matches!(stop, Stop::End) && reply.trim().is_empty();
        let failed = cancelled || stopped || empty;
        let reason = match &stop {
            Stop::End if empty => Some("empty reply".to_string()),
            Stop::End => None,
            Stop::Cancelled => Some("cancelled".to_string()),
            Stop::Named(name) => Some(name.clone()),
            Stop::Unknown => Some("unknown_stop".to_string()),
        };
        emit(turn_event(
            request,
            if failed {
                TurnEventKind::Failed {
                    reason: reason.clone().unwrap_or_else(|| "cancelled".into()),
                }
            } else {
                TurnEventKind::Completed {
                    reply: reply.clone(),
                }
            },
        ));
        // Preserve unknown usage when the runtime supplies no counters.
        let usage = match acp_turn_usage(&driver, &turn.id) {
            ReportedUsage::Reported { counters, .. } => Some(TurnUsage {
                counters,
                source: "acp".into(),
                model: None,
                providers: Vec::new(),
                reasoning_count: None,
                requests: None,
            }),
            ReportedUsage::Unavailable => None,
        };
        let status = if cancelled {
            TurnStatus::Cancelled
        } else if stopped || empty {
            TurnStatus::Failed
        } else {
            TurnStatus::Completed
        };
        let mut result = turn_result(
            request,
            status,
            Some(reply),
            started.elapsed(),
            usage,
            reason,
            crate::acp_permission::turn_refusals(&refusals),
        );
        if matches!(&stop, Stop::Named(name) if name == "rate_limit") {
            result.failure_class = Some(wefton_contracts::turn_contract::FailureClass::RateLimited);
        }
        Ok(result)
    }
}

/// Mask the vendor's error-channel message of everything standing in
/// the task text or in the answer, and keep it under the one key the
/// classifier reads. Transport errors without a vendor message pass
/// through; an error that already carries masked words keeps them.
fn annotate_vendor_words(
    task: &str,
    answer: &str,
    error: &mut wefton_foundation::core_error::WeftonError,
) {
    use wefton_contracts::vendor_fault::{VENDOR_WORDS_DETAIL_KEY, VendorWords};
    if error.details.contains_key(VENDOR_WORDS_DETAIL_KEY) {
        return;
    }
    let Some(JsonValue::String(message)) = error.details.get("message") else {
        return;
    };
    if message.trim().is_empty() {
        return;
    }
    if let Some(words) = VendorWords::from_vendor_channel(message, &[task, answer]) {
        error.details.insert(
            VENDOR_WORDS_DETAIL_KEY.into(),
            JsonValue::String(words.masked_text().to_owned()),
        );
    }
}

/// A transport or RPC error still tells the turn's refusals: as
/// structured fields on the error, rendered where shown.
fn with_refusals(
    mut error: wefton_foundation::core_error::WeftonError,
    refusals: &[crate::acp_permission::PermissionRejection],
) -> wefton_foundation::core_error::WeftonError {
    if !refusals.is_empty() {
        error.details.insert(
            wefton_contracts::turn_contract::REFUSALS_DETAIL_KEY.into(),
            wefton_contracts::turn_contract::refusals_detail_value(
                &crate::acp_permission::turn_refusals(refusals),
            ),
        );
    }
    error
}

// Read only usage sources declared by the selected runtime.
fn acp_turn_usage(driver: &Driver, turn_id: &str) -> ReportedUsage {
    if driver.usage_sources.is_empty() {
        return ReportedUsage::Unavailable;
    }
    for session in lock(&driver.sessions).values() {
        let state = lock(&session.state);
        if let Some(turn) = &state.active
            && turn.id == turn_id
            && let Some(counters) = lock(&turn.state).usage.clone()
        {
            return ReportedUsage::Reported {
                counters,
                cost: None,
            };
        }
    }
    ReportedUsage::Unavailable
}

fn append_text(
    request: &TurnRequest,
    reply: &mut String,
    text: String,
    emit: &mut dyn FnMut(TurnEvent),
) {
    reply.push_str(&text);
    emit(turn_event(request, TurnEventKind::Text { text }));
}

fn turn_event(request: &TurnRequest, event: TurnEventKind) -> TurnEvent {
    TurnEvent {
        turn_id: request.turn_id.clone(),
        runtime_session_id: request.runtime_session_id.clone(),
        request_message_ids: request.prompt_member_ids.clone(),
        observed_at: SystemTime::now(),
        event,
    }
}

fn turn_result(
    request: &TurnRequest,
    status: TurnStatus,
    reply: Option<String>,
    elapsed: Duration,
    usage: Option<TurnUsage>,
    reason: Option<String>,
    refusals: Vec<wefton_contracts::turn_contract::TurnRefusal>,
) -> TurnResult {
    let ok = status == TurnStatus::Completed;
    TurnResult {
        failure_class: None,
        failure_detail: None,
        failure_retry_after_ms: None,
        quota_windows: Vec::new(),
        ok,
        status,
        reply,
        reason,
        turn_id: request.turn_id.clone(),
        runtime_session_id: request.runtime_session_id.clone(),
        request_message_ids: request.prompt_member_ids.clone(),
        addressed_message_ids: if ok {
            request.prompt_member_ids.clone()
        } else {
            Vec::new()
        },
        duration_ms: ms(elapsed),
        exit_code: None,
        os_error_code: None,
        cleanup: CleanupStatus::VerifiedStopped,
        usage,
        refusals,
    }
}

impl TransportPort for AcpTransport {
    fn open_runtime(&self, request: &RuntimeOpenRequest) -> Result<String> {
        self.open(request, self.config.resume_session_id.as_deref())
    }

    fn resume_runtime(&self, id: &str, request: &RuntimeOpenRequest) -> Result<String> {
        self.open(request, Some(id))
    }

    fn send_turn(
        &self,
        request: &TurnRequest,
        emit: &mut dyn FnMut(TurnEvent),
    ) -> Result<TurnResult> {
        self.run(request, &mut |_| Ok(()), &mut |_| {}, emit)
    }

    fn send_turn_with_acceptance(
        &self,
        request: &TurnRequest,
        accept: &mut dyn FnMut(&str) -> Result<()>,
        emit: &mut dyn FnMut(TurnEvent),
    ) -> Result<TurnResult> {
        self.run(request, accept, &mut |_| {}, emit)
    }

    fn send_turn_observed(
        &self,
        request: &TurnRequest,
        accept: Option<TurnAcceptCallback<'_>>,
        activity: &mut dyn FnMut(TurnActivity),
        emit: &mut dyn FnMut(TurnEvent),
    ) -> Result<TurnResult> {
        match accept {
            Some(accept) => self.run(request, accept, activity, emit),
            None => self.run(request, &mut |_| Ok(()), activity, emit),
        }
    }

    fn steer(&self, request: &SteerRequest) -> Result<SteerOutcome> {
        // The manifest steer switch kills the extension call for runtimes
        // that must not steer; without a manifest the live advertisement
        // alone decides. Only an advertised agent is ever sent the call.
        if self
            .manifest
            .as_ref()
            .is_some_and(|manifest| manifest.session.steer != "_session/steering")
        {
            return Ok(refused());
        }
        let slot = lock(&self.drivers)
            .get(&request.runtime_session_id)
            .cloned();
        let Some(slot) = slot else {
            return Ok(refused());
        };
        // The driver is cloned out and the slot released before the
        // blocking extension call: steer never blocks interrupt and
        // drain on the way to the same session.
        let driver = lock(&slot).as_ref().map(|c| c.driver.clone());
        let Some(driver) = driver else {
            return Ok(refused());
        };
        driver.steer_turn(request, &deadline(rpc_client::default_request_timeout_ms()))
    }

    fn interrupt(&self, request: &CancellationRequest) -> Result<TurnResult> {
        let sessions = lock(&self.drivers).clone();
        let matches: Vec<_> = sessions
            .iter()
            .filter_map(|(id, slot)| {
                let driver = lock(slot).as_ref()?.driver.clone();
                let session = driver.session(id).ok()?;
                let turn = lock(&session.state).active.clone()?;
                (turn.id == request.turn_id).then(|| (id.clone(), driver.clone(), turn))
            })
            .collect();
        let [(id, driver, turn)] = matches.as_slice() else {
            return Err(error(
                ErrorCode::NotFound,
                "Unknown or ambiguous ACP turn",
                "acp_unknown_turn",
            ));
        };
        if let Err(error) = driver.cancel_turn(id, turn, &request.deadline) {
            // A cancel that fails still tells what the turn refused:
            // the error carries the fields the notice renders.
            let refusals = lock(&turn.state).refusals.clone();
            return Err(with_refusals(error, &refusals));
        }
        let refusals = lock(&turn.state).refusals.clone();
        Ok(TurnResult {
            failure_class: None,
            failure_detail: None,
            failure_retry_after_ms: None,
            quota_windows: Vec::new(),
            ok: false,
            status: TurnStatus::Cancelled,
            reply: None,
            reason: Some("cancelled".into()),
            turn_id: turn.id.clone(),
            runtime_session_id: id.clone(),
            request_message_ids: Vec::new(),
            addressed_message_ids: Vec::new(),
            duration_ms: 0,
            exit_code: None,
            os_error_code: None,
            cleanup: CleanupStatus::VerifiedStopped,
            usage: None,
            refusals: crate::acp_permission::turn_refusals(&refusals),
        })
    }

    fn drain(&self, request: &CloseRequest) -> CloseResult {
        let id = &request.runtime_session_id;
        let slot = lock(&self.drivers).get(id).cloned();
        let stopped = slot.is_some_and(|slot| {
            let mut configured = lock(&slot);
            let Some(session) = configured.as_ref() else {
                return false;
            };
            if session
                .driver
                .close(request.mode.clone(), &request.deadline)
                .is_ok_and(|result| verified(&result))
            {
                *configured = None;
                lock(&self.drivers).remove(id);
                return true;
            }
            false
        });
        CloseResult {
            runtime_session_id: id.clone(),
            cleanup: if stopped {
                CleanupStatus::VerifiedStopped
            } else {
                CleanupStatus::CleanupUnconfirmed
            },
            reason: (!stopped).then(|| "acp_cleanup_unconfirmed".into()),
        }
    }
}
