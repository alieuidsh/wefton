use super::*;
use wefton_state_ports::store::{AuditObligation, AuditedChange};

mod admission;
#[cfg(test)]
mod authorization_recheck_tests;
#[cfg(test)]
mod creation_admission_tests;
#[cfg(test)]
mod race_evidence_tests;
use admission::decide_capability;
use admission::evidence_changes;
pub(super) use admission::{AdmissionEvidence, HostAdmission};

pub(super) struct FreshWork<'a> {
    pub(super) seed: &'a crate::session_command::work_origin::WorkSeed<'a>,
}

pub(super) struct BootstrapPermit<'a> {
    pub(super) continuity: Option<&'a crate::continuity::RuntimeSessionRecord>,
    pub(super) run_context: &'a crate::session_command::run_context::RunContext,
    pub(super) obligations: &'a [AuditObligation],
    pub(super) stop_owner: &'a dyn wefton_feature_ports::lifecycle::LifecycleService,
    pub(super) fresh_work: Option<FreshWork<'a>>,
}

pub(super) fn create_first(
    lock_store: &dyn StorePort,
    project_store: &dyn StorePort,
    input: CreationInput,
    permit: &BootstrapPermit<'_>,
    allow_create: bool,
    originate: &mut dyn FnMut() -> Result<OperationClock, WeftonError>,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<TurnContextRecord, WeftonError> {
    create_first_inner(
        lock_store,
        project_store,
        input,
        permit,
        allow_create,
        false,
        originate,
        relay,
        &mut |_| Ok(Vec::new()),
        &mut |_, _, _| Ok(()),
    )
}

pub(super) struct AdmissionRequest<'a> {
    pub(super) session: &'a str,
    pub(super) turn: &'a str,
    pub(super) message: &'a str,
    pub(super) prompt: &'a [String],
}

pub(super) struct AdmissionInputs<'a> {
    pub(super) request: AdmissionRequest<'a>,
    pub(super) pool: &'a wefton_contracts::model_ids::SeatPool,
    pub(super) actor: &'a str,
    pub(super) clock: OperationClock,
    pub(super) admission: &'a dyn HostAdmission,
    pub(super) reserved: &'a dyn Fn(&crate::turn_admission::AdmittedTurn),
    pub(super) effects: &'a dyn wefton_feature_ports::intake::EffectAuthorization,
    pub(super) evidence: &'a wefton_feature_ports::intake::EffectEvidence,
    pub(super) scope: &'a wefton_feature_ports::intake::EffectScope,
    /// The admission's capability source, read once by the decision.
    pub(super) capability: &'a dyn Fn(
        &str,
    ) -> Result<
        Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>,
        WeftonError,
    >,
    pub(super) run: &'a str,
    /// The task this turn works on, when one is recorded at turn start.
    pub(super) task: Option<&'a str>,
}

