mod command;
#[cfg(target_os = "linux")]
mod host_work;
use wefton_state_ports::store::{AuditedChange, DurableCommit};
mod library_db;
mod lock_path;
mod lock_registry;
pub use library_db::{
    LibraryDb, LibraryTransaction, open_library_db_write, purge_library_db_files,
};
pub mod object_lease;
mod project_locks;
#[path = "st_sqlite_audited.rs"]
mod sqlite_audited;
pub(crate) use sqlite_audited::reservation::WriterTry;
#[path = "st_disk_reserve.rs"]
pub(crate) mod disk_reserve;
pub use disk_reserve::prepare_disk_space;
#[path = "st_sqlite_batch.rs"]
mod sqlite_batch;
#[path = "st_sqlite_crud.rs"]
mod sqlite_crud;
#[path = "st_sqlite_engine.rs"]
pub(crate) mod sqlite_engine;
#[path = "st_sqlite_migrate.rs"]
pub(crate) mod sqlite_migrate;
pub use sqlite_engine::transient_busy_error;

/// Keep the root store's format admission and write lock across a related
/// descriptor-relative data-folder write. An upgrade waits for this write;
/// an old writer arriving after the upgrade is refused before its callback.
/// The callback must not take the audit lock (the write lock ranks above
/// it): audit lines go after the gate returns.
pub fn with_pinned_format_write<T>(
    pin: &crate::st_must_exist::DataDirPin,
    write: impl FnOnce() -> Result<T, wefton_foundation::core_error::WeftonError>,
) -> Result<T, wefton_foundation::core_error::WeftonError> {
    let timeout = std::time::Duration::from_secs(10);
    let mut db = sqlite_engine::open_pinned(pin.path(), timeout, true, pin)?.ok_or_else(|| {
        wefton_foundation::core_error::WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IoError,
            message: "data store unavailable".into(),
            details: Default::default(),
        }
    })?;
    let tx = sqlite_engine::immediate(&mut db, sqlite_engine::Budget::new(timeout))?;
    let value = write()?;
    tx.commit().map_err(sqlite_engine::sqlite_error)?;
    Ok(value)
}
#[path = "st_sqlite_fence.rs"]
mod sqlite_fence;
#[path = "st_sqlite_prune.rs"]
pub(crate) mod sqlite_prune;
#[path = "st_sqlite_recovery.rs"]
mod sqlite_recovery;
#[path = "st_sqlite_snapshot.rs"]
pub mod sqlite_snapshot;
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileStoreOptions {
    pub dir: std::path::PathBuf,
    pub lock_timeout: std::time::Duration,
    pub max_cache_bytes: u64,
}

pub use wefton_state_ports::store::WakeNote;

#[derive(Clone)]
pub struct FileStore {
    _options: crate::st_store::FileStoreOptions,
    lock_root: std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<lock_path::Root>>>>,
    audit: Option<crate::st_audit_log::AuditLog>,
    wake: std::sync::Arc<std::sync::Mutex<Option<WakeNote>>>,
    wake_project: Option<String>,
    must_exist_pin: Option<crate::st_must_exist::DataDirPin>,
}

struct WakeBatch<'a> {
    note: Option<WakeNote>,
    project: Option<&'a str>,
    projects: std::collections::BTreeSet<String>,
    committed: bool,
}

impl FileStore {
    fn wake_batch(&self) -> WakeBatch<'_> {
        WakeBatch {
            note: self.wake.lock().ok().and_then(|slot| slot.clone()),
            project: self.wake_project.as_deref(),
            projects: Default::default(),
            committed: false,
        }
    }
}

impl WakeBatch<'_> {
    fn observes(&self, collection: &str) -> bool {
        self.note.is_some() && wefton_state_ports::store::reports_queued_work(collection)
    }

    fn change(
        &mut self,
        collection: &str,
        old: Option<&wefton_state_ports::store::StoredRecord>,
        new: &wefton_state_ports::store::StoredRecord,
    ) {
        use wefton_state_ports::store::{queued_transition, record_project};
        if self.note.is_some()
            && queued_transition(collection, old, Some(new))
            && let Some(project) = self
                .project
                .map(str::to_owned)
                .or_else(|| record_project(new))
        {
            self.projects.insert(project);
        }
    }
}

// Declared outside the write transaction and its reservation. The callback
// sees durable work and runs only after those guards have been dropped.
impl Drop for WakeBatch<'_> {
    fn drop(&mut self) {
        if self.committed
            && let Some(note) = &self.note
        {
            for project in &self.projects {
                note(project);
            }
        }
    }
}

impl FileStore {
    pub(crate) fn must_exist_pin(&self) -> Option<&crate::st_must_exist::DataDirPin> {
        self.must_exist_pin.as_ref()
    }

    fn recovery_ledger_dir(
        &self,
    ) -> Result<&std::path::Path, wefton_foundation::core_error::WeftonError> {
        if let Some(pin) = self.must_exist_pin() {
            pin.check()?;
        }
        Ok(&self._options.dir)
    }
}

impl PartialEq for FileStore {
    fn eq(&self, other: &Self) -> bool {
        self._options == other._options
    }
}

impl Eq for FileStore {}

impl std::fmt::Debug for FileStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileStore")
            .field("_options", &self._options)
            .finish_non_exhaustive()
    }
}

/// Opens a store that creates missing parents as needed. Only first use,
/// setup and restore open those; every other open below the data folder
/// goes through [`open_pinned_file_store`].
pub fn open_file_store(_options: crate::st_store::FileStoreOptions) -> crate::st_store::FileStore {
    FileStore {
        _options,
        lock_root: std::sync::Arc::new(std::sync::Mutex::new(None)),
        audit: None,
        wake: std::sync::Arc::new(std::sync::Mutex::new(None)),
        wake_project: None,
        must_exist_pin: None,
    }
}

/// Opens a store below the pinned data root: from now on every folder the
/// store creates is made through the pin, which must already exist (see
/// [`crate::st_must_exist`]). A gone or replaced root is an error and is
/// never rebuilt.
pub fn open_pinned_file_store(
    pin: &crate::st_must_exist::DataDirPin,
    _options: crate::st_store::FileStoreOptions,
) -> crate::st_store::FileStore {
    FileStore {
        _options,
        lock_root: std::sync::Arc::new(std::sync::Mutex::new(None)),
        audit: None,
        wake: std::sync::Arc::new(std::sync::Mutex::new(None)),
        wake_project: None,
        must_exist_pin: Some(pin.clone()),
    }
}

/// Health of the root store for `wefton doctor`: opens `wefton.db` read-only.
/// `Ok(())` when the database is absent (nothing to check) or readable; the
/// refusal when `format_read_min` needs a newer wefton or the schema and
/// integrity checks fail. Read-only: never migrates, never writes rows.
pub fn check_store_readable(
    dir: &std::path::Path,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    let Some(db) = sqlite_engine::open_read(dir, std::time::Duration::from_secs(10))? else {
        return Ok(());
    };
    let verdict: String = db
        .query_row("PRAGMA quick_check", [], |row| row.get(0))
        .map_err(sqlite_engine::sqlite_error)?;
    if verdict == "ok" {
        return Ok(());
    }
    Err(WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: format!("SQLite quick_check failed: {verdict}"),
        details: [(
            "reason".to_string(),
            JsonValue::String("store_corrupt".to_string()),
        )]
        .into(),
    })
}

/// Refuses a library read when the database says even reads need a newer wefton.
/// Call after opening a `library.db` read-only; a mark-less file stays readable.
pub fn check_library_db_readable(
    db: &rusqlite::Connection,
    timeout: std::time::Duration,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    let budget = sqlite_engine::Budget::new(timeout);
    let marks = sqlite_migrate::read_marks(db, budget)?;
    if sqlite_migrate::STORE_FORMAT < marks.read_min {
        return Err(sqlite_engine::too_new());
    }
    Ok(())
}

