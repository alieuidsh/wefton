pub(crate) fn spawn_deadline(
    deadline: &wefton_contracts::platform_records::PlatformDeadline,
) -> Result<std::time::Instant, wefton_foundation::core_error::WeftonError> {
    use wefton_contracts::platform_records::ClockEvidence;
    let mut remaining = std::time::Duration::from_millis(deadline.remaining_ms)
        .min(std::time::Duration::from_secs(10));
    if matches!(
        deadline.clock_evidence,
        ClockEvidence::Verified | ClockEvidence::VerifiedWithBaseline { .. }
    ) && let Some(absolute) = deadline.absolute_not_after_utc
    {
        remaining = remaining.min(
            absolute
                .duration_since(crate::wall_now())
                .unwrap_or_default(),
        );
    }
    std::time::Instant::now()
        .checked_add(remaining)
        .ok_or_else(spawn_timeout)
}

pub(crate) fn spawn_timeout() -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
    WeftonError {
        code: ErrorCode::IoError,
        message: "process spawn deadline exceeded".into(),
        details: [("reason".into(), JsonValue::String("deadline".into()))].into(),
    }
}

/// Typed marker carried inside the io::Error that `spawn_grouped_bounded`
/// returns, so the bounded runner can tell "the deadline expired before or
/// while the child was being started" from a genuine spawn failure without
/// reading any error text.
#[cfg(target_os = "linux")]
#[derive(Debug)]
struct SpawnDeadlineExpired;

#[cfg(target_os = "linux")]
impl std::fmt::Display for SpawnDeadlineExpired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("process spawn deadline exceeded")
    }
}

#[cfg(target_os = "linux")]
impl std::error::Error for SpawnDeadlineExpired {}

#[cfg(target_os = "linux")]
pub(crate) fn spawn_deadline_io() -> std::io::Error {
    std::io::Error::other(SpawnDeadlineExpired)
}

#[cfg(target_os = "linux")]
pub(crate) fn is_spawn_deadline_io(error: &std::io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.is::<SpawnDeadlineExpired>())
}

pub(crate) fn lock_before<T>(
    lock: &std::sync::Mutex<T>,
    mut expired: impl FnMut() -> bool,
) -> Option<std::sync::MutexGuard<'_, T>> {
    loop {
        if expired() {
            return None;
        }
        match lock.try_lock() {
            Ok(guard) => return Some(guard),
            Err(std::sync::TryLockError::Poisoned(error)) => return Some(error.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => std::thread::yield_now(),
        }
    }
}
