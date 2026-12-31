use super::*;

pub(in crate::session_command) struct HostAdmissionInput<'a> {
    pub(in crate::session_command) lock_store: &'a dyn StorePort,
    pub(in crate::session_command) project_store: &'a dyn StorePort,
    pub(in crate::session_command) project: &'a str,
    pub(in crate::session_command) agent: &'a str,
    pub(in crate::session_command) runtime: &'a str,
    pub(in crate::session_command) run: &'a str,
    pub(in crate::session_command) session: &'a str,
    pub(in crate::session_command) turn: &'a str,
    pub(in crate::session_command) message: &'a str,
    pub(in crate::session_command) task_ids: &'a [String],
    pub(in crate::session_command) actor: &'a str,
    pub(in crate::session_command) model: Option<String>,
    pub(in crate::session_command) pool: wefton_contracts::model_ids::SeatPool,
    pub(in crate::session_command) ignore_quota: bool,
    pub(in crate::session_command) cancel_revision: u64,
    pub(in crate::session_command) continuity: Option<&'a crate::continuity::RuntimeSessionRecord>,
    pub(in crate::session_command) clock: OperationClock,
    pub(in crate::session_command) stop_owner:
        &'a dyn wefton_feature_ports::lifecycle::LifecycleService,
    pub(in crate::session_command) admission: &'a dyn bootstrap::HostAdmission,
    pub(in crate::session_command) reserved: &'a dyn Fn(&crate::turn_admission::AdmittedTurn),
    pub(in crate::session_command) effects:
        &'a dyn wefton_feature_ports::intake::EffectAuthorization,
    pub(in crate::session_command) evidence: &'a wefton_feature_ports::intake::EffectEvidence,
    pub(in crate::session_command) scope: &'a wefton_feature_ports::intake::EffectScope,
    pub(in crate::session_command) obligations: &'a [wefton_state_ports::store::AuditObligation],
    pub(in crate::session_command) capability_probe: &'a dyn Fn(
        &str,
    ) -> Result<
        Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>,
        WeftonError,
    >,
}

impl HostAdmissionInput<'_> {
    pub(in crate::session_command) fn usage_turn(
        &self,
    ) -> wefton_contracts::usage_records::UsageTurn {
        wefton_contracts::usage_records::UsageTurn {
            agent_id: self.agent.into(),
            turn_id: self.turn.into(),
        }
    }
}

pub(in crate::session_command) struct HostAdmitted {
    context: TurnContextRecord,
    pub(in crate::session_command) runtime_session_id: Option<String>,
    pub(in crate::session_command) work: WorkIdentity,
    pub(in crate::session_command) admission: crate::turn_admission::AdmittedTurn,
    /// The capability inputs the admission decided on, as committed with
    /// the turn. `None` when the turn already existed before this call.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(in crate::session_command) admission_evidence: Option<bootstrap::AdmissionEvidence>,
    /// Login reference of the failover account pinned for this turn, resolved
    /// from the authoritative selection row at admission time. `None` on the
    /// legacy single-login path. The reference (never the credential) travels
    /// to dispatch so the turn runs with the selected account's own login.
    pub(in crate::session_command) account_login_ref: Option<String>,
}

/// Resolve the selected account's existing login for this turn, if failover
/// pinned one. Reads the authoritative selection row (written by the failover
/// loop before this call) and the account's current login reference, so a
/// move-over never runs on a stale login. Fails closed when the pinned
/// account is gone or the pool cannot be read.
fn failover_login_ref(
    store: &dyn StorePort,
    turn: &str,
    runtime: &str,
) -> Result<Option<String>, WeftonError> {
    let Some(selection) = crate::runtime_account_failover::get_selection(store, turn)? else {
        return Ok(None);
    };
    if selection.vendor != runtime {
        return Ok(None);
    }
    let accounts = wefton_usage::vendor_accounts::ordered(store, &selection.vendor)?;
    match accounts
        .into_iter()
        .find(|account| account.label == selection.account_label)
    {
        Some(account) => Ok(Some(account.login_ref)),
        None => Err(err(ErrorCode::IntegrityFailure, "account_login")),
    }
}

