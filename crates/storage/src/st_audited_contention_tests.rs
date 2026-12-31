use super::tests::{insert, obligation};
use super::*;
use crate::st_audit_log::{AuditLogOptions, open_audit_log};
use crate::st_store::{FileStoreOptions, open_file_store};
use std::sync::mpsc;
use wefton_foundation::core_error::{JsonNumber, JsonValue};
use wefton_state_ports::audit::AuditPort;
use wefton_state_ports::store::{InsertRecord, StorePort};

fn project(root: &std::path::Path, name: &str, timeout: Duration) -> FileStore {
    std::fs::create_dir_all(root.join("locks")).unwrap();
    let mut store = open_file_store(FileStoreOptions {
        dir: root.join("projects").join(name),
        lock_timeout: timeout,
        max_cache_bytes: 0,
    });
    store.audit = Some(open_audit_log(AuditLogOptions {
        file: root.join("audit.log"),
        lock_timeout: Duration::from_secs(1),
        max_segment_bytes: 5_242_880,
    }));
    sqlite_engine::open(&store._options.dir, timeout, true).unwrap();
    store
}

#[test]
fn busy_writer_yields_to_other_project_read_and_commit() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let first = project(&root, "a", Duration::from_secs(10));
    let second = project(&root, "b", Duration::from_secs(2));
    let writer = sqlite_engine::open(&first._options.dir, Duration::ZERO, false)
        .unwrap()
        .unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    std::thread::scope(|scope| {
        let stalled = scope.spawn(|| {
            first.commit_audited_at_head(&[insert("a")], &[obligation("audit.obligation/61")])
        });
        let start = Instant::now();
        while !root.join("audit.log.lock").exists() {
            assert!(start.elapsed() < Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(2));
        }
        let start = Instant::now();
        let audit = second.audit.as_ref().unwrap();
        assert!(audit.read_tail(1, &mut |_| {}).unwrap().is_empty());
        let read = start.elapsed();
        second
            .commit_audited(&[insert("b")], &[obligation("audit.obligation/62")])
            .unwrap();
        eprintln!(
            "unrelated read={read:?}, commit={:?}",
            start.elapsed() - read
        );
        assert!(!stalled.is_finished());
        writer.execute_batch("ROLLBACK").unwrap();
        stalled.join().unwrap().unwrap();
        assert_eq!(audit.read_tail(2, &mut |_| {}).unwrap().len(), 2);
    });
}

#[test]
fn busy_writer_deadline_names_database() {
    let temp = tempfile::tempdir().unwrap();
    let store = project(
        &temp.path().canonicalize().unwrap(),
        "a",
        Duration::from_millis(180),
    );
    let writer = sqlite_engine::open(&store._options.dir, Duration::ZERO, false)
        .unwrap()
        .unwrap();
    writer.execute_batch("BEGIN IMMEDIATE").unwrap();
    let start = Instant::now();
    let err = store
        .commit_audited(&[insert("a")], &[obligation("audit.obligation/61")])
        .unwrap_err();
    assert!(timed_out(&err), "{err:?}");
    assert_eq!(
        err.details["path"],
        JsonValue::String("projects/a/wefton.db".into())
    );
    assert!(
        start.elapsed() >= Duration::from_millis(170) && start.elapsed() < Duration::from_secs(60)
    );
}

#[test]
fn audited_writer_fairness_under_plain_stream() {
    let temp = tempfile::tempdir().unwrap();
    let store = project(
        &temp.path().canonicalize().unwrap(),
        "a",
        Duration::from_secs(10),
    );
    let (ready, started) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        let (stop, stopped) = mpsc::channel::<()>();
        let plain_store = &store;
        let plain = scope.spawn(move || {
            let mut n = 0;
            while n < 1500 && matches!(stopped.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                plain_store
                    .insert(
                        "tasks",
                        &InsertRecord {
                            id: format!("plain-{n}"),
                            fields: BTreeMap::new(),
                        },
                    )
                    .unwrap();
                n += 1;
                if n == 1 {
                    ready.send(()).unwrap();
                }
            }
            n
        });
        started.recv_timeout(Duration::from_secs(60)).unwrap();
        let mut times = Vec::new();
        for i in 0..20 {
            let start = Instant::now();
            let result = store.commit_audited_at_head(
                &[insert(&format!("audited-{i}"))],
                &[obligation(&format!("audit.obligation/{i:02x}"))],
            );
            result.unwrap();
            times.push(start.elapsed());
        }
        drop(stop);
        let writes = plain.join().unwrap();
        times.sort();
        eprintln!(
            "fairness plain={writes}, audited={}, median={:?}, p95={:?}, max={:?}",
            times.len(),
            times[9],
            times[18],
            times[19]
        );
        assert!(writes > 1);
    });
}

