//! Dispatch evidence for interrupted turns. Only the transition to sending
//! authorizes a provider call. A missing acknowledgement never undoes it.
use super::{SessionCoordinator, host_admission::Ready, turn_context};
use crate::sessions::{recovery_identity::verify_claimed_work, recovery_provider::refusal};
use crate::turn_dispatch::SendClaimGuard;
use std::sync::Arc;
use wefton_contracts::{
    platform_recovery_records::EffectEvidence, platform_tree_records::WorkIdentity,
    stall_zero::DispatchClaimV1,
};
use wefton_feature_ports::{plugins::PluginService, sessions::SessionHostRequest};
use wefton_foundation::core_error::{JsonNumber, JsonValue as V, WeftonError};
use wefton_messages::tasks_messages::recovery_journal::{
    DispatchIntent, commit_dispatch_intent, record_effect_with, recovery_journal,
};
use wefton_state_ports::store::{StatePorts, StoredRecord, project_lock::ProjectLock};

const JOURNAL: &str = "tasks_messages_recovery";

fn text(s: &str) -> V {
    V::String(s.into())
}
fn number(n: u64) -> V {
    V::Number(JsonNumber::Unsigned(n))
}
fn field<'a>(row: &'a StoredRecord, key: &str) -> Option<&'a str> {
    match row.fields.get(key)? {
        V::String(s) => Some(s),
        _ => None,
    }
}

#[derive(Clone)]
pub(super) struct Dispatch {
    direct: bool,
    state: Arc<dyn StatePorts>,
    work: WorkIdentity,
}

#[derive(PartialEq, Eq)]
pub(super) enum DispatchOutcome {
    Unresolved,
    HandledWithoutReply,
    StoppedWithoutReply,
    ReplySettled,
}

impl Dispatch {
    pub(super) fn begin(
        coordinator: &SessionCoordinator,
        ready: &Ready,
        request: &SessionHostRequest,
        claim: Option<&DispatchClaimV1>,
        record: &crate::continuity::RuntimeSessionRecord,
    ) -> Result<Self, WeftonError> {
        let work = &ready.admitted.work;
        let state = &coordinator._store;
        let missing = || refusal("recovery_evidence_missing");
        let [message] = work.request_message_ids.as_slice() else {
            return Err(missing());
        };
        let manifest = coordinator
            ._services
            .manifest_inventory()
            .unwrap_or_default()
            .into_iter()
            .find(|entry| {
                entry.id == work.runtime_id
                    && entry.state == wefton_contracts::proto_vocab::PluginState::Ready
            });
        let lock = ProjectLock::acquire(state.store(), &work.project_id)?;
        let store = state.project_store(&work.project_id)?;
        // Match host_retained::attach. Only a backend paired with a planner
        // owns the claim before the turn reaches the dispatch boundary.
        // The stand-in skips retained attach, so it claims here like a
        // harness fixture transport. Test builds only.
        let retained =
            coordinator._retained_backend.is_some() && coordinator._retained_planner.is_some();
        #[cfg(feature = "test-runtime")]
        let retained =
            retained && work.runtime_id != wefton_contracts::runtime_roles::TEST_STUB_RUNTIME_ID;
        if !verify_claimed_work(work, store)?
            && (retained
                || crate::sessions::recovery_identity::claim_work(work, store)?.status
                    != wefton_contracts::platform_tree_records::WorkClaimStatus::Claimed)
        {
            return Err(refusal("claim_lost"));
        }
        crate::sessions::recovery_identity::ensure_run_available(
            store,
            &work.project_id,
            &work.agent_id,
            &work.run_id,
        )?;
        let id = format!("dispatch:{}", work.attempt_id);
        if store.get(JOURNAL, &id)?.is_some() {
            return Err(refusal("recovery_effect_uncertain"));
        }
        let journal = recovery_journal(state.clone()).scoped(&work.project_id)?;
        commit_dispatch_intent(
            &journal,
            &DispatchIntent {
                message_id: message.clone(),
                request_id: work.request_id.clone(),
                run_id: work.run_id.clone(),
                turn_id: work.turn_id.clone().ok_or_else(missing)?,
                attempt_id: work.attempt_id.clone(),
                owner_epoch: work.owner_epoch,
                revisions: vec![],
                effect: EffectEvidence::NotSent,
                requested: if ready.model_choice.from_ask {
                    // Named asks already have their own durable request.
                    Default::default()
                } else {
                    ready.model_choice.flags.clone()
                },
            },
        )?;
        // An interruption before the launch snapshot is durable leaves an
        // incomplete intent. Such a row cannot authorize a restart.
        let row = store.get(JOURNAL, &id)?.ok_or_else(missing)?;
        let message_version = store.get("messages", message)?.map(|m| m.version);
        let wall = super::stall_dispatch::epoch_ms(coordinator._clock.now());
        store.update(JOURNAL, &id, Some(row.version), &mut |row| {
            row.fields.extend([
                ("session_id".into(), text(&work.session_id)),
                (
                    "reservation_id".into(),
                    text(ready.admitted.admission.reservation_id()),
                ),
                ("agent_id".into(), text(&work.agent_id)),
                ("transport".into(), text(&record.transport)),
                (
                    "instructions_digest".into(),
                    text(&record.instructions_digest),
                ),
                ("no_instructions".into(), V::Bool(request.no_instructions)),
                (
                    "clock".into(),
                    V::Object(turn_context::clock_fields(&ready.clock)),
                ),
                ("last_wall".into(), number(wall)),
                (
                    "model".into(),
                    record.model.as_deref().map_or(V::Null, text),
                ),
                (
                    "effort".into(),
                    record.effort.as_deref().map_or(V::Null, text),
                ),
                (
                    "plugin".into(),
                    record.plugin_version.as_deref().map_or(V::Null, text),
                ),
                ("cwd".into(), record.cwd.to_str().map_or(V::Null, text)),
                (
                    "write".into(),
                    V::Bool(
                        record.write_access
                            == wefton_execution_ports::transport::RuntimeWriteAccess::Write,
                    ),
                ),
                (
                    "message_version".into(),
                    message_version.map_or(V::Null, number),
                ),
                (
                    "replay_safe".into(),
                    V::Bool(
                        claim.is_none_or(|c| {
                            c.dispatch.grant_requirement.is_none()
                                && c.dispatch.message_id.as_ref() == Some(message)
                        }) && work.predecessor_attempt_id.is_none()
                            && !request.write
                            && !request.ignore_quota
                            && request.instructions.is_none()
                            && request.context.is_none()
                            && ready.review.is_none()
                            && ready.admitted.account_login_ref.is_none(),
                    ),
                ),
            ]);
            if let Some(entry) = &manifest {
                row.fields
                    .insert("runtime_version".into(), text(&entry.plugin_version));
                row.fields.insert(
                    "probe_date".into(),
                    entry.report_tested_at.as_deref().map_or(V::Null, text),
                );
                row.fields.insert("evidence".into(), text(&entry.digest));
            }
            if let Some(c) = claim {
                row.fields
                    .insert("dispatch_id".into(), text(&c.dispatch.dispatch_id));
                row.fields
                    .insert("generation".into(), number(c.dispatch.generation));
            }
            Ok(None)
        })?;
        lock.release()?;
        Ok(Self {
            direct: !retained,
            state: state.clone(),
            work: work.clone(),
        })
    }

