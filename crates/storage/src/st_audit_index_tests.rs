use super::super::*;
use super::{FILES_PROVED, INDEX_FILE, Index, Place};
use std::path::Path;
use wefton_state_ports::audit::{AuditPort, AuditVerifyOptions, sanitize_audit_event};

fn log_in(dir: &Path, max_segment_bytes: u64) -> AuditLog {
    open_audit_log(AuditLogOptions {
        file: dir.join("audit.log"),
        lock_timeout: Duration::from_secs(5),
        max_segment_bytes,
    })
}

fn event(action: &str, key: Option<u64>) -> SanitizedAuditEvent {
    let data = key.map_or(JsonValue::Null, |key| {
        JsonValue::Object(BTreeMap::from([(
            "outboxKey".to_string(),
            JsonValue::String(key_text(key)),
        )]))
    });
    sanitize_audit_event(
        "human",
        action,
        &JsonValue::Null,
        &JsonValue::Null,
        &data,
        &wefton_foundation::redact::held_value_registry(),
    )
    .unwrap()
}

fn key_text(key: u64) -> String {
    format!("audit.obligation/{key:04}")
}

fn append(log: &AuditLog, key: u64) -> Result<AuditRecord, WeftonError> {
    log.append(&event("test", Some(key)), &mut |_| {})
}

#[test]
#[cfg(unix)]
fn audit_index_write_minimum_refuses_append_and_preserves_history() {
    let temp = tempfile::tempdir().unwrap();
    let log = log_in(temp.path(), 2_048);
    assert_eq!(append(&log, 1).unwrap().seq, 1);
    let path = temp.path().join(INDEX_FILE);
    let newer = super::connect(&path, true).unwrap();
    newer
        .execute_batch(
            "BEGIN IMMEDIATE;
         CREATE TABLE new_index_layout(key TEXT PRIMARY KEY);
         UPDATE store_meta SET value='2' WHERE key='format_write_min';
         UPDATE store_meta SET value='9.9' WHERE key='last_written_by';
         COMMIT;",
        )
        .unwrap();
    drop(newer);
    let error = append(&log, 2).unwrap_err();
    assert!(
        wefton_foundation::core_error::is_schema_write_refusal(&error),
        "{error:?}"
    );
    assert_eq!(log.read_tail(10, &mut |_| {}).unwrap().len(), 1);
}

/// What a wefton without the index does to the same folder.
fn append_without_index(log: &AuditLog, key: u64) {
    let _guard = lock(log).unwrap();
    let mut elsewhere = Index::made(log, Place::Memory, &mut |_| {}).unwrap();
    write_record(
        log,
        &event("test", Some(key)),
        &mut elsewhere,
        wall_now(),
        Faults {
            before_write: false,
            after_write: false,
        },
    )
    .unwrap();
}

fn proved_by(work: impl FnOnce()) -> usize {
    FILES_PROVED.with(|count| count.set(0));
    work();
    FILES_PROVED.with(std::cell::Cell::get)
}

fn sealed(log: &AuditLog) -> Vec<std::path::PathBuf> {
    let dir = audit_segments::segment_dir(log).unwrap();
    audit_segments::load(log)
        .unwrap()
        .segments
        .iter()
        .map(|segment| dir.join(&segment.name))
        .collect()
}

fn reason(error: &WeftonError) -> &str {
    match error.details.get("reason") {
        Some(JsonValue::String(reason)) => reason,
        _ => "",
    }
}

fn verified(log: &AuditLog) -> bool {
    let options = AuditVerifyOptions {
        active_only: false,
        skip_archive: false,
    };
    log.verify(&options, &mut |_| {}).unwrap().ok
}

/// Changes one letter of the first record and keeps the length.
fn edit_first_record(path: &Path) {
    let text = std::fs::read_to_string(path).unwrap();
    std::fs::write(path, text.replacen("\"human\"", "\"nobod\"", 1)).unwrap();
}

/// The index files as they are now, put back later: a crash before the index was written.
#[cfg(unix)]
fn keep_index(dir: &Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    [INDEX_FILE.to_string(), format!("{INDEX_FILE}-wal")]
        .iter()
        .map(|name| dir.join(name))
        .map(|path| (path.clone(), std::fs::read(&path).unwrap()))
        .collect()
}

#[cfg(unix)]
fn put_back(kept: Vec<(std::path::PathBuf, Vec<u8>)>) {
    for (path, bytes) in kept {
        std::fs::write(path, bytes).unwrap();
    }
}

