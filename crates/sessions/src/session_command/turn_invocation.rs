use wefton_contracts::platform_policy_records::OperationClock;
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_feature_ports::intake::EffectEvidence;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};

pub(super) struct TurnInvocation {
    pub(super) session: String,
    pub(super) turn: String,
    pub(super) message: String,
    pub(super) prompt_members: Vec<String>,
    pub(super) work: WorkIdentity,
    pub(super) launch_mode: wefton_execution_ports::transport::RuntimeWriteAccess,
    pub(super) attempt: u32,
    pub(super) operation_clock: OperationClock,
    pub(super) cancel_revision: u64,
    pub(super) guard: Box<dyn crate::turn_dispatch::SendClaimGuard>,
}

pub(super) trait BudgetGate {
    fn admit(
        &self,
        invocation: &TurnInvocation,
        admitted: &crate::turn_admission::AdmittedTurn,
        token: &wefton_feature_ports::usage::AdmissionToken,
        lock: &wefton_state_ports::store::project_lock::ProjectLock,
    ) -> Result<(), WeftonError>;
    fn audited_claim(
        &self,
        invocation: &TurnInvocation,
        admitted: &crate::turn_admission::AdmittedTurn,
    ) -> Result<(), WeftonError>;
}

#[cfg(test)]
pub(super) struct UnavailableBudget;
#[cfg(test)]
impl BudgetGate for UnavailableBudget {
    fn admit(
        &self,
        _: &TurnInvocation,
        _: &crate::turn_admission::AdmittedTurn,
        _: &wefton_feature_ports::usage::AdmissionToken,
        _: &wefton_state_ports::store::project_lock::ProjectLock,
    ) -> Result<(), WeftonError> {
        Err(refusal("budget_owner_unavailable"))
    }
    fn audited_claim(
        &self,
        _: &TurnInvocation,
        _: &crate::turn_admission::AdmittedTurn,
    ) -> Result<(), WeftonError> {
        Err(refusal("budget_owner_unavailable"))
    }
}

pub(super) struct UsageBudgetGate<'a> {
    owner: &'a dyn wefton_feature_ports::usage::UsageService,
    key: &'a crate::turn_admission::TurnAdmissionKey,
    admitted: std::cell::RefCell<Option<String>>,
    operation: Option<(&'a dyn wefton_execution_ports::clock::ClockPort, u64)>,
}
impl<'a> UsageBudgetGate<'a> {
    pub(super) fn new(
        owner: &'a dyn wefton_feature_ports::usage::UsageService,
        key: &'a crate::turn_admission::TurnAdmissionKey,
    ) -> Self {
        Self {
            owner,
            key,
            admitted: std::cell::RefCell::new(None),
            operation: None,
        }
    }
    pub(super) fn with_operation(
        owner: &'a dyn wefton_feature_ports::usage::UsageService,
        key: &'a crate::turn_admission::TurnAdmissionKey,
        clock: &'a dyn wefton_execution_ports::clock::ClockPort,
        operation_budget_ms: u64,
    ) -> Self {
        let mut gate = Self::new(owner, key);
        gate.operation = Some((clock, operation_budget_ms));
        gate
    }
}
impl BudgetGate for UsageBudgetGate<'_> {
    fn admit(
        &self,
        invocation: &TurnInvocation,
        admitted: &crate::turn_admission::AdmittedTurn,
        token: &wefton_feature_ports::usage::AdmissionToken,
        lock: &wefton_state_ports::store::project_lock::ProjectLock,
    ) -> Result<(), WeftonError> {
        self.admitted.replace(None);
        if let Some((clock, operation_budget_ms)) = self.operation {
            let original = &invocation.operation_clock;
            let current = clock.reconcile_clock(original)?;
            if operation_budget_ms == 0 || original.remaining_ms > operation_budget_ms
                || current.remaining_ms == 0 || current.remaining_ms > original.remaining_ms
                || current.scope != original.scope || current.request_id != original.request_id
                || current.status != wefton_contracts::platform_policy_records::ClockReconcileStatus::WithinDeadline
                || !matches!(current.clock_evidence, wefton_contracts::platform_records::ClockEvidence::Verified | wefton_contracts::platform_records::ClockEvidence::VerifiedWithBaseline { .. })
            { return Err(refusal("turn_operation_clock_unavailable")); }
        }
        let request = admitted.reservation();
        if admitted.reservation_id().is_empty()
            || !admitted.matches_policy(self.key)
            || invocation.attempt != request.attempt
            || invocation.message != request.message_id
            || invocation.work.project_id != request.project_id
            || invocation.work.agent_id != request.agent_id
            || invocation.work.runtime_id != request.runtime_plugin_id
        {
            return Err(refusal("turn_budget_identity_mismatch"));
        }
        match self.owner.admit_turn(
            request,
            &self.key.actor,
            admitted.pool(),
            self.key.ignore_quota,
            token,
            lock,
        )? {
            wefton_feature_ports::usage::PreTurnAdmission::QuotaHeld(hold) => Err(
                super::host_runtime_holds::ledger_refusal(refusal("turn_quota_held"), &hold),
            ),
            wefton_feature_ports::usage::PreTurnAdmission::Budget(value)
                if value.ok
                    && value.scope.is_none()
                    && value.reservation_id.as_deref() == Some(admitted.reservation_id()) =>
            {
                self.admitted
                    .replace(Some(admitted.reservation_id().into()));
                Ok(())
            }
            wefton_feature_ports::usage::PreTurnAdmission::Budget(value) if !value.ok => {
                Err(refusal("turn_budget_refused"))
            }
            _ => Err(refusal("turn_reservation_changed")),
        }
    }
    fn audited_claim(
        &self,
        _: &TurnInvocation,
        admitted: &crate::turn_admission::AdmittedTurn,
    ) -> Result<(), WeftonError> {
        if self.admitted.replace(None).as_deref() == Some(admitted.reservation_id()) {
            Ok(())
        } else {
            Err(refusal("turn_admission_unavailable"))
        }
    }
}