#[test]
fn probe_3_order_guard_edge_cases() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let take = |name: &str| {
        crate::st_store::acquire_file_lock(
            &root.join(name),
            &wefton_state_ports::store::LockOptions {
                timeout: Duration::ZERO,
                ..wefton_state_ports::store::default_lock_options()
            },
        )
    };
    let names = [
        "lifecycle-claim-x.lock",
        "effect-authorization.lock",
        "project-a.lock",
        "audit-obligations.lock",
        "audit.log.lock",
    ];
    for (i, name) in names.iter().enumerate() {
        let held = take(name).unwrap();
        assert_eq!(
            take(name).err().unwrap().details["reason"],
            JsonValue::String("lock_reentrant".into())
        );
        for earlier in &names[..i] {
            assert_eq!(
                take(earlier).err().map(|e| e.details["reason"].clone()),
                Some(JsonValue::String("lock_order_violation".into())),
                "{name} -> {earlier}"
            );
        }
        if i == 2 {
            assert!(
                wefton_state_ports::store::authority_reentry::ensure_authority_order().is_err()
            );
            assert!(take("project-b.lock").is_err());
        }
        drop(held);
    }
}

#[test]
fn a_write_waits_for_a_predecessor_that_is_still_committing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let store = project(&root, "a", Duration::from_secs(10));
    store
        .commit_audited(&[insert("t1")], &[obligation("audit.obligation/61")])
        .unwrap();
    let dir = store._options.dir.clone();
    // Another writer's batch on t1, between its two transactions.
    let mark = |sql: &str| {
        let db = sqlite_engine::open(&dir, Duration::from_secs(10), false)
            .unwrap()
            .unwrap();
        db.execute_batch(sql).unwrap();
    };
    let pending = "INSERT INTO pending_sources(collection,record_id,batch_key,obligation_key)
                   VALUES('tasks','t1','other','audit.obligation/62')";
    let finish = || {
        std::thread::sleep(Duration::from_millis(300));
        mark("DELETE FROM pending_sources WHERE batch_key='other'");
    };
    mark(pending);
    std::thread::scope(|scope| {
        scope.spawn(finish);
        store
            .update("tasks", "t1", Some(1), &mut |_| Ok(None))
            .unwrap();
    });
    mark(pending);
    std::thread::scope(|scope| {
        scope.spawn(finish);
        let change = AuditedChange::Delete {
            collection: "tasks".into(),
            id: "t1".into(),
            version: 2,
        };
        store
            .commit_audited(&[change], &[obligation("audit.obligation/63")])
            .unwrap();
    });
}