#[test]
#[cfg(unix)]
fn an_event_reads_the_same_in_a_short_and_in_a_long_log() {
    use std::os::unix::fs::PermissionsExt;

    // Measure bytes read through the real log and index. Put both logs
    // on the same private scratch filesystem, using tmpfs when available
    // so 2,000 setup appends need not wait on the host's disk queue.
    let mut scratch = tempfile::Builder::new();
    scratch.permissions(std::fs::Permissions::from_mode(0o700));
    let root = scratch
        .tempdir_in("/dev/shm")
        .ok()
        .filter(|dir| {
            wefton_process::space_disk::disk_free_bytes(dir.path())
                .is_some_and(|bytes| bytes >= 32 << 20)
        })
        .unwrap_or_else(|| scratch.tempdir().unwrap());
    let read_for = |events: u64| {
        let temp = scratch.tempdir_in(root.path()).unwrap();
        let log = log_in(temp.path(), 65_536);
        for key in 0..events {
            append(&log, key).unwrap();
        }
        let mut bytes = 0;
        let proved = proved_by(|| {
            for key in events..events + 20 {
                log.append(&event("test", Some(key)), &mut |read| bytes += read)
                    .unwrap();
                log.append(&event("test", None), &mut |read| bytes += read)
                    .unwrap();
                let tail = log.read_tail(1, &mut |read| bytes += read).unwrap();
                let since = log.read_since(tail[0].seq - 1, &mut |read| bytes += read);
                assert_eq!(since.unwrap(), tail);
            }
        });
        assert_eq!(proved, 0);
        assert!(verified(&log));
        bytes
    };
    let (short, long) = (read_for(10), read_for(2_000));
    assert!(long < short + short / 4, "{short} bytes, then {long}");
}

#[test]
fn readers_give_what_the_whole_log_gives() {
    let temp = tempfile::tempdir().unwrap();
    let log = log_in(temp.path(), 2_048);
    for number in 0..40 {
        let action = if number % 7 == 0 { "seven" } else { "test" };
        log.append(&event(action, Some(number)), &mut |_| {})
            .unwrap();
    }
    assert!(sealed(&log).len() > 3);
    let all: Vec<_> = history(&log, &mut |_| {})
        .unwrap()
        .iter()
        .map(|row| stored_record(row).unwrap())
        .collect();
    let same = || {
        for number in 0..=41 {
            let after = log.read_since(number as u64, &mut |_| {}).unwrap();
            assert_eq!(after, all[number.min(40)..], "since {number}");
            let tail = log.read_tail(number, &mut |_| {}).unwrap();
            assert_eq!(tail, all[40 - number.min(40)..], "tail {number}");
        }
        let sevens = log.read_actions(&["seven", "none"], &mut |_| {}).unwrap();
        let expected: Vec<_> = all
            .iter()
            .filter(|r| r.action == "seven")
            .cloned()
            .collect();
        assert_eq!(sevens, expected);
    };
    same();
    audit_history::reset_history_reads();
    assert_eq!(log.read_tail(1, &mut |_| {}).unwrap(), all[39..]);
    assert_eq!(audit_history::history_reads(), usize::from(!cfg!(unix)));
    let path = temp.path().join(INDEX_FILE);
    #[cfg(unix)]
    {
        super::connect(&path, true)
            .unwrap()
            .pragma_update(None, "user_version", 2)
            .unwrap();
        audit_history::reset_history_reads();
        assert_eq!(log.read_tail(1, &mut |_| {}).unwrap(), all[39..]);
        assert_eq!(audit_history::history_reads(), 1);
        assert_eq!(append(&log, 1).unwrap().seq, 2);
        let version: i64 = super::connect(&path, true)
            .unwrap()
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, super::FORMAT);
        std::fs::remove_file(&path).unwrap();
    }
    same();
    assert!(!path.exists(), "a reader wrote");
}

#[test]
fn an_edit_anywhere_is_refused_by_the_next_append() {
    for file in 0..3 {
        let temp = tempfile::tempdir().unwrap();
        let log = log_in(temp.path(), 2_048);
        for key in 0..20 {
            append(&log, key).unwrap();
        }
        let sealed = sealed(&log);
        let proved = proved_by(|| assert_eq!(append(&log, 19).unwrap().seq, 20));
        assert_eq!(proved, if cfg!(unix) { 0 } else { sealed.len() + 1 });
        let target = match file {
            0 => sealed[0].clone(),
            1 => sealed[1].clone(),
            _ => temp.path().join("audit.log"),
        };
        let time = std::fs::metadata(&target).unwrap().modified().unwrap();
        // File times move with the kernel's tick (up to 10 ms). An edit in the
        // very tick of the last append could not be told apart by its times.
        std::thread::sleep(std::time::Duration::from_millis(30));
        edit_first_record(&target);
        // Giving the old time back does not hide it.
        std::fs::File::options()
            .write(true)
            .open(&target)
            .unwrap()
            .set_modified(time)
            .unwrap();
        for _ in 0..2 {
            let refused = append(&log, 99).unwrap_err();
            assert_eq!(reason(&refused), "audit_link_mismatch", "file {file}");
        }
        assert!(log.read_tail(1, &mut |_| {}).is_err());
        assert!(!verified(&log));
    }
}