pub(super) struct IssuedTurn<'a> {
    pub(super) launch_scope: wefton_execution_ports::transport::LaunchScope,
    pub(super) evidence: EffectEvidence,
    pub(super) guard: Box<dyn crate::turn_dispatch::SendClaimGuard>,
    pub(super) authority: Option<super::run_authority::SessionRunAuthority<'a>>,
}
fn refusal(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "Turn effect issuance is unavailable".into(),
        details: [("reason".into(), JsonValue::String(reason.into()))]
            .into_iter()
            .collect(),
    }
}

pub(super) fn issue_turn_effect<'a>(
    state: &'a dyn wefton_state_ports::store::StatePorts,
    invocation: TurnInvocation,
    actor: &str,
    key: &crate::turn_admission::TurnAdmissionKey,
    admitted: Option<&crate::turn_admission::AdmittedTurn>,
    clock: &'a dyn wefton_execution_ports::clock::ClockPort,
    budget: &dyn BudgetGate,
) -> Result<IssuedTurn<'a>, WeftonError> {
    let store = state.project_store(&key.project_id)?;
    let effects = super::run_authority::SessionRunAuthority::for_state(state, clock);
    let mut issued = issue_turn_effect_using(
        store,
        invocation,
        actor,
        key,
        admitted,
        &effects,
        budget,
        state.store(),
    )?;
    effects.authenticate_work(&issued.evidence, actor)?;
    issued.authority = Some(effects);
    Ok(issued)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn issue_turn_effect_using<'a>(
    store: &dyn wefton_state_ports::store::StorePort,
    invocation: TurnInvocation,
    actor: &str,
    key: &crate::turn_admission::TurnAdmissionKey,
    admitted: Option<&crate::turn_admission::AdmittedTurn>,
    effects: &dyn wefton_feature_ports::intake::EffectAuthorization,
    budget: &dyn BudgetGate,
    lock_store: &dyn wefton_state_ports::store::StorePort,
) -> Result<IssuedTurn<'a>, WeftonError> {
    let scope = turn_effect_scope(
        &key.project_id,
        &key.agent_id,
        &key.runtime_plugin_id,
        &invocation.work.run_id,
    );
    if actor.is_empty() || actor != key.actor {
        return Err(refusal("turn_actor_mismatch"));
    }
    let admitted = admitted.ok_or_else(|| refusal("turn_admission_unavailable"))?;
    verify_run_context(store, &invocation, key)?;
    let operation = wefton_policy_rules::rbac::SESSION_RUN_ACTION;
    let evidence = effects.authorize_effect(actor, operation, &scope)?;
    if evidence.principal != actor
        || evidence.operation != operation
        || evidence.scope != scope
        || evidence.decision_id.is_empty()
        || evidence.authorization_revision == 0
    {
        return Err(refusal("turn_authorization_evidence_invalid"));
    }
    let mut invocation = Some(invocation);
    let mut issued = None;
    effects.with_effect(&evidence, actor, operation, &scope, &mut || {
        let invocation = invocation
            .take()
            .ok_or_else(|| refusal("turn_authorization_evidence_invalid"))?;
        let lock = crate::continuity::acquire_project_lock(lock_store, Some(&key.project_id))?;
        verify_run_context(store, &invocation, key)?;
        issued = Some(prepare_turn(
            store,
            invocation,
            actor,
            key,
            admitted,
            budget,
            &lock,
            evidence.clone(),
        )?);
        lock.release()
    })?;
    issued.ok_or_else(|| refusal("turn_authorization_evidence_invalid"))
}

fn verify_run_context(
    store: &dyn wefton_state_ports::store::StorePort,
    invocation: &TurnInvocation,
    key: &crate::turn_admission::TurnAdmissionKey,
) -> Result<(), WeftonError> {
    let owner = super::run_context::load_project(store, &key.project_id, &invocation.session)?;
    if owner.actor != key.actor
        || owner.agent_id != key.agent_id
        || owner.runtime_plugin_id != key.runtime_plugin_id
    {
        return Err(WeftonError {
            code: ErrorCode::IntegrityFailure,
            message: "Turn context is unavailable".into(),
            details: [(
                "reason".into(),
                JsonValue::String("turn_context_actor_unavailable".into()),
            )]
            .into_iter()
            .collect(),
        });
    }
    Ok(())
}

