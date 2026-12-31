use std::path::Path;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use rusqlite::{
    Connection, Params, Row, Statement,
    hooks::{AuthAction, AuthContext, Authorization},
};
use wefton_foundation::core_error::WeftonError;

use super::sqlite_engine::{self, Budget, Writer, sqlite_error};

/// A live library database. Its SQLite connection stays inside storage.
#[derive(Debug)]
pub struct LibraryDb {
    db: Connection,
    timeout: Duration,
    transaction_control: Arc<AtomicBool>,
}

/// Physically purge deleted text from a library database: rebuild the
/// FTS index so its shadow segments drop deleted rows, vacuum the file,
/// and truncate the write-ahead log. The caller holds the library's
/// index lock and has closed its own database handle; this open carries
/// no authorizer, so the maintenance statements are admitted here and
/// nowhere else.
pub fn purge_library_db_files(dir: &Path, timeout: Duration) -> Result<(), WeftonError> {
    let Some(db) = super::sqlite_engine::open_inner(dir, "library.db", timeout, false, None)?
    else {
        return Ok(());
    };
    let has_fts: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='chunks_fts')",
            [],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    if has_fts {
        db.execute_batch("INSERT INTO chunks_fts(chunks_fts) VALUES('rebuild')")
            .map_err(sqlite_error)?;
    }
    db.execute_batch("PRAGMA secure_delete=ON; VACUUM;")
        .map_err(sqlite_error)?;
    let (busy, _, _): (i64, i64, i64) = db
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .map_err(sqlite_error)?;
    if busy != 0 {
        // A reader still holds the log: the purge is not done. The
        // caller keeps its pending mark and a later open retries.
        return Err(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IoError,
            message:
                "library purge checkpoint is busy; run index or find again after readers close / 資料庫清理的檢查點忙碌中；請在讀取者關閉後再次執行索引或搜尋"
                    .into(),
            details: Default::default(),
        });
    }
    Ok(())
}

/// Opens the library's writer. Each transaction independently checks the write
/// minimum. With `create` disabled a missing database returns `None`.
pub fn open_library_db_write(
    dir: &Path,
    timeout: Duration,
    create: bool,
) -> Result<Option<LibraryDb>, WeftonError> {
    sqlite_engine::open_inner(dir, "library.db", timeout, create, None)?
        .map(|db| LibraryDb::new(db, timeout))
        .transpose()
}

fn authorization_error() -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_AUTH), None)
}

impl LibraryDb {
    fn new(mut db: Connection, timeout: Duration) -> Result<Self, WeftonError> {
        db.busy_timeout(Duration::ZERO).map_err(sqlite_error)?;
        let transaction_control = Arc::new(AtomicBool::new(false));
        let allow_control = Arc::clone(&transaction_control);
        db.authorizer(Some(move |context: AuthContext<'_>| match context.action {
            AuthAction::Transaction { .. } | AuthAction::Savepoint { .. }
                if !allow_control.load(Ordering::Relaxed) =>
            {
                Authorization::Deny
            }
            AuthAction::Attach { .. } | AuthAction::Detach { .. } => Authorization::Deny,
            AuthAction::Pragma {
                pragma_name,
                pragma_value,
            } if !(pragma_name.eq_ignore_ascii_case("table_info")
                || (pragma_value.is_none()
                    && pragma_name.eq_ignore_ascii_case("data_version"))) =>
            {
                Authorization::Deny
            }
            _ => Authorization::Allow,
        }))
        .map_err(sqlite_error)?;
        Ok(Self {
            db,
            timeout,
            transaction_control,
        })
    }

    /// Runs one SQLite transaction-control operation with the authorizer open
    /// to BEGIN, COMMIT or ROLLBACK. Caller SQL never runs in this scope.
    fn control<T>(&self, operation: impl FnOnce() -> T) -> T {
        struct Reset<'a>(&'a AtomicBool);
        impl Drop for Reset<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Relaxed);
            }
        }
        self.transaction_control.store(true, Ordering::Relaxed);
        let _reset = Reset(&self.transaction_control);
        operation()
    }

    pub fn transaction(&self) -> Result<LibraryTransaction<'_>, WeftonError> {
        let budget = Budget::new(self.timeout);
        let writer = self.control(|| sqlite_engine::reserve_immediate(&self.db, budget))?;
        Ok(LibraryTransaction {
            library: self,
            writer: Some(writer),
        })
    }

    /// Only read statements can be prepared for use outside an admitted write.
    pub fn prepare(&self, sql: &str) -> rusqlite::Result<Statement<'_>> {
        let statement = self.db.prepare(sql)?;
        if !statement.readonly() {
            return Err(authorization_error());
        }
        Ok(statement)
    }

    pub fn query_row<T>(
        &self,
        sql: &str,
        params: impl Params,
        map: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    ) -> rusqlite::Result<T> {
        self.prepare(sql)?.query_row(params, map)
    }

    pub fn execute(&self, sql: &str, params: impl Params) -> Result<usize, WeftonError> {
        let tx = self.transaction()?;
        let changed = tx.execute(sql, params).map_err(sqlite_error)?;
        tx.commit().map_err(sqlite_error)?;
        Ok(changed)
    }

    pub fn execute_batch(&self, sql: &str) -> Result<(), WeftonError> {
        let tx = self.transaction()?;
        tx.execute_batch(sql).map_err(sqlite_error)?;
        tx.commit().map_err(sqlite_error)
    }
}

/// SQL access for one admitted library write. SQLite transaction control stays
/// with storage so a SQL batch cannot commit early and write in autocommit mode.
pub struct LibraryTransaction<'a> {
    library: &'a LibraryDb,
    writer: Option<Writer<'a>>,
}

impl<'a> std::ops::Deref for LibraryTransaction<'a> {
    type Target = LibraryDb;

    fn deref(&self) -> &Self::Target {
        self.library
    }
}

impl LibraryTransaction<'_> {
    pub fn execute(&self, sql: &str, params: impl Params) -> rusqlite::Result<usize> {
        if self.library.db.is_autocommit() {
            return Err(authorization_error());
        }
        self.library.db.execute(sql, params)
    }

    pub fn execute_batch(&self, sql: &str) -> rusqlite::Result<()> {
        if self.library.db.is_autocommit() {
            return Err(authorization_error());
        }
        self.library.db.execute_batch(sql)
    }

    /// Publishes a library schema change and the required writer version
    /// in the same transaction.
    pub fn commit_schema(self) -> Result<(), WeftonError> {
        if self.library.db.is_autocommit() {
            return Err(sqlite_error(authorization_error()));
        }
        super::sqlite_migrate::publish_format(self.writer.as_ref().unwrap())?;
        self.commit().map_err(sqlite_error)
    }

    pub fn commit(mut self) -> rusqlite::Result<()> {
        self.library
            .control(|| self.writer.take().unwrap().commit())
    }
}

impl Drop for LibraryTransaction<'_> {
    fn drop(&mut self) {
        self.library.control(|| drop(self.writer.take()));
    }
}
