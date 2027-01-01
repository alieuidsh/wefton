use super::*;
use crate::session_command::{host_admission::new_id, run_context};
use crate::sessions::{
    recovery_identity::{decode_claim, recovery_claim},
    recovery_provider::{BoundRecoveryProvider, HOLDS},
};
use std::time::{Duration, UNIX_EPOCH};
use wefton_contracts::{
    platform_records::{
        ClockEvidence, PlatformDeadline, PlatformScope, interface_revision, schema_version,
    },
    platform_recovery_records::{
        RecoveryDisposition, RecoveryReconcileRequest, RecoveryReconcileResult,
        RecoveryReconcileStatus,
    },
    platform_tree_records::{TreeCloseStatus, TreeLivenessStatus},
    stall_zero::{DispatchPhase, LivenessSnapshotV1},
};
use wefton_execution_ports::clock::ClockPort;
use wefton_feature_ports::{
    compose::ServiceHandles,
    lifecycle::LifecycleService,
    sessions::SessionService,
    usage::{TurnReservationRequest, UsageService},
};
use wefton_messages::tasks_messages::{
    recovery_ops::{recovery_audit, recovery_fence},
    recovery_settlement::production_settlement,
};
use wefton_session_rules::recovery_decision::{
    CapabilityStatus, CompatibilityEvidence, RecoveryEnvironment, RecoveryObservation,
};
use wefton_state_ports::{
    stall_zero::{self, DISPATCHES},
    store::{AuditedChange, InsertRecord, StorePort, work_claim::claim_fields},
};

pub(super) fn unsigned(row: &StoredRecord, name: &str) -> Option<u64> {
    match row.fields.get(name)? {
        V::Number(JsonNumber::Unsigned(n)) => Some(*n),
        _ => None,
    }
}
fn stale() -> WeftonError {
    refusal("claim_lost")
}

pub struct Interrupted {
    pub work: WorkIdentity,
    row: StoredRecord,
    message: String,
}

impl Interrupted {
    pub fn message_id(&self) -> &str {
        &self.message
    }
}

pub struct RecoveryPass<'a> {
    pub state: Arc<dyn StatePorts>,
    pub clock: Arc<dyn ClockPort>,
    pub services: &'a ServiceHandles,
    pub scope: PlatformScope,
    pub root: &'a std::path::Path,
}