fn turn_effect_scope(
    project: &str,
    agent: &str,
    runtime: &str,
    run: &str,
) -> wefton_feature_ports::intake::EffectScope {
    wefton_feature_ports::intake::EffectScope {
        project_id: Some(project.into()),
        task_id: None,
        workspace_root: None,
        workspace_identity: None,
        resource: Some(agent.into()),
        runtime_id: Some(runtime.into()),
        plugin_id: None,
        run_id: Some(run.into()),
    }
}

pub(super) fn issue_host_turn(
    coordinator: &super::SessionCoordinator,
    invocation: TurnInvocation,
    key: &crate::turn_admission::TurnAdmissionKey,
    admitted: &crate::turn_admission::AdmittedTurn,
    evidence: &EffectEvidence,
    budget: &dyn BudgetGate,
) -> Result<IssuedTurn<'static>, WeftonError> {
    use wefton_feature_ports::intake::EffectAuthorization;
    use wefton_state_ports::store::project_lock::ProjectLock;

    let operation = wefton_policy_rules::rbac::SESSION_RUN_ACTION;
    let scope = turn_effect_scope(
        &key.project_id,
        &key.agent_id,
        &key.runtime_plugin_id,
        &invocation.work.run_id,
    );
    if evidence.scope != scope || evidence.principal != key.actor || evidence.operation != operation
    {
        return Err(refusal("turn_authorization_evidence_invalid"));
    }
    // The authorization check runs under the effect lock; the project
    // lock and the turn preparation run outside it. Preparing a turn
    // (store reads plus usage admission writes) is slow next to the
    // check, and holding the machine-wide effect lock across it
    // serializes concurrent starts until waiters time out. The re-check
    // refuses a turn whose authorization was suspended, revoked, or
    // lease-moved while it prepared; the outer flow refunds the
    // reservation like any other issuance failure.
    coordinator
        ._services
        .with_effect(evidence, &key.actor, operation, &scope, &mut || Ok(()))?;
    let store = coordinator._store.project_store(&key.project_id)?;
    let lock = ProjectLock::acquire(coordinator._store.store(), &key.project_id)?;
    let result = verify_run_context(store, &invocation, key).and_then(|()| {
        prepare_turn(
            store,
            invocation,
            &key.actor,
            key,
            admitted,
            budget,
            &lock,
            evidence.clone(),
        )
    });
    let release = lock.release();
    let issued = result?;
    release?;
    coordinator
        ._services
        .with_effect(evidence, &key.actor, operation, &scope, &mut || Ok(()))?;
    Ok(issued)
}

/// Admission of a turn that has no session (see `outside_turn`): the same
/// admission a session turn asks, for the work the caller built.
pub(crate) fn admit_without_session(
    admission: &crate::turn_admission::UsageTurnAdmission,
    key: &crate::turn_admission::TurnAdmissionKey,
    pool: &wefton_contracts::model_ids::SeatPool,
    work: &wefton_contracts::platform_tree_records::WorkIdentity,
    lock: &wefton_state_ports::store::project_lock::ProjectLock,
) -> Result<crate::turn_admission::TurnAdmissionOutcome, WeftonError> {
    let token =
        wefton_feature_ports::usage::__mint_from_session_grant(&key.project_id, &key.actor, work);
    let message = work
        .request_message_ids
        .first()
        .ok_or_else(|| refusal("turn_budget_identity_mismatch"))?;
    admission.admit_message(message, key, pool, &token, lock)
}

#[allow(clippy::too_many_arguments)]
fn prepare_turn(
    store: &dyn wefton_state_ports::store::StorePort,
    invocation: TurnInvocation,
    actor: &str,
    key: &crate::turn_admission::TurnAdmissionKey,
    admitted: &crate::turn_admission::AdmittedTurn,
    budget: &dyn BudgetGate,
    lock: &wefton_state_ports::store::project_lock::ProjectLock,
    evidence: EffectEvidence,
) -> Result<IssuedTurn<'static>, WeftonError> {
    super::turn_context::issuance::validate(store, &invocation, key, Some(admitted))?;
    let token = wefton_feature_ports::usage::__mint_from_session_grant(
        &key.project_id,
        actor,
        &invocation.work,
    );
    budget.admit(&invocation, admitted, &token, lock)?;
    budget.audited_claim(&invocation, admitted)?;
    if let Err(mut error) =
        super::turn_context::issuance::validate(store, &invocation, key, Some(admitted))
    {
        error
            .details
            .insert("send_state".into(), JsonValue::String("not_sent".into()));
        return Err(error);
    }
    let launch_scope = wefton_execution_ports::transport::LaunchScope {
        project_id: invocation.work.project_id.clone(),
        agent_id: invocation.work.agent_id.clone(),
        session_id: invocation.session.clone(),
        mode: invocation.launch_mode.clone(),
    };
    Ok(IssuedTurn {
        launch_scope,
        evidence,
        authority: None,
        guard: invocation.guard,
    })
}
