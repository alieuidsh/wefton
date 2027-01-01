pub mod agents;
pub mod batch_check;
pub mod commands;
pub mod compose;
pub mod images;
pub mod intake;
pub mod isolation;
pub mod launch_judge;
pub mod launch_plan;
pub mod lifecycle;
pub mod lifecycle_events;
pub mod main_ref;
pub mod maintenance;
pub mod messages;
pub mod model_choice;
pub mod model_tuning;
pub mod models;
pub mod notice_policy;
pub mod plugins;
pub mod policy;
pub mod projects;
pub mod recovery;
pub mod request;
pub mod required_checks;
pub mod review;
pub mod review_freshness;
pub mod review_intake_failure;
pub mod sessions;
pub mod setup;
pub mod signin;
pub mod skills;
pub mod stall_zero;
pub mod task_wait;
pub mod turn_end;
pub mod updates;
pub mod usage;
pub mod usage_notice;
pub mod usage_reading;
pub mod worktree_recovery;

use wefton_foundation::core_error::{JsonValue, WeftonError};

/// The answer of filing a report or checking a verdict: either filed or
/// refused with its stable reason. Everything returned as `Err` is trouble
/// of the machine, whatever its code or text, never a refusal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilingOutcome<T = JsonValue> {
    Filed(T),
    Refused { reason: String },
}

impl<T> FilingOutcome<T> {
    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> FilingOutcome<U> {
        match self {
            Self::Filed(value) => FilingOutcome::Filed(f(value)),
            Self::Refused { reason } => FilingOutcome::Refused { reason },
        }
    }
}

/// A domain refusal produced only from a check that ran to completion and
/// compared an observed answer value.
#[derive(Debug, Clone)]
pub struct CheckRefusal {
    error: WeftonError,
}

impl CheckRefusal {
    pub fn error(&self) -> &WeftonError {
        &self.error
    }

    pub fn into_error(self) -> WeftonError {
        self.error
    }
}

/// Values observed and compared by a check that ran to completion.
/// Intentionally NOT implemented for `WeftonError`, `std::io::Error`, or `Result`.
pub trait CheckedAnswer {}
impl CheckedAnswer for str {}
impl CheckedAnswer for String {}
impl CheckedAnswer for u8 {}
impl CheckedAnswer for bool {}
impl CheckedAnswer for i32 {}
impl CheckedAnswer for u32 {}
impl CheckedAnswer for u64 {}
impl CheckedAnswer for usize {}
impl CheckedAnswer for std::path::Path {}
impl CheckedAnswer for std::path::PathBuf {}
impl CheckedAnswer for JsonValue {}
impl CheckedAnswer for wefton_state_ports::store::StoredRecord {}
impl CheckedAnswer for wefton_state_ports::filesystem::EntryKind {}
impl<K: CheckedAnswer, V: CheckedAnswer> CheckedAnswer for std::collections::BTreeMap<K, V> {}
impl<T: CheckedAnswer> CheckedAnswer for [T] {}
impl<T: CheckedAnswer> CheckedAnswer for Vec<T> {}
impl<T: CheckedAnswer + ?Sized> CheckedAnswer for &T {}
impl<T: CheckedAnswer> CheckedAnswer for Option<T> {}

/// Internal split of a check failure: a domain refusal (converted to
/// [`FilingOutcome::Refused`] by checked doors, preserving the original error
/// for unchecked doors) vs machine trouble (always `Err`).
#[derive(Debug)]
pub enum CheckError {
    Refused(CheckRefusal),
    Machine(WeftonError),
}

impl From<WeftonError> for CheckError {
    fn from(error: WeftonError) -> Self {
        Self::Machine(error)
    }
}

impl From<std::io::Error> for CheckError {
    fn from(error: std::io::Error) -> Self {
        Self::Machine(WeftonError {
            code: wefton_foundation::core_error::ErrorCode::IoError,
            message: error.to_string(),
            details: [("reason".into(), JsonValue::String("io_error".into()))].into(),
        })
    }
}

impl CheckError {
    /// Construct a refusal from an observed answer value of a completed check.
    pub fn refused<A: CheckedAnswer + ?Sized>(_observed: &A, error: WeftonError) -> Self {
        Self::Refused(CheckRefusal { error })
    }

    pub fn into_result<T>(res: Result<T, Self>) -> Result<T, WeftonError> {
        res.map_err(|e| match e {
            Self::Refused(r) => r.into_error(),
            Self::Machine(e) => e,
        })
    }

    pub fn into_outcome<T>(res: Result<T, Self>) -> Result<FilingOutcome<T>, WeftonError> {
        match res {
            Ok(v) => Ok(FilingOutcome::Filed(v)),
            Err(Self::Refused(r)) => {
                let e = r.into_error();
                Ok(FilingOutcome::Refused {
                    reason: match e.details.get("reason") {
                        Some(JsonValue::String(r)) if !r.is_empty() => r.clone(),
                        _ => format!("{:?}", e.code),
                    },
                })
            }
            Err(Self::Machine(e)) => Err(e),
        }
    }
}

#[cfg(test)]
extern crate self as wefton_feature_ports;
#[cfg(test)]
#[path = "../../testkit/src/slot_fixture.rs"]
pub(crate) mod full_slot_fixture;

#[cfg(test)]
#[path = "../tests/it/support/admission_token.rs"]
pub(crate) mod test_admission;
