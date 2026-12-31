use std::collections::BTreeMap;
use std::sync::{
    Arc, Barrier,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use wefton_foundation::core_error::{JsonNumber, JsonValue, WeftonError};
use wefton_state_ports::store::ledger_chain::{
    ChainLink, LEDGER_CHAIN_COLLECTION, chain_append, chain_body_hash, chain_changes,
    chain_entry_id, chain_genesis, chain_head_id, chain_row_hash, commit_chained,
};
use wefton_state_ports::store::{AuditedChange, InsertRecord, StorePort};
use wefton_storage::st_store::{FileStoreOptions, open_file_store};

#[test]
fn two_writers_do_not_take_the_same_ledger_chain_number() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("projects").join("p1");
    let open = || {
        open_file_store(FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::from_secs(5),
            max_cache_bytes: 0,
        })
    };
    let barrier = Arc::new(Barrier::new(8));
    let mut joins = Vec::new();
    for index in 0..8 {
        let barrier = barrier.clone();
        let store = open();
        joins.push(std::thread::spawn(move || {
            let id = format!("row-{index}");
            let fields = BTreeMap::from([("note".to_string(), JsonValue::String(id.clone()))]);
            let body_hash = chain_body_hash(&fields).unwrap();
            let source = AuditedChange::Insert {
                collection: "quality-events".into(),
                record: InsertRecord {
                    id: id.clone(),
                    fields,
                },
            };
            barrier.wait();
            commit_chained(
                &store,
                source,
                "quality-events",
                &id,
                &body_hash,
                &[("task-1", "turn")],
            )
        }));
    }
    let mut errors = Vec::new();
    for join in joins {
        if let Err(error) = join.join().unwrap() {
            errors.push(error.message);
        }
    }
    assert!(errors.is_empty(), "{errors:?}");
    let store = open();
    let head = store.get("ledger-chain", "head:task-1").unwrap().unwrap();
    assert_eq!(
        head.fields.get("count"),
        Some(&JsonValue::Number(
            wefton_foundation::core_error::JsonNumber::Unsigned(8)
        ))
    );
}

fn text(value: &str) -> JsonValue {
    JsonValue::String(value.to_string())
}

fn field_string(fields: &BTreeMap<String, JsonValue>, key: &str) -> Option<String> {
    match fields.get(key) {
        Some(JsonValue::String(value)) => Some(value.clone()),
        _ => None,
    }
}

/// One chained source row, stamped with its written hash the way every real
/// caller stamps its row before linking it.
fn chained_source(
    collection: &str,
    id: &str,
    note: &str,
) -> (AuditedChange, String, BTreeMap<String, JsonValue>) {
    let fields = BTreeMap::from([("note".to_string(), text(note))]);
    let body_hash = chain_body_hash(&fields).unwrap();
    let mut stamped = fields;
    stamped.insert("ledgerBodyHash".to_string(), text(&body_hash));
    (
        AuditedChange::Insert {
            collection: collection.to_string(),
            record: InsertRecord {
                id: id.to_string(),
                fields: stamped.clone(),
            },
        },
        body_hash,
        stamped,
    )
}