thread_local! {
    static SCAN_DECODED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static READ_DECODED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn count_scan_decode() {
    SCAN_DECODED.with(|count| count.set(count.get().saturating_add(1)));
    count_read_decode();
}

fn count_read_decode() {
    READ_DECODED.with(|count| count.set(count.get().saturating_add(1)));
}

/// Test probe: records decoded while scanning a collection in `list`,
/// `list_page` or `list_bounded` on this thread. Single-row `get` and
/// keyed `list_ids` reads are not scans and are never counted. The
/// scorecard bounded-scan test resets this right before the handler run
/// and asserts the scan stopped at its budgets.
pub fn reset_scan_decodes() {
    SCAN_DECODED.with(|count| count.set(0));
}

/// Test probe: scan-decodes on this thread since the last reset.
pub fn scan_decodes() -> usize {
    SCAN_DECODED.with(|count| count.get())
}

/// Test probe: rows decoded by any store read on this thread since the
/// last reset, keyed reads (`get`, `list_ids`) as well as scans. A
/// counting veil snapshots this around each read call, so one filtered
/// scan counts as the history it walks, not the rows it returns.
pub fn reset_read_decodes() {
    READ_DECODED.with(|count| count.set(0));
}

/// Test probe: read-decodes on this thread since the last reset.
pub fn read_decodes() -> usize {
    READ_DECODED.with(|count| count.get())
}

/// Test planter: writes `changes` (inserts only) straight into the store's
/// own `records` table through the product's writer connection, one
/// prepared INSERT per row in a single transaction. Bodies are encoded
/// exactly like a batch commit encodes them, version starts at 1, and
/// the collection is routed exactly like a batch commit routes it, so a
/// planted store reads back identically; only the per-row existence
/// checks and statement prepares are skipped. For tests that need tens
/// of thousands of history rows, where row-by-row commits would take
/// minutes. Ids must be unique; a duplicate fails the whole plant. The
/// store must already be opened once (the schema exists).
#[cfg(feature = "test-plant")]
pub fn plant_records_bulk(
    store: &FileStore,
    changes: &[wefton_state_ports::store::AuditedChange],
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    if changes.is_empty() {
        return Ok(());
    }
    let mut rows: Vec<(&str, &str, String)> = Vec::with_capacity(changes.len());
    for change in changes {
        let (collection, record) = match change {
            wefton_state_ports::store::AuditedChange::Insert { collection, record } => {
                (collection.as_str(), record)
            }
            _ => {
                return Err(WeftonError {
                    code: ErrorCode::InvalidInput,
                    message: "plant_records_bulk plants inserts only".into(),
                    details: std::collections::BTreeMap::new(),
                });
            }
        };
        if record.id.is_empty() {
            return Err(WeftonError {
                code: ErrorCode::InvalidInput,
                message: "record.id must be a non-empty string".into(),
                details: std::collections::BTreeMap::new(),
            });
        }
        let name = sqlite_crud::route(store, collection)?;
        let body = crate::st_audit_log::canonical_json(&JsonValue::Object(record.fields.clone()));
        rows.push((name, record.id.as_str(), body));
    }
    // The product's own writer: pins, WAL, pragmas and the write lock are
    // exactly what a commit sees; only this caller's transaction is new.
    let db = command::writer(store)?;
    let plant = || -> Result<(), WeftonError> {
        let mut insert = db
            .prepare("INSERT INTO records(collection,id,version,body) VALUES(?1,?2,1,?3)")
            .map_err(sqlite_engine::sqlite_error)?;
        for (collection, id, body) in &rows {
            insert
                .execute(rusqlite::params![collection, id, body])
                .map_err(sqlite_engine::sqlite_error)?;
        }
        Ok(())
    };
    match plant() {
        Ok(()) => db
            .execute_batch("COMMIT")
            .map_err(sqlite_engine::sqlite_error),
        Err(error) => {
            let _ = db.execute_batch("ROLLBACK");
            Err(error)
        }
    }
}

struct ReservationTimer(std::time::Instant);

#[cfg(test)]
type TestTimerFactory =
    Box<dyn Fn() -> std::sync::Arc<dyn wefton_state_ports::store::reservation::Timer>>;

#[cfg(test)]
thread_local! {
    static TEST_RESERVATION_TIMER: std::cell::RefCell<Option<TestTimerFactory>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(super) fn with_test_reservation_timer<T>(
    factory: TestTimerFactory,
    run: impl FnOnce() -> T,
) -> T {
    struct Reset(Option<TestTimerFactory>);
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_RESERVATION_TIMER.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let previous = TEST_RESERVATION_TIMER.with(|slot| slot.borrow_mut().replace(factory));
    let _reset = Reset(previous);
    run()
}

impl wefton_state_ports::store::reservation::Timer for ReservationTimer {
    fn elapsed(&self) -> std::time::Duration {
        self.0.elapsed()
    }
    fn sleep(&self, duration: std::time::Duration) {
        std::thread::sleep(duration);
    }
}

impl wefton_state_ports::store::StorePort for FileStore {
    #[cfg(target_os = "linux")]
    fn begin_host_work(
        &self,
        kind: wefton_state_ports::host_work::WorkKind,
        id: &str,
    ) -> Result<
        Option<Box<dyn wefton_state_ports::host_work::WorkGuard>>,
        wefton_foundation::core_error::WeftonError,
    > {
        host_work::begin(self, kind, id)
    }

    #[cfg(target_os = "linux")]
    fn close_host_work_admission(
        &self,
        only_if_idle: bool,
    ) -> Result<
        Option<Box<dyn wefton_state_ports::host_work::WorkDrain>>,
        wefton_foundation::core_error::WeftonError,
    > {
        host_work::close_admission(self, only_if_idle)
    }
    fn data_root(&self) -> Option<&std::path::Path> {
        let dir = self._options.dir.as_path();
        if self.wake_project.is_some() {
            dir.parent()?.parent()
        } else {
            Some(dir)
        }
    }

    fn verify_write_format(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        if let Some(db) = command::reader(self)? {
            sqlite_engine::check_write_format(
                &db,
                sqlite_engine::Budget::new(self._options.lock_timeout),
            )?;
        }
        Ok(())
    }

    fn require_checkpoint_boundary(
        &self,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        if command::active(self) {
            return Err(wefton_foundation::core_error::WeftonError {
                code: wefton_foundation::core_error::ErrorCode::Conflict,
                message: "review checkpoint cannot be nested in a project command".into(),
                details: Default::default(),
            });
        }
        Ok(())
    }

    fn after_commit(&self, action: Box<dyn FnOnce()>) {
        command::after_commit(self, action)
    }

    fn run_project_command(
        &self,
        project: &str,
        review: bool,
        decides: Option<&[&str]>,
        op: &mut dyn FnMut() -> Result<(), wefton_foundation::core_error::WeftonError>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        command::run(self, project, review, decides, false, op)
    }

    fn run_project_write(
        &self,
        project: &str,
        op: &mut dyn FnMut() -> Result<(), wefton_foundation::core_error::WeftonError>,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        command::run(self, project, false, None, true, op)
    }

    fn in_project_command(&self) -> bool {
        command::active(self)
    }
    fn reservation_timer(
        &self,
    ) -> Option<std::sync::Arc<dyn wefton_state_ports::store::reservation::Timer>> {
        #[cfg(test)]
        if let Some(timer) =
            TEST_RESERVATION_TIMER.with(|slot| slot.borrow().as_ref().map(|make| make()))
        {
            return Some(timer);
        }
        Some(std::sync::Arc::new(ReservationTimer(
            std::time::Instant::now(),
        )))
    }

    fn protected_audit_batches(
        &self,
    ) -> Option<&dyn wefton_state_ports::store::ProtectedAuditBatches> {
        Some(self)
    }

    fn commit_audited(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
        obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<()>,
        wefton_foundation::core_error::WeftonError,
    > {
        if command::active(self) {
            return command::stage(self, changes, obligations);
        }
        sqlite_audited::commit_audited(self, changes, obligations)
    }

    fn commit_audited_at_head(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
        obligations: &[wefton_state_ports::store::AuditObligation],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<()>,
        wefton_foundation::core_error::WeftonError,
    > {
        if command::active(self) {
            return command::stage(self, changes, obligations);
        }
        sqlite_audited::commit_audited_at_head(self, changes, obligations)
    }

    fn commit_batch(
        &self,
        changes: &[wefton_state_ports::store::AuditedChange],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<()>,
        wefton_foundation::core_error::WeftonError,
    > {
        if command::active(self) {
            return command::stage(self, changes, &[]);
        }
        sqlite_batch::commit_batch(self, &[], changes)
    }

    fn commit_batch_reading(
        &self,
        read: &[wefton_state_ports::store::ReadRow],
        changes: &[wefton_state_ports::store::AuditedChange],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<()>,
        wefton_foundation::core_error::WeftonError,
    > {
        if command::active(self) {
            // The command itself checks every row it read when it commits.
            return command::stage(self, changes, &[]);
        }
        sqlite_batch::commit_batch(self, read, changes)
    }

    fn reminders(
        &self,
        query: wefton_state_ports::reminders::Query<'_>,
    ) -> Result<
        Vec<wefton_state_ports::reminders::Candidate>,
        wefton_foundation::core_error::WeftonError,
    > {
        sqlite_crud::reminder_candidates(self, query)
    }

    fn get(
        &self,
        _collection: &str,
        _id: &str,
    ) -> Result<
        Option<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        command::get(self, _collection, _id)
    }
    #[cfg(target_os = "linux")]
    fn hold_read_connection(&self) -> Option<Box<dyn std::any::Any>> {
        command::hold_read(self)
    }
    fn snapshot_record(
        &self,
        _collection: &str,
        _id: &str,
    ) -> Result<
        Option<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        sqlite_snapshot::snapshot_record(
            &self._options.dir,
            _collection,
            _id,
            self._options.lock_timeout,
        )
    }
    // SQLite moves the journal into the database and syncs both when the last
    // connection closes: five syncs for one record. With one connection kept
    // here, a write costs two (the journal and its folder), as durable as
    // before.
    fn hold_open(&self) -> Option<Box<dyn std::any::Any>> {
        struct KeepAlive {
            _db: std::rc::Rc<rusqlite::Connection>,
        }
        let db = command::reader(self).ok().flatten()?;
        Some(Box::new(KeepAlive { _db: db }))
    }
    fn list(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
    ) -> Result<
        Vec<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        command::list(self, _collection, _predicate)
    }
    fn list_page(
        &self,
        collection: &str,
        after: &str,
        limit: usize,
    ) -> Result<
        Vec<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        if command::modified(self, collection) {
            let mut rows = command::list(self, collection, &|row| row.id.as_str() > after)?;
            rows.sort_by(|a, b| a.id.cmp(&b.id));
            rows.truncate(limit);
            return Ok(rows);
        }
        let rows = sqlite_crud::list_page(self, collection, after, limit)?;
        command::note(self, collection, &rows)?;
        Ok(rows)
    }
    fn list_ids(
        &self,
        collection: &str,
        ids: &std::collections::HashSet<&str>,
    ) -> Result<
        Vec<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        if command::modified(self, collection) {
            return command::list(self, collection, &|row| ids.contains(row.id.as_str()));
        }
        let rows = sqlite_crud::list_ids(self, collection, ids)?;
        command::note(self, collection, &rows)?;
        Ok(rows)
    }
    fn list_bounded(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _max_matches: usize,
        _max_scanned: usize,
    ) -> Result<
        wefton_state_ports::store::Bounded<Vec<wefton_state_ports::store::StoredRecord>>,
        wefton_foundation::core_error::WeftonError,
    > {
        if command::modified(self, _collection) {
            use wefton_state_ports::store::Bounded;
            let rows = command::list(self, _collection, &|_| true)?;
            let scanned = rows.len();
            let matches: Vec<_> = rows.into_iter().filter(_predicate).collect();
            if scanned > _max_scanned || matches.len() > _max_matches {
                return Ok(Bounded::Exceeded {
                    matches_seen: matches.len(),
                    scanned,
                });
            }
            return Ok(Bounded::Complete(matches));
        }
        let found =
            sqlite_crud::list_bounded(self, _collection, _predicate, _max_matches, _max_scanned)?;
        if let wefton_state_ports::store::Bounded::Complete(rows) = &found {
            command::note(self, _collection, rows)?;
        }
        Ok(found)
    }
    fn find_by_fields(
        &self,
        _collection: &str,
        _fields: &[(&str, &str)],
    ) -> Result<
        Vec<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        if command::modified(self, _collection) {
            return command::list(self, _collection, &|row| {
                _fields.iter().all(|(key, want)| {
                    matches!(row.fields.get(*key), Some(wefton_foundation::core_error::JsonValue::String(value)) if value == *want)
                })
            });
        }
        let rows = sqlite_crud::find_by_fields(self, _collection, _fields)?;
        command::note(self, _collection, &rows)?;
        Ok(rows)
    }
    fn open_tasks_for_agent(
        &self,
        agent: &str,
        limit: usize,
    ) -> Result<
        (Vec<wefton_state_ports::store::StoredRecord>, bool),
        wefton_foundation::core_error::WeftonError,
    > {
        let rows = sqlite_crud::open_tasks_for_agent(self, agent, limit.saturating_add(1))?;
        command::note(self, "tasks", &rows)?;
        Ok(command::overlay_open_tasks(self, agent, limit, rows))
    }
    fn insert(
        &self,
        _collection: &str,
        _record: &wefton_state_ports::store::InsertRecord,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        if command::active(self) {
            command::stage(
                self,
                &[AuditedChange::Insert {
                    collection: _collection.into(),
                    record: _record.clone(),
                }],
                &[],
            )?;
            return Ok(DurableCommit {
                value: command::get(self, _collection, &_record.id)?.unwrap(),
            });
        }
        sqlite_crud::insert(self, _collection, _record)
    }
    fn update(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
        _mutator: &mut dyn FnMut(
            &mut wefton_state_ports::store::StoredRecord,
        ) -> Result<
            Option<wefton_state_ports::store::StoredRecord>,
            wefton_foundation::core_error::WeftonError,
        >,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        if command::active(self) {
            return command::update(self, _collection, _id, _expected_version, _mutator);
        }
        sqlite_crud::update(self, _collection, _id, _expected_version, _mutator)
    }
    fn update_with_snapshot(
        &self,
        collection: &str,
        id: &str,
        expected: u64,
        mutator: &mut wefton_state_ports::store::SnapshotMutator<'_>,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<wefton_state_ports::store::StoredRecord>,
        wefton_foundation::core_error::WeftonError,
    > {
        sqlite_crud::update_with_snapshot(self, collection, id, Some(expected), mutator)
    }
    fn update_many(
        &self,
        _collection: &str,
        _patches: &[wefton_state_ports::store::VersionedPatch],
    ) -> Result<
        wefton_state_ports::store::DurableCommit<Vec<wefton_state_ports::store::StoredRecord>>,
        wefton_foundation::core_error::WeftonError,
    > {
        if command::active(self) {
            let mut value = vec![];
            for patch in _patches {
                value.push(
                    command::update(
                        self,
                        _collection,
                        &patch.id,
                        Some(patch.version),
                        &mut |r| {
                            r.fields.extend(patch.patch.clone());
                            Ok(None)
                        },
                    )?
                    .value,
                )
            }
            return Ok(DurableCommit { value });
        }
        sqlite_crud::update_many(self, _collection, _patches)
    }
    fn delete(
        &self,
        _collection: &str,
        _id: &str,
        _expected_version: Option<u64>,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<bool>,
        wefton_foundation::core_error::WeftonError,
    > {
        if command::active(self) {
            let Some(row) = command::get(self, _collection, _id)? else {
                return Ok(DurableCommit { value: false });
            };
            command::stage(
                self,
                &[AuditedChange::Delete {
                    collection: _collection.into(),
                    id: _id.into(),
                    version: _expected_version.unwrap_or(row.version),
                }],
                &[],
            )?;
            return Ok(DurableCommit { value: true });
        }
        sqlite_crud::delete(self, _collection, _id, _expected_version)
    }
    fn prune(
        &self,
        _collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _dry_run: bool,
    ) -> Result<Vec<String>, wefton_foundation::core_error::WeftonError> {
        if command::active(self) {
            return Err(deferred_storage());
        }
        sqlite_prune::prune(self, _collection, _predicate, _dry_run)
    }
    fn archive_and_prune(
        &self,
        _collection: &str,
        _archive_collection: &str,
        _predicate: &dyn Fn(&wefton_state_ports::store::StoredRecord) -> bool,
        _summarize: &mut dyn FnMut(
            &wefton_state_ports::store::StoredRecord,
        ) -> Result<
            wefton_state_ports::store::InsertRecord,
            wefton_foundation::core_error::WeftonError,
        >,
    ) -> Result<
        wefton_state_ports::store::DurableCommit<Vec<String>>,
        wefton_foundation::core_error::WeftonError,
    > {
        if command::active(self) {
            return Err(deferred_storage());
        }
        sqlite_prune::archive_and_prune(
            self,
            _collection,
            _archive_collection,
            _predicate,
            _summarize,
        )
    }
    fn acquire_file_lock(
        &self,
        _lock_file: &std::path::Path,
        _options: &wefton_state_ports::store::LockOptions,
    ) -> Result<
        Box<dyn wefton_state_ports::store::AdvisoryLock>,
        wefton_foundation::core_error::WeftonError,
    > {
        if let Some(held) = command::held(self, _lock_file) {
            return Ok(held);
        }
        let no_wait;
        let _options = if wefton_state_ports::store::lock_wait_disabled() {
            no_wait = wefton_state_ports::store::LockOptions {
                timeout: std::time::Duration::ZERO,
                .._options.clone()
            };
            &no_wait
        } else {
            _options
        };
        lock_path::acquire(self, _lock_file, _options)
            .map(|lock| Box::new(lock) as Box<dyn wefton_state_ports::store::AdvisoryLock>)
    }
    fn note_unstored_recovery_deferral(
        &self,
        _task_id: &str,
        _kind: &str,
        _marker: &str,
    ) -> Result<u64, wefton_foundation::core_error::WeftonError> {
        recovery_ledger::note(self.recovery_ledger_dir()?, _task_id, _kind, _marker)
    }
    fn clear_unstored_recovery_deferral(
        &self,
        _task_id: &str,
    ) -> Result<(), wefton_foundation::core_error::WeftonError> {
        recovery_ledger::clear(self.recovery_ledger_dir()?, _task_id)
    }
    fn unstored_recovery_deferrals(
        &self,
    ) -> Result<
        Vec<wefton_state_ports::store::UnstoredDeferral>,
        wefton_foundation::core_error::WeftonError,
    > {
        recovery_ledger::list(self.recovery_ledger_dir()?)
    }
}

#[cfg(test)]
thread_local! {
    static FAIL_JSON_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Keep the previous file until its replacement has been written and synced.
/// The temporary file owns cleanup on every error, including a failed rename.
/// Each caller handles the directory sync according to its durability contract.
pub(crate) fn replace_json(
    dir: &std::path::Path,
    name: &str,
    value: &serde_json::Value,
) -> std::io::Result<()> {
    use std::io::Write;

    let mut file = tempfile::Builder::new()
        .prefix(&format!("{name}.tmp."))
        .tempfile_in(dir)?;
    serde_json::to_writer(&mut file, value)?;
    file.write_all(b"\n")?;
    #[cfg(test)]
    if FAIL_JSON_SYNC.replace(false) {
        return Err(std::io::ErrorKind::StorageFull.into());
    }
    file.as_file().sync_all()?;
    let mut tmp = file.into_temp_path();
    let destination = dir.join(name);
    let mut retries = 3;
    loop {
        match tmp.persist(&destination) {
            Ok(()) => return Ok(()),
            Err(error)
                if error.error.kind() == std::io::ErrorKind::PermissionDenied && retries > 0 =>
            {
                retries -= 1;
                tmp = error.path;
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(error) => return Err(error.error),
        }
    }
}

/// Deferral counts a busy database lost, kept in one small file beside
/// the database so they stay writable while it is busy. Advisory only:
/// every entry is rechecked against the live rows before it is shown,
/// a missing or unreadable file reads as empty, and two processes
/// writing at once may lose one increment between them (last write
/// wins), which delays a warning but never suppresses it.
mod recovery_ledger {
    use wefton_foundation::core_error::{ErrorCode, WeftonError};
    use wefton_state_ports::store::UnstoredDeferral;

    const LEDGER_FILE: &str = "review-recovery-deferrals.local.json";
    const MAX_ENTRIES: usize = 1024;
    const MAX_BYTES: u64 = 1024 * 1024;

    fn io(reason: &str) -> WeftonError {
        WeftonError {
            code: ErrorCode::IoError,
            message: "recovery ledger I/O failed".to_string(),
            details: std::collections::BTreeMap::from([(
                "reason".to_string(),
                wefton_foundation::core_error::JsonValue::String(reason.to_string()),
            )]),
        }
    }

    fn decode(bytes: &[u8]) -> Vec<UnstoredDeferral> {
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
            return Vec::new();
        };
        let Some(entries) = value.get("entries").and_then(|entries| entries.as_array()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in entries.iter().take(MAX_ENTRIES) {
            let (Some(task), Some(kind), Some(marker), Some(lost)) = (
                entry.get("task").and_then(|task| task.as_str()),
                entry.get("kind").and_then(|kind| kind.as_str()),
                entry.get("marker").and_then(|marker| marker.as_str()),
                entry.get("lost").and_then(|lost| lost.as_u64()),
            ) else {
                continue;
            };
            if lost == 0 {
                continue;
            }
            out.push(UnstoredDeferral {
                task_id: task.to_string(),
                kind: kind.to_string(),
                marker: marker.to_string(),
                lost,
            });
        }
        out
    }

    fn load(dir: &std::path::Path) -> Result<Vec<UnstoredDeferral>, WeftonError> {
        let path = dir.join(LEDGER_FILE);
        let file = match std::fs::File::open(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(_) => return Err(io("ledger_read")),
        };
        // One open handle, bounded read: anything over the cap reads as
        // corrupt, and corrupt reads as empty until the next save.
        let mut bytes = Vec::new();
        use std::io::Read;
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| io("ledger_read"))?;
        if bytes.len() as u64 > MAX_BYTES {
            return Ok(Vec::new());
        }
        Ok(decode(&bytes))
    }

    fn save(dir: &std::path::Path, entries: &[UnstoredDeferral]) -> Result<(), WeftonError> {
        let keep = entries.len().saturating_sub(MAX_ENTRIES);
        let entries = &entries[keep..];
        let list: Vec<_> = entries
            .iter()
            .map(|entry| {
                serde_json::json!({"task": entry.task_id, "kind": entry.kind, "marker": entry.marker, "lost": entry.lost})
            })
            .collect();
        let value = serde_json::json!({"version": 1, "entries": list});
        super::replace_json(dir, LEDGER_FILE, &value).map_err(|_| io("ledger_write"))?;
        let _ = crate::st_audit_log::sync_directory(dir);
        Ok(())
    }

    pub(super) fn note(
        dir: &std::path::Path,
        task_id: &str,
        kind: &str,
        marker: &str,
    ) -> Result<u64, WeftonError> {
        let mut entries = load(dir)?;
        let mut lost = 1u64;
        if let Some(at) = entries.iter().position(|entry| entry.task_id == task_id) {
            let mut entry = entries.remove(at);
            if entry.marker == marker {
                lost = entry.lost.saturating_add(1);
            }
            entry.kind = kind.to_string();
            entry.marker = marker.to_string();
            entry.lost = lost;
            entries.push(entry);
        } else {
            entries.push(UnstoredDeferral {
                task_id: task_id.to_string(),
                kind: kind.to_string(),
                marker: marker.to_string(),
                lost,
            });
        }
        save(dir, &entries)?;
        Ok(lost)
    }

    pub(super) fn clear(dir: &std::path::Path, task_id: &str) -> Result<(), WeftonError> {
        let mut entries = load(dir)?;
        let before = entries.len();
        entries.retain(|entry| entry.task_id != task_id);
        if entries.len() == before {
            return Ok(());
        }
        if entries.is_empty() {
            match std::fs::remove_file(dir.join(LEDGER_FILE)) {
                Ok(()) => return Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(_) => return Err(io("ledger_remove")),
            }
        }
        save(dir, &entries)
    }

    pub(super) fn list(dir: &std::path::Path) -> Result<Vec<UnstoredDeferral>, WeftonError> {
        load(dir)
    }

    #[cfg(test)]
    #[test]
    fn recovery_ledger_sync_failure_keeps_the_count_and_removes_the_temp() {
        use wefton_state_ports::store::StorePort;

        let dir = tempfile::tempdir().unwrap();
        let store = super::open_file_store(super::FileStoreOptions {
            dir: dir.path().into(),
            lock_timeout: std::time::Duration::ZERO,
            max_cache_bytes: 0,
        });
        let note = || store.note_unstored_recovery_deferral("t", "part-join", "a");
        assert_eq!(note().unwrap(), 1);
        super::FAIL_JSON_SYNC.set(true);
        assert_eq!(note().unwrap_err(), io("ledger_write"));
        assert_eq!(dir.path().read_dir().unwrap().take(2).count(), 1);
        assert_eq!(store.unstored_recovery_deferrals().unwrap()[0].lost, 1);
        assert_eq!(note().unwrap(), 2);
    }

    #[cfg(test)]
    #[test]
    fn recovery_ledger_refuses_a_replaced_data_root() {
        use super::{FileStoreOptions, open_file_store, open_pinned_file_store};
        use crate::st_must_exist::{is_data_dir_gone, pin_data_dir};
        use wefton_state_ports::store::StorePort;

        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("data");
        let dir = root.join("projects/p1");
        std::fs::create_dir_all(&dir).unwrap();
        let options = FileStoreOptions {
            dir: dir.clone(),
            lock_timeout: std::time::Duration::ZERO,
            max_cache_bytes: 0,
        };
        let store = open_pinned_file_store(&pin_data_dir(&root).unwrap(), options.clone());
        store
            .note_unstored_recovery_deferral("old", "part-join", "a")
            .unwrap();
        std::fs::rename(&root, scratch.path().join("old")).unwrap();
        std::fs::create_dir_all(dir).unwrap();
        let replacement = open_file_store(options);
        replacement
            .note_unstored_recovery_deferral("new", "part-join", "b")
            .unwrap();

        assert!(is_data_dir_gone(
            &store.unstored_recovery_deferrals().unwrap_err()
        ));
        assert!(is_data_dir_gone(
            &store.clear_unstored_recovery_deferral("new").unwrap_err()
        ));
        assert!(is_data_dir_gone(
            &store
                .note_unstored_recovery_deferral("new", "part-join", "b")
                .unwrap_err()
        ));
        let rows = replacement.unstored_recovery_deferrals().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].lost, 1);
    }
}

fn deferred_storage() -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(
                "storage_not_in_first_release".to_string(),
            ),
        )]),
    }
}

