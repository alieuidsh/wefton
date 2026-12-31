//! Wait cursors are caller input; an invalid cursor must
//! not echo unbounded input into the error (crates/messages/src/wait_events/cursor.rs).
//! Plus: what drop ends is found by the one function that knows every
//! notice about the task, also those that name only a message or an
//! agent of it (a `turn_not_started` notice names the waiting message
//! and agent, never the task).

use std::collections::BTreeMap;
use std::sync::Mutex;
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{
    AuditObligation, AuditedChange, DurableCommit, InsertRecord, StorePort, StoredRecord,
};

#[test]
fn break_leadwords_wait_cursor_error_is_bounded() {
    let huge = "7".repeat(1_000_000);
    let err = wefton_messages::wait_events::parse_wait_cursor(Some(&huge))
        .expect_err("1MB digit cursor must be invalid (leading-zero/overflow rules)");
    assert!(
        err.message.len() < 10_000,
        "error echoes input: {} chars",
        err.message.len()
    );
    assert!(
        !err.message.contains(&huge),
        "error contains the full 1MB cursor"
    );
}

#[test]
fn break_leadwords_wait_cursor_split_is_bounded() {
    // A million dots forces a million-part split before the length check.
    let huge = "a.".repeat(500_000);
    let err = wefton_messages::wait_events::parse_wait_cursor(Some(&huge))
        .expect_err("dotted garbage must be invalid");
    assert!(
        err.message.len() < 10_000,
        "error echoes input: {} chars",
        err.message.len()
    );
}

#[derive(Default)]
struct MemStore {
    rows: Mutex<BTreeMap<(String, String), StoredRecord>>,
}

fn fail(code: ErrorCode, message: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::new(),
    }
}

impl MemStore {
    fn seed(&self, collection: &str, id: &str, fields: BTreeMap<String, JsonValue>) {
        self.insert(
            collection,
            &InsertRecord {
                id: id.to_string(),
                fields,
            },
        )
        .expect("seed row");
    }

    fn apply(&self, change: &AuditedChange) {
        let mut rows = self.rows.lock().expect("rows");
        match change {
            AuditedChange::Insert { collection, record } => {
                rows.insert(
                    (collection.clone(), record.id.clone()),
                    StoredRecord {
                        id: record.id.clone(),
                        version: 1,
                        fields: record.fields.clone(),
                    },
                );
            }
            AuditedChange::Replace { collection, record } => {
                let key = (collection.clone(), record.id.clone());
                let version = rows.get(&key).map(|row| row.version).unwrap_or(0) + 1;
                let mut stored = record.clone();
                stored.version = version;
                rows.insert(key, stored);
            }
            AuditedChange::Delete { collection, id, .. } => {
                rows.remove(&(collection.clone(), id.clone()));
            }
            AuditedChange::Fence { .. } => panic!("fence unsupported"),
        }
    }
}

