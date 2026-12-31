use super::*;
use wefton_contracts::platform_policy_records::ClockReconcileStatus;
use wefton_execution_ports::transport::RuntimeOpenRequest;
use wefton_feature_ports::{agents::AgentService, projects::ProjectService};
use wefton_state_ports::audit::{AuditRelayBudget, relay_audit_obligations};

pub(crate) fn updated_at(time: std::time::SystemTime) -> Result<String, WeftonError> {
    let elapsed = time.duration_since(std::time::UNIX_EPOCH).map_err(|_| {
        turn_context_error(ErrorCode::IntegrityFailure, "runtime_launch_clock_invalid")
    })?;
    let seconds = elapsed.as_secs();
    let days = i64::try_from(seconds / 86_400).map_err(|_| {
        turn_context_error(ErrorCode::IntegrityFailure, "runtime_launch_clock_invalid")
    })?;
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let year = yoe as i32 + era as i32 * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = year + i32::from(month <= 2);
    let day_seconds = seconds % 86_400;
    Ok(format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        day_seconds / 3600,
        (day_seconds % 3600) / 60,
        day_seconds % 60,
        elapsed.subsec_millis()
    ))
}

pub(super) struct Launched {
    pub(super) runtime_session: String,
    pub(super) prepared_l1: Option<l1_staging::PreparedL1Launch>,
    pub(super) lifecycle_guard: Option<std::sync::Arc<host_retained::LifecycleSessionGuard>>,
    pub(super) tree: Option<host_retained::SandboxTree>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn launch(
    coordinator: &SessionCoordinator,
    (request, wire_model): (
        &wefton_feature_ports::sessions::SessionHostRequest,
        Option<wefton_contracts::wire_model::WireModelId>,
    ),
    ready: &host_admission::Ready,
    release: &host_admission::AdmissionRelease<'_>,
    fence: &host_agent_lock::LockFence,
    resource: Option<&wefton_execution_ports::resource_grant::BrokerSession>,
    claim: Option<&wefton_contracts::stall_zero::DispatchClaimV1>,
    skills: &mut super::session_skills::SeatSkills,
) -> Result<Launched, WeftonError> {
    let admitted = &ready.admitted;
    let mut refund = |value: &crate::turn_admission::AdmittedTurn| release.refund(value);
    let (version, digest) = host_launch::prepare_identity(
        coordinator._services.as_ref(),
        &admitted.work,
        &admitted.admission,
        &mut refund,
    )?;
    let prepare = || -> Result<_, WeftonError> {
        let agent = coordinator._services.get_agent(&admitted.work.agent_id)?;
        let write = ready.launch_access(request.write)
            == wefton_execution_ports::transport::RuntimeWriteAccess::Write;
        host_resolution::validate_write(write, &agent, ready.review.is_some())?;
        let context = run_context::RunContext {
            project_id: admitted.work.project_id.clone(),
            agent_id: admitted.work.agent_id.clone(),
            runtime_plugin_id: admitted.work.runtime_id.clone(),
            actor: request.actor.clone().unwrap_or_default(),
            model: request.model.clone(),
            ignore_quota: request.ignore_quota,
        };
        verify_context_agent(&context, &agent)?;
        let project_store = coordinator
            ._store
            .project_store(&admitted.work.project_id)?;
        let review_workspace = ready.review.as_ref().map(|review| review.cwd.clone());
        let agent_role = match &agent {
            JsonValue::Object(fields) => match fields.get("role") {
                Some(JsonValue::String(role)) => Some(role.as_str()),
                _ => None,
            },
            _ => None,
        };
        let instructions = admitted
            .prompt(
                coordinator._store.as_ref(),
                ready.first_prompt(),
                agent_role,
            )?
            .render(|text| ready.with_instructions(text.into()).into_owned());
        let repo = host_launch_inputs::project_repo(
            coordinator._services.as_ref(),
            &admitted.work.project_id,
            &agent,
            write,
        )?;
        let dispatch_pack = if host_launch_inputs::is_dispatcher(&agent) {
            Some(host_launch_inputs::prepare_dispatch_pack(
                coordinator._store.filesystem(),
                &coordinator._data_dir,
                &admitted.work.project_id,
                &admitted.work.agent_id,
            )?)
        } else {
            None
        };
        let pins = host_launch_inputs::produce(
            &agent,
            review_workspace,
            repo.as_deref(),
            dispatch_pack.as_ref().map(|folder| folder.dir.as_path()),
            &instructions,
            &admitted.work.run_id,
            write,
        )?;
        let mode = host_launch_inputs::mode(&admitted.work.runtime_id)?;
        let reconciled = coordinator
            ._lifecycle_clocks
            .reconcile_clock(&ready.clock)?;
        if reconciled.status != ClockReconcileStatus::WithinDeadline
            || reconciled.request_id != ready.clock.request_id
            || reconciled.scope != ready.clock.scope
            || reconciled.remaining_ms == 0
            || reconciled.remaining_ms > ready.clock.remaining_ms
            || !matches!(reconciled.clock_evidence, wefton_contracts::platform_records::ClockEvidence::VerifiedWithBaseline { ref boot_identity, .. } if boot_identity == &ready.clock.boot_identity)
        {
            return Err(turn_context_error(
                ErrorCode::Unsupported,
                "runtime_launch_deadline_unavailable",
            ));
        }
        let access = ready.launch_access(request.write);
        let expires_at = coordinator
            ._clock
            .deadline_after(Duration::from_millis(reconciled.remaining_ms))
            .ok_or_else(|| {
                turn_context_error(
                    ErrorCode::Unsupported,
                    "runtime_launch_deadline_unavailable",
                )
            })?;
        let (session_id, compact) = if admitted.work.runtime_id == "meta.muse" {
            let sid = admitted
                .runtime_session_id
                .as_deref()
                .filter(|id| wefton_contracts::meta_muse_session::is_valid_session_uuid(id))
                .map(str::to_owned)
                .unwrap_or_else(wefton_contracts::meta_muse_session::new_session_uuid);
            let compact = admitted.runtime_session_id.is_some()
                && ready.context_decision.policy == ContextPolicy::Compact;
            (Some(sid), compact)
        } else {
            (None, false)
        };
        let open = RuntimeOpenRequest {
            account_login_ref: admitted.account_login_ref.clone(),
            retained_backend: None,
            prepared_windows_muse: None,
            scope: wefton_execution_ports::transport::LaunchScope {
                project_id: admitted.work.project_id.clone(),
                agent_id: admitted.work.agent_id.clone(),
                session_id: admitted.work.session_id.clone(),
                mode: access.clone(),
            },
            runtime_id: admitted.work.runtime_id.clone(),
            mode: mode.clone(),
            plugin_version: version.clone(),
            model: wire_model.clone(),
            effort: request.effort.clone(),
            session_id,
            compact,
            write_access: access.clone(),
            cwd: pins.cwd.clone(),
            deadline: wefton_contracts::turn_contract::TurnDeadline {
                expires_at,
                cleanup_budget: Duration::from_secs(5),
            },
            cancellation_ref: pins.cancellation_ref,
        };
        let continuity = host_launch::ContinuityInputs {
            transport: mode,
            plugin_version: Some(version),
            plugin_digest: (!digest.is_empty()).then_some(digest),
            model: wire_model.as_ref().map(|id| id.as_str().to_owned()),
            effort: request.effort.clone(),
            write_access: access,
            cwd: pins.cwd,
            instructions_digest: pins.instructions_digest,
            updated_at: updated_at(coordinator._clock.now())?,
        };
        let transport = transport_map::select(&coordinator._transports, &admitted.work.runtime_id)?;
        let limits = coordinator
            ._services
            .effective_project_limits(&admitted.work.project_id)?;
        let task_mod = l1_staging::resolve_task_mod(
            &coordinator._store,
            coordinator._mod_store.as_ref(),
            &coordinator._data_dir,
            &admitted.work.project_id,
            &admitted.work.task_ids,
        )?;
        let prepared_l1 = l1_staging::prepare_and_stage(
            coordinator,
            &agent,
            &limits,
            &open.scope,
            &admitted.work.runtime_id,
            &instructions,
            task_mod.as_ref(),
        )?;
        Ok((open, continuity, project_store, transport, prepared_l1))
    };
    let (mut open, continuity, project_store, transport, prepared_l1) =
        prepare().map_err(|error| {
            host_launch::settle_not_sent(&admitted.work, &admitted.admission, &mut refund, error)
        })?;
    if let Some(planner) = coordinator._retained_planner.as_ref() {
        planner
            .check_login(&admitted.work.runtime_id, open.account_login_ref.as_deref())
            .map_err(|error| {
                host_launch::settle_not_sent(
                    &admitted.work,
                    &admitted.admission,
                    &mut refund,
                    error,
                )
            })?;
    }
    let mut attached = host_retained::attach(
        coordinator,
        request,
        ready,
        fence,
        &mut open,
        resource,
        claim,
    )
    .map_err(|error| {
        host_launch::settle_not_sent(&admitted.work, &admitted.admission, &mut refund, error)
    })?;
    let barrier = coordinator
        ._data_dir
        .join("locks")
        .join("audit-obligations.lock");
    let elapsed = coordinator._clock.elapsed_origin();
    let mut budget = AuditRelayBudget {
        max_clear_attempts: 3,
        max_rows: 64,
        max_steps: 512,
        max_elapsed: Duration::from_secs(10),
        rows_used: 0,
        steps_used: 0,
        cleared: 0,
        last_elapsed: Duration::ZERO,
    };
    let shortened_skill_lines = std::cell::Cell::new(None);
    let launched = host_launch::launch(
        &host_launch::LaunchInputs {
            runtime_labels: &ready.runtime_labels,
            transport,
            plugins: coordinator._services.as_ref(),
            request: &open,
            work: &admitted.work,
            admitted: &admitted.admission,
            runtime_session_id: admitted.runtime_session_id.as_deref(),
            review_resume: ready.repair_resume
                || (ready.review.is_some() && admitted.runtime_session_id.is_some()),
            expected_continuity: ready.snapshot.as_ref(),
            record_context: Some(&|runtime_id| {
                let mut context = super::host_context::before_turn(
                    coordinator,
                    ready,
                    transport,
                    &open,
                    runtime_id,
                    &|| fence.check(),
                )?;
                if context.shortened {
                    fence.check()?;
                    let (lines, ids) = skills.after_shortening(coordinator, ready)?;
                    shortened_skill_lines.set(Some(lines));
                    context.shortened_skill_ids = Some(ids);
                }
                Ok(context)
            }),
            skill_ids: Some(&skills.ids),
            context_message: ready.context_message.as_deref(),
            continuity: &continuity,
            lock_store: coordinator._store.store(),
            project_store,
            obligations: &ready.obligations,
            binding: &|runtime| {
                runtime_binding::prepare(
                    project_store,
                    &admitted.work.project_id,
                    &admitted.work.session_id,
                    runtime,
                )
            },
            forget_resume: &|version| {
                host_admission::discard_continuity(
                    coordinator,
                    &admitted.work.project_id,
                    &admitted.work.agent_id,
                    version,
                )
            },
            gate: &|| fence.check(),
        },
        &mut refund,
        &mut || {
            relay_audit_obligations(
                coordinator._store.as_ref(),
                &barrier,
                Some(&admitted.work.project_id),
                &coordinator._held,
                &mut budget,
                elapsed.as_ref(),
            )
        },
    );
    if launched.is_ok()
        && let Some(lines) = shortened_skill_lines.into_inner()
    {
        skills.lines = lines;
    }
    match (launched, &mut attached) {
        // Opened or not: nothing was admitted, so nothing may keep running.
        (Err(mut error), Some(attached)) => {
            let code = host_retained::abandon(attached);
            error
                .details
                .insert("retained_cleanup".into(), JsonValue::String(code.into()));
            Err(error)
        }
        (Ok(runtime_session), attached) => Ok(Launched {
            runtime_session,
            prepared_l1,
            tree: attached
                .as_mut()
                .and_then(host_retained::Attached::take_tree),
            lifecycle_guard: attached
                .as_mut()
                .and_then(host_retained::Attached::take_lifecycle),
        }),
        (Err(error), None) => Err(error),
    }
}