pub fn default_read_cache_bytes() -> Result<u64, wefton_foundation::core_error::WeftonError> {
    Err(deferred_storage())
}

pub fn collection_file(
    _dir: &std::path::Path,
    _collection: &str,
) -> Result<std::path::PathBuf, wefton_foundation::core_error::WeftonError> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(
                "storage_not_in_first_release".to_string(),
            ),
        )]),
    })
}

/// One row that already broke a review "only one" constraint when the
/// schema step ran: the store opened all the same and recorded it here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewConstraintViolation {
    pub collection: String,
    pub id: String,
    pub violated: String,
}

/// The rows an old store already had against the review constraints when
/// it was opened. Empty for a healthy store, a missing database, or one
/// whose schema step has never run.
pub fn review_constraint_violations(
    dir: &std::path::Path,
) -> Result<Vec<ReviewConstraintViolation>, wefton_foundation::core_error::WeftonError> {
    let path = dir.join("wefton.db");
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let db =
        rusqlite::Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(sqlite_engine::sqlite_error)?;
    let has: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='review_constraint_violations')",
            [],
            |row| row.get(0),
        )
        .map_err(sqlite_engine::sqlite_error)?;
    if !has {
        return Ok(Vec::new());
    }
    let mut stmt = db
        .prepare("SELECT collection,id,violated FROM review_constraint_violations ORDER BY violated,collection,id")
        .map_err(sqlite_engine::sqlite_error)?;
    let rows = stmt
        .query_map([], |row| {
            Ok(ReviewConstraintViolation {
                collection: row.get(0)?,
                id: row.get(1)?,
                violated: row.get(2)?,
            })
        })
        .map_err(sqlite_engine::sqlite_error)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(sqlite_engine::sqlite_error)?);
    }
    Ok(out)
}