impl HostAdmitted {
    pub(in crate::session_command) fn prompt(
        &self,
        state: &dyn wefton_state_ports::store::StatePorts,
        first_prompt: bool,
        role: Option<&str>,
    ) -> Result<super::prompt::TurnPrompt, WeftonError> {
        let store = state.project_store(&self.context.project_id)?;
        super::prompt::assemble_for_turn(
            store,
            &self.context,
            &self.work.task_ids,
            first_prompt,
            role,
        )
    }

    pub(in crate::session_command) fn invocation(
        &self,
        state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
        launch_mode: wefton_execution_ports::transport::RuntimeWriteAccess,
    ) -> Result<crate::session_command::turn_invocation::TurnInvocation, WeftonError> {
        let reservation = self.admission.reservation();
        if reservation.project_id != self.context.project_id
            || reservation.agent_id != self.context.agent_id
            || reservation.runtime_plugin_id != self.context.runtime
            || reservation.message_id != self.context.message_id
            || reservation.attempt != self.context.attempt
            || self.admission.reservation_id().is_empty()
        {
            return Err(err(ErrorCode::IntegrityFailure, "attempt"));
        }
        super::invocation::from_host(self.context.clone(), self.work.clone(), launch_mode, state)
    }
}

pub(in crate::session_command) fn admit_host(
    host: HostAdmissionInput<'_>,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<HostAdmitted, WeftonError> {
    let prompt = vec![host.message.to_owned()];
    let context_ref = crate::session_command::run_context::key(host.session)?;
    let seed = crate::session_command::work_origin::WorkSeed {
        scope: &host.clock.scope,
        project: host.project,
        agent: host.agent,
        runtime: host.runtime,
        run: host.run,
        session: host.session,
        turn: host.turn,
        message: host.message,
        context_ref: &context_ref,
        mode: if host.clock.scope.os == "windows" && host.runtime == "meta.muse" {
            "one-shot"
        } else {
            "foreground"
        },
        task_ids: host.task_ids,
    };
    let run_context = crate::session_command::run_context::RunContext {
        project_id: host.project.into(),
        agent_id: host.agent.into(),
        runtime_plugin_id: host.runtime.into(),
        actor: host.actor.into(),
        model: host.model.clone(),
        ignore_quota: host.ignore_quota,
    };
    let permit = bootstrap::BootstrapPermit {
        continuity: host.continuity,
        run_context: &run_context,
        obligations: host.obligations,
        stop_owner: host.stop_owner,
        fresh_work: Some(bootstrap::FreshWork { seed: &seed }),
    };
    let input = CreationInput {
        project_id: Some(host.project.into()),
        session_id: Some(host.session.into()),
        turn_id: Some(host.turn.into()),
        agent_id: Some(host.agent.into()),
        runtime: Some(host.runtime.into()),
        message_id: Some(host.message.into()),
        work: None,
        pinned_model: Some(host.model),
        ignore_quota: Some(host.ignore_quota),
        operation_clock: None,
        cancel_revision: Some(host.cancel_revision),
        prompt_message_ids: Some(prompt.clone()),
    };
    let admitted = bootstrap::create_and_admit(
        host.lock_store,
        host.project_store,
        input,
        &permit,
        true,
        bootstrap::AdmissionInputs {
            request: bootstrap::AdmissionRequest {
                session: host.session,
                turn: host.turn,
                message: host.message,
                prompt: &prompt,
            },
            actor: host.actor,
            pool: &host.pool,
            clock: host.clock.clone(),
            admission: host.admission,
            reserved: host.reserved,
            effects: host.effects,
            evidence: host.evidence,
            scope: host.scope,
            capability: host.capability_probe,
            run: host.run,
            task: match host.task_ids {
                [task] => Some(task.as_str()),
                _ => None,
            },
        },
        relay,
    )?;
    Ok(HostAdmitted {
        context: admitted.context,
        runtime_session_id: host
            .continuity
            .map(|record| record.runtime_session_id.clone()),
        work: admitted.work,
        admission: admitted.admission,
        admission_evidence: admitted.evidence,
        account_login_ref: failover_login_ref(host.lock_store, host.turn, host.runtime)?,
    })
}
