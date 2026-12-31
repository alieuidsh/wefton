use super::{WeftonService, effect_authorization_unavailable, effect_failure, lock_options};
use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_state_ports::store::authority_reentry;

fn acquire(
    service: &WeftonService,
) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
    service._state.store().acquire_file_lock(
        std::path::Path::new("locks/effect-authorization.lock"),
        &lock_options(service),
    )
}

fn name_lock(operation: &str, mut error: WeftonError) -> WeftonError {
    if !error.details.contains_key("lock") {
        error.details.insert(
            "lock".into(),
            JsonValue::String("effect-authorization".into()),
        );
    }
    effect_failure(operation, error)
}

/// Historical mapping for compare-and-set and activation: lock failures
/// surface as `authorization_unavailable`. Unchanged by the effect
/// authorization error-mapping fix.
pub(super) fn with_lock<T>(
    service: &WeftonService,
    body: impl FnOnce() -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    authority_reentry::ensure_authority_order()?;
    let _reentry =
        authority_reentry::enter().ok_or_else(|| super::lock_reentrant("effect-authorization"))?;
    let lock = acquire(service).map_err(|_| effect_authorization_unavailable())?;
    let result = body();
    lock.release()
        .map_err(|_| effect_authorization_unavailable())?;
    result
}

/// Effect authorization paths: lock failures keep their own code and reason.
/// The lock is named here, at the layer that failed — never inferred from the
/// reason downstream, so a storage `lock_timeout` from inside `body` is not
/// misattributed to this lock. Errors from `body` pass through untouched;
/// authorization errors already carry the operation, and effect callbacks must
/// surface their own errors unwrapped.
pub(super) fn with_effect_lock<T>(
    service: &WeftonService,
    operation: &str,
    body: impl FnOnce() -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    authority_reentry::ensure_authority_order().map_err(|error| name_lock(operation, error))?;
    let _reentry = authority_reentry::enter()
        .ok_or_else(|| super::lock_reentrant("effect-authorization"))
        .map_err(|error| name_lock(operation, error))?;
    let lock = acquire(service).map_err(|error| name_lock(operation, error))?;
    let result = body();
    lock.release()
        .map_err(|error| name_lock(operation, error))?;
    result
}
