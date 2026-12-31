//! A store held open for a step of many writes (`StorePort::hold_open`): the
//! journal stays between the writes, and a process killed in the middle of the
//! step loses no write whose call had returned.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use wefton_state_ports::store::{AuditedChange, InsertRecord, StorePort};
use wefton_storage::st_store::{FileStore, FileStoreOptions, open_file_store};

const DIR_ENV: &str = "WEFTON_HELD_STORE_DIR";
const CHILD: &str = "a_kill_between_the_writes_of_a_step_loses_no_returned_write";
const SECOND_DIR_ENV: &str = "WEFTON_HELD_STORE_SECOND_DIR";
const SECOND_CHILD: &str = "a_second_process_writes_while_the_store_is_held";

fn bind(dir: &Path) -> FileStore {
    open_file_store(FileStoreOptions {
        dir: dir.to_path_buf(),
        lock_timeout: Duration::from_secs(5),
        max_cache_bytes: 0,
    })
}

fn record(id: String) -> InsertRecord {
    InsertRecord {
        id,
        fields: BTreeMap::new(),
    }
}

fn journal_bytes(dir: &Path) -> u64 {
    std::fs::metadata(dir.join("wefton.db-wal")).map_or(0, |meta| meta.len())
}

#[test]
fn a_held_store_keeps_its_journal_between_writes() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("projects").join("p1");
    let store = bind(&dir);
    store.insert("running", &record("first".into())).unwrap();
    assert_eq!(journal_bytes(&dir), 0, "an unheld write closes the journal");

    let held = store.hold_open().expect("a disk store can be held");
    store.insert("running", &record("second".into())).unwrap();
    let after_one = journal_bytes(&dir);
    assert!(after_one > 0, "a held store keeps the journal");
    store.insert("running", &record("third".into())).unwrap();
    assert!(journal_bytes(&dir) > after_one);
    drop(held);

    assert_eq!(journal_bytes(&dir), 0, "the end of the step closes it");
    assert_eq!(store.list("running", &|_| true).unwrap().len(), 3);
}

#[test]
fn an_open_store_refuses_writes_after_a_newer_format_is_published() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("projects").join("p1");
    let store = bind(&dir);
    store.insert("running", &record("before".into())).unwrap();
    let held = store.hold_open().expect("the old store stays open");

    let newer = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
    newer
        .execute_batch(
            "BEGIN IMMEDIATE;
         UPDATE store_meta SET value='2' WHERE key='format_write_min';
         UPDATE store_meta SET value='9.9' WHERE key='last_written_by';
         COMMIT;",
        )
        .unwrap();
    let error = store
        .insert("running", &record("after".into()))
        .unwrap_err();
    assert!(error.message.contains("update wefton"), "{error:?}");
    assert!(error.message.contains("9.9"), "{error:?}");
    drop(held);
    let count: i64 = newer
        .query_row(
            "SELECT count(*) FROM records WHERE collection='running' AND id='after'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(count, 0, "the old store must not write after the upgrade");
    assert!(store.get("running", "before").unwrap().is_some());
}

#[cfg(target_os = "linux")]
#[test]
fn updatewalk_format_guard_serializes_an_upgrade_with_the_file_write() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().to_path_buf();
    let (pin, _) = wefton_storage::st_must_exist::pin_retention_data_dir(&dir).unwrap();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let mut newer = None;
    wefton_storage::st_store::with_pinned_format_write(&pin, || {
        let dir = dir.clone();
        newer = Some(std::thread::spawn(move || {
            let db = rusqlite::Connection::open(dir.join("wefton.db")).unwrap();
            db.busy_timeout(Duration::from_secs(5)).unwrap();
            started_tx.send(()).unwrap();
            db.execute(
                "UPDATE store_meta SET value='2' WHERE key='format_write_min'",
                [],
            )
            .unwrap();
            done_tx.send(()).unwrap();
        }));
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            matches!(
                done_rx.recv_timeout(Duration::from_millis(250)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ),
            "upgrade must wait for the file write"
        );
        Ok(())
    })
    .unwrap();
    newer.unwrap().join().unwrap();
    done_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let error = wefton_storage::st_store::with_pinned_format_write(&pin, || Ok(())).unwrap_err();
    assert!(error.message.contains("update wefton"), "{error:?}");
}

// Each write of the step is one batch of two records.
fn child(dir: &Path) -> ! {
    let store = bind(dir);
    store.insert("running", &record("seed".into())).unwrap();
    let _held = store.hold_open().unwrap();
    for number in 0..u32::MAX {
        let batch = ["escalation", "leader-inbox"].map(|collection| AuditedChange::Insert {
            collection: collection.into(),
            record: record(format!("notice-{number}")),
        });
        store.commit_batch(&batch).unwrap();
        println!("returned {number}");
    }
    unreachable!("the parent kills this process");
}

#[test]
fn a_kill_between_the_writes_of_a_step_loses_no_returned_write() {
    if let Some(dir) = std::env::var_os(DIR_ENV) {
        child(Path::new(&dir));
    }
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("projects").join("p1");
    let mut publisher = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", CHILD, "--nocapture"])
        .env(DIR_ENV, &dir)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut returned = 0;
    for line in BufReader::new(publisher.stdout.take().unwrap()).lines() {
        // The harness may print on the same line as the first write.
        if let Some((_, number)) = line.unwrap().split_once("returned ") {
            returned = number.parse::<u32>().unwrap() + 1;
        }
        if returned == 20 {
            break;
        }
    }
    publisher.kill().unwrap();
    publisher.wait().unwrap();
    assert_eq!(returned, 20, "the child stopped on its own");
    assert!(
        journal_bytes(&dir) > 0,
        "the child was killed while holding"
    );

    let store = bind(&dir);
    let ids = |collection: &str| {
        let records = store.list(collection, &|_| true).unwrap();
        records
            .into_iter()
            .map(|record| record.id)
            .collect::<std::collections::BTreeSet<_>>()
    };
    let notices = ids("escalation");
    for number in 0..returned {
        assert!(notices.contains(&format!("notice-{number}")), "{number}");
    }
    // Both records of a batch, or neither: also for the one cut off by the kill.
    assert_eq!(notices, ids("leader-inbox"));
    store.insert("running", &record("after".into())).unwrap();
}

fn second_child(dir: &Path) -> ! {
    let store = bind(dir);
    for number in 0..50u32 {
        store
            .insert("running", &record(format!("other-{number}")))
            .unwrap();
    }
    std::process::exit(0);
}

#[test]
fn a_second_process_writes_while_the_store_is_held() {
    if let Some(dir) = std::env::var_os(SECOND_DIR_ENV) {
        second_child(Path::new(&dir));
    }
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("projects").join("p1");
    let store = bind(&dir);
    store.insert("running", &record("seed".into())).unwrap();
    let held = store.hold_open().expect("a disk store can be held");
    // The hold stays for the whole child run, so every child write lands
    // while the store is held open; a lock the hold wrongly kept would fail
    // the child with a busy error.
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", SECOND_CHILD, "--nocapture"])
        .env(SECOND_DIR_ENV, &dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "second writer failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        journal_bytes(&dir) > 0,
        "the hold was still in place for the child writes"
    );
    drop(held);
    let ids = store
        .list("running", &|_| true)
        .unwrap()
        .into_iter()
        .map(|record| record.id)
        .collect::<std::collections::BTreeSet<_>>();
    assert!(ids.contains("seed"));
    for number in 0..50u32 {
        assert!(ids.contains(&format!("other-{number}")), "{number}");
    }
    store.insert("running", &record("after".into())).unwrap();
}