#[test]
fn a_missing_or_exchanged_segment_is_refused_by_the_next_append() {
    let temp = tempfile::tempdir().unwrap();
    let log = log_in(temp.path(), 2_048);
    for key in 0..20 {
        append(&log, key).unwrap();
    }
    let sealed = sealed(&log);
    let first = std::fs::read(&sealed[0]).unwrap();
    std::fs::copy(&sealed[1], &sealed[0]).unwrap();
    assert!(append(&log, 99).is_err());
    std::fs::remove_file(&sealed[0]).unwrap();
    assert!(append(&log, 99).is_err());
    // The right bytes in a new file are the log again.
    std::fs::write(&sealed[0], first).unwrap();
    assert_eq!(append(&log, 99).unwrap().seq, 21);
}

#[test]
#[cfg(unix)]
fn a_crash_between_log_and_index_costs_the_open_file_and_no_event() {
    let temp = tempfile::tempdir().unwrap();
    let log = log_in(temp.path(), 2_048);
    for key in 0..20 {
        append(&log, key).unwrap();
    }
    let kept = keep_index(temp.path());
    let last = append(&log, 20).unwrap();
    let sealed_since = sealed(&log).len();
    put_back(kept);
    let proved = proved_by(|| assert_eq!(append(&log, 20).unwrap(), last));
    assert_eq!(proved, 1);

    // The same crash after a file was sealed: that one and the new one.
    let kept = keep_index(temp.path());
    let mut key = 21;
    while sealed(&log).len() == sealed_since {
        append(&log, key).unwrap();
        key += 1;
    }
    let last = append(&log, key - 1).unwrap();
    put_back(kept);
    let proved = proved_by(|| assert_eq!(append(&log, key - 1).unwrap(), last));
    assert_eq!(proved, 2);
    assert_eq!(append(&log, key).unwrap().seq, last.seq + 1);
    assert!(verified(&log));
}

#[test]
fn a_program_without_the_index_may_write_in_between() {
    let temp = tempfile::tempdir().unwrap();
    let log = log_in(temp.path(), 2_048);
    for round in 0..30 {
        append(&log, round * 10).unwrap();
        // Enough to seal files in some rounds and none in others.
        for key in 1..=round % 9 {
            append_without_index(&log, round * 10 + key);
        }
        let tail = log.read_tail(1, &mut |_| {}).unwrap();
        for key in 1..=round % 9 {
            append(&log, round * 10 + key).unwrap();
        }
        assert_eq!(
            log.read_tail(1, &mut |_| {}).unwrap(),
            tail,
            "written twice"
        );
    }
    let keys: Vec<_> = history(&log, &mut |_| {})
        .unwrap()
        .iter()
        .map(|row| record_key(row).unwrap().to_string())
        .collect();
    let once: std::collections::BTreeSet<_> = keys.iter().collect();
    assert_eq!(keys.len(), once.len());
    assert!(sealed(&log).len() > 3);
    assert!(verified(&log));
}

#[test]
#[cfg(unix)]
fn a_broken_index_is_made_again_and_an_unwritable_one_is_done_without() {
    let temp = tempfile::tempdir().unwrap();
    let log = log_in(temp.path(), 2_048);
    let index = temp.path().join(INDEX_FILE);
    let mut next = 0;
    let mut goes_on = || {
        // Known keys are still known, a new one is written once.
        for key in 0..next {
            assert_eq!(append(&log, key).unwrap().seq, key + 1);
        }
        assert_eq!(append(&log, next).unwrap().seq, next + 1);
        next += 1;
    };
    for _ in 0..12 {
        goes_on();
    }
    std::fs::remove_file(temp.path().join(format!("{INDEX_FILE}-wal"))).unwrap();
    std::fs::write(&index, b"no database").unwrap();
    goes_on();
    let rows: i64 = super::connect(&index, true)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM events", [], |row| row.get(0))
        .expect("made again");
    assert_eq!(rows, 13);
    std::fs::write(&index, b"").unwrap();
    goes_on();
    let half = std::fs::read(&index).unwrap();
    std::fs::write(&index, &half[..half.len() / 2]).unwrap();
    goes_on();
    // Rows that point at the wrong record, under stamps that fit.
    let db = super::connect(&index, true).unwrap();
    db.execute("UPDATE events SET at=0 WHERE seq>1", [])
        .unwrap();
    drop(db);
    goes_on();
    std::fs::remove_file(&index).unwrap();
    std::fs::create_dir(&index).unwrap();
    goes_on();
    std::fs::remove_dir(&index).unwrap();
    #[cfg(unix)]
    {
        let other = temp.path().join("other");
        std::fs::write(&other, b"theirs").unwrap();
        std::os::unix::fs::symlink(&other, &index).unwrap();
        goes_on();
        assert_eq!(std::fs::read(&other).unwrap(), b"theirs");
        std::fs::remove_file(&index).unwrap();
        goes_on();
        use std::os::unix::fs::PermissionsExt;
        for name in [INDEX_FILE.to_string(), format!("{INDEX_FILE}-wal")] {
            let mode = std::fs::metadata(temp.path().join(name)).unwrap();
            assert_eq!(mode.permissions().mode() & 0o077, 0);
        }
    }
    assert!(verified(&log));
}

