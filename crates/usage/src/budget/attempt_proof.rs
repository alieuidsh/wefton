use super::attempt_map::AttemptKey;
use super::attempt_store;
use super::ledger::{field_str, field_u64};
use std::collections::{BTreeMap, BTreeSet};
use wefton_foundation::core_error::{ErrorCode, JsonValue, WeftonError};
use wefton_state_ports::store::{StorePort, StoredRecord};

fn unavailable(reason: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::Unsupported,
        message: "Budget charge proof is unavailable".into(),
        details: BTreeMap::from([("reason".into(), JsonValue::String(reason.into()))]),
    }
}

pub(crate) trait Completeness: Send + Sync {
    fn complete(&self, project: &str, runtime: &str) -> Result<bool, WeftonError>;
}

pub(super) struct Unavailable;
impl Completeness for Unavailable {
    fn complete(&self, _: &str, _: &str) -> Result<bool, WeftonError> {
        Err(unavailable("budget_charge_completeness_unavailable"))
    }
}

pub(super) fn verify(
    store: &dyn StorePort,
    project: &str,
    runtime: &str,
    ledger: &[StoredRecord],
    evidence: &dyn Completeness,
) -> Result<(), WeftonError> {
    if !evidence.complete(project, runtime)? {
        return Err(unavailable("budget_charge_history_incomplete"));
    }
    let mut keys = BTreeSet::new();
    for row in store.list("budget-attempt-map", &|_| true)? {
        let entry = attempt_store::decode(&row)?;
        if entry.key.project == project && entry.key.runtime == runtime && !keys.insert(entry.key) {
            return Err(unavailable("budget_attempt_map_ambiguous"));
        }
    }
    for row in ledger.iter().filter(|row| {
        field_str(row, "kind").as_deref() == Some("reservation")
            && field_str(row, "runtimePluginId").as_deref() == Some(runtime)
    }) {
        let required = |name| {
            field_str(row, name).ok_or_else(|| unavailable("budget_attempt_identity_invalid"))
        };
        let key = AttemptKey {
            project: required("projectId")?,
            runtime: required("runtimePluginId")?,
            agent: required("agentId")?,
            message: required("messageId")?,
            attempt: u32::try_from(
                field_u64(row, "attempt")
                    .ok_or_else(|| unavailable("budget_attempt_identity_invalid"))?,
            )
            .map_err(|_| unavailable("budget_attempt_identity_invalid"))?,
        };
        if !keys.contains(&key) {
            return Err(unavailable("budget_charge_binding_unavailable"));
        }
    }
    Ok(())
}
