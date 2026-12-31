//! The count of turns that ended without an answer. The counter, the mark that
//! the leader was told and the message that follows are one store
//! transaction: a turn played again changes nothing, and nothing is marked as
//! sent that was not.

use std::collections::BTreeMap;

use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::{InsertRecord, StorePort, StoredRecord, project_command};

pub const COLLECTION: &str = "turn-continuations";
pub use wefton_contracts::request::COLLECTION as RETRIES_COLLECTION;
/// One row for every turn already counted, under the turn's id: a turn played
/// again is known however many came after it.
const COUNTED: &str = "counted-turns";
/// Turns in a row without a new commit or change before the leader is told.
pub const MAX_IN_A_ROW: u64 = 3;
/// Turns for one assignment altogether, so changing files is not for ever.
pub const MAX_PER_ASSIGNMENT: u64 = 12;

/// One turn that ended without an answer.
pub struct Unanswered<'a> {
    pub project: &'a str,
    pub agent_id: &'a str,
    pub task_id: &'a str,
    pub epoch: u64,
    pub revision: u64,
    pub turn_id: &'a str,
    pub message_id: &'a str,
    pub reason: &'a str,
    pub running: u64,
    /// Of the worktree; empty where it cannot be read.
    pub digest: &'a str,
    /// A review: at the limit the handling of a missing verdict takes over,
    /// so nothing is counted or sent here.
    pub review: bool,
}

/// The message the count asks for, with the key that makes it one message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    Ask { key: String },
    Blocker { key: String, leader: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Asked,
    Told,
    /// Over the limit and no leader to tell: told as soon as there is one.
    Owed,
    Silent,
    LimitReached,
    /// This turn was counted before.
    Replayed,
}

pub type Deliver<'a> = dyn FnMut(&Delivery) -> Result<(), WeftonError> + 'a;

fn text<'a>(row: &'a StoredRecord, name: &str) -> &'a str {
    match row.fields.get(name) {
        Some(JsonValue::String(value)) => value,
        _ => "",
    }
}

fn number(row: &StoredRecord, name: &str) -> u64 {
    match row.fields.get(name) {
        Some(JsonValue::Number(JsonNumber::Unsigned(value))) => *value,
        _ => 0,
    }
}

fn unsigned(value: u64) -> JsonValue {
    JsonValue::Number(JsonNumber::Unsigned(value))
}

#[derive(Debug, PartialEq, Eq)]
enum Next {
    Ask,
    TellLeader,
    Silent,
}

fn decide(in_a_row: u64, total: u64, told: bool) -> Next {
    match (
        in_a_row >= MAX_IN_A_ROW || total >= MAX_PER_ASSIGNMENT,
        told,
    ) {
        (false, _) => Next::Ask,
        (true, false) => Next::TellLeader,
        (true, true) => Next::Silent,
    }
}

fn blocker_key(task_id: &str, epoch: u64, turn_id: &str, total: u64) -> String {
    format!("turn-unanswered:{task_id}:{epoch}:{turn_id}:{total}")
}

/// Whether this turn's missing answer was handled before.
pub fn counted(store: &dyn StorePort, turn_id: &str) -> Result<bool, WeftonError> {
    Ok(store.get(COUNTED, turn_id)?.is_some())
}

/// Remembers that it has been.
pub fn mark_counted(store: &dyn StorePort, turn_id: &str) -> Result<(), WeftonError> {
    if counted(store, turn_id)? {
        return Ok(());
    }
    store.insert(
        COUNTED,
        &InsertRecord {
            id: turn_id.into(),
            fields: BTreeMap::new(),
        },
    )?;
    Ok(())
}

/// Writes what a turn counts together with the row that says it was counted.
pub fn count_with(
    store: &dyn StorePort,
    project: &str,
    turn_id: &str,
    write: &dyn Fn() -> Result<(), WeftonError>,
) -> Result<(), WeftonError> {
    project_command(store, project, false, || {
        if counted(store, turn_id)? {
            return Ok(());
        }
        write()?;
        mark_counted(store, turn_id)
    })
}

