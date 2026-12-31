use std::collections::BTreeMap;
use wefton_contracts::platform_tree_records::WorkIdentity;
use wefton_foundation::core_error::{JsonNumber, JsonValue};

pub fn claim_fields(identity: &WorkIdentity) -> BTreeMap<String, JsonValue> {
    let mut fields = BTreeMap::new();
    fields.insert(
        "projectId".to_string(),
        JsonValue::String(identity.project_id.clone()),
    );
    fields.insert(
        "agentId".to_string(),
        JsonValue::String(identity.agent_id.clone()),
    );
    fields.insert(
        "runId".to_string(),
        JsonValue::String(identity.run_id.clone()),
    );
    fields.insert(
        "requestId".to_string(),
        JsonValue::String(identity.request_id.clone()),
    );
    fields.insert(
        "attemptId".to_string(),
        JsonValue::String(identity.attempt_id.clone()),
    );
    fields.insert(
        "ownerEpoch".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(identity.owner_epoch)),
    );
    fields.insert(
        "interfaceRevision".to_string(),
        JsonValue::String(identity.interface_revision.clone()),
    );
    fields.insert(
        "schemaVersion".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(u64::from(identity.schema_version))),
    );
    fields.insert(
        "reasonCode".to_string(),
        JsonValue::String(identity.reason_code.clone()),
    );
    let mut scope = BTreeMap::new();
    scope.insert(
        "os".to_string(),
        JsonValue::String(identity.scope.os.clone()),
    );
    scope.insert(
        "userIdentity".to_string(),
        JsonValue::String(identity.scope.user_identity.clone()),
    );
    scope.insert(
        "dataDirIdentity".to_string(),
        JsonValue::String(identity.scope.data_dir_identity.clone()),
    );
    scope.insert(
        "projectId".to_string(),
        optional_text(&identity.scope.project_id),
    );
    fields.insert("scope".to_string(), JsonValue::Object(scope));
    for (name, value) in [
        ("sessionId", &identity.session_id),
        ("runtimeId", &identity.runtime_id),
        ("mode", &identity.mode),
        ("contextIdentityRef", &identity.context_identity_ref),
    ] {
        fields.insert(name.to_string(), JsonValue::String(value.clone()));
    }
    for (name, value) in [
        ("turnId", &identity.turn_id),
        ("checkpointRef", &identity.checkpoint_ref),
        ("predecessorAttemptId", &identity.predecessor_attempt_id),
    ] {
        fields.insert(name.to_string(), optional_text(value));
    }
    for (name, values) in [
        ("requestMessageIds", &identity.request_message_ids),
        ("taskIds", &identity.task_ids),
    ] {
        fields.insert(
            name.to_string(),
            JsonValue::Array(values.iter().cloned().map(JsonValue::String).collect()),
        );
    }
    fields.insert(
        "stopIntentRevision".to_string(),
        JsonValue::Number(JsonNumber::Unsigned(identity.stop_intent_revision)),
    );
    fields
}

fn optional_text(value: &Option<String>) -> JsonValue {
    value
        .as_ref()
        .map_or(JsonValue::Null, |text| JsonValue::String(text.clone()))
}
