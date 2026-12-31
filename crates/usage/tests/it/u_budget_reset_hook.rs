#[path = "../../../feature-ports/tests/it/support/admission_token.rs"]
mod admission_token;
use crate::budget_fakes::{self, *};
use std::sync::mpsc;
use std::time::Duration;
use wefton_foundation::core_error::JsonValue;
use wefton_state_ports::store::project_lock::ProjectLock;
use wefton_usage::budget::{
    AttemptEntry, AttemptKey, AttemptState, FullNotice, OwnerEvidence, reset_budget,
    write_binding_with_held_lock,
};

fn add_binding(store: &budget_fakes::MemStore, state: &str) {
    let lock = ProjectLock::acquire(store, "p").unwrap();
    let work = admission_token::token("p", "agent:a1").work().clone();
    let entry = AttemptEntry {
        key: AttemptKey {
            project: "p".into(),
            runtime: "runtime.r".into(),
            agent: "a1".into(),
            message: "m1".into(),
            attempt: 1,
        },
        work,
        state: AttemptState::New,
        reconciled: false,
        epoch: 1,
        window_end: None,
    };
    let held = wefton_foundation::redact::held_value_registry();
    let mut relay = || Ok(());
    let mut notice = FullNotice {
        actor: "agent:a1",
        after_seq: 0,
        held: &held,
        relay: &mut relay,
    };
    write_binding_with_held_lock(
        &lock,
        store,
        &OwnerEvidence {
            entry,
            reconciliation: false,
        },
        &mut notice,
    )
    .unwrap();
    let mut rows = store.rows.lock().unwrap();
    let row = rows
        .iter_mut()
        .find(|r| r.id.starts_with("attempt-"))
        .unwrap();
    row.fields
        .insert("state".into(), JsonValue::String(state.into()));
    row.fields
        .insert("reconciled".into(), JsonValue::Bool(state == "settled"));
    drop(rows);
    lock.release().unwrap();
}

#[test]
fn unknown_refuses_without_writes() {
    let (ledger, store, _, audit) = fixture(agents(vec![binding("runtime.r")], None));
    add_binding(&store, "unknown");
    let before = store.rows.lock().unwrap().clone();
    let error = reset_budget(&ledger, "p", "runtime.r", "human:x", ms(1)).unwrap_err();
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String(
            "budget_reset_unresolved_attempts".into()
        ))
    );
    assert_eq!(
        error.details.get("attempt_ids"),
        Some(&JsonValue::Array(vec![JsonValue::String("w1".into())]))
    );
    assert_eq!(*store.rows.lock().unwrap(), before);
    assert!(audit.records().is_empty());
}

#[test]
fn reset_waits_for_project_lock_before_writing() {
    let (ledger, store, _, audit) = fixture(agents(vec![binding("runtime.r")], None));
    add_binding(&store, "settled");
    let before = store.rows.lock().unwrap().clone();
    let lock = ProjectLock::acquire(store.as_ref(), "p").unwrap();
    let (started_tx, started_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        started_tx.send(()).unwrap();
        done_tx
            .send(reset_budget(&ledger, "p", "runtime.r", "human:x", ms(1)))
            .unwrap();
    });
    started_rx.recv().unwrap();
    assert!(done_rx.recv_timeout(Duration::from_millis(100)).is_err());
    assert_eq!(*store.rows.lock().unwrap(), before);
    assert!(audit.records().is_empty());
    lock.release().unwrap();
    assert_eq!(
        done_rx
            .recv_timeout(Duration::from_secs(60))
            .unwrap()
            .unwrap()
            .epoch,
        1
    );
    worker.join().unwrap();
    assert_eq!(audit.records().len(), 1);
}
