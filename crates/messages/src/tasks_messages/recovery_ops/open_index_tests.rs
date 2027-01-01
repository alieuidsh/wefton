use super::*;
use std::collections::BTreeMap;
use std::sync::Mutex;
use wefton_state_ports::store::DurableCommit;

/// In-memory store that refuses every whole-collection read of the
/// settlement and intent history, like a project whose history
/// passed every scan cap. Keyed reads and the open collection stay.
struct NoScanStore {
    rows: Mutex<BTreeMap<(String, String), StoredRecord>>,
}

impl NoScanStore {
    fn refused() -> WeftonError {
        WeftonError {
            code: ErrorCode::LimitExceeded,
            message: "scan refused: history past its cap".into(),
            details: BTreeMap::new(),
        }
    }

    fn conflict(what: &str) -> WeftonError {
        WeftonError {
            code: ErrorCode::Conflict,
            message: what.into(),
            details: BTreeMap::new(),
        }
    }
}

impl StorePort for NoScanStore {
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        Ok(self
            .rows
            .lock()
            .unwrap()
            .get(&(collection.into(), id.into()))
            .cloned())
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        if matches!(collection, "reply-settlements" | "turn-intents") {
            return Err(Self::refused());
        }
        Ok(self
            .rows
            .lock()
            .unwrap()
            .iter()
            .filter(|((name, _), row)| name == collection && predicate(row))
            .map(|(_, row)| row.clone())
            .collect())
    }
    fn list_ids(
        &self,
        collection: &str,
        ids: &std::collections::HashSet<&str>,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        let rows = self.rows.lock().unwrap();
        Ok(ids
            .iter()
            .filter_map(|id| rows.get(&(collection.to_string(), id.to_string())).cloned())
            .collect())
    }
    fn list_page(
        &self,
        collection: &str,
        after: &str,
        limit: usize,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        // Pages the history without scanning it whole, like the real
        // store's keyset pages; only the page is cloned, so a full
        // walk over 100,000 rows stays fast.
        use std::ops::Bound;
        let start = (collection.to_string(), after.to_string());
        Ok(self
            .rows
            .lock()
            .unwrap()
            .range((Bound::Excluded(start), Bound::Unbounded))
            .take_while(|((name, _), _)| name == collection)
            .take(limit)
            .map(|(_, row)| row.clone())
            .collect())
    }
    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut rows = self.rows.lock().unwrap();
        if rows.contains_key(&(collection.into(), record.id.clone())) {
            return Err(Self::conflict("duplicate"));
        }
        let row = StoredRecord {
            id: record.id.clone(),
            version: 1,
            fields: record.fields.clone(),
        };
        rows.insert((collection.into(), row.id.clone()), row.clone());
        Ok(DurableCommit { value: row })
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        let mut rows = self.rows.lock().unwrap();
        let key = (collection.to_string(), id.to_string());
        let old = rows
            .get(&key)
            .cloned()
            .ok_or_else(|| Self::conflict("missing"))?;
        if expected.is_some_and(|version| version != old.version) {
            return Err(Self::conflict("stale"));
        }
        let mut next = old.clone();
        if let Some(replacement) = mutator(&mut next)? {
            next = replacement;
        }
        next.version = old.version + 1;
        rows.insert(key, next.clone());
        Ok(DurableCommit { value: next })
    }
    fn update_many(
        &self,
        _: &str,
        _: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(Self::refused())
    }
    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        let mut rows = self.rows.lock().unwrap();
        let key = (collection.to_string(), id.to_string());
        match rows.get(&key) {
            Some(old) if expected.is_some_and(|version| version != old.version) => {
                Err(Self::conflict("stale"))
            }
            Some(_) => {
                rows.remove(&key);
                Ok(DurableCommit { value: true })
            }
            None => Ok(DurableCommit { value: false }),
        }
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(Self::refused())
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(Self::refused())
    }
    fn commit_batch(&self, changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
        // Sequential over the live map, journaling the old value of
        // every touched key: a refused change rolls the touched keys
        // back, so the batch still lands whole or not at all, with no
        // whole-map copy per batch (that copy made the 100,001-row
        // walks take minutes).
        fn rollback(
            rows: &mut BTreeMap<(String, String), StoredRecord>,
            journal: &mut Vec<((String, String), Option<StoredRecord>)>,
        ) {
            for (key, old) in journal.drain(..).rev() {
                match old {
                    Some(row) => {
                        rows.insert(key, row);
                    }
                    None => {
                        rows.remove(&key);
                    }
                }
            }
        }
        let mut rows = self.rows.lock().unwrap();
        let mut journal: Vec<((String, String), Option<StoredRecord>)> = Vec::new();
        for change in changes {
            match change {
                AuditedChange::Insert { collection, record } => {
                    let key = (collection.clone(), record.id.clone());
                    if rows.contains_key(&key) {
                        rollback(&mut rows, &mut journal);
                        return Err(Self::conflict("duplicate"));
                    }
                    journal.push((key.clone(), None));
                    rows.insert(
                        key,
                        StoredRecord {
                            id: record.id.clone(),
                            version: 1,
                            fields: record.fields.clone(),
                        },
                    );
                }
                AuditedChange::Replace { collection, record } => {
                    let key = (collection.clone(), record.id.clone());
                    match rows.get(&key) {
                        Some(previous) if previous.version == record.version => {
                            journal.push((key.clone(), Some(previous.clone())));
                            let mut updated = record.clone();
                            updated.version += 1;
                            rows.insert(key, updated);
                        }
                        Some(_) => {
                            rollback(&mut rows, &mut journal);
                            return Err(Self::conflict("stale"));
                        }
                        None => {
                            rollback(&mut rows, &mut journal);
                            return Err(Self::conflict("missing"));
                        }
                    }
                }
                AuditedChange::Delete { .. } => {
                    rollback(&mut rows, &mut journal);
                    return Err(Self::refused());
                }
                AuditedChange::Fence { .. } => {
                    rollback(&mut rows, &mut journal);
                    return Err(Self::refused());
                }
            }
        }
        Ok(DurableCommit { value: () })
    }
    fn commit_audited(
        &self,
        _: &[AuditedChange],
        _: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        Err(Self::refused())
    }
    fn acquire_file_lock(
        &self,
        _: &std::path::Path,
        _: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        Err(Self::refused())
    }
}

