use super::*;

pub(super) struct CancelPermit {
    pub(super) prior_revision: u64,
    pub(super) result_revision: u64,
    pub(super) replay: bool,
}

pub(super) fn cancel_revision(
    store: &dyn StorePort,
    previous: &TurnContextRecord,
    permit: &CancelPermit,
) -> Result<TurnContextRecord, WeftonError> {
    let id = key(
        &previous.project_id,
        &previous.session_id,
        &previous.turn_id,
    );
    let row = store
        .get(COLLECTION, &id)?
        .ok_or_else(|| err(ErrorCode::Unsupported, "cancel_revision"))?;
    let actual = decode(&row)?;
    let result = permit
        .prior_revision
        .checked_add(1)
        .ok_or_else(|| conflict("turn_cancel_revision_overflow"))?;
    if permit.result_revision != result {
        return Err(err(ErrorCode::IntegrityFailure, "cancel_revision"));
    }
    if permit.replay {
        if actual.cancel_revision < result {
            return Err(conflict("turn_context_revision_changed"));
        }
        return Ok(actual);
    }
    if &actual != previous || actual.cancel_revision != permit.prior_revision {
        return Err(conflict("turn_context_revision_changed"));
    }
    let mut change = |row: &mut StoredRecord| {
        if decode(row)? != *previous {
            return Err(conflict("turn_context_revision_changed"));
        }
        row.fields.insert("cancel_revision".into(), n(result));
        Ok(None)
    };
    match store.update(COLLECTION, &id, Some(previous.record_revision), &mut change) {
        Ok(commit) => decode(&commit.value),
        Err(error) if error.code == ErrorCode::Conflict => {
            Err(conflict("turn_context_revision_changed"))
        }
        Err(error) => Err(error),
    }
}

pub(super) struct ContextClaimGuard {
    pub(super) lock_store: std::sync::Arc<dyn StorePort>,
    pub(super) context_store: std::sync::Arc<dyn StorePort>,
    pub(super) snapshot: TurnContextRecord,
}

struct BorrowedClaim<'a> {
    lock_store: &'a dyn StorePort,
    context_store: &'a dyn StorePort,
    snapshot: &'a TurnContextRecord,
}

impl ContextClaimGuard {
    fn borrowed(&self) -> BorrowedClaim<'_> {
        BorrowedClaim {
            lock_store: self.lock_store.as_ref(),
            context_store: self.context_store.as_ref(),
            snapshot: &self.snapshot,
        }
    }
}

impl crate::turn_dispatch::SendClaimGuard for ContextClaimGuard {
    fn check_retry(&self) -> Result<(), WeftonError> {
        self.borrowed().check_retry()
    }
    fn claim(&self, boundary: &std::sync::atomic::AtomicU8) -> Result<bool, WeftonError> {
        self.borrowed().claim(boundary)
    }
    fn accepted(&self, runtime_ref: &str) -> Result<(), WeftonError> {
        self.borrowed().accepted(runtime_ref)
    }
}

pub(super) struct StateClaimGuard {
    pub(super) state: std::sync::Arc<dyn wefton_state_ports::store::StatePorts>,
    pub(super) snapshot: TurnContextRecord,
}
impl StateClaimGuard {
    fn borrowed(&self) -> Result<BorrowedClaim<'_>, WeftonError> {
        Ok(BorrowedClaim {
            lock_store: self.state.store(),
            context_store: self.state.project_store(&self.snapshot.project_id)?,
            snapshot: &self.snapshot,
        })
    }
}
impl crate::turn_dispatch::SendClaimGuard for StateClaimGuard {
    fn check_retry(&self) -> Result<(), WeftonError> {
        self.borrowed()?.check_retry()
    }
    fn claim(&self, boundary: &std::sync::atomic::AtomicU8) -> Result<bool, WeftonError> {
        match self.borrowed() {
            Ok(store) => store.claim(boundary),
            Err(mut error) => {
                if boundary
                    .compare_exchange(
                        0,
                        2,
                        std::sync::atomic::Ordering::AcqRel,
                        std::sync::atomic::Ordering::Acquire,
                    )
                    .is_err()
                {
                    return Ok(false);
                }
                error.details.insert("send_state".into(), s("unknown"));
                Err(error)
            }
        }
    }
    fn accepted(&self, runtime_ref: &str) -> Result<(), WeftonError> {
        self.borrowed()?.accepted(runtime_ref)
    }
}

impl BorrowedClaim<'_> {
    fn check_retry(&self) -> Result<(), WeftonError> {
        let _lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(
            self.lock_store,
            &self.snapshot.project_id,
        )?;
        let id = key(
            &self.snapshot.project_id,
            &self.snapshot.session_id,
            &self.snapshot.turn_id,
        );
        let row = self
            .context_store
            .get(COLLECTION, &id)?
            .ok_or_else(|| err(ErrorCode::Unsupported, "attempt"))?;
        let current = decode(&row)?;
        if current.record_revision != self.snapshot.record_revision
            || current.work_attempt_id != self.snapshot.work_attempt_id
            || current.attempt != self.snapshot.attempt
            || current.cancel_revision != self.snapshot.cancel_revision
        {
            return Err(conflict("turn_cancel_revision_changed"));
        }
        Ok(())
    }
    fn accepted(&self, runtime_ref: &str) -> Result<(), WeftonError> {
        let lock = crate::continuity::acquire_project_lock(
            self.lock_store,
            Some(&self.snapshot.project_id),
        )?;
        let result = crate::session_command::dispatch_evidence::mark_dispatched(
            self.context_store,
            &self.snapshot.session_id,
            &self.snapshot.turn_id,
            self.snapshot.attempt,
            runtime_ref,
        );
        let released = lock.release();
        result?;
        released
    }
    fn claim(&self, boundary: &std::sync::atomic::AtomicU8) -> Result<bool, WeftonError> {
        use std::sync::atomic::Ordering;
        let project = &self.snapshot.project_id;
        if project.contains(['/', '\\']) || project == "." || project == ".." {
            return Err(err(ErrorCode::IntegrityFailure, "project_id"));
        }
        let _lock = wefton_state_ports::store::project_lock::ProjectLock::acquire(
            self.lock_store,
            project,
        )?;
        let id = key(project, &self.snapshot.session_id, &self.snapshot.turn_id);
        let check = (|| {
            let row = self
                .context_store
                .get(COLLECTION, &id)?
                .ok_or_else(|| err(ErrorCode::Unsupported, "attempt"))?;
            let current = decode(&row)?;
            if current.record_revision != self.snapshot.record_revision
                || current.work_attempt_id != self.snapshot.work_attempt_id
                || current.attempt != self.snapshot.attempt
                || current.cancel_revision != self.snapshot.cancel_revision
            {
                return Err(WeftonError {
                    code: ErrorCode::Conflict,
                    message: "Turn cancellation revision changed".into(),
                    details: BTreeMap::from([("reason".into(), s("turn_cancel_revision_changed"))]),
                });
            }
            Ok(())
        })();
        if let Err(mut error) = check {
            if boundary
                .compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return Ok(false);
            }
            error.details.insert("send_state".into(), s("not_sent"));
            return Err(error);
        }
        if let Err(mut error) = crate::session_command::dispatch_evidence::mark_sending(
            self.context_store,
            &self.snapshot.session_id,
            &self.snapshot.turn_id,
            self.snapshot.attempt,
        ) {
            if boundary
                .compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return Ok(false);
            }
            error.details.insert("send_state".into(), s("unknown"));
            return Err(error);
        }
        Ok(boundary
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok())
    }
}
