use super::*;

/// A store that dies after a number of writes, like a kill in the
/// middle of the walk. Reads always work; every page read is counted.
struct DyingStore<'a> {
    inner: &'a NoScanStore,
    writes_left: Mutex<usize>,
    pages: Mutex<usize>,
}

impl DyingStore<'_> {
    fn spend(&self) -> Result<(), WeftonError> {
        let mut left = self.writes_left.lock().unwrap();
        if *left == 0 {
            return Err(WeftonError {
                code: ErrorCode::IoError,
                message: "killed in the middle of the walk".into(),
                details: BTreeMap::new(),
            });
        }
        *left -= 1;
        Ok(())
    }
}

impl StorePort for DyingStore<'_> {
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.inner.get(collection, id)
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.inner.list(collection, predicate)
    }
    fn list_ids(
        &self,
        collection: &str,
        ids: &std::collections::HashSet<&str>,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.inner.list_ids(collection, ids)
    }
    fn list_page(
        &self,
        collection: &str,
        after: &str,
        limit: usize,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        if collection == "reply-settlements" {
            *self.pages.lock().unwrap() += 1;
        }
        self.inner.list_page(collection, after, limit)
    }
    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.spend()?;
        self.inner.insert(collection, record)
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.spend()?;
        self.inner.update(collection, id, expected, mutator)
    }
    fn update_many(
        &self,
        collection: &str,
        patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        self.spend()?;
        self.inner.update_many(collection, patches)
    }
    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.spend()?;
        self.inner.delete(collection, id, expected)
    }
    fn prune(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        delete: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.spend()?;
        self.inner.prune(collection, predicate, delete)
    }
    fn archive_and_prune(
        &self,
        collection: &str,
        archive: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        mapper: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        self.spend()?;
        self.inner
            .archive_and_prune(collection, archive, predicate, mapper)
    }
    fn commit_batch(&self, changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
        self.spend()?;
        self.inner.commit_batch(changes)
    }
    fn commit_audited(
        &self,
        changes: &[AuditedChange],
        obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.spend()?;
        self.inner.commit_audited(changes, obligations)
    }
    fn acquire_file_lock(
        &self,
        path: &std::path::Path,
        options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        self.inner.acquire_file_lock(path, options)
    }
}

/// An old store with more than one page of finished rows before one
/// open stage and one kept reply: the FIRST call finds both, and the
/// walk is done. (the first call answered from one
/// page: stages=0 kept=0, the reply lost, the turn run twice).
#[test]
fn old_store_first_read_finds_unwalked_stage_and_kept_reply() {
    use wefton_state_ports::store::open_index;
    let dir = tempfile::tempdir().unwrap();
    let store = file_project_store(dir.path());
    let _held = store.hold_open();
    let mut stages = Vec::new();
    let mut intents = Vec::new();
    for index in 0..600 {
        let name = format!("old-{index:06}");
        stages.push(AuditedChange::Insert {
            collection: "reply-settlements".into(),
            record: settled_stage(&format!("old-stage-{index:06}"), &name),
        });
        intents.push(AuditedChange::Insert {
            collection: "turn-intents".into(),
            record: kept_intent(&format!("old-kept-{index:06}"), &name),
        });
    }
    store.commit_batch(&stages).unwrap();
    store.commit_batch(&intents).unwrap();
    // Live rows WITHOUT open rows, sorting after the finished ones.
    store
        .insert(
            "reply-settlements",
            &InsertRecord {
                id: "stage-live".into(),
                fields: BTreeMap::from([("message_id".into(), JsonValue::String("m-live".into()))]),
            },
        )
        .unwrap();
    store
        .insert("turn-intents", &kept_intent("turn-live", "m-live"))
        .unwrap();
    let found = unsettled_stage_for(&store, "m-live").unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, "stage-live");
    let (replies, _) = pending_replies_for(&store, "p1", "m-live").unwrap();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].turn_id, "turn-live");
    assert!(open_index::migration_done(&store, open_index::KIND_REPLY_STAGE).unwrap());
    assert!(open_index::migration_done(&store, open_index::KIND_TURN_INTENT).unwrap());
}

