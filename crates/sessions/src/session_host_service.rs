use super::*;
impl SessionCoordinator {
    fn recover_routes(&self, identity: &host_resolution::HostIdentity) -> Result<(), WeftonError> {
        wefton_agents::runner_svc::recover_routed_messages(
            self._store.clone(),
            self._clock.clone(),
            self._runner_host.as_ref(),
            &identity.project_id,
            Some(&identity.agent_id),
            false,
        )
        .map(|_| ())
    }

    pub(crate) fn run_host_impl(
        &self,
        request: &wefton_feature_ports::sessions::SessionHostRequest,
        claim: Option<&wefton_contracts::stall_zero::DispatchClaimV1>,
        route_default: Option<&wefton_state_ports::stall_zero::ModelFlags>,
    ) -> Result<
        wefton_feature_ports::sessions::SessionHostOutcome,
        wefton_foundation::core_error::WeftonError,
    > {
        #[cfg(all(windows, target_arch = "x86_64"))]
        let native_request = self
            .native_standalone
            .then(|| windows_standalone::bound_request(request))
            .transpose()?;
        #[cfg(all(windows, target_arch = "x86_64"))]
        let request = native_request.as_ref().unwrap_or(request);
        let resource_claim = claim.filter(|claim| claim.dispatch.grant_requirement.is_some());
        fn seat_check<'a>(
            identity: &'a host_resolution::HostIdentity,
            agent: &'a JsonValue,
            request: &'a wefton_feature_ports::sessions::SessionHostRequest,
            check_login: bool,
            choice: &'a model_retirement::TurnChoice,
        ) -> seat_start::SeatStartCheck<'a> {
            seat_start::SeatStartCheck {
                project_id: &identity.project_id,
                agent_id: &identity.agent_id,
                agent,
                model_override: choice.flags.model.as_deref(),
                effort_override: choice.flags.effort.as_deref(),
                ignore_quota: request.ignore_quota,
                check_login,
                mode: seat_start::SeatStartMode::TurnStart,
                replayed: choice.replayed,
            }
        }
        let check_login = self._retained_backend.is_some() && resource_claim.is_none();
        let mut outcome = run_host_until_launch(
            request,
            || {
                let identity = host_resolution::resolve(
                    request,
                    self._services.as_ref(),
                    self._services.as_ref(),
                )?;
                let caller = request.actor.as_deref().ok_or_else(|| {
                    turn_context_error(ErrorCode::Forbidden, "turn_actor_unavailable")
                })?;
                #[cfg(windows)]
                actor::validate(self._services.as_ref(), &identity.project_id, caller)?;
                #[cfg(not(windows))]
                let _ = caller;
                Ok(identity)
            },
            |actor, action, scope| {
                use wefton_feature_ports::intake::EffectAuthorization;
                self._services.authorize_effect(actor, action, scope)
            },
            |identity| {
                let agent = wefton_feature_ports::agents::AgentService::get_agent(
                    self._services.as_ref(),
                    &identity.agent_id,
                )?;
                let choice = model_retirement::turn_choice(self, identity, request, claim)?;
                let seat = seat_check(identity, &agent, request, check_login, &choice);
                let model = model_check::with_route_default(self, &seat, route_default);
                if model.as_ref().is_ok_and(|selection| selection.holds(&seat))
                    || (choice.flags.named() && model.is_err())
                {
                    actor::validate(
                        self._services.as_ref(),
                        &identity.project_id,
                        request.actor.as_deref().unwrap_or_default(),
                    )?;
                    return Ok((agent, choice, model));
                }
                let model = model.and_then(|selection| {
                    model_check::require_runtime_role(&seat)?;
                    Ok(selection)
                });
                #[cfg(all(windows, target_arch = "x86_64"))]
                if self.native_standalone {
                    windows_standalone::prepare(self, request, identity)?;
                }
                #[cfg(not(windows))]
                launch_preflight::check(
                    self,
                    request,
                    identity,
                    &seat,
                    &model,
                    resource_claim.is_none(),
                )?;
                #[cfg(windows)]
                if resource_claim.is_none() {
                    let transport =
                        match transport_map::select(&self._transports, &identity.runtime_plugin_id)
                        {
                            // A retained host requires an installed runtime transport.
                            Err(error) if self._retained_planner.is_some() => return Err(error),
                            transport => transport,
                        };
                    model.as_ref().map_err(Clone::clone)?;
                    seat_start::require_can_start(self, &seat)?;
                    host_launch_inputs::mode(&identity.runtime_plugin_id)?;
                    transport?.preflight_runtime()?;
                }
                Ok((agent, choice, Ok(model?)))
            },
            |(agent, choice, model), identity, evidence, scope| {
                // Routed turns take their guard before accepting the dispatch
                // and keep it until its final settlement.
                let _turn = if claim.is_none() {
                    self._store
                        .project_store(&identity.project_id)?
                        .begin_host_work(
                            wefton_state_ports::host_work::WorkKind::Turn,
                            request.run_id.as_deref().unwrap_or(&identity.agent_id),
                        )?
                } else {
                    None
                };
                let pid = self._runner_host.self_pid()?;
                host_agent_lock::with_agent_lock(
                    self._services.as_ref(),
                    &identity.project_id,
                    &identity.agent_id,
                    pid,
                    |fence| {
                        let original_request = request;
                        let (mut request, current_agent) = host_resolution::revalidate(
                            request,
                            self._services.as_ref(),
                            self._services.as_ref(),
                            identity,
                        )?;
                        if let Some(cause) = wefton_feature_ports::agents::running_seat_activity(
                            self._store.project_store(&identity.project_id)?,
                            &identity.project_id,
                            &identity.agent_id,
                            request.run_id.as_deref(),
                        )? {
                            return Err(WeftonError {
                                code: ErrorCode::Conflict,
                                message: format!(
                                    "agent seat is active ({cause}) / 代理席位正在執行"
                                ),
                                details: [(
                                    "reason".into(),
                                    JsonValue::String("agent_busy".into()),
                                )]
                                .into(),
                            });
                        }
                        // Hold the seat from here through final settlement. A
                        // manual answer close takes the same key exclusively,
                        // so a launch cannot slip in behind the close. Taken
                        // only after the agent lock, so a concurrent run is
                        // still refused as agent_busy instead of waiting here.
                        let _seat_lease = {
                            let store = self._store.project_store(&identity.project_id)?;
                            let options = wefton_state_ports::store::LockOptions {
                                timeout: std::time::Duration::from_secs(2),
                                ..wefton_state_ports::store::default_lock_options()
                            };
                            store.acquire_file_lock(
                                &wefton_state_ports::store::seat_turn_lock_path(
                                    &identity.project_id,
                                    &identity.agent_id,
                                ),
                                &options,
                            )?
                        };
                        fence.check()?;
                        let current_choice =
                            model_retirement::turn_choice(self, identity, original_request, claim)?;
                        if current_choice != choice {
                            return Err(model_retirement::seat_changed());
                        }
                        let prepared = seat_check(identity, &agent, &request, check_login, &choice);
                        let current = seat_check(
                            identity,
                            &current_agent,
                            &request,
                            check_login,
                            &current_choice,
                        );
                        if current.settings() != prepared.settings()
                            || current.pin() != prepared.pin()
                            || current.pinned_cli_id() != prepared.pinned_cli_id()
                            || current.role() != prepared.role()
                            || current.retired_pin() != prepared.retired_pin()
                            || current.retirement_hold() != prepared.retirement_hold()
                            || current.retirement_list_revision()
                                != prepared.retirement_list_revision()
                        {
                            return Err(model_retirement::seat_changed());
                        }
                        let model = match model {
                            Ok(model) => model,
                            Err(error) if model_check::is_pair_refusal(&error) => {
                                return Err(model_retirement::settle_named_refusal(
                                    self,
                                    identity,
                                    request.run_id.as_deref(),
                                    choice.message.as_deref(),
                                    claim,
                                    error,
                                ));
                            }
                            Err(mut error) => {
                                error.details.insert(
                                    "requestDisposition".into(),
                                    JsonValue::String("named_run_refused".into()),
                                );
                                return Err(error);
                            }
                        };
                        if let Some(notice) = model_retirement::apply_selection(
                            self,
                            identity,
                            &current_agent,
                            &model.availability,
                            claim,
                            None,
                        )? {
                            return Err(model_retirement::held_error(notice, claim.is_some()));
                        }
                        let resource = resource_claim
                            .map(|claim| resource_turn::open(self, claim))
                            .transpose()?;
                        fence.check()?;
                        if resource.is_some() {
                            host_launch_inputs::mode(&identity.runtime_plugin_id)?;
                            transport_map::select(&self._transports, &identity.runtime_plugin_id)?;
                        }
                        request.model = model.wire.as_deref().map(str::to_owned);
                        request.effort = model.effort;
                        self.recover_routes(identity)?;
                        steer::recover(
                            self._store.project_store(&identity.project_id)?,
                            self._services.as_ref(),
                            &identity.agent_id,
                        )?;
                        let (admitted, release) = host_admission::admit(
                            self,
                            &request,
                            identity,
                            evidence,
                            scope,
                            claim,
                            &choice,
                            &|| {
                                fence.check()?;
                                let store = self._store.project_store(&identity.project_id)?;
                                let run = scope
                                    .run_id
                                    .as_deref()
                                    .filter(|run| !run.is_empty())
                                    .ok_or_else(|| {
                                        turn_context_error(
                                            ErrorCode::IntegrityFailure,
                                            "turn_run_id_unavailable",
                                        )
                                    })?;
                                if let Some(row) = store.get(
                                    "runner-running",
                                    &format!("{}:{}", identity.project_id, identity.agent_id),
                                )? && row.fields.get("run_id")
                                    != Some(&JsonValue::String(run.to_owned()))
                                {
                                    return Err(turn_context_error(
                                        ErrorCode::Conflict,
                                        "agent_busy",
                                    ));
                                }
                                if wefton_feature_ports::agents::running_seat_activity(
                                    store,
                                    &identity.project_id,
                                    &identity.agent_id,
                                    Some(run),
                                )?
                                .is_some()
                                {
                                    return Err(turn_context_error(
                                        ErrorCode::Conflict,
                                        "agent_busy",
                                    ));
                                }
                                fence.check()
                            },
                        )?;
                        request.context.clone_from(&admitted.explicit_context);
                        let mut launched = false;
                        (|| {
                            fence.check()?;
                            if !self.native_standalone {
                                let _ = reviewer_write_notice(
                                    admitted.review.is_some(),
                                    request.write,
                                    &mut wefton_foundation::redact::RedactingWriter::new(
                                        std::io::stderr(),
                                    ),
                                );
                            }
                            let reset = fresh_worktree::reset_for_fresh_turn(
                                self,
                                &request,
                                identity,
                                &evidence.principal,
                                &admitted.admitted.work.session_id,
                                fence,
                            )?;
                            fence.check()?;
                            #[cfg(all(windows, target_arch = "x86_64"))]
                            let mut window = self
                                .native_standalone
                                .then(|| windows_standalone::snapshot(self, &admitted))
                                .transpose()?;
                            // Held until the sandbox of this turn is settled.
                            let mut skills = session_skills::before_launch(self, &admitted)?;
                            // Run the sign-in start gate BEFORE
                            // `host_launch_runtime::launch` (before `check_login`,
                            // seat seeding, and bubblewrap spawn). Forced renewal
                            // updates the holder first; `Held` releases+holds the
                            // request atomically without spawning bwrap or leaking
                            // `_running_hosts`/`fence`.
                            if let Some(message_id) =
                                admitted.routed_message.as_deref().or_else(|| {
                                    admitted
                                        .admitted
                                        .work
                                        .request_message_ids
                                        .first()
                                        .map(String::as_str)
                                })
                            {
                                match kept_answer::prepare_codex_start(
                                    self,
                                    &admitted.admitted.work,
                                    &evidence.principal,
                                    message_id,
                                )? {
                                    kept_answer::CodexStart::Held => {
                                        return Err(turn_context_error(
                                            ErrorCode::Conflict,
                                            "sign_in_required",
                                        ));
                                    }
                                    kept_answer::CodexStart::CouldNotAsk => {
                                        let code = wefton_contracts::project_autorun::REFUSED_LOGIN_RENEW_UNAVAILABLE;
                                        let message = wefton_contracts::project_autorun::login_refusal_sentence(
                                            code,
                                            &admitted.admitted.work.runtime_id,
                                        )
                                        .unwrap_or_else(|| code.to_owned());
                                        return Err(WeftonError {
                                            code: ErrorCode::PluginNotReady,
                                            message,
                                            details: [(
                                                "reason".into(),
                                                JsonValue::String(code.into()),
                                            )]
                                            .into(),
                                        });
                                    }
                                    kept_answer::CodexStart::Go
                                    | kept_answer::CodexStart::Renew => {}
                                }
                            }
                            let host_launch_runtime::Launched {
                                runtime_session,
                                prepared_l1,
                                lifecycle_guard,
                                mut tree,
                            } = host_launch_runtime::launch(
                                self,
                                (&request, model.wire),
                                &admitted,
                                &release,
                                fence,
                                resource.as_ref().map(resource_turn::ResourceTurn::session),
                                claim,
                                &mut skills,
                            )
                            .map_err(|error| {
                                if fence.check().is_ok()
                                    && (model_retirement::is_open_refusal(&error)
                                        || model_retirement::is_named_binding_refusal(
                                            &admitted, &error,
                                        ))
                                {
                                    return model_retirement::handle(
                                        self,
                                        &request,
                                        &admitted,
                                        claim,
                                        model_retirement::Refusal::Open(&error),
                                    );
                                }
                                error
                            })?;
                            launched = true;
                            let invoke = || {
                                fence.check()?;
                                host_turn::run(
                                    self,
                                    &request,
                                    &admitted,
                                    &runtime_session,
                                    evidence,
                                    fence,
                                    claim,
                                    prepared_l1,
                                    lifecycle_guard.is_some(),
                                    &skills.lines,
                                    #[cfg(all(windows, target_arch = "x86_64"))]
                                    window.as_mut(),
                                )
                            };
                            #[cfg_attr(
                                not(all(windows, target_arch = "x86_64")),
                                allow(unused_mut)
                            )]
                            let mut invoked = invoke();
                            #[cfg(all(windows, target_arch = "x86_64"))]
                            if invoked.is_err()
                                && window
                                    .as_ref()
                                    .is_some_and(|window| !window.close_attempted)
                            {
                                windows_standalone::cancel_opened(
                                    self,
                                    &admitted.admitted.work,
                                    &runtime_session,
                                )?;
                            }
                            #[cfg(all(windows, target_arch = "x86_64"))]
                            if request.once
                                && window.is_none()
                                && let Err(turn_err) = &mut invoked
                                && let Some(cleanup) = windows_standalone::close_after_failed_once(
                                    self,
                                    &admitted.admitted.work,
                                    &runtime_session,
                                )
                            {
                                turn_err
                                    .details
                                    .insert("runtime_cleanup".into(), JsonValue::String(cleanup));
                            }
                            let (mut outcome, closed, unsettled) = match invoked {
                                Ok((mut outcome, closed, unsettled)) => {
                                    if let Some((moved_to, show_command)) =
                                        reset.moved_to.zip(reset.show_command)
                                    {
                                        outcome.notices.push(wefton_feature_ports::sessions::SessionHostNotice::WorktreeMoved {
                                            moved_to,
                                            show_command,
                                        });
                                    }
                                    (Ok(outcome), closed, unsettled)
                                }
                                Err(error) => (Err(error), None, None),
                            };
                            let _cleanup = self
                                ._store
                                .project_store(&identity.project_id)
                                .and_then(|store| {
                                    store.begin_host_work(
                                        wefton_state_ports::host_work::WorkKind::Cleanup,
                                        &admitted.admitted.work.attempt_id,
                                    )
                                })
                                .ok()
                                .flatten();
                            // A failed turn ends its sandbox here, in seconds.
                            match (&mut outcome, tree.take()) {
                                (Ok(_), Some(tree)) => tree.keep(),
                                (Err(turn_err), Some(mut tree)) => {
                                    if let Some(code) = tree.end() {
                                        turn_err.details.insert(
                                            "retained_cleanup".into(),
                                            JsonValue::String(code.into()),
                                        );
                                    }
                                }
                                (_, None) => {}
                            }
                            if let Some(guard) = lifecycle_guard {
                                guard.settle_after_turn(
                                    request.once,
                                    closed.as_ref(),
                                    &mut outcome,
                                );
                            }
                            // The turn ran to its end, so its sandbox and seat
                            // are left as after any such turn; the caller still
                            // hears what did not settle. When the turn is both
                            // unsettled and its cleanup failed, the unsettled
                            // error stays primary but keeps the cleanup details.
                            match (unsettled, outcome) {
                                (Some(mut error), Err(cleanup)) => {
                                    for (key, value) in cleanup.details {
                                        error.details.entry(key).or_insert(value);
                                    }
                                    Err(error)
                                }
                                (Some(error), Ok(_)) => Err(error),
                                (None, outcome) => outcome,
                            }
                        })()
                        .map_err(|error| {
                            let error = release.reject(error);
                            if launched {
                                error
                            } else {
                                host_retained::audit_refusal(self, &request, &admitted.admitted.work, error)
                            }
                        })
                    },
                )
            },
        )?;
        if claim.is_none() {
            host_poll::poll_more_turns(self, request, &mut outcome)?;
        }
        Ok(outcome)
    }
}

