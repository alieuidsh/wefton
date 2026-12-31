//! A synchronous command can call several services bound to the same project.
//! Give them one SQLite snapshot and one write set. The outermost caller owns
//! the locks. Nothing reaches the records table until all services succeed.
//! Repeated changes to a row produce one CAS against its original version.
//! The snapshot ends before the publish: others commit without the project
//! lock, and a read transaction cannot become a writer behind their commits.
//! The publish takes the write lock first and checks inside it every row the
//! command wrote or read. A row it only read that changed is no failure while
//! the command did nothing outside the store: it is run again on fresh data,
//! and the last run holds the write lock from its first read, so that no row
//! can move under it. Nothing inside a command writes this database on another
//! connection: every write port stages while the command is active.
use super::{FileStore, sqlite_crud, sqlite_engine};
use rusqlite::Connection;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};
use wefton_foundation::core_error::{ErrorCode, WeftonError};
use wefton_state_ports::store::{
    AdvisoryLock, AuditObligation, AuditedChange, DurableCommit, InsertRecord, StorePort,
    StoredRecord, default_lock_options, project_lock::ProjectLock,
};

type Key = (String, String);
/// Each row the command read, at the version it saw; `None` if it was absent.
type Seen = BTreeMap<Key, Option<u64>>;
#[derive(Clone, Default)]
struct Plan {
    writes: BTreeMap<Key, (Option<u64>, Option<StoredRecord>)>,
    fences: Vec<AuditedChange>,
    audits: Vec<AuditObligation>,
}
struct Scope {
    dir: PathBuf,
    locks: Vec<PathBuf>,
    db: Rc<Connection>,
    plan: Plan,
    seen: RefCell<Seen>,
    /// `Some` for a command that runs once: the collections whose rows, read
    /// by id, its decision rests on. `None`: every read counts.
    decides: Option<Vec<String>>,
    cleanup: Vec<Box<dyn FnOnce()>>,
}
/// What the commit of a command takes over from its run.
struct Publish {
    dir: PathBuf,
    seen: Seen,
    /// The connection that has held the write lock since the first read.
    held: Option<Connection>,
}
thread_local! {
    static ACTIVE: RefCell<Option<Scope>> = const { RefCell::new(None) };
    static PUBLISH: RefCell<Option<Publish>> = const { RefCell::new(None) };
    static STALE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
/// Runs of a command whose read rows keep changing; the last one holds the
/// write lock.
const ATTEMPTS: u32 = 3;
struct Reset;
impl Drop for Reset {
    fn drop(&mut self) {
        ACTIVE.with(|c| c.take());
        PUBLISH.with(|c| c.take());
    }
}
fn conflict(message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Conflict,
        message: message.into(),
        details: Default::default(),
    }
}

fn read<T>(store: &FileStore, f: impl FnOnce(&Scope) -> T) -> Option<T> {
    ACTIVE.with_borrow(|slot| slot.as_ref().filter(|s| s.dir == store._options.dir).map(f))
}
pub(super) fn active(store: &FileStore) -> bool {
    read(store, |_| ()).is_some()
}
/// Every connection the command opens, pinned when the store is: the pin
/// is checked once at the opening, so a gone root is an error and is
/// never rebuilt, including for the connection the last attempt holds.
fn open(store: &FileStore, create: bool) -> Result<Option<Connection>, WeftonError> {
    match store.must_exist_pin() {
        Some(pin) => sqlite_engine::open_pinned(
            &store._options.dir,
            store._options.lock_timeout,
            create,
            pin,
        ),
        // Unpinned first use, setup and restore.
        None => sqlite_engine::open(&store._options.dir, store._options.lock_timeout, create),
    }
}
/// Outside a command every read is read-only, so a store a newer wefton may
/// write stays readable here; only the command snapshot opens for writing
/// (and meets the write minimum at its start).
fn open_to_read(store: &FileStore) -> Result<Option<Connection>, WeftonError> {
    match store.must_exist_pin() {
        Some(pin) => {
            sqlite_engine::open_read_pinned(&store._options.dir, store._options.lock_timeout, pin)
        }
        None => sqlite_engine::open_read(&store._options.dir, store._options.lock_timeout),
    }
}
pub(super) fn reader(store: &FileStore) -> Result<Option<Rc<Connection>>, WeftonError> {
    if let Some(db) = read(store, |s| s.db.clone()) {
        return Ok(Some(db));
    }
    #[cfg(target_os = "linux")]
    if let Some(db) = cached_read(store)? {
        return Ok(Some(db));
    }
    open_to_read(store).map(|db| db.map(Rc::new))
}