fn settled_stage(id: &str, message: &str) -> InsertRecord {
    InsertRecord {
        id: id.into(),
        fields: BTreeMap::from([
            ("message_id".into(), JsonValue::String(message.into())),
            ("settled".into(), JsonValue::Bool(true)),
        ]),
    }
}

fn open_stage(store: &NoScanStore, stage: &str, message: &str) {
    use wefton_state_ports::store::open_index;
    open_index::insert_if_absent(
        store,
        open_index::KIND_REPLY_STAGE,
        message,
        stage,
        BTreeMap::from([
            ("messageId".into(), JsonValue::String(message.into())),
            ("stageId".into(), JsonValue::String(stage.into())),
        ]),
    )
    .unwrap();
}

fn kept_intent(id: &str, message: &str) -> InsertRecord {
    InsertRecord {
        id: id.into(),
        fields: BTreeMap::from([
            ("projectId".into(), JsonValue::String("p1".into())),
            ("agentId".into(), JsonValue::String("a1".into())),
            ("role".into(), JsonValue::String("worker".into())),
            ("messageId".into(), JsonValue::String(message.into())),
            ("turnId".into(), JsonValue::String(id.into())),
            ("sessionId".into(), JsonValue::String("s1".into())),
            ("early".into(), JsonValue::Bool(false)),
            ("reply".into(), JsonValue::String("done".into())),
            ("unanswered".into(), JsonValue::String(String::new())),
            ("end".into(), JsonValue::String("{}".into())),
            (
                "atMs".into(),
                JsonValue::Number(wefton_foundation::core_error::JsonNumber::Unsigned(7)),
            ),
        ]),
    }
}

fn open_intent(store: &NoScanStore, turn: &str, message: &str) {
    use wefton_state_ports::store::open_index;
    open_index::insert_if_absent(
        store,
        open_index::KIND_TURN_INTENT,
        message,
        turn,
        BTreeMap::from([
            ("messageId".into(), JsonValue::String(message.into())),
            ("turnId".into(), JsonValue::String(turn.into())),
        ]),
    )
    .unwrap();
}

/// Past the old 100,000-row cap recovery still finds the unsettled
/// stage of one message: 100,001 settled stages, and no scan is
/// attempted. Red on main (`unsettled_stage_for` scans them).
#[test]
fn unsettled_stage_answers_past_100000_settled_rows() {
    let store = NoScanStore {
        rows: Mutex::new(BTreeMap::new()),
    };
    for index in 0..100_001 {
        store
            .insert(
                "reply-settlements",
                &settled_stage(&format!("stage-{index:06}"), &format!("old-{index}")),
            )
            .unwrap();
    }
    store
        .insert(
            "reply-settlements",
            &InsertRecord {
                id: "stage-live".into(),
                fields: BTreeMap::from([("message_id".into(), JsonValue::String("m1".into()))]),
            },
        )
        .unwrap();
    open_stage(&store, "stage-live", "m1");
    let stages = unsettled_stage_for(&store, "m1").unwrap();
    assert_eq!(stages.len(), 1);
    assert_eq!(stages[0].id, "stage-live");
    assert!(unsettled_stage_for(&store, "m-none").unwrap().is_empty());
}

