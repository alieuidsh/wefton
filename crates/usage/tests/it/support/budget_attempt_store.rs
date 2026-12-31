use super::*;
use std::sync::{Arc, Mutex};
use wefton_state_ports::store::{AdvisoryLock, DurableCommit, LockOptions, VersionedPatch};

#[derive(Clone, Default)]
struct Fake(
    Arc<Mutex<BTreeMap<String, StoredRecord>>>,
    Arc<Mutex<Option<StoredRecord>>>,
    Arc<std::sync::atomic::AtomicUsize>,
    Arc<std::sync::atomic::AtomicUsize>,
    Arc<std::sync::atomic::AtomicBool>,
);
struct Lock;
impl AdvisoryLock for Lock {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}
#[rustfmt::skip]
impl StorePort for Fake {
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> { if collection == "budget-attempt-notices" { return Ok(self.1.lock().unwrap().clone()); } Ok(self.0.lock().unwrap().get(id).cloned()) }
    fn list(&self, _: &str, predicate: &dyn Fn(&StoredRecord) -> bool) -> Result<Vec<StoredRecord>, WeftonError> { Ok(self.0.lock().unwrap().values().filter(|row| predicate(row)).cloned().collect()) }
    fn insert(&self, _: &str, record: &InsertRecord) -> Result<DurableCommit<StoredRecord>, WeftonError> { let mut rows = self.0.lock().unwrap(); if rows.contains_key(&record.id) { return Err(error(ErrorCode::Conflict, "duplicate")); } let row = StoredRecord { id: record.id.clone(), version: 1, fields: record.fields.clone() }; rows.insert(row.id.clone(), row.clone()); Ok(DurableCommit { value: row }) }
    fn update(&self, _: &str, id: &str, version: Option<u64>, f: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>) -> Result<DurableCommit<StoredRecord>, WeftonError> { let mut rows = self.0.lock().unwrap(); let row = rows.get_mut(id).unwrap(); assert_eq!(version, Some(row.version)); let replacement = f(row)?; if let Some(new) = replacement { *row = new; } row.version += 1; Ok(DurableCommit { value: row.clone() }) }
    fn delete(&self, _: &str, id: &str, version: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> { let mut rows = self.0.lock().unwrap(); assert_eq!(rows.get(id).map(|r| r.version), version); Ok(DurableCommit { value: rows.remove(id).is_some() }) }
    fn update_many(&self, _: &str, _: &[VersionedPatch]) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> { panic!("unexpected") }
    fn prune(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: bool) -> Result<Vec<String>, WeftonError> { panic!("unexpected") }
    fn archive_and_prune(&self, _: &str, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>) -> Result<DurableCommit<Vec<String>>, WeftonError> { panic!("unexpected") }
    fn acquire_file_lock(&self, path: &std::path::Path, _: &LockOptions) -> Result<Box<dyn AdvisoryLock>, WeftonError> { assert_eq!(path, std::path::Path::new("locks/project-p.lock")); let count = self.3.fetch_add(1, std::sync::atomic::Ordering::SeqCst); assert!(!self.4.load(std::sync::atomic::Ordering::SeqCst) || count == 0, "second lock acquisition"); Ok(Box::new(Lock)) }
    fn commit_audited(&self, changes: &[wefton_state_ports::store::AuditedChange], obligations: &[wefton_state_ports::store::AuditObligation]) -> Result<DurableCommit<()>, WeftonError> { assert_eq!(changes.len(), 1); assert_eq!(obligations.len(), 1); let wefton_state_ports::store::AuditedChange::Insert { record, .. } = &changes[0] else { panic!("unexpected") }; *self.1.lock().unwrap() = Some(StoredRecord { id: record.id.clone(), version: 1, fields: record.fields.clone() }); self.2.fetch_add(1, std::sync::atomic::Ordering::SeqCst); Ok(DurableCommit { value: () }) }
}
fn entry(message: String) -> AttemptEntry {
    AttemptEntry {
        key: AttemptKey {
            project: "p".into(),
            runtime: "r".into(),
            agent: "a".into(),
            message: message.clone(),
            attempt: 1,
        },
        work: super::super::attempt_map::test_work("p", "r", "a", &message, "work"),
        state: AttemptState::New,
        reconciled: false,
        epoch: 4,
        window_end: Some(UNIX_EPOCH + Duration::from_secs(100)),
    }
}
#[test]
fn reopen_reconcile_and_prune_observe_both_boundaries() {
    let store = Fake::default();
    let mut value = entry("m".into());
    let proof = |entry: &AttemptEntry, reconciliation| OwnerEvidence {
        entry: entry.clone(),
        reconciliation,
    };
    put(&store, &proof(&value, false)).unwrap();
    let reopened = store.clone();
    assert_eq!(put(&reopened, &proof(&value, false)).unwrap(), value);
    value.state = AttemptState::Unknown;
    put(&reopened, &proof(&value, false)).unwrap();
    assert!(
        !prune_one(
            &reopened,
            &value.key,
            UNIX_EPOCH + Duration::from_secs(101),
            5
        )
        .unwrap()
    );
    value.state = AttemptState::Settled;
    value.reconciled = true;
    assert!(put(&reopened, &proof(&value, false)).is_err());
    put(&reopened, &proof(&value, true)).unwrap();
    assert!(
        !prune_one(
            &reopened,
            &value.key,
            UNIX_EPOCH + Duration::from_secs(100),
            5
        )
        .unwrap()
    );
    assert!(
        !prune_one(
            &reopened,
            &value.key,
            UNIX_EPOCH + Duration::from_secs(101),
            4
        )
        .unwrap()
    );
    assert!(
        prune_one(
            &reopened,
            &value.key,
            UNIX_EPOCH + Duration::from_secs(101),
            5
        )
        .unwrap()
    );
    assert!(reopened.0.lock().unwrap().is_empty());
}
#[test]
fn capacity_blocks_new_identity_but_not_exact_replay() {
    let store = Fake::default();
    for i in 0..PROJECT_CAP {
        let value = entry(format!("m{i}"));
        let key = id(&value.key).unwrap();
        store.0.lock().unwrap().insert(
            key.clone(),
            StoredRecord {
                id: key,
                version: 1,
                fields: encode(&value).unwrap(),
            },
        );
    }
    let replay = entry("m0".into());
    assert_eq!(
        put(
            &store,
            &OwnerEvidence {
                entry: replay.clone(),
                reconciliation: false
            }
        )
        .unwrap(),
        replay
    );
    let other = entry("overflow".into());
    let error = put(
        &store,
        &OwnerEvidence {
            entry: other,
            reconciliation: false,
        },
    )
    .unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&V::String("budget_attempt_map_full".into()))
    );
    assert_eq!(store.0.lock().unwrap().len(), PROJECT_CAP);
}

