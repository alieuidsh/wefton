use super::*;

/// Time one old-store walk over 100,000 finished rows, once, for the
/// report. Ignored: minutes of planting, not for every gate.
#[test]
#[ignore]
fn time_old_store_walk_100000_rows_reports_once() {
    let dir = tempfile::tempdir().unwrap();
    let store = file_project_store(dir.path());
    plant_history(&store, 100_000);
    store
        .insert(
            "reply-settlements",
            &InsertRecord {
                id: "stage-live".into(),
                fields: BTreeMap::from([("message_id".into(), JsonValue::String("m-live".into()))]),
            },
        )
        .unwrap();
    let clock = wefton_testkit::clock::FakeClock::new(0);
    let walked = elapsed_of(&clock, || {
        let found = unsettled_stage_for(&store, "m-live").unwrap();
        assert_eq!(found.len(), 1);
    });
    eprintln!("old-store walk 100,000 finished rows + first answer: {walked:?}");
}

fn elapsed_of(
    clock: &dyn wefton_execution_ports::clock::ClockPort,
    run: impl FnOnce(),
) -> std::time::Duration {
    let start = clock.elapsed_origin();
    run();
    start()
}

fn old_turn_change(index: usize) -> AuditedChange {
    AuditedChange::Insert {
        collection: "host-run-records".into(),
        record: InsertRecord {
            id: format!("old-turn-{index:06}"),
            fields: BTreeMap::from([
                ("action".into(), JsonValue::String("send_turn".into())),
                (
                    "agentId".into(),
                    JsonValue::String(format!("other-{}", index % 50)),
                ),
                ("runtimeId".into(), JsonValue::String("rt".into())),
                (
                    "at".into(),
                    JsonValue::String("2025-01-01T00:00:00Z".into()),
                ),
                ("tokensModel".into(), JsonValue::String("model-old".into())),
            ]),
        },
    }
}

fn old_stage_change(index: usize) -> AuditedChange {
    AuditedChange::Insert {
        collection: "reply-settlements".into(),
        record: settled_stage(&format!("old-stage-{index:06}"), &format!("old-{index:06}")),
    }
}

fn old_intent_change(index: usize) -> AuditedChange {
    let mut intent = kept_intent(&format!("old-kept-{index:06}"), &format!("old-{index:06}"));
    intent.fields.insert(
        "agentId".into(),
        JsonValue::String(format!("other-{}", index % 50)),
    );
    AuditedChange::Insert {
        collection: "turn-intents".into(),
        record: intent,
    }
}

fn plant_history(store: &dyn StorePort, count: usize) {
    let _held = store.hold_open();
    let mut turns = Vec::new();
    let mut stages = Vec::new();
    let mut intents = Vec::new();
    for index in 0..count {
        turns.push(old_turn_change(index));
        stages.push(old_stage_change(index));
        intents.push(old_intent_change(index));
        if turns.len() >= 2000 {
            store.commit_batch(&turns).unwrap();
            store.commit_batch(&stages).unwrap();
            store.commit_batch(&intents).unwrap();
            turns.clear();
            stages.clear();
            intents.clear();
        }
    }
    for left in [&turns, &stages, &intents] {
        if !left.is_empty() {
            store.commit_batch(left).unwrap();
        }
    }
}

/// The same history rows as [`plant_history`], written straight into
/// the store's own format in one transaction per store: planting
/// 20,000 rows row-by-row would cost minutes, not the reads.
fn plant_history_bulk(store: &wefton_storage::st_store::FileStore, count: usize) {
    let mut changes = Vec::with_capacity(count * 3);
    for index in 0..count {
        changes.push(old_turn_change(index));
        changes.push(old_stage_change(index));
        changes.push(old_intent_change(index));
    }
    wefton_storage::st_store::plant_records_bulk(store, &changes).unwrap();
}

