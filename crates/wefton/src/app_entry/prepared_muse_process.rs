pub(crate) struct VerifiedPreparedStart {
    started: wefton_contracts::platform_records::StartedTree,
    child: wefton_execution_ports::process::ChildHandle,
    #[cfg(windows)]
    process: Option<Arc<dyn ProcessPort>>,
}

impl VerifiedPreparedStart {
    pub(crate) fn new(
        started: wefton_contracts::platform_records::StartedTree,
        child: wefton_execution_ports::process::ChildHandle,
    ) -> Self {
        Self {
            started,
            child,
            #[cfg(windows)]
            process: None,
        }
    }

    fn matches_spawn(
        &self,
        spawn: &wefton_contracts::platform_records::BackendSpawnRequest,
    ) -> bool {
        self.started.work == spawn.work
            && self.started.selected_version == spawn.version
            && self.started.scope == spawn.scope
            && self.child.tree == self.started.tree
    }
}

type PreparedMuseStarter = Box<
    dyn FnOnce(
            wefton_transports::AuthorizedMuseInvocation,
        ) -> Result<VerifiedPreparedStart, WeftonError>
        + Send,
>;

pub(crate) struct PreparedFactoryStart(std::sync::Mutex<PreparedMuseStarter>);

#[cfg(windows)]
pub(super) struct WindowsMuseStarter(
    pub(super) Arc<wefton_isolation_backends::win_mxc_retained::PolicyBoundWindowsFactory>,
);

#[cfg(windows)]
impl wefton_execution_ports::isolation_backend::PreparedMuseBinderFactory for WindowsMuseStarter {
    fn bind_prepared(
        &self,
        request: &wefton_contracts::platform_records::BackendSpawnRequest,
        open: &RuntimeOpenRequest,
        owner: Arc<dyn wefton_contracts::retained_launch::RetainedLaunchOwner>,
        process: Arc<dyn ProcessPort>,
    ) -> Result<wefton_execution_ports::isolation_backend::OpaquePreparedBinder, WeftonError> {
        // Failover: refuse an unknown selected login
        // before preparing the late start.
        wefton_transports::account_login::resolve_account_login_dir(&open.account_login_ref)?;
        let request = request.clone();
        let open = open.clone();
        let factory = self.0.clone();
        let start: PreparedMuseStarter = Box::new(move |invocation| {
            let key = wefton_transports::windows_login::read_host_muse_key()
                .map_err(|error| error.to_wefton_error())?;
            let binding = factory.start_prepared_muse(
                &request,
                owner,
                process,
                invocation,
                key,
                open.deadline.expires_at,
            )?;
            let started = binding.started().clone();
            let (process, child) = wefton_transports::take_prepared_stdio(binding.clone(), &open)
                .map_err(|mut error| {
                let _ = binding.backend().stop(&request, &started.tree);
                if binding.backend().close(&request, &started.tree).is_err() {
                    error.details.insert(
                        "cleanup".into(),
                        wefton_foundation::core_error::JsonValue::String("job_unconfirmed".into()),
                    );
                }
                error
            })?;
            let mut verified = VerifiedPreparedStart::new(started, child);
            verified.process = Some(process);
            Ok(verified)
        });
        Ok(
            wefton_execution_ports::isolation_backend::OpaquePreparedBinder::new(
                PreparedFactoryStart(std::sync::Mutex::new(start)),
            ),
        )
    }
}

struct PreparedArm {
    session: wefton_sessions::session_command::SessionPreparedMuse,
    starter: PreparedMuseStarter,
    start_claim: Option<wefton_execution_ports::transport::PreparedMuseClaim>,
}

#[allow(dead_code)]
pub(crate) struct PreparedMuseProcess {
    arm: std::sync::Mutex<Option<PreparedArm>>,
    pinned: wefton_transports::PinnedMuseExpectation,
    open: RuntimeOpenRequest,
    /// Expected selected-account login overlay, resolved once from the open
    /// request through the shared helper. `None` on the
    /// legacy path. `spawn_owned` refuses any environment that does not
    /// carry it.
    expected_login: Option<ChildEnvironment>,
    #[cfg(windows)]
    process: std::sync::Mutex<Option<Arc<dyn ProcessPort>>>,
    started_tree:
        std::sync::Mutex<Option<wefton_contracts::platform_tree_records::ProcessTreeIdentity>>,
}