#[test]
fn a_write_beside_a_check_only_batch_is_not_blocked() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let store = project(&root, "a", Duration::ZERO);
    store
        .insert(
            "tasks",
            &InsertRecord {
                id: "t1".into(),
                fields: std::collections::BTreeMap::from([(
                    "note".to_string(),
                    wefton_foundation::core_error::JsonValue::String("t1".into()),
                )]),
            },
        )
        .unwrap();
    let dir = store._options.dir.clone();
    let mark = |sql: &str| {
        let db = sqlite_engine::open(&dir, Duration::from_secs(10), false)
            .unwrap()
            .unwrap();
        db.execute_batch(sql).unwrap();
    };
    // A check-only batch files its obligation with no sources and no rows
    // mid-flight: a beside write has nothing to wait for.
    mark(
        "INSERT INTO records(collection,id,version,body,protected_pending) VALUES(\
         'audit-obligations','audit.obligation/62',1,'{\"sources\":[]}',1)",
    );
    store
        .update("tasks", "t1", Some(1), &mut |_| Ok(None))
        .unwrap();
    mark("DELETE FROM records WHERE collection='audit-obligations'");
    // A batch with sources mid-flight still blocks: the writer sees the
    // pending predecessor instead of failing on it.
    mark(
        "INSERT INTO records(collection,id,version,body,protected_pending) VALUES(\
         'audit-obligations','audit.obligation/63',1,\
         '{\"sources\":[{\"collection\":\"tasks\",\"id\":\"t1\"}]}',1);\
         INSERT INTO pending_sources(collection,record_id,batch_key,obligation_key) VALUES(\
         'tasks','t1','other','audit.obligation/63')",
    );
    let pending = store
        .update("tasks", "t1", Some(2), &mut |_| Ok(None))
        .unwrap_err();
    assert_eq!(
        pending.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "audit_predecessor_pending".into()
        ))
    );
    mark("DELETE FROM records WHERE collection='audit-obligations'");
    mark("DELETE FROM pending_sources WHERE batch_key='other'");
    // Anything else unexplained is still refused.
    mark("UPDATE records SET protected_pending=1 WHERE collection='tasks' AND id='t1'");
    let unknown = store
        .update("tasks", "t1", Some(2), &mut |_| Ok(None))
        .unwrap_err();
    assert_eq!(
        unknown.details.get("reason"),
        Some(&wefton_foundation::core_error::JsonValue::String(
            "audit_pending_sources_unavailable".into()
        ))
    );
}

#[test]
fn a_batch_waits_for_a_predecessor_that_is_still_committing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let store = project(&root, "a", Duration::from_secs(10));
    store
        .commit_audited(&[insert("t1")], &[obligation("audit.obligation/61")])
        .unwrap();
    let dir = store._options.dir.clone();
    let mark = |sql: &str| {
        let db = sqlite_engine::open(&dir, Duration::from_secs(10), false)
            .unwrap()
            .unwrap();
        db.execute_batch(sql).unwrap();
    };
    let pending = "INSERT INTO pending_sources VALUES('tasks','t1','other','audit.obligation/62')";
    let finish = || {
        std::thread::sleep(Duration::from_millis(300));
        mark("DELETE FROM pending_sources WHERE batch_key='other'");
    };
    mark(pending);
    std::thread::scope(|scope| {
        scope.spawn(finish);
        let record = store.get("tasks", "t1").unwrap().unwrap();
        let change = AuditedChange::Replace {
            collection: "tasks".into(),
            record,
        };
        store.commit_batch(&[change]).unwrap();
    });
}

#[test]
fn probe_4_deadline_and_leaks() {
    // The open has one time budget for all its stages. The first blocker
    // uses up most of it and the second never lets go, so the open must
    // give up. A stage that started a budget of its own could not end
    // before "release of the first blocker + one budget"; that bound comes
    // from this run, not from how fast the computer is.
    let budget = Duration::from_millis(2000);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let db = rusqlite::Connection::open(root.join("wefton.db")).unwrap();
    db.execute_batch("CREATE TABLE old(id); BEGIN EXCLUSIVE")
        .unwrap();
    let start = Instant::now();
    let (released, taken) = std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            let err = sqlite_engine::open(&root, budget, true).unwrap_err();
            assert!(timed_out(&err), "{err:?}");
            start.elapsed()
        });
        std::thread::sleep(budget * 4 / 5);
        db.execute_batch("COMMIT; BEGIN; SELECT * FROM old")
            .unwrap();
        let released = start.elapsed();
        let taken = worker.join().unwrap();
        db.execute_batch("ROLLBACK").unwrap();
        (released, taken)
    });
    eprintln!("staged open {taken:?}, first blocker gone at {released:?}");
    assert!(taken >= budget, "gave up early: {taken:?}");
    assert!(
        taken < released + budget,
        "a later stage had its own budget: {taken:?}"
    );
    // The open that gave up left no connection and no lock behind.
    db.execute_batch("BEGIN EXCLUSIVE; COMMIT").unwrap();
}