impl wefton_feature_ports::sessions::SessionService for SessionCoordinator {
    fn seat_model(
        &self,
        project: &str,
        agent: &str,
    ) -> Result<wefton_feature_ports::sessions::SeatModelAnswer, WeftonError> {
        model_retirement::inspect_seat(self, project, agent, false, None, None)
    }

    fn named_seat_model(
        &self,
        project: &str,
        agent: &str,
        choice: &wefton_state_ports::stall_zero::ModelFlags,
    ) -> Result<wefton_feature_ports::sessions::SeatModelAnswer, WeftonError> {
        model_retirement::inspect_seat(self, project, agent, false, None, Some(choice))
    }

    fn reconcile_seat_model(
        &self,
        project: &str,
        agent: &str,
        queued_message: Option<&str>,
    ) -> Result<wefton_feature_ports::sessions::SeatModelAnswer, WeftonError> {
        model_retirement::inspect_seat(self, project, agent, true, queued_message, None)
    }

    fn check_seat_start(
        &self,
        project_id: &str,
        agent_id: &str,
    ) -> Result<wefton_feature_ports::sessions::SeatStartStatus, WeftonError> {
        seat_start::can_seat_start_by_id(self, project_id, agent_id)
    }

    fn plan_seats_needed(
        &self,
        project_id: &str,
        task_id: &str,
        spawn_actor: &str,
        seats: &[(String, u32)],
        tier: &str,
    ) -> Result<Option<wefton_feature_ports::sessions::SeatsNeededPlan>, WeftonError> {
        seats_plan::plan(self, project_id, task_id, spawn_actor, seats, tier)
    }