/// Counts the turn and sends what follows from it, or neither.
pub fn record(
    store: &dyn StorePort,
    turn: &Unanswered<'_>,
    leader: Option<&str>,
    deliver: &mut Deliver<'_>,
) -> Result<Outcome, WeftonError> {
    let id = format!(
        "{}:{}:{}:{}",
        turn.task_id, turn.agent_id, turn.epoch, turn.revision
    );
    project_command(store, turn.project, false, || {
        if counted(store, turn.turn_id)? {
            return Ok(Outcome::Replayed);
        }
        let row = store.get(COLLECTION, &id)?;
        let progressed = row.as_ref().is_some_and(|row| {
            let old = text(row, "digest");
            !turn.digest.is_empty() && !old.is_empty() && old != turn.digest
        });
        let in_a_row = row
            .as_ref()
            .filter(|_| !progressed)
            .map_or(0, |row| number(row, "count"));
        let total = row.as_ref().map_or(0, |row| number(row, "total"));
        let told = !progressed && row.as_ref().is_some_and(|row| number(row, "told") == 1);
        let next = decide(in_a_row, total, told);
        if turn.review && next != Next::Ask {
            return Ok(Outcome::LimitReached);
        }
        let (mut count, mut all, mut marked, mut owed) = (in_a_row, total, told, false);
        let outcome = match next {
            Next::Ask => {
                count += 1;
                all += 1;
                deliver(&Delivery::Ask {
                    key: format!(
                        "turn-continuation:{}:{}:{}:{all}",
                        turn.task_id, turn.epoch, turn.turn_id
                    ),
                })?;
                Outcome::Asked
            }
            Next::TellLeader => match leader {
                Some(leader) => {
                    deliver(&Delivery::Blocker {
                        key: blocker_key(turn.task_id, turn.epoch, turn.turn_id, all),
                        leader: leader.into(),
                    })?;
                    marked = true;
                    Outcome::Told
                }
                None => {
                    owed = true;
                    Outcome::Owed
                }
            },
            Next::Silent => Outcome::Silent,
        };
        let fields: BTreeMap<String, JsonValue> = [
            ("projectId", JsonValue::String(turn.project.into())),
            ("agentId", JsonValue::String(turn.agent_id.into())),
            ("taskId", JsonValue::String(turn.task_id.into())),
            ("turnId", JsonValue::String(turn.turn_id.into())),
            ("messageId", JsonValue::String(turn.message_id.into())),
            ("reason", JsonValue::String(turn.reason.into())),
            ("running", unsigned(turn.running)),
            ("digest", JsonValue::String(turn.digest.into())),
            ("epoch", unsigned(turn.epoch)),
            ("count", unsigned(count)),
            ("total", unsigned(all)),
            ("told", unsigned(u64::from(marked))),
            ("owed", unsigned(u64::from(owed))),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
        match &row {
            Some(row) => {
                store.update(COLLECTION, &id, Some(row.version), &mut |current| {
                    current.fields = fields.clone();
                    Ok(Some(current.clone()))
                })?;
            }
            None => {
                store.insert(
                    COLLECTION,
                    &InsertRecord {
                        id: id.clone(),
                        fields,
                    },
                )?;
            }
        }
        mark_counted(store, turn.turn_id)?;
        Ok(outcome)
    })
}

/// The rows whose leader could not be told yet.
pub fn owed(store: &dyn StorePort, project: &str) -> Result<Vec<StoredRecord>, WeftonError> {
    store.list(COLLECTION, &|row| {
        text(row, "projectId") == project && number(row, "owed") == 1
    })
}

/// Tells an owed row's leader now that there is one.
pub fn tell_owed(
    store: &dyn StorePort,
    project: &str,
    id: &str,
    leader: &str,
    deliver: &mut Deliver<'_>,
) -> Result<(), WeftonError> {
    project_command(store, project, false, || {
        let Some(row) = store
            .get(COLLECTION, id)?
            .filter(|row| number(row, "owed") == 1)
        else {
            return Ok(());
        };
        deliver(&Delivery::Blocker {
            key: blocker_key(
                text(&row, "taskId"),
                number(&row, "epoch"),
                text(&row, "turnId"),
                number(&row, "total"),
            ),
            leader: leader.into(),
        })?;
        store.update(COLLECTION, id, Some(row.version), &mut |current| {
            current.fields.insert("told".into(), unsigned(1));
            current.fields.insert("owed".into(), unsigned(0));
            Ok(Some(current.clone()))
        })?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_turns_in_a_row_then_the_leader_once() {
        for in_a_row in 0..MAX_IN_A_ROW {
            assert_eq!(decide(in_a_row, in_a_row, false), Next::Ask);
        }
        assert_eq!(decide(3, 3, false), Next::TellLeader);
        assert_eq!(decide(3, 3, true), Next::Silent);
        // Progress empties the row, not the total of the assignment.
        assert_eq!(decide(0, 12, false), Next::TellLeader);
    }
}