use wefton_state_ports::store::authority_reentry::{Level, LevelGuard};

fn in_locks_dir(path: &std::path::Path) -> bool {
    path.parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == "locks" || (cfg!(windows) && n.eq_ignore_ascii_case("locks")))
}

fn resolve_lock_path(path: &std::path::Path) -> std::path::PathBuf {
    use std::path::{Component, Path, PathBuf};
    if let Ok(real) = std::fs::canonicalize(path) {
        return real;
    }
    let clean = |p: &Path| {
        p.components().fold(PathBuf::new(), |mut acc, c| {
            match c {
                Component::ParentDir => {
                    acc.pop();
                }
                Component::CurDir => {}
                _ => acc.push(c.as_os_str()),
            }
            acc
        })
    };
    let norm = clean(path);
    let target = match std::fs::read_link(&norm) {
        Ok(t) => clean(&norm.parent().map_or(t.clone(), |p| p.join(&t))),
        Err(_) => norm,
    };
    target
        .parent()
        .and_then(|p| std::fs::canonicalize(p).ok())
        .and_then(|p| target.file_name().map(|n| p.join(n)))
        .unwrap_or(target)
}

fn rank(path: &std::path::Path) -> Option<Level> {
    let name = path.file_name()?.to_str()?;
    #[cfg(windows)]
    let folded = name.to_ascii_lowercase();
    #[cfg(windows)]
    let name = folded.as_str();
    let name = name.strip_suffix(".lock")?;
    match name {
        "effect-authorization" => Some(Level::Effect),
        "audit-obligations" => Some(Level::Barrier),
        "audit.log" | "audit.jsonl" => Some(Level::Audit),
        "project-memory" if !in_locks_dir(path) => None,
        _ if name.ends_with(".lease") && !in_locks_dir(path) => None,
        _ if name.starts_with("project-") => Some(Level::Project),
        _ if name.starts_with("lifecycle-stop-intent-") => Some(Level::StopIntent),
        _ if name.starts_with("lifecycle-") => Some(Level::Lifecycle),
        _ => None,
    }
}

