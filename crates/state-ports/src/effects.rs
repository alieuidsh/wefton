//! The machine-wide stop on new vendor work. The runner can read this as a
//! scheduling hint. Only a check under the activation lock admits a start.

use crate::store::{StorePort, StoredRecord, authority_reentry, default_lock_options};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_foundation::next_command::PrintedCommand;

pub const SUSPENDED: &str = "effects_suspended";

pub fn is_suspended(error: &WeftonError) -> bool {
    matches!(error.details.get("reason"), Some(JsonValue::String(reason)) if reason == SUSPENDED)
}

pub struct Suspension {
    pub since: String,
    pub actor: String,
    pub resume: String,
}

impl Suspension {
    pub fn message(&self) -> String {
        format!(
            "Agent effects suspended since {} by {}. New turns wait. A person can resume with {}",
            self.since, self.actor, self.resume
        )
    }

    pub fn refusal(&self) -> WeftonError {
        wefton_foundation::core_error::wefton_error(
            ErrorCode::Forbidden,
            &self.message(),
            &[
                ("reason".into(), JsonValue::String(SUSPENDED.into())),
                ("retryable".into(), JsonValue::Bool(true)),
            ]
            .into(),
            &wefton_foundation::redact::held_value_registry(),
        )
    }
}

pub fn suspension(store: &dyn StorePort, row: &StoredRecord) -> Option<Suspension> {
    if row.fields.get("suspended") != Some(&JsonValue::Bool(true)) {
        return None;
    }
    let field = |key: &str| match row.fields.get(key) {
        Some(JsonValue::String(value))
            if !value.is_empty() && !value.contains(char::is_control) =>
        {
            value.clone()
        }
        _ => "unknown".to_owned(),
    };
    let mut resume = PrintedCommand::wefton(&["setup", "--operation", "resume-effects"]);
    if let Some(root) = store.data_root() {
        resume = resume.flag("data-dir", root.to_string_lossy());
    }
    Some(Suspension {
        since: field("suspendedAt"),
        actor: field("suspendedBy"),
        resume: resume.to_string(),
    })
}

pub fn current(store: &dyn StorePort) -> Result<Option<Suspension>, WeftonError> {
    Ok(store
        .get("effect-authorization", "current")?
        .as_ref()
        .and_then(|row| suspension(store, row)))
}

/// Serialize a vendor launch or a send claim with setup. Never hold the
/// authority lock while waiting for a turn's reply. Session grants, scope
/// and revision are checked separately by the issuing verifier.
pub fn with_turn_start<T>(
    store: &dyn StorePort,
    start: impl FnOnce() -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    authority_reentry::with_authority_lock_preserving_cause(store, &default_lock_options(), || {
        if let Some(pause) = current(store)? {
            return Err(pause.refusal());
        }
        start()
    })
}

/// A machine pause must not consume the queue's admission interval. Give
/// still-pending work one normal interval after resume. This changes no
/// stored dispatch, running timeout, grant expiry or model-specific hold.
#[derive(Clone, Copy)]
pub struct AdmissionWindow {
    floor: u64,
}

impl AdmissionWindow {
    pub fn read(machine: &dyn StorePort) -> Result<Self, WeftonError> {
        use wefton_foundation::core_error::JsonNumber;
        let row = machine.get("effect-authorization", "current")?;
        let floor = match row {
            Some(row) if suspension(machine, &row).is_some() => u64::MAX,
            Some(row) => match row.fields.get("resumedAtMs") {
                Some(JsonValue::Number(JsonNumber::Unsigned(at))) => {
                    at.saturating_add(wefton_contracts::stall_zero::ADMISSION_MAX_MS)
                }
                _ => 0,
            },
            None => 0,
        };
        Ok(Self { floor })
    }

    pub fn deadline(self, original: u64) -> u64 {
        original.max(self.floor)
    }

    pub fn dispatch(
        self,
        store: &dyn StorePort,
        dispatch: &wefton_contracts::stall_zero::DispatchV1,
    ) -> Result<Option<u64>, WeftonError> {
        let deadline = crate::stall_zero::model_dispatch_admit_by(store, dispatch)?;
        if dispatch.grant_requirement.is_some() {
            return Ok(deadline);
        }
        Ok(deadline.map(|at| self.deadline(at)))
    }
}