    fn advance(
        &self,
        from: &str,
        effect: EffectEvidence,
        assignment: Option<(&str, u64)>,
    ) -> Result<(), WeftonError> {
        let work = &self.work;
        let lock = ProjectLock::acquire(self.state.store(), &work.project_id)?;
        let store = self.state.project_store(&work.project_id)?;
        let row = store
            .get(JOURNAL, &format!("dispatch:{}", work.attempt_id))?
            .ok_or_else(|| refusal("recovery_evidence_missing"))?;
        if field(&row, "send_state") != Some(from) || !verify_claimed_work(work, store)? {
            return Err(refusal("claim_lost"));
        }
        crate::sessions::recovery_identity::ensure_run_available(
            store,
            &work.project_id,
            &work.agent_id,
            &work.run_id,
        )?;
        let journal = recovery_journal(self.state.clone()).scoped(&work.project_id)?;
        for attempt in 0..4 {
            let change = match assignment {
                Some((task, epoch)) => store.get("tasks", task)?.and_then(|row| {
                    wefton_state_ports::reminders::accepted(row, &work.agent_id, epoch)
                }),
                None if from == "intent" => work
                    .task_ids
                    .first()
                    .map(|id| {
                        let task = store
                            .get("tasks", id)?
                            .ok_or_else(|| refusal("claim_lost"))?;
                        wefton_messages::task_lifecycle::charge_turn_budget(
                            self.state.store(),
                            &work.project_id,
                            task,
                            &work.agent_id,
                        )
                    })
                    .transpose()?,
                None => None,
            };
            match record_effect_with(&journal, &work.attempt_id, effect.clone(), change) {
                Ok(_) => return lock.release(),
                Err(error)
                    if error.code == wefton_foundation::core_error::ErrorCode::Conflict
                        && attempt < 3 => {}
                Err(error) => return Err(error),
            }
        }
        unreachable!("the final attempt returns")
    }