/// The write-time chain check of `verify_chain`, over one task: entries form
/// a contiguous sequence from the genesis, every link and hash holds, every
/// source row is present with its written hash, and the head pins the tip.
fn assert_chain_whole(store: &dyn StorePort, task_id: &str, count: u64) {
    let mut entries: Vec<(u64, BTreeMap<String, JsonValue>)> = Vec::new();
    for row in store.list(LEDGER_CHAIN_COLLECTION, &|_| true).unwrap() {
        if row.id == chain_head_id(task_id) {
            continue;
        }
        if field_string(&row.fields, "task_id").as_deref() != Some(task_id) {
            continue;
        }
        let seq = match row.fields.get("seq") {
            Some(JsonValue::Number(JsonNumber::Unsigned(seq))) => *seq,
            other => panic!("entry {} has no seq: {other:?}", row.id),
        };
        assert_eq!(
            row.id,
            chain_entry_id(task_id, seq),
            "entry id names its seq"
        );
        entries.push((seq, row.fields));
    }
    entries.sort_by_key(|(seq, _)| *seq);
    assert_eq!(entries.len() as u64, count, "entry count");
    let mut prev = chain_genesis(task_id);
    for (index, (seq, fields)) in entries.iter().enumerate() {
        assert_eq!(*seq, index as u64, "contiguous sequence");
        assert_eq!(
            field_string(fields, "prev_hash").as_deref(),
            Some(prev.as_str()),
            "link {seq}"
        );
        let kind = field_string(fields, "kind").unwrap();
        let source_collection = field_string(fields, "source_collection").unwrap();
        let source_id = field_string(fields, "source_id").unwrap();
        let body_hash = field_string(fields, "body_hash").unwrap();
        let expected = chain_row_hash(
            task_id,
            *seq,
            &kind,
            &source_collection,
            &source_id,
            &prev,
            &body_hash,
        );
        assert_eq!(
            field_string(fields, "row_hash").as_deref(),
            Some(expected.as_str()),
            "entry hash {seq}"
        );
        let row = store
            .get(&source_collection, &source_id)
            .unwrap()
            .unwrap_or_else(|| panic!("source row {source_collection}/{source_id} is missing"));
        assert_eq!(
            field_string(&row.fields, "ledgerBodyHash").as_deref(),
            Some(body_hash.as_str()),
            "source row carries its written hash"
        );
        assert_eq!(
            chain_body_hash(&row.fields).unwrap(),
            body_hash,
            "source row unedited since the write"
        );
        prev = expected;
    }
    let head = store
        .get(LEDGER_CHAIN_COLLECTION, &chain_head_id(task_id))
        .unwrap()
        .expect("head row");
    assert_eq!(
        head.fields.get("count"),
        Some(&JsonValue::Number(JsonNumber::Unsigned(count))),
        "head count"
    );
    assert_eq!(
        field_string(&head.fields, "tip").as_deref(),
        Some(prev.as_str()),
        "head tip"
    );
}

/// Stage one chained source row, entry and head move inside the caller's
/// command, the way `review assign` stages its seal: the read set is
/// dropped at staging, and the publish alone meets the rival's commit.
fn stage_chained(
    store: &dyn StorePort,
    task_id: &str,
    source_id: &str,
    kind: &str,
) -> Result<(), WeftonError> {
    let (source, body_hash, _) = chained_source("quality-events", source_id, kind);
    let (chain, _, read) = chain_changes(
        store,
        task_id,
        &[ChainLink {
            kind,
            source_collection: "quality-events",
            source_id,
            body_hash: &body_hash,
        }],
    )?;
    let mut changes = vec![source];
    changes.extend(chain);
    store.commit_batch_reading(std::slice::from_ref(&read), &changes)?;
    Ok(())
}

/// Commit one chained source row directly, the way the runner's turn and
/// admission writes commit theirs.
fn commit_direct(
    store: &dyn StorePort,
    task_id: &str,
    source_id: &str,
    kind: &str,
) -> Result<(), String> {
    let (source, body_hash, _) = chained_source("quality-events", source_id, kind);
    commit_chained(
        store,
        source,
        "quality-events",
        source_id,
        &body_hash,
        &[(task_id, kind)],
    )
    .map(|_| ())
    .map_err(|error| error.message)
}

/// Run `op` the way `review assign` runs it: one command run per attempt,
/// the whole run again on a record conflict, bounded. Uses the one shared
/// function the review paths use.
fn assign_like<T>(
    store: &dyn StorePort,
    op: impl FnMut() -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    wefton_state_ports::store::project_command_retry_on_conflict(store, "p1", true, &["tasks"], op)
}