#[cfg(target_os = "linux")]
struct HeldReader {
    file: std::fs::File,
    db: Rc<Connection>,
    checked_wal: Instant,
}

#[cfg(target_os = "linux")]
thread_local! {
    static HELD_READERS: RefCell<BTreeMap<PathBuf, Option<HeldReader>>> = const { RefCell::new(BTreeMap::new()) };
}

#[cfg(target_os = "linux")]
struct ReadHold(PathBuf);

#[cfg(target_os = "linux")]
impl Drop for ReadHold {
    fn drop(&mut self) {
        HELD_READERS.with_borrow_mut(|readers| readers.remove(&self.0));
    }
}

#[cfg(target_os = "linux")]
pub(super) fn hold_read(store: &FileStore) -> Option<Box<dyn std::any::Any>> {
    use std::collections::btree_map::Entry;
    store.must_exist_pin()?;
    let dir = &store._options.dir;
    HELD_READERS.with_borrow_mut(|readers| match readers.entry(dir.clone()) {
        Entry::Occupied(_) => None,
        Entry::Vacant(slot) => {
            slot.insert(None);
            Some(Box::new(ReadHold(dir.clone())) as _)
        }
    })
}

#[cfg(target_os = "linux")]
fn cached_read(store: &FileStore) -> Result<Option<Rc<Connection>>, WeftonError> {
    use rustix::fs::{Mode, OFlags, open as open_file};
    use std::os::unix::fs::MetadataExt as _;
    let dir = &store._options.dir;
    if !HELD_READERS.with_borrow(|readers| readers.contains_key(dir)) {
        return Ok(None);
    }
    let Some(pin) = store.must_exist_pin() else {
        return Ok(None);
    };
    pin.check()?;
    let path = dir.join("wefton.db");
    let identity =
        |meta: std::fs::Metadata| (meta.dev(), meta.ino(), meta.mode(), meta.uid(), meta.gid());
    let matches = |file: &std::fs::File| {
        file.metadata().is_ok_and(|stat| {
            stat.is_file()
                && stat.nlink() != 0
                && stat.mode() & 0o077 == 0
                && path
                    .symlink_metadata()
                    .is_ok_and(|now| identity(stat) == identity(now))
        })
    };
    if let Some(db) = HELD_READERS.with_borrow_mut(|readers| {
        let reader = readers.get_mut(dir)?;
        let held = reader.as_mut()?;
        // An idle SQLite connection can prevent the last-close checkpoint.
        // Let writers reclaim the journal when it grows between checks.
        let journal_needs_close = if held.checked_wal.elapsed() >= Duration::from_secs(1) {
            held.checked_wal = Instant::now();
            (match dir.join("wefton.db-wal").symlink_metadata() {
                Ok(meta) => !meta.is_file() || meta.len() > 64 * 1024,
                Err(error) => error.kind() != std::io::ErrorKind::NotFound,
            }) || !sqlite_engine::still_readable(&held.db)
        } else {
            false
        };
        if journal_needs_close || !matches(&held.file) {
            *reader = None;
            return None;
        }
        Some(Rc::clone(&held.db))
    }) {
        return Ok(Some(db));
    }
    let Ok(fd) = open_file(
        &path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    ) else {
        return Ok(None);
    };
    let file = std::fs::File::from(fd);
    if !matches(&file) {
        return Ok(None);
    }
    let Some(db) = open_to_read(store)?.map(Rc::new) else {
        return Ok(None);
    };
    pin.check()?;
    if !matches(&file) {
        return Ok(None);
    }
    HELD_READERS.with_borrow_mut(|readers| {
        if let Some(slot) = readers.get_mut(dir) {
            *slot = Some(HeldReader {
                file,
                db: Rc::clone(&db),
                checked_wal: Instant::now(),
            });
        }
    });
    Ok(Some(db))
}
// Owning the connection guarantees rollback on every early return, including
// errors preparing the audit outbox. Only a successful publish calls COMMIT.
pub(super) fn writer(store: &FileStore) -> Result<Connection, WeftonError> {
    if let Some(db) = held_writer(store)? {
        return Ok(db);
    }
    let budget = sqlite_engine::Budget::new(store._options.lock_timeout);
    let db = open(store, true)?.ok_or_else(|| conflict("database unavailable"))?;
    // The publish takes the write lock; a held lock is waited out inside
    // the budget, then reported as busy, never as an I/O failure.
    sqlite_engine::begin_owned_write(&db, budget)?;
    Ok(db)
}
/// The publishing command's own open write transaction, if it has one. The
/// commit must use it: another connection would wait for it until the timeout.
pub(super) fn held_writer(store: &FileStore) -> Result<Option<Connection>, WeftonError> {
    let held = PUBLISH.with_borrow_mut(|publish| {
        publish
            .as_mut()
            .filter(|publish| publish.dir == store._options.dir)
            .and_then(|publish| publish.held.take())
    });
    if let Some(db) = &held {
        db.busy_timeout(sqlite_engine::effective_timeout(
            store._options.lock_timeout,
        ))
        .map_err(sqlite_engine::sqlite_error)?;
    }
    Ok(held)
}

