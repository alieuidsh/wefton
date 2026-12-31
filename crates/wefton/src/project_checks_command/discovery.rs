//! Opening and the resident runner share the same pending work. A finished
//! trial is durable on the project: its rows stand in the `project open`
//! answer, in `status` and in `project checks show`. The discovery result
//! itself (found / none / unsure) is information in those same answers,
//! never an inbox notice: a notice would start a turn, end a `wait` and
//! stay as an open point for something the leader need not do.
use super::*;
use wefton_feature_ports::required_checks::{object, string};
use wefton_state_ports::store::{LockOptions, StatePorts, StorePort, StoredRecord};

pub(super) fn pending(record: &StoredRecord, main: Option<&str>) -> Vec<(String, CheckDefinition)> {
    if string(&record.fields, "checksSource") != Some("detected") {
        return Vec::new();
    }
    let policy = record.fields.get("policy").unwrap_or(&JsonValue::Null);
    let trials = record.fields.get("checkTrials").unwrap_or(&JsonValue::Null);
    untried_definitions(policy, trials)
        .into_iter()
        .filter(|(name, _)| {
            let result = object(trials)
                .and_then(|rows| rows.get(name))
                .and_then(object);
            // A short setup trial had no full-budget commit. Retry once even
            // on unchanged main. After that only an open on new main retries red.
            match result.and_then(|r| string(r, "main")) {
                None => true,
                Some(tried) => main.is_some_and(|tip| tip != tried),
            }
        })
        .collect()
}

pub(super) fn lock(
    store: &dyn StorePort,
) -> Result<Box<dyn wefton_state_ports::store::AdvisoryLock>, WeftonError> {
    store.acquire_file_lock(
        Path::new("locks/check-trial.lock"),
        &LockOptions {
            timeout: Duration::ZERO,
            stale_after: Duration::ZERO,
        },
    )
}

/// Run on open (including setup), then recover incomplete work on runner
/// sweeps. The detached worker rechecks everything under the same lock.
pub(crate) fn poll(
    state: &dyn StatePorts,
    data: &Path,
    project: &str,
    main: Option<&str>,
) -> Result<(), WeftonError> {
    let Some(row) = state.store().get("projects", project)? else {
        return Ok(());
    };
    if row.fields.get("openCopyPending") == Some(&JsonValue::Bool(true))
        || string(&row.fields, "checksSource") != Some("detected")
        || pending(&row, main).is_empty()
    {
        return Ok(());
    }
    let store = state.project_store(project)?;
    if lock(store).is_ok() {
        schedule_trial(data, project);
    }
    Ok(())
}