/// A new store is marked whole at birth: the first read finds nothing
/// to walk and leaves the done marker behind.
#[test]
fn new_store_is_marked_whole_at_birth() {
    use wefton_state_ports::store::open_index;
    let dir = tempfile::tempdir().unwrap();
    let store = file_project_store(dir.path());
    assert!(unsettled_stage_for(&store, "m1").unwrap().is_empty());
    let (replies, _) = pending_replies_for(&store, "p1", "m1").unwrap();
    assert!(replies.is_empty());
    assert!(open_index::migration_done(&store, open_index::KIND_REPLY_STAGE).unwrap());
    assert!(open_index::migration_done(&store, open_index::KIND_TURN_INTENT).unwrap());
}

/// A kill in the middle of the walk is an error, never a "none"; the
/// next read goes on from the saved place (one page, not three) and
/// finds the live row.
#[test]
fn walk_resumes_after_a_kill_in_the_middle() {
    use wefton_state_ports::store::open_index;
    let inner = NoScanStore {
        rows: Mutex::new(BTreeMap::new()),
    };
    for index in 0..600 {
        inner
            .insert(
                "reply-settlements",
                &settled_stage(&format!("a-{index:06}"), &format!("old-{index}")),
            )
            .unwrap();
    }
    inner
        .insert(
            "reply-settlements",
            &InsertRecord {
                id: "z-live".into(),
                fields: BTreeMap::from([("message_id".into(), JsonValue::String("m-live".into()))]),
            },
        )
        .unwrap();
    // Two writes buy the first two page saves; the third page dies.
    let dying = DyingStore {
        inner: &inner,
        writes_left: Mutex::new(2),
        pages: Mutex::new(0),
    };
    let error =
        unsettled_stage_for(&dying, "m-live").expect_err("a killed walk is an error, never a none");
    assert!(
        error.message.contains("open-index walk"),
        "the walk names itself: {}",
        error.message
    );
    assert!(!open_index::migration_done(&inner, open_index::KIND_REPLY_STAGE).unwrap());
    assert_eq!(*dying.pages.lock().unwrap(), 3);
    // Healed: the next read walks only the missing page, then answers.
    *dying.writes_left.lock().unwrap() = 100;
    *dying.pages.lock().unwrap() = 0;
    let found = unsettled_stage_for(&dying, "m-live").unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, "z-live");
    assert_eq!(*dying.pages.lock().unwrap(), 1);
    assert!(open_index::migration_done(&inner, open_index::KIND_REPLY_STAGE).unwrap());
}

/// Two readers on one old store at once: both help the same walk and
/// both get the true answer, never a "none".
#[test]
fn two_readers_walk_one_old_store_together() {
    let dir = tempfile::tempdir().unwrap();
    let first = file_project_store(dir.path());
    {
        let _held = first.hold_open();
        let mut stages = Vec::new();
        for index in 0..600 {
            stages.push(AuditedChange::Insert {
                collection: "reply-settlements".into(),
                record: settled_stage(&format!("old-stage-{index:06}"), &format!("old-{index}")),
            });
        }
        first.commit_batch(&stages).unwrap();
        first
            .insert(
                "reply-settlements",
                &InsertRecord {
                    id: "stage-live".into(),
                    fields: BTreeMap::from([(
                        "message_id".into(),
                        JsonValue::String("m-live".into()),
                    )]),
                },
            )
            .unwrap();
    }
    let second = file_project_store(dir.path());
    std::thread::scope(|scope| {
        let a = scope.spawn(|| unsettled_stage_for(&first, "m-live").unwrap());
        let b = scope.spawn(|| unsettled_stage_for(&second, "m-live").unwrap());
        for found in [a.join().unwrap(), b.join().unwrap()] {
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].id, "stage-live");
        }
    });
}

/// The slow-walk line is said exactly once, and never for a fast walk.
#[test]
fn walk_announces_once_when_slow() {
    use wefton_state_ports::store::open_index;
    let store = NoScanStore {
        rows: Mutex::new(BTreeMap::new()),
    };
    for index in 0..600 {
        store
            .insert(
                "reply-settlements",
                &settled_stage(&format!("a-{index:06}"), &format!("old-{index}")),
            )
            .unwrap();
    }
    let mut said = Vec::new();
    open_index::ensure_whole_announced(
        &store,
        "probe-once",
        "reply-settlements",
        |_| Ok(()),
        0,
        &mut |pages| said.push(pages),
    )
    .unwrap();
    assert_eq!(said, vec![1]);
    let quiet = NoScanStore {
        rows: Mutex::new(BTreeMap::new()),
    };
    for index in 0..600 {
        quiet
            .insert(
                "reply-settlements",
                &settled_stage(&format!("a-{index:06}"), &format!("old-{index}")),
            )
            .unwrap();
    }
    let mut said = Vec::new();
    open_index::ensure_whole_announced(
        &quiet,
        "probe-quiet",
        "reply-settlements",
        |_| Ok(()),
        usize::MAX,
        &mut |pages| said.push(pages),
    )
    .unwrap();
    assert!(said.is_empty());
}

