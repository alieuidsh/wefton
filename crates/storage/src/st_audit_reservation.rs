use super::{FileStore, database_error, sqlite_engine};
use crate::st_audit_log::{AuditLog, AuditReservation, try_reserve};
use std::path::Path;
use std::time::Duration;
use wefton_foundation::core_error::WeftonError;
use wefton_state_ports::store::{
    AdvisoryLock,
    authority_reentry::Level,
    reservation::{Reservation, timed_out},
};

// Only this module can mint a permit. Both file entry points also require
// timeout=0 and the exact W or W+B mask, even in release builds.
pub(crate) struct WriterTry(());

pub(super) type Barrier = Box<dyn AdvisoryLock>;

pub(crate) struct Reserved<'a, 'db> {
    pub tx: sqlite_engine::Writer<'db>,
    pub audit: Option<AuditReservation<'a>>,
    pub barrier: Barrier,
}

pub(crate) struct Plan<'a> {
    pub store: &'a FileStore,
    pub path: &'a Path,
    pub relative: &'a Path,
    pub retry: Reservation,
}

impl Plan<'_> {
    pub(crate) fn reserve<'a, 'db>(
        &self,
        db: &'db mut rusqlite::Connection,
        log: Option<&'a AuditLog>,
        mut held: Option<Barrier>,
    ) -> Result<Reserved<'a, 'db>, WeftonError> {
        let timer = self.retry.clone();
        // SQLite's default handler grows its sleeps to 100 ms. Stay in
        // BEGIN with a short, varying sleep to catch sub-ms writer gaps.
        // A fast probe under B, or a caller with E/P, must never queue.
        db.busy_handler(Some(move |attempt: i32| {
            let left = timer.remaining();
            if !Level::writer_only() || left.is_zero() {
                return false;
            }
            let micros = 40 + attempt as u64 % 61;
            std::thread::sleep(left.min(Duration::from_micros(micros)));
            !timer.remaining().is_zero()
        }))
        .map_err(sqlite_engine::sqlite_error)?;
        let retry = &self.retry;
        loop {
            let barrier = match held.take() {
                Some(b) => b,
                None => retry.barrier(self.store, self.path)?,
            };
            let audit = match log.map(|l| try_reserve(l, None)).transpose() {
                Ok(a) => a,
                Err(e) => {
                    drop(barrier);
                    retry.pause(e)?;
                    continue;
                }
            };
            // One attempt only: the loop below tries again after a pause on
            // the reservation's own timer, which a test may virtualize.
            // A real-time retry inside the budget would spin past it.
            match sqlite_engine::reserve_immediate(
                db,
                sqlite_engine::Budget::new(retry.remaining()).probe(),
            ) {
                Ok(tx) => {
                    tx.busy_timeout(Duration::ZERO)
                        .map_err(sqlite_engine::sqlite_error)?;
                    return Ok(Reserved { tx, audit, barrier });
                }
                Err(e) => {
                    drop(audit);
                    drop(barrier);
                    if !timed_out(&e) || retry.remaining().is_zero() {
                        return Err(database_error(e, self.relative));
                    }
                    if Level::outer_held() {
                        // The caller owns a wider operation. It cannot be
                        // unlocked here. Keep its probes strictly try-only.
                        retry.pause(database_error(e, self.relative))?;
                        continue;
                    }
                }
            }
            let tx = match sqlite_engine::reserve_immediate(
                db,
                sqlite_engine::Budget::new(retry.remaining()).probe(),
            ) {
                Ok(tx) => tx,
                Err(e) => {
                    retry.pause(database_error(e, self.relative))?;
                    continue;
                }
            };
            let files = (|| {
                let barrier =
                    crate::st_store::lock_path::try_barrier(self.store, self.path, WriterTry(()))?;
                let audit = log
                    .map(|l| try_reserve(l, Some(WriterTry(()))))
                    .transpose()?;
                Ok((barrier, audit))
            })();
            match files {
                Ok((barrier, audit)) => {
                    tx.busy_timeout(Duration::ZERO)
                        .map_err(sqlite_engine::sqlite_error)?;
                    return Ok(Reserved {
                        tx,
                        audit,
                        barrier: Box::new(barrier),
                    });
                }
                Err(error) => {
                    drop(tx);
                    retry.pause(error)?;
                }
            }
        }
    }
}