#[test]
fn probe_4_plain_writers() {
    use std::sync::atomic::{AtomicBool, Ordering};
    for (writers, hold, gap) in [(1, 10, 100), (2, 3, 200)] {
        let temp = tempfile::tempdir().unwrap();
        let store = project(
            &temp.path().canonicalize().unwrap(),
            "a",
            Duration::from_secs(60),
        );
        let stop = AtomicBool::new(false);
        let (ready, started) = mpsc::channel();
        std::thread::scope(|scope| {
            struct StopOnDrop<'a>(&'a AtomicBool);
            impl Drop for StopOnDrop<'_> {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::Relaxed);
                }
            }
            let _stop_on_drop = StopOnDrop(&stop);
            for _ in 0..writers {
                let (store, stop, ready) = (&store, &stop, ready.clone());
                scope.spawn(move || {
                    let db =
                        rusqlite::Connection::open(store._options.dir.join("wefton.db")).unwrap();
                    db.busy_timeout(Duration::from_secs(60)).unwrap();
                    let mut first = true;
                    while !stop.load(Ordering::Relaxed) {
                        db.execute_batch("BEGIN IMMEDIATE").unwrap();
                        if first {
                            ready.send(()).unwrap();
                            first = false;
                        }
                        std::thread::sleep(Duration::from_millis(hold));
                        db.execute_batch("ROLLBACK").unwrap();
                        std::thread::sleep(Duration::from_micros(gap));
                    }
                });
            }
            for _ in 0..writers {
                started.recv_timeout(Duration::from_secs(60)).unwrap();
            }
            let mut times = vec![];
            let mut wins = 0;
            for i in 0..20 {
                let now = Instant::now();
                let r = store.commit_audited_at_head(
                    &[insert(&format!("a{i}"))],
                    &[obligation(&format!("audit.obligation/{i:02x}"))],
                );
                if r.is_ok() {
                    wins += 1;
                }
                times.push(now.elapsed());
            }
            stop.store(true, Ordering::Relaxed);
            times.sort();
            eprintln!("writers={writers}, wins={wins}, times={times:?}");
            assert!(wins >= 19, "commits must make progress under contention");
        });
    }
}

#[test]
fn probe_4_at_head_guarantee_under_drop_and_retry() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let store = project(&root, "a", Duration::from_secs(4));
    let db = rusqlite::Connection::open(store._options.dir.join("wefton.db")).unwrap();
    let log = store.audit.as_ref().unwrap();
    for i in 0..5 {
        let pending = obligation(&format!("audit.obligation/{i:02x}"));
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        std::thread::scope(|s| {
            let worker = s.spawn(|| {
                crate::st_audit_log::arm_audit_sync_fault_on_write(1);
                store.commit_audited_at_head(
                    &[insert(&format!("pending-{i}"))],
                    std::slice::from_ref(&pending),
                )
            });
            std::thread::sleep(Duration::from_millis(10));
            log.append(
                &obligation(&format!("audit.obligation/ff{i:02x}")).event,
                &mut |_| {},
            )
            .unwrap();
            assert!(!worker.is_finished());
            db.execute_batch("ROLLBACK").unwrap();
            assert_eq!(
                worker.join().unwrap().unwrap_err().details["reason"],
                JsonValue::String("audit_pending".into())
            );
        });
        let row = store
            .get("audit-obligations", &pending.key)
            .unwrap()
            .unwrap();
        let seq = log.read_tail(1, &mut |_| {}).unwrap()[0].seq;
        assert_eq!(
            row.fields["after_seq"],
            JsonValue::Number(JsonNumber::Unsigned(seq - 1))
        );
    }
}