/// A store that refuses every write like a dry-run preview, with the
/// same reason on the refusal. Reads pass through.
struct ReadOnlyVeil<'a> {
    inner: &'a wefton_storage::st_store::FileStore,
}

impl ReadOnlyVeil<'_> {
    fn refused(operation: &str) -> WeftonError {
        use wefton_state_ports::store::open_index;
        WeftonError {
            code: ErrorCode::Forbidden,
            message: format!("dry-run read-only store refused {operation}"),
            details: BTreeMap::from([(
                "reason".to_string(),
                JsonValue::String(open_index::DRY_RUN_READ_ONLY_REASON.to_string()),
            )]),
        }
    }
}

impl StorePort for ReadOnlyVeil<'_> {
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        self.inner.get(collection, id)
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.inner.list(collection, predicate)
    }
    fn list_ids(
        &self,
        collection: &str,
        ids: &std::collections::HashSet<&str>,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.inner.list_ids(collection, ids)
    }
    fn list_page(
        &self,
        collection: &str,
        after: &str,
        limit: usize,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        self.inner.list_page(collection, after, limit)
    }
    fn list_bounded(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        max_matches: usize,
        max_scanned: usize,
    ) -> Result<wefton_state_ports::store::Bounded<Vec<StoredRecord>>, WeftonError> {
        self.inner
            .list_bounded(collection, predicate, max_matches, max_scanned)
    }
    fn insert(
        &self,
        _: &str,
        _: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(Self::refused("insert"))
    }
    fn update(
        &self,
        _: &str,
        _: &str,
        _: Option<u64>,
        _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        Err(Self::refused("update"))
    }
    fn update_many(
        &self,
        _: &str,
        _: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        Err(Self::refused("update_many"))
    }
    fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> {
        Err(Self::refused("delete"))
    }
    fn prune(
        &self,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: bool,
    ) -> Result<Vec<String>, WeftonError> {
        Err(Self::refused("prune"))
    }
    fn archive_and_prune(
        &self,
        _: &str,
        _: &str,
        _: &dyn Fn(&StoredRecord) -> bool,
        _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        Err(Self::refused("archive_and_prune"))
    }
    fn commit_batch(&self, _: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
        Err(Self::refused("commit_batch"))
    }
    fn commit_audited(
        &self,
        _: &[AuditedChange],
        _: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        Err(Self::refused("commit_audited"))
    }
    fn commit_audited_at_head(
        &self,
        _: &[AuditedChange],
        _: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        Err(Self::refused("commit_audited_at_head"))
    }
    fn acquire_file_lock(
        &self,
        path: &std::path::Path,
        options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        self.inner.acquire_file_lock(path, options)
    }
}

/// A dry-run preview refuses every write, so the walk cannot mark its
/// place: both readers answer from the bounded scan instead, and the
/// store gains no row. (the walk error became a
/// settlement retry instead of the plain refusal).
#[test]
fn read_only_store_answers_from_the_bounded_scan() {
    let dir = tempfile::tempdir().unwrap();
    let inner = file_project_store(dir.path());
    inner
        .insert(
            "reply-settlements",
            &InsertRecord {
                id: "stage-live".into(),
                fields: BTreeMap::from([("message_id".into(), JsonValue::String("m1".into()))]),
            },
        )
        .unwrap();
    inner
        .insert("turn-intents", &kept_intent("turn-live", "m1"))
        .unwrap();
    let veiled = ReadOnlyVeil { inner: &inner };
    let stages = unsettled_stage_for(&veiled, "m1").unwrap();
    assert_eq!(stages.len(), 1);
    assert_eq!(stages[0].id, "stage-live");
    let (replies, _) = pending_replies_for(&veiled, "p1", "m1").unwrap();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].turn_id, "turn-live");
    assert!(
        inner
            .list(
                wefton_state_ports::store::open_index::OPEN_COLLECTION,
                &|_| true
            )
            .unwrap()
            .is_empty()
    );
}
