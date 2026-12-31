use super::*;
use crate::session_command::turn_invocation::TurnInvocation;
use std::sync::Arc;

pub(super) fn from_snapshot(
    snapshot: TurnContextRecord,
    work: WorkIdentity,
    launch_mode: wefton_execution_ports::transport::RuntimeWriteAccess,
    lock_store: Arc<dyn StorePort>,
    context_store: Arc<dyn StorePort>,
) -> Result<TurnInvocation, WeftonError> {
    if !identity_matches(&work, &snapshot) || work.attempt_id != snapshot.work_attempt_id {
        return Err(conflict("turn_work_identity_changed"));
    }
    let guard = super::cancel::ContextClaimGuard {
        lock_store,
        context_store,
        snapshot: snapshot.clone(),
    };
    Ok(TurnInvocation {
        session: snapshot.session_id,
        turn: snapshot.turn_id,
        message: snapshot.message_id,
        prompt_members: snapshot.prompt_message_ids,
        work,
        launch_mode,
        attempt: snapshot.attempt,
        operation_clock: snapshot.operation_clock,
        cancel_revision: snapshot.cancel_revision,
        guard: Box::new(guard),
    })
}

pub(super) fn from_host(
    snapshot: TurnContextRecord,
    work: WorkIdentity,
    launch_mode: wefton_execution_ports::transport::RuntimeWriteAccess,
    state: Arc<dyn wefton_state_ports::store::StatePorts>,
) -> Result<TurnInvocation, WeftonError> {
    if !identity_matches(&work, &snapshot) || work.attempt_id != snapshot.work_attempt_id {
        return Err(conflict("turn_work_identity_changed"));
    }
    let guard = super::cancel::StateClaimGuard {
        state,
        snapshot: snapshot.clone(),
    };
    Ok(TurnInvocation {
        session: snapshot.session_id,
        turn: snapshot.turn_id,
        message: snapshot.message_id,
        prompt_members: snapshot.prompt_message_ids,
        work,
        launch_mode,
        attempt: snapshot.attempt,
        operation_clock: snapshot.operation_clock,
        cancel_revision: snapshot.cancel_revision,
        guard: Box::new(guard),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU8;

    #[test]
    fn send_claim_persists_sending_and_replay_refuses() {
        let store = super::super::tests::FakeStore::default();
        let candidate = super::super::validate(super::super::tests::input()).unwrap();
        let id = super::super::key("p1", "s1", "t1");
        store
            .insert(
                COLLECTION,
                &InsertRecord {
                    id: id.clone(),
                    fields: fields(&candidate),
                },
            )
            .unwrap();
        let evidence = crate::session_command::dispatch_evidence::initial_change("s1", "t1", 1);
        store.commit_audited(&[evidence], &[]).unwrap();
        let snapshot = decode(&store.get(COLLECTION, &id).unwrap().unwrap()).unwrap();
        let invocation = from_snapshot(
            snapshot.clone(),
            super::super::tests::work("w1", None),
            wefton_execution_ports::transport::RuntimeWriteAccess::Read,
            Arc::new(store.clone()),
            Arc::new(store.clone()),
        )
        .unwrap();
        assert!(invocation.guard.claim(&AtomicU8::new(0)).unwrap());
        let retry = from_snapshot(
            snapshot,
            super::super::tests::work("w1", None),
            wefton_execution_ports::transport::RuntimeWriteAccess::Read,
            Arc::new(store.clone()),
            Arc::new(store.clone()),
        )
        .unwrap();
        let error = retry.guard.claim(&AtomicU8::new(0)).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&s("dispatch_outcome_unknown"))
        );
        assert_eq!(error.details.get("send_state"), Some(&s("unknown")));
        assert_eq!(
            invocation
                .guard
                .accepted("")
                .unwrap_err()
                .details
                .get("reason"),
            Some(&s("transport_accept_unconfirmed"))
        );
        invocation.guard.accepted("runtime-turn").unwrap();
        let error = retry.guard.claim(&AtomicU8::new(0)).unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&s("attempt_already_dispatched"))
        );
        assert_eq!(error.details.get("send_state"), Some(&s("unknown")));
    }

    #[test]
    fn snapshot_preserves_original_clock_and_guard_refuses_cancellation() {
        let store = super::super::tests::FakeStore::default();
        let candidate = super::super::validate(super::super::tests::input()).unwrap();
        let id = super::super::key("p1", "s1", "t1");
        store
            .insert(
                COLLECTION,
                &InsertRecord {
                    id: id.clone(),
                    fields: fields(&candidate),
                },
            )
            .unwrap();
        let snapshot = decode(&store.get(COLLECTION, &id).unwrap().unwrap()).unwrap();
        let bad = super::super::tests::work("other", None);
        assert_eq!(
            from_snapshot(
                snapshot.clone(),
                bad,
                wefton_execution_ports::transport::RuntimeWriteAccess::Read,
                Arc::new(store.clone()),
                Arc::new(store.clone())
            )
            .err()
            .unwrap()
            .details
            .get("reason"),
            Some(&s("turn_work_identity_changed"))
        );
        let work = super::super::tests::work("w1", None);
        let invocation = from_snapshot(
            snapshot.clone(),
            work,
            wefton_execution_ports::transport::RuntimeWriteAccess::Write,
            Arc::new(store.clone()),
            Arc::new(store.clone()),
        )
        .unwrap();
        assert_eq!(
            invocation.launch_mode,
            wefton_execution_ports::transport::RuntimeWriteAccess::Write
        );
        assert_eq!(invocation.operation_clock, snapshot.operation_clock);
        assert_eq!(invocation.prompt_members, vec!["m1", "m2"]);
        store
            .update(
                COLLECTION,
                &id,
                Some(snapshot.record_revision),
                &mut |row| {
                    row.fields
                        .insert("cancel_revision".into(), n(snapshot.cancel_revision + 1));
                    Ok(None)
                },
            )
            .unwrap();
        let error = invocation.guard.claim(&AtomicU8::new(0)).unwrap_err();
        assert_eq!(error.details.get("send_state"), Some(&s("not_sent")));
        assert_eq!(
            error.details.get("reason"),
            Some(&s("turn_cancel_revision_changed"))
        );
    }
}