impl StorePort for MemStore {
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(self
            .rows
            .lock()
            .expect("rows")
            .get(&(collection.to_string(), id.to_string()))
            .cloned())
    }

    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        Ok(self
            .rows
            .lock()
            .expect("rows")
            .iter()
            .filter(|((name, _), row)| name == collection && predicate(row))
            .map(|(_, row)| row.clone())
            .collect())
    }

    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut rows = self.rows.lock().expect("rows");
        let key = (collection.to_string(), record.id.clone());
        if rows.contains_key(&key) {
            return Err(fail(ErrorCode::Conflict, "duplicate insert"));
        }
        let stored = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        rows.insert(key, stored.clone());
        Ok(DurableCommit { value: stored })
    }

    fn update(
        &self,
        collection: &str,
        id: &str,
        expected_version: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut rows = self.rows.lock().expect("rows");
        let key = (collection.to_string(), id.to_string());
        let current = rows
            .get(&key)
            .cloned()
            .ok_or_else(|| fail(ErrorCode::NotFound, "update target missing"))?;
        if expected_version.is_some_and(|expected| expected != current.version) {
            return Err(fail(ErrorCode::Conflict, "update version conflict"));
        }
        let mut draft = current.clone();
        let mut result = mutator(&mut draft)?.unwrap_or(draft);
        result.id = id.to_string();
        result.version = current.version + 1;
        rows.insert(key, result.clone());
        Ok(DurableCommit { value: result })
    }

    fn update_many(
        &self,
        _collection: &str,
        _patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(fail(ErrorCode::Unsupported, "update_many unsupported"))
    }

    fn delete(
        &self,
        collection: &str,
        id: &str,
        _expected_version: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        let mut rows = self.rows.lock().expect("rows");
        Ok(DurableCommit {
            value: rows
                .remove(&(collection.to_string(), id.to_string()))
                .is_some(),
        })
    }

    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Ok(Vec::new())
    }

    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Ok(DurableCommit { value: Vec::new() })
    }

    fn commit_audited(
        &self,
        changes: &[AuditedChange],
        _obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        for change in changes {
            self.apply(change);
        }
        Ok(DurableCommit { value: () })
    }

    fn commit_audited_at_head(
        &self,
        changes: &[AuditedChange],
        _obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        for change in changes {
            self.apply(change);
        }
        Ok(DurableCommit { value: () })
    }

    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        Err(fail(ErrorCode::Unsupported, "locks unsupported"))
    }
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn notice(
    id: &str,
    kind: &str,
    agent: &str,
    text: &str,
) -> wefton_state_ports::leader_inbox::Notice {
    wefton_state_ports::leader_inbox::Notice {
        id: id.to_string(),
        kind: kind.to_string(),
        agent: agent.to_string(),
        text: text.to_string(),
        at_ms: 1,
    }
}

/// A dropped task's notices end, every one of them. A
/// `turn_not_started` notice names only the waiting message and agent,
/// never the task, so the task-id match alone leaves it behind. The
/// one function that knows every notice about the task finds it
/// through the message. The agent alone never matches: a second task
/// of the same seat keeps its notices.
#[test]
fn break_leadwords_drop_matcher_misses_turn_not_started() {
    let store = MemStore::default();
    let task_id = "task_d0eeeaf81234567890abcdef12345678";
    store.seed(
        "tasks",
        task_id,
        BTreeMap::from([
            ("projectId".to_string(), text("p")),
            ("assignee".to_string(), text("w1")),
        ]),
    );
    store.seed(
        "messages",
        "m9f2c1",
        BTreeMap::from([
            ("project_id".to_string(), text("p")),
            ("task_id".to_string(), text(task_id)),
        ]),
    );
    // Exact shape of not_started_notice() text with a realistic message id.
    let waiting = notice(
        "turn-not-started:w1:m9f2c1:9:abcd",
        "turn_not_started",
        "w1",
        "message m9f2c1 to w1 is still waiting, nothing was sent: busy / 訊息 m9f2c1（代理 w1）仍在等待，尚未送出任何內容：busy",
    );
    let waiting_id = waiting.id.clone();
    let direct = notice(
        &format!("question:{task_id}"),
        "question",
        "w9",
        &format!("a question about {task_id} waits"),
    );
    let direct_id = direct.id.clone();
    let other = notice(
        "other-seat",
        "turn_not_started",
        "w9",
        "message mzzz to w9 waits",
    );
    let other_id = other.id.clone();
    for pending in [waiting, direct, other] {
        let change =
            wefton_state_ports::leader_inbox::enqueue(&store, "p", pending).expect("enqueue");
        store
            .commit_audited_at_head(std::slice::from_ref(&change), &[])
            .expect("apply");
    }
    let drop = wefton_state_ports::leader_inbox::clear_task(&store, "p", task_id)
        .unwrap()
        .unwrap();
    store.commit_audited_at_head(&[drop], &[]).unwrap();
    let about: Vec<_> = wefton_state_ports::leader_inbox::peek_result(&store, "p")
        .unwrap()
        .0
        .into_iter()
        .map(|notice| notice.id)
        .collect();
    assert!(!about.contains(&waiting_id));
    assert!(!about.contains(&direct_id));
    assert!(
        about.contains(&other_id),
        "another seat's notice stays: {about:?}"
    );
}