#[test]
fn full_map_audits_one_notice_and_relays_on_replay() {
    let store = Fake::default();
    for i in 0..PROJECT_CAP {
        let value = entry(format!("m{i}"));
        let key = id(&value.key).unwrap();
        store.0.lock().unwrap().insert(
            key.clone(),
            StoredRecord {
                id: key,
                version: 1,
                fields: encode(&value).unwrap(),
            },
        );
    }
    let held = wefton_foundation::redact::held_value_registry();
    let mut relay_count = 0;
    let mut relay = || {
        relay_count += 1;
        Ok(())
    };
    let mut notice = FullNotice {
        actor: "agent:a",
        after_seq: 0,
        held: &held,
        relay: &mut relay,
    };
    for _ in 0..2 {
        let proof = OwnerEvidence {
            entry: entry("overflow".into()),
            reconciliation: false,
        };
        let err = put_with_notice(&store, &proof, &mut notice).unwrap_err();
        assert_eq!(
            err.details.get("reason"),
            Some(&V::String("budget_attempt_map_full".into())),
            "{err:?}"
        );
    }
    assert_eq!(store.2.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(relay_count, 2);
}

#[test]
fn lifecycle_reconciliation_requires_owner_and_preserves_unresolved() {
    use super::super::attempt_reconcile::{ReconcileSource, Trigger, Unavailable, reconcile};
    struct Source {
        settle: bool,
        epoch: u64,
    }
    impl ReconcileSource for Source {
        fn ensure_available(&self) -> Result<(), WeftonError> {
            Ok(())
        }
        fn evidence(&self, old: &AttemptEntry) -> Result<OwnerEvidence, WeftonError> {
            let mut entry = old.clone();
            if self.settle {
                entry.state = AttemptState::Settled;
                entry.reconciled = true;
            }
            Ok(OwnerEvidence {
                entry,
                reconciliation: self.settle,
            })
        }
        fn current_epoch(&self, _: &str, _: &str) -> Result<u64, WeftonError> {
            Ok(self.epoch)
        }
    }
    let store = Fake::default();
    let mut entry = entry("m".into());
    put(
        &store,
        &OwnerEvidence {
            entry: entry.clone(),
            reconciliation: false,
        },
    )
    .unwrap();
    entry.state = AttemptState::Unknown;
    put(
        &store,
        &OwnerEvidence {
            entry: entry.clone(),
            reconciliation: false,
        },
    )
    .unwrap();
    let now = UNIX_EPOCH + Duration::from_secs(101);
    assert_eq!(
        reconcile(&store, "p", now, Trigger::Reopen, &Unavailable)
            .unwrap_err()
            .details
            .get("reason"),
        Some(&V::String("budget_reconciliation_unavailable".into()))
    );
    reconcile(
        &store.clone(),
        "p",
        now,
        Trigger::Reopen,
        &Source {
            settle: false,
            epoch: 5,
        },
    )
    .unwrap();
    assert_eq!(store.0.lock().unwrap().len(), 1);
    reconcile(
        &store,
        "p",
        now,
        Trigger::Expiry,
        &Source {
            settle: true,
            epoch: 4,
        },
    )
    .unwrap();
    assert_eq!(store.0.lock().unwrap().len(), 1);
    reconcile(
        &store,
        "p",
        now,
        Trigger::Reset,
        &Source {
            settle: true,
            epoch: 5,
        },
    )
    .unwrap();
    assert!(store.0.lock().unwrap().is_empty());
}

#[test]
fn full_map_relay_failure_keeps_one_pending_obligation() {
    let store = Fake::default();
    for i in 0..PROJECT_CAP {
        let value = entry(format!("m{i}"));
        let key = id(&value.key).unwrap();
        store.0.lock().unwrap().insert(
            key.clone(),
            StoredRecord {
                id: key,
                version: 1,
                fields: encode(&value).unwrap(),
            },
        );
    }
    let proof = OwnerEvidence {
        entry: entry("overflow".into()),
        reconciliation: false,
    };
    let held = wefton_foundation::redact::held_value_registry();
    let mut fail = || Err(error(ErrorCode::IoError, "relay_failed"));
    let mut notice = FullNotice {
        actor: "agent:a",
        after_seq: 0,
        held: &held,
        relay: &mut fail,
    };
    let pending = put_with_notice(&store, &proof, &mut notice).unwrap_err();
    assert_eq!(
        pending.details.get("reason"),
        Some(&V::String("audit_pending".into()))
    );
    assert_eq!(pending.details.get("committed"), Some(&V::Bool(true)));
    assert!(matches!(pending.details.get("keys"), Some(V::Array(keys)) if keys.len() == 1));
    let mut relay = || Ok(());
    notice.relay = &mut relay;
    assert_eq!(
        put_with_notice(&store, &proof, &mut notice)
            .unwrap_err()
            .details
            .get("reason"),
        Some(&V::String("budget_attempt_map_full".into()))
    );
    assert_eq!(store.2.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn locked_binding_round_trip_and_project_mismatch() {
    use std::sync::atomic::Ordering;
    let store = Fake::default();
    let guard = ProjectBindingGuard::acquire(&store, &store, "p").unwrap();
    let value = entry("locked".into());
    let held = wefton_foundation::redact::held_value_registry();
    let mut relay = || Ok(());
    let mut notice = FullNotice {
        actor: "agent:a",
        after_seq: 0,
        held: &held,
        relay: &mut relay,
    };
    assert_eq!(recover_binding_locked(&guard, &value.key).unwrap(), None);
    assert_eq!(
        write_binding_locked(
            &guard,
            &OwnerEvidence {
                entry: value.clone(),
                reconciliation: false
            },
            &mut notice
        )
        .unwrap(),
        value
    );
    assert_eq!(
        recover_binding_locked(&guard, &value.key).unwrap(),
        Some(value.clone())
    );
    let mut wrong = value.clone();
    wrong.key.project = "other".into();
    assert!(recover_binding_locked(&guard, &wrong.key).is_err());
    assert!(
        write_binding_locked(
            &guard,
            &OwnerEvidence {
                entry: wrong,
                reconciliation: false
            },
            &mut notice
        )
        .is_err()
    );
    assert_eq!(store.3.load(Ordering::SeqCst), 1);
    guard.release().unwrap();
}

#[test]
fn locked_binding_capacity_audits_once_and_allows_replay() {
    use std::sync::atomic::Ordering;
    let store = Fake::default();
    for i in 0..PROJECT_CAP {
        let value = entry(format!("m{i}"));
        let key = id(&value.key).unwrap();
        store.0.lock().unwrap().insert(
            key.clone(),
            StoredRecord {
                id: key,
                version: 1,
                fields: encode(&value).unwrap(),
            },
        );
    }
    let guard = ProjectBindingGuard::acquire(&store, &store, "p").unwrap();
    let held = wefton_foundation::redact::held_value_registry();
    let mut relays = 0;
    let mut relay = || {
        relays += 1;
        Ok(())
    };
    let mut notice = FullNotice {
        actor: "agent:a",
        after_seq: 0,
        held: &held,
        relay: &mut relay,
    };
    let replay = entry("m0".into());
    assert_eq!(
        write_binding_locked(
            &guard,
            &OwnerEvidence {
                entry: replay.clone(),
                reconciliation: false
            },
            &mut notice
        )
        .unwrap(),
        replay
    );
    for _ in 0..2 {
        let err = write_binding_locked(
            &guard,
            &OwnerEvidence {
                entry: entry("overflow".into()),
                reconciliation: false,
            },
            &mut notice,
        )
        .unwrap_err();
        assert_eq!(
            err.details.get("reason"),
            Some(&V::String("budget_attempt_map_full".into()))
        );
    }
    assert_eq!(store.0.lock().unwrap().len(), PROJECT_CAP);
    assert_eq!(store.2.load(Ordering::SeqCst), 1);
    assert_eq!(store.3.load(Ordering::SeqCst), 1);
    assert_eq!(relays, 2);
    guard.release().unwrap();
}

#[test]
fn held_project_lock_round_trip_rejects_mismatch_and_never_reacquires() {
    use std::sync::atomic::Ordering;
    let store = Fake::default();
    store.4.store(true, Ordering::SeqCst);
    let lock = ProjectLock::acquire(&store, "p").unwrap();
    let value = entry("held".into());
    let held = wefton_foundation::redact::held_value_registry();
    let mut relay = || Ok(());
    let mut notice = FullNotice {
        actor: "agent:a",
        after_seq: 0,
        held: &held,
        relay: &mut relay,
    };
    let proof = OwnerEvidence {
        entry: value.clone(),
        reconciliation: false,
    };
    assert_eq!(
        recover_binding_with_held_lock(&lock, &store, &value.key).unwrap(),
        None
    );
    assert_eq!(
        write_binding_with_held_lock(&lock, &store, &proof, &mut notice).unwrap(),
        value
    );
    assert_eq!(
        recover_binding_with_held_lock(&lock, &store, &value.key).unwrap(),
        Some(value.clone())
    );
    let mut wrong = value;
    wrong.key.project = "other".into();
    let wrong_proof = OwnerEvidence {
        entry: wrong.clone(),
        reconciliation: false,
    };
    assert_eq!(
        write_binding_with_held_lock(&lock, &store, &wrong_proof, &mut notice)
            .unwrap_err()
            .details
            .get("reason"),
        Some(&V::String("budget_project_lock_mismatch".into()))
    );
    assert_eq!(
        recover_binding_with_held_lock(&lock, &store, &wrong.key)
            .unwrap_err()
            .details
            .get("reason"),
        Some(&V::String("budget_project_lock_mismatch".into()))
    );
    assert_eq!(store.3.load(Ordering::SeqCst), 1);
    lock.release().unwrap();
}

#[test]
fn full_identity_round_trip_and_unknown_attempt() {
    let store = Fake::default();
    let value = entry("m".into());
    let proof = OwnerEvidence {
        entry: value.clone(),
        reconciliation: false,
    };
    put(&store, &proof).unwrap();
    let guard = ProjectBindingGuard::acquire(&store, &store, "p").unwrap();
    assert_eq!(
        recover_binding_locked(&guard, &value.key)
            .unwrap()
            .unwrap()
            .work,
        value.work
    );
    let mut missing = value.key.clone();
    missing.message = "missing".into();
    assert_eq!(recover_binding_locked(&guard, &missing).unwrap(), None);
    guard.release().unwrap();
}

#[test]
fn legacy_identity_requires_owner_migration() {
    let value = entry("m".into());
    let mut fields = encode(&value).unwrap();
    fields.remove("work_identity");
    let row = StoredRecord {
        id: id(&value.key).unwrap(),
        version: 1,
        fields,
    };
    let error = decode(&row).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&V::String("budget_work_identity_migration_required".into()))
    );
}

#[test]
#[rustfmt::skip]
fn held_recovery_requires_resolved_and_reconciled_scope() {
    let store = Fake::default(); store.4.store(true, std::sync::atomic::Ordering::SeqCst);
    let lock = ProjectLock::acquire(&store, "p").unwrap();
    let key_for = |attempt| super::super::attempt_map::AttemptKey { project: "p".into(), runtime: "r".into(), agent: "a".into(), message: "m".into(), attempt };
    let check = || super::super::attempt_reconcile::require_complete_held(&lock, &store, "p", "r", 5, &key_for(1));
    assert!(check().is_ok());
    let mut value = entry("m".into()); value.state = AttemptState::Unknown; value.reconciled = true;
    let key = id(&value.key).unwrap(); store.0.lock().unwrap().insert(key.clone(), StoredRecord { id: key.clone(), version: 1, fields: encode(&value).unwrap() });
    assert_eq!(check().unwrap_err().details.get("reason"), Some(&V::String("recovery_incomplete".into())));
    // A sent predecessor still refuses the retry; only an unsent one is the
    // bind's to settle.
    assert!(super::super::attempt_reconcile::require_complete_held(&lock, &store, "p", "r", 5, &key_for(2)).is_err());
    value.state = AttemptState::New; value.reconciled = false;
    store.0.lock().unwrap().get_mut(&key).unwrap().fields = encode(&value).unwrap();
    assert_eq!(check().unwrap_err().details.get("reason"), Some(&V::String("recovery_incomplete".into())));
    // The same message's retry is not refused by the unsent attempt it
    // replaces: the bind settles that predecessor as stale under the same lock.
    assert!(super::super::attempt_reconcile::require_complete_held(&lock, &store, "p", "r", 5, &key_for(2)).is_ok());
    value.state = AttemptState::Settled; value.reconciled = false;
    store.0.lock().unwrap().get_mut(&key).unwrap().fields = encode(&value).unwrap();
    assert_eq!(check().unwrap_err().details.get("reason"), Some(&V::String("recovery_incomplete".into())));
    value.reconciled = true;
    store.0.lock().unwrap().get_mut(&key).unwrap().fields = encode(&value).unwrap();
    assert!(check().is_ok());
    assert_eq!(store.3.load(std::sync::atomic::Ordering::SeqCst), 1); lock.release().unwrap();
}

#[test]
#[rustfmt::skip]
fn list_entries_fails_closed_over_project_cap() {
    let store = Fake::default();
    for i in 0..super::super::attempt_map::PROJECT_CAP {
        let value = entry(format!("m{i}"));
        let key = id(&value.key).unwrap();
        store.0.lock().unwrap().insert(key.clone(), StoredRecord { id: key, version: 1, fields: encode(&value).unwrap() });
    }
    assert_eq!(list_entries(&store).unwrap().len(), super::super::attempt_map::PROJECT_CAP);
    let value = entry(format!("m{}", super::super::attempt_map::PROJECT_CAP));
    let key = id(&value.key).unwrap();
    store.0.lock().unwrap().insert(key.clone(), StoredRecord { id: key, version: 1, fields: encode(&value).unwrap() });
    let error = list_entries(&store).unwrap_err();
    assert_eq!(error.details.get("reason"), Some(&V::String("budget_attempt_map_too_large".into())));
}
