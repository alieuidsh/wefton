use std::collections::BTreeMap;
use wefton_contracts::{platform_records::PlatformScope, platform_tree_records::WorkIdentity};
use wefton_foundation::core_error::{ErrorCode, JsonNumber, JsonValue as V, WeftonError};

fn invalid(reason: &str, message: &str) -> WeftonError {
    WeftonError {
        code: ErrorCode::IntegrityFailure,
        message: message.into(),
        details: BTreeMap::from([("reason".into(), V::String(reason.into()))]),
    }
}

pub fn encode(work: &WorkIdentity) -> V {
    let text = |v: &str| V::String(v.into());
    let optional = |v: &Option<String>| v.as_deref().map_or(V::Null, text);
    let list = |v: &[String]| V::Array(v.iter().map(|x| text(x)).collect());
    V::Object(BTreeMap::from([
        ("interface_revision".into(), text(&work.interface_revision)),
        ("request_id".into(), text(&work.request_id)),
        ("reason_code".into(), text(&work.reason_code)),
        ("project_id".into(), text(&work.project_id)),
        ("agent_id".into(), text(&work.agent_id)),
        ("run_id".into(), text(&work.run_id)),
        ("session_id".into(), text(&work.session_id)),
        ("attempt_id".into(), text(&work.attempt_id)),
        ("runtime_id".into(), text(&work.runtime_id)),
        ("mode".into(), text(&work.mode)),
        (
            "context_identity_ref".into(),
            text(&work.context_identity_ref),
        ),
        ("turn_id".into(), optional(&work.turn_id)),
        ("checkpoint_ref".into(), optional(&work.checkpoint_ref)),
        (
            "predecessor_attempt_id".into(),
            optional(&work.predecessor_attempt_id),
        ),
        (
            "request_message_ids".into(),
            list(&work.request_message_ids),
        ),
        ("task_ids".into(), list(&work.task_ids)),
        (
            "owner_epoch".into(),
            V::Number(JsonNumber::Unsigned(work.owner_epoch)),
        ),
        (
            "stop_intent_revision".into(),
            V::Number(JsonNumber::Unsigned(work.stop_intent_revision)),
        ),
        (
            "schema_version".into(),
            V::Number(JsonNumber::Unsigned(u64::from(work.schema_version))),
        ),
        ("scope_os".into(), text(&work.scope.os)),
        ("scope_user".into(), text(&work.scope.user_identity)),
        ("scope_data".into(), text(&work.scope.data_dir_identity)),
        ("scope_project".into(), optional(&work.scope.project_id)),
    ]))
}

pub fn decode(
    value: Option<&V>,
    missing_reason: &str,
    invalid_reason: &str,
    message: &str,
) -> Result<WorkIdentity, WeftonError> {
    let invalid_row = || invalid(invalid_reason, message);
    let map = match value {
        None => return Err(invalid(missing_reason, message)),
        Some(V::Object(map)) => map,
        _ => return Err(invalid_row()),
    };
    let text = |key| match map.get(key) {
        Some(V::String(v)) => Ok(v.clone()),
        _ => Err(invalid_row()),
    };
    let optional = |key| match map.get(key) {
        Some(V::String(v)) => Ok(Some(v.clone())),
        Some(V::Null) => Ok(None),
        _ => Err(invalid_row()),
    };
    let list = |key| match map.get(key) {
        Some(V::Array(v)) => v
            .iter()
            .map(|x| match x {
                V::String(s) => Ok(s.clone()),
                _ => Err(invalid_row()),
            })
            .collect(),
        _ => Err(invalid_row()),
    };
    let number = |key| match map.get(key) {
        Some(V::Number(JsonNumber::Unsigned(v))) => Ok(*v),
        _ => Err(invalid_row()),
    };
    Ok(WorkIdentity {
        interface_revision: text("interface_revision")?,
        request_id: text("request_id")?,
        reason_code: text("reason_code")?,
        project_id: text("project_id")?,
        agent_id: text("agent_id")?,
        run_id: text("run_id")?,
        session_id: text("session_id")?,
        attempt_id: text("attempt_id")?,
        runtime_id: text("runtime_id")?,
        mode: text("mode")?,
        context_identity_ref: text("context_identity_ref")?,
        turn_id: optional("turn_id")?,
        checkpoint_ref: optional("checkpoint_ref")?,
        predecessor_attempt_id: optional("predecessor_attempt_id")?,
        request_message_ids: list("request_message_ids")?,
        task_ids: list("task_ids")?,
        owner_epoch: number("owner_epoch")?,
        stop_intent_revision: number("stop_intent_revision")?,
        schema_version: u32::try_from(number("schema_version")?).map_err(|_| invalid_row())?,
        scope: PlatformScope {
            os: text("scope_os")?,
            user_identity: text("scope_user")?,
            data_dir_identity: text("scope_data")?,
            project_id: optional("scope_project")?,
        },
    })
}