fn plant_live(store: &dyn StorePort) {
    use wefton_state_ports::store::open_index;
    let changes = open_index::seat_last_changes(
        store,
        "a1",
        "rt",
        "",
        "2026-06-01T00:00:00Z",
        "row-live",
        Some("model-live"),
    )
    .unwrap();
    assert!(open_index::apply_changes_best_effort(store, &changes));
    store
        .insert(
            "reply-settlements",
            &InsertRecord {
                id: "stage-live".into(),
                fields: BTreeMap::from([("message_id".into(), JsonValue::String("m-live".into()))]),
            },
        )
        .unwrap();
    open_index::insert_if_absent(
        store,
        open_index::KIND_REPLY_STAGE,
        "m-live",
        "stage-live",
        BTreeMap::from([
            ("messageId".into(), JsonValue::String("m-live".into())),
            ("stageId".into(), JsonValue::String("stage-live".into())),
        ]),
    )
    .unwrap();
    store
        .insert("turn-intents", &kept_intent("turn-live", "m-live"))
        .unwrap();
    open_index::insert_if_absent(
        store,
        open_index::KIND_TURN_INTENT,
        "m-live",
        "turn-live",
        BTreeMap::from([
            ("messageId".into(), JsonValue::String("m-live".into())),
            ("turnId".into(), JsonValue::String("turn-live".into())),
        ]),
    )
    .unwrap();
    store
        .insert(
            crate::tasks_messages::recovery_settlement::SETTLED_REQUEST_COLLECTION,
            &InsertRecord {
                id: "m-settled".into(),
                fields: BTreeMap::from([("settled".into(), JsonValue::String("test".into()))]),
            },
        )
        .unwrap();
}

/// Store rows read, by call: rows the store decoded, not rows
/// returned, so one filtered scan counts as the history it walks.
#[derive(Debug, Default, PartialEq, Eq, Clone, Copy)]
struct ReadCounts {
    get: usize,
    list: usize,
    list_ids: usize,
    list_page: usize,
    list_bounded: usize,
}

/// Rows the real store decoded while one read call ran: the delta
/// of the store's read counter around the call.
fn decoded_while<T>(
    run: impl FnOnce() -> Result<T, WeftonError>,
) -> Result<(T, usize), WeftonError> {
    let before = wefton_storage::st_store::read_decodes();
    let value = run()?;
    Ok((
        value,
        wefton_storage::st_store::read_decodes().saturating_sub(before),
    ))
}

/// A file store that counts the rows its reads decode, per call,
/// and passes everything through.
struct CountingStore<'a> {
    inner: &'a wefton_storage::st_store::FileStore,
    reads: Mutex<ReadCounts>,
}

impl StorePort for CountingStore<'_> {
    fn get(&self, collection: &str, id: &str) -> Result<Option<StoredRecord>, WeftonError> {
        let (found, read) = decoded_while(|| self.inner.get(collection, id))?;
        self.reads.lock().unwrap().get += read;
        Ok(found)
    }
    fn list(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        let (rows, read) = decoded_while(|| self.inner.list(collection, predicate))?;
        self.reads.lock().unwrap().list += read;
        Ok(rows)
    }
    fn list_ids(
        &self,
        collection: &str,
        ids: &std::collections::HashSet<&str>,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        let (rows, read) = decoded_while(|| self.inner.list_ids(collection, ids))?;
        self.reads.lock().unwrap().list_ids += read;
        Ok(rows)
    }
    fn list_page(
        &self,
        collection: &str,
        after: &str,
        limit: usize,
    ) -> Result<Vec<StoredRecord>, WeftonError> {
        let (rows, read) = decoded_while(|| self.inner.list_page(collection, after, limit))?;
        self.reads.lock().unwrap().list_page += read;
        Ok(rows)
    }
    fn list_bounded(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        max_matches: usize,
        max_scanned: usize,
    ) -> Result<wefton_state_ports::store::Bounded<Vec<StoredRecord>>, WeftonError> {
        let (bounded, read) = decoded_while(|| {
            self.inner
                .list_bounded(collection, predicate, max_matches, max_scanned)
        })?;
        self.reads.lock().unwrap().list_bounded += read;
        Ok(bounded)
    }
    fn insert(
        &self,
        collection: &str,
        record: &InsertRecord,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.inner.insert(collection, record)
    }
    fn update(
        &self,
        collection: &str,
        id: &str,
        expected: Option<u64>,
        mutator: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
    ) -> Result<DurableCommit<StoredRecord>, WeftonError> {
        self.inner.update(collection, id, expected, mutator)
    }
    fn update_many(
        &self,
        collection: &str,
        patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> {
        self.inner.update_many(collection, patches)
    }
    fn delete(
        &self,
        collection: &str,
        id: &str,
        expected: Option<u64>,
    ) -> Result<DurableCommit<bool>, WeftonError> {
        self.inner.delete(collection, id, expected)
    }
    fn prune(
        &self,
        collection: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        delete: bool,
    ) -> Result<Vec<String>, WeftonError> {
        self.inner.prune(collection, predicate, delete)
    }
    fn archive_and_prune(
        &self,
        collection: &str,
        archive: &str,
        predicate: &dyn Fn(&StoredRecord) -> bool,
        mapper: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>,
    ) -> Result<DurableCommit<Vec<String>>, WeftonError> {
        self.inner
            .archive_and_prune(collection, archive, predicate, mapper)
    }
    fn commit_batch(&self, changes: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
        self.inner.commit_batch(changes)
    }
    fn commit_audited(
        &self,
        changes: &[AuditedChange],
        obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.inner.commit_audited(changes, obligations)
    }
    fn commit_audited_at_head(
        &self,
        changes: &[AuditedChange],
        obligations: &[AuditObligation],
    ) -> Result<DurableCommit<()>, WeftonError> {
        self.inner.commit_audited_at_head(changes, obligations)
    }
    fn acquire_file_lock(
        &self,
        path: &std::path::Path,
        options: &wefton_state_ports::store::LockOptions,
    ) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
        self.inner.acquire_file_lock(path, options)
    }
}