pub struct FileLock {
    inner: LockHandle,
    _order: Option<LevelGuard>,
}

struct LockHandle {
    _lock_file: std::path::PathBuf,
    _token: String,
    shown: std::path::PathBuf,
    registered: bool,
    handle: std::sync::Mutex<Option<std::fs::File>>,
}

impl std::fmt::Debug for FileLock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileLock")
            .field("_lock_file", &self.inner._lock_file)
            .field("_token", &format_args!("<redacted>"))
            .finish()
    }
}

pub fn acquire_file_lock(
    _lock_file: &std::path::Path,
    _options: &wefton_state_ports::store::LockOptions,
) -> Result<crate::st_store::FileLock, wefton_foundation::core_error::WeftonError> {
    acquire_absolute(_lock_file, _options, false, None)
}

pub(crate) fn acquire_absolute(
    _lock_file: &std::path::Path,
    _options: &wefton_state_ports::store::LockOptions,
    audit: bool,
    permit: Option<WriterTry>,
) -> Result<FileLock, wefton_foundation::core_error::WeftonError> {
    use std::fs::OpenOptions;
    if !_lock_file.is_absolute() {
        return Err(lock_path::error(
            wefton_foundation::core_error::ErrorCode::InvalidInput,
            "lock_path_not_absolute",
        ));
    }
    let resolved = resolve_lock_path(_lock_file);
    let shown = resolved
        .file_name()
        .map(std::path::PathBuf::from)
        .unwrap_or_default();
    acquire_with(
        &resolved,
        audit,
        permit,
        &shown,
        _options,
        || {
            let mut options = OpenOptions::new();
            options.read(true).write(true).create(true).truncate(false);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            options
                .open(_lock_file)
                .map_err(|error| open_error(error, &shown))
        },
        |_| Ok(()),
    )
}

