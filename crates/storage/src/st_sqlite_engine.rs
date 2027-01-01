use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::{
    Connection, Error, ErrorCode as SqliteCode, OpenFlags, Transaction, TransactionBehavior, params,
};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue, WeftonError};

pub(super) const SCHEMA_VERSION: i64 = 6;

/// Body fields the SQL schema reads: unique indexes and triggers below are built on
/// these JSON paths, so from the release on the names are frozen. A rename would leave
/// the indexes holding NULLs and the "only one" rules silently unenforced; the
/// `indexed_body_fields_are_written_and_enforced` test fails when a record writer stops
/// writing one. The test owns this list; production only owns the SQL below.
#[cfg(test)]
pub(crate) const INDEXED_BODY_FIELDS: &[&str] = &[
    "task",
    "revision",
    "part",
    "reviewer",
    "request",
    "requestId",
    "requestMessageId",
    "project_id",
    "idempotency_key",
];

fn error(code: ErrorCode, message: &str, reason: &str) -> WeftonError {
    WeftonError {
        code,
        message: message.to_string(),
        details: BTreeMap::from([("reason".to_string(), JsonValue::String(reason.to_string()))]),
    }
}

/// A database made by a newer wefton is refused in one clear sentence on
/// both open paths; the `schema_too_new` reason stays the stable contract.
pub(crate) fn too_new() -> WeftonError {
    error(
        ErrorCode::IoError,
        "This data was made by a newer wefton and cannot be opened here; update wefton to open it. / 此資料由較新的 wefton 建立，無法在此開啟；請更新 wefton 後再開啟。",
        "schema_too_new",
    )
}

/// One command's share of waiting: every SQLite step retries a held lock
/// until this deadline, never past it. Copy it down, never extend it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Budget {
    start: Instant,
    deadline: Instant,
}

impl Budget {
    pub(crate) fn new(timeout: Duration) -> Self {
        let start = Instant::now();
        Self {
            start,
            deadline: start + effective_timeout(timeout),
        }
    }

    /// A single look that must not wait: one attempt, reported with the
    /// command's own elapsed waiting.
    pub(crate) fn probe(&self) -> Self {
        Self {
            start: self.start,
            deadline: Instant::now(),
        }
    }

    pub(crate) fn remaining(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    pub(crate) fn elapsed(&self) -> Duration {
        self.start.elapsed()
    }

    pub(crate) fn expired(&self) -> bool {
        Instant::now() >= self.deadline
    }
}

/// How long a command may wait today: unchanged, only subdivided by the
/// retries below. A barrier or a disabled wait means no waiting at all.
pub(crate) fn effective_timeout(timeout: Duration) -> Duration {
    if Level::Barrier.held() || wefton_state_ports::store::lock_wait_disabled() {
        Duration::ZERO
    } else {
        wefton_state_ports::store::record_retry_timeout(timeout)
    }
}

/// Extended SQLite result codes that only mean somebody else holds the
/// database, never a broken disk: BUSY (5) with every extended code and
/// LOCKED (6) with every extended code (shared-cache table locks).
/// Contention is exactly what SQLite itself retries: the btree retry loop
/// only repeats `(rc&0xFF)==SQLITE_BUSY`, and the unix VFS maps every
/// contention errno (EACCES, EAGAIN, ETIMEDOUT, EBUSY, EINTR, ENOLCK) to
/// SQLITE_BUSY via `sqliteErrorFromPosixError`.
/// No SQLITE_IOERR_* is busy-like: the VFS returns those only for other
/// errnos or internal failures, so each must surface as a real storage
/// I/O failure with its codes instead of retrying as contention:
/// UNLOCK (2058), RDLOCK (2314), BLOCKED (2826), CHECKRESERVEDLOCK (3594)
/// and LOCK (3850) from failed lock primitives (RDLOCK's own comment
/// warns that returning SQLITE_BUSY there "would confuse the upper
/// layer"); SHMOPEN (4618) from a failed ftruncate of the -shm file in
/// `unixLockSharedMemory` (lock contention there returns SQLITE_BUSY);
/// SHMSIZE (4874) from extending the -shm file; SHMLOCK (5130) only for
/// never-opened shared memory (`pShm==0`, a NEVER() guard — real shm lock
/// contention returns SQLITE_BUSY via `unixShmSystemLock`); SHMMAP (5386)
/// from a failed -shm mapping.
fn busy_like_code(extended: i32) -> bool {
    matches!(extended & 0xff, 5 | 6)
}

fn extended_of(source: &Error) -> Option<i32> {
    match source {
        Error::SqliteFailure(cause, _) => Some(cause.extended_code),
        Error::SqlInputError { error, .. } => Some(error.extended_code),
        _ => None,
    }
}

/// Whether a raw SQLite answer only means the database is busy.
pub(crate) fn transient_busy(source: &Error) -> bool {
    extended_of(source).is_some_and(busy_like_code)
}

/// Whether a mapped error only means the database was busy: the
/// `lock_timeout` reason together with a busy-like SQLite code. File-lock
/// waits share the reason but carry no SQLite code and never match.
pub fn transient_busy_error(error: &WeftonError) -> bool {
    if !matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == "lock_timeout")
    {
        return false;
    }
    matches!(error.details.get("sqlite_extended_code"), Some(JsonValue::Number(code)) if code.as_i64().is_some_and(|code| busy_like_code(code as i32)))
}

fn busy_message(waited: Duration) -> String {
    let secs = waited.as_secs();
    let unit = if secs == 1 { "second" } else { "seconds" };
    format!(
        "database is busy (waited {secs} {unit}); try again, and if it stays busy check for another program on the same data folder / 資料庫忙碌中（已等候 {secs} 秒）；請重試，若持續忙碌請檢查是否有另一個程式正在使用相同的資料夾"
    )
}

/// A wait that ran out: what to do next, in both languages, with the time
/// waited. It keeps the `lock_timeout` reason so every wait-it-out path
/// still recognizes it, and the SQLite codes so the next report names them.
pub(crate) fn busy_error(waited: Duration, source: &Error) -> WeftonError {
    let extended = extended_of(source).unwrap_or(-1);
    let mut failure = error(ErrorCode::IoError, &busy_message(waited), "lock_timeout");
    let number = |n: i32| JsonValue::Number(JsonNumber::from_i64(n.into()));
    failure.details.extend([
        ("retryable".into(), JsonValue::Bool(true)),
        (
            "waited_secs".into(),
            JsonValue::Number(JsonNumber::Unsigned(waited.as_secs())),
        ),
        ("sqlite_primary_code".into(), number(extended & 0xff)),
        ("sqlite_extended_code".into(), number(extended)),
        (
            "sqlite_description".into(),
            JsonValue::String(rusqlite::ffi::code_to_str(extended).into()),
        ),
    ]);
    failure
}

pub(crate) fn sqlite_error(source: Error) -> WeftonError {
    sqlite_error_after(source, Duration::ZERO)
}

/// Maps a store `io::Error`: a full disk keeps the shared sentence and reason.
fn store_io_error(cause: std::io::Error, reason: &str) -> WeftonError {
    wefton_foundation::disk_full::from_io(&cause)
        .unwrap_or_else(|| error(ErrorCode::IoError, "storage I/O failed", reason))
}

/// Maps a raw SQLite answer, naming the time already spent waiting when the
/// caller retried a busy database. A busy answer never reports
/// "storage I/O failed"; SQLITE_FULL is named by its code.
pub(crate) fn sqlite_error_after(source: Error, waited: Duration) -> WeftonError {
    if transient_busy(&source) {
        return busy_error(waited, &source);
    }
    // SQLITE_FULL is primary code 13. Name it by that code, never by the
    // English words SQLite happens to attach.
    let full = match &source {
        Error::SqliteFailure(cause, _) | Error::SqlInputError { error: cause, .. } => {
            cause.extended_code & 0xff == 13
        }
        _ => false,
    };
    let mut failure = if full {
        // SQLite also returns FULL at max_page_count. Keep the reason
        // used by space recovery, but do not claim to know which limit hit.
        error(
            ErrorCode::IoError,
            "the disk is full or the database reached its page limit. Check free space and the database size limit, then try again / 磁碟已滿或資料庫已達頁數上限，請檢查可用空間及資料庫大小限制後再試",
            wefton_foundation::disk_full::FULL_REASON,
        )
    } else {
        error(ErrorCode::IoError, "storage I/O failed", "sqlite_error")
    };
    // SQLite's message may contain SQL, identifiers or paths. Only retain
    // fixed engine descriptions and explicitly recognized schema errors.
    let (cause, description) = match &source {
        Error::SqliteFailure(cause, message) => (cause, message.as_deref()),
        Error::SqlInputError { error, msg, .. } => (error, Some(msg.as_str())),
        _ => return failure,
    };
    let description = match description {
        Some(text @ ("no such table: records" | "no such table: pending_sources")) => text,
        _ => rusqlite::ffi::code_to_str(cause.extended_code),
    };
    let number = |n: i32| {
        JsonValue::Number(wefton_foundation::core_error::JsonNumber::from_i64(
            n.into(),
        ))
    };
    failure.details.extend([
        (
            "sqlite_primary_code".into(),
            number(cause.extended_code & 0xff),
        ),
        ("sqlite_extended_code".into(), number(cause.extended_code)),
        (
            "sqlite_description".into(),
            JsonValue::String(description.into()),
        ),
    ]);
    failure
}

pub(super) fn with_sqlite_details(mut failure: WeftonError, cause: WeftonError) -> WeftonError {
    failure.details.extend(
        cause
            .details
            .into_iter()
            .filter(|(name, _)| name.starts_with("sqlite_")),
    );
    failure
}

/// Sleeps between busy retries without passing the deadline.
fn pause_before_retry(budget: Budget) {
    let remaining = budget.remaining();
    if !remaining.is_zero() {
        std::thread::sleep(remaining.min(Duration::from_millis(5)));
    }
}

/// Runs one raw SQLite step again while it reports a held lock, until the
/// budget ends. Anything else (including a real disk error) returns at once.
/// The caller maps the final error with the time waited.
pub(crate) fn retry_busy<T>(
    budget: Budget,
    mut step: impl FnMut() -> Result<T, Error>,
) -> Result<T, Error> {
    loop {
        match step() {
            Err(error) if transient_busy(&error) && !budget.expired() => {
                pause_before_retry(budget);
            }
            result => return result,
        }
    }
}

/// A mapped busy error stamped with the time really waited: the steps
/// inside a retry map SQLite answers with zero elapsed, so the final
/// answer leaving any retry loop carries the loop's own elapsed time, in
/// the message of both languages and in `waited_secs`. Anything else
/// passes through unchanged.
pub(crate) fn refresh_busy_wait(error: WeftonError, waited: Duration) -> WeftonError {
    if !transient_busy_error(&error) {
        return error;
    }
    let mut error = error;
    error.message = busy_message(waited);
    error.details.insert(
        "waited_secs".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(waited.as_secs())),
    );
    error
}

/// Runs one mapped step again while it reports a held lock, until the
/// budget ends. Only SQLite busy errors qualify: file-lock waits and real
/// failures return at once. The final busy answer carries the time really
/// waited.
pub(crate) fn retry_while_busy<T>(
    budget: Budget,
    mut step: impl FnMut() -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    loop {
        match step() {
            Err(error) if transient_busy_error(&error) && !budget.expired() => {
                pause_before_retry(budget);
            }
            result => return result.map_err(|error| refresh_busy_wait(error, budget.elapsed())),
        }
    }
}

fn version(db: &Connection) -> rusqlite::Result<i64> {
    db.pragma_query_value(None, "user_version", |row| row.get(0))
}