impl RecoveryPass<'_> {
    fn project(&self) -> Result<&str, WeftonError> {
        self.scope
            .project_id
            .as_deref()
            .ok_or_else(|| refusal("recovery_project_unknown"))
    }

    pub fn interrupted(&self, session: Option<&str>) -> Result<Vec<Interrupted>, WeftonError> {
        let project = self.project()?;
        let store = self.state.project_store(project)?;
        let mut turns = vec![];
        let receipts = store.list("settled-replies", &|_| true)?;
        let settled = receipts
            .iter()
            .filter_map(|r| field(r, "message_id"))
            .collect::<std::collections::BTreeSet<_>>();
        let mut rows = store.list(JOURNAL, &|r| field(r, "kind") == Some("dispatch_intent"))?;
        // A crash after fencing but before launch leaves the successor with
        // no dispatch evidence. It must be held, never issued a third attempt.
        for decision in store.list("recovery-decisions", &|r| {
            field(r, "action") == Some("restart")
        })? {
            if let Some(id) = field(&decision, "newAttempt")
                && store.get(JOURNAL, &format!("dispatch:{id}"))?.is_none()
            {
                rows.push(decision);
            }
        }
        for row in rows {
            let (message, attempt) = if field(&row, "action") == Some("restart") {
                (field(&row, "work"), field(&row, "newAttempt"))
            } else {
                (field(&row, "message_id"), field(&row, "attempt_id"))
            };
            let (Some(message), Some(attempt)) = (message, attempt) else {
                continue;
            };
            if settled.contains(message) {
                continue;
            }
            let Some(work) = recovery_claim(store, project, message, Some(attempt))? else {
                continue;
            };
            if session.is_some_and(|id| id != work.session_id)
                || store
                    .get(HOLDS, &format!("hold:{}:{message}", work.owner_epoch))?
                    .is_some_and(|r| field(&r, "outcome").is_some())
            {
                continue;
            }
            turns.push(Interrupted {
                work,
                message: message.to_owned(),
                row,
            });
        }
        Ok(turns)
    }

    fn observe(
        &self,
        turn: &Interrupted,
        live: TreeLivenessStatus,
        closed: TreeCloseStatus,
    ) -> Result<Option<RecoveryObservation>, WeftonError> {
        let row = &turn.row;
        let work = &turn.work;
        let store = self.state.project_store(self.project()?)?;
        let Some(operation) = row
            .fields
            .get("clock")
            .and_then(|v| turn_context::clock_read(v).ok())
        else {
            return Ok(None);
        };
        let Some(last_wall) = unsigned(row, "last_wall")
            .and_then(|ms| UNIX_EPOCH.checked_add(Duration::from_millis(ms)))
        else {
            return Ok(None);
        };
        let Some((record, _)) = crate::continuity::get(store, &work.agent_id)? else {
            return Ok(None);
        };
        let required = |key| field(row, key).unwrap_or_default().to_owned();
        let write = match row.fields.get("write") {
            Some(V::Bool(value)) => *value,
            _ => return Ok(None),
        };
        let launch = RecoveryEnvironment {
            scope: work.scope.clone(),
            boot: operation.boot_identity.clone(),
            login: work.scope.user_identity.clone(),
            compatibility: CompatibilityEvidence {
                runtime_identity: work.runtime_id.clone(),
                plugin_version: required("plugin"),
                model: required("model"),
                effort: required("effort"),
                write_access: write,
                cwd: required("cwd"),
                mode: work.mode.clone(),
                selected_runtime_version: required("runtime_version"),
                probe_date: required("probe_date"),
                evidence_ref: required("evidence"),
                status: CapabilityStatus::Native,
            },
        };
        let mut current = RecoveryEnvironment {
            scope: self.scope.clone(),
            boot: self.clock.boot_identity()?,
            login: self.scope.user_identity.clone(),
            compatibility: launch.compatibility.clone(),
        };
        let c = &mut current.compatibility;
        c.plugin_version = record.plugin_version.unwrap_or_default();
        c.model = record.model.unwrap_or_default();
        c.effort = record.effort.unwrap_or_default();
        c.write_access =
            record.write_access == wefton_execution_ports::transport::RuntimeWriteAccess::Write;
        c.cwd = record.cwd.to_str().unwrap_or_default().into();
        c.status = CapabilityStatus::Unverified;
        if let Some(entry) = self.services.manifest_inventory()?.into_iter().find(|e| {
            e.id == work.runtime_id && e.state == wefton_contracts::proto_vocab::PluginState::Ready
        }) {
            c.selected_runtime_version = entry.plugin_version;
            c.probe_date = entry.report_tested_at.unwrap_or_default();
            c.evidence_ref = entry.digest;
            c.status = CapabilityStatus::Native;
        }
        let agent = store.get("agents", &work.agent_id)?;
        // Compatibility describes the interrupted launch. The seat's current
        // model settings are considered when the successor is admitted.
        if super::super::runtime_binding::read(store, &work.project_id, &work.session_id)
            .ok()
            .as_ref()
            != Some(&record.runtime_session_id)
            || field(row, "transport") != Some(&record.transport)
            || field(row, "instructions_digest") != Some(&record.instructions_digest)
            || agent.as_ref().is_none_or(|a| {
                field(a, "runtimePluginId") != Some(&work.runtime_id)
                    || field(a, "worktree").is_some_and(|p| p != c.cwd)
            })
        {
            c.status = CapabilityStatus::Unverified;
        }
        let replay_safe = row.fields.get("replay_safe") == Some(&V::Bool(true))
            && field(row, "reservation_id").is_some_and(|v| !v.is_empty())
            && row.id == format!("dispatch:{}", work.attempt_id)
            && matches!(row.fields.get("no_instructions"), Some(V::Bool(_)))
            && !write
            && work.predecessor_attempt_id.is_none()
            && work.request_message_ids == [turn.message.clone()]
            && field(row, "run_id") == Some(&work.run_id)
            && field(row, "session_id") == Some(&work.session_id)
            && field(row, "turn_id") == work.turn_id.as_deref()
            && field(row, "request_id") == Some(&work.request_id)
            && field(row, "agent_id") == Some(&work.agent_id)
            && self.services.stop_intent_revision(&self.scope)? == work.stop_intent_revision
            && message_for_restart(store, turn)?.is_some()
            && match field(row, "dispatch_id") {
                Some(id) => self.dispatch_for_restart(store, turn, id)?.is_some(),
                None => !row.fields.contains_key("generation"),
            };
        Ok(Some(RecoveryObservation {
            launch,
            current,
            operation,
            last_wall,
            sample: self
                .clock
                .paired_sample()
                .map_or(ClockEvidence::Unconfirmed, |s| {
                    if s.evidence != ClockEvidence::Verified || s.total_ms_incl_suspend < s.awake_ms
                    {
                        return ClockEvidence::Unconfirmed;
                    }
                    ClockEvidence::VerifiedWithBaseline {
                        boot_identity: s.boot_identity,
                        source: s.source,
                        sampled_utc: s.wall_utc,
                        awake_ms: s.awake_ms,
                        suspend_inclusive_ms: s.total_ms_incl_suspend,
                    }
                }),
            liveness: live,
            closure: closed,
            replay_safe,
        }))
    }

    fn request(
        &self,
        message: &str,
        epoch: u64,
        stop: u64,
    ) -> Result<RecoveryReconcileRequest, WeftonError> {
        let id = new_id("recovery")?;
        Ok(RecoveryReconcileRequest {
            interface_revision: interface_revision(),
            schema_version: schema_version(),
            request_id: id.clone(),
            scope: self.scope.clone(),
            reason_code: "recovery".into(),
            recovery_id: id.clone(),
            event_id: id.clone(),
            owner_epoch: epoch,
            work_ids: vec![message.into()],
            checkpoint_revision: 0,
            stop_intent_revision: stop,
            deadline: PlatformDeadline {
                operation_id: id.clone(),
                phase: "recovery".into(),
                remaining_ms: 10000,
                absolute_not_after_utc: None,
                clock_evidence: self
                    .clock
                    .paired_sample()
                    .map_or(ClockEvidence::Unconfirmed, |s| s.evidence),
            },
            cancel_ref: id,
        })
    }

    fn provider(&self) -> BoundRecoveryProvider {
        BoundRecoveryProvider::new(Arc::new(production_settlement(
            self.state.clone(),
            self.clock.clone(),
        )))
        .with_clock(self.clock.clone())
        .with_state(self.state.clone(), self.root)
    }

    /// A mixed project can contain older claims and staged replies without a
    /// dispatch snapshot. Discover those read-only so an observed turn never
    /// receives a second decision without its tree and clock evidence.
    pub fn remaining(
        &self,
        session: Option<&str>,
        dry: bool,
        results: &mut Vec<RecoveryReconcileResult>,
    ) -> Result<(), WeftonError> {
        let provider = self.provider();
        let project = self.project()?;
        let store = self.state.project_store(project)?;
        for candidate in provider.recover_project(self.scope.clone(), session, true)? {
            if crate::sessions::recovery_provider::unidentified_evidence(&candidate) {
                results.push(candidate);
                continue;
            }
            if dry {
                if candidate.items.iter().all(|item| {
                    !results
                        .iter()
                        .flat_map(|r| &r.items)
                        .any(|i| i.work_identity_ref == item.work_identity_ref)
                }) {
                    results.push(candidate);
                }
                continue;
            }
            for item in candidate.items {
                let message = &item.work_identity_ref;
                if results.iter().any(|r| {
                    r.items
                        .iter()
                        .any(|done| &done.work_identity_ref == message)
                }) {
                    continue;
                }
                let claim = recovery_claim(store, project, message, item.attempt_ref.as_deref())?;
                let (epoch, stop) = match claim {
                    Some(work) => (work.owner_epoch, work.stop_intent_revision),
                    None => {
                        let mut epoch = 1;
                        for collection in [JOURNAL, "reply-settlements"] {
                            for row in store
                                .list(collection, &|r| field(r, "message_id") == Some(message))?
                            {
                                epoch = unsigned(&row, "owner_epoch").unwrap_or(1);
                            }
                        }
                        (epoch, 0)
                    }
                };
                results.push(provider.run_pass(&self.request(message, epoch, stop)?, false)?);
            }
        }
        Ok(())
    }

    pub fn decide(
        &self,
        turn: &Interrupted,
        live: TreeLivenessStatus,
        closed: TreeCloseStatus,
        dry: bool,
    ) -> Result<RecoveryReconcileResult, WeftonError> {
        let work = &turn.work;
        let request = self.request(&turn.message, work.owner_epoch, work.stop_intent_revision)?;
        let mut provider = self.provider();
        if let Some(observation) = self.observe(turn, live, closed)? {
            provider = provider.with_observation(work.attempt_id.clone(), observation);
        }
        let result = provider.run_pass(&request, dry)?;
        if !dry
            && result
                .items
                .iter()
                .any(|i| i.reason_code == "recovery_restart_pending")
        {
            self.reserve(turn, &request.recovery_id)?;
        }
        Ok(result)
    }

    fn dispatch_for_restart(
        &self,
        store: &dyn StorePort,
        turn: &Interrupted,
        id: &str,
    ) -> Result<Option<(StoredRecord, LivenessSnapshotV1)>, WeftonError> {
        let project = self.project()?;
        let row = &turn.row;
        let work = &turn.work;
        let Some(stored) = store.get(DISPATCHES, id)? else {
            return Ok(None);
        };
        let snapshot: LivenessSnapshotV1 = stall_zero::decode(&stored)?;
        let dispatch = &snapshot.dispatch;
        if dispatch.project != project
            || dispatch.dispatch_id != id
            || dispatch.run_id.as_ref() != Some(&work.run_id)
            || dispatch.message_id.as_ref() != Some(&turn.message)
            || dispatch.phase != DispatchPhase::Running
            || Some(dispatch.generation) != unsigned(row, "generation")
            || dispatch.grant_requirement.is_some()
            || snapshot.staged_timeout.is_some()
            || snapshot.continuation_id.is_some()
            || snapshot.last_progress.is_some()
            || wefton_state_ports::effects::AdmissionWindow::read(self.state.root_store())?
                .dispatch(store, dispatch)?
                .is_none_or(|deadline| {
                    deadline <= super::super::stall_dispatch::epoch_ms(self.clock.now())
                })
        {
            return Ok(None);
        }
        Ok(Some((stored, snapshot)))
    }

    fn reserve(&self, turn: &Interrupted, recovery: &str) -> Result<(), WeftonError> {
        let work = &turn.work;
        let project = self.project()?;
        let lock = ProjectLock::acquire(self.state.store(), project)?;
        let store = self.state.project_store(project)?;
        let row = &turn.row;
        if work.scope != self.scope
            || work.predecessor_attempt_id.is_some()
            || !verify_claimed_work(work, store)?
            || field(row, "send_state") != Some("intent")
            || store.get(JOURNAL, &row.id)?.as_ref() != Some(row)
            || store
                .get(
                    HOLDS,
                    &format!("hold:{}:{}", work.owner_epoch, turn.message),
                )?
                .is_some()
            || !store
                .list("settled-replies", &|r| {
                    field(r, "message_id") == Some(&turn.message)
                })?
                .is_empty()
            || !store
                .list("reply-settlements", &|r| {
                    field(r, "message_id") == Some(&turn.message)
                })?
                .is_empty()
            || self.services.stop_intent_revision(&self.scope)? != work.stop_intent_revision
        {
            return Err(stale());
        }
        let mut message = message_for_restart(store, turn)?.ok_or_else(stale)?;
        let mut next = work.clone();
        next.owner_epoch = work.owner_epoch.checked_add(1).ok_or_else(stale)?;
        next.predecessor_attempt_id = Some(work.attempt_id.clone());
        next.attempt_id = new_id("attempt")?;
        next.turn_id = Some(new_id("turn")?);
        next.session_id = new_id("session")?;
        next.context_identity_ref = run_context::key(&next.session_id)?;
        next.request_id = new_id("request")?;
        let key = format!("{project}/{}/{}", work.agent_id, work.run_id);
        let mut scope = store.get("recovery_work_scope", &key)?.ok_or_else(stale)?;
        let revision = unsigned(&scope, "durableRevision")
            .and_then(|n| n.checked_add(1))
            .ok_or_else(stale)?;
        let claim = claim_fields(&next);
        scope.fields.extend([
            ("ownerEpoch".into(), number(next.owner_epoch)),
            ("activeAttemptId".into(), text(&next.attempt_id)),
            ("durableRevision".into(), number(revision)),
            ("claimIntent".into(), V::Object(claim.clone())),
        ]);
        message
            .fields
            .insert("delivery_state".into(), text("QUEUED"));
        message.fields.insert("outcome".into(), V::Null);
        let mut changes = vec![
            recovery_fence(work),
            AuditedChange::Replace {
                collection: "recovery-work-scope".into(),
                record: scope,
            },
            AuditedChange::Insert {
                collection: "recovery-dispatch-claims".into(),
                record: InsertRecord {
                    id: next.attempt_id.clone(),
                    fields: claim,
                },
            },
            AuditedChange::Delete {
                collection: "tasks-messages-recovery".into(),
                id: row.id.clone(),
                version: row.version,
            },
        ];
        wefton_messages::request::release_to_queue(
            store,
            &lock,
            message,
            super::super::stall_dispatch::epoch_ms(self.clock.now()),
            &mut changes,
        )?;
        if let Some(id) = field(row, "dispatch_id") {
            let (stored, mut snapshot) = self
                .dispatch_for_restart(store, turn, id)?
                .ok_or_else(stale)?;
            let dispatch = &mut snapshot.dispatch;
            dispatch.phase = DispatchPhase::Claimed;
            dispatch.generation = dispatch.generation.checked_add(1).ok_or_else(stale)?;
            changes.push(stall_zero::replace(DISPATCHES, &stored, &snapshot)?);
        }
        let id = format!("restart:{}", work.attempt_id);
        let fields = std::collections::BTreeMap::from([
            ("work".into(), text(&turn.message)),
            ("action".into(), text("restart")),
            ("reason".into(), text("recovery_restarted")),
            ("recoveryId".into(), text(recovery)),
            ("oldAttempt".into(), text(&work.attempt_id)),
            ("newAttempt".into(), text(&next.attempt_id)),
            ("oldEpoch".into(), number(work.owner_epoch)),
            ("epoch".into(), number(next.owner_epoch)),
            ("resource".into(), text(&key)),
            ("evidenceRef".into(), text(&row.id)),
        ]);
        let audits = ["recovery.decision", "recovery.restart", "recovery.fence"]
            .into_iter()
            .map(|action| recovery_audit(action, &id, project, fields.clone()))
            .collect::<Result<Vec<_>, _>>()?;
        let mut decision = fields;
        decision.insert("intent".into(), V::Object(row.fields.clone()));
        changes.push(AuditedChange::Insert {
            collection: "recovery-decisions".into(),
            record: InsertRecord {
                id,
                fields: decision,
            },
        });
        store.commit_audited_at_head(&changes, &audits)?;
        lock.release()
    }

    /// Re-enter normal host authorization and admission only after the old
    /// lifecycle lock has been released and the successor claim committed.
    pub fn launch(
        &self,
        turn: &Interrupted,
        result: &mut RecoveryReconcileResult,
    ) -> Result<(), WeftonError> {
        let Some(item) = result
            .items
            .iter_mut()
            .find(|i| i.reason_code == "recovery_restart_pending")
        else {
            return Ok(());
        };
        let work = &turn.work;
        let store = self.state.project_store(self.project()?)?;
        let next =
            reserved(store, &work.project_id, &work.agent_id, &work.run_id)?.ok_or_else(stale)?;
        if next.predecessor_attempt_id.as_ref() != Some(&work.attempt_id) {
            return Err(stale());
        }
        let saved = run_context::load_project(store, &work.project_id, &work.session_id)?;
        if saved.agent_id != work.agent_id
            || saved.runtime_plugin_id != work.runtime_id
            || saved.ignore_quota
        {
            return Err(stale());
        }
        // The successor fence is durable. Only the exact unsent predecessor
        // can now have its admission refunded before fresh budget checks.
        let lock = ProjectLock::acquire(self.state.store(), &work.project_id)?;
        let attempts = wefton_usage::budget::attempts_for_message_with_held_lock(
            &lock,
            store,
            &work.project_id,
            &work.runtime_id,
            &work.agent_id,
            &turn.message,
        )?;
        let entry = attempts
            .iter()
            .find(|a| {
                a.work == *work
                    && a.state == wefton_usage::budget::AttemptState::New
                    && !a.reconciled
            })
            .ok_or_else(stale)?;
        lock.release()?;
        self.services.refund_start_failure(
            &TurnReservationRequest {
                project_id: work.project_id.clone(),
                runtime_plugin_id: work.runtime_id.clone(),
                agent_id: work.agent_id.clone(),
                message_id: turn.message.clone(),
                attempt: entry.key.attempt,
                now: self.clock.now(),
            },
            field(&turn.row, "reservation_id").ok_or_else(stale)?,
        )?;
        let flags = stall_zero::ModelFlags::from_record(&turn.row);
        let request = SessionHostRequest {
            agent: work.agent_id.clone(),
            project: Some(work.project_id.clone()),
            actor: Some(saved.actor),
            model: flags.model,
            effort: flags.effort,
            run_id: Some(work.run_id.clone()),
            write: false,
            fresh: true,
            once: true,
            ignore_quota: false,
            poll_ms: None,
            max_hops: None,
            idle_exit_ms: None,
            instructions: None,
            no_instructions: turn.row.fields.get("no_instructions") == Some(&V::Bool(true)),
            context: None,
            operation_budget_ms: None,
            data_dir: Some(self.root.into()),
        };
        let launched = if let Some(id) = field(&turn.row, "dispatch_id") {
            self.services.run_host_dispatch(&request, id)
        } else {
            self.services.run_host(&request)
        };
        match launched {
            Ok(_) => {
                item.reason_code = "recovery_restarted".into();
                item.disposition = Some(RecoveryDisposition::Restarted);
            }
            Err(error) if super::super::model_retirement::named_refusal_recorded(&error) => {
                use wefton_contracts::platform_recovery_records::UnableToContinueReason;
                item.reason_code = "named_model_refused".into();
                item.disposition = Some(RecoveryDisposition::UnableToContinue(
                    UnableToContinueReason::PermanentFailure,
                ));
            }
            Err(error) => return Err(error),
        }
        item.attempt_ref = Some(next.attempt_id);
        item.human_action_key = None;
        result.status = RecoveryReconcileStatus::Complete;
        Ok(())
    }
}