#[cfg(target_os = "linux")]
pub(crate) fn acquire_pinned_audit(
    root: &wefton_foundation::retention_dir::RetentionDir,
    path: &std::path::Path,
    name: &str,
    timeout: std::time::Duration,
) -> Result<FileLock, wefton_foundation::core_error::WeftonError> {
    let shown = std::path::Path::new(name);
    let timeout = if Level::Barrier.held() {
        std::time::Duration::ZERO
    } else {
        timeout
    };
    let options = wefton_state_ports::store::LockOptions {
        timeout,
        stale_after: std::time::Duration::from_secs(5),
    };
    acquire_with(
        path,
        true,
        None,
        shown,
        &options,
        || {
            root.lock_file(name).map_err(|error| {
                let mut refusal = lock_error_at("lock_open_failed", false, shown);
                refusal.message = error.to_string();
                OpenError::Refused(refusal)
            })
        },
        |_| Ok(()),
    )
}

enum OpenError {
    Retry,
    Refused(wefton_foundation::core_error::WeftonError),
}

fn open_error(error: std::io::Error, shown: &std::path::Path) -> OpenError {
    if lock_transient(&error) {
        OpenError::Retry
    } else {
        OpenError::Refused(lock_error_at("lock_open_failed", false, shown))
    }
}

fn acquire_with(
    path: &std::path::Path,
    audit: bool,
    permit: Option<WriterTry>,
    shown: &std::path::Path,
    options: &wefton_state_ports::store::LockOptions,
    mut open: impl FnMut() -> Result<std::fs::File, OpenError>,
    mut validate: impl FnMut(&std::fs::File) -> Result<(), wefton_foundation::core_error::WeftonError>,
) -> Result<FileLock, wefton_foundation::core_error::WeftonError> {
    use std::fs::TryLockError;
    use std::io::{Seek, SeekFrom, Write};
    if lock_registry::held_by_current_thread(path) {
        return Err(lock_error_at("lock_reentrant", false, shown));
    }
    let level = if audit {
        Some(Level::Audit)
    } else {
        rank(path)
    };
    if level.is_none() && Level::Writer.held() {
        return Err(lock_error_at("lock_order_violation", false, shown));
    }
    let order = level
        .map(|rank| {
            if permit.is_some() && options.timeout.is_zero() {
                rank.try_under_writer()
            } else {
                rank.acquire()
            }
        })
        .transpose()
        .map_err(|_| lock_error_at("lock_order_violation", false, shown))?;
    let started = std::time::Instant::now();
    let deadline = started
        .checked_add(options.timeout)
        .unwrap_or_else(|| started + std::time::Duration::from_secs(86_400));
    let mut backoff = wefton_foundation::bounded_backoff::BoundedBackoff::new(10, 100);
    let mut first_attempt = true;
    loop {
        if !first_attempt && started.elapsed() >= options.timeout {
            return Err(lock_error_at("lock_timeout", true, shown));
        }
        first_attempt = false;
        match open() {
            Ok(mut file) => match file.try_lock() {
                Ok(()) => {
                    validate(&file)?;
                    let mut random = [0_u8; 32];
                    getrandom::fill(&mut random)
                        .map_err(|_| lock_error_at("random_unavailable", false, shown))?;
                    let token: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
                    file.set_len(0)
                        .and_then(|()| file.seek(SeekFrom::Start(0)).map(|_| ()))
                        .and_then(|()| file.write_all(token.as_bytes()))
                        .and_then(|()| file.flush())
                        .map_err(|_| lock_error_at("lock_write_failed", false, shown))?;
                    lock_registry::insert(path);
                    return Ok(FileLock {
                        _order: order,
                        inner: LockHandle {
                            _lock_file: path.to_path_buf(),
                            _token: token,
                            shown: shown.to_path_buf(),
                            registered: true,
                            handle: std::sync::Mutex::new(Some(file)),
                        },
                    });
                }
                Err(TryLockError::WouldBlock) => {}
                Err(TryLockError::Error(error)) if lock_transient(&error) => {}
                Err(TryLockError::Error(_)) => {
                    return Err(lock_error_at("lock_failed", false, shown));
                }
            },
            Err(OpenError::Retry) => {}
            Err(OpenError::Refused(error)) => return Err(error),
        }
        let Some(remaining) = options.timeout.checked_sub(started.elapsed()) else {
            return Err(lock_error_at("lock_timeout", true, shown));
        };
        if remaining.is_zero() {
            return Err(lock_error_at("lock_timeout", true, shown));
        }
        if backoff
            .sleep_once(
                deadline,
                std::time::Instant::now(),
                false,
                std::thread::sleep,
            )
            .is_timed_out()
        {
            return Err(lock_error_at("lock_timeout", true, shown));
        }
    }
}

fn lock_error(reason: &str, retryable: bool) -> wefton_foundation::core_error::WeftonError {
    lock_error_at(reason, retryable, std::path::Path::new(""))
}

fn lock_error_at(
    reason: &str,
    retryable: bool,
    shown: &std::path::Path,
) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, wefton_error};
    let mut details = std::collections::BTreeMap::new();
    details.insert("reason".to_string(), JsonValue::String(reason.to_string()));
    details.insert("retryable".to_string(), JsonValue::Bool(retryable));
    if !shown.as_os_str().is_empty() && !shown.is_absolute() {
        let text = shown
            .components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/");
        details.insert("path".to_string(), JsonValue::String(text));
    }
    wefton_error(
        ErrorCode::IoError,
        "advisory lock failed",
        &details,
        &wefton_foundation::redact::held_value_registry(),
    )
}

fn lock_transient(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::PermissionDenied
        || matches!(error.raw_os_error(), Some(1 | 13 | 16 | 32 | 33))
}

#[cfg(test)]
thread_local! {
    static UNLOCK_FAILURE_FOR_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
pub(crate) fn set_unlock_failure_for_test(force: bool) {
    UNLOCK_FAILURE_FOR_TEST.with(|flag| flag.set(force));
}

#[cfg(test)]
fn unlock_failure_for_test() -> bool {
    UNLOCK_FAILURE_FOR_TEST.with(|flag| flag.get())
}

impl wefton_state_ports::store::AdvisoryLock for FileLock {
    fn touch(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.inner.touch()
    }
    fn release(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.inner.release_owned()
    }
    fn into_claim(
        mut self: Box<Self>,
    ) -> Result<
        Box<dyn wefton_state_ports::store::AdvisoryLock + Send>,
        wefton_foundation::core_error::WeftonError,
    > {
        if !self
            .inner
            ._lock_file
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| {
                let n = if cfg!(windows) {
                    std::borrow::Cow::Owned(n.to_ascii_lowercase())
                } else {
                    std::borrow::Cow::Borrowed(n)
                };
                n.starts_with("lifecycle-claim-") && n.ends_with(".lock")
            })
        {
            return Err(lock_error("lock_order_violation", false));
        }
        // Transfer only the OS resource. The acquiring thread drops L and ownership here.
        lock_registry::remove(&self.inner._lock_file);
        self.inner.registered = false;
        Ok(Box::new(self.inner))
    }
}