/// The reported interleaving, forced: writer A (a person's `review assign`)
/// reads the chain head inside a review command and stages its source row,
/// entry and head move; writer B (the runner) commits the same number
/// directly before A's command publishes. A's loss is a re-read and one
/// more try, never a raw store text.
#[test]
fn staged_chain_write_loses_its_number_to_a_direct_commit_then_retries() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("projects").join("p1");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let open = || {
        open_file_store(FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        })
    };
    let (staged_tx, staged_rx) = std::sync::mpsc::channel::<()>();
    let (committed_tx, committed_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let store_b = open();
    let rival = std::thread::spawn(move || {
        staged_rx
            .recv_timeout(Duration::from_secs(60))
            .expect("writer A stages first");
        committed_tx
            .send(commit_direct(&store_b, "task-1", "row-b", "turn"))
            .expect("report the rival commit");
    });
    let store_a = open();
    let first_run = AtomicBool::new(true);
    let mut op = || {
        stage_chained(&store_a, "task-1", "row-a", "attribution")?;
        if first_run.swap(false, Ordering::SeqCst) {
            staged_tx.send(()).expect("release the rival");
            committed_rx
                .recv_timeout(Duration::from_secs(60))
                .expect("rival commits before the publish")
                .expect("rival commit succeeds");
        }
        Ok(())
    };
    let result: Result<(), WeftonError> = assign_like(&store_a, &mut op);
    rival.join().expect("rival thread");
    assert!(
        result.is_ok(),
        "staged writer retries its lost number: {:?}",
        result.err().map(|error| error.message)
    );
    assert_chain_whole(&open(), "task-1", 2);
}

/// The same lost number inside a plain project command (the verdict record
/// path): the command's own stale run retries it.
#[test]
fn staged_chain_write_retries_inside_a_plain_command() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("projects").join("p1");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let open = || {
        open_file_store(FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        })
    };
    let (staged_tx, staged_rx) = std::sync::mpsc::channel::<()>();
    let (committed_tx, committed_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let store_b = open();
    let rival = std::thread::spawn(move || {
        staged_rx
            .recv_timeout(Duration::from_secs(60))
            .expect("writer A stages first");
        committed_tx
            .send(commit_direct(&store_b, "task-1", "row-b", "turn"))
            .expect("report the rival commit");
    });
    let store_a = open();
    let first_run = AtomicBool::new(true);
    let result: Result<(), WeftonError> =
        wefton_state_ports::store::project_command(&store_a, "p1", false, || {
            stage_chained(&store_a, "task-1", "row-a", "attribution")?;
            if first_run.swap(false, Ordering::SeqCst) {
                staged_tx.send(()).expect("release the rival");
                committed_rx
                    .recv_timeout(Duration::from_secs(60))
                    .expect("rival commits before the publish")
                    .expect("rival commit succeeds");
            }
            Ok(())
        });
    rival.join().expect("rival thread");
    assert!(
        result.is_ok(),
        "staged writer retries its lost number: {:?}",
        result.err().map(|error| error.message)
    );
    assert_chain_whole(&open(), "task-1", 2);
}

/// 200 rounds of the same race: every round the staged writer reads, the
/// direct writer takes its number, and the staged writer re-reads and
/// publishes. No error, nothing written twice, the chain whole.
#[test]
fn two_hundred_rounds_of_staged_and_direct_writers_keep_the_chain_whole() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("projects").join("p1");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let open = || {
        open_file_store(FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        })
    };
    for round in 0..200u32 {
        let (staged_tx, staged_rx) = std::sync::mpsc::channel::<()>();
        let (committed_tx, committed_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let store_b = open();
        let rival_id = format!("round-{round}-b");
        let rival = std::thread::spawn(move || {
            staged_rx
                .recv_timeout(Duration::from_secs(60))
                .expect("writer A stages first");
            committed_tx
                .send(commit_direct(&store_b, "task-200", &rival_id, "turn"))
                .expect("report the rival commit");
        });
        let store_a = open();
        let own_id = format!("round-{round}-a");
        let first_run = AtomicBool::new(true);
        let mut op = || {
            stage_chained(&store_a, "task-200", &own_id, "attribution")?;
            if first_run.swap(false, Ordering::SeqCst) {
                staged_tx.send(()).expect("release the rival");
                committed_rx
                    .recv_timeout(Duration::from_secs(60))
                    .expect("rival commits before the publish")
                    .expect("rival commit succeeds");
            }
            Ok(())
        };
        let result: Result<(), WeftonError> = assign_like(&store_a, &mut op);
        rival.join().expect("rival thread");
        assert!(
            result.is_ok(),
            "round {round}: {:?}",
            result.err().map(|error| error.message)
        );
    }
    assert_chain_whole(&open(), "task-200", 400);
}

