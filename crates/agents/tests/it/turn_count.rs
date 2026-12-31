//! The count of unanswered turns and the message that follows are written
//! together: a failed send or a death between the writes leaves neither, and
//! the turn played again sends it once.
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};
use wefton_messages::turn_count::{Delivery, Outcome, Unanswered, owed, record, tell_owed};
use wefton_state_ports::store::{InsertRecord, StorePort};

#[allow(dead_code)]
#[path = "common/runner_svc_fakes.rs"]
mod runner_svc_fakes;
use runner_svc_fakes::MemStore;

fn turn(turn_id: &str) -> Unanswered<'_> {
    Unanswered {
        project: "p",
        agent_id: "w1",
        task_id: "t",
        epoch: 1,
        revision: 0,
        turn_id,
        message_id: "m",
        reason: "incomplete_reply",
        running: 0,
        digest: "",
        review: false,
    }
}

/// Writes the message as a send does: one row, under the message's key.
fn send(store: &MemStore, delivery: &Delivery) -> Result<(), WeftonError> {
    let (Delivery::Ask { key } | Delivery::Blocker { key, .. }) = delivery;
    if store.get("messages", key)?.is_none() {
        store.insert(
            "messages",
            &InsertRecord {
                id: key.clone(),
                fields: Default::default(),
            },
        )?;
    }
    Ok(())
}

fn count(store: &MemStore) -> Option<JsonValue> {
    store
        .get_rec("turn-continuations", "t:w1:1:0")
        .and_then(|row| row.fields.get("count").cloned())
}

fn one() -> Option<JsonValue> {
    Some(JsonValue::Number(JsonNumber::Unsigned(1)))
}

#[test]
fn a_failed_send_counts_nothing() {
    let store = MemStore::default();
    let failed = record(&store, &turn("a"), Some("lead"), &mut |_| {
        Err(WeftonError {
            code: ErrorCode::IoError,
            message: "send failed".into(),
            details: Default::default(),
        })
    });
    assert!(failed.is_err());
    assert_eq!(count(&store), None);
    assert!(store.coll("messages").is_empty());
}

#[test]
fn a_death_at_any_write_then_a_replay_sends_once() {
    for writes in 0..3 {
        let store = MemStore::default();
        store.die_after(Some(writes));
        let died = record(&store, &turn("a"), Some("lead"), &mut |d| send(&store, d));
        assert!(died.is_err(), "{writes}");
        store.die_after(None);
        assert!(store.coll("messages").is_empty(), "{writes}");
        for expected in [Outcome::Asked, Outcome::Replayed] {
            let done = record(&store, &turn("a"), Some("lead"), &mut |d| send(&store, d));
            assert_eq!(done.unwrap(), expected, "{writes}");
        }
        assert_eq!(store.coll("messages").len(), 1, "{writes}");
        assert_eq!(count(&store), one(), "{writes}");
    }
}

#[test]
fn with_no_leader_nothing_is_marked_and_the_next_one_is_told() {
    let store = MemStore::default();
    let step = |turn_id: &str, leader: Option<&str>| {
        record(&store, &turn(turn_id), leader, &mut |d| send(&store, d)).unwrap()
    };
    for turn_id in ["a", "b", "c"] {
        assert_eq!(step(turn_id, None), Outcome::Asked);
    }
    assert_eq!(step("d", None), Outcome::Owed);
    assert_eq!(store.coll("messages").len(), 3);
    let waiting = owed(&store, "p").unwrap();
    assert_eq!(waiting.len(), 1);
    for _ in 0..2 {
        tell_owed(&store, "p", &waiting[0].id, "lead", &mut |d| {
            send(&store, d)
        })
        .unwrap();
    }
    assert_eq!(store.coll("messages").len(), 4);
    assert!(owed(&store, "p").unwrap().is_empty());
}

/// A turn counted before is known after any number of later ones.
#[test]
fn replay_after_later_turns_does_not_count_again() {
    let store = MemStore::default();
    let step = |turn_id: &str| {
        record(&store, &turn(turn_id), Some("lead"), &mut |d| {
            send(&store, d)
        })
        .unwrap()
    };
    assert_eq!(step("a"), Outcome::Asked);
    assert_eq!(step("b"), Outcome::Asked);
    assert_eq!(step("a"), Outcome::Replayed);
    assert_eq!(store.coll("messages").len(), 2);
    for later in 0..20 {
        step(&format!("t{later}"));
    }
    let sent = store.coll("messages").len();
    assert_eq!(step("a"), Outcome::Replayed);
    assert_eq!(store.coll("messages").len(), sent);
}
