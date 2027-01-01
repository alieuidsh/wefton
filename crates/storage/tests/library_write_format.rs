use std::{
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

use rusqlite::Connection;
use wefton_foundation::core_error::is_schema_write_refusal;
use wefton_storage::st_store::{LibraryDb, open_library_db_write};

const TIMEOUT: Duration = Duration::from_secs(3);

fn writer(dir: &Path, create: bool) -> LibraryDb {
    open_library_db_write(dir, TIMEOUT, create)
        .unwrap()
        .unwrap()
}

#[test]
fn already_admitted_writer_must_not_write_after_minimum_changes() {
    let folder = tempfile::tempdir().unwrap();
    let initial = writer(folder.path(), true);
    initial
        .execute_batch("CREATE TABLE review_rows(value TEXT)")
        .unwrap();
    drop(initial);
    let old = writer(folder.path(), false);
    let newer = writer(folder.path(), false);
    let upgrade = newer.transaction().unwrap();
    upgrade
        .execute_batch(
            "ALTER TABLE review_rows ADD COLUMN new_field TEXT;
         UPDATE store_meta SET value='2' WHERE key='format_write_min';
         UPDATE store_meta SET value='9.9' WHERE key='last_written_by';",
        )
        .unwrap();
    upgrade.commit().unwrap();
    let error = old
        .execute("INSERT INTO review_rows(value) VALUES ('old writer')", [])
        .unwrap_err();
    assert!(is_schema_write_refusal(&error), "{error:?}");
    assert!(error.message.contains("wefton 9.9"));
    assert_eq!(
        old.query_row("SELECT count(*) FROM review_rows", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    // The refusal released the write lock on the still-open old connection.
    let raw = Connection::open(folder.path().join("library.db")).unwrap();
    raw.execute_batch("BEGIN IMMEDIATE; ROLLBACK").unwrap();
}

#[test]
fn library_schema_commit_publishes_format_and_schema_together() {
    let folder = tempfile::tempdir().unwrap();
    let db = writer(folder.path(), true);
    db.execute_batch("CREATE TABLE rows(id INTEGER PRIMARY KEY)")
        .unwrap();
    let fixture = Connection::open(folder.path().join("library.db")).unwrap();
    fixture
        .execute(
            "UPDATE store_meta SET value='0' WHERE key='format_write_min'",
            [],
        )
        .unwrap();
    let minimum = || {
        db.query_row(
            "SELECT value FROM store_meta WHERE key='format_write_min'",
            [],
            |row| row.get::<_, String>(0),
        )
        .unwrap()
    };
    let alter = "ALTER TABLE rows ADD COLUMN new_value TEXT";
    let tx = db.transaction().unwrap();
    tx.execute_batch(alter).unwrap();
    drop(tx);
    assert_eq!(minimum(), "0");
    let tx = db.transaction().unwrap();
    tx.execute_batch(alter).unwrap();
    tx.commit_schema().unwrap();
    assert_ne!(minimum(), "0");
    db.prepare("SELECT new_value FROM rows").unwrap();
}

#[test]
fn library_sql_cannot_bypass_the_transaction_gate() {
    let folder = tempfile::tempdir().unwrap();
    let db = writer(folder.path(), true);
    db.execute_batch("CREATE TABLE rows(id INTEGER UNIQUE)")
        .unwrap();
    assert!(
        db.prepare("INSERT INTO rows VALUES(1) RETURNING id")
            .is_err()
    );
    assert!(
        db.execute_batch("INSERT INTO rows VALUES(1); COMMIT; INSERT INTO rows VALUES(2)")
            .is_err()
    );
    let tx = db.transaction().unwrap();
    tx.execute("INSERT INTO rows VALUES(1)", []).unwrap();
    assert!(
        tx.execute("INSERT OR ROLLBACK INTO rows VALUES(1)", [])
            .is_err()
    );
    assert!(tx.execute("INSERT INTO rows VALUES(2)", []).is_err());
    drop(tx);
    assert_eq!(
        db.query_row("SELECT count(*) FROM rows", [], |row| row.get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn library_writer_open_in_another_process_refuses_after_upgrade() {
    let folder = tempfile::tempdir().unwrap();
    let db = writer(folder.path(), true);
    db.execute_batch("CREATE TABLE rows(id INTEGER PRIMARY KEY)")
        .unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "library_writer_process"])
        .env("WEFTON_R3_LIBRARY_WRITER_DIR", folder.path())
        .spawn()
        .unwrap();
    let upgrade_result = (|| {
        let deadline = Instant::now() + Duration::from_secs(60);
        while db.query_row("SELECT count(*) FROM rows", [], |row| row.get::<_, i64>(0))? == 0 {
            if Instant::now() >= deadline {
                return Err("writer did not commit its first row".into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let tx = db.transaction().map_err(|error| error.message)?;
        // The simulated next release publishes its schema and write boundary
        // together. The trigger records any old write that slips past the lock.
        tx.execute_batch(
            "CREATE TABLE writes_after_upgrade(id INTEGER);
             CREATE TRIGGER detect_after_upgrade AFTER INSERT ON rows
             BEGIN INSERT INTO writes_after_upgrade VALUES(new.id); END;
             UPDATE store_meta SET value='2' WHERE key='format_write_min';
             UPDATE store_meta SET value='9.9' WHERE key='last_written_by';",
        )?;
        tx.commit()?;
        Ok::<(), Box<dyn std::error::Error>>(())
    })();
    // The child has its own deadline and always exits. Reap it even if setup
    // or the upgrade failed, so the fixture never leaves a process behind.
    let status = child.wait().unwrap();
    upgrade_result.unwrap();
    assert!(status.success(), "{status}");
    assert_eq!(
        db.query_row("SELECT count(*) FROM writes_after_upgrade", [], |row| row
            .get::<_, i64>(
            0
        ))
        .unwrap(),
        0
    );
}

#[test]
fn library_writer_process() {
    let Some(dir) = std::env::var_os("WEFTON_R3_LIBRARY_WRITER_DIR") else {
        eprintln!("SKIP: only runs as a child of its parent test");
        return;
    };
    let db = writer(Path::new(&dir), false);
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut before = 0;
    let mut refused = 0;
    while Instant::now() < deadline && refused < 3 {
        match db.execute("INSERT INTO rows DEFAULT VALUES", []) {
            Ok(_) => {
                assert_eq!(refused, 0, "the old writer resumed after refusal");
                before += 1;
            }
            Err(error) if is_schema_write_refusal(&error) => refused += 1,
            Err(error) => panic!("unexpected writer failure: {error:?}"),
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(before > 0, "the child never wrote before the upgrade");
    assert_eq!(
        refused, 3,
        "the old connection kept writing after the upgrade"
    );
}
