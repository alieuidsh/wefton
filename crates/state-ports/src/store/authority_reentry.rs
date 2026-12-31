use std::cell::Cell;
use wefton_foundation::core_error::{ErrorCode, WeftonError};

thread_local! {
    static HELD: Cell<bool> = const { Cell::new(false) };
    static LEVELS: Cell<u8> = const { Cell::new(0) };
    static PROJECT_DEPTH: Cell<u32> = const { Cell::new(0) };
}

/// One bit per rank permits independent releases, including rollback and unwind.
/// Stop intent is the inner lifecycle lock for event and relaunch publication.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Lifecycle = 1,
    StopIntent = 2,
    Effect = 4,
    Project = 8,
    Barrier = 16,
    Audit = 32,
    Writer = 64,
}

// Like MutexGuard, a level must be released on its acquiring thread.
pub struct LevelGuard(
    u8,
    std::marker::PhantomData<std::sync::MutexGuard<'static, ()>>,
);

fn violation() -> WeftonError {
    reason("lock_order_violation", ErrorCode::IoError)
}

impl Level {
    pub fn held(self) -> bool {
        LEVELS.get() & self as u8 != 0
    }

    pub fn outer_held() -> bool {
        LEVELS.get() != 0
    }
    pub fn writer_only() -> bool {
        LEVELS.get() == Self::Writer as u8
    }

    // The storage boundary additionally requires a reservation permit and
    // a zero timeout. W remains registered throughout the reverse tries.
    pub fn try_under_writer(self) -> Result<LevelGuard, WeftonError> {
        LEVELS.with(|held| {
            let mask = held.get();
            let expected = match self {
                Self::Barrier => Self::Writer as u8,
                Self::Audit => Self::Writer as u8 | Self::Barrier as u8,
                _ => return Err(violation()),
            };
            if mask != expected {
                return Err(violation());
            }
            held.set(mask | self as u8);
            Ok(LevelGuard(self as u8, std::marker::PhantomData))
        })
    }

    pub fn acquire(self) -> Result<LevelGuard, WeftonError> {
        LEVELS.with(|held| {
            let mask = held.get();
            let bit = self as u8;
            if mask >= bit {
                return Err(violation());
            }
            if self == Self::Project {
                PROJECT_DEPTH.with(|d| d.set(d.get() + 1));
            }
            held.set(mask | bit);
            Ok(LevelGuard(bit, std::marker::PhantomData))
        })
    }
}

impl Drop for LevelGuard {
    fn drop(&mut self) {
        if self.0 == Level::Project as u8
            && PROJECT_DEPTH.with(|d| {
                let left = d.get().saturating_sub(1);
                d.set(left);
                left > 0
            })
        {
            return;
        }
        LEVELS.with(|held| held.set(held.get() & !self.0));
    }
}

pub fn ensure_no_writer() -> Result<(), WeftonError> {
    if LEVELS.get() >= Level::Writer as u8 {
        Err(violation())
    } else {
        Ok(())
    }
}

pub struct AuthorityReentryGuard(std::marker::PhantomData<std::rc::Rc<()>>);

impl Drop for AuthorityReentryGuard {
    fn drop(&mut self) {
        HELD.with(|held| held.set(false));
    }
}

pub fn enter() -> Option<AuthorityReentryGuard> {
    HELD.with(|held| {
        if held.replace(true) {
            None
        } else {
            Some(AuthorityReentryGuard(std::marker::PhantomData))
        }
    })
}

pub type ProjectLockGuard = LevelGuard;

// In-memory StorePort implementations have no storage acquisition boundary.
// Mirror P for authority preflight there. FileStore already registered it.
pub fn enter_project() -> ProjectLockGuard {
    PROJECT_DEPTH.with(|d| d.set(d.get() + 1));
    LEVELS.with(|held| held.set(held.get() | Level::Project as u8));
    LevelGuard(Level::Project as u8, std::marker::PhantomData)
}

pub fn ensure_authority_order() -> Result<(), WeftonError> {
    if LEVELS.get() >= Level::Project as u8 {
        Err(violation())
    } else {
        Ok(())
    }
}

fn reason(
    reason: &str,
    code: wefton_foundation::core_error::ErrorCode,
) -> wefton_foundation::core_error::WeftonError {
    wefton_foundation::core_error::WeftonError {
        code,
        message: "authority lock refused".into(),
        details: [(
            "reason".into(),
            wefton_foundation::core_error::JsonValue::String(reason.into()),
        )]
        .into_iter()
        .collect(),
    }
}