fn message_for_restart(
    store: &dyn StorePort,
    turn: &Interrupted,
) -> Result<Option<StoredRecord>, WeftonError> {
    let work = &turn.work;
    Ok(store.get("messages", &turn.message)?.filter(|m| {
        Some(m.version) == unsigned(&turn.row, "message_version")
            && field(m, "delivery_state") == Some("ROUTED")
            && field(m, "project_id") == Some(&work.project_id)
            && field(m, "to") == Some(&work.agent_id)
    }))
}

pub(in crate::session_command) fn reserved(
    store: &dyn StorePort,
    project: &str,
    agent: &str,
    run: &str,
) -> Result<Option<WorkIdentity>, WeftonError> {
    crate::sessions::recovery_identity::ensure_run_available(store, project, agent, run)?;
    let Some(scope) = store.get("recovery_work_scope", &format!("{project}/{agent}/{run}"))? else {
        return Ok(None);
    };
    let Some(id) = field(&scope, "activeAttemptId") else {
        return Ok(None);
    };
    let Some(claim) = store.get("recovery_dispatch_claims", id)? else {
        return Ok(None);
    };
    let Some(work) = decode_claim(&claim).filter(|w| w.predecessor_attempt_id.is_some()) else {
        return Ok(None);
    };
    if work.project_id != project
        || work.agent_id != agent
        || work.run_id != run
        || !verify_claimed_work(&work, store)?
    {
        return Err(stale());
    }
    if store.get(JOURNAL, &format!("dispatch:{id}"))?.is_some() {
        return Ok(None);
    }
    let [message] = work.request_message_ids.as_slice() else {
        return Err(stale());
    };
    let old = work.predecessor_attempt_id.as_deref().ok_or_else(stale)?;
    let decision = store
        .get("recovery-decisions", &format!("restart:{old}"))?
        .ok_or_else(stale)?;
    if field(&decision, "newAttempt") != Some(id)
        || field(&decision, "work") != Some(message)
        || unsigned(&decision, "epoch") != Some(work.owner_epoch)
        || store
            .get(HOLDS, &format!("hold:{}:{message}", work.owner_epoch))?
            .is_some()
    {
        return Err(stale());
    }
    Ok(Some(work))
}

/// Release the unused successor together with the terminal message and its notice.
pub(in crate::session_command) fn refused_restart(
    store: &dyn StorePort,
    project: &str,
    agent: &str,
    run: &str,
    message: &str,
) -> Result<Option<AuditedChange>, WeftonError> {
    let Some(work) = reserved(store, project, agent, run)? else {
        return Ok(None);
    };
    if work.request_message_ids != [message] {
        return Err(stale());
    }
    let mut scope = store
        .get("recovery_work_scope", &format!("{project}/{agent}/{run}"))?
        .ok_or_else(stale)?;
    if field(&scope, "activeAttemptId") != Some(&work.attempt_id) {
        return Err(stale());
    }
    scope.fields.remove("claimIntent");
    scope.fields.insert("activeAttemptId".into(), V::Null);
    Ok(Some(AuditedChange::Replace {
        collection: "recovery_work_scope".into(),
        record: scope,
    }))
}