fn sealed_pinned(
    session: &wefton_sessions::session_command::SessionPreparedMuse,
) -> Result<wefton_transports::PinnedMuseExpectation, WeftonError> {
    let unverified =
        || prepared_process_error(ErrorCode::InvalidInput, "prepared_binding_unverified");
    let evidence = session.evidence();
    let spawn = session.spawn_request();
    let manifest =
        wefton_transports::session_oneshot::manifest_transport("meta.muse")
            .map_err(|_| unverified())?;
    let field = |key: &str| match manifest.clone() {
        JsonValue::Object(fields) => match fields.get(key) {
            Some(JsonValue::String(value)) => Some(value.clone()),
            _ => None,
        },
        _ => None,
    };
    let program = field("executable")
        .filter(|value| !value.is_empty())
        .ok_or_else(unverified)?;
    #[cfg(windows)]
    let program = {
        use wefton_contracts::platform_policy_records::IntegrityEvidence;
        if program != "muse"
            || !matches!(&spawn.version.integrity_evidence,
                IntegrityEvidence::PublishedVerified(evidence)
                    if evidence.result && evidence.algorithm == "ed25519")
        {
            return Err(unverified());
        }
        let selected = &spawn.version.canonical_executable_identity;
        let path = std::path::Path::new(selected);
        if !path.is_absolute()
            || !matches!(path.components().next(), Some(std::path::Component::Prefix(prefix))
                if matches!(prefix.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
            || path
                .components()
                .any(|part| part == std::path::Component::ParentDir)
            || !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            || selected.chars().any(char::is_control)
        {
            return Err(unverified());
        }
        selected.clone()
    };
    #[cfg(not(windows))]
    if program != spawn.version.canonical_executable_identity {
        return Err(unverified());
    }
    #[cfg(windows)]
    let template = {
        let mut manifest = manifest;
        let JsonValue::Object(fields) = &mut manifest else {
            return Err(unverified());
        };
        fields.insert("executable".into(), JsonValue::String(program.clone()));
        let options = muse_turn_options(
            evidence.cwd().into(),
            evidence.model().map(ToOwned::to_owned),
            evidence.effort().map(ToOwned::to_owned),
            evidence.write_access(),
            true,
        );
        let launch = wefton_transports::session_oneshot::map_one_shot_launch(
            &manifest,
            &options,
            "{prompt}",
            wefton_execution_ports::process::ProcessSpawnRequest {
                command: program.clone(),
                argv: Vec::new(),
                cwd: evidence.cwd().into(),
                environment: Default::default(),
                controls: wefton_execution_ports::process::SpawnControls::none(),
                deadline: spawn.deadline.clone(),
            },
        )?;
        if launch.input.is_some() {
            return Err(unverified());
        }
        launch.request.argv
    };
    #[cfg(not(windows))]
    let template = {
        let model_flag = field("model_flag").ok_or_else(unverified)?;
        let effort_flag = field("effort_flag").ok_or_else(unverified)?;
        let catalog = wefton_contracts::runtime_start::argv("meta.muse", "argv_template");
        let mut template = Vec::with_capacity(catalog.len() + 4);
        for arg in &catalog {
            if arg == "{prompt}" {
                if let Some(model) = evidence.model() {
                    template.push(model_flag.clone());
                    template.push(model.to_owned());
                }
                if let Some(effort) = evidence.effort() {
                    template.push(effort_flag.clone());
                    template.push(effort.to_owned());
                }
            }
            template.push(arg.clone());
        }
        template
    };
    Ok(wefton_transports::PinnedMuseExpectation {
        program,
        model: evidence.model().map(ToOwned::to_owned),
        effort: evidence.effort().map(ToOwned::to_owned),
        write_access: evidence.write_access(),
        cwd: evidence.cwd().to_path_buf(),
        allowed_argv_template: template,
        max_prompt_bytes: 32_767,
        windows_cmdline_limit: 32_767,
    })
}

#[allow(dead_code)]
impl PreparedMuseProcess {
    pub(crate) fn new(
        session: wefton_sessions::session_command::SessionPreparedMuse,
        open: RuntimeOpenRequest,
        starter: PreparedMuseStarter,
    ) -> Result<Self, WeftonError> {
        let evidence = session.evidence();
        if open.cwd.as_path() != evidence.cwd()
            || open.model.as_deref() != evidence.model()
            || open.effort.as_deref() != evidence.effort()
            || open.write_access != evidence.write_access()
            || open.account_login_ref.as_deref() != evidence.account_login_ref()
        {
            return Err(prepared_process_error(
                ErrorCode::InvalidInput,
                "prepared_binding_unverified",
            ));
        }
        // Fail closed on an unknown selected login before arming the late
        // start, the same way the one-shot path refuses the open.
        let expected_login = wefton_transports::account_login::resolve_account_login_env(
            &open.runtime_id,
            &open.account_login_ref,
        )
        .map_err(|error| {
            prepared_process_error(
                error.code,
                error
                    .details
                    .get("reason")
                    .and_then(|value| match value {
                        JsonValue::String(reason) => Some(reason.as_str()),
                        _ => None,
                    })
                    .unwrap_or("prepared_binding_unverified"),
            )
        })?;
        let pinned = sealed_pinned(&session)?;
        Ok(Self {
            arm: std::sync::Mutex::new(Some(PreparedArm {
                session,
                starter,
                start_claim: None,
            })),
            pinned,
            open,
            expected_login,
            #[cfg(windows)]
            process: std::sync::Mutex::new(None),
            started_tree: std::sync::Mutex::new(None),
        })
    }

    #[cfg(windows)]
    fn started_process(&self) -> Option<Arc<dyn ProcessPort>> {
        self.process.lock().ok().and_then(|process| process.clone())
    }
}

fn prepared_process_error(code: ErrorCode, reason: &str) -> WeftonError {
    factory_error(code, "prepared muse process refused", reason)
}

#[allow(dead_code)]
impl wefton_execution_ports::process::ProcessPort for PreparedMuseProcess {
    fn spawn(
        &self,
        _: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_execution_ports::process::ChildHandle, WeftonError> {
        Err(prepared_process_error(
            ErrorCode::InvalidInput,
            "prepared_plain_spawn_denied",
        ))
    }

    fn spawn_owned(
        &self,
        request: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> wefton_execution_ports::process::SpawnOutcome {
        use wefton_execution_ports::process::SpawnOutcome;
        let arm = match self.arm.lock() {
            Ok(mut slot) => slot.take(),
            Err(_) => None,
        };
        let Some(arm) = arm else {
            return SpawnOutcome::Refused(prepared_process_error(
                ErrorCode::Conflict,
                "prepared_binding_single_consume",
            ));
        };
        let PreparedArm {
            session,
            starter,
            start_claim,
        } = arm;
        let permit = match session.begin_dispatch(
            &self.open,
            std::time::Instant::now(),
            std::time::SystemTime::now(),
            &request.deadline,
        ) {
            Ok(permit) => permit,
            Err(error) => {
                if session.cancel().is_cancelled()
                    && let Some(claim) = start_claim
                {
                    claim.cancel();
                }
                return SpawnOutcome::Refused(error);
            }
        };
        // The late start was prepared for one login; the spawn environment
        // must carry that same login (shared helper, as the one-shot path
        // applies it). Anything else is refused before the starter runs.
        if let Some(expected) = self.expected_login.as_ref()
            && expected
                .iter()
                .any(|(name, value)| request.environment.get(name) != Some(value))
        {
            return SpawnOutcome::Refused(prepared_process_error(
                ErrorCode::InvalidInput,
                "prepared_binding_unverified",
            ));
        }
        let launch = wefton_transports::session_oneshot::OneShotLaunch {
            request: request.clone(),
            input: None,
        };
        let invocation = match wefton_transports::authorize_muse_invocation(&self.pinned, &launch) {
            Ok(invocation) => invocation,
            Err(error) => return SpawnOutcome::Refused(error),
        };
        if let Err(error) = wefton_isolation_backends::win_mxc_plan::check_windows_argv(
            invocation.program(),
            invocation.argv(),
        ) {
            return SpawnOutcome::Refused(error);
        }
        if let Err(error) = permit.confirm(
            &session,
            &self.open,
            std::time::Instant::now(),
            std::time::SystemTime::now(),
            &request.deadline,
        ) {
            return SpawnOutcome::Refused(error);
        }
        let cancelled = session.cancel().is_cancelled();
        if cancelled
            || std::time::Instant::now() >= session.evidence().deadline()
            || request
                .deadline
                .absolute_not_after_utc
                .is_some_and(|end| end <= std::time::SystemTime::now())
        {
            if cancelled && let Some(claim) = start_claim {
                claim.cancel();
            }
            return SpawnOutcome::Refused(prepared_process_error(
                ErrorCode::InvalidInput,
                "prepared_binding_cancelled",
            ));
        }
        if let Err(error) = session.fence().check() {
            return SpawnOutcome::Refused(error);
        }
        match starter(invocation) {
            Ok(verified) => {
                let registration = if verified.matches_spawn(session.spawn_request()) {
                    session.register_started_tree(&verified.child.tree)
                } else {
                    Err(prepared_process_error(
                        ErrorCode::InvalidInput,
                        "prepared_binding_unverified",
                    ))
                };
                let child = verified.child;
                #[cfg_attr(not(windows), allow(unused_mut))]
                if let Err(mut error) = registration {
                    #[cfg(windows)]
                    if let Some(proc) = verified.process {
                        let req = runtime_factories_abort::abort_close_request(
                            &child.tree,
                            &request.deadline,
                        );
                        let close_res = proc.close_tree(&req);
                        if !runtime_factories_abort::record_abort_close_outcome(
                            &mut error, &close_res,
                        ) {
                            if let Ok(mut process) = self.process.lock() {
                                *process = Some(proc);
                            }
                            session.transfer_lease_to_started();
                            error.message.push_str(" Job exit unconfirmed. Lease and workspace retained. / 無法確認工作已結束，已保留租約及工作區。");
                        }
                    }
                    return SpawnOutcome::Refused(error);
                }
                #[cfg(windows)]
                if let Ok(mut process) = self.process.lock() {
                    *process = verified.process;
                }
                session.transfer_lease_to_started();
                if let Some(claim) = start_claim {
                    claim.confirm_started();
                }
                if let Ok(mut tree) = self.started_tree.lock() {
                    *tree = Some(child.tree.clone());
                }
                SpawnOutcome::Started(child)
            }
            #[cfg_attr(not(windows), allow(unused_mut))]
            Err(mut error) => {
                #[cfg(windows)]
                if error.details.contains_key("cleanup") {
                    session.transfer_lease_to_started();
                    error.message.push_str(" Job exit unconfirmed. Lease and workspace retained. / 無法確認工作已結束，已保留租約及工作區。");
                }
                SpawnOutcome::Refused(error)
            }
        }
    }

    fn spawn_detached(
        &self,
        _: &wefton_execution_ports::process::ProcessSpawnRequest,
    ) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> {
        Err(prepared_process_error(
            ErrorCode::InvalidInput,
            "prepared_plain_spawn_denied",
        ))
    }

    fn wait_exit(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
        _deadline: &wefton_contracts::platform_records::PlatformDeadline,
    ) -> Result<Option<wefton_execution_ports::process::ChildExit>, WeftonError> {
        #[cfg(windows)]
        if let Some(process) = self.started_process() {
            return process.wait_exit(_tree, _deadline);
        }
        let started = match self.started_tree.lock() {
            Ok(tree) => tree.is_some(),
            Err(_) => false,
        };
        if !started {
            return Err(prepared_process_error(
                ErrorCode::InvalidInput,
                "prepared_not_started",
            ));
        }
        Ok(None)
    }

    fn check_fresh_identity(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeLivenessRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> {
        #[cfg(windows)]
        if let Some(process) = self.started_process() {
            return process.check_fresh_identity(_request);
        }
        Err(prepared_process_error(
            ErrorCode::InvalidInput,
            "prepared_not_started",
        ))
    }

    fn sample_activity(
        &self,
        _tree: &wefton_contracts::platform_tree_records::ProcessTreeIdentity,
    ) -> Result<wefton_contracts::activity_event::ProcessActivitySample, WeftonError> {
        #[cfg(windows)]
        if let Some(process) = self.started_process() {
            return process.sample_activity(_tree);
        }
        Err(prepared_process_error(
            ErrorCode::InvalidInput,
            "prepared_not_started",
        ))
    }

    fn close_tree(
        &self,
        _request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> {
        #[cfg(windows)]
        if let Some(process) = self.started_process() {
            return process.close_tree(_request);
        }
        Err(prepared_process_error(
            ErrorCode::InvalidInput,
            "prepared_not_started",
        ))
    }
    #[cfg(windows)]
    fn stop_for_stream_drain(
        &self,
        request: &wefton_contracts::platform_tree_records::TreeCloseRequest,
    ) -> Result<bool, WeftonError> {
        self.started_process()
            .ok_or_else(|| prepared_process_error(ErrorCode::InvalidInput, "prepared_not_started"))?
            .stop_for_stream_drain(request)
    }

    #[cfg(windows)]
    fn cancellation_requested(&self, cancel: &str) -> Result<bool, WeftonError> {
        match self.started_process() {
            Some(process) => process.cancellation_requested(cancel),
            None => self
                .arm
                .lock()
                .ok()
                .and_then(|arm| {
                    arm.as_ref().map(|arm| {
                        arm.session.cancel().cancel_ref() != cancel
                            || arm.session.cancel().is_cancelled()
                    })
                })
                .ok_or_else(|| {
                    prepared_process_error(ErrorCode::InvalidInput, "prepared_not_started")
                }),
        }
    }
}