    fn register_pending_reports(
        &self,
        project_id: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.retry_pending_reports(project_id)
    }

    fn run_host(
        &self,
        request: &wefton_feature_ports::sessions::SessionHostRequest,
    ) -> Result<wefton_feature_ports::sessions::SessionHostOutcome, WeftonError> {
        let mut scoped = request.clone();
        if self.stall_zero || scoped.run_id.is_none() {
            let identity = host_resolution::resolve(
                &scoped,
                self._services.as_ref(),
                self._services.as_ref(),
            )?;
            // A single review that could already run keeps its selection
            // even when recovery returns another request to the same queue.
            let review = if scoped.run_id.is_none() {
                match host_admission::pending_review_run(self, &identity, &scoped) {
                    Ok(run) => Ok(run),
                    Err(error)
                        if matches!(error.details.get("reason"), Some(JsonValue::String(reason))
                        if reason == "review_run_request_none") =>
                    {
                        Err(error)
                    }
                    Err(error) => return Err(error),
                }
            } else {
                Ok(None)
            };
            if let Some(caller) = scoped.actor.as_deref() {
                // One word for one thing: the validated seat name stays
                // resolved, so the launch authorization below sees the id.
                scoped.actor = Some(actor::validated_actor(
                    self._services.as_ref(),
                    &identity.project_id,
                    caller,
                )?);
                self.recover_routes(&identity)?;
            }
            if scoped.run_id.is_none() {
                scoped.run_id = match review {
                    Ok(run) => run,
                    Err(_) => host_admission::pending_review_run(self, &identity, &scoped)?,
                };
            }
            scoped.project = Some(identity.project_id);
            scoped.agent = identity.agent_id;
        }
        let request = &scoped;
        if let Some(mut result) = stall_dispatch::run_queued_by_run_id(self, request)? {
            host_poll::poll_more_turns(self, request, &mut result)?;
            return Ok(result);
        }
        if let Some(result) = stall_dispatch::run_next_bound(self, request)? {
            return Ok(result);
        }
        if self.stall_zero {
            return stall_dispatch::no_unbound();
        }
        self.run_host_impl(request, None, None)
    }

