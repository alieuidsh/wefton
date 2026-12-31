use wefton_foundation::core_error::{JsonValue, WeftonError};
use wefton_state_ports::store::{StatePorts, reservation::Reservation};

use super::DataRetentionRequest;

fn protected_fields(fields: &std::collections::BTreeMap<String, JsonValue>) -> bool {
    ["pending_audit", "pendingAudit"].iter().any(|key| {
        fields
            .get(*key)
            .is_some_and(|value| !matches!(value, JsonValue::Null))
    }) || ["decisionAudit", "decision_audit"].iter().any(|key| {
        fields.get(*key).is_some_and(|value| match value {
            JsonValue::Null => false,
            JsonValue::String(value) if value == "durable" => false,
            _ => true,
        })
    })
}

pub(super) fn guarded<T>(
    state: &dyn StatePorts,
    request: &DataRetentionRequest,
    operation: impl FnOnce(bool) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    guarded_until(state, request, None, operation)
}

pub(super) fn guarded_until<T>(
    state: &dyn StatePorts,
    request: &DataRetentionRequest,
    budget: Option<&Reservation>,
    operation: impl FnOnce(bool) -> Result<T, WeftonError>,
) -> Result<T, WeftonError> {
    let barrier = request
        .data_dir
        .join("locks")
        .join("audit-obligations.lock");
    let retry = Reservation::new(
        state.store(),
        if budget.is_some() {
            std::time::Duration::ZERO
        } else {
            wefton_state_ports::store::default_lock_options().timeout
        },
    );
    let (lock, protected) = retry.checked(state.store(), &barrier, || {
        check_protected(state, request, budget)
    })?;
    // Never replay file deletions. A busy audit read below B fails closed.
    let result = operation(protected);
    let released = lock.release();
    match result {
        Ok(value) => {
            released?;
            Ok(value)
        }
        Err(error) => Err(error),
    }
}

fn check_protected(
    state: &dyn StatePorts,
    request: &DataRetentionRequest,
    budget: Option<&Reservation>,
) -> Result<bool, WeftonError> {
    use wefton_state_ports::store::{Bounded, StorePort, StoredRecord};
    const MAX_ROWS: usize = 32_768;
    let expired = || budget.is_some_and(|budget| budget.remaining().is_zero());
    let any = |store: &dyn StorePort, collection, predicate: &dyn Fn(&StoredRecord) -> bool| {
        if budget.is_some() {
            Ok(expired()
                || matches!(
                    store.list_bounded(
                        collection,
                        &|row| expired() || predicate(row),
                        0,
                        MAX_ROWS
                    )?,
                    Bounded::Exceeded { .. }
                ))
        } else {
            match store.list_bounded(collection, predicate, 0, MAX_ROWS)? {
                Bounded::Complete(_) => Ok(false),
                Bounded::Exceeded {
                    matches_seen: 0, ..
                } => Err(super::unavailable("retention_audit_scan_limit")),
                Bounded::Exceeded { .. } => Ok(true),
            }
        }
    };
    if any(state.store(), "audit-obligations", &|_| true)? {
        return Ok(true);
    }
    // Tool server proposals live in the global store.
    let pending = |row: &StoredRecord| protected_fields(&row.fields);
    if any(state.store(), "mcp-servers", &pending)? {
        return Ok(true);
    }
    let Bounded::Complete(projects) =
        state
            .store()
            .list_bounded("projects", &|_| true, MAX_ROWS, MAX_ROWS)?
    else {
        return Err(super::unavailable("retention_project_scan_limit"));
    };
    for project in projects
        .iter()
        .map(|row| row.id.as_str())
        .chain(std::iter::once(request.project.id.as_str()))
    {
        if expired() {
            return Ok(true);
        }
        let store = state.project_store(project)?;
        if any(store, "audit-obligations", &|_| true)? {
            return Ok(true);
        }
        for collection in ["approvals", "guidance-versions", "skills"] {
            if any(store, collection, &pending)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(super) fn protected(
    state: &dyn StatePorts,
    request: &DataRetentionRequest,
) -> Result<bool, WeftonError> {
    if request.dry_run {
        return check_protected(state, request, None);
    }
    guarded(state, request, Ok)
}