/// Takes the write lock, trying often enough to get in between writers that
/// leave only short gaps. A lock the busy handler never sees (a table lock,
/// a lock the VFS reports as an I/O error) is tried again by the loop.
fn begin_holding(db: &mut Connection, budget: sqlite_engine::Budget) -> Result<(), WeftonError> {
    let start = Instant::now();
    let remaining = budget.remaining();
    db.busy_handler(Some(move |attempt: i32| {
        if start.elapsed() >= remaining {
            return false;
        }
        std::thread::sleep(Duration::from_micros(40 + attempt as u64 % 61));
        true
    }))
    .map_err(sqlite_engine::sqlite_error)?;
    sqlite_engine::begin_owned_write(db, budget)
}
pub(super) fn run(
    store: &FileStore,
    project: &str,
    review: bool,
    decides: Option<&[&str]>,
    write_first: bool,
    op: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<(), WeftonError> {
    if store._options.dir.file_name() != Some(project.as_ref())
        || project.is_empty()
        || project.contains(['/', '\\'])
    {
        return Err(conflict("wrong project command scope"));
    }
    let review_path = PathBuf::from(format!("locks/review-{project}.lock"));
    if let Some((plan, locked, cleanup)) = read(store, |s| {
        (
            s.plan.clone(),
            s.locks.contains(&review_path),
            s.cleanup.len(),
        )
    }) {
        if review && !locked {
            return Err(conflict("review lock order"));
        }
        let result = op();
        if result.is_err() {
            ACTIVE.with_borrow_mut(|s| {
                let scope = s.as_mut().unwrap();
                scope.plan = plan;
                scope.cleanup.truncate(cleanup);
            })
        }
        return result;
    }
    if ACTIVE.with_borrow(Option::is_some) {
        return Err(conflict("cross-project command"));
    }
    let _review = review
        .then(|| store.acquire_file_lock(&review_path, &default_lock_options()))
        .transpose()?;
    let _project = ProjectLock::acquire(store, project)?;
    let mut locks = vec![PathBuf::from(format!("locks/project-{project}.lock"))];
    if review {
        locks.push(review_path);
    }
    let decides = decides
        .map(|only| {
            only.iter()
                .map(|c| sqlite_crud::route(store, c).map(str::to_owned))
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?;
    if write_first {
        return attempt_command(store, &locks, decides, true, op);
    }
    for attempt in 1..ATTEMPTS {
        STALE.set(false);
        let result = attempt_command(store, &locks, decides.clone(), false, op);
        if result.is_err() && STALE.get() && decides.is_none() {
            std::thread::sleep(Duration::from_millis(u64::from(attempt) * 3));
            continue;
        }
        return result;
    }
    let hold = decides.is_none();
    attempt_command(store, &locks, decides, hold, op)
}

/// One run of the command on one snapshot, and its publish.
fn attempt_command(
    store: &FileStore,
    locks: &[PathBuf],
    decides: Option<Vec<String>>,
    hold: bool,
    op: &mut dyn FnMut() -> Result<(), WeftonError>,
) -> Result<(), WeftonError> {
    let _reset = Reset;
    let dir = store._options.dir.clone();
    let budget = sqlite_engine::Budget::new(store._options.lock_timeout);
    let mut db = open(store, true)?.ok_or_else(|| conflict("database unavailable"))?;
    if hold {
        begin_holding(&mut db, budget)?;
    } else {
        sqlite_engine::retry_busy(budget, || db.execute_batch("BEGIN DEFERRED"))
            .map_err(|error| sqlite_engine::sqlite_error_after(error, budget.elapsed()))?;
    }
    // What the command reads runs on one snapshot. A read that meets a held
    // lock rolls the snapshot back and runs again on a fresh one, while the
    // budget lasts; nothing is published yet, so running again cannot write
    // twice. A command that acts outside the store runs once.
    let mut slot = Some(db);
    if decides.is_none() && !hold {
        loop {
            ACTIVE.with(|c| {
                c.replace(Some(Scope {
                    dir: dir.clone(),
                    locks: locks.to_vec(),
                    db: Rc::new(slot.take().unwrap()),
                    plan: Plan::default(),
                    seen: RefCell::default(),
                    decides: decides.clone(),
                    cleanup: Vec::new(),
                }))
            });
            match op() {
                // The snapshot stays installed; the publish below takes it.
                Ok(()) => break,
                Err(error) if sqlite_engine::transient_busy_error(&error) && !budget.expired() => {
                    let scope = ACTIVE.with(|c| c.take()).unwrap();
                    scope
                        .db
                        .execute_batch("ROLLBACK")
                        .map_err(sqlite_engine::sqlite_error)?;
                    let conn = Rc::try_unwrap(scope.db)
                        .map_err(|_| conflict("command reader still open"))?;
                    sqlite_engine::retry_busy(budget, || conn.execute_batch("BEGIN DEFERRED"))
                        .map_err(|error| {
                            sqlite_engine::sqlite_error_after(error, budget.elapsed())
                        })?;
                    slot = Some(conn);
                }
                Err(error) => {
                    return Err(sqlite_engine::refresh_busy_wait(error, budget.elapsed()));
                }
            }
        }
    } else {
        ACTIVE.with(|c| {
            c.replace(Some(Scope {
                dir,
                locks: locks.to_vec(),
                db: Rc::new(slot.take().unwrap()),
                plan: Plan::default(),
                seen: RefCell::default(),
                decides,
                cleanup: Vec::new(),
            }))
        });
        op()?;
    }
    let Scope {
        dir,
        db,
        plan,
        seen,
        cleanup,
        ..
    } = ACTIVE.with(|c| c.take()).unwrap();
    let db = Rc::try_unwrap(db).map_err(|_| conflict("command reader still open"))?;
    // A read transaction ends here, before anything is published: only the
    // one that already is the writer goes on into the commit.
    let held = hold.then_some(db);
    let mut seen = seen.into_inner();
    // A written row is checked against its base version by the commit.
    seen.retain(|key, _| !plan.writes.contains_key(key));
    let mut changes = plan.fences;
    for ((collection, id), (base, row)) in plan.writes {
        changes.push(match (base, row) {
            (Some(version), Some(mut record)) => {
                record.version = version;
                AuditedChange::Replace { collection, record }
            }
            (None, Some(record)) => AuditedChange::Insert {
                collection,
                record: InsertRecord {
                    id,
                    fields: record.fields,
                },
            },
            (Some(version), None) => AuditedChange::Delete {
                collection,
                id,
                version,
            },
            (None, None) => continue,
        });
    }
    if changes.is_empty() {
        // Nothing to publish, but hooks scheduled during the command (the
        // queued-work runner start, a review-copy abort disarm, a review-copy
        // removal retry) still run: a zero-write command or replay must not
        // drop them.
        for action in cleanup {
            action()
        }
        return Ok(());
    }
    PUBLISH.with(|c| c.replace(Some(Publish { dir, seen, held })));
    let published = if plan.audits.is_empty() {
        store.commit_batch(&changes)
    } else {
        store.commit_audited_at_head(&changes, &plan.audits)
    };
    if let Err(error) = &published
        && wefton_state_ports::store::is_record_conflict(error)
    {
        STALE.set(true);
    }
    published?;
    // What the hooks write is not part of this command.
    PUBLISH.with(|c| c.take());
    for action in cleanup {
        action()
    }
    Ok(())
}

/// Inside the publishing transaction: every row the command read and does not
/// write is still as it was read.
pub(super) fn check_seen(store: &FileStore, db: &Connection) -> Result<(), WeftonError> {
    PUBLISH.with_borrow(|publish| {
        let Some(Publish { seen, .. }) = publish.as_ref().filter(|p| p.dir == store._options.dir)
        else {
            return Ok(());
        };
        for ((name, id), version) in seen {
            if sqlite_crud::version(store, db, name, id)? != *version {
                STALE.set(true);
                return Err(conflict(&format!(
                    "{name}/{id} changed while this command ran; run it again / {name}/{id} 在指令執行期間已變更，請重新執行"
                )));
            }
        }
        Ok(())
    })
}
fn note_row(store: &FileStore, name: &str, id: &str, version: Option<u64>) {
    read(store, |s| {
        if s.decides
            .as_ref()
            .is_some_and(|only| !only.iter().any(|c| c == name))
        {
            return;
        }
        s.seen
            .borrow_mut()
            .entry((name.into(), id.into()))
            .or_insert(version);
    });
}
/// Rows a command was given by a scan are rows it decided on.
pub(super) fn note(
    store: &FileStore,
    collection: &str,
    rows: &[StoredRecord],
) -> Result<(), WeftonError> {
    if read(store, |s| s.decides.is_none()) == Some(true) {
        let name = sqlite_crud::route(store, collection)?;
        for row in rows {
            note_row(store, name, &row.id, Some(row.version));
        }
    }
    Ok(())
}

pub(super) fn after_commit(store: &FileStore, action: Box<dyn FnOnce()>) {
    if active(store) {
        ACTIVE.with_borrow_mut(|s| s.as_mut().unwrap().cleanup.push(action))
    } else {
        action()
    }
}
struct Held;
impl AdvisoryLock for Held {
    fn touch(&self) -> Result<(), WeftonError> {
        Ok(())
    }
    fn release(self: Box<Self>) -> Result<(), WeftonError> {
        Ok(())
    }
}
pub(super) fn held(store: &FileStore, path: &Path) -> Option<Box<dyn AdvisoryLock>> {
    read(store, |s| s.locks.iter().any(|p| p == path))
        .filter(|v| *v)
        .map(|_| Box::new(Held) as _)
}
pub(super) fn get(
    store: &FileStore,
    collection: &str,
    id: &str,
) -> Result<Option<StoredRecord>, WeftonError> {
    let name = sqlite_crud::route(store, collection)?;
    if let Some(value) = read(store, |s| {
        s.plan
            .writes
            .get(&(name.into(), id.into()))
            .map(|(_, row)| row.clone())
    })
    .flatten()
    {
        return Ok(value);
    }
    let row = sqlite_crud::get(store, name, id)?;
    note_row(store, name, id, row.as_ref().map(|r| r.version));
    Ok(row)
}
pub(super) fn list(
    store: &FileStore,
    collection: &str,
    predicate: &dyn Fn(&StoredRecord) -> bool,
) -> Result<Vec<StoredRecord>, WeftonError> {
    let name = sqlite_crud::route(store, collection)?;
    let edits = read(store, |s| {
        s.plan
            .writes
            .iter()
            .filter(|((c, _), _)| c == name)
            .map(|((_, id), (_, row))| (id.clone(), row.clone()))
            .collect::<BTreeMap<_, _>>()
    })
    .unwrap_or_default();
    let mut rows = sqlite_crud::list(store, name, &|r| !edits.contains_key(&r.id) && predicate(r))?;
    note(store, name, &rows)?;
    rows.extend(edits.into_values().flatten().filter(predicate));
    Ok(rows)
}

/// Apply this command's task edits to an indexed, bounded open-task page.
/// A cut page stays cut even if an edit removes one of its rows: there may be
/// more rows beyond the page which were never read.
pub(super) fn overlay_open_tasks(
    store: &FileStore,
    agent: &str,
    limit: usize,
    rows: Vec<StoredRecord>,
) -> (Vec<StoredRecord>, bool) {
    let mut truncated = rows.len() > limit;
    let mut selected: BTreeMap<String, StoredRecord> =
        rows.into_iter().map(|row| (row.id.clone(), row)).collect();
    read(store, |scope| {
        for ((collection, id), (_, row)) in &scope.plan.writes {
            if collection != "tasks" {
                continue;
            }
            selected.remove(id);
            if let Some(row) = row
                && wefton_state_ports::reminders::text(&row.fields, "assignee") == Some(agent)
                && wefton_state_ports::reminders::task_open(&row.fields)
            {
                if selected.len() <= limit {
                    selected.insert(id.clone(), row.clone());
                } else {
                    truncated = true;
                }
            }
        }
    });
    truncated |= selected.len() > limit;
    (selected.into_values().take(limit).collect(), truncated)
}

pub(super) fn modified(store: &FileStore, name: &str) -> bool {
    read(store, |s| s.plan.writes.keys().any(|(c, _)| c == name)).unwrap_or(false)
}
pub(super) fn stage(
    store: &FileStore,
    changes: &[AuditedChange],
    audits: &[AuditObligation],
) -> Result<DurableCommit<()>, WeftonError> {
    let mut plan = read(store, |s| s.plan.clone()).unwrap();
    for change in changes {
        let (name, id, expected, fields) = match change {
            AuditedChange::Insert { collection, record } => {
                (collection, &record.id, None, Some(&record.fields))
            }
            AuditedChange::Replace { collection, record } => (
                collection,
                &record.id,
                Some(record.version),
                Some(&record.fields),
            ),
            AuditedChange::Delete {
                collection,
                id,
                version,
            } => (collection, id, Some(*version), None),
            AuditedChange::Fence { .. } => {
                plan.fences.push(change.clone());
                continue;
            }
        };
        let key = (sqlite_crud::route(store, name)?.to_owned(), id.clone());
        let live = get(store, name, id)?;
        if live.as_ref().map(|r| r.version) != expected {
            return Err(conflict("command version mismatch"));
        }
        let entry = plan.writes.entry(key).or_insert((expected, None));
        let version = entry
            .0
            .unwrap_or(0)
            .checked_add(1)
            .ok_or_else(|| conflict("command version overflow"))?;
        entry.1 = fields.map(|fields| StoredRecord {
            id: id.clone(),
            version,
            fields: fields.clone(),
        });
    }
    plan.audits.extend_from_slice(audits);
    ACTIVE.with_borrow_mut(|s| s.as_mut().unwrap().plan = plan);
    Ok(DurableCommit { value: () })
}
pub(super) fn update(
    store: &FileStore,
    name: &str,
    id: &str,
    expected: Option<u64>,
    f: &mut dyn FnMut(&mut StoredRecord) -> Result<Option<StoredRecord>, WeftonError>,
) -> Result<DurableCommit<StoredRecord>, WeftonError> {
    let mut draft = sqlite_crud::checked(
        get(store, name, id)?.map(|r| (r, false)),
        name,
        id,
        expected,
    )?;
    let version = draft.version;
    let mut record = f(&mut draft)?.unwrap_or(draft);
    record.id = id.into();
    record.version = version;
    stage(
        store,
        &[AuditedChange::Replace {
            collection: name.into(),
            record,
        }],
        &[],
    )?;
    Ok(DurableCommit {
        value: get(store, name, id)?.unwrap(),
    })
}

#[cfg(test)]
mod format_tests {
    use super::*;
    use wefton_foundation::core_error::is_schema_write_refusal;

    #[test]
    fn command_publish_refuses_format_upgrade_after_snapshot() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("projects").join("p");
        std::fs::create_dir_all(dir.join("locks")).unwrap();
        let store = super::super::open_file_store(super::super::FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        let record = |id: &str| InsertRecord {
            id: id.into(),
            fields: Default::default(),
        };
        store.insert("tasks", &record("before")).unwrap();
        let error = store
            .run_project_command("p", false, None, &mut || {
                assert!(store.get("tasks", "before")?.is_some());
                store.insert("tasks", &record("after"))?;
                sqlite_engine::format_test::upgrade_before_next_write(&dir);
                Ok(())
            })
            .unwrap_err();
        assert!(is_schema_write_refusal(&error), "{error:?}");
        assert!(store.get("tasks", "after").unwrap().is_none());
    }
}