fn lock_unavailable(
    phase: &str,
    cause: wefton_foundation::core_error::WeftonError,
) -> wefton_foundation::core_error::WeftonError {
    use wefton_foundation::core_error::{ErrorCode, JsonValue, error_code_text};
    let name = match cause.details.get("reason") {
        Some(JsonValue::String(name))
            if !name.is_empty()
                && name.len() <= 80
                && name
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_') =>
        {
            name.clone()
        }
        _ => error_code_text(cause.code),
    };
    let mut error = reason("authorization_unavailable", ErrorCode::Forbidden);
    error
        .details
        .insert("lock_phase".into(), JsonValue::String(phase.into()));
    error
        .details
        .insert("lock_cause".into(), JsonValue::String(name));
    error.details.insert(
        "lock_cause_code".into(),
        JsonValue::String(error_code_text(cause.code)),
    );
    error
}

pub fn with_authority_lock<T>(
    store: &dyn super::StorePort,
    options: &super::LockOptions,
    body: impl FnOnce() -> Result<T, wefton_foundation::core_error::WeftonError>,
) -> Result<T, wefton_foundation::core_error::WeftonError> {
    ensure_authority_order()?;
    let _reentry = enter().ok_or_else(|| {
        reason(
            "lock_reentrant",
            wefton_foundation::core_error::ErrorCode::IoError,
        )
    })?;
    let lock = store
        .acquire_file_lock(
            std::path::Path::new("locks/effect-authorization.lock"),
            options,
        )
        .map_err(|error| lock_unavailable("acquire", error))?;
    let result = body();
    lock.release()
        .map_err(|error| lock_unavailable("release", error))?;
    result
}

/// Variant for the session run verifier: lock and storage failures keep their
/// own code and reason instead of masking as unavailable. The lock is named at
/// this layer, where the failure originates; callers name the operation.
pub fn with_authority_lock_preserving_cause<T>(
    store: &dyn super::StorePort,
    options: &super::LockOptions,
    body: impl FnOnce() -> Result<T, wefton_foundation::core_error::WeftonError>,
) -> Result<T, wefton_foundation::core_error::WeftonError> {
    use wefton_foundation::core_error::{JsonValue, WeftonError};
    fn name_lock(phase: &str, mut error: WeftonError) -> WeftonError {
        if !error.details.contains_key("lock") {
            error.details.insert(
                "lock".into(),
                JsonValue::String("effect-authorization".into()),
            );
        }
        if !error.details.contains_key("lock_phase") {
            error
                .details
                .insert("lock_phase".into(), JsonValue::String(phase.into()));
        }
        error
    }
    ensure_authority_order().map_err(|error| name_lock("order", error))?;
    let _reentry = enter()
        .ok_or_else(|| {
            reason(
                "lock_reentrant",
                wefton_foundation::core_error::ErrorCode::IoError,
            )
        })
        .map_err(|error| name_lock("reentry", error))?;
    let lock = store
        .acquire_file_lock(
            std::path::Path::new("locks/effect-authorization.lock"),
            options,
        )
        .map_err(|error| name_lock("acquire", error))?;
    let result = body();
    lock.release()
        .map_err(|error| name_lock("release", error))?;
    result
}

#[cfg(test)]
mod tests {
    use super::enter;

    #[test]
    fn guard_refuses_reentry_and_is_reusable_after_drop() {
        let guard = enter().unwrap();
        assert!(enter().is_none());
        drop(guard);
        assert!(enter().is_some());
    }
    #[test]
    fn project_before_authority_is_refused_and_guard_restores_order() {
        let guard = super::enter_project();
        let error = super::ensure_authority_order().unwrap_err();
        assert_eq!(
            error.details.get("reason"),
            Some(&wefton_foundation::core_error::JsonValue::String(
                "lock_order_violation".into()
            ))
        );
        drop(guard);
        assert!(super::ensure_authority_order().is_ok());
        let authority = enter().unwrap();
        let project = super::enter_project();
        drop(project);
        drop(authority);
    }
    #[test]
    fn unavailable_lock_keeps_named_phase_and_underlying_cause() {
        use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
        let cause = WeftonError {
            code: ErrorCode::IoError,
            message: "untrusted".into(),
            details: [("reason".into(), JsonValue::String("lock_timeout".into()))]
                .into_iter()
                .collect(),
        };
        for phase in ["acquire", "release"] {
            let err = super::lock_unavailable(phase, cause.clone());
            assert_eq!(
                err.details.get("reason"),
                Some(&JsonValue::String("authorization_unavailable".into()))
            );
            assert_eq!(
                err.details.get("lock_phase"),
                Some(&JsonValue::String(phase.into()))
            );
            assert_eq!(
                err.details.get("lock_cause"),
                Some(&JsonValue::String("lock_timeout".into()))
            );
        }
    }
}