pub(super) struct AdmittedCarrier {
    pub(super) context: TurnContextRecord,
    pub(super) work: WorkIdentity,
    pub(super) admission: crate::turn_admission::AdmittedTurn,
    /// The capability inputs this call decided on and committed with the
    /// turn. `None` when the turn already existed: its evidence is the row
    /// its first admission wrote, and it is not decided again.
    pub(super) evidence: Option<AdmissionEvidence>,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn create_and_admit(
    lock_store: &dyn StorePort,
    project_store: &dyn StorePort,
    input: CreationInput,
    permit: &BootstrapPermit<'_>,
    allow_create: bool,
    host: AdmissionInputs<'_>,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<AdmittedCarrier, WeftonError> {
    let action = wefton_policy_rules::rbac::SESSION_RUN_ACTION;
    if host.actor.is_empty()
        || host.actor != permit.run_context.actor
        || host.evidence.principal != host.actor
        || host.evidence.operation != action
        || host.evidence.scope != *host.scope
        || host.evidence.decision_id.is_empty()
        || host.evidence.authorization_revision == 0
        || host.scope.project_id.as_deref() != Some(&permit.run_context.project_id)
        || host.scope.resource.as_deref() != Some(&permit.run_context.agent_id)
        || host.scope.runtime_id.as_deref() != Some(&permit.run_context.runtime_plugin_id)
    {
        return Err(err(ErrorCode::IntegrityFailure, "actor"));
    }
    let mut result = None;
    let mut finished = None;
    let mut pending_input = Some(input);
    // The authorization check runs under the effect lock; the session
    // creation (project lock, store reads and writes, usage admission)
    // runs outside it. Holding the machine-wide effect lock across the
    // creation serializes concurrent starts until waiters time out. The
    // re-check refuses an admission whose authorization was suspended,
    // revoked, or lease-moved while it prepared; the outer flow refunds
    // the reservation like any other admission failure.
    host.effects.with_effect(
        host.evidence,
        host.actor,
        action,
        host.scope,
        &mut || Ok(()),
    )?;
    let mut prepare = || -> Result<(), WeftonError> {
        // The one capability read of this admission. The decision is
        // derived from it here and committed with the turn below.
        let runtime = permit.run_context.runtime_plugin_id.as_str();
        let decided = decide_capability(runtime, (host.capability)(runtime));
        let mut recorded = false;
        let context = create_first_inner(
            lock_store,
            project_store,
            pending_input
                .take()
                .ok_or_else(|| conflict("turn_admission_reentered"))?,
            permit,
            allow_create,
            true,
            &mut || Ok(host.clock.clone()),
            relay,
            &mut |candidate| {
                let changes =
                    evidence_changes(project_store, candidate, host.run, host.task, &decided)?;
                recorded = true;
                Ok(changes)
            },
            &mut |context, work, lock| {
                if host.request.message != context.message_id
                    || host.request.turn != context.turn_id
                    || host.request.session != context.session_id
                    || host.request.prompt != context.prompt_message_ids
                    || host.clock != context.operation_clock
                {
                    return Err(conflict("turn_invocation_stale"));
                }
                let epoch = crate::sessions::recovery_identity::current_epoch(project_store, work)?;
                if epoch != work.owner_epoch || host.clock.owner_epoch != epoch {
                    return Err(conflict("recovery_scope_epoch_changed"));
                }
                if permit.stop_owner.stop_intent_revision(&work.scope)? != work.stop_intent_revision
                {
                    return Err(conflict("stop_intent_revision_changed"));
                }
                let key = crate::turn_admission::TurnAdmissionKey {
                    project_id: context.project_id.clone(),
                    runtime_plugin_id: context.runtime.clone(),
                    agent_id: context.agent_id.clone(),
                    actor: host.actor.into(),
                    model: context.pinned_model.clone(),
                    attempt: context.attempt,
                    ignore_quota: context.ignore_quota,
                };
                let token = wefton_feature_ports::usage::__mint_from_session_grant(
                    &context.project_id,
                    host.actor,
                    work,
                );
                let admitted = match host.admission.admit_message(
                    host.request.message,
                    &key,
                    host.pool,
                    &token,
                    lock,
                )? {
                    crate::turn_admission::TurnAdmissionOutcome::Admitted(value) => value,
                    crate::turn_admission::TurnAdmissionOutcome::QuotaHeld(hold) => {
                        return Err(crate::session_command::host_runtime_holds::ledger_refusal(
                            conflict("turn_quota_held"),
                            &hold,
                        ));
                    }
                    crate::turn_admission::TurnAdmissionOutcome::BudgetRefused(budget) => {
                        let mut err = conflict("turn_budget_refused");
                        err.message =
                            "Turn budget limit reached; turn held / 已達回合預算上限；回合已暫停"
                                .into();
                        err.details
                            .insert("used".into(), V::Number(JsonNumber::Unsigned(budget.used)));
                        if let Some(max) = budget.max {
                            err.details
                                .insert("limit".into(), V::Number(JsonNumber::Unsigned(max)));
                        }
                        if let Some(retry_ms) = budget
                            .window_ends
                            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
                        {
                            err.details.insert(
                                "retry_at_ms".into(),
                                V::Number(JsonNumber::Unsigned(retry_ms)),
                            );
                        }
                        return Err(err);
                    }
                };
                (host.reserved)(&admitted);
                result = Some((work.clone(), admitted));
                Ok(())
            },
        )?;
        let (work, admission) = result
            .take()
            .ok_or_else(|| err(ErrorCode::IntegrityFailure, "admission"))?;
        finished = Some(AdmittedCarrier {
            context,
            work,
            admission,
            evidence: recorded.then_some(decided),
        });
        Ok(())
    };
    prepare()?;
    host.effects.with_effect(
        host.evidence,
        host.actor,
        action,
        host.scope,
        &mut || Ok(()),
    )?;
    finished.ok_or_else(|| err(ErrorCode::IntegrityFailure, "admission"))
}

fn continuity_matches(
    continuity: Option<&crate::continuity::RuntimeSessionRecord>,
    owner: &Option<StoredRecord>,
    rows: &[StoredRecord],
    agent: &str,
) -> bool {
    match continuity {
        None => rows.is_empty(),
        Some(record) => {
            rows.len() == 1
                && rows[0].id == agent
                && owner.as_ref() == Some(&rows[0])
                && owner
                    .as_ref()
                    .is_some_and(|row| crate::continuity::fields_match_record(&row.fields, record))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn create_first_inner(
    lock_store: &dyn StorePort,
    project_store: &dyn StorePort,
    mut input: CreationInput,
    permit: &BootstrapPermit<'_>,
    allow_create: bool,
    require_stored_continuity: bool,
    originate: &mut dyn FnMut() -> Result<OperationClock, WeftonError>,
    relay: &mut dyn FnMut() -> Result<(), WeftonError>,
    decided: &mut dyn FnMut(&TurnContextRecord) -> Result<Vec<AuditedChange>, WeftonError>,
    admission: &mut dyn FnMut(
        &TurnContextRecord,
        &WorkIdentity,
        &wefton_state_ports::store::project_lock::ProjectLock,
    ) -> Result<(), WeftonError>,
) -> Result<TurnContextRecord, WeftonError> {
    let project = nonempty(
        required(input.project_id.clone(), "project_id")?,
        "project_id",
    )?;
    let session = nonempty(
        required(input.session_id.clone(), "session_id")?,
        "session_id",
    )?;
    let turn = nonempty(required(input.turn_id.clone(), "turn_id")?, "turn_id")?;
    let agent = nonempty(required(input.agent_id.clone(), "agent_id")?, "agent_id")?;
    let model = required(input.pinned_model.clone(), "pinned_model")?;
    let runtime = required(input.runtime.clone(), "runtime")?;
    let ignore_quota = required(input.ignore_quota, "ignore_quota")?;
    let continuity = permit.continuity;
    let host = permit.run_context;
    let host_id = crate::session_command::run_context::key(&session)?;
    let host_fields = crate::session_command::run_context::fields(host)?;
    if host.project_id != project
        || host.agent_id != agent
        || host.runtime_plugin_id != runtime
        || host.model != model
        || host.ignore_quota != ignore_quota
    {
        return Err(err(ErrorCode::IntegrityFailure, "continuity"));
    }
    if continuity.is_some_and(|continuity| {
        continuity.runtime_session_id.is_empty()
            || continuity.transport.is_empty()
            || continuity.cwd.as_os_str().is_empty()
            || continuity.cwd.to_str().is_none()
            || continuity.instructions_digest.is_empty()
            || crate::continuity::parse_updated_at_ms(&continuity.updated_at).is_none()
            || continuity.model != model
            || continuity
                .plugin_version
                .as_ref()
                .is_some_and(String::is_empty)
            || continuity.effort.as_ref().is_some_and(String::is_empty)
    }) || permit.obligations.is_empty()
    {
        return Err(err(ErrorCode::IntegrityFailure, "continuity"));
    }
    let lock = crate::continuity::acquire_project_lock(lock_store, Some(&project))?;
    let id = key(&project, &session, &turn);
    let result = (|| {
        let rows = project_store.list(&crate::continuity::runtime_sessions_collection(), &|row| {
            matches!((row.fields.get("runtimeSessionId"), continuity), (Some(V::String(id)), Some(record)) if id == &record.runtime_session_id)
        })?;
        let existing = project_store.get(COLLECTION, &id)?;
        let owner = project_store.get(&crate::continuity::runtime_sessions_collection(), &agent)?;
        let host_row =
            project_store.get(crate::session_command::run_context::COLLECTION, &host_id)?;
        if let Some(record) = continuity
            && require_stored_continuity
            && crate::session_command::runtime_binding::read(project_store, &project, &session)?
                != record.runtime_session_id
        {
            return Err(conflict("session_binding_mismatch"));
        }
        if require_stored_continuity
            && continuity.is_some()
            && !continuity_matches(continuity, &owner, &rows, &agent)
        {
            return Err(err(ErrorCode::IntegrityFailure, "continuity"));
        }
        if let Some(row) = existing {
            let stored_host =
                host_row.ok_or_else(|| err(ErrorCode::IntegrityFailure, "continuity"))?;
            if crate::session_command::run_context::decode(&stored_host, &project, &host_id)?
                != *host
            {
                return Err(conflict("turn_context_revision_changed"));
            }
            if !continuity_matches(continuity, &owner, &rows, &agent) {
                return Err(err(ErrorCode::IntegrityFailure, "continuity"));
            }
            let saved = decode(&row)?;
            if permit.fresh_work.is_some() {
                let key = wefton_usage::budget::AttemptKey {
                    project: saved.project_id.clone(),
                    runtime: saved.runtime.clone(),
                    agent: saved.agent_id.clone(),
                    message: saved.message_id.clone(),
                    attempt: saved.attempt,
                };
                let binding = wefton_usage::budget::recover_binding_with_held_lock(
                    &lock,
                    project_store,
                    &key,
                )?;
                let work = match binding {
                    Some(binding) => {
                        if let Some(value) = row.fields.get("work_identity")
                            && decode_work_identity(Some(value))? != binding.work
                        {
                            return Err(conflict("turn_work_identity_changed"));
                        }
                        binding.work
                    }
                    None => decode_work_identity(row.fields.get("work_identity"))?,
                };
                if work.attempt_id != saved.work_attempt_id
                    || !identity_matches(&work, &saved)
                    || input
                        .work
                        .as_ref()
                        .is_some_and(|expected| expected != &work)
                {
                    return Err(conflict("turn_work_identity_changed"));
                }
                input.work = Some(work);
            }
            if input.operation_clock.is_none() {
                input.operation_clock = Some(saved.operation_clock);
            }
            let work = input
                .work
                .clone()
                .ok_or_else(|| err(ErrorCode::Unsupported, "work_attempt_id"))?;
            let candidate = validate(input)?;
            let snapshot = replay(&row, &candidate)?;
            admission(&snapshot, &work, &lock)?;
            return Ok((snapshot, candidate));
        }
        if !allow_create {
            return Err(err(ErrorCode::Unsupported, "attempt"));
        }
        if let Some(row) = &host_row
            && crate::session_command::run_context::decode(row, &project, &host_id)? != *host
        {
            return Err(conflict("turn_context_revision_changed"));
        }
        if (!rows.is_empty() || (continuity.is_some() && owner.is_some()))
            && !continuity_matches(continuity, &owner, &rows, &agent)
        {
            return Err(err(ErrorCode::IntegrityFailure, "continuity"));
        }
        if let Some(fresh) = &permit.fresh_work {
            if input.work.is_some() {
                return Err(conflict("turn_work_already_supplied"));
            }
            input.work = Some(crate::session_command::work_origin::originate_locked(
                project_store,
                permit.stop_owner,
                fresh.seed,
            )?);
        }

        let work = input
            .work
            .as_ref()
            .ok_or_else(|| err(ErrorCode::Unsupported, "work_attempt_id"))?;
        let epoch = crate::sessions::recovery_identity::current_epoch(project_store, work)?;
        if work.owner_epoch != epoch {
            return Err(conflict("recovery_scope_epoch_changed"));
        }
        let stop_revision = permit.stop_owner.stop_intent_revision(&work.scope)?;
        if work.stop_intent_revision != stop_revision {
            return Err(conflict("stop_intent_revision_changed"));
        }

        input.operation_clock = Some(originate()?);
        let mut candidate = validate(input.clone())?;
        let prior_attempts = wefton_usage::budget::attempts_for_message_with_held_lock(
            &lock,
            project_store,
            &candidate.project_id,
            &candidate.runtime,
            &candidate.agent_id,
            &candidate.message_id,
        )?;
        let message_row = project_store.get("messages", &candidate.message_id)?;
        let recovered_route = message_row.as_ref().is_some_and(|row| {
            use wefton_messages::tasks_messages::route_owner::{
                ROUTE_TURN, prior_try_may_have_sent,
            };
            // Admission can release a later route and replace the outcome.
            // A prior send still owns its budget ordinal after that release.
            prior_try_may_have_sent(row)
                || (row.fields.get("outcome") == Some(&s("requeued"))
                    && row.fields.contains_key(ROUTE_TURN))
        });
        // A human-authorized resend after an uncertain send: the dead
        // attempt settled with its charge kept, so this turn takes the
        // next ordinal instead of colliding with it.
        let retried_uncertain = message_row.as_ref().is_some_and(|row| {
            row.fields.get("outcome") == Some(&s("retried"))
                && row
                    .fields
                    .contains_key(wefton_messages::tasks_messages::route_owner::UNCERTAIN_ATTEMPT)
        });
        // An interrupted turn may already own a settled budget attempt,
        // even when the vendor returned an explicit failure. Only the new
        // route of this request may take the next ordinal. Replay of its
        // saved turn context continues to use the original ordinal.
        let resumed = wefton_feature_ports::request::load(project_store, &candidate.message_id)?
            .is_some_and(|request| {
                request.state == wefton_contracts::request::State::Runs
                    && request.broken_ms.is_some()
                    && request.project_id == candidate.project_id
                    && request.agent_id == candidate.agent_id
                    && request.turn.as_ref() == Some(&candidate.turn_id)
            });
        if !prior_attempts.is_empty()
            && (resumed
                || recovered_route
                || retried_uncertain
                || prior_attempts.iter().all(|entry| {
                    (entry.state == wefton_usage::budget::AttemptState::New && !entry.reconciled)
                        || (entry.state == wefton_usage::budget::AttemptState::NotSent
                            && entry.reconciled)
                }))
        {
            candidate.attempt = prior_attempts
                .iter()
                .map(|entry| entry.key.attempt)
                .max()
                .unwrap_or(0)
                .saturating_add(1)
                .max(1);
        }
        let mut changes = vec![AuditedChange::Insert {
            collection: COLLECTION.into(),
            record: InsertRecord {
                id: id.clone(),
                fields: {
                    let mut stored = fields(&candidate);
                    stored.insert(
                        "work_identity".into(),
                        wefton_usage::budget::work_identity_store::encode(work),
                    );
                    stored
                },
            },
        }];
        changes.push(crate::session_command::dispatch_evidence::initial_change(
            &candidate.session_id,
            &candidate.turn_id,
            candidate.attempt,
        ));
        if host_row.is_none() {
            changes.push(AuditedChange::Insert {
                collection: crate::session_command::run_context::COLLECTION.into(),
                record: InsertRecord {
                    id: host_id.clone(),
                    fields: host_fields.clone(),
                },
            });
        }
        if let Some(continuity) = continuity.filter(|_| owner.is_none()) {
            changes.push(AuditedChange::Insert {
                collection: crate::continuity::runtime_sessions_collection(),
                record: InsertRecord {
                    id: candidate.agent_id.clone(),
                    fields: crate::continuity::record_to_fields(continuity),
                },
            });
        }
        // The admission evidence rides in the same transaction as the turn
        // it admits: no stored state has the turn without its evidence.
        // The chain number is read again when another writer took it.
        use wefton_state_ports::store::ledger_chain::{
            CHAIN_WRITE_TRIES, chain_contended, chain_exhausted, chain_retry_pause,
        };
        let base = changes;
        let mut committed = false;
        for attempt in 0..CHAIN_WRITE_TRIES {
            if attempt > 0 {
                chain_retry_pause(project_store, attempt as u32 - 1);
            }
            let mut changes = base.clone();
            changes.extend(decided(&candidate)?);
            match project_store.commit_audited(&changes, permit.obligations) {
                Ok(_) => {
                    committed = true;
                    break;
                }
                Err(error) if chain_contended(&error) => continue,
                Err(error) => return Err(error),
            }
        }
        if !committed {
            return Err(chain_exhausted());
        }
        let row = project_store
            .get(COLLECTION, &id)?
            .ok_or_else(|| err(ErrorCode::IntegrityFailure, "attempt"))?;
        let snapshot = replay(&row, &candidate)?;
        admission(&snapshot, work, &lock)?;
        Ok((snapshot, candidate))
    })();
    let release = lock.release();
    let (record, candidate) = result?;
    let pending = || WeftonError {
        code: ErrorCode::IoError,
        message: "Turn context audit is pending".into(),
        details: BTreeMap::from([
            ("reason".into(), s("audit_pending")),
            ("committed".into(), V::Bool(true)),
            (
                "keys".into(),
                V::Array(permit.obligations.iter().map(|item| s(&item.key)).collect()),
            ),
        ]),
    };
    if release.is_err() {
        return Err(pending());
    }
    relay().map_err(|_| pending())?;
    let current = project_store
        .get(COLLECTION, &id)?
        .ok_or_else(|| conflict("turn_context_revision_changed"))?;
    if current.version != record.record_revision {
        return Err(conflict("turn_context_revision_changed"));
    }
    let owner = project_store.get(
        &crate::continuity::runtime_sessions_collection(),
        &candidate.agent_id,
    )?;
    if continuity.is_some_and(|continuity| {
        !owner
            .as_ref()
            .is_some_and(|row| crate::continuity::fields_match_record(&row.fields, continuity))
    }) {
        return Err(conflict("turn_context_revision_changed"));
    }
    let persisted_host = project_store
        .get(crate::session_command::run_context::COLLECTION, &host_id)?
        .ok_or_else(|| conflict("turn_context_revision_changed"))?;
    if crate::session_command::run_context::decode(&persisted_host, &project, &host_id)? != *host {
        return Err(conflict("turn_context_revision_changed"));
    }
    replay(&current, &candidate)
}

#[cfg(test)]
pub(super) mod tests {
    pub(super) use super::super::tests::{FakeStore, clock, input, work};
    use super::*;
    use wefton_execution_ports::transport::RuntimeWriteAccess;
    use wefton_foundation::redact::held_value_registry;
    use wefton_state_ports::audit::sanitize_audit_event;

    pub(super) fn continuity() -> crate::continuity::RuntimeSessionRecord {
        crate::continuity::RuntimeSessionRecord {
            role_prompt_sent: true,
            transport: "runtime.r".into(),
            runtime_session_id: "s1".into(),
            plugin_version: Some("v1".into()),
            model: None,
            effort: None,
            write_access: RuntimeWriteAccess::Read,
            cwd: "/workspace".into(),
            instructions_digest: "digest".into(),
            updated_at: "2026-11-17T00:00:00.000Z".into(),
        }
    }
    pub(super) struct TestLifecycle<'a> {
        pub(super) store: Option<&'a super::super::tests::FakeStore>,
        pub(super) revision: u64,
    }
    #[rustfmt::skip]
    impl wefton_feature_ports::lifecycle::LifecycleService for TestLifecycle<'_> {
        fn stop_intent_revision(&self, _: &PlatformScope) -> Result<u64, WeftonError> { if let Some(store) = self.store { assert!(*store.1.0.lock().unwrap()); } Ok(self.revision) }
        fn register_tree(&self, _: &wefton_contracts::platform_tree_records::ProcessTreeIdentity) -> Result<wefton_contracts::platform_tree_records::TreeRegistrationResult, WeftonError> { panic!("unexpected") }
        fn acquire_claim(&self, _: &wefton_feature_ports::lifecycle::LifecycleClaimAcquireRequest) -> Result<wefton_contracts::platform_tree_records::LifecycleClaimResult, WeftonError> { panic!("unexpected") }
        fn release_claim(&self, _: &wefton_feature_ports::lifecycle::LifecycleClaimReleaseRequest) -> Result<wefton_contracts::platform_tree_records::LifecycleClaimResult, WeftonError> { panic!("unexpected") }
        fn liveness(&self, _: &wefton_contracts::platform_tree_records::TreeLivenessRequest) -> Result<wefton_contracts::platform_tree_records::TreeLivenessResult, WeftonError> { panic!("unexpected") }
        fn close(&self, _: &wefton_contracts::platform_tree_records::TreeCloseRequest) -> Result<wefton_contracts::platform_tree_records::TreeCloseResult, WeftonError> { panic!("unexpected") }
    }
    pub(super) fn run_context() -> crate::session_command::run_context::RunContext {
        crate::session_command::run_context::RunContext {
            project_id: "p1".into(),
            agent_id: "a1".into(),
            runtime_plugin_id: "runtime.r".into(),
            actor: "agent:a1".into(),
            model: None,
            ignore_quota: false,
        }
    }
    pub(super) fn obligations() -> Vec<AuditObligation> {
        let key = "audit.obligation/74657374";
        let event = sanitize_audit_event(
            "agent:a1",
            "session.run",
            &s("p1"),
            &V::Null,
            &V::Object(BTreeMap::from([("outboxKey".into(), s(key))])),
            &held_value_registry(),
        )
        .unwrap();
        vec![AuditObligation {
            key: key.into(),
            after_seq: 0,
            event,
        }]
    }
    pub(in crate::session_command::turn_context) fn create_or_replay(
        store: &super::super::tests::FakeStore,
        input: CreationInput,
        access: &ContextAccess,
    ) -> Result<TurnContextRecord, WeftonError> {
        let continuity = continuity();
        let obligations = obligations();
        let permit = BootstrapPermit {
            continuity: Some(&continuity),
            run_context: &run_context(),
            stop_owner: &TestLifecycle {
                store: None,
                revision: 2,
            },
            fresh_work: None,
            obligations: &obligations,
        };
        let clock = input.operation_clock.clone();
        super::super::create_or_replay(
            store,
            store,
            input,
            &permit,
            access,
            &mut || {
                clock
                    .clone()
                    .ok_or_else(|| err(ErrorCode::Unsupported, "operation_clock"))
            },
            &mut || Ok(()),
        )
    }
    pub(super) struct TestAdmission {
        pub(super) fail: std::cell::Cell<bool>,
        pub(super) over_limit: std::cell::Cell<bool>,
        pub(super) calls: std::cell::Cell<usize>,
    }
    pub(super) struct Admission(pub(super) std::sync::Mutex<TestAdmission>);
    impl HostAdmission for Admission {
        fn admit_message(
            &self,
            message_id: &str,
            key: &crate::turn_admission::TurnAdmissionKey,
            _pool: &wefton_contracts::model_ids::SeatPool,
            token: &wefton_feature_ports::usage::AdmissionToken,
            lock: &wefton_state_ports::store::project_lock::ProjectLock,
        ) -> Result<crate::turn_admission::TurnAdmissionOutcome, WeftonError> {
            assert_eq!(lock.project(), "p1");
            assert!(token.matches("p1", "agent:a1"));
            let state = self.0.lock().unwrap();
            state.calls.set(state.calls.get() + 1);
            if state.fail.replace(false) {
                return Err(conflict("admission_failed"));
            }
            if state.over_limit.get() {
                return Ok(crate::turn_admission::TurnAdmissionOutcome::BudgetRefused(
                    wefton_feature_ports::usage::TurnReservation {
                        ok: false,
                        reservation_id: None,
                        used: 1,
                        max: Some(1),
                        window_start: None,
                        window_ends: None,
                        scope: None,
                    },
                ));
            }
            Ok(crate::turn_admission::TurnAdmissionOutcome::Admitted(
                crate::turn_admission::AdmittedTurn::fixture(
                    wefton_feature_ports::usage::TurnReservationRequest {
                        project_id: key.project_id.clone(),
                        runtime_plugin_id: key.runtime_plugin_id.clone(),
                        agent_id: key.agent_id.clone(),
                        message_id: message_id.into(),
                        attempt: key.attempt,
                        now: std::time::UNIX_EPOCH,
                    },
                    "reservation",
                    key,
                ),
            ))
        }
    }
    pub(super) struct Effects;
    #[rustfmt::skip]
    impl wefton_feature_ports::intake::EffectAuthorization for Effects {
        fn authorize_effect(&self, _: &str, _: &str, _: &wefton_feature_ports::intake::EffectScope) -> Result<wefton_feature_ports::intake::EffectEvidence, WeftonError> { panic!("already authorized") }
        fn with_effect(&self, _: &wefton_feature_ports::intake::EffectEvidence, _: &str, _: &str, _: &wefton_feature_ports::intake::EffectScope, callback: &mut dyn FnMut() -> Result<(), WeftonError>) -> Result<(), WeftonError> { callback() }
        fn with_native_writer(&self, _: &wefton_feature_ports::intake::EffectEvidence, _: &str, _: &wefton_feature_ports::intake::EffectScope, _: &[wefton_feature_ports::intake::EffectScope], _: &mut dyn FnMut() -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError>) -> Result<wefton_contracts::platform_tree_records::ProcessTreeIdentity, WeftonError> { panic!("unexpected writer") }
    }
    pub(super) struct State<'a>(pub(super) &'a super::super::tests::FakeStore);
    #[rustfmt::skip]
    impl wefton_state_ports::store::StatePorts for State<'_> {
        fn store(&self) -> &dyn StorePort { self.0 }
        fn project_store(&self, project: &str) -> Result<&dyn StorePort, WeftonError> { assert_eq!(project, "p1"); Ok(self.0) }
        fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort { panic!("unexpected audit") }
        fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort { panic!("unexpected filesystem") }
        fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort { panic!("unexpected credentials") }
    }
    /// Admit one fresh host turn for `task-1` through the production
    /// admission entry, with the given capability source.
    pub(super) fn admit_with_capability(
        store: &super::super::tests::FakeStore,
        capability: &dyn Fn(
            &str,
        ) -> Result<
            Vec<wefton_contracts::usage_records::RuntimeCapabilityRecord>,
            WeftonError,
        >,
    ) -> Result<super::super::HostAdmitted, WeftonError> {
        use crate::session_command::{
            HostClockStart, host_input_tests, host_message, host_operation_clock,
            run_host_until_launch,
        };
        use std::sync::atomic::{AtomicU64, AtomicUsize};
        let record = continuity();
        let obligations = obligations();
        let owner = TestLifecycle {
            store: Some(store),
            revision: 0,
        };
        let admission = Admission(std::sync::Mutex::new(TestAdmission {
            fail: std::cell::Cell::new(false),
            over_limit: std::cell::Cell::new(false),
            calls: std::cell::Cell::new(0),
        }));
        let initial = super::super::tests::clock();
        let clock_owner = host_input_tests::ClockOwner {
            initial: initial.clone(),
            calls: AtomicUsize::new(0),
            budget: AtomicU64::new(0),
            refuse: false,
        };
        let mut request = host_input_tests::request();
        request.actor = Some("agent:a1".into());
        let tasks = vec!["task-1".to_string()];
        let _ = &record;
        run_host_until_launch(
            &request,
            || {
                Ok(crate::session_command::host_resolution::HostIdentity {
                    project_id: "p1".into(),
                    agent_id: "a1".into(),
                    runtime_plugin_id: "runtime.r".into(),
                })
            },
            |actor, action, scope| {
                Ok(wefton_feature_ports::intake::EffectEvidence {
                    decision_id: "decision".into(),
                    principal: actor.into(),
                    operation: action.into(),
                    scope: scope.clone(),
                    authorization_revision: 1,
                })
            },
            |_| Ok(()),
            |_, _, evidence, scope| {
                let clock = host_operation_clock(
                    &clock_owner,
                    &initial.operation_id,
                    HostClockStart {
                        scope: &initial.scope,
                        owner_epoch: initial.owner_epoch,
                        phase: &initial.phase,
                        budget_ms: initial.remaining_ms,
                    },
                )?;
                let message = host_message::select_with(
                    |_| {
                        Ok(V::Object(BTreeMap::from([
                            (
                                "items".into(),
                                V::Array(vec![V::Object(BTreeMap::from([
                                    ("id".into(), s("m1")),
                                    ("status".into(), s("QUEUED")),
                                    ("consuming".into(), V::Bool(false)),
                                ]))]),
                            ),
                            ("nextCursor".into(), n(1)),
                        ])))
                    },
                    |_| Ok(()),
                )?;
                super::super::admit_host(
                    super::super::HostAdmissionInput {
                        lock_store: store,
                        project_store: store,
                        project: "p1",
                        agent: "a1",
                        runtime: "runtime.r",
                        pool: wefton_contracts::model_ids::SeatPool::new(
                            "runtime.r",
                            None,
                            None,
                            None,
                        ),
                        run: "run",
                        session: "s1",
                        turn: "t1",
                        message: &message,
                        task_ids: &tasks,
                        actor: "agent:a1",
                        model: None,
                        ignore_quota: false,
                        cancel_revision: 0,
                        continuity: None,
                        clock,
                        stop_owner: &owner,
                        admission: &admission,
                        reserved: &|_| {},
                        effects: &Effects,
                        capability_probe: capability,
                        evidence,
                        scope,
                        obligations: &obligations,
                    },
                    &mut || Ok(()),
                )
            },
        )
    }