pub(super) fn schema(db: &Connection) -> rusqlite::Result<Option<i64>> {
    let v = version(db)?;
    if v != 0 {
        return Ok(Some(v));
    }
    if db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table')",
        [],
        |r| r.get::<_, bool>(0),
    )? {
        return version(db).map(Some);
    }
    Ok(None)
}

// SQLite cannot lock a file before it exists, or run VACUUM or change
// journal mode inside BEGIN IMMEDIATE. Cover those gaps with a per-database
// publication lock. Creating writer opens take it before inspecting the database.
pub(crate) fn publication(
    dir: &Path,
    file: &str,
    timeout: Duration,
    pin: Option<&crate::st_must_exist::DataDirPin>,
) -> Result<super::FileLock, WeftonError> {
    // Publication lock files only, never sqlite writes; pinned when the open is.
    let store = match pin {
        Some(pin) => super::open_pinned_file_store(
            pin,
            super::FileStoreOptions {
                dir: dir.to_owned(),
                lock_timeout: timeout,
                max_cache_bytes: 0,
            },
        ),
        None => super::open_file_store(super::FileStoreOptions {
            dir: dir.to_owned(),
            lock_timeout: timeout,
            max_cache_bytes: 0,
        }),
    };
    super::lock_path::acquire(
        &store,
        Path::new(&format!("{file}.init.lock")),
        &wefton_state_ports::store::LockOptions {
            timeout,
            ..wefton_state_ports::store::default_lock_options()
        },
    )
}

fn creator_active(path: &Path, budget: Budget) -> Result<bool, WeftonError> {
    let mut _init = None;
    if let Some(dir) = path.parent() {
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::custom_flags(
            &mut opts,
            libc::O_NOFOLLOW | libc::O_NONBLOCK,
        );
        match opts.open(dir.join("wefton.db.init.lock")) {
            Ok(file) => match file.try_lock_shared() {
                Ok(()) => _init = Some(file),
                Err(std::fs::TryLockError::WouldBlock) => return Ok(true),
                Err(_) => {}
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(store_io_error(e, "sqlite_open_failed"));
            }
        }
    }
    // Read-only probe: the lock above already named a creating wefton, so a held
    // database lock here only means another writer is mid-commit (whose schema
    // exists), and a visible schema means the creator just committed. Either
    // way the waiter keeps polling; only a quiet schema-less file proves no one
    // will create it. This probe never writes and takes no write lock.
    let probe = match Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    ) {
        Ok(db) => db,
        Err(e)
            if matches!(
                e.sqlite_error_code(),
                Some(SqliteCode::ReadOnly | SqliteCode::CannotOpen)
            ) =>
        {
            return Ok(false);
        }
        Err(e) => return Err(sqlite_error(e)),
    };
    probe.busy_timeout(Duration::ZERO).map_err(sqlite_error)?;
    // One look only.
    match schema(&probe) {
        Ok(found) => Ok(found.is_some()),
        Err(e) if transient_busy(&e) => Ok(true),
        Err(e) => Err(sqlite_error_after(e, budget.elapsed())),
    }
}

pub(crate) fn wait_for_schema(
    db: &Connection,
    path: &Path,
    timeout: Duration,
) -> Result<i64, WeftonError> {
    let budget = Budget::new(timeout);
    // Poll outside a transaction, so every query sees the latest schema.
    db.busy_timeout(Duration::ZERO).map_err(sqlite_error)?;
    let mut probed = false;
    loop {
        match schema(db) {
            Ok(None) if !probed => {
                if !creator_active(path, budget)? {
                    return Err(error(
                        ErrorCode::IoError,
                        "database not initialized",
                        "database_not_initialized",
                    ));
                }
                probed = true;
            }
            Ok(Some(v)) => {
                db.busy_timeout(budget.remaining()).map_err(sqlite_error)?;
                return Ok(v);
            }
            Err(error) if !transient_busy(&error) => {
                return Err(sqlite_error_after(error, budget.elapsed()));
            }
            _ => {
                // Busy, or a schema the creator has not published yet: poll
                // again while the budget lasts.
            }
        }
        if budget.expired() {
            // One last look to name the code on the way out.
            return Err(match schema(db) {
                Err(error) => sqlite_error_after(error, budget.elapsed()),
                Ok(_) => busy_error(
                    budget.elapsed(),
                    &Error::SqliteFailure(
                        rusqlite::ffi::Error::new(5),
                        Some("database is locked".to_string()),
                    ),
                ),
            });
        }
        pause_before_retry(budget);
    }
}

fn create_owner_only_dir_all(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

fn secure_sqlite_file(path: &Path, create_missing: bool) -> Result<(), WeftonError> {
    let fail = |e: std::io::Error| store_io_error(e, "sqlite_open_failed");
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        if !path.exists() {
            if !create_missing {
                return Ok(());
            }
            let mut options = std::fs::OpenOptions::new();
            options.write(true).create(true).truncate(false);
            options.mode(0o600);
            options.open(path).map_err(fail)?;
        }
        let vanished = |error: &std::io::Error| {
            !create_missing && error.kind() == std::io::ErrorKind::NotFound
        };
        let mode = match std::fs::metadata(path) {
            Ok(metadata) => metadata.permissions().mode(),
            Err(error) if vanished(&error) => return Ok(()),
            Err(error) => return Err(fail(error)),
        };
        if mode & 0o077 != 0
            && let Err(error) =
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & !0o077))
        {
            if vanished(&error) {
                return Ok(());
            }
            return Err(fail(error));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        if create_missing {
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)
                .map_err(fail)?;
        }
        Ok(())
    }
}

/// Create the two review "only one" constraints in the schema step, once.
/// An old store that already breaks one still opens: its violating rows are
/// recorded in `review_constraint_violations` (which `doctor` reports) and
/// the unenforceable unique index is skipped, while the triggers still gate
/// every new write. Rows with a missing key never violate a unique index,
/// so only fully-keyed duplicates are recorded.
fn ensure_review_constraints(tx: &Transaction) -> Result<(), WeftonError> {
    let now_ns: i64 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos().min(u128::from(i64::MAX as u64)) as i64)
        .unwrap_or(0);
    // An unreadable body reads as no key: it breaks no rule here and must
    // not keep the whole store from opening.
    let guarded = |sql: &str| {
        sql.replace(
            "json_extract(body,",
            "json_extract(CASE WHEN json_valid(body) THEN body END,",
        )
    };
    let delivery = tx
        .execute(
            &guarded("INSERT OR IGNORE INTO review_constraint_violations(collection,id,violated,detected_ns) \
             SELECT 'review-outbox',id,'review_delivery',?1 FROM records WHERE collection='review-outbox' \
             AND (json_extract(body,'$.task'),json_extract(body,'$.revision'),json_extract(body,'$.part'),json_extract(body,'$.reviewer'),json_extract(body,'$.request')) IN \
             (SELECT json_extract(body,'$.task'),json_extract(body,'$.revision'),json_extract(body,'$.part'),json_extract(body,'$.reviewer'),json_extract(body,'$.request') \
             FROM records WHERE collection='review-outbox' \
             AND json_extract(body,'$.task') IS NOT NULL AND json_extract(body,'$.revision') IS NOT NULL \
             AND json_extract(body,'$.part') IS NOT NULL AND json_extract(body,'$.reviewer') IS NOT NULL \
             AND json_extract(body,'$.request') IS NOT NULL GROUP BY 1,2,3,4,5 HAVING count(*)>1)"),
            params![now_ns],
        )
        .map_err(sqlite_error)?;
    if delivery == 0 {
        tx.execute_batch(&guarded("CREATE UNIQUE INDEX IF NOT EXISTS review_delivery ON records(json_extract(body,'$.task'),json_extract(body,'$.revision'),json_extract(body,'$.part'),json_extract(body,'$.reviewer'),json_extract(body,'$.request')) WHERE collection='review-outbox';"))
            .map_err(sqlite_error)?;
    }
    let runs = tx
        .execute(
            &guarded("INSERT OR IGNORE INTO review_constraint_violations(collection,id,violated,detected_ns) \
             SELECT 'runs',id,'review_request_run',?1 FROM records WHERE collection='runs' \
             AND (json_extract(body,'$.requestId') LIKE 'review:%' OR json_extract(body,'$.requestId') LIKE 'review-part:%') \
             AND json_extract(body,'$.requestMessageId') IN \
             (SELECT json_extract(body,'$.requestMessageId') FROM records WHERE collection='runs' \
             AND (json_extract(body,'$.requestId') LIKE 'review:%' OR json_extract(body,'$.requestId') LIKE 'review-part:%') \
             AND json_extract(body,'$.requestMessageId') IS NOT NULL GROUP BY 1 HAVING count(*)>1)"),
            params![now_ns],
        )
        .map_err(sqlite_error)?;
    if runs == 0 {
        tx.execute_batch(&guarded("CREATE UNIQUE INDEX IF NOT EXISTS review_request_run ON records(json_extract(body,'$.requestMessageId')) WHERE collection='runs' AND (json_extract(body,'$.requestId') LIKE 'review:%' OR json_extract(body,'$.requestId') LIKE 'review-part:%');"))
            .map_err(sqlite_error)?;
    }
    tx.execute_batch(&guarded("CREATE TRIGGER IF NOT EXISTS unique_review_wake BEFORE INSERT ON records WHEN NEW.collection='runs' AND EXISTS(SELECT 1 FROM records WHERE collection='review-outbox' AND id=json_extract(NEW.body,'$.requestMessageId')) AND EXISTS(SELECT 1 FROM records WHERE collection='runs' AND json_extract(body,'$.requestMessageId')=json_extract(NEW.body,'$.requestMessageId')) BEGIN SELECT RAISE(ABORT,'duplicate review run'); END;\n        CREATE TRIGGER IF NOT EXISTS unique_review_rebind BEFORE UPDATE OF body,collection ON records WHEN NEW.collection='runs' AND EXISTS(SELECT 1 FROM records WHERE collection='review-outbox' AND id=json_extract(NEW.body,'$.requestMessageId')) AND EXISTS(SELECT 1 FROM records WHERE collection='runs' AND id!=OLD.id AND json_extract(body,'$.requestMessageId')=json_extract(NEW.body,'$.requestMessageId')) BEGIN SELECT RAISE(ABORT,'duplicate review run'); END;"))
        .map_err(sqlite_error)?;
    Ok(())
}

/// Raise a counter that an older store left below its largest message, once:
/// sends trust the counter row alone, so a low one would give a number twice.
fn raise_message_counters(tx: &Transaction) -> Result<(), WeftonError> {
    tx.execute_batch(
        "WITH top(project,seq) AS MATERIALIZED (
             SELECT json_extract(CASE WHEN json_valid(body) THEN body END,'$.project_id'),
                    max(json_extract(CASE WHEN json_valid(body) THEN body END,'$.seq'))
             FROM records WHERE collection IN ('messages','messages-archive') GROUP BY 1)
         UPDATE records SET version=version+1, body=json_set(body,'$.seq',top.seq)
         FROM top WHERE records.collection='message-sequences' AND records.id=top.project
             AND CASE WHEN json_valid(records.body)
                 THEN top.seq > coalesce(json_extract(records.body,'$.seq'),0) END;",
    )
    .map_err(sqlite_error)
}

/// The store database file below its directory. The only other live database file
/// is `library.db`; both open for writing through [`open_inner`] and nothing else.
const STORE_FILE: &str = "wefton.db";

/// Opens the store database below `dir` for writing, creating missing parents as
/// needed. Only first use, setup and restore open those; every other open below
/// the data folder goes through [`open_pinned`]. Every write open reads the store
/// marks and refuses below the write minimum, whether or not it creates.
pub(crate) fn open(
    dir: &Path,
    timeout: Duration,
    create: bool,
) -> Result<Option<Connection>, WeftonError> {
    open_inner(dir, STORE_FILE, timeout, create, None)
}