#[test]
fn a_record_the_index_could_not_take_in_is_found_again() {
    let temp = tempfile::tempdir().unwrap();
    let log = log_in(temp.path(), 1 << 20);
    append(&log, 0).unwrap();
    {
        let _guard = lock(&log).unwrap();
        let mut index = Index::refreshed(&log, &mut |_| {}).unwrap();
        for (key, change) in [
            (1, "ALTER TABLE events RENAME TO away"),
            (2, "ALTER TABLE away RENAME TO events"),
        ] {
            index.db.execute_batch(change).unwrap();
            let faults = Faults {
                before_write: false,
                after_write: false,
            };
            write_record(
                &log,
                &event("test", Some(key)),
                &mut index,
                wall_now(),
                faults,
            )
            .unwrap();
        }
    }
    for key in [1, 0, 2, 3] {
        assert_eq!(append(&log, key).unwrap().seq, key + 1);
    }
    assert!(verified(&log));
}

#[test]
#[cfg(unix)]
fn pruned_records_leave_the_index() {
    let temp = tempfile::tempdir().unwrap();
    let log = log_in(temp.path(), 2_048);
    for key in 0..20 {
        append(&log, key).unwrap();
    }
    let removed =
        audit_segments::prune_sealed_segments(&log, Duration::MAX, 2_048, SystemTime::now(), false)
            .unwrap()
            .removed
            .len();
    assert!(removed > 1);
    let left = history(&log, &mut |_| {}).unwrap().len();
    assert_eq!(
        log.read_actions(&["test"], &mut |_| {}).unwrap().len(),
        left
    );
    assert_eq!(
        proved_by(|| assert_eq!(append(&log, 20).unwrap().seq, 21)),
        0
    );
    let db = super::connect(&temp.path().join(INDEX_FILE), true).unwrap();
    let rows: i64 = db
        .query_row("SELECT COUNT(*) FROM events", [], |row| row.get(0))
        .unwrap();
    assert_eq!(rows as usize, left + 1);
}

/// The known limit: an edit that leaves size and times as they were (made in the same clock tick
/// as our own write). Full verification and the maintenance pass find it.
#[test]
#[cfg(unix)]
fn an_edit_under_a_fitting_stamp_is_found_by_the_full_proofs() {
    let temp = tempfile::tempdir().unwrap();
    let log = log_in(temp.path(), 1 << 20);
    for key in 0..20 {
        append(&log, key).unwrap();
    }
    let active = temp.path().join("audit.log");
    edit_first_record(&active);
    let (_, stamp) = super::stamp(&active).unwrap().unwrap();
    let db = super::connect(&temp.path().join(INDEX_FILE), true).unwrap();
    db.execute("UPDATE files SET stamp=?1", [stamp]).unwrap();
    drop(db);
    append(&log, 20).unwrap();
    assert!(!verified(&log));
    let pass = audit_segments::prune_sealed_segments(
        &log,
        Duration::MAX,
        u64::MAX,
        SystemTime::now(),
        false,
    );
    assert_eq!(reason(&pass.unwrap_err()), "audit_link_mismatch");
}

#[test]
fn ten_writers_at_once_lose_nothing_and_write_nothing_twice() {
    let temp = tempfile::tempdir().unwrap();
    std::thread::scope(|scope| {
        for writer in 0..10_u64 {
            let dir = temp.path();
            scope.spawn(move || {
                let mut log = log_in(dir, 4_096);
                log._options.lock_timeout = Duration::from_secs(60);
                for turn in 0..20 {
                    // Each key comes from two writers.
                    append(&log, writer / 2 * 100 + turn).unwrap();
                }
            });
        }
    });
    let log = log_in(temp.path(), 4_096);
    assert_eq!(log.read_tail(1, &mut |_| {}).unwrap()[0].seq, 100);
    assert!(verified(&log));
}

#[test]
fn growth_audit_checkpoint_distinguishes_absent_from_damaged_index() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    assert!(!checkpoint_audit_index(dir).unwrap().checkpointed);
    let path = dir.join(INDEX_FILE);
    let broken = b"unreadable audit index";
    std::fs::write(&path, broken).unwrap();
    assert!(checkpoint_audit_index(dir).is_err());
    assert_eq!(std::fs::read(path).unwrap(), broken);
}