/// When the chain keeps moving under a command past every retry, the writer
/// reads one true sentence with the way on, never a row id — and nothing
/// of its own act was written.
#[test]
fn ledger_contention_past_every_retry_is_one_true_sentence() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("projects").join("p1");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let open = || {
        open_file_store(FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        })
    };
    // Eight staged runs: the rival takes each number between the read and
    // the publish, so every publish loses and the command runs out of tries.
    let (staged_tx, staged_rx) = std::sync::mpsc::channel::<u32>();
    let (committed_tx, committed_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let store_b = open();
    let rival = std::thread::spawn(move || {
        for _ in 0..8u32 {
            let round = staged_rx
                .recv_timeout(Duration::from_secs(60))
                .expect("writer A stages first");
            let id = format!("round-{round}-b");
            committed_tx
                .send(commit_direct(&store_b, "task-sentence", &id, "turn"))
                .expect("report the rival commit");
        }
    });
    let store_a = open();
    let runs = std::sync::atomic::AtomicU32::new(0);
    let mut op = || {
        let round = runs.fetch_add(1, Ordering::SeqCst);
        stage_chained(&store_a, "task-sentence", "row-a", "attribution")?;
        staged_tx.send(round).expect("release the rival");
        committed_rx
            .recv_timeout(Duration::from_secs(60))
            .expect("rival commits before the publish")
            .expect("rival commit succeeds");
        Ok(())
    };
    let result: Result<(), WeftonError> = assign_like(&store_a, &mut op);
    rival.join().expect("rival thread");
    let error = result.expect_err("eight lost numbers run out of retries");
    assert_eq!(
        error.message,
        "Another writer kept updating this task's review ledger; nothing was written, run the command again",
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("record_contention".to_string()))
    );
    assert_eq!(
        error.details.get("committed"),
        Some(&JsonValue::Bool(false))
    );
    // Nothing of the losing act was written: no source row, and the chain
    // holds exactly the rival's eight links, whole.
    let store = open();
    assert!(store.get("quality-events", "row-a").unwrap().is_none());
    assert_chain_whole(&store, "task-sentence", 8);
}

/// Eight writers appending through `chain_append` at once, sixty rounds:
/// a lost entry number between the check and the insert is read again,
/// never an error, and the chain stays whole.
#[test]
fn chain_append_herd_reads_lost_numbers_again() {
    const WRITERS: usize = 8;
    const ROUNDS: usize = 60;
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("projects").join("p1");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let open = || {
        open_file_store(FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::from_secs(30),
            max_cache_bytes: 0,
        })
    };
    let barrier = Arc::new(Barrier::new(WRITERS));
    let mut joins = Vec::new();
    for writer in 0..WRITERS {
        let barrier = barrier.clone();
        let store = open();
        joins.push(std::thread::spawn(move || {
            let mut outcomes = Vec::with_capacity(ROUNDS);
            for round in 0..ROUNDS {
                let id = format!("herd-{writer}-{round}");
                let fields = BTreeMap::from([("note".to_string(), JsonValue::String(id.clone()))]);
                let body_hash = chain_body_hash(&fields).unwrap();
                let mut stamped = fields;
                stamped.insert("ledgerBodyHash".to_string(), text(&body_hash));
                store
                    .insert(
                        "quality-events",
                        &InsertRecord {
                            id: id.clone(),
                            fields: stamped,
                        },
                    )
                    .unwrap();
                barrier.wait();
                outcomes.push(
                    chain_append(
                        &store,
                        "task-herd",
                        "turn",
                        "quality-events",
                        &id,
                        &body_hash,
                    )
                    .map(|_| ())
                    .map_err(|error| error.message),
                );
            }
            outcomes
        }));
    }
    let mut errors = Vec::new();
    for join in joins {
        for result in join.join().unwrap() {
            if let Err(message) = result {
                errors.push(message);
            }
        }
    }
    assert!(errors.is_empty(), "{errors:?}");
    assert_chain_whole(&open(), "task-herd", (WRITERS * ROUNDS) as u64);
}