/// [`open`] below the pinned data root: the pin is checked first, and the
/// folder is created through it, never remaking a gone root (see
/// [`crate::st_must_exist`]). This is the one way to open a database below
/// the data folder for a process that did not start with an empty one.
pub(crate) fn open_pinned(
    dir: &Path,
    timeout: Duration,
    create: bool,
    pin: &crate::st_must_exist::DataDirPin,
) -> Result<Option<Connection>, WeftonError> {
    open_inner(dir, STORE_FILE, timeout, create, Some(pin))
}

/// Opens a database below `dir` for reading only: the pin is checked first when
/// given, then the read-only open with its read minimum. Reads never meet the
/// write minimum, so a store a newer wefton may write stays readable here.
pub(crate) fn open_read(dir: &Path, timeout: Duration) -> Result<Option<Connection>, WeftonError> {
    open_readonly(dir, timeout, false)
}

/// [`open_read`] below the pinned data root.
pub(crate) fn open_read_pinned(
    dir: &Path,
    timeout: Duration,
    pin: &crate::st_must_exist::DataDirPin,
) -> Result<Option<Connection>, WeftonError> {
    pin.check()?;
    open_readonly(dir, timeout, false)
}

/// The one way to open a live database file for writing, store or library: the
/// only read/write open of a live file in the product. It reads the store marks
/// and refuses below the write minimum; `create` only decides file creation,
/// never the gate. The store file also migrates here; any other file only gains
/// its marks.
pub(crate) fn open_inner(
    dir: &Path,
    file: &str,
    timeout: Duration,
    create: bool,
    pin: Option<&crate::st_must_exist::DataDirPin>,
) -> Result<Option<Connection>, WeftonError> {
    // A full disk gives the reserve up for one more try; a good open makes
    // the reserve again when roomy. Stores only: anything else rides on the
    // room the store opens free.
    let budget = Budget::new(timeout);
    let is_store = file == STORE_FILE;
    if is_store {
        if let Some(pin) = pin {
            pin.check()?;
        }
        // Below the full line already, spend before trying: commits cannot
        // retry, so the room must stand before they run.
        super::disk_reserve::spend_when_low(dir);
    }
    match open_inner_once(dir, file, budget.remaining(), create, pin) {
        Err(error) => {
            if super::disk_reserve::released_for_retry(dir, is_store, &error) {
                open_inner_once(dir, file, budget.remaining(), create, pin)
            } else {
                Err(error)
            }
        }
        ok => {
            if is_store && matches!(ok, Ok(Some(_))) {
                super::disk_reserve::ensure_store(dir);
            }
            ok
        }
    }
}

fn open_inner_once(
    dir: &Path,
    file: &str,
    timeout: Duration,
    create: bool,
    pin: Option<&crate::st_must_exist::DataDirPin>,
) -> Result<Option<Connection>, WeftonError> {
    if let Some(pin) = pin {
        pin.check()?;
    }
    let budget = Budget::new(timeout);
    let remaining = move || budget.remaining();
    ensure_no_writer()?;
    let is_store = file == STORE_FILE;
    let path = dir.join(file);
    let sidecars = [
        path.clone(),
        dir.join(format!("{file}-wal")),
        dir.join(format!("{file}-shm")),
    ];
    let mut publishing = None;
    if !create
        && !path
            .try_exists()
            .map_err(|e| store_io_error(e, "sqlite_open_failed"))?
    {
        return Ok(None);
    }
    if create {
        if let Some(pin) = pin {
            pin.create_below(dir)?;
        } else {
            create_owner_only_dir_all(dir).map_err(|e| store_io_error(e, "sqlite_open_failed"))?;
        }
        // Decide and perform journal maintenance under one cross-process lock.
        // Competing openers must not hold SQLite connections while the winner
        // changes journal mode: those connections can prevent its exclusive lock.
        publishing = Some(publication(dir, file, remaining(), pin)?);
        for name in &sidecars {
            secure_sqlite_file(name, name == &sidecars[0])?;
        }
    }
    for name in &sidecars {
        secure_sqlite_file(name, false)?;
    }
    // Opening itself can meet a held lock (a hot journal next door).
    let mut db = retry_busy(budget, || open_write_connection(&path, create))
        .map_err(|error| sqlite_error_after(error, budget.elapsed()))?;
    if create {
        // SQLite can invoke the busy handler independently for every
        // statement. All calls, including schema commit, share this clock.
        // Answers the handler never sees (a lock the VFS reports as an I/O
        // error, a table lock) are tried again by the loops below.
        db.busy_handler(Some(move |attempt: i32| {
            let left = remaining();
            if left.is_zero() {
                return false;
            }
            std::thread::sleep(left.min(Duration::from_millis(1 + attempt.min(4) as u64)));
            !remaining().is_zero()
        }))
        .map_err(sqlite_error)?;
    }
    // Only the store file carries versions and migrates; any other file has no
    // version scheme and only gains its marks below.
    let version = if !is_store {
        0
    } else if create {
        // Publication is already held, so concurrent migrations cannot
        // observe the same missing column before either one adds it.
        retry_busy(budget, || version(&db))
            .map_err(|error| sqlite_error_after(error, budget.elapsed()))?
    } else {
        wait_for_schema(&db, &path, remaining())?
    };
    if is_store && version > SCHEMA_VERSION && !super::sqlite_migrate::has_marks_table(&db, budget)?
    {
        // A later format without its marks table proves nothing about old reads.
        return Err(too_new());
    }
    if is_store && version < 0 {
        return Err(error(
            ErrorCode::IoError,
            "storage I/O failed",
            "schema_corrupt",
        ));
    }
    // The content format, read before any version refusal: a store a newer wefton
    // may read but this one may not write stays readable and refuses writes with
    // the copy that the step left beside it; a store even the read needs a newer
    // wefton for is refused like a newer schema. A later format that stays
    // readable names a read minimum this program meets, and opens here.
    // Keep the early answer for an already-incompatible store. A successful
    // open conveys no write authority: begin_write checks again under the lock.
    check_write_format(&db, budget)?;
    let journal_change = create
        && !retry_busy(budget, || {
            db.pragma_query_value(None, "journal_mode", |row| row.get::<_, String>(0))
        })
        .map_err(|error| sqlite_error_after(error, budget.elapsed()))?
        .eq_ignore_ascii_case("wal");
    let vacuum_change = create
        && is_store
        && version <= SCHEMA_VERSION
        && retry_busy(budget, || {
            db.pragma_query_value(None, "auto_vacuum", |row| row.get::<_, i64>(0))
        })
        .map_err(|error| sqlite_error_after(error, budget.elapsed()))?
            != 2;
    let exclusive = journal_change || vacuum_change;
    if exclusive {
        // These SQLite operations are illegal inside a transaction. In
        // EXCLUSIVE mode SQLite retains its write lock across commit, so
        // there is no gap between admission and journal/vacuum maintenance.
        retry_busy(budget, || {
            db.pragma_update(None, "locking_mode", "EXCLUSIVE")
        })
        .map_err(|error| sqlite_error_after(error, budget.elapsed()))?;
        immediate(&mut db, budget)?.commit().map_err(sqlite_error)?;
        #[cfg(test)]
        tests::pause_journal_holder(dir);
    }
    retry_busy(budget, || db.pragma_update(None, "synchronous", "FULL"))
        .map_err(|error| sqlite_error_after(error, budget.elapsed()))?;
    retry_busy(budget, || db.pragma_update(None, "foreign_keys", "ON"))
        .map_err(|error| sqlite_error_after(error, budget.elapsed()))?;
    for name in &sidecars {
        secure_sqlite_file(name, false)?;
    }
    if is_store && version < SCHEMA_VERSION && create {
        // Before anything changes: the whole file aside, checked whole. A file
        // with nothing in it has nothing to save.
        let fresh = version == 0
            && retry_busy(budget, || schema(&db))
                .map_err(|error| sqlite_error_after(error, budget.elapsed()))?
                .is_none();
        if !fresh {
            super::sqlite_migrate::take_pre_upgrade_snapshot(
                &db,
                dir,
                version,
                SCHEMA_VERSION,
                budget,
            )?;
        }
        // CREATE TABLE IF NOT EXISTS keeps an older records table as it is;
        // detect a pre-pending table now so the column can be added before
        // the batch below builds an index on it.
        let tx = immediate(&mut db, budget)?;
        let legacy_missing_pending: bool = retry_busy(budget, || {
            tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('records')) AND NOT EXISTS(SELECT 1 FROM pragma_table_info('records') WHERE name='protected_pending')",
                [],
                |row| row.get(0),
            )
        })
        .map_err(|error| sqlite_error_after(error, budget.elapsed()))?;
        if legacy_missing_pending {
            tx.execute_batch(
                "ALTER TABLE records ADD COLUMN protected_pending INTEGER NOT NULL DEFAULT 0",
            )
            .map_err(sqlite_error)?;
        }
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS records (
                 collection TEXT NOT NULL, id TEXT NOT NULL, version INTEGER NOT NULL,
                 body TEXT NOT NULL, protected_pending INTEGER NOT NULL DEFAULT 0,
                 PRIMARY KEY (collection, id));
             CREATE INDEX IF NOT EXISTS records_pending ON records(collection, protected_pending)
                 WHERE protected_pending = 1;
             CREATE INDEX IF NOT EXISTS records_collection ON records(collection);
             CREATE INDEX IF NOT EXISTS records_open_task_assignee ON records(
                 (CASE WHEN json_valid(body) THEN json_extract(body,'$.assignee') END),
                 (CASE WHEN json_valid(body) THEN json_extract(body,'$.state') END), id)
                 WHERE collection='tasks';
             CREATE TABLE IF NOT EXISTS pending_sources (
                 collection TEXT NOT NULL, record_id TEXT NOT NULL, batch_key TEXT NOT NULL,
                 obligation_key TEXT NOT NULL,
                 PRIMARY KEY(collection, record_id, batch_key, obligation_key));
             CREATE INDEX IF NOT EXISTS pending_sources_batch
                 ON pending_sources(batch_key, obligation_key);
             CREATE INDEX IF NOT EXISTS records_message_key
                 ON records(collection,CASE WHEN json_valid(body) THEN json_extract(body,'$.project_id') END,CASE WHEN json_valid(body) THEN json_extract(body,'$.idempotency_key') END)
                 WHERE collection='messages';
             CREATE INDEX IF NOT EXISTS records_message_archive_key
                 ON records(collection,CASE WHEN json_valid(body) THEN json_extract(body,'$.project_id') END,CASE WHEN json_valid(body) THEN json_extract(body,'$.idempotency_key') END)
                 WHERE collection='messages-archive';
             CREATE TABLE IF NOT EXISTS review_constraint_violations (
                 collection TEXT NOT NULL, id TEXT NOT NULL, violated TEXT NOT NULL,
                 detected_ns INTEGER NOT NULL,
                 PRIMARY KEY (collection, id, violated));",
        )
        .map_err(sqlite_error)?;
        super::sqlite_crud::reminders::install(&tx)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)
            .map_err(sqlite_error)?;
        ensure_review_constraints(&tx)?;
        raise_message_counters(&tx)?;
        super::sqlite_migrate::publish_format(&tx)?;
        // Schema, rows, user_version and the write minimum become visible together.
        tx.commit().map_err(sqlite_error)?;
    }
    // A file that reached this schema before the marks existed gets them now; the
    // steady state only reads. Never backfill a newer file: its marks are the
    // future's to keep.
    if create
        && (!is_store || version <= SCHEMA_VERSION)
        && !super::sqlite_migrate::marks_current(&db, budget)?
    {
        commit_in_transaction(&mut db, budget, |tx| {
            super::sqlite_migrate::ensure_marks(tx)?;
            super::sqlite_migrate::touch_writer(tx)?;
            super::sqlite_migrate::reset_changes(tx)?;
            Ok(())
        })?;
    }
    if vacuum_change {
        retry_busy(budget, || {
            db.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
            db.execute_batch("VACUUM")
        })
        .map_err(|error| sqlite_error_after(error, budget.elapsed()))?;
    }
    if journal_change {
        retry_busy(budget, || db.pragma_update(None, "journal_mode", "WAL"))
            .map_err(|error| sqlite_error_after(error, budget.elapsed()))?;
    }
    if exclusive {
        // The first connection entering WAL in exclusive mode can retain
        // that mode until it closes. Publish only an ordinary connection.
        drop(db);
        db = retry_busy(budget, || open_write_connection(&path, false))
            .map_err(|error| sqlite_error_after(error, budget.elapsed()))?;
        db.busy_timeout(Duration::ZERO).map_err(sqlite_error)?;
        check_write_format(&db, budget)?;
        retry_busy(budget, || db.pragma_update(None, "synchronous", "FULL"))
            .map_err(|error| sqlite_error_after(error, budget.elapsed()))?;
        retry_busy(budget, || db.pragma_update(None, "foreign_keys", "ON"))
            .map_err(|error| sqlite_error_after(error, budget.elapsed()))?;
    }
    drop(publishing);
    db.busy_timeout(remaining()).map_err(sqlite_error)?;
    Ok(Some(db))
}