/// Past the old 100,000-row cap recovery still finds the kept reply
/// of one message: 100,001 kept rows of other messages, and no scan
/// is attempted. Red on main (`pending_replies_for` scans them).
#[test]
fn pending_replies_answer_past_100000_intent_rows() {
    let store = NoScanStore {
        rows: Mutex::new(BTreeMap::new()),
    };
    for index in 0..100_001 {
        store
            .insert(
                "turn-intents",
                &kept_intent(&format!("turn-{index:06}"), &format!("old-{index}")),
            )
            .unwrap();
    }
    store
        .insert("turn-intents", &kept_intent("turn-live", "m1"))
        .unwrap();
    open_intent(&store, "turn-live", "m1");
    let (replies, early) = pending_replies_for(&store, "p1", "m1").unwrap();
    assert!(!early);
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].turn_id, "turn-live");
    assert_eq!(replies[0].reply, "done");
    let (none, _) = pending_replies_for(&store, "p1", "m-none").unwrap();
    assert!(none.is_empty());
}

/// An old unsettled stage without an open row is found after one
/// bounded walk; a missing stage is skipped and left alone (its row
/// may still be coming), while a settled one heals its open row.
#[test]
fn old_stage_is_walked_once_and_dangling_rows_heal() {
    use wefton_state_ports::store::open_index;
    let store = NoScanStore {
        rows: Mutex::new(BTreeMap::new()),
    };
    store
        .insert(
            "reply-settlements",
            &InsertRecord {
                id: "stage-old".into(),
                fields: BTreeMap::from([("message_id".into(), JsonValue::String("m1".into()))]),
            },
        )
        .unwrap();
    // No open row yet: the walk files it on the first read.
    let stages = unsettled_stage_for(&store, "m1").unwrap();
    assert_eq!(stages.len(), 1);
    assert!(open_index::migration_done(&store, open_index::KIND_REPLY_STAGE).unwrap());
    // A missing stage is skipped, never healed away.
    open_stage(&store, "stage-gone", "m2");
    assert!(unsettled_stage_for(&store, "m2").unwrap().is_empty());
    assert!(
        store
            .get(
                open_index::OPEN_COLLECTION,
                &open_index::open_id(open_index::KIND_REPLY_STAGE, "m2", "stage-gone"),
            )
            .unwrap()
            .is_some()
    );
    // A settled stage heals its left-behind open row.
    store
        .insert(
            "reply-settlements",
            &InsertRecord {
                id: "stage-done".into(),
                fields: BTreeMap::from([
                    ("message_id".into(), JsonValue::String("m3".into())),
                    ("settled".into(), JsonValue::Bool(true)),
                ]),
            },
        )
        .unwrap();
    open_stage(&store, "stage-done", "m3");
    assert!(unsettled_stage_for(&store, "m3").unwrap().is_empty());
    assert!(
        store
            .get(
                open_index::OPEN_COLLECTION,
                &open_index::open_id(open_index::KIND_REPLY_STAGE, "m3", "stage-done"),
            )
            .unwrap()
            .is_none()
    );
}

/// An old kept intent without an open row is found after one
/// bounded walk; a missing intent is skipped and left alone (its row
/// may still be coming), while a foreign one heals its open row.
#[test]
fn old_intent_is_walked_once_and_dangling_rows_heal() {
    use wefton_state_ports::store::open_index;
    let store = NoScanStore {
        rows: Mutex::new(BTreeMap::new()),
    };
    store
        .insert("turn-intents", &kept_intent("turn-old", "m1"))
        .unwrap();
    let (replies, _) = pending_replies_for(&store, "p1", "m1").unwrap();
    assert_eq!(replies.len(), 1);
    assert!(open_index::migration_done(&store, open_index::KIND_TURN_INTENT).unwrap());
    // A missing intent is skipped, never healed away.
    open_intent(&store, "turn-gone", "m2");
    let (none, _) = pending_replies_for(&store, "p1", "m2").unwrap();
    assert!(none.is_empty());
    assert!(
        store
            .get(
                open_index::OPEN_COLLECTION,
                &open_index::open_id(open_index::KIND_TURN_INTENT, "m2", "turn-gone"),
            )
            .unwrap()
            .is_some()
    );
    // An intent naming another message heals its open row.
    store
        .insert("turn-intents", &kept_intent("turn-foreign", "m-other"))
        .unwrap();
    open_intent(&store, "turn-foreign", "m3");
    let (none, _) = pending_replies_for(&store, "p1", "m3").unwrap();
    assert!(none.is_empty());
    assert!(
        store
            .get(
                open_index::OPEN_COLLECTION,
                &open_index::open_id(open_index::KIND_TURN_INTENT, "m3", "turn-foreign"),
            )
            .unwrap()
            .is_none()
    );
}

fn file_project_store(dir: &std::path::Path) -> wefton_storage::st_store::FileStore {
    wefton_storage::st_store::open_file_store(wefton_storage::st_store::FileStoreOptions {
        dir: dir.join("projects").join("p1"),
        lock_timeout: std::time::Duration::from_secs(30),
        max_cache_bytes: 0,
    })
}

mod read_cost_tests;
mod settlement_tests;
mod walk_tests;