/// Thirty-two direct writers, ten chained commits each, on one run: every
/// try that loses its number pauses longer with a random part, so the herd
/// spreads and no write is lost; the chain stays whole.
#[test]
fn thirty_two_direct_writers_lose_no_chained_write() {
    const WRITERS: usize = 32;
    const ROUNDS: usize = 10;
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("projects").join("p1");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let open = || {
        open_file_store(FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::from_secs(30),
            max_cache_bytes: 0,
        })
    };
    let barrier = Arc::new(Barrier::new(WRITERS));
    let mut joins = Vec::new();
    for writer in 0..WRITERS {
        let barrier = barrier.clone();
        let store = open();
        joins.push(std::thread::spawn(move || {
            let mut outcomes = Vec::with_capacity(ROUNDS);
            for round in 0..ROUNDS {
                let id = format!("mob-{writer}-{round}");
                let (source, body_hash, _) = chained_source("quality-events", &id, "turn");
                barrier.wait();
                outcomes.push(
                    commit_chained(
                        &store,
                        source,
                        "quality-events",
                        &id,
                        &body_hash,
                        &[("task-mob", "turn")],
                    )
                    .map(|_| ())
                    .map_err(|error| error.message),
                );
            }
            outcomes
        }));
    }
    let mut errors = Vec::new();
    for join in joins {
        for result in join.join().unwrap() {
            if let Err(message) = result {
                errors.push(message);
            }
        }
    }
    assert!(errors.is_empty(), "{errors:?}");
    assert_chain_whole(&open(), "task-mob", (WRITERS * ROUNDS) as u64);
}

/// A direct chained write whose every try loses its number: the true
/// sentence, never the store's row text, marked retryable for the runner.
#[test]
fn direct_chain_contention_past_every_retry_is_one_true_sentence() {
    use std::sync::atomic::AtomicU32;
    use wefton_state_ports::store::ledger_chain::chain_contended;
    use wefton_state_ports::store::{
        AdvisoryLock, AuditObligation, DurableCommit, LockOptions, StoredRecord, VersionedPatch,
    };

    struct AlwaysContended {
        attempts: AtomicU32,
    }

    #[rustfmt::skip]
    impl StorePort for AlwaysContended {
        fn get(&self, _: &str, _: &str) -> Result<Option<StoredRecord>, WeftonError> { Ok(None) }
        fn list(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool) -> Result<Vec<StoredRecord>, WeftonError> { Ok(Vec::new()) }
        fn insert(&self, _: &str, _: &InsertRecord) -> Result<DurableCommit<StoredRecord>, WeftonError> { panic!("unexpected insert") }
        fn update(&self, _: &str, _: &str, _: Option<u64>, _: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>) -> Result<DurableCommit<StoredRecord>, WeftonError> { panic!("unexpected update") }
        fn update_many(&self, _: &str, _: &[VersionedPatch]) -> Result<DurableCommit<Vec<StoredRecord>>, WeftonError> { panic!("unexpected update_many") }
        fn delete(&self, _: &str, _: &str, _: Option<u64>) -> Result<DurableCommit<bool>, WeftonError> { panic!("unexpected delete") }
        fn prune(&self, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: bool) -> Result<Vec<String>, WeftonError> { panic!("unexpected prune") }
        fn archive_and_prune(&self, _: &str, _: &str, _: &dyn Fn(&StoredRecord) -> bool, _: &mut dyn FnMut(&StoredRecord) -> Result<InsertRecord, WeftonError>) -> Result<DurableCommit<Vec<String>>, WeftonError> { panic!("unexpected archive") }
        fn commit_audited(&self, _: &[AuditedChange], _: &[AuditObligation]) -> Result<DurableCommit<()>, WeftonError> { panic!("unexpected commit_audited") }
        fn acquire_file_lock(&self, _: &std::path::Path, _: &LockOptions) -> Result<Box<dyn AdvisoryLock>, WeftonError> { panic!("unexpected lock") }
        fn commit_batch_reading(&self, _: &[wefton_state_ports::store::ReadRow], _: &[AuditedChange]) -> Result<DurableCommit<()>, WeftonError> {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            Err(wefton_state_ports::store::ReadRow {
                collection: LEDGER_CHAIN_COLLECTION.to_string(),
                id: chain_head_id("task-1"),
                version: None,
            }
            .changed())
        }
    }

    let store = AlwaysContended {
        attempts: AtomicU32::new(0),
    };
    let (source, body_hash, _) = chained_source("quality-events", "row-a", "turn");
    let error = commit_chained(
        &store,
        source,
        "quality-events",
        "row-a",
        &body_hash,
        &[("task-1", "turn")],
    )
    .expect_err("every try loses its number");
    assert_eq!(
        store.attempts.load(Ordering::SeqCst),
        32,
        "all write tries run out"
    );
    assert_eq!(
        error.message,
        "Another writer kept updating this task's review ledger; nothing was written, try the write again",
    );
    assert_eq!(
        error.details.get("reason"),
        Some(&JsonValue::String("ledger_chain_contended".to_string()))
    );
    assert_eq!(
        error.details.get("committed"),
        Some(&JsonValue::Bool(false))
    );
    assert!(chain_contended(&error), "the runner retries it");
}