#[test]
fn writer_rejects_all_raw_ranks_even_at_zero_timeout() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut db = rusqlite::Connection::open_in_memory().unwrap();
    let _tx =
        sqlite_engine::immediate(&mut db, sqlite_engine::Budget::new(Duration::ZERO)).unwrap();
    let mut other = rusqlite::Connection::open_in_memory().unwrap();
    assert_eq!(
        sqlite_engine::immediate(&mut other, sqlite_engine::Budget::new(Duration::ZERO))
            .err()
            .unwrap()
            .details["reason"],
        JsonValue::String("lock_order_violation".into())
    );
    for name in [
        "lifecycle-trees-x.lock",
        "effect-authorization.lock",
        "project-x.lock",
        "audit-obligations.lock",
        "audit.log.lock",
    ] {
        let e = crate::st_store::acquire_file_lock(
            &root.join(name),
            &wefton_state_ports::store::LockOptions {
                timeout: Duration::ZERO,
                ..wefton_state_ports::store::default_lock_options()
            },
        )
        .unwrap_err();
        assert_eq!(
            e.details["reason"],
            JsonValue::String("lock_order_violation".into())
        );
    }
}

#[test]
fn admission_notice_can_lock_project_only_after_global_release() {
    use wefton_state_ports::store::project_lock::ProjectLock;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let global = open_file_store(FileStoreOptions {
        dir: root.clone(),
        lock_timeout: Duration::ZERO,
        max_cache_bytes: 0,
    });
    let local = project(&root, "x", Duration::from_secs(1));
    std::fs::create_dir_all(local._options.dir.join("locks")).unwrap();
    let lock = ProjectLock::acquire(&global, "x").unwrap();
    for id in ["x", "x.lease"] {
        let err = ProjectLock::acquire(&local, id).unwrap_err();
        assert_eq!(
            err.details["reason"],
            JsonValue::String("lock_order_violation".into())
        );
    }
    let sent = std::rc::Rc::new(std::cell::Cell::new(false));
    let done = sent.clone();
    lock.on_release(move || {
        let _local = ProjectLock::acquire(&local, "x").unwrap();
        done.set(true);
    });
    assert!(!sent.get());
    lock.release().unwrap();
    assert!(sent.get());
}

#[test]
fn probe_4_two_projects_audited_concurrent() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let a = project(&root, "a", Duration::from_secs(5));
    let b = project(&root, "b", Duration::from_secs(5));
    let ready = std::sync::Barrier::new(2);
    let start = Instant::now();
    let write = |store: &FileStore, base: usize| {
        ready.wait();
        for n in base..base + 20 {
            store
                .commit_audited_at_head(
                    &[insert(&format!("item-{n}"))],
                    &[obligation(&format!("audit.obligation/{n:02x}"))],
                )
                .unwrap();
        }
    };
    std::thread::scope(|scope| {
        scope.spawn(|| write(&a, 0));
        write(&b, 20);
    });
    eprintln!("two projects, 40 commits {:?}", start.elapsed());
    let audit = a.audit.as_ref().unwrap();
    assert_eq!(audit.read_tail(40, &mut |_| {}).unwrap().len(), 40);
}

/// A command whose rows moved at both optimistic runs publishes its audited
/// change on the writer it holds, without waiting for itself.
#[test]
fn a_command_that_holds_the_writer_publishes_an_audited_change() {
    use wefton_state_ports::store::project_command;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let store = project(&root, "project", Duration::from_secs(5));
    std::fs::create_dir_all(store._options.dir.join("locks")).unwrap();
    store.commit_batch(&[insert("seat")]).unwrap();
    let mut runs = 0;
    let start = Instant::now();
    project_command(&store, "project", false, || {
        runs += 1;
        assert!(store.get("tasks", "seat")?.is_some());
        if runs < 3 {
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    project(&root, "project", Duration::from_secs(5))
                        .update("tasks", "seat", None, &mut |_| Ok(None))
                        .unwrap();
                });
            });
        }
        store.commit_audited_at_head(&[insert("made")], &[obligation("audit.obligation/63")])?;
        Ok(())
    })
    .unwrap();
    assert_eq!(runs, 3);
    assert!(
        start.elapsed() < Duration::from_secs(60),
        "it waited for itself"
    );
    assert!(store.get("tasks", "made").unwrap().is_some());
    let audit = store.audit.as_ref().unwrap();
    assert_eq!(audit.read_tail(8, &mut |_| {}).unwrap().len(), 1);
}