    fn run_host_dispatch(
        &self,
        request: &wefton_feature_ports::sessions::SessionHostRequest,
        dispatch_id: &str,
    ) -> Result<wefton_feature_ports::sessions::SessionHostOutcome, WeftonError> {
        stall_dispatch::run_by_id(self, request, dispatch_id)
    }

    fn run_claimed_host(
        &self,
        request: &wefton_feature_ports::sessions::SessionHostRequest,
        claim: &wefton_contracts::stall_zero::DispatchClaimV1,
    ) -> Result<wefton_feature_ports::sessions::SessionHostOutcome, WeftonError> {
        stall_dispatch::run_claimed(self, request, claim)
    }
    fn session_command(
        &self,
        _command: &wefton_feature_ports::sessions::SessionCommand,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        Err(coordinator_pending())
    }
    fn start_turn(
        &self,
        request: &wefton_contracts::turn_contract::TurnRequest,
        _on_event: &mut dyn FnMut(wefton_contracts::turn_contract::TurnEvent),
    ) -> Result<
        wefton_contracts::turn_contract::TurnResult,
        wefton_foundation::core_error::WeftonError,
    > {
        use wefton_feature_ports::{agents::AgentService, projects::ProjectService};
        let projects = self._services.projects()?;
        let (work_session, context) =
            runtime_binding::reverse(self._store.as_ref(), &projects, &request.runtime_session_id)?;
        let agent = self._services.get_agent(&context.agent_id)?;
        verify_context_agent(&context, &agent)?;
        resolve_turn_context(self, request, &work_session, &context)?;
        Err(turn_context_error(
            ErrorCode::Unsupported,
            "turn_invocation_unavailable",
        ))
    }
    fn cancel_turn(
        &self,
        request: &wefton_contracts::turn_contract::CancellationRequest,
    ) -> Result<
        wefton_contracts::turn_contract::CloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        let host = self
            ._running_hosts
            .lock()
            .map_err(|_| {
                turn_context_error(
                    ErrorCode::IntegrityFailure,
                    "turn_host_registry_unavailable",
                )
            })?
            .find_turn(&request.turn_id)?;
        actor::validate_cancel(
            self._services.as_ref(),
            &host.project,
            &host.actor,
            request.caller.as_deref(),
        )?;
        let project_store = self._store.project_store(&host.project)?;
        let context = run_context::load_project(project_store, &host.project, &host.session)?;
        let transport = transport_map::select(&self._transports, &context.runtime_plugin_id)?;
        cancel_authorized(
            self._store.as_ref(),
            self._services.as_ref(),
            &host,
            &context,
            request,
            transport,
        )
    }
    fn close_session(
        &self,
        _request: &wefton_contracts::turn_contract::CloseRequest,
    ) -> Result<
        wefton_contracts::turn_contract::CloseResult,
        wefton_foundation::core_error::WeftonError,
    > {
        Err(coordinator_pending())
    }
    fn assemble_prompt(
        &self,
        session_id: &str,
    ) -> Result<
        wefton_feature_ports::sessions::PromptAssembly,
        wefton_foundation::core_error::WeftonError,
    > {
        use wefton_feature_ports::projects::ProjectService;
        let projects = self._services.projects()?;
        let context = run_context::lookup(self._store.as_ref(), &projects, session_id)?;
        let project_store = self._store.project_store(&context.project_id)?;
        let text = turn_context::assemble_prompt(
            project_store,
            &context.project_id,
            session_id,
            &context.agent_id,
            &context.runtime_plugin_id,
        )?;
        Ok(wefton_feature_ports::sessions::PromptAssembly { text })
    }
    fn claim_work(
        &self,
        _identity: &wefton_contracts::platform_tree_records::WorkIdentity,
    ) -> Result<
        wefton_contracts::platform_tree_records::WorkClaimResult,
        wefton_foundation::core_error::WeftonError,
    > {
        let store = self._store.project_store(&_identity.project_id)?;
        crate::sessions::recovery_identity::claim_work(_identity, store)
    }
    fn latest_event(
        &self,
        project_id: &str,
    ) -> Result<
        wefton_contracts::usage_outcome_records::UsageLifecycleEvent,
        wefton_foundation::core_error::WeftonError,
    > {
        host_run_reads::require_project_id(project_id)?;
        let store = self._store.project_store(project_id)?;
        host_run_reads::latest_event_for(store, project_id)?.ok_or_else(|| {
            host_run_reads::read_error(
                ErrorCode::NotFound,
                "latest_event_missing",
                "no usage lifecycle event is recorded for this project",
                "此專案尚無用量生命週期事件",
            )
        })
    }
    fn run_durations(
        &self,
        project_id: &str,
        run_ids: &[String],
    ) -> Result<
        Vec<wefton_feature_ports::sessions::RunDuration>,
        wefton_foundation::core_error::WeftonError,
    > {
        host_run_reads::require_project_id(project_id)?;
        let store = self._store.project_store(project_id)?;
        host_run_reads::run_durations_for(store, run_ids)
    }
    fn ask_agent(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, wefton_foundation::core_error::WeftonError>
    {
        Err(coordinator_pending())
    }
    fn begin_ask(
        &self,
        _request: &wefton_feature_ports::sessions::AskRequest,
    ) -> Result<wefton_feature_ports::sessions::AskHandle, wefton_foundation::core_error::WeftonError>
    {
        Err(coordinator_pending())
    }
    fn run_status(
        &self,
        run_id: &str,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, wefton_foundation::core_error::WeftonError>
    {
        use wefton_feature_ports::projects::ProjectService;
        if run_id.is_empty() {
            return Err(host_run_reads::read_error(
                ErrorCode::InvalidInput,
                "run_id_missing",
                "run id is required",
                "需要執行編號",
            ));
        }
        let projects = self._services.projects()?;
        host_run_reads::find_run_projects(self._store.as_ref(), projects, run_id)?.ok_or_else(
            || {
                host_run_reads::read_error(
                    ErrorCode::NotFound,
                    "run_not_found",
                    "run not found",
                    "找不到執行記錄",
                )
            },
        )
    }
    fn wait_run(
        &self,
        run_id: &str,
        timeout: std::time::Duration,
    ) -> Result<wefton_feature_ports::sessions::RunRecord, wefton_foundation::core_error::WeftonError>
    {
        let elapsed = self._clock.elapsed_origin();
        let max_polls = (timeout.as_millis() / 10).saturating_add(1);
        let mut polls = 0u128;
        loop {
            let record = self.run_status(run_id)?;
            let done = record.status != wefton_feature_ports::sessions::RunStatus::Running;
            if done || elapsed() >= timeout || polls >= max_polls {
                return Ok(record);
            }
            polls += 1;
            let remaining = timeout.saturating_sub(elapsed());
            let step_ms = remaining.as_millis().min(10) as u64;
            if step_ms > 0 {
                self._clock.sleep(step_ms);
            }
        }
    }
    fn agent_runs(
        &self,
        agent: Option<&str>,
        project_id: Option<&str>,
        finalize: Option<&str>,
        actor: Option<&str>,
        force: bool,
        reason: Option<&str>,
    ) -> Result<
        Vec<wefton_feature_ports::sessions::RunListRow>,
        wefton_foundation::core_error::WeftonError,
    > {
        use wefton_feature_ports::projects::ProjectService;
        if (force || reason.is_some()) && finalize.is_none() {
            return Err(host_run_reads::read_error(
                ErrorCode::InvalidInput,
                "finalize_required",
                "--force and --reason require --finalize",
                "--force 與 --reason 需要搭配 --finalize",
            ));
        }
        if finalize.is_some_and(|value| value.is_empty())
            || agent.is_some_and(|value| value.is_empty())
        {
            return Err(host_run_reads::read_error(
                ErrorCode::InvalidInput,
                "run_filter_invalid",
                "run filter values must not be empty",
                "執行篩選值不可為空",
            ));
        }
        let all: Vec<String> = self
            ._services
            .projects()?
            .into_iter()
            .map(|p| p.id)
            .collect();
        let project_ids = host_run_reads::project_ids_for(project_id, all)?;
        if let Some(actor) = actor {
            for project in &project_ids {
                actor::validate(self._services.as_ref(), project, actor)?;
            }
        }
        host_run_reads::agent_runs_for(self._store.as_ref(), &project_ids, agent, finalize)
    }
    fn request_status(
        &self,
        project_id: &str,
        request_message_id: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        if project_id.is_empty() || request_message_id.is_empty() {
            return Err(host_run_reads::read_error(
                ErrorCode::InvalidInput,
                "request_status_identity_missing",
                "project id and request message id are required",
                "需要專案編號與請求訊息編號",
            ));
        }
        host_run_reads::request_status_for(self._store.as_ref(), project_id, request_message_id)?
            .ok_or_else(|| {
                host_run_reads::read_error(
                    ErrorCode::NotFound,
                    "request_status_missing",
                    "no run is recorded for this project",
                    "此專案尚無執行記錄",
                )
            })
    }
    fn stop_session(
        &self,
        _agent: &str,
        _actor: &str,
        _project: Option<&str>,
        _grace: Option<std::time::Duration>,
        _force_unconfirmed: bool,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        host_stop::stop(self, _agent, _actor, _project, _grace, _force_unconfirmed)
    }
    fn runner_status(
        &self,
        project_id: &str,
        actor: &str,
    ) -> Result<wefton_foundation::core_error::JsonValue, wefton_foundation::core_error::WeftonError>
    {
        host_run_reads::require_project_id(project_id)?;
        actor::validate(self._services.as_ref(), project_id, actor)?;
        let store = self._store.project_store(project_id)?;
        let mut summary = host_run_reads::runner_summary_for(store, project_id)?;
        let JsonValue::Object(fields) = &mut summary else {
            return Err(host_run_reads::read_error(
                ErrorCode::IntegrityFailure,
                "run_record_invalid",
                "run record is malformed",
                "執行記錄格式不正確",
            ));
        };
        let mut scope = self._platform_scope.clone();
        scope.project_id = Some(project_id.to_string());
        match self._lifecycle.stop_intent_revision(&scope) {
            Ok(revision) => {
                fields.insert(
                    "stop_intent_revision".into(),
                    JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(
                        revision,
                    )),
                );
            }
            Err(_) => {
                fields.insert("lifecycle_unavailable".into(), JsonValue::Bool(true));
            }
        }
        Ok(summary)
    }
}