/// Opens the handle used by live writers. The audit cache has its own file
/// lifecycle and caller-held lock; its SQL still uses the same admission gate.
pub(crate) fn open_write_connection(path: &Path, create: bool) -> rusqlite::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let flags = if create {
        flags | OpenFlags::SQLITE_OPEN_CREATE
    } else {
        flags
    };
    Connection::open_with_flags(path, flags)
}

pub(crate) fn open_readonly(
    dir: &Path,
    timeout: Duration,
    immutable: bool,
) -> Result<Option<Connection>, WeftonError> {
    // A full disk gives the reserve up for one more try; a good read makes
    // the reserve again when roomy. Reads keep the normal WAL path, so a
    // reader never sees half a write, only the room changes.
    let budget = Budget::new(timeout);
    match open_readonly_once(dir, budget.remaining(), immutable) {
        Err(error) => {
            if !immutable && super::disk_reserve::released_for_retry(dir, true, &error) {
                open_readonly_once(dir, budget.remaining(), immutable)
            } else {
                Err(error)
            }
        }
        ok => {
            if !immutable && matches!(ok, Ok(Some(_))) {
                super::disk_reserve::ensure_store(dir);
            }
            ok
        }
    }
}

fn open_readonly_once(
    dir: &Path,
    timeout: Duration,
    immutable: bool,
) -> Result<Option<Connection>, WeftonError> {
    let budget = Budget::new(timeout);
    let remaining = move || budget.remaining();
    ensure_no_writer()?;
    let path = dir.join("wefton.db");
    match path.try_exists() {
        Ok(true) => {}
        Ok(false) => return Ok(None),
        Err(e) => {
            return Err(store_io_error(e, "sqlite_open_failed"));
        }
    }
    // A read-only open creates the WAL sidecars but never removes them: the
    // close of a read-only connection unlinks nothing, so every read command
    // would leave `-shm`/`-wal` behind. A live read therefore opens read-write
    // (never creating) with `query_only` enforced: the close of a read-write
    // connection removes empty sidecars, locking and WAL visibility stay
    // normal under concurrent writers, and SQLite itself refuses every write
    // statement, so this open never meets the write minimum. Only a frozen
    // read uses the immutable open, which ignores the WAL and creates nothing.
    let (uri, flags) = if immutable {
        (
            format!("{}&immutable=1", mode_uri(&path, "ro")),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        )
    } else {
        (
            mode_uri(&path, "rw"),
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_URI,
        )
    };
    // The open itself can meet a held lock, so it is tried again too.
    let db = retry_busy(budget, || Connection::open_with_flags(uri.clone(), flags))
        .map_err(|error| sqlite_error_after(error, budget.elapsed()))?;
    if !immutable {
        retry_busy(budget, || db.pragma_update(None, "query_only", "ON"))
            .map_err(|error| sqlite_error_after(error, budget.elapsed()))?;
    }
    let version = wait_for_schema(&db, &path, remaining())?;
    if version > SCHEMA_VERSION && !super::sqlite_migrate::has_marks_table(&db, budget)? {
        // A later format without its marks table proves nothing about old reads.
        return Err(too_new());
    }
    if version < 0 {
        return Err(error(
            ErrorCode::IoError,
            "storage I/O failed",
            "schema_corrupt",
        ));
    }
    // Reads stay possible while writes are refused elsewhere: only the read minimum
    // applies here, and a later format that stays readable meets it.
    let marks = super::sqlite_migrate::read_marks(&db, budget)?;
    if super::sqlite_migrate::STORE_FORMAT < marks.read_min {
        return Err(too_new());
    }
    db.busy_timeout(remaining()).map_err(sqlite_error)?;
    Ok(Some(db))
}

/// Whether a connection that is held open may go on reading: a newer wefton can
/// raise the read minimum of the store meanwhile.
#[cfg(target_os = "linux")]
pub(super) fn still_readable(db: &Connection) -> bool {
    super::sqlite_migrate::read_marks(db, Budget::new(Duration::from_millis(100)))
        .is_ok_and(|marks| super::sqlite_migrate::STORE_FORMAT >= marks.read_min)
}

fn mode_uri(path: &Path, mode: &str) -> String {
    let mut out = String::from("file:");
    #[cfg(windows)]
    {
        // Escape separators as path bytes. SQLite parses the authority
        // before percent-decoding, so turning a verbatim or UNC prefix
        // into two literal slashes would make it a URI authority.
        for ch in path.to_string_lossy().chars() {
            match ch {
                ':' | '-' | '_' | '.' | '~' | '0'..='9' | 'A'..='Z' | 'a'..='z' => {
                    out.push(ch);
                }
                _ => {
                    let mut encoded = [0u8; 4];
                    for byte in ch.encode_utf8(&mut encoded).bytes() {
                        out.push_str(&format!("%{byte:02X}"));
                    }
                }
            }
        }
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::ffi::OsStrExt;
        for byte in path.as_os_str().as_bytes() {
            match byte {
                b'/'
                | b':'
                | b'-'
                | b'_'
                | b'.'
                | b'~'
                | b'0'..=b'9'
                | b'A'..=b'Z'
                | b'a'..=b'z' => out.push(*byte as char),
                _ => out.push_str(&format!("%{byte:02X}")),
            }
        }
    }
    out.push_str("?mode=");
    out.push_str(mode);
    out
}

pub(crate) use wefton_state_ports::store::authority_reentry::{
    Level, LevelGuard, ensure_no_writer,
};

pub(super) struct Writer<'a> {
    tx: Transaction<'a>,
    _scope: LevelGuard,
}

impl<'a> std::ops::Deref for Writer<'a> {
    type Target = Transaction<'a>;

    fn deref(&self) -> &Self::Target {
        &self.tx
    }
}

impl Writer<'_> {
    pub(super) fn commit(self) -> rusqlite::Result<()> {
        self.tx.commit()
    }
}

pub(super) fn immediate(db: &mut Connection, budget: Budget) -> Result<Writer<'_>, WeftonError> {
    reserve_immediate(db, budget)
}

// Shared borrow permits returning a transaction from a retry loop. The
// thread-local rank check rejects nesting before SQLite sees BEGIN.
pub(super) fn reserve_immediate(
    db: &Connection,
    budget: Budget,
) -> Result<Writer<'_>, WeftonError> {
    let scope = Level::Writer.acquire()?;
    let tx = begin_write(db, budget)?;
    Ok(Writer { tx, _scope: scope })
}

pub(crate) fn check_write_format(db: &Connection, budget: Budget) -> Result<(), WeftonError> {
    use super::sqlite_migrate::{
        STORE_FORMAT, latest_pre_upgrade_snapshot, read_marks, write_refused,
    };

    let marks = read_marks(db, budget)?;
    if STORE_FORMAT < marks.read_min {
        return Err(too_new());
    }
    if STORE_FORMAT < marks.write_min {
        let path = db.path().map(Path::new);
        let copy = path
            .filter(|path| path.file_name().is_some_and(|name| name == STORE_FILE))
            .and_then(Path::parent)
            .and_then(|dir| latest_pre_upgrade_snapshot(dir).map(|name| dir.join(name)));
        return Err(write_refused(path, &marks.last_written_by, copy.as_deref()));
    }
    Ok(())
}

/// The sole write admission point. The lock and the format marks belong to
/// the same connection and transaction. Dropping a refused transaction rolls
/// back before the connection can be used again.
pub(crate) fn begin_write(db: &Connection, budget: Budget) -> Result<Transaction<'_>, WeftonError> {
    #[cfg(test)]
    format_test::before_begin();
    let tx = retry_busy(budget, || {
        Transaction::new_unchecked(db, TransactionBehavior::Immediate)
    })
    .map_err(|error| sqlite_error_after(error, budget.elapsed()))?;
    check_write_format(&tx, budget)?;
    Ok(tx)
}

#[cfg(test)]
pub(crate) mod format_test {
    use super::*;
    use std::cell::RefCell;

    type BeforeBegin = Box<dyn FnOnce()>;
    thread_local! {
        static BEFORE_BEGIN: RefCell<Option<BeforeBegin>> = RefCell::new(None);
    }

    pub(crate) fn upgrade_before_next_write(dir: &Path) {
        let newer = Connection::open(dir.join(STORE_FILE)).unwrap();
        BEFORE_BEGIN.with(|hook| {
            assert!(
                hook.borrow_mut()
                    .replace(Box::new(move || {
                        newer
                            .execute_batch(
                                "BEGIN IMMEDIATE;
                     CREATE TABLE revision_two(id INTEGER PRIMARY KEY);
                     UPDATE store_meta SET value='2' WHERE key='format_write_min';
                     UPDATE store_meta SET value='9.9' WHERE key='last_written_by';
                     COMMIT;",
                            )
                            .unwrap();
                    }))
                    .is_none()
            );
        });
    }

    pub(super) fn before_begin() {
        if let Some(hook) = BEFORE_BEGIN.take() {
            hook();
        }
    }
}

/// Commands move their connection between the read scope and publisher. They
/// own the admitted transaction until commit or until SQLite closes the handle.
pub(super) fn begin_owned_write(db: &Connection, budget: Budget) -> Result<(), WeftonError> {
    let mut tx = begin_write(db, budget)?;
    tx.set_drop_behavior(rusqlite::DropBehavior::Ignore);
    Ok(())
}

/// Refuses the record commit of a request that has run out of time.
pub(super) fn time_gate() -> Result<(), WeftonError> {
    if wefton_foundation::request_gate::may_write() {
        return Ok(());
    }
    Err(WeftonError {
        code: wefton_foundation::core_error::ErrorCode::Conflict,
        message: wefton_foundation::request_gate::OUT_OF_TIME.into(),
        details: Default::default(),
    })
}

/// [`commit_in_transaction`] for record writes: the gate is asked between the
/// last statement and the commit.
pub(super) fn commit_records<T>(
    db: &mut Connection,
    budget: Budget,
    mut operation: impl FnMut(&Transaction<'_>) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    commit_in_transaction(db, budget, |tx| {
        let value = operation(tx)?;
        time_gate()?;
        Ok(value)
    })
}