    // Handled turns release their work claim and retain their dispatch
    // evidence. Keep unresolved retained work available to recovery.
    pub(super) fn finish(&self, outcome: DispatchOutcome) -> Result<(), WeftonError> {
        if !self.direct && outcome == DispatchOutcome::Unresolved {
            return Ok(());
        }
        let work = &self.work;
        let lock = ProjectLock::acquire(self.state.store(), &work.project_id)?;
        let store = self.state.project_store(&work.project_id)?;
        use wefton_state_ports::store::AuditedChange;
        let key = format!("{}/{}/{}", work.project_id, work.agent_id, work.run_id);
        let lost = || refusal("claim_lost");
        let mut scope = store.get("recovery_work_scope", &key)?.ok_or_else(lost)?;
        if !verify_claimed_work(work, store)? {
            return Err(lost());
        }
        crate::sessions::recovery_identity::ensure_run_available(
            store,
            &work.project_id,
            &work.agent_id,
            &work.run_id,
        )?;
        // Keep the immutable claim as evidence. The versioned scope update
        // disarms just this attempt and cannot release a successor.
        scope.fields.remove("claimIntent");
        scope.fields.insert("activeAttemptId".into(), V::Null);
        let mut changes = vec![AuditedChange::Replace {
            collection: "recovery_work_scope".into(),
            record: scope,
        }];
        if outcome != DispatchOutcome::Unresolved {
            let id = format!("dispatch:{}", work.attempt_id);
            let mut row = store.get(JOURNAL, &id)?.ok_or_else(lost)?;
            let send_state = field(&row, "send_state");
            // Verified cleanup does not settle a send of uncertain effect.
            if outcome == DispatchOutcome::StoppedWithoutReply
                && !matches!(send_state, Some("intent" | "accepted"))
            {
                return lock.release();
            }
            // A quota refusal may requeue the message and needs its original
            // budget binding for retry. Completed or accepted terminal work
            // keeps its charge and releases the attempt for budget reset.
            if outcome == DispatchOutcome::ReplySettled
                || (outcome == DispatchOutcome::StoppedWithoutReply
                    && send_state == Some("accepted"))
            {
                changes.extend(wefton_usage::budget::prepare_attempt_resolution(
                    &lock, store, work, false,
                )?);
            }
            row.fields.insert("settled".into(), V::Bool(true));
            changes.push(AuditedChange::Replace {
                collection: JOURNAL.into(),
                record: row,
            });
        }
        store.commit_batch(&changes)?;
        lock.release()
    }

    pub(super) fn guard(
        &self,
        inner: Box<dyn SendClaimGuard>,
        assignment: Option<(String, u64)>,
    ) -> Box<dyn SendClaimGuard> {
        Box::new(Guard {
            inner,
            dispatch: self.clone(),
            assignment,
        })
    }
}

struct Guard {
    inner: Box<dyn SendClaimGuard>,
    dispatch: Dispatch,
    assignment: Option<(String, u64)>,
}
impl SendClaimGuard for Guard {
    fn check_retry(&self) -> Result<(), WeftonError> {
        wefton_state_ports::effects::with_turn_start(self.dispatch.state.store(), || {
            self.inner.check_retry()
        })
    }
    fn claim(&self, boundary: &std::sync::atomic::AtomicU8) -> Result<bool, WeftonError> {
        // One start point for fresh, resumed and recovered sessions. Both
        // the cancellation fence and durable intent -> sending transition
        // precede unlock. An already claimed send may finish after a pause.
        wefton_state_ports::effects::with_turn_start(self.dispatch.state.store(), || {
            if !self.inner.claim(boundary)? {
                return Ok(false);
            }
            self.dispatch
                .advance("intent", EffectEvidence::Unknown, None)?;
            Ok(true)
        })
    }
    fn accepted(&self, runtime_ref: &str) -> Result<(), WeftonError> {
        self.dispatch.advance(
            "sending",
            EffectEvidence::Accepted,
            self.assignment
                .as_ref()
                .map(|(id, epoch)| (id.as_str(), *epoch)),
        )?;
        self.inner.accepted(runtime_ref)
    }
}

mod pass;
pub use pass::{Interrupted, RecoveryPass};
pub(super) use pass::{refused_restart, reserved};
mod release;
pub use release::prepare_release;

pub(super) fn released_message(
    store: &dyn wefton_state_ports::store::StorePort,
    id: &str,
) -> Result<bool, WeftonError> {
    Ok(store.get("messages", id)?.is_some_and(|row| {
        field(&row, "releaseId").is_some()
            && matches!(
                field(&row, "delivery_state"),
                Some("ACKNOWLEDGED" | "WITHDRAWN")
            )
    }))
}

// A reserved message remains queued until launch. It must not be routed
// under a different run while its own attempt awaits a human decision.
pub(super) fn ensure_message_available(
    store: &dyn wefton_state_ports::store::StorePort,
    message: &str,
) -> Result<(), WeftonError> {
    if !store
        .list(crate::sessions::recovery_provider::HOLDS, &|row| {
            field(row, "work") == Some(message) && field(row, "outcome").is_none()
        })?
        .is_empty()
    {
        return Err(refusal("recovery_run_held"));
    }
    Ok(())
}
