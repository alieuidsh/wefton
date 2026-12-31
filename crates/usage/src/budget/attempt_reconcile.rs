use super::attempt_map::AttemptEntry;
use super::attempt_store::{self, OwnerEvidence};
use std::collections::BTreeMap;
use std::time::SystemTime;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::StorePort;

fn unavailable() -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "Budget reconciliation evidence is unavailable".into(),
        details: BTreeMap::from([(
            "reason".into(),
            JsonValue::String("budget_reconciliation_unavailable".into()),
        )]),
    }
}

#[derive(Clone, Copy)]
pub(super) enum Trigger {
    Reopen,
    Expiry,
    Reset,
}

pub(super) trait ReconcileSource {
    fn ensure_available(&self) -> Result<(), WeftonError>;
    fn evidence(&self, entry: &AttemptEntry) -> Result<OwnerEvidence, WeftonError>;
    fn current_epoch(&self, project: &str, runtime: &str) -> Result<u64, WeftonError>;
}

pub(super) struct Unavailable;
impl ReconcileSource for Unavailable {
    fn ensure_available(&self) -> Result<(), WeftonError> {
        Err(unavailable())
    }
    fn evidence(&self, _: &AttemptEntry) -> Result<OwnerEvidence, WeftonError> {
        Err(unavailable())
    }
    fn current_epoch(&self, _: &str, _: &str) -> Result<u64, WeftonError> {
        Err(unavailable())
    }
}

#[derive(Debug)]
pub(crate) struct RecoveryProof {
    project: String,
    runtime: String,
}
impl super::attempt_proof::Completeness for RecoveryProof {
    fn complete(&self, project: &str, runtime: &str) -> Result<bool, WeftonError> {
        Ok(self.project == project && self.runtime == runtime)
    }
}
#[rustfmt::skip]
pub(crate) fn require_complete_held(lock: &wefton_state_ports::store::project_lock::ProjectLock, store: &dyn StorePort, project: &str, runtime: &str, epoch: u64, admitted: &super::attempt_map::AttemptKey) -> Result<RecoveryProof, WeftonError> {
    attempt_store::check_lock(lock, project)?;
    for row in store.list("budget-attempt-map", &|_| true)? {
        let entry = attempt_store::decode(&row)?;
        // The admission's own unsent predecessors are settled as stale by the
        // bind below under this same lock: a retry that keeps its run (a
        // review does) must not be refused by the attempt it replaces. Only
        // what the bind settles is excused; a sent attempt still refuses.
        if entry.key.project == project && entry.key.runtime == runtime && entry.key.agent == admitted.agent && entry.key.message == admitted.message && entry.key.attempt < admitted.attempt && entry.state == super::attempt_map::AttemptState::New && !entry.reconciled {
            continue;
        }
        if entry.key.project == project && entry.key.runtime == runtime && entry.epoch < epoch && (!entry.reconciled || !matches!(entry.state, super::attempt_map::AttemptState::Settled | super::attempt_map::AttemptState::NotSent)) {
            return Err(WeftonError { code: ErrorCode::Conflict, message: "Budget recovery is incomplete".into(), details: BTreeMap::from([("reason".into(), JsonValue::String("recovery_incomplete".into()))]) });
        }
    }
    Ok(RecoveryProof { project: project.into(), runtime: runtime.into() })
}

pub(super) fn reconcile(
    store: &dyn StorePort,
    project: &str,
    now: SystemTime,
    _trigger: Trigger,
    source: &dyn ReconcileSource,
) -> Result<(), WeftonError> {
    source.ensure_available()?;
    let entries = attempt_store::with_lock(store, project, || {
        let mut result = Vec::new();
        for row in store.list("budget-attempt-map", &|_| true)? {
            let entry = attempt_store::decode(&row)?;
            if entry.key.project == project {
                result.push(entry);
            }
        }
        Ok(result)
    })?;
    for entry in entries {
        let proof = source.evidence(&entry)?;
        if proof.entry.key != entry.key || proof.entry.work != entry.work {
            return Err(unavailable());
        }
        let epoch = source.current_epoch(project, &entry.key.runtime)?;
        let updated = attempt_store::reconcile_if_current(store, &entry, &proof)?;
        attempt_store::prune_one(store, &updated.key, now, epoch)?;
    }
    Ok(())
}