/// A backup taken while audited commits land stays one moment: no audited commit
/// lands between the database copies and the audit files, so the restored audit tail
/// is exactly the manifest's cut, and nobody deadlocks.
#[test]
fn backup_during_audited_writes_restores_its_cut() {
    use crate::st_backup::{self, DataDirClassification, RestoreEntry, RestoreRequest};
    struct Classification;
    impl DataDirClassification for Classification {
        fn restore_entries(&self) -> Vec<RestoreEntry> {
            Vec::new()
        }
        fn is_transient_name(&self, _: &str) -> bool {
            false
        }
        fn backup_name_allowed(&self, name: &str) -> bool {
            name == "wefton.db"
        }
        fn unclassified_names(&self, _: &[String]) -> Vec<String> {
            Vec::new()
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let store = project(
        &root,
        "proj_0123456789abcdef0123456789abcdef",
        Duration::from_secs(10),
    );
    // The root database must exist and know the project: the backup snapshots both.
    let root_store = open_file_store(FileStoreOptions {
        dir: root.clone(),
        lock_timeout: Duration::from_secs(10),
        max_cache_bytes: 0,
    });
    root_store
        .insert(
            "projects",
            &InsertRecord {
                id: "proj_0123456789abcdef0123456789abcdef".into(),
                fields: Default::default(),
            },
        )
        .unwrap();
    drop(root_store);
    let fs = wefton_host_state::fs_boundary::host_filesystem_adapter(temp.path()).unwrap();
    let key = st_backup::backup_key(&[5; 32]).unwrap();
    let backup = temp.path().join("backup");
    std::fs::create_dir(&backup).unwrap();
    std::thread::scope(|scope| {
        let writing = scope.spawn(|| {
            for round in 0..40u32 {
                store
                    .commit_audited(
                        &[insert(&format!("w{round}"))],
                        &[obligation(&format!("audit.obligation/65{round:04}"))],
                    )
                    .unwrap();
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        std::thread::sleep(Duration::from_millis(30));
        let manifest = st_backup::create_backup_with_space_check(
            &fs,
            &Classification,
            &root,
            &backup,
            &key,
            &mut |_, _| Ok(()),
        )
        .unwrap();
        writing.join().unwrap();
        assert!(
            manifest
                .files
                .iter()
                .any(|file| file.name == "project-proj_0123456789abcdef0123456789abcdef.sqlite"),
            "the project database is part of the moment: {:?}",
            manifest
                .files
                .iter()
                .map(|file| &file.name)
                .collect::<Vec<_>>()
        );
        let cut = manifest.audit_cut.as_ref().expect("backup fills its cut");
        let (seq, hash, verified) = match cut {
            JsonValue::Object(cut) => (
                cut.get("seq").cloned(),
                cut.get("hash").cloned(),
                cut.get("verified").cloned(),
            ),
            _ => (None, None, None),
        };
        assert_eq!(verified, Some(JsonValue::Bool(true)), "{cut:?}");
        // The cut is a verified chain tail, not just bytes: recompute it from the
        // backup's own audit files.
        let log = open_audit_log(AuditLogOptions {
            file: backup.join("audit.log"),
            lock_timeout: Duration::from_secs(10),
            max_segment_bytes: 5_242_880,
        });
        let (found_seq, found_hash, _, found_verified) =
            crate::st_audit_log::tail_cut(&log).unwrap();
        assert!(found_verified);
        assert_eq!(
            seq,
            Some(JsonValue::Number(JsonNumber::Unsigned(found_seq)))
        );
        assert_eq!(hash, Some(JsonValue::String(found_hash)));
    });
    // And the restore's own cut check passes on the way back.
    let target = temp.path().join("restored");
    std::fs::create_dir(&target).unwrap();
    st_backup::restore_backup_with_space_check(
        &fs,
        &RestoreRequest {
            backup_dir: backup,
            data_dir: target,
            force: false,
            accept_unverified: false,
            key,
            secret_key: None,
        },
        &mut |_, _| Ok(()),
    )
    .unwrap();
}