pub(super) fn commit_in_transaction<T>(
    db: &mut Connection,
    budget: Budget,
    mut operation: impl FnMut(&Transaction<'_>) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    // What runs before the commit may meet a held lock and is tried again:
    // nothing is committed yet, so repeating it cannot write twice. The
    // commit itself runs exactly once: its outcome on a busy answer is
    // unknown, and repeating it could commit the same write twice.
    let tx = loop {
        let tx = immediate(db, budget)?;
        match operation(&tx) {
            Ok(value) => break (tx, value),
            Err(error) if transient_busy_error(&error) && !budget.expired() => {
                drop(tx);
                pause_before_retry(budget);
            }
            Err(error) => return Err(refresh_busy_wait(error, budget.elapsed())),
        }
    };
    let (tx, value) = tx;
    tx.commit()
        .map_err(|error| sqlite_error_after(error, budget.elapsed()))?;
    Ok(value)
}

#[allow(dead_code)]
pub(super) fn set_pending(
    tx: &Transaction<'_>,
    collection: &str,
    id: &str,
) -> Result<bool, WeftonError> {
    tx.execute(
        "UPDATE records SET protected_pending = 1 WHERE collection = ?1 AND id = ?2",
        (collection, id),
    )
    .map(|count| count == 1)
    .map_err(sqlite_error)
}

#[allow(dead_code)]
pub(super) fn clear_pending(
    tx: &Transaction<'_>,
    collection: &str,
    id: &str,
) -> Result<bool, WeftonError> {
    tx.execute(
        "UPDATE records SET protected_pending = 0 WHERE collection = ?1 AND id = ?2 AND protected_pending = 1",
        (collection, id),
    )
    .map(|count| count == 1)
    .map_err(sqlite_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_two_migrates_index_without_losing_records() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        let db = open(&dir, Duration::ZERO, true).unwrap().unwrap();
        db.execute(
            "INSERT INTO records(collection,id,version,body) VALUES ('tasks','t1',1,'{}')",
            [],
        )
        .unwrap();
        db.execute_batch("DROP INDEX records_collection; PRAGMA user_version = 2;")
            .unwrap();
        drop(db);
        let migrated = open(&dir, Duration::ZERO, true).unwrap().unwrap();
        let version: i64 = migrated
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        let count: i64 = migrated
            .query_row(
                "SELECT count(*) FROM records WHERE collection='tasks' AND id='t1'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let index: i64 = migrated.query_row("SELECT count(*) FROM sqlite_master WHERE type='index' AND name='records_collection'", [], |row| row.get(0)).unwrap();
        assert_eq!((version, count, index), (SCHEMA_VERSION, 1, 1));
    }

    #[test]
    fn bounded_scan_uses_index_order_without_temp_btree() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        let db = open(&dir, Duration::ZERO, true).unwrap().unwrap();
        let mut plan = db.prepare("EXPLAIN QUERY PLAN SELECT id,version,body FROM records WHERE collection=?1 ORDER BY rowid").unwrap();
        let detail: String = plan
            .query_map(["tasks"], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
            .join("\n");
        assert!(
            !detail.contains("TEMP B-TREE"),
            "bounded scan sorts in temp storage: {detail}"
        );
        assert!(
            detail.contains("records_collection"),
            "bounded scan is not index-ordered: {detail}"
        );
    }

    #[test]
    fn existing_openers_wait_for_schema_while_creator_holds_writer() {
        let dir = tempfile::tempdir().unwrap();
        // A creating wefton always holds the publication lock while its schema is
        // uncommitted; waiters key on that lock, never on the database busy state.
        let _publishing =
            publication(dir.path(), STORE_FILE, Duration::from_secs(10), None).unwrap();
        let creator = Connection::open(dir.path().join("wefton.db")).unwrap();
        creator.execute_batch("PRAGMA journal_mode=WAL; BEGIN IMMEDIATE; CREATE TABLE records(id); PRAGMA user_version=2;").unwrap();
        for read in [open_readonly, open] {
            let err = read(dir.path(), Duration::ZERO, false).unwrap_err();
            assert_eq!(
                err.details["reason"],
                JsonValue::String("lock_timeout".into())
            );
        }
        std::thread::scope(|scope| {
            let dir = &dir;
            let readers = [open_readonly, open].map(|read| {
                scope.spawn(move || {
                    read(dir.path(), Duration::from_secs(3), false)
                        .unwrap()
                        .unwrap()
                        .execute_batch("SELECT id FROM records")
                        .unwrap()
                })
            });
            std::thread::sleep(Duration::from_millis(30));
            creator.execute_batch("COMMIT").unwrap();
            for reader in readers {
                reader.join().unwrap();
            }
        });
    }

    #[test]
    fn concurrent_journal_openers_all_enter_wal() {
        for file in ["library.db", STORE_FILE] {
            for existing in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                if existing {
                    let db = open_inner(dir.path(), file, Duration::from_secs(3), true, None)
                        .unwrap()
                        .unwrap();
                    db.pragma_update(None, "journal_mode", "DELETE").unwrap();
                }
                let start = std::sync::Barrier::new(20);
                let finish = std::sync::Barrier::new(20);
                std::thread::scope(|scope| {
                    let handles: Vec<_> = (0..20)
                        .map(|_| {
                            scope.spawn(|| {
                                start.wait();
                                let result = open_inner(
                                    dir.path(),
                                    file,
                                    Duration::from_secs(3),
                                    true,
                                    None,
                                );
                                finish.wait();
                                let db = result
                                    .unwrap_or_else(|e| panic!("{file} existing={existing}: {e:?}"))
                                    .unwrap();
                                assert_eq!(
                                    db.pragma_query_value(None, "journal_mode", |r| r
                                        .get::<_, String>(0))
                                        .unwrap(),
                                    "wal"
                                );
                            })
                        })
                        .collect();
                    for handle in handles {
                        handle.join().unwrap();
                    }
                });
            }
        }
    }

    pub(super) fn pause_journal_holder(dir: &Path) {
        if std::env::var("WEFTON_WALOPEN_TEST_ID").as_deref() == Ok("holder") {
            std::fs::write(dir.join("holder-ready"), b"ready").unwrap();
            let until = Instant::now() + Duration::from_secs(20);
            while Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    // Child test entry used by the process and interruption tests below.
    #[test]
    fn journal_open_process_child() {
        let Some(root) = std::env::var_os("WEFTON_WALOPEN_TEST_ROOT") else {
            eprintln!("SKIP: only runs as a child of its parent test");
            return;
        };
        let root = std::path::PathBuf::from(root);
        let id = std::env::var("WEFTON_WALOPEN_TEST_ID").unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        if id == "holder" {
            let _db = open(&root, Duration::from_secs(5), true).unwrap().unwrap();
            return;
        }
        std::fs::write(root.join(format!("ready-{id}")), b"ready").unwrap();
        while !root.join("start").exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(root.join("start").exists(), "start deadline");
        let file = std::env::var("WEFTON_WALOPEN_TEST_FILE").unwrap();
        let done = || {
            std::fs::write(root.join(format!("done-{id}")), b"ok").unwrap();
            while !root.join("release").exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(root.join("release").exists(), "release deadline");
        };
        if file == STORE_FILE {
            let _db = open(&root, Duration::from_secs(8), true).unwrap().unwrap();
            done();
        } else {
            let _db = super::super::library_db::open_library_db_write(
                &root,
                Duration::from_secs(8),
                true,
            )
            .unwrap()
            .unwrap();
            done();
        }
    }

    fn journal_child(root: &Path, file: &str, id: &str) -> std::process::Child {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "st_store::sqlite_engine::tests::journal_open_process_child",
            ])
            .env("WEFTON_WALOPEN_TEST_ROOT", root)
            .env("WEFTON_WALOPEN_TEST_FILE", file)
            .env("WEFTON_WALOPEN_TEST_ID", id)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    #[test]
    fn concurrent_journal_process_openers_enter_wal() {
        for file in ["library.db", STORE_FILE] {
            for existing in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let root = dir.path();
                if existing {
                    let db = open_inner(root, file, Duration::from_secs(3), true, None)
                        .unwrap()
                        .unwrap();
                    db.execute_batch("CREATE TABLE walopen_sentinel(id); INSERT INTO walopen_sentinel VALUES(42)").unwrap();
                    db.pragma_update(None, "journal_mode", "DELETE").unwrap();
                }
                let mut children: Vec<_> = (0..20)
                    .map(|id| journal_child(root, file, &id.to_string()))
                    .collect();
                let deadline = Instant::now() + Duration::from_secs(10);
                while Instant::now() < deadline
                    && !(0..20).all(|id| root.join(format!("ready-{id}")).exists())
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                let all_ready = (0..20).all(|id| root.join(format!("ready-{id}")).exists());
                std::fs::write(root.join("start"), b"go").unwrap();
                let deadline = Instant::now() + Duration::from_secs(12);
                while Instant::now() < deadline
                    && !(0..20).all(|id| root.join(format!("done-{id}")).exists())
                {
                    std::thread::sleep(Duration::from_millis(5));
                }
                let all_opened = (0..20).all(|id| root.join(format!("done-{id}")).exists());
                std::fs::write(root.join("release"), b"go").unwrap();
                let deadline = Instant::now() + Duration::from_secs(22);
                let statuses: Vec<_> = children
                    .iter_mut()
                    .map(|child| {
                        loop {
                            if let Some(status) = child.try_wait().unwrap() {
                                break status;
                            }
                            if Instant::now() >= deadline {
                                assert!(child.id() > 1);
                                child.kill().unwrap();
                                break child.wait().unwrap();
                            }
                            std::thread::sleep(Duration::from_millis(5));
                        }
                    })
                    .collect();
                assert!(
                    all_ready && all_opened && statuses.iter().all(|s| s.success()),
                    "{file} existing={existing}: {statuses:?}"
                );
                let db = Connection::open(root.join(file)).unwrap();
                assert_eq!(
                    db.pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0))
                        .unwrap(),
                    "wal"
                );
                if existing {
                    assert_eq!(
                        db.query_row("SELECT id FROM walopen_sentinel", [], |r| r
                            .get::<_, i64>(0))
                            .unwrap(),
                        42
                    );
                }
            }
        }
    }

    #[test]
    fn journal_killed_opener_releases_lock_and_reader_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let db = open(root, Duration::from_secs(3), true).unwrap().unwrap();
        db.execute_batch(
            "INSERT INTO records(collection,id,version,body) VALUES('tasks','kept',1,'{}')",
        )
        .unwrap();
        db.pragma_update(None, "journal_mode", "DELETE").unwrap();
        drop(db);
        let mut holder = journal_child(root, STORE_FILE, "holder");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !root.join("holder-ready").exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        if !root.join("holder-ready").exists() {
            assert!(holder.id() > 1);
            holder.kill().unwrap();
            holder.wait().unwrap();
            panic!("holder did not reach journal maintenance");
        }
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| open_readonly(root, Duration::from_secs(5), false));
            std::thread::sleep(Duration::from_millis(50));
            assert!(holder.id() > 1);
            holder.kill().unwrap();
            holder.wait().unwrap();
            let db = reader.join().unwrap().unwrap().unwrap();
            assert_eq!(
                db.query_row("SELECT id FROM records WHERE id='kept'", [], |r| r
                    .get::<_, String>(0))
                    .unwrap(),
                "kept"
            );
        });
        let db = open(root, Duration::from_secs(5), true).unwrap().unwrap();
        assert_eq!(
            db.pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0))
                .unwrap(),
            "wal"
        );
        assert_eq!(
            db.query_row("SELECT id FROM records WHERE id='kept'", [], |r| r
                .get::<_, String>(0))
                .unwrap(),
            "kept"
        );
    }

    #[test]
    fn racing_creators_publish_one_schema() {
        for count in [2, 8] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            let start = std::sync::Barrier::new(count);
            std::thread::scope(|scope| {
                for _ in 0..count {
                    scope.spawn(|| {
                        start.wait();
                        let db = open(&root, Duration::from_secs(3), true).unwrap().unwrap();
                        assert_eq!(version(&db).unwrap(), SCHEMA_VERSION);
                        assert_eq!(
                            db.pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0))
                                .unwrap(),
                            "wal"
                        );
                        assert_eq!(
                            db.pragma_query_value(None, "auto_vacuum", |r| r.get::<_, i64>(0))
                                .unwrap(),
                            2
                        );
                    });
                }
            });
        }
    }

    #[test]
    fn busy_read_after_open_reports_the_time_really_waited() {
        // A read whose connection opened before anyone held the lock: the
        // open succeeds, then a second connection takes the database and
        // the read stays busy past a one-second budget. The final answer
        // must name at least one second, in the message and in the details.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("engine");
        let setup = open(&root, Duration::from_secs(3), true).unwrap().unwrap();
        setup
            .execute(
                "INSERT INTO records(collection,id,version,body) VALUES('tasks','t1',1,'{}')",
                [],
            )
            .unwrap();
        drop(setup);
        let reader = open(&root, Duration::from_secs(3), false).unwrap().unwrap();
        // Each attempt must fail at once so the retry loop paces the wait;
        // the engine's own multi-second SQLite handler would hide it.
        reader.busy_timeout(Duration::ZERO).unwrap();
        let holder = Connection::open(root.join("wefton.db")).unwrap();
        holder.busy_timeout(Duration::ZERO).unwrap();
        holder
            .execute_batch("BEGIN IMMEDIATE; INSERT INTO records(collection,id,version,body) VALUES('tasks','held',1,'{}')")
            .unwrap();
        // In WAL mode a snapshot SELECT never meets the holder's RESERVED
        // lock, so the read's first statement after opening is taking its
        // consistent view: that BEGIN IMMEDIATE stays busy past the budget.
        // It is mapped with zero elapsed, exactly like every read closure.
        let budget = Budget::new(Duration::from_secs(1));
        let failure = retry_while_busy(budget, || {
            Transaction::new_unchecked(&reader, TransactionBehavior::Immediate)
                .map(|_| ())
                .map_err(sqlite_error)
        })
        .unwrap_err();
        assert!(
            transient_busy_error(&failure),
            "not a busy answer: {failure:?}"
        );
        assert!(
            failure.message.contains("waited 1 second"),
            "message names no waited second: {}",
            failure.message
        );
        assert!(
            failure.message.contains("已等候 1 秒"),
            "message names no waited second in Traditional Chinese: {}",
            failure.message
        );
        assert_eq!(
            failure.details.get("waited_secs"),
            Some(&JsonValue::Number(JsonNumber::Unsigned(1))),
            "details name no waited second: {failure:?}"
        );
        drop(holder);
    }

    #[test]
    fn busy_write_reports_the_time_really_waited() {
        // A write beside a second connection that holds the write lock past
        // a one-second budget. The final answer must name at least one
        // second, in the message and in the details, never "waited 0 seconds".
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("engine");
        let setup = open(&root, Duration::from_secs(3), true).unwrap().unwrap();
        setup
            .execute(
                "INSERT INTO records(collection,id,version,body) VALUES('tasks','t1',1,'{}')",
                [],
            )
            .unwrap();
        drop(setup);
        let mut db = open(&root, Duration::from_secs(3), true).unwrap().unwrap();
        // busy_timeout replaces the open's own handler, so each attempt
        // fails at once and the retry loop paces the wait.
        db.busy_timeout(Duration::ZERO).unwrap();
        let holder = Connection::open(root.join("wefton.db")).unwrap();
        holder.busy_timeout(Duration::ZERO).unwrap();
        holder
            .execute_batch("BEGIN IMMEDIATE; INSERT INTO records(collection,id,version,body) VALUES('tasks','held',1,'{}')")
            .unwrap();
        let budget = Budget::new(Duration::from_secs(1));
        let failure = commit_in_transaction(&mut db, budget, |tx| {
            tx.execute(
                "INSERT INTO records(collection,id,version,body) VALUES('tasks','t2',1,'{}')",
                [],
            )
            .map_err(sqlite_error)?;
            Ok(())
        })
        .unwrap_err();
        assert!(
            transient_busy_error(&failure),
            "not a busy answer: {failure:?}"
        );
        assert!(
            failure.message.contains("waited 1 second"),
            "message names no waited second: {}",
            failure.message
        );
        assert!(
            failure.message.contains("已等候 1 秒"),
            "message names no waited second in Traditional Chinese: {}",
            failure.message
        );
        assert_eq!(
            failure.details.get("waited_secs"),
            Some(&JsonValue::Number(JsonNumber::Unsigned(1))),
            "details name no waited second: {failure:?}"
        );
        drop(holder);
    }

    #[test]
    fn sqlite_error_keeps_codes_without_statement_or_values() {
        let db = Connection::open_in_memory().unwrap();
        let e = sqlite_error(db.execute_batch("CREATE TABLE private_name(v UNIQUE); INSERT INTO private_name VALUES ('private_value'),('private_value');").unwrap_err());
        let number = |n| JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n));
        assert_eq!(e.details["sqlite_primary_code"], number(19));
        assert_eq!(e.details["sqlite_extended_code"], number(2067));
        assert!(!format!("{e:?}").contains("private_"));
    }

    #[test]
    fn sqlite_page_limit_does_not_diagnose_a_physical_disk_failure() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch("PRAGMA max_page_count=2; CREATE TABLE t(v BLOB);")
            .unwrap();
        let failure = sqlite_error(
            db.execute("INSERT INTO t VALUES (zeroblob(131072))", [])
                .unwrap_err(),
        );
        assert_eq!(
            failure.details["sqlite_primary_code"],
            JsonValue::Number(JsonNumber::Signed(13))
        );
        assert!(failure.message.contains("page limit"));
        assert!(failure.message.contains("頁數上限"));
    }

    #[test]
    fn sqlite_full_is_named_by_code_not_words() {
        let mapped = sqlite_error(Error::SqliteFailure(
            rusqlite::ffi::Error::new(13),
            Some("something else entirely".to_string()),
        ));
        assert!(mapped.message.contains("disk is full or the database"));
        assert!(mapped.message.contains("磁碟已滿或資料庫"));
        assert_eq!(
            mapped.details["reason"],
            JsonValue::String(wefton_foundation::disk_full::FULL_REASON.into())
        );
        let number = |n| JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n));
        assert_eq!(mapped.details["sqlite_primary_code"], number(13));
        let words_only = sqlite_error(Error::SqliteFailure(
            rusqlite::ffi::Error::new(10),
            Some("database or disk is full".to_string()),
        ));
        assert_eq!(words_only.message, "storage I/O failed");
        assert_eq!(
            words_only.details["reason"],
            JsonValue::String("sqlite_error".into())
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn real_iso_sqlite_full_on_a_tmpfs_uses_the_disk_full_sentence() {
        const NAME: &str = "st_store::sqlite_engine::tests::real_iso_sqlite_full_on_a_tmpfs_uses_the_disk_full_sentence";
        if std::env::var_os("FOURSMALL_TMPFS").is_none() {
            let dir = tempfile::tempdir().unwrap();
            let mount = dir.path().join("disk");
            std::fs::create_dir(&mount).unwrap();
            let exe = std::env::current_exe().unwrap();
            let output = std::process::Command::new("/usr/bin/bwrap")
                .args(["--dev-bind", "/", "/", "--size", "8388608", "--tmpfs"])
                .arg(&mount)
                .args(["--", exe.to_str().unwrap(), "--exact", NAME, "--nocapture"])
                .env("FOURSMALL_TMPFS", &mount)
                .output()
                .expect("bwrap tmpfs");
            assert!(
                output.status.success(),
                "tmpfs sqlite test failed: {}\n{}\n{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        let mount = std::path::PathBuf::from(std::env::var_os("FOURSMALL_TMPFS").unwrap());
        let db_path = mount.join("wefton.db");
        let db = Connection::open(&db_path).unwrap();
        db.execute_batch("CREATE TABLE t(v BLOB);").unwrap();
        for n in 0..32 {
            let fill = mount.join(format!("fill{n}"));
            if std::fs::write(&fill, vec![0u8; 512 * 1024]).is_err() {
                break;
            }
        }
        let err = db
            .execute("INSERT INTO t(v) VALUES (?1)", [vec![1u8; 1024 * 1024]])
            .unwrap_err();
        let mapped = sqlite_error(err);
        assert_eq!(
            mapped.details.get("reason"),
            Some(&JsonValue::String(
                wefton_foundation::disk_full::FULL_REASON.into()
            )),
            "{mapped:?}"
        );
        assert!(mapped.message.contains("disk is full or the database"));
        assert!(mapped.message.contains("磁碟已滿或資料庫"));
    }

    #[test]
    fn shmsize_is_a_disk_error_not_contention() {
        // SQLITE_IOERR_SHMSIZE (4874): SQLite returns it when extending the
        // WAL shared-memory file fails (fstat or the extending write,
        // including a full disk). It must not retry as busy and must keep
        // the "storage I/O failed" report with its codes.
        let source = Error::SqliteFailure(
            rusqlite::ffi::Error::new(4874),
            Some("disk I/O error".to_string()),
        );
        assert!(!transient_busy(&source));
        let mut attempts = 0;
        let result = retry_busy(Budget::new(Duration::from_secs(5)), || {
            attempts += 1;
            Err::<(), _>(Error::SqliteFailure(
                rusqlite::ffi::Error::new(4874),
                Some("disk I/O error".to_string()),
            ))
        });
        assert!(result.is_err());
        assert_eq!(attempts, 1);
        let mapped = sqlite_error_after(
            Error::SqliteFailure(
                rusqlite::ffi::Error::new(4874),
                Some("disk I/O error".to_string()),
            ),
            Duration::ZERO,
        );
        assert_eq!(
            mapped.details["reason"],
            JsonValue::String("sqlite_error".into())
        );
        let number = |n| JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n));
        assert_eq!(mapped.details["sqlite_primary_code"], number(10));
        assert_eq!(mapped.details["sqlite_extended_code"], number(4874));
    }

    #[test]
    fn shmmap_is_a_disk_error_not_contention() {
        // SQLITE_IOERR_SHMMAP (5386): SQLite returns it when mapping the
        // WAL shared-memory file fails (a real mapping I/O failure, e.g.
        // an EIO from mmap on the -shm file). It must not retry as busy
        // and must keep the "storage I/O failed" report with its codes.
        let source = Error::SqliteFailure(
            rusqlite::ffi::Error::new(5386),
            Some("disk I/O error".to_string()),
        );
        assert!(!transient_busy(&source));
        let mut attempts = 0;
        let result = retry_busy(Budget::new(Duration::from_secs(5)), || {
            attempts += 1;
            Err::<(), _>(Error::SqliteFailure(
                rusqlite::ffi::Error::new(5386),
                Some("disk I/O error".to_string()),
            ))
        });
        assert!(result.is_err());
        assert_eq!(attempts, 1);
        let mapped = sqlite_error_after(
            Error::SqliteFailure(
                rusqlite::ffi::Error::new(5386),
                Some("disk I/O error".to_string()),
            ),
            Duration::ZERO,
        );
        assert_eq!(
            mapped.details["reason"],
            JsonValue::String("sqlite_error".into())
        );
        let number = |n| JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n));
        assert_eq!(mapped.details["sqlite_primary_code"], number(10));
        assert_eq!(mapped.details["sqlite_extended_code"], number(5386));
    }

    #[test]
    fn shmopen_is_a_disk_error_not_contention() {
        // SQLITE_IOERR_SHMOPEN (4618): SQLite returns it when truncating
        // the WAL shared-memory file fails in `unixLockSharedMemory`
        // (robust_ftruncate of the -shm file); lock contention there
        // returns SQLITE_BUSY instead. It must not retry as busy and must
        // keep the "storage I/O failed" report with its codes.
        let source = Error::SqliteFailure(
            rusqlite::ffi::Error::new(4618),
            Some("disk I/O error".to_string()),
        );
        assert!(!transient_busy(&source));
        let mut attempts = 0;
        let result = retry_busy(Budget::new(Duration::from_secs(5)), || {
            attempts += 1;
            Err::<(), _>(Error::SqliteFailure(
                rusqlite::ffi::Error::new(4618),
                Some("disk I/O error".to_string()),
            ))
        });
        assert!(result.is_err());
        assert_eq!(attempts, 1);
        let mapped = sqlite_error_after(
            Error::SqliteFailure(
                rusqlite::ffi::Error::new(4618),
                Some("disk I/O error".to_string()),
            ),
            Duration::ZERO,
        );
        assert_eq!(mapped.message, "storage I/O failed");
        assert_eq!(
            mapped.details["reason"],
            JsonValue::String("sqlite_error".into())
        );
        let number = |n| JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n));
        assert_eq!(mapped.details["sqlite_primary_code"], number(10));
        assert_eq!(mapped.details["sqlite_extended_code"], number(4618));
    }

    #[test]
    fn lock_ioerr_codes_are_disk_errors_not_contention() {
        // Every lock-related SQLITE_IOERR_*: the VFS maps contention
        // errnos to SQLITE_BUSY and returns these only for other errnos
        // or internal failures, so none may retry as busy and each must
        // keep the "storage I/O failed" report with its codes.
        // UNLOCK (2058), RDLOCK (2314), BLOCKED (2826),
        // CHECKRESERVEDLOCK (3594), LOCK (3850), SHMOPEN (4618),
        // SHMLOCK (5130).
        for extended in [2058, 2314, 2826, 3594, 3850, 4618, 5130] {
            let source = Error::SqliteFailure(
                rusqlite::ffi::Error::new(extended),
                Some("disk I/O error".to_string()),
            );
            assert!(!transient_busy(&source), "code {extended} is busy-like");
            let mut attempts = 0;
            let result = retry_busy(Budget::new(Duration::from_secs(5)), || {
                attempts += 1;
                Err::<(), _>(Error::SqliteFailure(
                    rusqlite::ffi::Error::new(extended),
                    Some("disk I/O error".to_string()),
                ))
            });
            assert!(result.is_err(), "code {extended} retried");
            assert_eq!(attempts, 1, "code {extended} retried");
            let mapped = sqlite_error_after(
                Error::SqliteFailure(
                    rusqlite::ffi::Error::new(extended),
                    Some("disk I/O error".to_string()),
                ),
                Duration::ZERO,
            );
            assert_eq!(mapped.message, "storage I/O failed", "code {extended}");
            assert_eq!(
                mapped.details["reason"],
                JsonValue::String("sqlite_error".into()),
                "code {extended}"
            );
            let number =
                |n| JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(n));
            assert_eq!(mapped.details["sqlite_primary_code"], number(10));
            assert_eq!(
                mapped.details["sqlite_extended_code"],
                number(extended.into()),
                "code {extended}"
            );
        }
        // Contention stays contention: BUSY (5) with every extended code
        // (including BUSY_SNAPSHOT 517) and LOCKED (6, including
        // shared-cache 262) still retry as busy.
        for extended in [5, 517, 261, 517 + 256, 6, 262] {
            let source = Error::SqliteFailure(
                rusqlite::ffi::Error::new(extended),
                Some("database is locked".to_string()),
            );
            assert!(transient_busy(&source), "code {extended} is not busy-like");
        }
    }

    #[test]
    fn real_database_reopens_excludes_and_rolls_back() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("engine");
        let mut first = match open(&dir, Duration::ZERO, true) {
            Ok(Some(db)) => db,
            Ok(None) => panic!("open returned no database"),
            Err(error) => panic!("open: {error:?}"),
        };
        let second = match open(&dir, Duration::ZERO, false) {
            Ok(Some(db)) => db,
            Ok(None) => panic!("reopen returned no database"),
            Err(error) => panic!("reopen: {error:?}"),
        };
        let journal: String =
            match second.pragma_query_value(None, "journal_mode", |row| row.get(0)) {
                Ok(value) => value,
                Err(error) => panic!("journal: {error:?}"),
            };
        let sync: i64 = match second.pragma_query_value(None, "synchronous", |row| row.get(0)) {
            Ok(value) => value,
            Err(error) => panic!("synchronous: {error:?}"),
        };
        let foreign: i64 = match second.pragma_query_value(None, "foreign_keys", |row| row.get(0)) {
            Ok(value) => value,
            Err(error) => panic!("foreign keys: {error:?}"),
        };
        assert_eq!(journal, "wal");
        assert_eq!(sync, 2);
        assert_eq!(foreign, 1);
        let inserted = commit_in_transaction(&mut first, Budget::new(Duration::ZERO), |tx| {
            tx.execute(
                "INSERT INTO records(collection,id,version,body) VALUES('tasks','t1',1,'{}')",
                [],
            )
            .map_err(sqlite_error)?;
            assert!(set_pending(tx, "tasks", "t1")?);
            Ok(())
        });
        assert_eq!(inserted, Ok(()));
        let row: (i64, String, i64) = match second.query_row(
            "SELECT version,body,protected_pending FROM records WHERE collection='tasks' AND id='t1'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ) {
            Ok(value) => value,
            Err(error) => panic!("read: {error:?}"),
        };
        assert_eq!(row, (1, "{}".to_string(), 1));
        let rollback = commit_in_transaction(&mut first, Budget::new(Duration::ZERO), |tx| {
            tx.execute(
                "INSERT INTO records(collection,id,version,body) VALUES('tasks','t2',1,'{}')",
                [],
            )
            .map_err(sqlite_error)?;
            Err::<(), _>(error(ErrorCode::Conflict, "test rollback", "test_rollback"))
        });
        assert_eq!(
            rollback,
            Err(error(ErrorCode::Conflict, "test rollback", "test_rollback"))
        );
        let count: i64 = match second.query_row(
            "SELECT COUNT(*) FROM records WHERE collection='tasks' AND id='t2'",
            [],
            |row| row.get(0),
        ) {
            Ok(value) => value,
            Err(error) => panic!("read rollback: {error:?}"),
        };
        assert_eq!(count, 0);
        let held = match first.transaction_with_behavior(TransactionBehavior::Immediate) {
            Ok(tx) => tx,
            Err(error) => panic!("hold transaction: {error:?}"),
        };
        let busy = second.execute("BEGIN IMMEDIATE", []).map_err(sqlite_error);
        let busy = busy.unwrap_err();
        assert_eq!(busy.code, ErrorCode::IoError);
        assert_eq!(
            busy.details["reason"],
            JsonValue::String("lock_timeout".into())
        );
        assert_eq!(
            busy.details["sqlite_primary_code"],
            JsonValue::Number(wefton_foundation::core_error::JsonNumber::Signed(5))
        );
        drop(held);
        drop(second);
        drop(first);
        let reopened = match open(&dir, Duration::ZERO, false) {
            Ok(Some(db)) => db,
            Ok(None) => panic!("reopen returned no database"),
            Err(error) => panic!("reopen: {error:?}"),
        };
        let value: String = match reopened.query_row(
            "SELECT body FROM records WHERE collection='tasks' AND id='t1'",
            [],
            |row| row.get(0),
        ) {
            Ok(value) => value,
            Err(error) => panic!("reopen read: {error:?}"),
        };
        assert_eq!(value, "{}");
        drop(reopened);
        assert_eq!(temp.close().map_err(|error| error.kind()), Ok(()));
    }

    #[cfg(target_os = "linux")]
    const SQLITE_CHILD_ROOT: &str = "WEFTON_SQLITE_CHILD_ROOT";

    #[cfg(target_os = "linux")]
    #[test]
    fn sqlite_files_created_owner_only_under_any_umask() {
        for mask in [0o000u32, 0o022u32, 0o002u32] {
            let root = tempfile::tempdir().unwrap();
            let status = std::process::Command::new("sh")
                .arg("-c")
                .arg("umask \"$1\"; shift; exec \"$@\"")
                .arg("sqlite-perms")
                .arg(format!("{mask:03o}"))
                .arg(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg("st_store::sqlite_engine::tests::sqlite_child_scenario")
                .arg("--nocapture")
                .env(SQLITE_CHILD_ROOT, root.path())
                .status()
                .unwrap();
            assert!(
                status.success(),
                "umask {mask:03o} left a group/other-accessible sqlite file or changed a mode after creation"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn sqlite_existing_only_secured_before_open() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("legacy-too-new");
        let mut db = open(&dir, Duration::ZERO, true).unwrap().unwrap();
        insert_one(&mut db);
        // Unreadable to this version: a newer schema whose marks say old reads
        // are out. (A newer schema that stays readable opens; see the migrate tests.)
        db.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        db.execute(
            "UPDATE store_meta SET value = '2' WHERE key = 'format_read_min'",
            [],
        )
        .unwrap();
        drop(db);
        for name in ["wefton.db", "wefton.db-wal", "wefton.db-shm"] {
            let path = dir.join(name);
            if path.exists() {
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
            }
        }
        let refused = open(&dir, Duration::ZERO, false);
        assert!(
            matches!(&refused, Err(error) if error.details.get("reason") == Some(&JsonValue::String("schema_too_new".into()))),
            "a newer database must be refused: {refused:?}"
        );
        for name in ["wefton.db", "wefton.db-wal", "wefton.db-shm"] {
            let path = dir.join(name);
            if path.exists() {
                assert_eq!(
                    mode_of(&path) & 0o077,
                    0,
                    "existing-only {name} must be tightened before SQLite opens it"
                );
            }
        }
        assert!(dir.join("wefton.db").exists());
    }

    #[test]
    fn newer_database_refusal_is_one_clear_sentence() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("too-new");
        let mut db = open(&dir, Duration::ZERO, true).unwrap().unwrap();
        insert_one(&mut db);
        // Unreadable to this version: a newer schema whose marks say old reads
        // are out. (A newer schema that stays readable opens; see the migrate tests.)
        db.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .unwrap();
        db.execute(
            "UPDATE store_meta SET value = '2' WHERE key = 'format_read_min'",
            [],
        )
        .unwrap();
        drop(db);
        let refused_ro = match open_readonly(&dir, Duration::ZERO, false) {
            Err(error) => error,
            Ok(_) => panic!("a newer database must be refused, not opened"),
        };
        for refused in [open(&dir, Duration::ZERO, false).unwrap_err(), refused_ro] {
            assert_eq!(
                refused.details.get("reason"),
                Some(&JsonValue::String("schema_too_new".into()))
            );
            assert!(
                refused.message.contains("newer wefton"),
                "one clear sentence: {}",
                refused.message
            );
            assert!(
                refused.message.contains("較新的 wefton"),
                "bilingual: {}",
                refused.message
            );
        }
    }

    #[cfg(target_os = "linux")]
    fn watch(dir: &Path) -> rustix::fd::OwnedFd {
        use rustix::fs::inotify::{CreateFlags, WatchFlags, add_watch, init};
        let fd = init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).unwrap();
        add_watch(&fd, dir, WatchFlags::CREATE | WatchFlags::ATTRIB).unwrap();
        fd
    }

    #[cfg(target_os = "linux")]
    fn drain(fd: &rustix::fd::OwnedFd) -> Vec<(String, bool, bool)> {
        use rustix::fs::inotify::{ReadFlags, Reader};
        let mut buffer = [std::mem::MaybeUninit::<u8>::uninit(); 8192];
        let mut reader = Reader::new(fd, &mut buffer);
        let mut seen = Vec::new();
        while let Ok(event) = reader.next() {
            let name = event
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            seen.push((
                name,
                event.events().contains(ReadFlags::CREATE),
                event.events().contains(ReadFlags::ATTRIB),
            ));
        }
        seen
    }

    #[test]
    fn legacy_v1_without_pending_column_migrates_and_gains_incremental_vacuum() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        // A pre-versioning database: records without protected_pending,
        // user_version=1, auto_vacuum=NONE.
        {
            let db = Connection::open(root.join("wefton.db")).unwrap();
            db.execute_batch(
                "CREATE TABLE records (collection TEXT NOT NULL, id TEXT NOT NULL, version INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY (collection, id)); INSERT INTO records VALUES ('tasks','old',1,'{}'); PRAGMA user_version=1;",
            )
            .unwrap();
        }
        let db = open(&root, Duration::from_secs(3), true).unwrap().unwrap();
        assert_eq!(version(&db).unwrap(), SCHEMA_VERSION);
        let has_pending: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('records') WHERE name='protected_pending')",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            has_pending,
            "legacy records table must gain protected_pending"
        );
        assert_eq!(
            db.pragma_query_value(None, "auto_vacuum", |r| r.get::<_, i64>(0))
                .unwrap(),
            2,
            "legacy database must be rebuilt with incremental vacuum"
        );
        let body: String = db
            .query_row("SELECT body FROM records WHERE id='old'", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(body, "{}");
    }

    #[test]
    fn concurrent_legacy_v1_openers_migrate_once_and_all_succeed() {
        for _ in 0..5 {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path().canonicalize().unwrap();
            {
                let mut db = Connection::open(root.join("wefton.db")).unwrap();
                db.execute_batch(
                    "CREATE TABLE records (collection TEXT NOT NULL, id TEXT NOT NULL, version INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY (collection, id)); PRAGMA user_version=1;",
                )
                .unwrap();
                let transaction = db.transaction().unwrap();
                {
                    let mut insert = transaction
                        .prepare("INSERT INTO records VALUES ('tasks',?1,1,?2)")
                        .unwrap();
                    let body = "x".repeat(1000);
                    for row in 0..1000 {
                        insert.execute([format!("row{row}"), body.clone()]).unwrap();
                    }
                }
                transaction.commit().unwrap();
            }
            let count = 8;
            let start = std::sync::Barrier::new(count);
            std::thread::scope(|scope| {
                for _ in 0..count {
                    scope.spawn(|| {
                        start.wait();
                        let db = open(&root, Duration::from_secs(10), true).unwrap().unwrap();
                        assert_eq!(version(&db).unwrap(), SCHEMA_VERSION);
                    });
                }
            });
            let db = open(&root, Duration::from_secs(3), true).unwrap().unwrap();
            assert_eq!(version(&db).unwrap(), SCHEMA_VERSION);
            let rows: i64 = db
                .query_row("SELECT COUNT(*) FROM records", [], |row| row.get(0))
                .unwrap();
            assert_eq!(rows, 1000, "concurrent migration must keep every row");
        }
    }

    #[test]
    fn negative_user_version_is_refused_as_corrupt() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        {
            let db = Connection::open(root.join("wefton.db")).unwrap();
            db.execute_batch("CREATE TABLE records(id); PRAGMA user_version=-1;")
                .unwrap();
        }
        for (name, refused) in [
            ("open with create", open(&root, Duration::ZERO, true)),
            ("open without create", open(&root, Duration::ZERO, false)),
            ("open_readonly", open_readonly(&root, Duration::ZERO, false)),
        ] {
            assert!(
                matches!(&refused, Err(error) if error.details.get("reason") == Some(&JsonValue::String("schema_corrupt".into()))),
                "a negative user_version must be refused, not adopted ({name}): {refused:?}"
            );
        }
    }

    fn insert_one(db: &mut Connection) {
        commit_in_transaction(db, Budget::new(Duration::ZERO), |tx| {
            tx.execute(
                "INSERT INTO records(collection,id,version,body) VALUES('tasks','t1',1,'{}')",
                [],
            )
            .map_err(sqlite_error)?;
            Ok(())
        })
        .unwrap();
    }

    #[cfg(target_os = "linux")]
    fn mode_of(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn sqlite_child_scenario() {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let Some(root) = std::env::var_os(SQLITE_CHILD_ROOT) else {
            eprintln!("SKIP: only runs as a child of its parent test");
            return;
        };
        let root = std::path::PathBuf::from(root);
        let root_user = rustix::process::geteuid().is_root();

        let watcher = watch(&root);
        let fresh = root.join("fresh");
        let mut db = open(&fresh, Duration::ZERO, true).unwrap().unwrap();
        insert_one(&mut db);
        drop(db);
        let events = drain(&watcher);
        assert!(
            events
                .iter()
                .any(|(name, created, _)| name == "fresh" && *created),
            "no creation event for the data directory: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|(name, _, attrib)| name == "fresh" && *attrib),
            "the directory was created with another mode and changed afterwards: {events:?}"
        );
        assert_eq!(mode_of(&fresh), 0o700, "directory must be created 0700");

        let existing = root.join("existing");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&existing)
            .unwrap();
        let watcher = watch(&existing);
        let mut db = open(&existing, Duration::ZERO, true).unwrap().unwrap();
        insert_one(&mut db);
        for name in ["wefton.db", "wefton.db-wal", "wefton.db-shm"] {
            let path = existing.join(name);
            assert!(
                path.exists(),
                "{name} must exist while the database is open"
            );
            assert_eq!(mode_of(&path) & 0o077, 0, "{name} must be owner-only");
        }
        drop(db);
        let events = drain(&watcher);
        assert!(
            events
                .iter()
                .any(|(name, created, _)| name == "wefton.db" && *created),
            "no creation event for wefton.db: {events:?}"
        );
        for (name, _, attrib) in &events {
            let checked = name == "wefton.db" || (!root_user && name.starts_with("wefton.db-"));
            assert!(
                !(*attrib && checked),
                "{name} was created with another mode and changed afterwards: {events:?}"
            );
        }
        assert_eq!(mode_of(&existing.join("wefton.db")), 0o600);

        let legacy = root.join("legacy");
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&legacy)
            .unwrap();
        for name in ["wefton.db", "wefton.db-wal", "wefton.db-shm"] {
            let path = legacy.join(name);
            std::fs::write(&path, b"").unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
        }
        let mut db = open(&legacy, Duration::ZERO, true).unwrap().unwrap();
        insert_one(&mut db);
        drop(db);
        for name in ["wefton.db", "wefton.db-wal", "wefton.db-shm"] {
            let path = legacy.join(name);
            if path.exists() {
                assert_eq!(mode_of(&path) & 0o077, 0, "legacy {name} must be tightened");
            }
        }
        for name in ["wefton.db", "wefton.db-wal", "wefton.db-shm"] {
            let path = legacy.join(name);
            if path.exists() {
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)).unwrap();
            }
        }
        let existing = open(&legacy, Duration::ZERO, false).unwrap().unwrap();
        let count: i64 = existing
            .query_row("SELECT COUNT(*) FROM records", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
        drop(existing);
        for name in ["wefton.db", "wefton.db-wal", "wefton.db-shm"] {
            let path = legacy.join(name);
            if path.exists() {
                assert_eq!(
                    mode_of(&path) & 0o077,
                    0,
                    "existing-only {name} must be tightened before use"
                );
            }
        }

        let locked = fresh.join("locked");
        std::fs::create_dir_all(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        assert!(
            open(&locked, Duration::ZERO, true).is_err(),
            "open must fail closed when permissions cannot be secured"
        );
    }

    #[cfg(windows)]
    #[test]
    fn readonly_open_preserves_canonical_windows_path() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("snapshot # %3F");
        let writer = open(&dir, Duration::ZERO, true).unwrap().unwrap();
        writer.execute_batch("PRAGMA application_id = 42").unwrap();
        drop(writer);

        let canonical = dir.canonicalize().unwrap();
        for immutable in [false, true] {
            let db = open_readonly(&canonical, Duration::ZERO, immutable)
                .unwrap()
                .unwrap();
            if immutable {
                assert!(db.is_readonly(rusqlite::MAIN_DB).unwrap());
            } else {
                // A live read opens read-write so its close removes the WAL
                // sidecars; SQLite itself keeps it from writing.
                let enforced: i64 = db
                    .pragma_query_value(None, "query_only", |row| row.get(0))
                    .unwrap();
                assert_eq!(enforced, 1);
                let refused = db.execute_batch("CREATE TABLE must_not_exist(id)");
                assert!(refused.is_err(), "query_only must refuse writes");
            }
            let id: i64 = db
                .pragma_query_value(None, "application_id", |row| row.get(0))
                .unwrap();
            assert_eq!(id, 42);
        }
    }

    #[test]
    fn tmp_probe_fresh_ddl() {
        use std::time::Duration;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("fresh");
        std::fs::create_dir_all(&root).unwrap();
        // Raw holder with uncommitted DDL on a fresh database.
        let holder = rusqlite::Connection::open(root.join("wefton.db")).unwrap();
        holder.busy_timeout(Duration::ZERO).unwrap();
        holder.execute_batch("BEGIN IMMEDIATE").unwrap();
        holder
            .execute_batch("CREATE TABLE records(collection TEXT, id TEXT, version INTEGER, body TEXT, PRIMARY KEY(collection, id)); PRAGMA user_version = 1;")
            .unwrap();
        let t = std::time::Instant::now();
        match open(&root, Duration::from_millis(150), true) {
            Ok(_) => eprintln!("PROBE fresh-ddl open: ok in {:?}", t.elapsed()),
            Err(e) => eprintln!(
                "PROBE fresh-ddl open: err in {:?} msg={:?} reason={:?} primary={:?}",
                t.elapsed(),
                e.message,
                e.details.get("reason"),
                e.details.get("sqlite_primary_code")
            ),
        }
        holder.execute_batch("ROLLBACK").unwrap();
        drop(holder);
    }

    #[cfg(unix)]
    #[test]
    fn readonly_open_preserves_backslash_in_unix_dir_name() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join(r"backslash\literal");
        let created = match open(&dir, Duration::ZERO, true) {
            Ok(Some(db)) => db,
            Ok(None) => panic!("open returned no database"),
            Err(error) => panic!("open: {error:?}"),
        };
        drop(created);
        let readonly = match open_readonly(&dir, Duration::ZERO, false) {
            Ok(Some(db)) => db,
            Ok(None) => panic!("readonly returned no database"),
            Err(error) => panic!("readonly with backslash dir: {error:?}"),
        };
        drop(readonly);
        assert_eq!(temp.close().map_err(|error| error.kind()), Ok(()));
    }

    #[test]
    fn live_read_leaves_no_wal_sidecars_and_writes_refuse() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("live-read");
        let mut writer = open(&dir, Duration::ZERO, true).unwrap().unwrap();
        insert_one(&mut writer);
        drop(writer);
        assert!(!dir.join("wefton.db-wal").exists());
        assert!(!dir.join("wefton.db-shm").exists());
        let read = open_readonly(&dir, Duration::ZERO, false).unwrap().unwrap();
        let enforced: i64 = read
            .pragma_query_value(None, "query_only", |row| row.get(0))
            .unwrap();
        assert_eq!(enforced, 1);
        let count: i64 = read
            .query_row("SELECT count(*) FROM records", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 1);
        assert!(
            read.execute_batch("CREATE TABLE must_not_exist(id)")
                .is_err()
        );
        drop(read);
        // A read-only open creates the sidecars but never removes them; the
        // live read opens read-write, so its close takes them away again.
        assert!(!dir.join("wefton.db-wal").exists());
        assert!(!dir.join("wefton.db-shm").exists());
    }
}