/// Starts: the seat pool of one seat.
fn probe_seat(store: &dyn StorePort) {
    use wefton_feature_ports::launch_judge::{SeatAccount, seat_pool};
    let pool = seat_pool(store, "a1", "rt", SeatAccount::Exact(None), None).unwrap();
    assert_eq!(pool.model(), Some("model-live"));
}

/// Settles: the keyed receipt check.
fn probe_receipt(store: &dyn StorePort) {
    assert!(settled_receipt_for(store, "m-settled").unwrap());
    assert!(!settled_receipt_for(store, "m-live").unwrap());
}

/// Recovers: stages and replies of one message.
fn probe_recover(store: &dyn StorePort) {
    let stages = unsettled_stage_for(store, "m-live").unwrap();
    assert_eq!(stages.len(), 1);
    let (replies, _) = pending_replies_for(store, "p1", "m-live").unwrap();
    assert_eq!(replies.len(), 1);
}

/// Store reads of five probes through a counting veil.
fn reads_of(store: &wefton_storage::st_store::FileStore, probe: fn(&dyn StorePort)) -> ReadCounts {
    let counting = CountingStore {
        inner: store,
        reads: Mutex::new(ReadCounts::default()),
    };
    for _ in 0..5 {
        probe(&counting);
    }
    *counting.reads.lock().unwrap()
}

/// 2,000 and 20,000 finished rows of each history kind: a turn starts
/// (seat pool), settles (receipt check), and recovers (stages,
/// replies) reading the same number of rows at both sizes, so the
/// cost is flat in history. The migration walks run first, uncounted,
/// like the old proof's first probes; the 100,000-row caps are
/// crossed really by the scan-refusing store tests. Red when any of
/// the three reads scans history (its rows grow tenfold).
#[test]
fn open_reads_cost_flat_by_growth() {
    let small_dir = tempfile::tempdir().unwrap();
    let small = file_project_store(small_dir.path());
    plant_history_bulk(&small, 2_000);
    plant_live(&small);
    let big_dir = tempfile::tempdir().unwrap();
    let big = file_project_store(big_dir.path());
    plant_history_bulk(&big, 20_000);
    plant_live(&big);
    // Migrate both stores first: the counted probes below run on
    // whole indexes.
    probe_seat(&small);
    probe_seat(&big);
    probe_receipt(&small);
    probe_receipt(&big);
    probe_recover(&small);
    probe_recover(&big);
    for (name, probe) in [
        ("seat_pool", probe_seat as fn(&dyn StorePort)),
        ("settled_receipt", probe_receipt as fn(&dyn StorePort)),
        ("recover_reads", probe_recover as fn(&dyn StorePort)),
    ] {
        let small_reads = reads_of(&small, probe);
        let big_reads = reads_of(&big, probe);
        eprintln!("{name} small={small_reads:?} big={big_reads:?}");
        assert_eq!(
            small_reads, big_reads,
            "{name} rows read grow with history: {small_reads:?} against {big_reads:?}"
        );
    }
}