/// Close-with-anchor keeps a prepare/commit split: `prepare_completion`
/// reads the chain number, and the close commits the prepared anchor with
/// the close. A runner turn that takes the prepared number between the two
/// is detected (never committed blindly), and the close prepares again on
/// the advanced head instead of failing the person with a raw store text.
#[test]
fn close_pattern_prepared_anchor_commit_survives_a_direct_chain_move() {
    use wefton_state_ports::store::ledger_chain::chain_contended;

    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("projects").join("p1");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let open = || {
        open_file_store(FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        })
    };
    // 1. The close prepares its anchor row plus chain link (number 0).
    let store = open();
    let (source, body_hash, _) = chained_source("ledger-anchors", "anchor-close-1", "close");
    let (chain, _, _) = chain_changes(
        &store,
        "task-close",
        &[ChainLink {
            kind: "anchor",
            source_collection: "ledger-anchors",
            source_id: "anchor-close-1",
            body_hash: &body_hash,
        }],
    )
    .unwrap();
    let mut prepared = vec![source];
    prepared.extend(chain);
    // 2. A runner turn takes number 0 before the close commits.
    commit_direct(&open(), "task-close", "row-rival", "turn").expect("rival commits");
    // 3. The stale prepare is detected as contention, never committed
    // blindly; prepared again on the advanced head it commits with the
    // same anchor row.
    let stale = store
        .commit_batch(&prepared)
        .expect_err("stale number fails");
    assert!(
        chain_contended(&stale),
        "the close runs again on it: {}",
        stale.message
    );
    let (chain, _, _) = chain_changes(
        &store,
        "task-close",
        &[ChainLink {
            kind: "anchor",
            source_collection: "ledger-anchors",
            source_id: "anchor-close-1",
            body_hash: &body_hash,
        }],
    )
    .unwrap();
    let mut prepared = vec![prepared.into_iter().next().unwrap()];
    prepared.extend(chain);
    store
        .commit_batch(&prepared)
        .expect("re-prepared close commits");
    assert_eq!(
        open()
            .list("ledger-anchors", &|_| true)
            .unwrap()
            .iter()
            .filter(|row| row.id == "anchor-close-1")
            .count(),
        1,
        "the anchor row commits once"
    );
    assert_chain_whole(&open(), "task-close", 2);
}