    pub(super) fn capability_record(
        version: &str,
        level: wefton_contracts::proto_vocab::CapabilityLevel,
    ) -> wefton_contracts::usage_records::RuntimeCapabilityRecord {
        wefton_contracts::usage_records::RuntimeCapabilityRecord {
            runtime_id: "runtime.r".into(),
            runtime_version: version.into(),
            modes: vec![wefton_contracts::usage_records::ModeCapability {
                mode: "usage-reading".into(),
                capabilities: BTreeMap::from([("usage-reading".to_string(), level)]),
            }],
            probed_at: UNIX_EPOCH,
            evidence_refs: vec!["manifest-digest-1".into()],
        }
    }

    pub(super) fn seed_run_rows(store: &super::super::tests::FakeStore) {
        store
            .insert(
                "tasks",
                &InsertRecord {
                    id: "task-1".into(),
                    fields: BTreeMap::from([
                        ("projectId".into(), s("p1")),
                        ("assignee".into(), s("a1")),
                    ]),
                },
            )
            .unwrap();
    }

    pub(super) fn ledger_admission(store: &super::super::tests::FakeStore) -> BTreeMap<String, V> {
        let bodies = wefton_review::review::run_ledger::collect(store, "p1", "task-1").unwrap();
        let recorded: Vec<BTreeMap<String, V>> = bodies
            .into_iter()
            .filter(|body| body.kind == "capability")
            .filter_map(|body| match body.body {
                V::Object(fields) => Some(fields),
                _ => None,
            })
            .filter(|fields| fields.get("observed") == Some(&s("turn_admission_record")))
            .collect();
        assert_eq!(
            recorded.len(),
            1,
            "one admission evidence record in the run"
        );
        recorded.into_iter().next().unwrap()
    }
}