impl LockHandle {
    fn owned_file(
        &self,
        file: &mut std::fs::File,
    ) -> Result<bool, wefton_foundation::core_error::WeftonError> {
        use std::io::{Read, Seek, SeekFrom};
        let mut token = Vec::new();
        file.seek(SeekFrom::Start(0))
            .and_then(|_| file.read_to_end(&mut token))
            .map_err(|_| lock_error_at("lock_read_failed", false, &self.shown))?;
        Ok(token == self._token.as_bytes())
    }

    fn release_owned(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        use std::io::Write;
        let mut guard = self
            .handle
            .lock()
            .map_err(|_| lock_error_at("lock_poisoned", false, &self.shown))?;
        let Some(mut file) = guard.take() else {
            return Ok(());
        };
        if self.registered {
            lock_registry::remove(&self._lock_file);
        }
        let result = match self.owned_file(&mut file) {
            Ok(true) => file
                .set_len(0)
                .and_then(|()| file.flush())
                .map_err(|_| lock_error_at("lock_write_failed", false, &self.shown)),
            Ok(false) => Err(lock_error_at("lock_ownership_lost", false, &self.shown)),
            Err(error) => Err(error),
        };
        #[cfg(test)]
        let unlocked = if unlock_failure_for_test() {
            Err(lock_error_at("lock_unlock_failed", false, &self.shown))
        } else {
            file.unlock()
                .map_err(|_| lock_error_at("lock_unlock_failed", false, &self.shown))
        };
        #[cfg(not(test))]
        let unlocked = file
            .unlock()
            .map_err(|_| lock_error_at("lock_unlock_failed", false, &self.shown));
        result.and(unlocked)
    }
}

impl wefton_state_ports::store::AdvisoryLock for LockHandle {
    fn touch(&self) -> Result<(), wefton_foundation::core_error::WeftonError> {
        use std::io::{Seek, SeekFrom, Write};
        let mut guard = self
            .handle
            .lock()
            .map_err(|_| lock_error_at("lock_poisoned", false, &self.shown))?;
        let file = guard
            .as_mut()
            .ok_or_else(|| lock_error_at("lock_ownership_lost", false, &self.shown))?;
        if !self.owned_file(file)? {
            return Err(lock_error_at("lock_ownership_lost", false, &self.shown));
        }
        file.seek(SeekFrom::Start(0))
            .and_then(|_| file.write_all(self._token.as_bytes()))
            .and_then(|()| file.flush())
            .map_err(|_| lock_error_at("lock_write_failed", false, &self.shown))
    }
    fn release(self: Box<Self>) -> Result<(), wefton_foundation::core_error::WeftonError> {
        self.release_owned()
    }
}

impl Drop for LockHandle {
    fn drop(&mut self) {
        let _ = self.release_owned();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransientIoError {
    Eperm,
    Eacces,
    Ebusy,
}

pub fn transient_retry_max_attempts() -> Result<u32, wefton_foundation::core_error::WeftonError> {
    Err(deferred_storage())
}

pub fn transient_retry_backoff_step()
-> Result<std::time::Duration, wefton_foundation::core_error::WeftonError> {
    Err(deferred_storage())
}

pub fn retry_transient<T>(
    _op: &mut dyn FnMut() -> std::io::Result<T>,
) -> Result<T, wefton_foundation::core_error::WeftonError> {
    Err(deferred_storage())
}

pub fn rename_with_retry(
    _from: &std::path::Path,
    _to: &std::path::Path,
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(
                "storage_not_in_first_release".to_string(),
            ),
        )]),
    })
}

pub fn persist_atomically(
    _file: &std::path::Path,
    _bytes: &[u8],
) -> Result<(), wefton_foundation::core_error::WeftonError> {
    Err(wefton_foundation::core_error::WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Unsupported,
        message: "not supported in this release".to_string(),
        details: std::collections::BTreeMap::from([(
            "reason".to_string(),
            wefton_foundation::core_error::JsonValue::String(
                "storage_not_in_first_release".to_string(),
            ),
        )]),
    })
}

struct ProjectStoreNode {
    id: String,
    store: FileStore,
    next: std::sync::OnceLock<Box<ProjectStoreNode>>,
}

pub struct StorageStatePorts {
    projects: std::sync::OnceLock<Box<ProjectStoreNode>>,
    _store: crate::st_store::FileStore,
    _audit: crate::st_audit_log::AuditLog,
    _filesystem: Box<dyn wefton_state_ports::filesystem::FilesystemPort>,
    _credentials: Box<dyn wefton_state_ports::credentials::CredentialPort>,
}

pub fn storage_state_ports(
    _store: crate::st_store::FileStore,
    _audit: crate::st_audit_log::AuditLog,
    _filesystem: Box<dyn wefton_state_ports::filesystem::FilesystemPort>,
    _credentials: Box<dyn wefton_state_ports::credentials::CredentialPort>,
) -> crate::st_store::StorageStatePorts {
    let mut store = _store;
    store.audit = Some(_audit.clone());
    StorageStatePorts {
        projects: std::sync::OnceLock::new(),
        _store: store,
        _audit,
        _filesystem,
        _credentials,
    }
}

impl wefton_state_ports::store::StatePorts for StorageStatePorts {
    fn set_wake_note(&self, note: Option<WakeNote>) {
        if let Ok(mut slot) = self._store.wake.lock() {
            *slot = note;
        }
    }
    fn store(&self) -> &dyn wefton_state_ports::store::StorePort {
        &self._store
    }
    fn audit(&self) -> &dyn wefton_state_ports::audit::AuditPort {
        &self._audit
    }
    fn filesystem(&self) -> &dyn wefton_state_ports::filesystem::FilesystemPort {
        self._filesystem.as_ref()
    }
    fn credentials(&self) -> &dyn wefton_state_ports::credentials::CredentialPort {
        self._credentials.as_ref()
    }
    fn project_store(
        &self,
        _project_id: &str,
    ) -> Result<&dyn wefton_state_ports::store::StorePort, wefton_foundation::core_error::WeftonError>
    {
        use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
        use wefton_state_ports::store::StorePort;
        let not_found = || WeftonError {
            code: ErrorCode::NotFound,
            message: "project not found".to_string(),
            details: [("id".to_string(), JsonValue::String(_project_id.to_string()))].into(),
        };
        if wefton_foundation::core_ids::validate_id(_project_id).is_err()
            || self._store.get("projects", _project_id)?.is_none()
        {
            return Err(not_found());
        }

        // A pinned store serves a data root that must already exist; an
        // unpinned one keeps creating missing parents, as first use, setup
        // and restore need.
        let project_dir = self._store._options.dir.join("projects").join(_project_id);
        project_locks::ensure_locks_dir(self._store.must_exist_pin(), &project_dir)?;
        let mut slot = &self.projects;
        loop {
            let node = slot.get_or_init(|| {
                let mut options = self._store._options.clone();
                options.dir = options.dir.join("projects").join(_project_id);
                let mut store = match self._store.must_exist_pin() {
                    Some(pin) => open_pinned_file_store(pin, options),
                    None => open_file_store(options),
                };
                store.audit = Some(self._audit.clone());
                store.wake = self._store.wake.clone();
                store.wake_project = Some(_project_id.to_string());
                Box::new(ProjectStoreNode {
                    id: _project_id.to_string(),
                    store,
                    next: std::sync::OnceLock::new(),
                })
            });
            if node.id == _project_id {
                return Ok(&node.store);
            }
            slot = &node.next;
        }
    }

