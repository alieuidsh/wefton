pub fn cleanup_retry(
    state: &dyn wefton_state_ports::store::StatePorts,
    process: &dyn wefton_execution_ports::process::ProcessPort,
    engine: Option<&dyn wefton_execution_ports::isolation_backend::IsolationBackend>,
    agents: &dyn wefton_feature_ports::agents::AgentService,
    request: &crate::ops_cleanup::RemovalRequest,
) -> Result<crate::ops_cleanup::CleanupResult, wefton_foundation::core_error::WeftonError> {
    use std::collections::BTreeMap;
    use wefton_foundation::core_error::{JsonNumber, JsonValue};

    let result =
        crate::ops_cleanup::remove_retired_leftovers(state, process, engine, agents, request)?;
    let count = |value| JsonValue::Number(JsonNumber::Unsigned(value));
    let mut skipped_by_reason = BTreeMap::new();
    for item in &result.skipped {
        *skipped_by_reason
            .entry(crate::ops_cleanup::skip_text(&item.reason).to_owned())
            .or_insert(0) += 1;
    }
    let scope = request
        .project_id
        .clone()
        .map_or(JsonValue::Null, JsonValue::String);
    let event = wefton_state_ports::audit::sanitize_audit_event(
        &request.actor,
        "cleanup.retry",
        &scope,
        &JsonValue::Null,
        &JsonValue::Object(BTreeMap::from([
            ("removed".into(), count(result.removed.len() as u64)),
            ("skipped".into(), count(result.skipped.len() as u64)),
            ("failed".into(), count(result.failed)),
            (
                "volumesChecked".into(),
                JsonValue::Bool(result.listing.volumes_checked),
            ),
            (
                "skippedByReason".into(),
                JsonValue::Object(
                    skipped_by_reason
                        .into_iter()
                        .map(|(key, value)| (key, count(value)))
                        .collect(),
                ),
            ),
        ])),
        &wefton_foundation::redact::held_value_registry(),
    )?;
    state.audit().append(&event, &mut |_| {})?;
    Ok(result)
}

pub(crate) fn model_sync_outcome(
    result: Result<
        wefton_feature_ports::models::ModelSyncSummary,
        wefton_foundation::core_error::WeftonError,
    >,
) -> (
    Option<wefton_feature_ports::models::ModelSyncSummary>,
    Vec<crate::ops_maintenance::MaintenanceWarning>,
) {
    match result {
        Ok(summary) => match summary.error {
            Some(message) => (
                None,
                vec![crate::ops_maintenance::MaintenanceWarning {
                    step: "models".into(),
                    code: "UNSUPPORTED".into(),
                    reason: Some("model_discovery_unavailable".into()),
                    message,
                }],
            ),
            None => (Some(summary), Vec::new()),
        },
        Err(error) => {
            let reason = match error.details.get("reason") {
                Some(wefton_foundation::core_error::JsonValue::String(reason)) => {
                    Some(reason.clone())
                }
                _ => None,
            };
            (
                None,
                vec![crate::ops_maintenance::MaintenanceWarning {
                    step: "models".into(),
                    code: wefton_foundation::core_error::error_code_text(error.code),
                    reason,
                    message: error.message,
                }],
            )
        }
    }
}
