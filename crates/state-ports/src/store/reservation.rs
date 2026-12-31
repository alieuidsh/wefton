//! Shared deadline for the obligations barrier. FileStore and AuditLog use
//! zero timeouts below B. Retry only after releasing B and revalidate reads.
use super::{AdvisoryLock, LockOptions, StorePort, default_lock_options};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use wefton_foundation::core_error::{JsonValue, WeftonError};

/// Supplied by the storage adapter. Memory-only implementations may
/// decline retries and keep a single bounded barrier attempt.
pub trait Timer: Send + Sync {
    fn elapsed(&self) -> Duration;
    fn sleep(&self, duration: Duration);
}

#[derive(Clone)]
pub struct Reservation {
    timer: Option<Arc<dyn Timer>>,
    budget: Duration,
}

pub fn timed_out(error: &WeftonError) -> bool {
    matches!(error.details.get("reason"),Some(JsonValue::String(s)) if s=="lock_timeout")
}

impl Reservation {
    pub fn new(store: &dyn StorePort, budget: Duration) -> Self {
        Self {
            timer: store.reservation_timer(),
            budget,
        }
    }
    // Keep the storage clock across the relay's first successful clear.
    // Clones passed to the next protected batch inherit this same deadline.
    pub(crate) fn start_window(&mut self, duration: Duration) {
        self.budget = self
            .timer
            .as_ref()
            .map_or(duration, |timer| timer.elapsed().saturating_add(duration));
    }
    pub(crate) fn expired(&self) -> bool {
        self.timer.is_some() && self.remaining().is_zero()
    }
    pub fn remaining(&self) -> Duration {
        self.timer.as_ref().map_or(Duration::ZERO, |timer| {
            self.budget.saturating_sub(timer.elapsed())
        })
    }
    pub fn pause(&self, error: WeftonError) -> Result<(), WeftonError> {
        if !timed_out(&error) || self.remaining().is_zero() {
            return Err(error);
        }
        let Some(timer) = &self.timer else {
            return Err(error);
        };
        let jitter = timer.elapsed().subsec_nanos() % 500;
        timer.sleep(Duration::from_micros(100 + u64::from(jitter)).min(self.remaining()));
        if self.remaining().is_zero() {
            Err(error)
        } else {
            Ok(())
        }
    }
    pub fn barrier(
        &self,
        store: &dyn StorePort,
        path: &Path,
    ) -> Result<Box<dyn AdvisoryLock>, WeftonError> {
        store.acquire_file_lock(
            path,
            &LockOptions {
                timeout: if self.timer.is_some() {
                    self.remaining()
                } else {
                    self.budget
                },
                ..default_lock_options()
            },
        )
    }
    /// Only the check can repeat. Return the live guard for one-shot work
    /// such as removal of files after retention eligibility is established.
    pub fn checked<T>(
        &self,
        store: &dyn StorePort,
        path: &Path,
        mut check: impl FnMut() -> Result<T, WeftonError>,
    ) -> Result<(Box<dyn AdvisoryLock>, T), WeftonError> {
        loop {
            let lock = self.barrier(store, path)?;
            match check() {
                Ok(value) => return Ok((lock, value)),
                Err(error) => {
                    lock.release()?;
                    self.pause(error)?;
                }
            }
        }
    }
}