    fn project_store_cached(
        &self,
        _project_id: &str,
    ) -> Option<&dyn wefton_state_ports::store::StorePort> {
        // The node opened before, without touching the disk again: no
        // revalidation, no folder creation. A runner validated at its start
        // keeps serving from here while its folder is gone or unreachable;
        // the operations themselves fail gracefully instead of panicking.
        let mut slot = &self.projects;
        loop {
            let node = slot.get()?;
            if node.id == _project_id {
                return Some(&node.store);
            }
            slot = &node.next;
        }
    }
}

#[cfg(test)]
#[path = "store_lock_tests.rs"]
mod lock_tests;

#[cfg(test)]
mod wake_tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    use wefton_foundation::core_error::JsonValue;
    use wefton_state_ports::store::{
        AuditedChange, InsertRecord, StorePort, StoredRecord, VersionedPatch,
    };

    fn project_store(root: &std::path::Path) -> FileStore {
        let mut store = open_file_store(FileStoreOptions {
            dir: root.join("projects/p1"),
            lock_timeout: std::time::Duration::from_secs(2),
            max_cache_bytes: 0,
        });
        store.wake_project = Some("p1".into());
        store
    }

    fn fields(key: &str, value: &str) -> BTreeMap<String, JsonValue> {
        BTreeMap::from([(key.into(), JsonValue::String(value.into()))])
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn repeated_record_read_sees_a_stop_and_refuses_a_replaced_data_folder() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path().join("data");
        let dir = root.join("projects/p1");
        std::fs::create_dir_all(&dir).unwrap();
        let pin = crate::st_must_exist::pin_data_dir(&root).unwrap();
        let store = open_pinned_file_store(
            &pin,
            FileStoreOptions {
                dir: dir.clone(),
                lock_timeout: std::time::Duration::from_secs(2),
                max_cache_bytes: 0,
            },
        );
        let collection = "runner-control";
        store
            .insert(
                collection,
                &InsertRecord {
                    id: "p1".into(),
                    fields: fields("wanted", "run"),
                },
            )
            .unwrap();
        let _reads = store.hold_read_connection().unwrap();
        assert_eq!(
            store.get(collection, "p1").unwrap().unwrap().fields,
            fields("wanted", "run")
        );
        store
            .update(collection, "p1", None, &mut |row| {
                row.fields = fields("wanted", "stopped");
                Ok(None)
            })
            .unwrap();
        assert_eq!(
            store.get(collection, "p1").unwrap().unwrap().fields,
            fields("wanted", "stopped")
        );

        std::fs::rename(&root, scratch.path().join("moved")).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        assert!(crate::st_must_exist::is_data_dir_gone(
            &store.get(collection, "p1").unwrap_err()
        ));
        assert!(!dir.join("wefton.db").exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn repeated_reads_release_a_growing_wal() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("projects/p1");
        std::fs::create_dir_all(&dir).unwrap();
        let pin = crate::st_must_exist::pin_data_dir(root.path()).unwrap();
        let store = open_pinned_file_store(
            &pin,
            FileStoreOptions {
                dir: dir.clone(),
                lock_timeout: std::time::Duration::from_secs(2),
                max_cache_bytes: 0,
            },
        );
        let collection = "runner-control";
        store
            .insert(
                collection,
                &InsertRecord {
                    id: "p1".into(),
                    fields: fields("wanted", "run"),
                },
            )
            .unwrap();
        let _reads = store.hold_read_connection().unwrap();
        assert!(store.get(collection, "p1").unwrap().is_some());
        store
            .update(collection, "p1", None, &mut |row| {
                row.fields = fields("note", &"x".repeat(128 * 1024));
                Ok(None)
            })
            .unwrap();
        let wal = dir.join("wefton.db-wal");
        assert!(wal.metadata().unwrap().len() > 64 * 1024);
        std::thread::sleep(std::time::Duration::from_secs(1));
        assert!(store.get(collection, "p1").unwrap().is_some());
        assert!(wal.metadata().map(|meta| meta.len()).unwrap_or(0) <= 64 * 1024);
    }

    #[test]
    fn durable_queue_transitions_report_once_per_project() {
        let root = tempfile::tempdir().unwrap();
        let store = project_store(root.path());
        let notes = Arc::new(Mutex::new(Vec::new()));
        let observed = Arc::clone(&notes);
        *store.wake.lock().unwrap() = Some(Arc::new(move |project| {
            observed.lock().unwrap().push(project.to_string());
        }));
        let drain = || std::mem::take(&mut *notes.lock().unwrap());
        let write = |collection, id: &str, fields| {
            store.insert(
                collection,
                &InsertRecord {
                    id: id.into(),
                    fields,
                },
            )
        };
        let queued = fields("delivery_state", "QUEUED");
        write("messages", "new", queued.clone()).unwrap();
        assert_eq!(drain(), ["p1"]);
        assert!(write("messages", "new", queued.clone()).is_err());
        assert!(drain().is_empty());

        let failed = fields("delivery_state", "FAILED");
        write("messages", "retry", failed).unwrap();
        assert!(drain().is_empty());
        store
            .update("messages", "retry", None, &mut |row| {
                row.fields = queued.clone();
                Ok(None)
            })
            .unwrap();
        assert_eq!(drain(), ["p1"]);

        for id in ["resume1", "resume2"] {
            write(
                "agents",
                id,
                BTreeMap::from([("paused".into(), JsonValue::Bool(true))]),
            )
            .unwrap();
        }
        assert!(drain().is_empty());
        let patches = ["resume1", "resume2"].map(|id| VersionedPatch {
            id: id.into(),
            version: 1,
            patch: BTreeMap::from([("paused".into(), JsonValue::Bool(false))]),
        });
        store.update_many("agents", &patches).unwrap();
        assert_eq!(drain(), ["p1"]);
        assert!(store.update_many("agents", &patches).is_err());
        assert!(drain().is_empty());

        let queued_dispatch = fields(
            "payload",
            r#"{"dispatch":{"phase":"queued","project":"p1"}}"#,
        );
        let dispatch = write(
            "stall-dispatches",
            "dispatch",
            fields("payload", r#"{"dispatch":{"phase":"running"}}"#),
        )
        .unwrap()
        .value;
        let batch = [
            AuditedChange::Replace {
                collection: "stall-dispatches".into(),
                record: StoredRecord {
                    fields: queued_dispatch,
                    ..dispatch
                },
            },
            AuditedChange::Insert {
                collection: "runs".into(),
                record: InsertRecord {
                    id: "run".into(),
                    fields: fields("status", "queued"),
                },
            },
            AuditedChange::Insert {
                collection: "runner-alerts".into(),
                record: InsertRecord {
                    id: "alert".into(),
                    fields: BTreeMap::new(),
                },
            },
        ];
        store.commit_batch(&batch).unwrap();
        assert_eq!(drain(), ["p1"]);
        assert!(store.commit_batch(&batch).is_err());
        assert!(drain().is_empty());
    }

    #[test]
    fn update_guard_reads_inside_the_project_writer() {
        let root = tempfile::tempdir().unwrap();
        let store = project_store(root.path());
        for (collection, id) in [("runner-control", "p1"), ("messages", "waiting")] {
            store
                .insert(
                    collection,
                    &InsertRecord {
                        id: id.into(),
                        fields: fields("state", "test"),
                    },
                )
                .unwrap();
        }
        store
            .update_with_snapshot("runner-control", "p1", 1, &mut |row, snapshot| {
                let messages = snapshot.list("messages", &|_| true)?;
                assert_eq!(messages[0].id, "waiting");
                assert_eq!(snapshot.get("runner-control", "p1")?.as_ref(), Some(&*row));
                row.fields = fields("state", "updated");
                Ok(None)
            })
            .unwrap();
        assert_eq!(
            store.get("runner-control", "p1").unwrap().unwrap().fields,
            fields("state", "updated")
        );
    }
}