/// The same hole with the other rival: a person's staged `review assign`
/// publish takes the close's prepared number; the close prepares again.
#[test]
fn close_pattern_prepared_anchor_commit_survives_a_staged_chain_move() {
    use wefton_state_ports::store::ledger_chain::chain_contended;

    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("projects").join("p1");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let open = || {
        open_file_store(FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        })
    };
    // 1. The close prepares its anchor row plus chain link (number 0).
    let store = open();
    let (source, body_hash, _) = chained_source("ledger-anchors", "anchor-close-1", "close");
    let (chain, _, _) = chain_changes(
        &store,
        "task-close",
        &[ChainLink {
            kind: "anchor",
            source_collection: "ledger-anchors",
            source_id: "anchor-close-1",
            body_hash: &body_hash,
        }],
    )
    .unwrap();
    let mut prepared = vec![source];
    prepared.extend(chain);
    // 2. A staged review command publishes and takes number 0.
    let rival = open();
    let staged: Result<(), WeftonError> = assign_like(&rival, || {
        stage_chained(&rival, "task-close", "row-rival", "attribution")
    });
    staged.expect("staged rival publishes");
    // 3. The stale prepare is detected as contention; prepared again on
    // the advanced head it commits with the same anchor row.
    let stale = store
        .commit_batch(&prepared)
        .expect_err("stale number fails");
    assert!(
        chain_contended(&stale),
        "the close runs again on it: {}",
        stale.message
    );
    let (chain, _, _) = chain_changes(
        &store,
        "task-close",
        &[ChainLink {
            kind: "anchor",
            source_collection: "ledger-anchors",
            source_id: "anchor-close-1",
            body_hash: &body_hash,
        }],
    )
    .unwrap();
    let mut prepared = vec![prepared.into_iter().next().unwrap()];
    prepared.extend(chain);
    store
        .commit_batch(&prepared)
        .expect("re-prepared close commits");
    assert_chain_whole(&open(), "task-close", 2);
}

/// The guard a retried command run registers for its outside-store work
/// (the review copy's abort disarm): the losing run's directory is removed
/// when its publish fails, the winning run's is kept. One staged write,
/// one rival, one publish.
#[test]
fn lost_command_run_removes_its_registered_cleanup_dir() {
    use std::sync::atomic::AtomicU32;

    struct AbortCleanup(Option<Box<dyn FnOnce()>>);
    impl AbortCleanup {
        fn disarm(mut self) {
            self.0.take();
        }
    }
    impl Drop for AbortCleanup {
        fn drop(&mut self) {
            if let Some(action) = self.0.take() {
                action()
            }
        }
    }

    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("projects").join("p1");
    std::fs::create_dir_all(dir.join("locks")).unwrap();
    let open = || {
        open_file_store(FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::from_secs(10),
            max_cache_bytes: 0,
        })
    };
    let copies = root.path().join("copies");
    std::fs::create_dir_all(&copies).unwrap();
    let (staged_tx, staged_rx) = std::sync::mpsc::channel::<()>();
    let (committed_tx, committed_rx) = std::sync::mpsc::channel::<()>();
    let rival_store = open();
    let rival = std::thread::spawn(move || {
        staged_rx
            .recv_timeout(Duration::from_secs(60))
            .expect("first run stages first");
        commit_direct(&rival_store, "task-copy", "row-rival", "turn").expect("rival commits");
        committed_tx.send(()).unwrap();
    });
    let store = open();
    let attempts = AtomicU32::new(0);
    let rivaled = AtomicBool::new(false);
    assign_like(&store, || {
        let attempt = attempts.fetch_add(1, Ordering::SeqCst);
        // One outside-store directory per run, guarded the way
        // `create_copy_at` guards its envelope.
        let owned = copies.join(format!("copy-{attempt}"));
        std::fs::create_dir_all(&owned).unwrap();
        let cleanup = AbortCleanup(Some(Box::new({
            let owned = owned.clone();
            move || {
                let _ = std::fs::remove_dir_all(&owned);
            }
        }) as Box<dyn FnOnce()>));
        store.after_commit(Box::new(move || cleanup.disarm()));
        let id = format!("row-copy-{attempt}");
        stage_chained(&store, "task-copy", &id, "attribution")?;
        if !rivaled.swap(true, Ordering::SeqCst) {
            staged_tx.send(()).unwrap();
            committed_rx
                .recv_timeout(Duration::from_secs(60))
                .expect("rival commits before the publish");
        }
        Ok(())
    })
    .expect("the retry publishes on the next number");
    rival.join().unwrap();
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        2,
        "one lost run, one winning run"
    );
    assert!(
        !copies.join("copy-0").exists(),
        "the lost run's directory is removed"
    );
    assert!(
        copies.join("copy-1").exists(),
        "the winning run's directory is kept"
    );
    assert_chain_whole(&open(), "task-copy", 2);
}
